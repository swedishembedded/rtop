// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! RAPL energy domains of `/sys/class/powercap` and the power they imply.

use std::hash::Hash;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{Metric, Timestamp};
use rtop_linux::fs::{KernelFs, KernelFsExt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    /// Directory name, e.g. `intel-rapl:0:1`.
    pub zone: String,
    /// What it meters, e.g. `package-0`, `core`, `uncore`, `dram`.
    pub name: String,
}

impl Domain {
    /// A package as the model-specific registers report it. Other providers
    /// (`intel-rapl-mmio`) meter the same silicon again, so only these add up
    /// to the processor's power.
    pub fn is_primary_package(&self) -> bool {
        self.zone.starts_with("intel-rapl:") && self.name.starts_with("package")
    }
}

/// Every metering zone of every powercap provider, packages before their
/// parts.
pub fn domains(fs: &dyn KernelFs) -> Vec<Domain> {
    let mut zones = fs.read_dir("/sys/class/powercap").unwrap_or_default();
    // `provider:zone[:subzone]`; entries without a colon are the providers.
    zones.retain(|z| z.contains(':'));
    zones.sort_by_key(|z| (z.len(), z.clone()));
    zones
        .into_iter()
        .map(|zone| {
            let name = fs
                .read_attr(&format!("/sys/class/powercap/{zone}/name"))
                .unwrap_or_else(|_| zone.clone());
            Domain { zone, name }
        })
        .collect()
}

/// Mean power of `domain` since the previous observation under `key`.
/// Reading energy needs root on current kernels.
pub fn power<K: Hash + Eq + Clone>(
    fs: &dyn KernelFs,
    domain: &Domain,
    rates: &mut RateTracker<K>,
    key: K,
    now: Timestamp,
) -> Metric {
    let base = format!("/sys/class/powercap/{}", domain.zone);
    let uj = match fs.read_u64(&format!("{base}/energy_uj")) {
        Ok(uj) => uj,
        Err(e) => return Metric::unavailable(crate::unavailable_from(&e)),
    };
    let width = fs
        .read_u64(&format!("{base}/max_energy_range_uj"))
        .map_or(CounterWidth::Bits64, CounterWidth::WrapsAt);
    rates.scaled(key, uj, now, width, 1e-6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::Unavailable;
    use rtop_linux::{KernelError, MemoryKernelFs};

    fn domain(zone: &str, name: &str) -> Domain {
        Domain {
            zone: zone.into(),
            name: name.into(),
        }
    }

    #[test]
    fn only_msr_packages_add_up_to_the_processor() {
        for (zone, name, primary) in [
            ("intel-rapl:0", "package-0", true),
            ("intel-rapl:1", "package-1", true),
            ("intel-rapl:0:0", "core", false),
            ("intel-rapl:0:1", "dram", false),
            ("intel-rapl-mmio:0", "package-0", false),
        ] {
            assert_eq!(domain(zone, name).is_primary_package(), primary, "{zone}");
        }
    }

    #[test]
    fn zones_are_listed_packages_first_with_their_names() {
        let fs = MemoryKernelFs::new();
        let pc = "/sys/class/powercap";
        fs.dir(&format!("{pc}/intel-rapl"))
            .dir(&format!("{pc}/intel-rapl:10"))
            .dir(&format!("{pc}/intel-rapl:2:0"))
            .dir(&format!("{pc}/intel-rapl:2"))
            .dir(&format!("{pc}/intel-rapl:9"))
            .file(&format!("{pc}/intel-rapl:9/name"), "package-9\n")
            .file(&format!("{pc}/intel-rapl:2:0/name"), "core\n");
        let zones: Vec<(String, String)> =
            domains(&fs).into_iter().map(|d| (d.zone, d.name)).collect();
        // The provider directory has no colon; a zone without a name file
        // is called by its directory name.
        assert_eq!(
            zones,
            [
                ("intel-rapl:2".into(), "intel-rapl:2".into()),
                ("intel-rapl:9".into(), "package-9".into()),
                ("intel-rapl:10".into(), "intel-rapl:10".into()),
                ("intel-rapl:2:0".into(), "core".into()),
            ]
        );
        assert!(domains(&MemoryKernelFs::new()).is_empty());
    }

    #[test]
    fn power_is_the_mean_over_the_interval_and_survives_a_wrap() {
        let fs = MemoryKernelFs::new();
        let base = "/sys/class/powercap/intel-rapl:0";
        fs.file(&format!("{base}/energy_uj"), "1000000\n");
        let d = domain("intel-rapl:0", "package-0");
        let mut rates = RateTracker::new();
        let at = |s: u64| Timestamp::from_millis(s * 1000);
        assert_eq!(
            power(&fs, &d, &mut rates, 0, at(1)),
            Metric::unavailable(Unavailable::Pending)
        );
        fs.file(&format!("{base}/energy_uj"), "11000000\n");
        assert_eq!(power(&fs, &d, &mut rates, 0, at(3)).as_f64(), Some(5.0));
        // Without a stated range the counter is 64 bits wide: lower is a reset.
        fs.file(&format!("{base}/energy_uj"), "100\n");
        assert_eq!(
            power(&fs, &d, &mut rates, 0, at(4)),
            Metric::unavailable(Unavailable::CounterReset)
        );
        // With one, a small value after a high one is a single wrap:
        // 20 uJ left to the range plus 10 uJ is 30 uJ over 2 s.
        fs.file(&format!("{base}/max_energy_range_uj"), "1000000\n")
            .file(&format!("{base}/energy_uj"), "999980\n");
        power(&fs, &d, &mut rates, 0, at(5));
        fs.file(&format!("{base}/energy_uj"), "10\n");
        let w = power(&fs, &d, &mut rates, 0, at(7)).as_f64().unwrap();
        assert!((w - 15e-6).abs() < 1e-12, "{w}");
    }

    #[test]
    fn an_unreadable_energy_counter_gives_the_reason() {
        let d = domain("intel-rapl:0", "package-0");
        let fs = MemoryKernelFs::new();
        let mut rates = RateTracker::new();
        let at = Timestamp::from_millis(1000);
        assert_eq!(
            power(&fs, &d, &mut rates, 0, at),
            Metric::unavailable(Unavailable::Unsupported)
        );
        fs.fail(
            "/sys/class/powercap/intel-rapl:0/energy_uj",
            KernelError::PermissionDenied,
        );
        assert_eq!(
            power(&fs, &d, &mut rates, 0, at),
            Metric::unavailable(Unavailable::PermissionDenied)
        );
        assert!(rates.is_empty(), "nothing is tracked for an unread zone");
    }
}
