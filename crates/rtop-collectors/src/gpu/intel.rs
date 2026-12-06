// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for measuring integrated GPU load,
// clocks and throttling on Linux for its clients. If your team needs
// expertise in GPU observability then you can procure our services by sending
// an email to info@swedishembedded.com.

//! Intel GPUs driven by `i915`: per-GT load, clocks and throttle reasons,
//! engines, and for integrated parts the package they share.
//!
//! Load is derived from RC6, the GT's idle state: the share of the interval a
//! GT was not in it. It covers every user of the GPU and needs no privilege,
//! but counts a powered GT as busy, so it is published as an estimate.

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{Metric, NodeUpdate, Timestamp, Unavailable, Value};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use super::{package, pci};
use crate::rapl;

/// Metric keys of one GT.
struct Gt {
    dir: &'static str,
    awake: &'static str,
    /// `(metric, sysfs file)`.
    clocks: [(&'static str, &'static str); 9],
}

macro_rules! gt {
    ($gt:literal) => {
        Gt {
            dir: $gt,
            awake: concat!($gt, "_awake_percent"),
            clocks: [
                (concat!($gt, "_frequency_mhz"), "rps_act_freq_mhz"),
                (concat!($gt, "_requested_frequency_mhz"), "rps_cur_freq_mhz"),
                (concat!($gt, "_punit_frequency_mhz"), "punit_req_freq_mhz"),
                (concat!($gt, "_min_frequency_mhz"), "rps_min_freq_mhz"),
                (concat!($gt, "_max_frequency_mhz"), "rps_max_freq_mhz"),
                (concat!($gt, "_boost_frequency_mhz"), "rps_boost_freq_mhz"),
                (concat!($gt, "_rp0_frequency_mhz"), "rps_RP0_freq_mhz"),
                (concat!($gt, "_rp1_frequency_mhz"), "rps_RP1_freq_mhz"),
                (concat!($gt, "_rpn_frequency_mhz"), "rps_RPn_freq_mhz"),
            ],
        }
    };
}

const GTS: [Gt; 2] = [gt!("gt0"), gt!("gt1")];

/// Engine classes of `drm_i915_gem_engine_class`, as fdinfo names them.
const CLASSES: [&str; 5] = ["render", "copy", "video", "video-enhance", "compute"];

/// What a client scan can add up for this device.
#[derive(Debug, Default)]
pub struct Engines {
    /// Class and the number of engines of it.
    pub classes: Vec<(&'static str, u64)>,
}

pub fn sample(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    d: &pci::Device,
    card: &str,
    domains: &[rapl::Domain],
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) -> Engines {
    let base = format!("/sys/class/drm/{card}");
    clocks(fs, n, &base, &CARD_CLOCKS);
    let mut load = Load::default();
    // None until a GT reports throttle reasons at all.
    let mut reasons: Option<Vec<String>> = None;
    for gt in &GTS {
        let dir = format!("{base}/gt/{}", gt.dir);
        let Ok(mut files) = fs.read_dir(&dir) else {
            continue;
        };
        files.sort();
        if let Ok(ms) = fs.read_u64(&format!("{dir}/rc6_residency_ms")) {
            let key = (d.pci.clone(), gt.awake.into());
            n.push_metric(gt.awake, load.awake(rates, key, ms, now));
        }
        clocks(fs, n, &dir, &gt.clocks);
        if let Some(set) = throttle_reasons(fs, &dir, gt.dir, &files) {
            reasons.get_or_insert_default().extend(set);
        }
    }
    n.push_metric("gpu_usage_percent", load.usage());
    push_reasons(n, reasons);
    let engines = engines(fs, n, &base);
    if d.integrated() {
        package::sample(fs, n, &d.pci, domains, rates, now);
        // RAPL's "uncore" domain meters the integrated graphics.
        if let Some(domain) = domains.iter().find(|d| d.name == "uncore") {
            let key = (d.pci.clone(), "uncore_energy".into());
            n.push_metric("power_w", rapl::power(fs, domain, rates, key, now));
        }
    }
    engines
}

/// A GPU's load from its GTs' idle residency: the busiest GT's share of
/// the interval outside its idle state.
#[derive(Debug, Default)]
pub(super) struct Load {
    busiest: Option<f64>,
    pending: bool,
}

impl Load {
    /// The load of a GT whose cumulative idle residency is `idle_ms`.
    pub(super) fn awake(
        &mut self,
        rates: &mut RateTracker<(String, String)>,
        key: (String, String),
        idle_ms: u64,
        now: Timestamp,
    ) -> Metric {
        // Milliseconds idle per second; a tenth of that is the idle share.
        match rates.observe(key, idle_ms, now, CounterWidth::Bits64) {
            Ok(idle) => {
                let awake = (100.0 - idle / 10.0).clamp(0.0, 100.0);
                self.busiest = Some(self.busiest.map_or(awake, |b| b.max(awake)));
                Metric::Estimated(Value::F64(awake))
            }
            Err(e) => {
                self.pending = true;
                Metric::unavailable(e.into())
            }
        }
    }

    /// The GPU's load: its busiest GT's, once one was measured.
    pub(super) fn usage(&self) -> Metric {
        match self.busiest {
            Some(b) => Metric::Estimated(Value::F64(b)),
            None if self.pending => Metric::unavailable(Unavailable::Pending),
            None => Metric::unavailable(Unavailable::NotMeasurable),
        }
    }
}

/// The throttle reasons set (`none` when the GTs report reasons but none is
/// set); nothing when no GT reports any.
pub(super) fn push_reasons(n: &mut NodeUpdate, reasons: Option<Vec<String>>) {
    if let Some(reasons) = reasons {
        let text = if reasons.is_empty() {
            "none".to_owned()
        } else {
            reasons.join(",")
        };
        n.push_attr("clock_event_reasons", text);
    }
}

/// Card-wide clocks: `(metric, sysfs file)`.
const CARD_CLOCKS: [(&str, &str); 5] = [
    ("frequency_mhz", "gt_act_freq_mhz"),
    ("frequency_requested_mhz", "gt_cur_freq_mhz"),
    ("frequency_min_mhz", "gt_min_freq_mhz"),
    ("frequency_max_mhz", "gt_max_freq_mhz"),
    ("frequency_boost_mhz", "gt_boost_freq_mhz"),
];

/// The clocks of `table` that `dir` has, in MHz.
fn clocks(fs: &dyn KernelFs, n: &mut NodeUpdate, dir: &str, table: &[(&'static str, &str)]) {
    for (key, file) in table {
        if let Ok(v) = fs.read_u64(&format!("{dir}/{file}")) {
            n.push_metric(key, Metric::f64(v as f64));
        }
    }
}

/// The throttle reasons set on GT `gt` (`<gt>_<reason>`), or `None` when
/// it reports none at all; `status` only says that another one is set.
fn throttle_reasons(
    fs: &dyn KernelFs,
    dir: &str,
    gt: &str,
    files: &[String],
) -> Option<Vec<String>> {
    let reasons: Vec<&str> = files
        .iter()
        .filter_map(|f| f.strip_prefix("throttle_reason_"))
        .collect();
    (!reasons.is_empty()).then(|| {
        reasons
            .into_iter()
            .filter(|r| *r != "status")
            .filter(|r| fs.read_u64(&format!("{dir}/throttle_reason_{r}")) == Ok(1))
            .map(|r| format!("{gt}_{r}"))
            .collect()
    })
}

/// The engine list and capabilities of `…/cardN/engine`.
fn engines(fs: &dyn KernelFs, n: &mut NodeUpdate, base: &str) -> Engines {
    let mut names = fs.read_dir(&format!("{base}/engine")).unwrap_or_default();
    names.sort();
    let mut capabilities = Vec::new();
    let mut count = [0u64; CLASSES.len()];
    for e in &names {
        let attr = |f: &str| fs.read_attr(&format!("{base}/engine/{e}/{f}")).ok();
        if let Some(class) = attr("class").and_then(|c| c.parse::<usize>().ok())
            && let Some(c) = count.get_mut(class)
        {
            *c += 1;
        }
        if let Some(c) = attr("capabilities").filter(|c| !c.is_empty()) {
            capabilities.push(format!("{e}: {c}"));
        }
    }
    if !names.is_empty() {
        n.push_attr(
            "engines",
            rtop_core::text::sanitize(&names.join(" ")).into_owned(),
        );
    }
    if !capabilities.is_empty() {
        n.push_attr(
            "engine_capabilities",
            rtop_core::text::sanitize(&capabilities.join("; ")).into_owned(),
        );
    }
    Engines {
        classes: CLASSES
            .into_iter()
            .zip(count)
            .filter(|(_, c)| *c > 0)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{Attr, EntityId, EntityKind};
    use rtop_linux::{KernelError, MemoryKernelFs};

    const CARD: &str = "/sys/class/drm/card0";

    fn device(pci: &str) -> pci::Device {
        pci::Device {
            pci: pci.into(),
            dir: format!("{CARD}/device"),
            vendor_id: "0x8086".into(),
            device_id: "0x7d55".into(),
            driver: "i915".into(),
        }
    }

    fn run(
        fs: &MemoryKernelFs,
        d: &pci::Device,
        domains: &[rapl::Domain],
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
    ) -> (rtop_core::Node, Engines) {
        let mut n = NodeUpdate::new(EntityKind::Gpu, EntityId::new(EntityKind::Gpu, &d.pci));
        let e = sample(
            fs,
            &mut n,
            d,
            "card0",
            domains,
            rates,
            Timestamp::from_millis(secs * 1000),
        );
        (node_of(n), e)
    }

    fn rc6(fs: &MemoryKernelFs, gt: &str, ms: u64) {
        fs.file(
            &format!("{CARD}/gt/{gt}/rc6_residency_ms"),
            format!("{ms}\n"),
        );
    }

    fn unavailable(n: &rtop_core::Node, key: &str) -> Option<Unavailable> {
        match n.metric(key) {
            Some(Metric::Unavailable(u)) => Some(*u),
            _ => None,
        }
    }

    #[test]
    fn card_level_clocks_are_published_when_the_driver_has_them() {
        let fs = MemoryKernelFs::new();
        for (f, v) in [
            ("gt_act_freq_mhz", 900),
            ("gt_cur_freq_mhz", 950),
            ("gt_min_freq_mhz", 100),
            ("gt_max_freq_mhz", 2250),
            ("gt_boost_freq_mhz", 2200),
        ] {
            fs.file(&format!("{CARD}/{f}"), format!("{v}\n"));
        }
        let (n, _) = run(
            &fs,
            &device("0000:03:00.0"),
            &[],
            &mut RateTracker::new(),
            1,
        );
        assert_eq!(
            [
                "frequency_mhz",
                "frequency_requested_mhz",
                "frequency_min_mhz",
                "frequency_max_mhz",
                "frequency_boost_mhz"
            ]
            .map(|k| n.f64(k)),
            [
                Some(900.0),
                Some(950.0),
                Some(100.0),
                Some(2250.0),
                Some(2200.0)
            ]
        );
        let (n, _) = run(
            &MemoryKernelFs::new(),
            &device("0000:03:00.0"),
            &[],
            &mut RateTracker::new(),
            1,
        );
        assert!(n.metric("frequency_mhz").is_none());
    }

    #[test]
    fn load_is_the_time_a_gt_was_awake_and_the_busiest_gt_leads() {
        let fs = MemoryKernelFs::new();
        // gt0 is idle 900 ms of the next second, gt1 only 250 ms.
        rc6(&fs, "gt0", 1_000);
        rc6(&fs, "gt1", 2_000);
        let d = device("0000:03:00.0");
        let mut rates = RateTracker::new();
        let (first, _) = run(&fs, &d, &[], &mut rates, 1);
        assert_eq!(
            unavailable(&first, "gt0_awake_percent"),
            Some(Unavailable::Pending)
        );
        assert_eq!(
            unavailable(&first, "gpu_usage_percent"),
            Some(Unavailable::Pending)
        );
        rc6(&fs, "gt0", 1_900);
        rc6(&fs, "gt1", 2_250);
        let (n, _) = run(&fs, &d, &[], &mut rates, 2);
        assert_eq!(
            [
                "gt0_awake_percent",
                "gt1_awake_percent",
                "gpu_usage_percent"
            ]
            .map(|k| n.f64(k)),
            [Some(10.0), Some(75.0), Some(75.0)]
        );
        assert!(matches!(
            n.metric("gpu_usage_percent"),
            Some(Metric::Estimated(_))
        ));
        assert!(matches!(
            n.metric("gt1_awake_percent"),
            Some(Metric::Estimated(_))
        ));
        // And the other way round: the lower-numbered GT is the busy one.
        rc6(&fs, "gt0", 1_900);
        rc6(&fs, "gt1", 3_250);
        let (n, _) = run(&fs, &d, &[], &mut rates, 3);
        assert_eq!(n.f64("gpu_usage_percent"), Some(100.0));
    }

    #[test]
    fn residency_beyond_the_interval_never_gives_a_negative_load() {
        let fs = MemoryKernelFs::new();
        rc6(&fs, "gt0", 0);
        let d = device("0000:03:00.0");
        let mut rates = RateTracker::new();
        run(&fs, &d, &[], &mut rates, 1);
        rc6(&fs, "gt0", 1_500);
        let (n, _) = run(&fs, &d, &[], &mut rates, 2);
        assert_eq!(n.f64("gt0_awake_percent"), Some(0.0));
        assert_eq!(n.f64("gpu_usage_percent"), Some(0.0));
    }

    #[test]
    fn a_residency_counter_that_goes_back_is_a_reset_and_the_headline_waits() {
        let fs = MemoryKernelFs::new();
        rc6(&fs, "gt0", 5_000);
        let d = device("0000:03:00.0");
        let mut rates = RateTracker::new();
        run(&fs, &d, &[], &mut rates, 1);
        rc6(&fs, "gt0", 10);
        let (n, _) = run(&fs, &d, &[], &mut rates, 2);
        assert_eq!(
            unavailable(&n, "gt0_awake_percent"),
            Some(Unavailable::CounterReset)
        );
        assert_eq!(
            unavailable(&n, "gpu_usage_percent"),
            Some(Unavailable::Pending)
        );
    }

    #[test]
    fn without_readable_residency_the_load_is_not_measurable() {
        let d = device("0000:03:00.0");
        let (n, _) = run(&MemoryKernelFs::new(), &d, &[], &mut RateTracker::new(), 1);
        assert_eq!(
            unavailable(&n, "gpu_usage_percent"),
            Some(Unavailable::NotMeasurable)
        );
        // A GT directory whose residency file cannot be read.
        let fs = MemoryKernelFs::new();
        fs.file(&format!("{CARD}/gt/gt0/rps_act_freq_mhz"), "900\n");
        fs.fail(
            &format!("{CARD}/gt/gt0/rc6_residency_ms"),
            KernelError::PermissionDenied,
        );
        let (n, _) = run(&fs, &d, &[], &mut RateTracker::new(), 1);
        assert!(n.metric("gt0_awake_percent").is_none());
        assert_eq!(
            unavailable(&n, "gpu_usage_percent"),
            Some(Unavailable::NotMeasurable)
        );
        assert_eq!(n.f64("gt0_frequency_mhz"), Some(900.0));
    }

    #[test]
    fn per_gt_clocks_use_their_own_metric_names() {
        let fs = MemoryKernelFs::new();
        let table = [
            ("rps_act_freq_mhz", "frequency_mhz", 900.0),
            ("rps_cur_freq_mhz", "requested_frequency_mhz", 910.0),
            ("punit_req_freq_mhz", "punit_frequency_mhz", 920.0),
            ("rps_min_freq_mhz", "min_frequency_mhz", 930.0),
            ("rps_max_freq_mhz", "max_frequency_mhz", 940.0),
            ("rps_boost_freq_mhz", "boost_frequency_mhz", 950.0),
            ("rps_RP0_freq_mhz", "rp0_frequency_mhz", 960.0),
            ("rps_RP1_freq_mhz", "rp1_frequency_mhz", 970.0),
            ("rps_RPn_freq_mhz", "rpn_frequency_mhz", 980.0),
        ];
        for (gt, offset) in [("gt0", 0.0), ("gt1", 1000.0)] {
            for (file, _, v) in table {
                fs.file(
                    &format!("{CARD}/gt/{gt}/{file}"),
                    format!("{}\n", v + offset),
                );
            }
        }
        let (n, _) = run(
            &fs,
            &device("0000:03:00.0"),
            &[],
            &mut RateTracker::new(),
            1,
        );
        for (gt, offset) in [("gt0", 0.0), ("gt1", 1000.0)] {
            for (_, metric, v) in table {
                assert_eq!(
                    n.f64(&format!("{gt}_{metric}")),
                    Some(v + offset),
                    "{gt} {metric}"
                );
            }
        }
    }

    #[test]
    fn throttle_reasons_name_the_gt_and_skip_the_summary_status() {
        let fs = MemoryKernelFs::new();
        for (gt, reason, on) in [
            ("gt0", "status", 1),
            ("gt0", "pl1", 1),
            ("gt0", "thermal", 0),
            ("gt1", "status", 1),
            ("gt1", "pl2", 1),
        ] {
            fs.file(
                &format!("{CARD}/gt/{gt}/throttle_reason_{reason}"),
                format!("{on}\n"),
            );
        }
        let d = device("0000:03:00.0");
        let (n, _) = run(&fs, &d, &[], &mut RateTracker::new(), 1);
        assert_eq!(n.text("clock_event_reasons"), Some("gt0_pl1,gt1_pl2"));
        fs.file(&format!("{CARD}/gt/gt0/throttle_reason_pl1"), "0\n");
        fs.file(&format!("{CARD}/gt/gt1/throttle_reason_pl2"), "garbage\n");
        let (n, _) = run(&fs, &d, &[], &mut RateTracker::new(), 1);
        assert_eq!(n.text("clock_event_reasons"), Some("none"));
        // A driver without throttle files says nothing at all.
        let fs = MemoryKernelFs::new();
        fs.file(&format!("{CARD}/gt/gt0/rps_act_freq_mhz"), "900\n");
        let (n, _) = run(&fs, &d, &[], &mut RateTracker::new(), 1);
        assert!(n.attr("clock_event_reasons").is_none());
    }

    #[test]
    fn engines_are_listed_with_their_capabilities_and_counted_by_class() {
        let fs = MemoryKernelFs::new();
        for (engine, class, capabilities) in [
            ("vcs1", "2", ""),
            ("rcs0", "0", ""),
            ("vcs0", "2", "hevc sfc"),
            ("ccs0", "4", "\x1b[1mcompute"),
            ("odd0", "not-a-class", ""),
            ("far0", "9", ""),
        ] {
            let base = format!("{CARD}/engine/{engine}");
            fs.file(&format!("{base}/class"), format!("{class}\n"));
            fs.file(&format!("{base}/capabilities"), format!("{capabilities}\n"));
        }
        fs.dir(&format!("{CARD}/engine/nofiles0"));
        let (n, engines) = run(
            &fs,
            &device("0000:03:00.0"),
            &[],
            &mut RateTracker::new(),
            1,
        );
        assert_eq!(
            n.text("engines"),
            Some("ccs0 far0 nofiles0 odd0 rcs0 vcs0 vcs1")
        );
        assert_eq!(
            n.attr("engine_capabilities"),
            Some(&Attr::Text("ccs0: \\x1b[1mcompute; vcs0: hevc sfc".into()))
        );
        assert_eq!(
            engines.classes,
            [("render", 1), ("video", 2), ("compute", 1)]
        );
    }

    #[test]
    fn no_engine_directory_means_no_engines() {
        let (n, engines) = run(
            &MemoryKernelFs::new(),
            &device("0000:03:00.0"),
            &[],
            &mut RateTracker::new(),
            1,
        );
        assert!(n.attr("engines").is_none() && n.attr("engine_capabilities").is_none());
        assert!(engines.classes.is_empty());
        // Engines without capabilities still list their names.
        let fs = MemoryKernelFs::new();
        fs.file(&format!("{CARD}/engine/rcs0/class"), "0\n");
        let (n, _) = run(
            &fs,
            &device("0000:03:00.0"),
            &[],
            &mut RateTracker::new(),
            1,
        );
        assert_eq!(n.text("engines"), Some("rcs0"));
        assert!(n.attr("engine_capabilities").is_none());
    }

    #[test]
    fn an_integrated_gpu_adds_the_package_and_its_own_uncore_power() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/meminfo", "MemTotal: 1000 kB\n");
        let energy = |uj: u64| {
            fs.file(
                "/sys/class/powercap/intel-rapl:0:1/energy_uj",
                format!("{uj}\n"),
            );
        };
        energy(1_000_000);
        let domains = [
            rapl::Domain {
                zone: "intel-rapl:0".into(),
                name: "package-0".into(),
            },
            rapl::Domain {
                zone: "intel-rapl:0:1".into(),
                name: "uncore".into(),
            },
        ];
        let d = device("0000:00:02.0");
        let mut rates = RateTracker::new();
        let (n, _) = run(&fs, &d, &domains, &mut rates, 1);
        assert_eq!(n.f64("shared_memory_total_bytes"), Some(1000.0 * 1024.0));
        assert_eq!(unavailable(&n, "power_w"), Some(Unavailable::Pending));
        energy(7_000_000);
        let (n, _) = run(&fs, &d, &domains, &mut rates, 3);
        assert_eq!(n.f64("power_w"), Some(3.0));
        // Without an uncore zone the GPU's own power is simply not there.
        let (n, _) = run(&fs, &d, &domains[..1], &mut RateTracker::new(), 1);
        assert!(n.metric("power_w").is_none());
        assert!(n.metric("shared_memory_total_bytes").is_some());
        // A card on another bus shares nothing with the package.
        let (n, _) = run(
            &fs,
            &device("0000:03:00.0"),
            &domains,
            &mut RateTracker::new(),
            1,
        );
        assert!(n.metric("power_w").is_none() && n.metric("shared_memory_total_bytes").is_none());
    }
}
