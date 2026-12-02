// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Accounting from the `fdinfo` of DRM and accel clients
//! (Documentation/gpu/drm-usage-stats.rst): engine time and memory per
//! process, added up per device.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    EdgeKind, EdgeUpdate, Evidence, GraphPatch, Metric, NodeUpdate, ProcessIdentity, Timestamp,
    Unavailable, Value,
};
use rtop_linux::KernelError;
use rtop_linux::fs::{KernelFs, KernelFsExt};

use super::gpu_id;
use crate::SMALL;
use crate::identity_of;

/// Buffer accounting categories and the device metric of each.
const MEMORY: [(&str, &str); 5] = [
    ("total", "client_memory_total_bytes"),
    ("resident", "client_memory_resident_bytes"),
    ("shared", "client_memory_shared_bytes"),
    ("active", "client_memory_active_bytes"),
    ("purgeable", "client_memory_purgeable_bytes"),
];

/// Metric of an engine class as drivers name them.
fn engine_metric(class: &str) -> Option<&'static str> {
    // `i915` names classes, `xe` their engine prefix, tilers their units.
    Some(match class {
        "render" | "rcs" => "render_usage_percent",
        "copy" | "bcs" => "copy_usage_percent",
        "video" | "vcs" => "video_usage_percent",
        "video-enhance" | "vecs" => "video_enhance_usage_percent",
        "compute" | "ccs" => "compute_usage_percent",
        "fragment" => "fragment_usage_percent",
        "vertex-tiler" => "vertex_tiler_usage_percent",
        "gfx" => "gfx_usage_percent",
        "dma" => "dma_usage_percent",
        "dec" => "dec_usage_percent",
        "enc" => "enc_usage_percent",
        "jpeg" => "jpeg_usage_percent",
        _ => return None,
    })
}

/// Parsed DRM fdinfo of one client.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DrmClient {
    pub pdev: String,
    pub client_id: u64,
    pub driver: String,
    /// Busy time per engine class in nanoseconds.
    pub engines: BTreeMap<String, u64>,
    /// Cycles each engine class was busy.
    pub cycles: BTreeMap<String, u64>,
    /// The clock those cycles are measured against: cycles elapsed.
    pub total_cycles: BTreeMap<String, u64>,
    /// Highest engine clock in hertz, the other way to read busy cycles.
    pub max_hz: BTreeMap<String, u64>,
    /// Engines of a class, where more than one.
    pub capacity: BTreeMap<String, u64>,
    /// Bytes per `(category, region)`, e.g. `("resident", "system0")`.
    pub memory: BTreeMap<(&'static str, String), u64>,
}

/// A per-class key: its prefix, how its value reads and where it goes.
type PerClass<'a> = (
    &'static str,
    fn(&str) -> Option<u64>,
    &'a mut BTreeMap<String, u64>,
);

impl DrmClient {
    /// Records a per-class or memory key; the first matching prefix
    /// decides, so the capacity of an engine is not its busy time.
    fn record(&mut self, k: &str, v: &str) {
        let plain = |v: &str| v.parse().ok();
        let ns = |v: &str| v.strip_suffix(" ns").and_then(|n| n.trim().parse().ok());
        let per_class: [PerClass<'_>; 5] = [
            ("drm-engine-capacity-", plain, &mut self.capacity),
            ("drm-engine-", ns, &mut self.engines),
            ("drm-cycles-", plain, &mut self.cycles),
            ("drm-total-cycles-", plain, &mut self.total_cycles),
            ("drm-maxfreq-", hertz, &mut self.max_hz),
        ];
        for (prefix, parse, map) in per_class {
            if let Some(class) = k.strip_prefix(prefix) {
                map.extend(parse(v).map(|n| (class.to_owned(), n)));
                return;
            }
        }
        if let Some((category, region)) = memory_key(k)
            && let Some(n) = bytes(v)
        {
            self.memory.insert((category, region.to_owned()), n);
        }
    }

    /// Bytes of one category over every region, if the driver reports it.
    pub fn memory_of(&self, category: &str) -> Option<u64> {
        self.memory
            .iter()
            .filter(|((c, _), _)| *c == category)
            .map(|(_, v)| *v)
            .reduce(u64::saturating_add)
    }
}

/// `drm-<category>-<region>`; `drm-memory-` is the older name of resident.
fn memory_key(key: &str) -> Option<(&'static str, &str)> {
    let rest = key.strip_prefix("drm-")?;
    if let Some(region) = rest.strip_prefix("memory-") {
        return Some(("resident", region));
    }
    MEMORY.iter().find_map(|(category, _)| {
        let region = rest.strip_prefix(category)?.strip_prefix('-')?;
        Some((*category, region))
    })
}

fn bytes(v: &str) -> Option<u64> {
    let mut it = v.split_whitespace();
    let n: u64 = it.next()?.parse().ok()?;
    let multiplier = match it.next() {
        None => 1,
        Some("KiB") => 1024,
        Some("MiB") => 1 << 20,
        Some("GiB") => 1 << 30,
        // A unit this build does not know: no number rather than a wrong one.
        Some(_) => return None,
    };
    Some(n.saturating_mul(multiplier))
}

/// A frequency in hertz: `N [Hz|KHz|MHz]`.
fn hertz(v: &str) -> Option<u64> {
    let mut it = v.split_whitespace();
    let n: u64 = it.next()?.parse().ok()?;
    let multiplier = match it.next() {
        None | Some("Hz") => 1,
        Some("KHz") => 1_000,
        Some("MHz") => 1_000_000,
        Some(_) => return None,
    };
    n.checked_mul(multiplier)
}

/// Parses `/proc/PID/fdinfo/N` for a DRM or accel file.
pub fn drm_fdinfo(text: &str) -> Option<DrmClient> {
    let mut c = DrmClient::default();
    let mut have_id = false;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k {
            "drm-client-id" => {
                c.client_id = v.parse().ok()?;
                have_id = true;
            }
            "drm-pdev" => c.pdev = v.to_owned(),
            "drm-driver" => c.driver = v.to_owned(),
            _ => c.record(k, v),
        }
    }
    have_id.then_some(c)
}

/// Busy share of each engine class: `None` until a first interval passed.
type Busy = BTreeMap<String, Option<f64>>;

fn add(busy: &mut Busy, class: &str, percent: Option<f64>) {
    let total = busy.entry(class.to_owned()).or_default();
    if let Some(p) = percent {
        *total = Some((total.unwrap_or(0.0) + p).min(100.0));
    }
}

/// One process's, or one device's, sum over its clients.
#[derive(Debug, Default)]
struct Use {
    busy: Busy,
    memory: BTreeMap<&'static str, u64>,
}

impl Use {
    fn add(&mut self, c: &DrmClient, busy: &Busy) {
        for (class, percent) in busy {
            add(&mut self.busy, class, *percent);
        }
        for (category, _) in MEMORY {
            if let Some(v) = c.memory_of(category) {
                let total = self.memory.entry(category).or_default();
                *total = total.saturating_add(v);
            }
        }
    }
}

/// What a scan of every inspectable process found.
#[derive(Debug, Default)]
pub struct Scan {
    processes: HashMap<(ProcessIdentity, String), Use>,
    devices: HashMap<String, (Use, BTreeSet<ProcessIdentity>)>,
    /// Some processes' descriptors may not be listed: totals miss them.
    partial: bool,
}

/// `(sysfs class, node)` of a DRM or accel device file.
fn device_node(link: &str) -> Option<(&'static str, String)> {
    let (class, node) = if let Some(node) = link.strip_prefix("/dev/dri/") {
        ("drm", node)
    } else {
        ("accel", link.strip_prefix("/dev/accel/")?)
    };
    Some((class, node.to_owned()))
}

/// The load of each engine class of `c` since it was last seen, from busy
/// time, else busy cycles against elapsed cycles, else against the cycles the
/// engine's top clock allows.
fn busy_since(c: &DrmClient, rates: &mut RateTracker<(String, String)>, now: Timestamp) -> Busy {
    let mut rate = |kind: &str, class: &str, value: u64| {
        let key = (
            format!("{}:{}", c.pdev, c.client_id),
            format!("{kind}:{class}"),
        );
        rates.observe(key, value, now, CounterWidth::Bits64).ok()
    };
    let mut busy = Busy::new();
    let capacity = |class: &str| c.capacity.get(class).copied().unwrap_or(1).max(1) as f64;
    for (class, ns) in &c.engines {
        // Nanoseconds per second over the class's engines.
        let percent = rate("ns", class, *ns).map(|r| r / 1e7 / capacity(class));
        add(&mut busy, class, percent);
    }
    for (class, cycles) in &c.cycles {
        if c.engines.contains_key(class) {
            continue;
        }
        let spent = rate("cycles", class, *cycles);
        let available = match (c.total_cycles.get(class), c.max_hz.get(class)) {
            (Some(total), _) => rate("total", class, *total),
            (None, Some(hz)) => Some(*hz as f64),
            (None, None) => continue,
        };
        let percent = spent
            .zip(available.filter(|a| *a > 0.0))
            .map(|(s, a)| 100.0 * s / a / capacity(class));
        add(&mut busy, class, percent);
    }
    busy
}

/// Walks the descriptors of every process, counting each client once.
/// Devices in `skip` account for their processes themselves.
pub fn scan(
    fs: &dyn KernelFs,
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
    skip: &[String],
) -> Scan {
    let mut out = Scan::default();
    let mut seen = HashSet::new();
    let mut pids: Vec<u32> = fs
        .read_dir("/proc")
        .unwrap_or_default()
        .iter()
        .filter_map(|n| n.parse().ok())
        .collect();
    // A client several processes share belongs to the lowest PID, every time.
    pids.sort_unstable();
    for pid in pids {
        let fds = match fs.read_dir(&format!("/proc/{pid}/fd")) {
            Ok(fds) => fds,
            Err(e) => {
                out.partial |= e == KernelError::PermissionDenied;
                continue;
            }
        };
        let mut identity = None;
        for fd in fds {
            let Some((class, node)) = fs
                .read_link(&format!("/proc/{pid}/fd/{fd}"))
                .ok()
                .and_then(|l| device_node(&l))
            else {
                continue;
            };
            let Some(mut c) = fs
                .read_string(&format!("/proc/{pid}/fdinfo/{fd}"), SMALL)
                .ok()
                .and_then(|t| drm_fdinfo(&t))
            else {
                continue;
            };
            // Devices off the PCI bus state no address: ask sysfs what the
            // opened node belongs to.
            if c.pdev.is_empty() {
                let Ok(link) = fs.read_link(&format!("/sys/class/{class}/{node}/device")) else {
                    continue;
                };
                c.pdev = link.rsplit('/').next().unwrap_or_default().to_owned();
            }
            if skip.contains(&c.pdev) {
                continue;
            }
            let Some(id) = identity.or_else(|| identity_of(fs, pid, &mut Vec::new())) else {
                break;
            };
            identity = Some(id);
            let device = out.devices.entry(c.pdev.clone()).or_default();
            device.1.insert(id);
            let process = out.processes.entry((id, c.pdev.clone())).or_default();
            if !seen.insert((c.pdev.clone(), c.client_id)) {
                continue;
            }
            let busy = busy_since(&c, rates, now);
            process.add(&c, &busy);
            device.0.add(&c, &busy);
        }
    }
    out
}

fn pending(v: Option<f64>) -> Metric {
    v.map_or(Metric::unavailable(Unavailable::Pending), Metric::f64)
}

impl Scan {
    /// The `uses_gpu` edge of every process and device.
    pub fn edges(&self, patch: &mut GraphPatch) {
        for ((process, pdev), u) in &self.processes {
            let busiest = u.busy.values().flatten().copied().reduce(f64::max);
            let usage = if u.busy.is_empty() {
                // The driver accounts no engine time per client.
                Metric::unavailable(Unavailable::NotMeasurable)
            } else {
                pending(busiest)
            };
            let memory = u.memory.get("resident").or_else(|| u.memory.get("total"));
            let mut edge = EdgeUpdate::new(
                EdgeKind::UsesGpu,
                process.entity_id(),
                gpu_id(pdev),
                Evidence::KernelConfirmed,
            )
            .metric("gpu_usage_percent", usage)
            .metric(
                "gpu_memory_bytes",
                memory.map_or(Metric::unavailable(Unavailable::Unsupported), |v| {
                    Metric::u64(*v)
                }),
            );
            for (class, percent) in &u.busy {
                if let Some(key) = engine_metric(class) {
                    edge = edge.metric(key, pending(*percent));
                }
            }
            patch.edge(edge);
        }
    }

    /// Engine load and memory of device `pci`, summed over its clients.
    /// `classes` are the engine classes the device is known to have, so an
    /// idle one reads zero.
    pub fn device(&self, n: &mut NodeUpdate, pci: &str, classes: &[(&'static str, u64)]) {
        let found = self.devices.get(pci);
        let mut busy = Busy::new();
        for (class, _) in classes {
            busy.insert((*class).to_owned(), Some(0.0));
        }
        if let Some((u, processes)) = found {
            for (class, percent) in &u.busy {
                busy.insert(class.clone(), *percent);
            }
            // Memory is the sum over clients: buffers they share count twice,
            // buffers of others are missing.
            for (category, key) in MEMORY {
                if let Some(v) = u.memory.get(category) {
                    n.push_metric(key, Metric::Estimated(Value::U64(*v)));
                }
            }
            n.push_metric("client_processes", Metric::u64(processes.len() as u64));
        } else {
            n.push_metric("client_processes", Metric::u64(0));
        }
        for (class, percent) in busy {
            let Some(key) = engine_metric(&class) else {
                continue;
            };
            let metric = match percent {
                Some(p) if self.partial => Metric::Estimated(Value::F64(p)),
                p => pending(p),
            };
            n.push_metric(key, metric);
        }
        if self.partial {
            n.push_attr("client_scope", "only processes this user may inspect");
        }
    }
}

/// The engine metrics of a device whose clients were not scanned.
pub fn not_collected(n: &mut NodeUpdate, classes: &[(&'static str, u64)]) {
    for (class, _) in classes {
        if let Some(key) = engine_metric(class) {
            n.push_metric(key, Metric::unavailable(Unavailable::NotCollected));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{Attr, CollectorId, EntityKind};
    use rtop_linux::MemoryKernelFs;

    const DEV: &str = "0000:03:00.0";

    #[test]
    fn every_kind_of_fdinfo_line_is_parsed_into_its_own_table() {
        let t = "pos:\t0\nflags:\t02100002\n\
                 drm-driver:\txe\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t42\n\
                 drm-engine-rcs:\t1500 ns\ndrm-engine-capacity-rcs:\t2\n\
                 drm-cycles-ccs:\t900\ndrm-total-cycles-ccs:\t1800\ndrm-maxfreq-ccs:\t800 MHz\n\
                 drm-total-vram0:\t4 MiB\ndrm-resident-vram0:\t2 MiB\ndrm-shared-vram0:\t1 MiB\n\
                 drm-active-vram0:\t512 KiB\ndrm-purgeable-vram0:\t1 GiB\n\
                 drm-memory-gtt:\t8 KiB\nunrelated line\n";
        let c = drm_fdinfo(t).unwrap();
        assert_eq!(
            (c.driver.as_str(), c.pdev.as_str(), c.client_id),
            ("xe", "0000:03:00.0", 42)
        );
        assert_eq!(c.engines, BTreeMap::from([("rcs".into(), 1500)]));
        assert_eq!(c.capacity, BTreeMap::from([("rcs".into(), 2)]));
        assert_eq!(c.cycles, BTreeMap::from([("ccs".into(), 900)]));
        assert_eq!(c.total_cycles, BTreeMap::from([("ccs".into(), 1800)]));
        assert_eq!(c.max_hz, BTreeMap::from([("ccs".into(), 800_000_000)]));
        assert_eq!(
            c.memory,
            BTreeMap::from([
                (("total", "vram0".to_owned()), 4 << 20),
                (("resident", "vram0".to_owned()), 2 << 20),
                (("shared", "vram0".to_owned()), 1 << 20),
                (("active", "vram0".to_owned()), 512 * 1024),
                (("purgeable", "vram0".to_owned()), 1 << 30),
                // The older name of resident memory.
                (("resident", "gtt".to_owned()), 8 * 1024),
            ])
        );
    }

    #[test]
    fn a_file_is_a_drm_client_only_with_a_valid_client_id() {
        for text in [
            "pos: 0\nflags: 2\n",
            "drm-client-id:\tnot-a-number\ndrm-driver:\txe\n",
            "",
        ] {
            assert!(drm_fdinfo(text).is_none(), "{text:?}");
        }
        assert_eq!(drm_fdinfo("drm-client-id: 0\n").unwrap().client_id, 0);
    }

    #[test]
    fn values_that_cannot_be_read_honestly_are_dropped_not_guessed() {
        let c = drm_fdinfo(
            "drm-client-id: 1\n\
             drm-engine-rcs: 5 ms\ndrm-engine-bcs: lots ns\n\
             drm-engine-capacity-rcs: two\n\
             drm-cycles-rcs: x\ndrm-total-cycles-rcs: y\n\
             drm-maxfreq-rcs: 5 THz\n\
             drm-total-system0: 5 parsecs\ndrm-resident-system0: many\n\
             drm-totalsystem0: 7\ndrm-other-system0: 7\n",
        )
        .unwrap();
        assert!(c.engines.is_empty() && c.capacity.is_empty());
        assert!(c.cycles.is_empty() && c.total_cycles.is_empty() && c.max_hz.is_empty());
        assert!(c.memory.is_empty(), "{:?}", c.memory);
    }

    #[test]
    fn frequencies_and_sizes_accept_the_units_the_kernel_writes() {
        let hz = |v: &str| {
            drm_fdinfo(&format!("drm-client-id: 1\ndrm-maxfreq-x: {v}\n"))
                .unwrap()
                .max_hz
                .get("x")
                .copied()
        };
        assert_eq!(hz("300"), Some(300));
        assert_eq!(hz("300 Hz"), Some(300));
        assert_eq!(hz("300 KHz"), Some(300_000));
        assert_eq!(hz("300 MHz"), Some(300_000_000));
        assert_eq!(hz("18446744073709551615 MHz"), None, "no wrapping");
        let bytes = |v: &str| {
            drm_fdinfo(&format!("drm-client-id: 1\ndrm-total-r: {v}\n"))
                .unwrap()
                .memory_of("total")
        };
        assert_eq!(bytes("7"), Some(7));
        assert_eq!(bytes("7 KiB"), Some(7 << 10));
        assert_eq!(bytes("7 MiB"), Some(7 << 20));
        assert_eq!(bytes("7 GiB"), Some(7 << 30));
        assert_eq!(bytes("18446744073709551615 GiB"), Some(u64::MAX));
    }

    #[test]
    fn memory_of_adds_the_regions_of_one_category_only() {
        let c = drm_fdinfo(
            "drm-client-id: 1\ndrm-resident-a: 1 KiB\ndrm-resident-b: 2 KiB\n\
             drm-total-a: 100 KiB\ndrm-resident-c: 18446744073709551615\n",
        )
        .unwrap();
        assert_eq!(c.memory_of("resident"), Some(u64::MAX), "saturates");
        assert_eq!(c.memory_of("total"), Some(100 << 10));
        assert_eq!(c.memory_of("active"), None);
    }

    /// One process holding one DRM file.
    fn client(fs: &MemoryKernelFs, pid: u32, fd: u32, node: &str, fdinfo: &str) {
        fs.file(
            &format!("/proc/{pid}/stat"),
            format!("{pid} (app) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 500 0 0\n"),
        );
        fs.link(&format!("/proc/{pid}/fd/{fd}"), node);
        fs.file(&format!("/proc/{pid}/fdinfo/{fd}"), fdinfo);
    }

    fn info(id: u32, pdev: &str, lines: &str) -> String {
        format!("drm-driver:\txe\ndrm-pdev:\t{pdev}\ndrm-client-id:\t{id}\n{lines}")
    }

    fn scanned(
        fs: &MemoryKernelFs,
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
        skip: &[String],
    ) -> Scan {
        rates.begin();
        let s = scan(fs, rates, Timestamp::from_millis(secs * 1000), skip);
        rates.sweep();
        s
    }

    fn edges(s: &Scan) -> Vec<EdgeUpdate> {
        let mut patch = GraphPatch::new(CollectorId("gpu"), 1, Timestamp::from_millis(1000));
        s.edges(&mut patch);
        let mut e = patch.edges;
        e.sort_by_key(|e| e.key.source.to_string());
        e
    }

    fn edge_metric(e: &EdgeUpdate, key: &str) -> Option<Metric> {
        e.metrics.iter().find(|(k, _)| *k == key).map(|(_, m)| *m)
    }

    fn device_node(s: &Scan, classes: &[(&'static str, u64)]) -> rtop_core::Node {
        let mut n = NodeUpdate::new(EntityKind::Gpu, gpu_id(DEV));
        s.device(&mut n, DEV, classes);
        node_of(n)
    }

    fn pending() -> Option<Metric> {
        Some(Metric::unavailable(Unavailable::Pending))
    }

    #[test]
    fn engine_time_is_a_share_of_the_interval_divided_over_the_classs_engines() {
        let fs = MemoryKernelFs::new();
        let at = |ns: u64| {
            info(
                1,
                DEV,
                &format!(
                    "drm-engine-rcs:\t{ns} ns\ndrm-engine-vcs:\t{ns} ns\ndrm-engine-capacity-vcs:\t2\n"
                ),
            )
        };
        client(&fs, 7, 3, "/dev/dri/renderD128", &at(0));
        let mut rates = RateTracker::new();
        let first = scanned(&fs, &mut rates, 1, &[]);
        assert_eq!(
            edge_metric(&edges(&first)[0], "gpu_usage_percent"),
            pending()
        );
        // 300 ms in 2 s: 15 % of one engine, 7.5 % of each of two.
        fs.file("/proc/7/fdinfo/3", at(300_000_000));
        let s = scanned(&fs, &mut rates, 3, &[]);
        let e = &edges(&s)[0];
        assert_eq!(
            [
                edge_metric(e, "render_usage_percent"),
                edge_metric(e, "video_usage_percent"),
                edge_metric(e, "gpu_usage_percent"),
            ]
            .map(|m| m.and_then(|m| m.as_f64())),
            [Some(15.0), Some(7.5), Some(15.0)]
        );
        assert_eq!(e.key.target, gpu_id(DEV));
    }

    #[test]
    fn cycles_are_measured_against_elapsed_cycles_else_the_top_clock() {
        let fs = MemoryKernelFs::new();
        let at = |s: u64| {
            info(
                2,
                DEV,
                &format!(
                    "drm-cycles-ccs:\t{}\ndrm-total-cycles-ccs:\t{}\n\
                     drm-cycles-fragment:\t{}\ndrm-maxfreq-fragment:\t1 KHz\n\
                     drm-cycles-gfx:\t{}\ndrm-total-cycles-gfx:\t0\n\
                     drm-cycles-dma:\t{}\ndrm-cycles-jpeg:\t{}\n\
                     drm-total-cycles-jpeg:\t{}\ndrm-engine-capacity-jpeg:\t4\n\
                     drm-engine-rcs:\t{} ns\ndrm-cycles-rcs:\t{}\ndrm-total-cycles-rcs:\t{}\n",
                    100 * s,
                    400 * s,
                    250 * s,
                    10 * s,
                    10 * s,
                    30 * s,
                    120 * s,
                    100_000_000 * s,
                    9 * s,
                    9 * s
                ),
            )
        };
        client(&fs, 7, 3, "/dev/dri/renderD128", &at(0));
        let mut rates = RateTracker::new();
        scanned(&fs, &mut rates, 1, &[]);
        fs.file("/proc/7/fdinfo/3", at(1));
        let s = scanned(&fs, &mut rates, 2, &[]);
        let e = &edges(&s)[0];
        let v = |k| edge_metric(e, k).and_then(|m| m.as_f64());
        assert_eq!(v("compute_usage_percent"), Some(25.0), "100 of 400 cycles");
        assert_eq!(v("fragment_usage_percent"), Some(25.0), "250 of 1000 Hz");
        assert_eq!(
            edge_metric(e, "gfx_usage_percent"),
            pending(),
            "no cycles elapsed: no share"
        );
        assert!(
            edge_metric(e, "dma_usage_percent").is_none(),
            "cycles without a clock to compare with"
        );
        assert_eq!(
            v("render_usage_percent"),
            Some(10.0),
            "engine time wins over cycles"
        );
        assert_eq!(
            v("jpeg_usage_percent"),
            Some(6.25),
            "25 % of the cycles over four engines"
        );
    }

    #[test]
    fn a_client_is_counted_once_and_belongs_to_the_lowest_pid_holding_it() {
        let fs = MemoryKernelFs::new();
        let at = |ns: u64| {
            info(
                5,
                DEV,
                &format!("drm-engine-rcs:\t{ns} ns\ndrm-resident-system0:\t4 KiB\n"),
            )
        };
        for pid in [9, 7] {
            client(&fs, pid, 3, "/dev/dri/renderD128", &at(0));
        }
        // The same client again, through a second descriptor of pid 7.
        fs.link("/proc/7/fd/4", "/dev/dri/renderD128");
        fs.file("/proc/7/fdinfo/4", at(0));
        let mut rates = RateTracker::new();
        scanned(&fs, &mut rates, 1, &[]);
        for pid in [9, 7] {
            fs.file(&format!("/proc/{pid}/fdinfo/3"), at(100_000_000));
        }
        fs.file("/proc/7/fdinfo/4", at(100_000_000));
        let s = scanned(&fs, &mut rates, 2, &[]);
        let e = edges(&s);
        assert_eq!(e.len(), 2);
        let of = |pid: u32| {
            e.iter()
                .find(|e| e.key.source.key().starts_with(&format!("{pid}:")))
                .unwrap()
        };
        assert_eq!(
            edge_metric(of(7), "gpu_usage_percent").and_then(|m| m.as_f64()),
            Some(10.0)
        );
        assert_eq!(
            edge_metric(of(7), "gpu_memory_bytes").and_then(|m| m.as_f64()),
            Some(4096.0)
        );
        assert_eq!(
            edge_metric(of(9), "gpu_usage_percent"),
            Some(Metric::unavailable(Unavailable::NotMeasurable))
        );
        assert_eq!(
            edge_metric(of(9), "gpu_memory_bytes"),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
        let n = device_node(&s, &[]);
        assert_eq!(n.f64("client_processes"), Some(2.0));
        assert_eq!(
            n.f64("client_memory_resident_bytes"),
            Some(4096.0),
            "once, not twice"
        );
    }

    #[test]
    fn devices_the_caller_covers_and_files_that_are_not_clients_are_ignored() {
        let fs = MemoryKernelFs::new();
        client(&fs, 7, 3, "/dev/dri/renderD128", &info(1, DEV, ""));
        // Not a DRM node, a node without client accounting, and an
        // unreadable descriptor.
        fs.link("/proc/7/fd/4", "/dev/null");
        fs.link("/proc/7/fd/5", "/dev/dri/card0");
        fs.file("/proc/7/fdinfo/5", "pos: 0\nflags: 02\n");
        fs.link("/proc/7/fd/6", "/dev/dri/card1");
        fs.dir("/proc/not-a-pid/fd");
        fs.file("/proc/stat", "x");
        let mut rates = RateTracker::new();
        assert_eq!(edges(&scanned(&fs, &mut rates, 1, &[])).len(), 1);
        // NVML already accounts for this device.
        let s = scanned(&fs, &mut rates, 1, &[DEV.to_owned()]);
        assert!(edges(&s).is_empty());
        assert_eq!(device_node(&s, &[]).f64("client_processes"), Some(0.0));
    }

    #[test]
    fn a_device_off_the_pci_bus_is_found_through_its_class_directory() {
        let fs = MemoryKernelFs::new();
        client(&fs, 7, 3, "/dev/dri/renderD130", &info(1, "", ""));
        let mut rates = RateTracker::new();
        // Sysfs does not say which device the node belongs to: skipped.
        assert!(edges(&scanned(&fs, &mut rates, 1, &[])).is_empty());
        fs.link("/sys/class/drm/renderD130/device", "../../../fb000000.gpu");
        let e = edges(&scanned(&fs, &mut rates, 1, &[]));
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].key.target, gpu_id("fb000000.gpu"));
        // Accel nodes are looked up under their own class.
        client(&fs, 8, 3, "/dev/accel/accel0", &info(2, "", ""));
        fs.link("/sys/class/accel/accel0/device", "../../../0000:00:0b.0");
        let e = edges(&scanned(&fs, &mut rates, 1, &[]));
        assert!(e.iter().any(|e| e.key.target == gpu_id("0000:00:0b.0")));
    }

    #[test]
    fn a_process_whose_identity_cannot_be_read_is_not_attributed() {
        let fs = MemoryKernelFs::new();
        client(&fs, 7, 3, "/dev/dri/renderD128", &info(1, DEV, ""));
        fs.file("/proc/7/stat", "garbage");
        assert!(edges(&scanned(&fs, &mut RateTracker::new(), 1, &[])).is_empty());
    }

    #[test]
    fn totals_are_estimates_only_when_a_process_could_not_be_listed() {
        let fs = MemoryKernelFs::new();
        let at = |ns: u64| info(1, DEV, &format!("drm-engine-rcs:\t{ns} ns\n"));
        client(&fs, 7, 3, "/dev/dri/renderD128", &at(0));
        fs.dir("/proc/8/task");
        let mut rates = RateTracker::new();
        scanned(&fs, &mut rates, 1, &[]);
        fs.file("/proc/7/fdinfo/3", at(500_000_000));
        // pid 8 vanished (no fd directory): that is not a permission gap.
        let s = scanned(&fs, &mut rates, 2, &[]);
        let n = device_node(&s, &[]);
        assert_eq!(n.f64("render_usage_percent"), Some(50.0));
        assert!(matches!(
            n.metric("render_usage_percent"),
            Some(Metric::Valid(_))
        ));
        assert!(n.attr("client_scope").is_none());
        fs.fail("/proc/8/fd", rtop_linux::KernelError::PermissionDenied);
        let s = scanned(&fs, &mut rates, 3, &[]);
        let n = device_node(&s, &[]);
        assert!(matches!(
            n.metric("render_usage_percent"),
            Some(Metric::Estimated(_))
        ));
        assert_eq!(
            n.attr("client_scope"),
            Some(&Attr::Text("only processes this user may inspect".into()))
        );
    }

    #[test]
    fn engine_classes_the_device_is_known_to_have_read_zero_when_idle() {
        let s = Scan::default();
        let n = device_node(&s, &[("render", 1), ("video", 2), ("mystery", 1)]);
        assert_eq!(n.f64("client_processes"), Some(0.0));
        assert_eq!(n.f64("render_usage_percent"), Some(0.0));
        assert_eq!(n.f64("video_usage_percent"), Some(0.0));
        assert_eq!(
            n.metrics.len(),
            3,
            "an engine class without a metric name is not published"
        );
        assert!(n.metric("client_memory_total_bytes").is_none());
    }

    #[test]
    fn engines_with_unnamed_classes_stay_out_of_the_edges_but_count_for_usage() {
        let fs = MemoryKernelFs::new();
        let at = |ns: u64| info(1, DEV, &format!("drm-engine-mystery:\t{ns} ns\n"));
        client(&fs, 7, 3, "/dev/dri/renderD128", &at(0));
        let mut rates = RateTracker::new();
        scanned(&fs, &mut rates, 1, &[]);
        fs.file("/proc/7/fdinfo/3", at(200_000_000));
        let s = scanned(&fs, &mut rates, 2, &[]);
        let e = &edges(&s)[0];
        assert_eq!(
            edge_metric(e, "gpu_usage_percent").and_then(|m| m.as_f64()),
            Some(20.0)
        );
        assert_eq!(e.metrics.len(), 2);
        assert_eq!(
            device_node(&s, &[]).metrics.len(),
            1,
            "only client_processes"
        );
    }

    #[test]
    fn the_shares_of_a_processs_clients_add_up_but_never_beyond_a_hundred() {
        let fs = MemoryKernelFs::new();
        let at = |id: u32, ns: u64| info(id, DEV, &format!("drm-engine-rcs:\t{ns} ns\n"));
        client(&fs, 7, 3, "/dev/dri/renderD128", &at(1, 0));
        fs.link("/proc/7/fd/4", "/dev/dri/renderD128");
        fs.file("/proc/7/fdinfo/4", at(2, 0));
        let mut rates = RateTracker::new();
        scanned(&fs, &mut rates, 1, &[]);
        for (fd, id, ns) in [(3, 1, 300_000_000), (4, 2, 400_000_000)] {
            fs.file(&format!("/proc/7/fdinfo/{fd}"), at(id, ns));
        }
        let s = scanned(&fs, &mut rates, 2, &[]);
        let render =
            |e: &EdgeUpdate| edge_metric(e, "render_usage_percent").and_then(|m| m.as_f64());
        assert_eq!(render(&edges(&s)[0]), Some(70.0));
        assert_eq!(device_node(&s, &[]).f64("render_usage_percent"), Some(70.0));
        for (fd, id, ns) in [(3, 1, 900_000_000), (4, 2, 1_100_000_000)] {
            fs.file(&format!("/proc/7/fdinfo/{fd}"), at(id, ns));
        }
        let s = scanned(&fs, &mut rates, 3, &[]);
        assert_eq!(render(&edges(&s)[0]), Some(100.0));
        assert_eq!(
            device_node(&s, &[]).f64("render_usage_percent"),
            Some(100.0)
        );
    }

    #[test]
    fn devices_whose_clients_were_not_scanned_say_not_collected() {
        let mut n = NodeUpdate::new(EntityKind::Gpu, gpu_id(DEV));
        not_collected(&mut n, &[("render", 1), ("compute", 1), ("mystery", 3)]);
        let n = node_of(n);
        for key in ["render_usage_percent", "compute_usage_percent"] {
            assert_eq!(
                n.metric(key).copied(),
                Some(Metric::unavailable(Unavailable::NotCollected)),
                "{key}"
            );
        }
        assert_eq!(n.metrics.len(), 2);
    }

    #[test]
    fn every_engine_class_has_its_metric_name() {
        let named = [
            ("render", "render_usage_percent"),
            ("rcs", "render_usage_percent"),
            ("copy", "copy_usage_percent"),
            ("bcs", "copy_usage_percent"),
            ("video", "video_usage_percent"),
            ("vcs", "video_usage_percent"),
            ("video-enhance", "video_enhance_usage_percent"),
            ("vecs", "video_enhance_usage_percent"),
            ("compute", "compute_usage_percent"),
            ("ccs", "compute_usage_percent"),
            ("fragment", "fragment_usage_percent"),
            ("vertex-tiler", "vertex_tiler_usage_percent"),
            ("gfx", "gfx_usage_percent"),
            ("dma", "dma_usage_percent"),
            ("dec", "dec_usage_percent"),
            ("enc", "enc_usage_percent"),
            ("jpeg", "jpeg_usage_percent"),
        ];
        for (class, metric) in named {
            assert_eq!(engine_metric(class), Some(metric), "{class}");
        }
        assert_eq!(engine_metric("tensor"), None);
    }
}
