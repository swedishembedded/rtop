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
