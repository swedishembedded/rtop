// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! rtop's own resource consumption, so its overhead is always visible.

use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{CollectorId, EntityId, EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::pid;

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("monitor");

#[derive(Debug)]
pub struct MonitorCollector {
    env: Env,
    rates: RateTracker<()>,
}

impl MonitorCollector {
    pub fn new(env: Env) -> Self {
        MonitorCollector {
            env,
            rates: RateTracker::new(),
        }
    }
}

impl Collector for MonitorCollector {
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
        let Some(me) = self.env.self_pid else {
            return Err(CollectorError::new(
                Unavailable::NotMeasurable,
                "not observing the live system",
            ));
        };
        let mut buf = Vec::new();
        self.env
            .fs
            .read(&format!("/proc/{me}/stat"), &mut buf, SMALL)
            .map_err(|e| CollectorError::from_kernel("/proc/self/stat", &e))?;
        let st = pid::stat(&buf)
            .ok_or_else(|| CollectorError::new(Unavailable::InvalidData, "/proc/self/stat"))?;
        let status = self
            .env
            .fs
            .read_string(&format!("/proc/{me}/status"), SMALL)
            .map(|s| pid::status(&s))
            .unwrap_or_default();
        self.rates.begin();
        let cpu = self
            .rates
            .observe((), st.utime + st.stime, ctx.now, CounterWidth::Bits64);
        self.rates.sweep();
        let ticks = self.env.clock_ticks.max(1) as f64;
        let mut patch = ctx.patch(ID);
        patch.node(
            NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric(
                    "rtop_cpu_percent",
                    Metric::from_result(cpu.map(|t| 100.0 * t / ticks).map_err(Unavailable::from)),
                )
                .metric(
                    "rtop_rss_bytes",
                    status
                        .vm_rss
                        .map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64),
                )
                .metric("rtop_threads", Metric::u64(st.num_threads))
                .metric("rtop_nice", Metric::i64(st.nice)),
        );
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::{host, na, sample, try_sample};
    use rtop_linux::{KernelError, MemoryKernelFs};
    use std::sync::Arc;

    /// A stat line: utime and stime in ticks, nice, threads and start time.
    fn stat(utime: u64, stime: u64) -> String {
        format!("42 (rtop) S 1 42 42 0 -1 0 0 0 0 0 {utime} {stime} 0 0 20 -5 7 0 500 0 0\n")
    }

    fn collector(fs: &Arc<MemoryKernelFs>, pid: Option<u32>) -> MonitorCollector {
        let mut env = Env::simulated(fs.clone(), Arc::default());
        env.self_pid = pid;
        MonitorCollector::new(env)
    }

    #[test]
    fn rtops_own_cost_is_published() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/42/stat", stat(100, 50))
            .file("/proc/42/status", "Name:\trtop\nVmRSS:\t   2048 kB\n");
        let mut c = collector(&fs, Some(42));
        let first = sample(&mut c, 1);
        assert_eq!(
            host(&first).metric("rtop_cpu_percent").copied(),
            na(Unavailable::Pending)
        );
        assert_eq!(
            [
                host(&first).f64("rtop_rss_bytes"),
                host(&first).f64("rtop_threads"),
                host(&first).f64("rtop_nice")
            ],
            [Some(2048.0 * 1024.0), Some(7.0), Some(-5.0)]
        );
        // 100 ticks of 1/100 s CPU over 2 s of wall time: 50 %.
        fs.file("/proc/42/stat", stat(150, 100));
        let second = sample(&mut c, 3);
        assert_eq!(host(&second).f64("rtop_cpu_percent"), Some(50.0));
    }

    #[test]
    fn the_cpu_percent_follows_the_clock_tick_rate() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/42/stat", stat(0, 0));
        let mut env = Env::simulated(fs.clone(), Arc::default());
        env.self_pid = Some(42);
        env.clock_ticks = 250;
        let mut c = MonitorCollector::new(env);
        sample(&mut c, 1);
        fs.file("/proc/42/stat", stat(200, 50));
        assert_eq!(
            host(&sample(&mut c, 2)).f64("rtop_cpu_percent"),
            Some(100.0)
        );
    }

    #[test]
    fn a_missing_status_leaves_only_the_resident_size_unavailable() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/42/stat", stat(1, 1));
        let g = sample(&mut collector(&fs, Some(42)), 1);
        assert_eq!(
            host(&g).metric("rtop_rss_bytes").copied(),
            na(Unavailable::Unsupported)
        );
        assert_eq!(host(&g).f64("rtop_threads"), Some(7.0));
    }

    #[test]
    fn it_observes_only_the_live_system_and_a_readable_stat() {
        let fs = Arc::new(MemoryKernelFs::new());
        let e = try_sample(&mut collector(&fs, None), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::NotMeasurable);
        let e = try_sample(&mut collector(&fs, Some(42)), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        fs.fail("/proc/42/stat", KernelError::PermissionDenied);
        let e = try_sample(&mut collector(&fs, Some(42)), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
        fs.file("/proc/42/stat", "garbage");
        let e = try_sample(&mut collector(&fs, Some(42)), 1).unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::InvalidData, "/proc/self/stat")
        );
    }
}
