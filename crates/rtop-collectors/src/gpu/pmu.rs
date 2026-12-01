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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{Attr, EntityId, EntityKind};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Mutex;

    /// What a counter does when opened for a config.
    #[derive(Debug, Clone, Copy)]
    enum Behaviour {
        /// Advances by this much per read.
        Counts(u64),
        Unsupported,
        Denied,
        /// Opens, then fails every read.
        BrokenRead,
    }

    #[derive(Debug, Default)]
    struct FakeSource {
        behaviour: Vec<(u64, Behaviour)>,
        opened: Mutex<Vec<(u32, u64, u32)>>,
    }

    #[derive(Debug)]
    struct Counter {
        step: Option<u64>,
        value: u64,
    }

    impl PmuSource for FakeSource {
        fn open(
            &self,
            kind: u32,
            config: u64,
            cpu: u32,
        ) -> Result<Box<dyn PmuCounter>, KernelError> {
            self.opened.lock().unwrap().push((kind, config, cpu));
            match self
                .behaviour
                .iter()
                .find(|(c, _)| *c == config)
                .map(|b| b.1)
            {
                Some(Behaviour::Counts(step)) => Ok(Box::new(Counter {
                    step: Some(step),
                    value: 0,
                })),
                Some(Behaviour::BrokenRead) => Ok(Box::new(Counter {
                    step: None,
                    value: 0,
                })),
                Some(Behaviour::Denied) => Err(KernelError::PermissionDenied),
                Some(Behaviour::Unsupported) | None => Err(KernelError::Unsupported),
            }
        }
    }

    impl PmuCounter for Counter {
        fn read(&mut self) -> Result<u64, KernelError> {
            let step = self.step.ok_or(KernelError::Os(5))?;
            self.value += step;
            Ok(self.value)
        }
    }

    fn pmu_files(fs: &MemoryKernelFs, name: &str, cpumask: Option<&str>, events: &[(&str, &str)]) {
        let base = format!("/sys/bus/event_source/devices/{name}");
        fs.file(&format!("{base}/type"), "34\n");
        if let Some(m) = cpumask {
            fs.file(&format!("{base}/cpumask"), format!("{m}\n"));
        }
        for (event, config) in events {
            fs.file(&format!("{base}/events/{event}"), format!("{config}\n"));
        }
    }

    fn node(
        pmu: &mut Pmu,
        rates: &mut RateTracker<(String, String)>,
        secs: u64,
    ) -> rtop_core::Node {
        let mut n = NodeUpdate::new(
            EntityKind::Gpu,
            EntityId::new(EntityKind::Gpu, "0000:00:02.0"),
        );
        pmu.sample(
            &mut n,
            "0000:00:02.0",
            rates,
            Timestamp::from_millis(secs * 1000),
        );
        node_of(n)
    }

    #[test]
    fn events_become_rates_scaled_to_percent_or_their_own_unit() {
        let fs = MemoryKernelFs::new();
        pmu_files(
            &fs,
            "i915",
            Some("0\n"),
            &[
                ("rcs0-busy", "config=0x0"),
                ("vcs1-wait", "config=0x1f"),
                ("actual-frequency-gt0", "config=0x100000"),
                ("interrupts", "config=0x100002"),
            ],
        );
        let source = FakeSource {
            behaviour: vec![
                (0x0, Behaviour::Counts(250_000_000)),
                (0x1f, Behaviour::Counts(10_000_000)),
                (0x10_0000, Behaviour::Counts(1_100)),
                (0x10_0002, Behaviour::Counts(5_000)),
            ],
            ..Default::default()
        };
        let mut pmu = Pmu::open(&fs, &source, "0000:00:02.0", true);
        assert_eq!(
            *source.opened.lock().unwrap(),
            [
                (34, 0x0, 0),
                (34, 0x1f, 0),
                (34, 0x10_0000, 0),
                (34, 0x10_0002, 0)
            ]
        );
        let mut rates = RateTracker::new();
        let first = node(&mut pmu, &mut rates, 1);
        assert_eq!(
            first.metric("rcs0_busy_percent").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        let n = node(&mut pmu, &mut rates, 2);
        assert_eq!(
            [
                "rcs0_busy_percent",
                "vcs1_wait_percent",
                "gt0_average_frequency_mhz",
                "interrupts_per_second"
            ]
            .map(|k| n.f64(k)),
            [Some(25.0), Some(1.0), Some(1100.0), Some(5000.0)]
        );
        assert!(n.attr("pmu").is_none());
    }

    #[test]
    fn a_device_off_the_root_bus_has_its_own_pmu_named_by_address() {
        let fs = MemoryKernelFs::new();
        pmu_files(&fs, "i915", None, &[("rcs0-busy", "config=0x0")]);
        pmu_files(
            &fs,
            "i915_0000_03_00.0",
            None,
            &[("bcs0-busy", "config=0x5")],
        );
        let source = FakeSource {
            behaviour: vec![(0x0, Behaviour::Counts(1)), (0x5, Behaviour::Counts(1))],
            ..Default::default()
        };
        let mut discrete = Pmu::open(&fs, &source, "0000:03:00.0", false);
        let n = node(&mut discrete, &mut RateTracker::new(), 1);
        assert!(n.metric("bcs0_busy_percent").is_some());
        assert!(n.metric("rcs0_busy_percent").is_none());
        let mut integrated = Pmu::open(&fs, &source, "0000:00:02.0", true);
        let n = node(&mut integrated, &mut RateTracker::new(), 1);
        assert!(n.metric("rcs0_busy_percent").is_some());
        assert!(n.metric("bcs0_busy_percent").is_none());
    }

    #[test]
    fn without_a_pmu_nothing_is_opened() {
        let source = FakeSource::default();
        let fs = MemoryKernelFs::new();
        let mut pmu = Pmu::open(&fs, &source, "0000:00:02.0", true);
        assert!(source.opened.lock().unwrap().is_empty());
        assert!(
            node(&mut pmu, &mut RateTracker::new(), 1)
                .metrics
                .is_empty()
        );
    }

    #[test]
    fn the_counting_cpu_is_the_first_of_the_advertised_mask() {
        for (mask, cpu) in [
            (Some("3"), 3),
            (Some("2-7"), 2),
            (Some("4,6"), 4),
            (Some("none"), 0),
            (None, 0),
        ] {
            let fs = MemoryKernelFs::new();
            pmu_files(&fs, "i915", mask, &[("rcs0-busy", "config=0x0")]);
            let source = FakeSource {
                behaviour: vec![(0x0, Behaviour::Counts(1))],
                ..Default::default()
            };
            Pmu::open(&fs, &source, "0000:00:02.0", true);
            assert_eq!(*source.opened.lock().unwrap(), [(34, 0, cpu)], "{mask:?}");
        }
    }

    #[test]
    fn events_the_kernel_does_not_describe_properly_are_not_opened() {
        let fs = MemoryKernelFs::new();
        pmu_files(
            &fs,
            "i915",
            Some("0"),
            &[
                ("rcs0-busy", "config=0x1"),
                ("rcs0-wait", "config=zz"),
                ("rcs0-sema", "0x2"),
                ("vcs0-busy", "config=0xnothex"),
                ("not-an-event", "config=0x9"),
            ],
        );
        let source = FakeSource {
            behaviour: vec![(0x1, Behaviour::Counts(1))],
            ..Default::default()
        };
        Pmu::open(&fs, &source, "0000:00:02.0", true);
        assert_eq!(*source.opened.lock().unwrap(), [(34, 1, 0)]);
    }

    #[test]
    fn an_unsupported_event_is_skipped_and_a_refused_one_says_why() {
        let fs = MemoryKernelFs::new();
        pmu_files(
            &fs,
            "i915",
            Some("0"),
            &[
                ("rcs0-busy", "config=0x1"),
                ("bcs0-busy", "config=0x2"),
                ("vcs0-busy", "config=0x3"),
                ("vecs0-busy", "config=0x4"),
            ],
        );
        let source = FakeSource {
            behaviour: vec![
                (0x1, Behaviour::Counts(100)),
                (0x2, Behaviour::Unsupported),
                (0x3, Behaviour::Denied),
                (0x4, Behaviour::BrokenRead),
            ],
            ..Default::default()
        };
        let mut pmu = Pmu::open(&fs, &source, "0000:00:02.0", true);
        let mut rates = RateTracker::new();
        let n = node(&mut pmu, &mut rates, 1);
        assert!(n.metric("bcs0_busy_percent").is_none());
        assert_eq!(
            n.metric("vcs0_busy_percent").copied(),
            Some(Metric::unavailable(Unavailable::PermissionDenied))
        );
        assert_eq!(
            n.metric("vecs0_busy_percent").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported)),
            "a failed read carries the kernel's reason"
        );
        let hint = n.attr("pmu").and_then(Attr::as_text).unwrap();
        assert!(hint.contains("CAP_PERFMON"), "{hint}");
        // Without a refusal there is no hint.
        let fs = MemoryKernelFs::new();
        pmu_files(&fs, "i915", Some("0"), &[("rcs0-busy", "config=0x4")]);
        let mut pmu = Pmu::open(&fs, &source, "0000:00:02.0", true);
        assert!(
            node(&mut pmu, &mut RateTracker::new(), 1)
                .attr("pmu")
                .is_none()
        );
    }
}
