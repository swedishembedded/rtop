// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Pressure Stall Information: whether tasks are actually *waiting* for CPU,
//! memory or I/O, as opposed to merely using them.

use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{CollectorId, EntityId, EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::system::{self, PressureLine};

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("pressure");

#[derive(Debug)]
pub struct PressureCollector {
    env: Env,
    rates: RateTracker<&'static str>,
}

impl PressureCollector {
    pub fn new(env: Env) -> Self {
        PressureCollector {
            env,
            rates: RateTracker::new(),
        }
    }
}

const KEYS: [[&str; 4]; 6] = [
    [
        "psi_cpu_some_avg10",
        "psi_cpu_some_avg60",
        "psi_cpu_some_avg300",
        "psi_cpu_some_stall_percent",
    ],
    [
        "psi_cpu_full_avg10",
        "psi_cpu_full_avg60",
        "psi_cpu_full_avg300",
        "psi_cpu_full_stall_percent",
    ],
    [
        "psi_memory_some_avg10",
        "psi_memory_some_avg60",
        "psi_memory_some_avg300",
        "psi_memory_some_stall_percent",
    ],
    [
        "psi_memory_full_avg10",
        "psi_memory_full_avg60",
        "psi_memory_full_avg300",
        "psi_memory_full_stall_percent",
    ],
    [
        "psi_io_some_avg10",
        "psi_io_some_avg60",
        "psi_io_some_avg300",
        "psi_io_some_stall_percent",
    ],
    [
        "psi_io_full_avg10",
        "psi_io_full_avg60",
        "psi_io_full_avg300",
        "psi_io_full_stall_percent",
    ],
];

impl Collector for PressureCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(2),
            isolation: Isolation::Fast,
            essential: true,
            nice: 0,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let mut n = NodeUpdate::new(EntityKind::Host, EntityId::host());
        let mut any = false;
        let mut first_err = None;
        self.rates.begin();
        for (r, resource) in ["cpu", "memory", "io"].iter().enumerate() {
            match self
                .env
                .fs
                .read_string(&format!("/proc/pressure/{resource}"), SMALL)
            {
                Ok(t) => {
                    any = true;
                    let p = system::pressure(&t);
                    for (half, line) in [(0, p.some), (1, p.full)] {
                        let keys = KEYS[r * 2 + half];
                        self.push(&mut n, keys, line, ctx);
                    }
                }
                Err(e) => {
                    let m = Metric::unavailable(crate::unavailable_from(&e));
                    first_err.get_or_insert(e);
                    for keys in [KEYS[r * 2], KEYS[r * 2 + 1]] {
                        for k in keys {
                            n.push_metric(k, m);
                        }
                    }
                }
            }
        }
        self.rates.sweep();
        if !any {
            let e = first_err.expect("at least one error");
            return Err(CollectorError::from_kernel(
                "/proc/pressure (kernel without CONFIG_PSI or psi=0)",
                &e,
            ));
        }
        let mut patch = ctx.patch(ID);
        patch.node(n);
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

impl PressureCollector {
    fn push(
        &mut self,
        n: &mut NodeUpdate,
        keys: [&'static str; 4],
        line: Option<PressureLine>,
        ctx: &SampleContext,
    ) {
        let Some(l) = line else {
            for k in keys {
                n.push_metric(k, Metric::unavailable(Unavailable::Unsupported));
            }
            return;
        };
        n.push_metric(keys[0], Metric::f64(l.avg10));
        n.push_metric(keys[1], Metric::f64(l.avg60));
        n.push_metric(keys[2], Metric::f64(l.avg300));
        // Stall time per wall time over the last interval: reacts faster
        // than avg10 and is exact between our two samples.
        let r = self
            .rates
            .observe(keys[3], l.total_us, ctx.now, CounterWidth::Bits64);
        n.push_metric(
            keys[3],
            Metric::from_result(
                r.map(|us_per_s| (us_per_s / 10_000.0).min(100.0))
                    .map_err(Unavailable::from),
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::{host, na, sample, try_sample};
    use rtop_linux::{KernelError, MemoryKernelFs};
    use std::sync::Arc;

    fn line(kind: &str, avg: f64, total: u64) -> String {
        format!("{kind} avg10={avg:.2} avg60=0.50 avg300=0.25 total={total}\n")
    }

    fn machine(total: u64) -> Arc<MemoryKernelFs> {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/pressure/cpu", line("some", 1.5, total))
            .file(
                "/proc/pressure/memory",
                line("some", 2.5, total) + &line("full", 3.5, total),
            )
            .file(
                "/proc/pressure/io",
                line("some", 4.5, total) + &line("full", 5.5, total),
            );
        Arc::new(fs)
    }

    fn collector(fs: &Arc<MemoryKernelFs>) -> PressureCollector {
        PressureCollector::new(Env::simulated(fs.clone(), Arc::default()))
    }

    #[test]
    fn averages_are_published_per_resource_and_kind() {
        let fs = machine(0);
        let g = sample(&mut collector(&fs), 1);
        let h = host(&g);
        assert_eq!(
            [
                "psi_cpu_some_avg10",
                "psi_cpu_some_avg60",
                "psi_cpu_some_avg300",
                "psi_memory_some_avg10",
                "psi_memory_full_avg10",
                "psi_io_some_avg10",
                "psi_io_full_avg10",
            ]
            .map(|k| h.f64(k)),
            [
                Some(1.5),
                Some(0.5),
                Some(0.25),
                Some(2.5),
                Some(3.5),
                Some(4.5),
                Some(5.5)
            ]
        );
        // The first sample has no baseline for the stall rate.
        assert_eq!(
            h.metric("psi_io_full_stall_percent").copied(),
            na(Unavailable::Pending)
        );
    }

    #[test]
    fn a_kernel_without_cpu_full_says_unsupported() {
        let fs = machine(0);
        let g = sample(&mut collector(&fs), 1);
        for key in [
            "psi_cpu_full_avg10",
            "psi_cpu_full_avg60",
            "psi_cpu_full_avg300",
            "psi_cpu_full_stall_percent",
        ] {
            assert_eq!(
                host(&g).metric(key).copied(),
                na(Unavailable::Unsupported),
                "{key}"
            );
        }
    }

    #[test]
    fn stall_percent_is_stall_time_over_wall_time_capped_at_a_hundred() {
        let fs = machine(1_000_000);
        let mut c = collector(&fs);
        sample(&mut c, 1);
        // Over 2 s: cpu stalled 1 s (50 %), memory 4 s (more than all of it).
        fs.file("/proc/pressure/cpu", line("some", 1.5, 2_000_000))
            .file(
                "/proc/pressure/memory",
                line("some", 2.5, 5_000_000) + &line("full", 3.5, 1_000_000),
            );
        let g = sample(&mut c, 3);
        let h = host(&g);
        assert_eq!(h.f64("psi_cpu_some_stall_percent"), Some(50.0));
        assert_eq!(h.f64("psi_memory_some_stall_percent"), Some(100.0));
        assert_eq!(h.f64("psi_memory_full_stall_percent"), Some(0.0));
        assert_eq!(h.f64("psi_io_some_stall_percent"), Some(0.0));
        // The stall counter going backwards is a reset, not a negative rate.
        fs.file("/proc/pressure/cpu", line("some", 1.5, 10));
        let g = sample(&mut c, 4);
        assert_eq!(
            host(&g).metric("psi_cpu_some_stall_percent").copied(),
            na(Unavailable::CounterReset)
        );
    }

    #[test]
    fn a_resource_that_cannot_be_read_is_marked_and_the_rest_published() {
        for (broken, keys, intact) in [
            (
                "cpu",
                ["psi_cpu_some_avg10", "psi_cpu_full_stall_percent"],
                "psi_io_full_avg10",
            ),
            (
                "memory",
                ["psi_memory_some_avg60", "psi_memory_full_avg300"],
                "psi_cpu_some_avg10",
            ),
            (
                "io",
                ["psi_io_some_avg10", "psi_io_full_stall_percent"],
                "psi_memory_full_avg10",
            ),
        ] {
            let fs = machine(0);
            fs.fail(
                &format!("/proc/pressure/{broken}"),
                KernelError::PermissionDenied,
            );
            let g = sample(&mut collector(&fs), 1);
            let h = host(&g);
            for key in keys {
                assert_eq!(
                    h.metric(key).copied(),
                    na(Unavailable::PermissionDenied),
                    "{broken} {key}"
                );
            }
            assert!(
                matches!(h.metric(intact), Some(Metric::Valid(_))),
                "{broken} unreadable, {intact} published"
            );
        }
    }

    #[test]
    fn a_kernel_without_psi_is_unavailable_with_the_reason() {
        let fs = Arc::new(MemoryKernelFs::new());
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        assert!(e.detail.contains("CONFIG_PSI"), "{}", e.detail);
    }
}
