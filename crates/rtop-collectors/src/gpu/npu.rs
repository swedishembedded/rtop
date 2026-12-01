// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for observing neural processing
// units on Linux for its clients. If your team needs expertise in NPU
// telemetry then you can procure our services by sending an email to
// info@swedishembedded.com.

//! Intel NPUs (`intel_vpu`) from the driver's sysfs attributes. Reading them
//! does not wake a suspended NPU.

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{Metric, NodeUpdate, Timestamp, Unavailable};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use super::{package, pci};
use crate::rapl;

pub fn sample(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    d: &pci::Device,
    domains: &[rapl::Domain],
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) {
    let read = |f: &str| {
        fs.read_u64(&format!("{}/{f}", d.dir))
            .map_err(|e| crate::unavailable_from(&e))
    };
    match read("npu_busy_time_us") {
        Ok(us) => {
            let key = (d.pci.clone(), "npu_busy".into());
            // Microseconds busy per second, as a percentage.
            n.push_metric(
                "gpu_usage_percent",
                rates.scaled(key, us, now, CounterWidth::Bits64, 1e-4),
            );
            n.push_metric("busy_time_seconds", Metric::f64(us as f64 * 1e-6));
        }
        Err(e) => n.push_metric("gpu_usage_percent", Metric::unavailable(e)),
    }
    for (key, file) in [
        ("frequency_mhz", "npu_current_frequency_mhz"),
        ("frequency_max_mhz", "npu_max_frequency_mhz"),
    ] {
        if let Ok(v) = read(file) {
            n.push_metric(key, Metric::f64(v as f64));
        }
    }
    if let Ok(v) = read("npu_memory_utilization") {
        n.push_metric("memory_used_bytes", Metric::u64(v));
    }
    if let Ok(v) = fs.read_attr(&format!("{}/sched_mode", d.dir)) {
        n.push_attr("scheduler_mode", rtop_core::text::sanitize(&v).into_owned());
    }
    // The driver exposes no energy counter or sensor of the NPU's own.
    n.push_metric("power_w", Metric::unavailable(Unavailable::Unsupported));
    if d.integrated() {
        package::sample(fs, n, &d.pci, domains, rates, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{Attr, EntityId, EntityKind};
    use rtop_linux::{KernelError, MemoryKernelFs};

    const DIR: &str = "/sys/class/accel/accel0/device";

    fn device(pci: &str, vendor: &str) -> pci::Device {
        pci::Device {
            pci: pci.into(),
            dir: DIR.into(),
            vendor_id: vendor.into(),
            device_id: "0x7d1d".into(),
            driver: "intel_vpu".into(),
        }
    }

    fn node(
        fs: &MemoryKernelFs,
        d: &pci::Device,
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
    ) -> rtop_core::Node {
        let mut n = NodeUpdate::new(EntityKind::Gpu, EntityId::new(EntityKind::Gpu, &d.pci));
        sample(
            fs,
            &mut n,
            d,
            &[],
            rates,
            Timestamp::from_millis(secs * 1000),
        );
        node_of(n)
    }

    fn file(fs: &MemoryKernelFs, f: &str, v: &str) {
        fs.file(&format!("{DIR}/{f}"), format!("{v}\n"));
    }

    #[test]
    fn load_clocks_memory_and_scheduler_come_from_the_driver_attributes() {
        let fs = MemoryKernelFs::new();
        let d = device("0000:03:00.0", "0x1234");
        for (f, v) in [
            ("npu_busy_time_us", "1000000"),
            ("npu_current_frequency_mhz", "700"),
            ("npu_max_frequency_mhz", "1400"),
            ("npu_memory_utilization", "1048576"),
            ("sched_mode", "HW"),
        ] {
            file(&fs, f, v);
        }
        let mut rates = RateTracker::new();
        let first = node(&fs, &d, &mut rates, 1);
        assert_eq!(
            first.metric("gpu_usage_percent").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        // 400 ms of busy time in 2 s of wall time.
        file(&fs, "npu_busy_time_us", "1400000");
        let n = node(&fs, &d, &mut rates, 3);
        let near = |k: &str, v: f64| {
            let a = n.f64(k).unwrap_or_else(|| panic!("{k}"));
            assert!((a - v).abs() < 1e-9, "{k}: {a} != {v}");
        };
        near("gpu_usage_percent", 20.0);
        near("busy_time_seconds", 1.4);
        near("frequency_mhz", 700.0);
        near("frequency_max_mhz", 1400.0);
        near("memory_used_bytes", 1048576.0);
        assert_eq!(n.text("scheduler_mode"), Some("HW"));
        // The driver has no sensor or energy counter of the NPU's own.
        assert_eq!(
            n.metric("power_w").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
    }

    #[test]
    fn missing_attributes_are_left_out_and_the_load_says_why() {
        let d = device("0000:03:00.0", "0x1234");
        let fs = MemoryKernelFs::new();
        let n = node(&fs, &d, &mut RateTracker::new(), 1);
        assert_eq!(
            n.metric("gpu_usage_percent").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
        for key in [
            "busy_time_seconds",
            "frequency_mhz",
            "frequency_max_mhz",
            "memory_used_bytes",
        ] {
            assert!(n.metric(key).is_none(), "{key}");
        }
        assert!(n.attr("scheduler_mode").is_none());
        fs.fail(
            &format!("{DIR}/npu_busy_time_us"),
            KernelError::PermissionDenied,
        );
        let n = node(&fs, &d, &mut RateTracker::new(), 1);
        assert_eq!(
            n.metric("gpu_usage_percent").copied(),
            Some(Metric::unavailable(Unavailable::PermissionDenied))
        );
    }

    #[test]
    fn scheduler_mode_is_sanitised() {
        let fs = MemoryKernelFs::new();
        file(&fs, "sched_mode", "H\x1b[31mW");
        let n = node(
            &fs,
            &device("0000:03:00.0", "0x1234"),
            &mut RateTracker::new(),
            1,
        );
        assert_eq!(
            n.attr("scheduler_mode"),
            Some(&Attr::Text("H\\x1b[31mW".into()))
        );
    }

    #[test]
    fn only_an_npu_in_the_processor_package_shares_its_memory() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/meminfo", "MemTotal:  8000000 kB\n");
        for (pci, vendor, shares) in [
            ("0000:00:0b.0", "0x8086", true),
            ("0000:03:00.0", "0x8086", false),
            ("0000:00:0b.0", "0x1234", false),
        ] {
            let n = node(&fs, &device(pci, vendor), &mut RateTracker::new(), 1);
            assert_eq!(
                n.metric("shared_memory_total_bytes").is_some(),
                shares,
                "{pci} {vendor}"
            );
        }
    }
}
