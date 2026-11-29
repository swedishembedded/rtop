// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What an integrated device shares with the processor package: system
//! memory, the package temperature and the package power budget.

use rtop_core::counter::RateTracker;
use rtop_core::{Metric, NodeUpdate, Timestamp};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::find_key;

use crate::{SMALL, rapl};

pub fn sample(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    pci: &str,
    domains: &[rapl::Domain],
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) {
    if let Some(total) = fs
        .read_string("/proc/meminfo", SMALL)
        .ok()
        .and_then(|m| find_key(&m, "MemTotal"))
    {
        n.push_metric("shared_memory_total_bytes", Metric::u64(total));
    }
    temperature(fs, n);
    if let Some(d) = domains
        .iter()
        .find(|d| d.is_primary_package() && d.name == "package-0")
    {
        let key = (pci.to_owned(), "package_energy".into());
        n.push_metric("package_power_w", rapl::power(fs, d, rates, key, now));
    }
}

/// The package sensor of `coretemp`.
fn temperature(fs: &dyn KernelFs, n: &mut NodeUpdate) {
    let mut chips = fs.read_dir("/sys/class/hwmon").unwrap_or_default();
    chips.sort();
    for chip in chips {
        let base = format!("/sys/class/hwmon/{chip}");
        if fs.read_attr(&format!("{base}/name")).ok().as_deref() != Some("coretemp") {
            continue;
        }
        let labels = fs.read_dir(&base).unwrap_or_default();
        let package = labels
            .iter()
            .filter_map(|f| f.strip_suffix("_label"))
            .find(|stem| {
                fs.read_attr(&format!("{base}/{stem}_label"))
                    .is_ok_and(|l| l.starts_with("Package id 0"))
            });
        let Some(stem) = package else { continue };
        for (key, suffix) in [
            ("package_temperature_celsius", "input"),
            ("package_temperature_max_celsius", "crit"),
        ] {
            if let Ok(t) = fs.read_i64(&format!("{base}/{stem}_{suffix}")) {
                n.push_metric(key, Metric::f64(t as f64 / 1000.0));
            }
        }
        return;
    }
}
