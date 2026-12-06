// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for measuring GPU load, clocks
// and throttling without disturbing the GPU for its clients. If your team
// needs expertise in GPU observability then you can procure our services by
// sending an email to info@swedishembedded.com.

//! Intel GPUs driven by `xe`: per-GT load, clocks and throttle reasons from
//! the driver's sysfs (`<device>/tile#/gt#/{gtidle,freq0,freq0/throttle}`).
//!
//! Load is the share of the interval a GT was outside its idle state (C6),
//! from the cumulative `gtidle/idle_residency_ms`; like `i915`'s RC6 it
//! covers every user and counts a powered GT as busy, so it is an estimate.
//!
//! Reading these files takes a runtime-PM reference and wakes a suspended
//! GPU. A device whose runtime PM status is `suspended` is therefore not
//! read at all: it is idle (load 0), its clocks are not measured, and its
//! residency baseline lapses so the first load after it wakes is measured
//! afresh rather than across the suspension.

use rtop_core::counter::RateTracker;
use rtop_core::{Metric, NodeUpdate, Timestamp};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use super::intel::{Load, push_reasons};
use super::pci;
use crate::sysfs::sorted_dir;

/// A GT's metric keys: its directory, load, and `(metric, freq0 file)`.
type Gt = (
    &'static str,
    &'static str,
    [(&'static str, &'static str); 6],
);

macro_rules! gt {
    ($gt:literal) => {
        (
            $gt,
            concat!($gt, "_awake_percent"),
            [
                (concat!($gt, "_frequency_mhz"), "act_freq"),
                (concat!($gt, "_requested_frequency_mhz"), "cur_freq"),
                (concat!($gt, "_min_frequency_mhz"), "min_freq"),
                (concat!($gt, "_max_frequency_mhz"), "max_freq"),
                (concat!($gt, "_rp0_frequency_mhz"), "rp0_freq"),
                (concat!($gt, "_rpn_frequency_mhz"), "rpn_freq"),
            ],
        )
    };
}

/// GT ids are numbered across tiles: the primary GT and, on parts with a
/// separate media GT, that one.
const GTS: [Gt; 2] = [gt!("gt0"), gt!("gt1")];

pub fn sample(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    d: &pci::Device,
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) {
    let status = fs.read_attr(&format!("{}/power/runtime_status", d.dir));
    if let Ok(status) = &status {
        n.push_attr("runtime_status", status.trim().to_owned());
    }
    if status.as_deref().map(str::trim) == Ok("suspended") {
        n.push_metric("gpu_usage_percent", Metric::f64(0.0));
        return;
    }
    let mut reading = Reading {
        rates,
        now,
        load: Load::default(),
        reasons: None,
    };
    for tile in sorted_dir(fs, &d.dir)
        .into_iter()
        .filter(|t| t.starts_with("tile"))
    {
        for gt in &GTS {
            let dir = format!("{}/{tile}/{}", d.dir, gt.0);
            if fs.read_dir(&dir).is_ok() {
                reading.gt(fs, n, &d.pci, &dir, gt);
            }
        }
    }
    let (load, reasons) = (reading.load, reading.reasons);
    n.push_metric("gpu_usage_percent", load.usage());
    // The primary GT's clock is the card's.
    if let Some(mhz) = n
        .metrics
        .iter()
        .find(|(k, _)| *k == "gt0_frequency_mhz")
        .map(|(_, m)| *m)
    {
        n.push_metric("frequency_mhz", mhz);
    }
    push_reasons(n, reasons);
}

/// What the GTs of one device add up to while they are read.
struct Reading<'r> {
    rates: &'r mut RateTracker<(String, String)>,
    now: Timestamp,
    load: Load,
    /// None until a GT reports throttle reasons at all.
    reasons: Option<Vec<String>>,
}

impl Reading<'_> {
    /// The load, clocks and throttle reasons of the GT at `dir`.
    fn gt(&mut self, fs: &dyn KernelFs, n: &mut NodeUpdate, pci: &str, dir: &str, gt: &Gt) {
        let (name, awake_key, clocks) = gt;
        if let Ok(ms) = fs.read_u64(&format!("{dir}/gtidle/idle_residency_ms")) {
            let key = (pci.to_owned(), (*awake_key).to_owned());
            n.push_metric(awake_key, self.load.awake(self.rates, key, ms, self.now));
        }
        for (key, file) in clocks {
            if let Ok(mhz) = fs.read_u64(&format!("{dir}/freq0/{file}")) {
                n.push_metric(key, Metric::f64(mhz as f64));
            }
        }
        // `none`, or the reasons set, space-separated (read at once: the
        // per-reason files race against each other).
        if let Ok(text) = fs.read_attr(&format!("{dir}/freq0/throttle/reasons")) {
            let set = self.reasons.get_or_insert_default();
            set.extend(
                text.split_whitespace()
                    .filter(|r| *r != "none")
                    .map(|r| format!("{name}_{r}")),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{Attr, EntityId, EntityKind, Unavailable};
    use rtop_linux::MemoryKernelFs;

    const DEV: &str = "/sys/class/drm/card0/device";

    fn device() -> pci::Device {
        pci::Device {
            pci: "0000:03:00.0".into(),
            dir: DEV.into(),
            vendor_id: "0x8086".into(),
            device_id: "0xe20b".into(),
            driver: "xe".into(),
        }
    }

    fn run(
        fs: &MemoryKernelFs,
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
    ) -> rtop_core::Node {
        let d = device();
        let mut n = NodeUpdate::new(EntityKind::Gpu, EntityId::new(EntityKind::Gpu, &d.pci));
        sample(fs, &mut n, &d, rates, Timestamp::from_millis(secs * 1000));
        node_of(n)
    }

    fn gt(fs: &MemoryKernelFs, gt: &str, idle_ms: u64, reasons: &str) {
        let dir = format!("{DEV}/tile0/{gt}");
        fs.file(
            &format!("{dir}/gtidle/idle_residency_ms"),
            format!("{idle_ms}\n"),
        );
        for (f, v) in [
            ("act_freq", 1800),
            ("cur_freq", 2000),
            ("min_freq", 300),
            ("max_freq", 2400),
            ("rp0_freq", 2400),
            ("rpn_freq", 300),
        ] {
            fs.file(&format!("{dir}/freq0/{f}"), format!("{v}\n"));
        }
        fs.file(
            &format!("{dir}/freq0/throttle/reasons"),
            format!("{reasons}\n"),
        );
    }

    #[test]
    fn gts_report_load_clocks_and_throttle_reasons_by_tile() {
        let fs = MemoryKernelFs::new();
        fs.file(&format!("{DEV}/power/runtime_status"), "active\n");
        gt(&fs, "gt0", 1_000, "none");
        gt(&fs, "gt1", 5_000, "none");
        let mut rates = RateTracker::new();
        let first = run(&fs, &mut rates, 1);
        assert!(matches!(
            first.metric("gpu_usage_percent"),
            Some(Metric::Unavailable(Unavailable::Pending))
        ));
        assert_eq!(
            first.attr("clock_event_reasons"),
            Some(&Attr::Text("none".into()))
        );
        // gt0 idle 400 ms of the next second, the media GT 900 ms.
        gt(&fs, "gt0", 1_400, "pl1 thermal");
        gt(&fs, "gt1", 5_900, "none");
        let n = run(&fs, &mut rates, 2);
        assert_eq!(n.f64("gt0_awake_percent"), Some(60.0));
        assert_eq!(n.f64("gt1_awake_percent"), Some(10.0));
        assert_eq!(
            n.f64("gpu_usage_percent"),
            Some(60.0),
            "the busiest GT leads"
        );
        assert_eq!(
            (
                n.f64("gt0_frequency_mhz"),
                n.f64("gt0_requested_frequency_mhz"),
                n.f64("gt0_rp0_frequency_mhz"),
                n.f64("frequency_mhz")
            ),
            (Some(1800.0), Some(2000.0), Some(2400.0), Some(1800.0))
        );
        assert_eq!(
            n.attr("clock_event_reasons"),
            Some(&Attr::Text("gt0_pl1,gt0_thermal".into()))
        );
    }

    /// Records every path read: what a suspended GPU must never be asked.
    #[derive(Debug, Default)]
    struct Recording {
        fs: MemoryKernelFs,
        paths: std::sync::Mutex<Vec<String>>,
    }

    impl Recording {
        fn note(&self, path: &str) {
            self.paths.lock().unwrap().push(path.to_owned());
        }
    }

    impl KernelFs for Recording {
        fn read(
            &self,
            path: &str,
            buf: &mut Vec<u8>,
            limit: usize,
        ) -> Result<(), rtop_linux::KernelError> {
            self.note(path);
            self.fs.read(path, buf, limit)
        }
        fn read_dir(&self, path: &str) -> Result<Vec<String>, rtop_linux::KernelError> {
            self.note(path);
            self.fs.read_dir(path)
        }
        fn read_link(&self, path: &str) -> Result<String, rtop_linux::KernelError> {
            self.note(path);
            self.fs.read_link(path)
        }
        fn statvfs(&self, path: &str) -> Result<rtop_linux::fs::FsUsage, rtop_linux::KernelError> {
            self.fs.statvfs(path)
        }
    }

    #[test]
    fn a_suspended_gpu_is_idle_and_never_woken_by_a_read() {
        let rec = Recording::default();
        rec.fs
            .file(&format!("{DEV}/power/runtime_status"), "suspended\n");
        gt(&rec.fs, "gt0", 1_000, "none");
        let d = device();
        let mut n = NodeUpdate::new(EntityKind::Gpu, EntityId::new(EntityKind::Gpu, &d.pci));
        sample(
            &rec,
            &mut n,
            &d,
            &mut RateTracker::new(),
            Timestamp::from_millis(1000),
        );
        let n = node_of(n);
        assert_eq!(n.f64("gpu_usage_percent"), Some(0.0));
        assert_eq!(
            n.attr("runtime_status"),
            Some(&Attr::Text("suspended".into()))
        );
        let read = rec.paths.lock().unwrap().clone();
        assert_eq!(
            read,
            [format!("{DEV}/power/runtime_status")],
            "only the PM status is read"
        );
    }
}
