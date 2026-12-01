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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{EntityId, EntityKind, Unavailable};
    use rtop_linux::{KernelError, MemoryKernelFs};

    const PCI: &str = "0000:00:02.0";

    fn domain(zone: &str, name: &str) -> rapl::Domain {
        rapl::Domain {
            zone: zone.into(),
            name: name.into(),
        }
    }

    fn node(
        fs: &MemoryKernelFs,
        domains: &[rapl::Domain],
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
    ) -> rtop_core::Node {
        let mut n = NodeUpdate::new(EntityKind::Gpu, EntityId::new(EntityKind::Gpu, PCI));
        sample(
            fs,
            &mut n,
            PCI,
            domains,
            rates,
            Timestamp::from_millis(secs * 1000),
        );
        node_of(n)
    }

    fn hwmon(fs: &MemoryKernelFs, chip: &str, name: &str, files: &[(&str, &str)]) {
        let base = format!("/sys/class/hwmon/{chip}");
        fs.file(&format!("{base}/name"), format!("{name}\n"));
        for (f, v) in files {
            fs.file(&format!("{base}/{f}"), format!("{v}\n"));
        }
    }

    #[test]
    fn an_integrated_device_shares_the_packages_memory_sensor_and_power() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/meminfo", "MemTotal:  32000000 kB\nMemFree: 1 kB\n");
        hwmon(
            &fs,
            "hwmon0",
            "coretemp",
            &[
                ("temp1_label", "Package id 0"),
                ("temp1_input", "61000"),
                ("temp1_crit", "110000"),
                ("temp2_label", "Core 0"),
                ("temp2_input", "55000"),
            ],
        );
        let energy = |uj: u64| {
            fs.file(
                "/sys/class/powercap/intel-rapl:0/energy_uj",
                format!("{uj}\n"),
            );
        };
        energy(1_000_000);
        let domains = [
            domain("intel-rapl:0", "package-0"),
            domain("intel-rapl:0:0", "core"),
        ];
        let mut rates = RateTracker::new();
        let first = node(&fs, &domains, &mut rates, 1);
        assert_eq!(
            first.metric("package_power_w").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        energy(13_000_000);
        let n = node(&fs, &domains, &mut rates, 2);
        assert_eq!(
            [
                "shared_memory_total_bytes",
                "package_temperature_celsius",
                "package_temperature_max_celsius",
                "package_power_w"
            ]
            .map(|k| n.f64(k)),
            [
                Some(32_000_000.0 * 1024.0),
                Some(61.0),
                Some(110.0),
                Some(12.0)
            ]
        );
    }

    #[test]
    fn nothing_is_published_for_what_the_machine_does_not_have() {
        let fs = MemoryKernelFs::new();
        let n = node(&fs, &[], &mut RateTracker::new(), 1);
        assert!(n.metrics.is_empty());
        // A meminfo that does not say how much memory there is.
        fs.file("/proc/meminfo", "MemFree: 1 kB\n");
        let n = node(&fs, &[], &mut RateTracker::new(), 1);
        assert!(n.metrics.is_empty());
    }

    #[test]
    fn only_the_msr_package_zero_is_the_package_budget() {
        let fs = MemoryKernelFs::new();
        for zone in ["intel-rapl:0", "intel-rapl:1", "intel-rapl-mmio:0"] {
            fs.file(
                &format!("/sys/class/powercap/{zone}/energy_uj"),
                "1000000\n",
            );
        }
        for (zone, name, counted) in [
            ("intel-rapl:0", "package-0", true),
            ("intel-rapl:1", "package-1", false),
            ("intel-rapl:0", "core", false),
            ("intel-rapl-mmio:0", "package-0", false),
        ] {
            let n = node(&fs, &[domain(zone, name)], &mut RateTracker::new(), 1);
            assert_eq!(
                n.metric("package_power_w").is_some(),
                counted,
                "{zone} {name}"
            );
        }
    }

    #[test]
    fn the_package_sensor_is_the_coretemp_chip_labelled_package_zero() {
        let fs = MemoryKernelFs::new();
        // Not coretemp, no name at all, coretemp with no package label, and
        // another package: none is this processor's package sensor.
        hwmon(
            &fs,
            "hwmon0",
            "k10temp",
            &[("temp1_label", "Package id 0"), ("temp1_input", "99000")],
        );
        fs.file("/sys/class/hwmon/hwmon1/temp1_input", "98000\n");
        hwmon(
            &fs,
            "hwmon2",
            "coretemp",
            &[("temp1_label", "Core 0"), ("temp1_input", "97000")],
        );
        hwmon(
            &fs,
            "hwmon3",
            "coretemp",
            &[("temp1_label", "Package id 1"), ("temp1_input", "96000")],
        );
        let n = node(&fs, &[], &mut RateTracker::new(), 1);
        assert!(n.metric("package_temperature_celsius").is_none());
        // The right chip, whose limit is missing and whose reading is denied.
        hwmon(
            &fs,
            "hwmon4",
            "coretemp",
            &[("temp3_label", "Package id 0"), ("temp3_input", "64500")],
        );
        let n = node(&fs, &[], &mut RateTracker::new(), 1);
        assert_eq!(n.f64("package_temperature_celsius"), Some(64.5));
        assert!(n.metric("package_temperature_max_celsius").is_none());
        fs.fail(
            "/sys/class/hwmon/hwmon4/temp3_input",
            KernelError::PermissionDenied,
        );
        fs.file("/sys/class/hwmon/hwmon4/temp3_crit", "100000\n");
        let n = node(&fs, &[], &mut RateTracker::new(), 1);
        assert!(n.metric("package_temperature_celsius").is_none());
        assert_eq!(n.f64("package_temperature_max_celsius"), Some(100.0));
    }
}
