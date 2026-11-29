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

use super::{gpu_id, identity_of};
use crate::SMALL;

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
    Some(match class {
        "render" => "render_usage_percent",
        "copy" => "copy_usage_percent",
        "video" => "video_usage_percent",
        "video-enhance" => "video_enhance_usage_percent",
        "compute" => "compute_usage_percent",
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
    /// Engines of a class, where more than one.
    pub capacity: BTreeMap<String, u64>,
    /// Bytes per `(category, region)`; categories are those of [`MEMORY`].
    pub memory: BTreeMap<(&'static str, String), u64>,
}

impl DrmClient {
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
        Some("KiB") => 1024,
        Some("MiB") => 1 << 20,
        Some("GiB") => 1 << 30,
        _ => 1,
    };
    Some(n.saturating_mul(multiplier))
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
        if k == "drm-client-id" {
            c.client_id = v.parse().ok()?;
            have_id = true;
        } else if k == "drm-pdev" {
            c.pdev = v.to_owned();
        } else if k == "drm-driver" {
            c.driver = v.to_owned();
        } else if let Some(class) = k.strip_prefix("drm-engine-capacity-") {
            if let Ok(n) = v.parse() {
                c.capacity.insert(class.to_owned(), n);
            }
        } else if let Some(engine) = k.strip_prefix("drm-engine-") {
            if let Some(ns) = v.strip_suffix(" ns").and_then(|n| n.trim().parse().ok()) {
                c.engines.insert(engine.to_owned(), ns);
            }
        } else if let Some((category, region)) = memory_key(k)
            && let Some(n) = bytes(v)
        {
            c.memory.insert((category, region.to_owned()), n);
        }
    }
    (have_id && !c.pdev.is_empty()).then_some(c)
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
    for name in fs.read_dir("/proc").unwrap_or_default() {
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let fds = match fs.read_dir(&format!("/proc/{pid}/fd")) {
            Ok(fds) => fds,
            Err(e) => {
                out.partial |= e == KernelError::PermissionDenied;
                continue;
            }
        };
        let mut identity = None;
        for fd in fds {
            let device = fs
                .read_link(&format!("/proc/{pid}/fd/{fd}"))
                .is_ok_and(|l| l.starts_with("/dev/dri/") || l.starts_with("/dev/accel/"));
            if !device {
                continue;
            }
            let Some(c) = fs
                .read_string(&format!("/proc/{pid}/fdinfo/{fd}"), SMALL)
                .ok()
                .and_then(|t| drm_fdinfo(&t))
            else {
                continue;
            };
            if skip.contains(&c.pdev) {
                continue;
            }
            let Some(id) = identity.or_else(|| identity_of(fs, pid)) else {
                break;
            };
            identity = Some(id);
            let device = out.devices.entry(c.pdev.clone()).or_default();
            device.1.insert(id);
            let process = out.processes.entry((id, c.pdev.clone())).or_default();
            if !seen.insert((c.pdev.clone(), c.client_id)) {
                continue;
            }
            let mut busy = Busy::new();
            for (class, ns) in &c.engines {
                let key = (format!("{}:{}", c.pdev, c.client_id), class.clone());
                let capacity = c.capacity.get(class).copied().unwrap_or(1).max(1);
                // Nanoseconds per second over the class's engines.
                let percent = rates
                    .observe(key, *ns, now, CounterWidth::Bits64)
                    .ok()
                    .map(|r| (r / 1e7 / capacity as f64).min(100.0));
                add(&mut busy, class, percent);
            }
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
