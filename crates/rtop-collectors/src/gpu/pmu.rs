// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The `i915` PMU: busy, semaphore and fence-wait time of every engine, mean
//! clocks and interrupts, exact and system-wide, when rtop is permitted to
//! count them.

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{Metric, NodeUpdate, Timestamp, Unavailable};
use rtop_linux::KernelError;
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::perf::{PmuCounter, PmuSource};

/// Nanoseconds per second to percent.
const NS_PERCENT: f64 = 1e-7;

/// `(event, metric, scale of the per-second rate)`. A frequency event
/// accumulates megahertz-seconds, so its rate is the mean frequency.
const EVENTS: &[(&str, &str, f64)] = &[
    ("rcs0-busy", "rcs0_busy_percent", NS_PERCENT),
    ("rcs0-sema", "rcs0_semaphore_percent", NS_PERCENT),
    ("rcs0-wait", "rcs0_wait_percent", NS_PERCENT),
    ("bcs0-busy", "bcs0_busy_percent", NS_PERCENT),
    ("bcs0-sema", "bcs0_semaphore_percent", NS_PERCENT),
    ("bcs0-wait", "bcs0_wait_percent", NS_PERCENT),
    ("vcs0-busy", "vcs0_busy_percent", NS_PERCENT),
    ("vcs0-sema", "vcs0_semaphore_percent", NS_PERCENT),
    ("vcs0-wait", "vcs0_wait_percent", NS_PERCENT),
    ("vcs1-busy", "vcs1_busy_percent", NS_PERCENT),
    ("vcs1-sema", "vcs1_semaphore_percent", NS_PERCENT),
    ("vcs1-wait", "vcs1_wait_percent", NS_PERCENT),
    ("vcs2-busy", "vcs2_busy_percent", NS_PERCENT),
    ("vcs2-sema", "vcs2_semaphore_percent", NS_PERCENT),
    ("vcs2-wait", "vcs2_wait_percent", NS_PERCENT),
    ("vcs3-busy", "vcs3_busy_percent", NS_PERCENT),
    ("vcs3-sema", "vcs3_semaphore_percent", NS_PERCENT),
    ("vcs3-wait", "vcs3_wait_percent", NS_PERCENT),
    ("vecs0-busy", "vecs0_busy_percent", NS_PERCENT),
    ("vecs0-sema", "vecs0_semaphore_percent", NS_PERCENT),
    ("vecs0-wait", "vecs0_wait_percent", NS_PERCENT),
    ("vecs1-busy", "vecs1_busy_percent", NS_PERCENT),
    ("vecs1-sema", "vecs1_semaphore_percent", NS_PERCENT),
    ("vecs1-wait", "vecs1_wait_percent", NS_PERCENT),
    ("ccs0-busy", "ccs0_busy_percent", NS_PERCENT),
    ("ccs0-sema", "ccs0_semaphore_percent", NS_PERCENT),
    ("ccs0-wait", "ccs0_wait_percent", NS_PERCENT),
    ("ccs1-busy", "ccs1_busy_percent", NS_PERCENT),
    ("ccs1-sema", "ccs1_semaphore_percent", NS_PERCENT),
    ("ccs1-wait", "ccs1_wait_percent", NS_PERCENT),
    ("ccs2-busy", "ccs2_busy_percent", NS_PERCENT),
    ("ccs2-sema", "ccs2_semaphore_percent", NS_PERCENT),
    ("ccs2-wait", "ccs2_wait_percent", NS_PERCENT),
    ("ccs3-busy", "ccs3_busy_percent", NS_PERCENT),
    ("ccs3-sema", "ccs3_semaphore_percent", NS_PERCENT),
    ("ccs3-wait", "ccs3_wait_percent", NS_PERCENT),
    ("actual-frequency-gt0", "gt0_average_frequency_mhz", 1.0),
    (
        "requested-frequency-gt0",
        "gt0_average_requested_frequency_mhz",
        1.0,
    ),
    (
        "software-gt-awake-time-gt0",
        "gt0_software_awake_percent",
        NS_PERCENT,
    ),
    ("actual-frequency-gt1", "gt1_average_frequency_mhz", 1.0),
    (
        "requested-frequency-gt1",
        "gt1_average_requested_frequency_mhz",
        1.0,
    ),
    (
        "software-gt-awake-time-gt1",
        "gt1_software_awake_percent",
        NS_PERCENT,
    ),
    ("interrupts", "interrupts_per_second", 1.0),
];

#[derive(Debug)]
struct Event {
    metric: &'static str,
    scale: f64,
    counter: Result<Box<dyn PmuCounter>, Unavailable>,
}

/// The open counters of one device.
#[derive(Debug, Default)]
pub struct Pmu {
    events: Vec<Event>,
}

impl Pmu {
    /// Opens every known event the PMU of `pci` advertises. Empty when there
    /// is no PMU or no way to count at all.
    pub fn open(fs: &dyn KernelFs, source: &dyn PmuSource, pci: &str, integrated: bool) -> Pmu {
        // The integrated GPU's PMU is plain `i915`; others carry the address.
        let name = if integrated {
            "i915".to_owned()
        } else {
            format!("i915_{}", pci.replace(':', "_"))
        };
        let base = format!("/sys/bus/event_source/devices/{name}");
        let Ok(kind) = fs.read_u64(&format!("{base}/type")) else {
            return Pmu::default();
        };
        let cpu = fs
            .read_attr(&format!("{base}/cpumask"))
            .ok()
            .and_then(|m| m.split([',', '-']).next()?.parse().ok())
            .unwrap_or(0);
        let mut events = Vec::new();
        for &(event, metric, scale) in EVENTS {
            let config = fs
                .read_attr(&format!("{base}/events/{event}"))
                .ok()
                .and_then(|c| u64::from_str_radix(c.strip_prefix("config=0x")?, 16).ok());
            let Some(config) = config else { continue };
            let counter = match source.open(kind as u32, config, cpu) {
                Ok(c) => Ok(c),
                Err(KernelError::Unsupported) => continue,
                Err(e) => Err(crate::unavailable_from(&e)),
            };
            events.push(Event {
                metric,
                scale,
                counter,
            });
        }
        Pmu { events }
    }

    pub fn sample(
        &mut self,
        n: &mut NodeUpdate,
        pci: &str,
        rates: &mut RateTracker<(String, String)>,
        now: Timestamp,
    ) {
        let mut denied = false;
        for e in &mut self.events {
            let value = match &mut e.counter {
                Ok(c) => c.read().map_err(|err| crate::unavailable_from(&err)),
                Err(u) => Err(*u),
            };
            let metric = match value {
                Ok(v) => {
                    let key = (pci.to_owned(), e.metric.into());
                    rates.scaled(key, v, now, CounterWidth::Bits64, e.scale)
                }
                Err(u) => {
                    denied |= u == Unavailable::PermissionDenied;
                    Metric::unavailable(u)
                }
            };
            n.push_metric(e.metric, metric);
        }
        if denied {
            n.push_attr(
                "pmu",
                "engine counters need CAP_PERFMON or kernel.perf_event_paranoid <= 0",
            );
        }
    }
}
