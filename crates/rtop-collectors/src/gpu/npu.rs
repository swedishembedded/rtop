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
