// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! System memory, swap and paging activity.
//!
//! Swap *occupancy* says little about current pressure; the paging rates
//! published here (swap-in/out, major faults, direct reclaim) together with
//! PSI are what show whether the system is actively short of memory.

use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{CollectorId, EntityId, EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::{find_key, key_values};

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("memory");

#[derive(Debug)]
pub struct MemoryCollector {
    env: Env,
    rates: RateTracker<&'static str>,
}

impl MemoryCollector {
    pub fn new(env: Env) -> Self {
        MemoryCollector {
            env,
            rates: RateTracker::new(),
        }
    }
}

impl Collector for MemoryCollector {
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
        let mi = self
            .env
            .fs
            .read_string("/proc/meminfo", SMALL)
            .map_err(|e| CollectorError::from_kernel("/proc/meminfo", &e))?;
        let get = |k: &str| find_key(&mi, k);
        let total = get("MemTotal")
            .ok_or_else(|| CollectorError::new(Unavailable::InvalidData, "MemTotal missing"))?;
        let opt =
            |v: Option<u64>| v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64);
        let mut n = NodeUpdate::new(EntityKind::Host, EntityId::host())
            .metric("memory_total_bytes", Metric::u64(total));
        // MemAvailable exists since 3.14; without it "used" cannot be derived honestly.
        let avail = get("MemAvailable");
        n.push_metric("memory_available_bytes", opt(avail));
        n.push_metric(
            "memory_used_bytes",
            opt(avail.map(|a| total.saturating_sub(a))),
        );
        n.push_metric(
            "memory_used_percent",
            avail.map_or(Metric::unavailable(Unavailable::Unsupported), |a| {
                Metric::f64(100.0 * total.saturating_sub(a) as f64 / total.max(1) as f64)
            }),
        );
        for (key, field) in [
            ("memory_free_bytes", "MemFree"),
            ("memory_buffers_bytes", "Buffers"),
            ("memory_cached_bytes", "Cached"),
            ("memory_shared_bytes", "Shmem"),
            ("memory_dirty_bytes", "Dirty"),
            ("memory_slab_reclaimable_bytes", "SReclaimable"),
            ("memory_slab_unreclaimable_bytes", "SUnreclaim"),
            ("memory_anon_bytes", "AnonPages"),
            ("swap_total_bytes", "SwapTotal"),
            ("swap_free_bytes", "SwapFree"),
            ("zswap_bytes", "Zswap"),
        ] {
            n.push_metric(key, opt(get(field)));
        }
        let swap_used = get("SwapTotal")
            .zip(get("SwapFree"))
            .map(|(t, f)| t.saturating_sub(f));
        n.push_metric("swap_used_bytes", opt(swap_used));

        match self.env.fs.read_string("/proc/vmstat", SMALL) {
            Ok(vm) => {
                let now = ctx.now;
                self.rates.begin();
                let mut scan_direct = 0u64;
                let mut have_scan = false;
                for (k, v) in key_values(&vm) {
                    let key = match k {
                        "pswpin" => "swap_in_pages_per_second",
                        "pswpout" => "swap_out_pages_per_second",
                        "pgmajfault" => "major_faults_per_second",
                        "pgfault" => "page_faults_per_second",
                        "oom_kill" => {
                            n.push_metric("oom_kills_total", Metric::u64(v));
                            "oom_kills_per_second"
                        }
                        // Pages scanned by direct reclaim (one counter, or
                        // one per zone on older kernels); the throttle
                        // counter counts throttled tasks instead.
                        k if k.starts_with("pgscan_direct") && k != "pgscan_direct_throttle" => {
                            scan_direct = scan_direct.saturating_add(v);
                            have_scan = true;
                            continue;
                        }
                        _ => continue,
                    };
                    let m = self.rates.metric(key, v, now, CounterWidth::Bits64);
                    n.push_metric(key, m);
                }
                if have_scan {
                    let m = self.rates.metric(
                        "direct_reclaim_pages_per_second",
                        scan_direct,
                        now,
                        CounterWidth::Bits64,
                    );
                    n.push_metric("direct_reclaim_pages_per_second", m);
                }
                self.rates.sweep();
            }
            Err(e) => {
                let m = Metric::unavailable(crate::unavailable_from(&e));
                for k in [
                    "swap_in_pages_per_second",
                    "swap_out_pages_per_second",
                    "major_faults_per_second",
                ] {
                    n.push_metric(k, m);
                }
            }
        }
        let mut patch = ctx.patch(ID);
        patch.node(n);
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

    const MEMINFO: &str = "MemTotal:       16000000 kB\nMemFree:         2000000 kB\n\
MemAvailable:   10000000 kB\nBuffers:          100000 kB\nCached:          3000000 kB\n\
SwapTotal:       4000000 kB\nSwapFree:        3000000 kB\nDirty:               400 kB\n\
Shmem:            500000 kB\nSReclaimable:     200000 kB\nSUnreclaim:       100000 kB\n\
AnonPages:       5000000 kB\nZswap:                10 kB\n";

    fn vmstat(scale: u64) -> String {
        format!(
            "pswpin {}\npswpout {}\npgmajfault {}\npgfault {}\noom_kill {}\n\
pgscan_direct {}\npgscan_direct_normal {}\npgscan_direct_throttle {}\nnr_free_pages 12345\n",
            10 * scale,
            20 * scale,
            30 * scale,
            1000 * scale,
            scale,
            100 * scale,
            50 * scale,
            7 * scale
        )
    }

    fn collector(fs: &Arc<MemoryKernelFs>) -> MemoryCollector {
        MemoryCollector::new(Env::simulated(fs.clone(), Arc::default()))
    }

    #[test]
    fn occupancy_is_derived_from_meminfo_in_bytes() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/meminfo", MEMINFO);
        let g = sample(&mut collector(&fs), 1);
        let h = host(&g);
        let kb = |v: f64| Some(v * 1024.0);
        assert_eq!(
            [
                h.f64("memory_total_bytes"),
                h.f64("memory_available_bytes"),
                h.f64("memory_used_bytes"),
                h.f64("memory_free_bytes"),
                h.f64("memory_buffers_bytes"),
                h.f64("memory_cached_bytes"),
                h.f64("memory_shared_bytes"),
                h.f64("memory_dirty_bytes"),
                h.f64("memory_slab_reclaimable_bytes"),
                h.f64("memory_slab_unreclaimable_bytes"),
                h.f64("memory_anon_bytes"),
                h.f64("swap_total_bytes"),
                h.f64("swap_free_bytes"),
                h.f64("swap_used_bytes"),
                h.f64("zswap_bytes"),
            ],
            [
                kb(16e6),
                kb(10e6),
                kb(6e6),
                kb(2e6),
                kb(1e5),
                kb(3e6),
                kb(5e5),
                kb(400.0),
                kb(2e5),
                kb(1e5),
                kb(5e6),
                kb(4e6),
                kb(3e6),
                kb(1e6),
                kb(10.0),
            ]
        );
        assert_eq!(h.f64("memory_used_percent"), Some(37.5));
    }

    #[test]
    fn a_kernel_without_memavailable_gets_no_made_up_usage() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/meminfo", "MemTotal: 1000 kB\nMemFree: 400 kB\n");
        let g = sample(&mut collector(&fs), 1);
        let h = host(&g);
        for key in [
            "memory_available_bytes",
            "memory_used_bytes",
            "memory_used_percent",
            "swap_total_bytes",
            "swap_used_bytes",
            "zswap_bytes",
        ] {
            assert_eq!(
                h.metric(key).copied(),
                na(Unavailable::Unsupported),
                "{key}"
            );
        }
        assert_eq!(h.f64("memory_free_bytes"), Some(400.0 * 1024.0));
    }

    #[test]
    fn usage_never_goes_negative_when_available_exceeds_total() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/meminfo",
            "MemTotal: 1000 kB\nMemAvailable: 1500 kB\nSwapTotal: 10 kB\nSwapFree: 20 kB\n",
        );
        let g = sample(&mut collector(&fs), 1);
        let h = host(&g);
        assert_eq!(
            [
                h.f64("memory_used_bytes"),
                h.f64("memory_used_percent"),
                h.f64("swap_used_bytes")
            ],
            [Some(0.0); 3]
        );
    }

    #[test]
    fn meminfo_is_required_and_needs_a_total() {
        let fs = Arc::new(MemoryKernelFs::new());
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        fs.fail("/proc/meminfo", KernelError::PermissionDenied);
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
        fs.file("/proc/meminfo", "MemFree: 400 kB\n");
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::InvalidData, "MemTotal missing")
        );
    }

    #[test]
    fn paging_rates_need_two_samples_and_follow_the_counters() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/meminfo", MEMINFO)
            .file("/proc/vmstat", vmstat(100));
        let mut c = collector(&fs);
        let first = sample(&mut c, 1);
        let rate_keys = [
            "swap_in_pages_per_second",
            "swap_out_pages_per_second",
            "major_faults_per_second",
            "page_faults_per_second",
            "oom_kills_per_second",
            "direct_reclaim_pages_per_second",
        ];
        for key in rate_keys {
            assert_eq!(
                host(&first).metric(key).copied(),
                na(Unavailable::Pending),
                "{key}"
            );
        }
        assert_eq!(host(&first).f64("oom_kills_total"), Some(100.0));
        // Two seconds later each counter has advanced by 200 units of its scale.
        fs.file("/proc/vmstat", vmstat(300));
        let second = sample(&mut c, 3);
        let h = host(&second);
        assert_eq!(
            rate_keys.map(|k| h.f64(k)),
            [
                Some(1000.0),
                Some(2000.0),
                Some(3000.0),
                Some(100_000.0),
                Some(100.0),
                // The page scan counters are summed; the throttle count
                // counts events, not pages.
                Some(15_000.0),
            ]
        );
        assert_eq!(h.f64("oom_kills_total"), Some(300.0));
    }

    #[test]
    fn a_counter_that_goes_backwards_is_a_reset_not_a_spike() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/meminfo", MEMINFO)
            .file("/proc/vmstat", vmstat(300));
        let mut c = collector(&fs);
        sample(&mut c, 1);
        fs.file("/proc/vmstat", vmstat(100));
        let g = sample(&mut c, 2);
        assert_eq!(
            host(&g).metric("swap_in_pages_per_second").copied(),
            na(Unavailable::CounterReset)
        );
        assert_eq!(
            host(&g).metric("direct_reclaim_pages_per_second").copied(),
            na(Unavailable::CounterReset)
        );
    }

    #[test]
    fn a_kernel_without_the_optional_counters_publishes_only_what_exists() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/meminfo", MEMINFO)
            .file("/proc/vmstat", "pswpin 5\nnr_free_pages 1\n");
        let g = sample(&mut collector(&fs), 1);
        let h = host(&g);
        assert_eq!(
            h.metric("swap_in_pages_per_second").copied(),
            na(Unavailable::Pending)
        );
        for key in [
            "direct_reclaim_pages_per_second",
            "oom_kills_total",
            "oom_kills_per_second",
            "major_faults_per_second",
        ] {
            assert!(h.metric(key).is_none(), "{key}");
        }
    }

    #[test]
    fn an_unreadable_vmstat_marks_the_paging_rates_with_the_reason() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/meminfo", MEMINFO);
        let g = sample(&mut collector(&fs), 1);
        for key in [
            "swap_in_pages_per_second",
            "swap_out_pages_per_second",
            "major_faults_per_second",
        ] {
            assert_eq!(
                host(&g).metric(key).copied(),
                na(Unavailable::Unsupported),
                "{key}"
            );
        }
        fs.fail("/proc/vmstat", KernelError::PermissionDenied);
        let g = sample(&mut collector(&fs), 1);
        assert_eq!(
            host(&g).metric("swap_in_pages_per_second").copied(),
            na(Unavailable::PermissionDenied)
        );
    }
}
