// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! RAPL energy domains of `/sys/class/powercap` and the power they imply.

use std::hash::Hash;

use rtop_core::counter::{CounterWidth, RateError, RateTracker};
use rtop_core::{Metric, Timestamp, Unavailable};
use rtop_linux::fs::{KernelFs, KernelFsExt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    /// Directory name, e.g. `intel-rapl:0:1`.
    pub zone: String,
    /// What it meters, e.g. `package-0`, `core`, `uncore`.
    pub name: String,
}

impl Domain {
    /// Packages and the platform are top level; their parts nest below.
    pub fn is_top_level(&self) -> bool {
        self.zone.matches(':').count() == 1
    }
}

/// Every domain, packages before their parts.
pub fn domains(fs: &dyn KernelFs) -> Vec<Domain> {
    let mut zones = fs.read_dir("/sys/class/powercap").unwrap_or_default();
    zones.retain(|z| z.starts_with("intel-rapl:"));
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
    match rates.observe(key, uj, now, CounterWidth::Bits64) {
        Ok(r) => Metric::f64(r * 1e-6),
        // energy_uj wraps at max_energy_range_uj, not at a power of two: the
        // sample that wraps has no rate.
        Err(RateError::Reset) if fs.read_u64(&format!("{base}/max_energy_range_uj")).is_ok() => {
            Metric::unavailable(Unavailable::Pending)
        }
        Err(e) => Metric::unavailable(e.into()),
    }
}
