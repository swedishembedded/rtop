// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Attributes DRM drivers expose beside identity: the busy percentages and
//! memory pools of `amdgpu`, and the hwmon sensors of discrete cards.

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{Metric, NodeUpdate, Timestamp};
use rtop_linux::fs::{KernelFs, KernelFsExt};

pub fn sample(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    pci: &str,
    dev: &str,
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) {
    let percent = |f: &str| {
        fs.read_u64(&format!("{dev}/{f}"))
            .map(|v| Metric::f64(v as f64))
    };
    if let Ok(m) = percent("gpu_busy_percent") {
        n.push_metric("gpu_usage_percent", m);
    }
    if let Ok(m) = percent("mem_busy_percent") {
        n.push_metric("memory_busy_percent", m);
    }
    for (key, f) in [
        ("vram_total_bytes", "mem_info_vram_total"),
        ("vram_used_bytes", "mem_info_vram_used"),
        ("vram_visible_total_bytes", "mem_info_vis_vram_total"),
        ("vram_visible_used_bytes", "mem_info_vis_vram_used"),
        ("gtt_total_bytes", "mem_info_gtt_total"),
        ("gtt_used_bytes", "mem_info_gtt_used"),
    ] {
        if let Ok(v) = fs.read_u64(&format!("{dev}/{f}")) {
            n.push_metric(key, Metric::u64(v));
        }
    }
    let mut chips = fs.read_dir(&format!("{dev}/hwmon")).unwrap_or_default();
    chips.sort();
    for hw in chips {
        let base = format!("{dev}/hwmon/{hw}");
        let read = |f: &str| fs.read_i64(&format!("{base}/{f}")).ok();
        for (key, file, scale) in [
            ("temperature_celsius", "temp1_input", 1e-3),
            ("temperature_max_operating_celsius", "temp1_crit", 1e-3),
            ("fan_speed_rpm", "fan1_input", 1.0),
            ("voltage_v", "in0_input", 1e-3),
            ("power_limit_w", "power1_cap", 1e-6),
            ("power_limit_max_w", "power1_cap_max", 1e-6),
            ("power_limit_w", "power1_max", 1e-6),
        ] {
            if let Some(v) = read(file) {
                n.push_metric(key, Metric::f64(v as f64 * scale));
            }
        }
        if let Some(p) = read("power1_average").or_else(|| read("power1_input")) {
            n.push_metric("power_w", Metric::f64(p as f64 * 1e-6));
        } else if let Ok(e) = fs.read_u64(&format!("{base}/energy1_input")) {
            let key = (pci.to_owned(), "energy".into());
            n.push_metric(
                "power_w",
                rates.scaled(key, e, now, CounterWidth::Bits64, 1e-6),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{EntityId, EntityKind, Unavailable};
    use rtop_linux::MemoryKernelFs;

    const PCI: &str = "0000:03:00.0";
    const DEV: &str = "/sys/class/drm/card0/device";

    fn node(
        fs: &MemoryKernelFs,
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
    ) -> rtop_core::Node {
        let mut n = NodeUpdate::new(EntityKind::Gpu, EntityId::new(EntityKind::Gpu, PCI));
        sample(
            fs,
            &mut n,
            PCI,
            DEV,
            rates,
            Timestamp::from_millis(secs * 1000),
        );
        node_of(n)
    }

    fn file(fs: &MemoryKernelFs, rel: &str, v: &str) {
        fs.file(&format!("{DEV}/{rel}"), format!("{v}\n"));
    }

    fn near(a: Option<f64>, b: f64) {
        let a = a.expect("a value");
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    #[test]
    fn amdgpu_busy_percentages_and_memory_pools_are_published() {
        let fs = MemoryKernelFs::new();
        for (f, v) in [
            ("gpu_busy_percent", "37"),
            ("mem_busy_percent", "12"),
            ("mem_info_vram_total", "17163091968"),
            ("mem_info_vram_used", "1000000000"),
            ("mem_info_vis_vram_total", "268435456"),
            ("mem_info_vis_vram_used", "5000"),
            ("mem_info_gtt_total", "33554432000"),
            ("mem_info_gtt_used", "6000"),
        ] {
            file(&fs, f, v);
        }
        let n = node(&fs, &mut RateTracker::new(), 1);
        assert_eq!(
            [
                "gpu_usage_percent",
                "memory_busy_percent",
                "vram_total_bytes",
                "vram_used_bytes",
                "vram_visible_total_bytes",
                "vram_visible_used_bytes",
                "gtt_total_bytes",
                "gtt_used_bytes",
            ]
            .map(|k| n.f64(k)),
            [
                Some(37.0),
                Some(12.0),
                Some(17163091968.0),
                Some(1e9),
                Some(268435456.0),
                Some(5000.0),
                Some(33554432000.0),
                Some(6000.0)
            ]
        );
    }

    #[test]
    fn a_driver_without_these_files_adds_nothing() {
        let n = node(&MemoryKernelFs::new(), &mut RateTracker::new(), 1);
        assert!(n.metrics.is_empty());
        let fs = MemoryKernelFs::new();
        file(&fs, "gpu_busy_percent", "not a number");
        assert!(node(&fs, &mut RateTracker::new(), 1).metrics.is_empty());
    }

    #[test]
    fn hwmon_sensors_are_scaled_to_their_units() {
        let fs = MemoryKernelFs::new();
        for (f, v) in [
            ("temp1_input", "71500"),
            ("temp1_crit", "110000"),
            ("fan1_input", "1850"),
            ("in0_input", "1125"),
            ("power1_cap", "250000000"),
            ("power1_cap_max", "300000000"),
            ("power1_average", "87500000"),
        ] {
            file(&fs, &format!("hwmon/hwmon3/{f}"), v);
        }
        let n = node(&fs, &mut RateTracker::new(), 1);
        near(n.f64("temperature_celsius"), 71.5);
        near(n.f64("temperature_max_operating_celsius"), 110.0);
        near(n.f64("fan_speed_rpm"), 1850.0);
        near(n.f64("voltage_v"), 1.125);
        near(n.f64("power_limit_w"), 250.0);
        near(n.f64("power_limit_max_w"), 300.0);
        near(n.f64("power_w"), 87.5);
        // A cap the driver calls power1_max is the same limit.
        let fs = MemoryKernelFs::new();
        file(&fs, "hwmon/hwmon0/power1_max", "180000000");
        near(
            node(&fs, &mut RateTracker::new(), 1).f64("power_limit_w"),
            180.0,
        );
    }

    #[test]
    fn power_is_the_average_else_the_input_else_the_energy_counter_over_time() {
        let fs = MemoryKernelFs::new();
        file(&fs, "hwmon/hwmon0/power1_input", "42000000");
        near(node(&fs, &mut RateTracker::new(), 1).f64("power_w"), 42.0);
        // The average is preferred over the instantaneous input.
        file(&fs, "hwmon/hwmon0/power1_average", "40000000");
        near(node(&fs, &mut RateTracker::new(), 1).f64("power_w"), 40.0);

        let fs = MemoryKernelFs::new();
        file(&fs, "hwmon/hwmon0/energy1_input", "5000000");
        let mut rates = RateTracker::new();
        assert_eq!(
            node(&fs, &mut rates, 1).metric("power_w").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        file(&fs, "hwmon/hwmon0/energy1_input", "35000000");
        near(node(&fs, &mut rates, 3).f64("power_w"), 15.0);
        // No source of power at all.
        let fs = MemoryKernelFs::new();
        file(&fs, "hwmon/hwmon0/temp1_input", "50000");
        assert!(
            node(&fs, &mut RateTracker::new(), 1)
                .metric("power_w")
                .is_none()
        );
    }
}
