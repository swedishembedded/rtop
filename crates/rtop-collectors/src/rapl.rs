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
