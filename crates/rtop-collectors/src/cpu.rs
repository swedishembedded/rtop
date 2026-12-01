// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! CPU utilisation and topology.
//!
//! Topology is read from sysfs and never assumed: CPU numbering may be
//! sparse, CPUs may go offline, cores may have one or several threads and
//! hybrid parts expose distinct performance/efficiency core types.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker, counter_delta};
use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate, Scope,
    Unavailable,
};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::system::{self, CpuTimes};

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("cpu");

#[derive(Debug, Clone, Default)]
struct Topology {
    package: Option<u32>,
    core: Option<u32>,
    core_type: Option<&'static str>,
}

#[derive(Debug)]
pub struct CpuCollector {
    env: Env,
    prev: HashMap<Option<u32>, CpuTimes>,
    rates: RateTracker<&'static str>,
    topology: BTreeMap<u32, Topology>,
    topology_age: u32,
}

impl CpuCollector {
    pub fn new(env: Env) -> Self {
        CpuCollector {
            env,
            prev: HashMap::new(),
            rates: RateTracker::new(),
            topology: BTreeMap::new(),
            topology_age: u32::MAX,
        }
    }

    fn refresh_topology(&mut self, cpus: &[u32]) {
        let fs = &self.env.fs;
        let hybrid: Vec<(&'static str, Vec<u32>)> = [
            ("performance", "/sys/devices/cpu_core/cpus"),
            ("efficiency", "/sys/devices/cpu_atom/cpus"),
        ]
        .into_iter()
        .filter_map(|(t, p)| {
            fs.read_attr(p)
                .ok()
                .and_then(|s| system::cpu_list(&s))
                .map(|l| (t, l))
        })
        .collect();
        self.topology.clear();
        for &cpu in cpus {
            let base = format!("/sys/devices/system/cpu/cpu{cpu}/topology");
            let read = |f: &str| {
                fs.read_u64(&format!("{base}/{f}"))
                    .ok()
                    .and_then(|v| u32::try_from(v).ok())
            };
            let core_type = hybrid
                .iter()
                .find(|(_, l)| l.contains(&cpu))
                .map(|(t, _)| *t);
            self.topology.insert(
                cpu,
                Topology {
                    package: read("physical_package_id"),
                    core: read("core_id"),
                    core_type,
                },
            );
        }
        self.topology_age = 0;
    }

    /// Utilisation percentages between two readings; `None` without baseline
    /// or when counters went backwards (CPU hotplug, suspend glitches).
    fn usage(prev: Option<&CpuTimes>, cur: &CpuTimes) -> Option<[f64; 5]> {
        let p = prev?;
        let total = counter_delta(p.total(), cur.total(), CounterWidth::Bits64).ok()?;
        if total == 0 {
            return None;
        }
        let pct = |a: u64, b: u64| {
            counter_delta(a, b, CounterWidth::Bits64)
                .ok()
                .map(|d| 100.0 * d as f64 / total as f64)
        };
        Some([
            pct(p.busy(), cur.busy())?,
            pct(p.user + p.nice, cur.user + cur.nice)?,
            pct(
                p.system + p.irq + p.softirq,
                cur.system + cur.irq + cur.softirq,
            )?,
            pct(p.iowait, cur.iowait)?,
            pct(p.steal, cur.steal)?,
        ])
    }
}

impl Collector for CpuCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_millis(1000),
            timeout: Duration::from_secs(2),
            isolation: Isolation::Fast,
            essential: true,
            nice: 0,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let text = self
            .env
            .fs
            .read_string("/proc/stat", SMALL)
            .map_err(|e| CollectorError::from_kernel("/proc/stat", &e))?;
        let stat = system::proc_stat(&text);
        let total = stat.total.ok_or_else(|| {
            CollectorError::new(Unavailable::InvalidData, "/proc/stat has no cpu line")
        })?;
        let cpus: Vec<u32> = stat.cpus.iter().map(|c| c.0).collect();
        // Rediscover topology periodically and whenever the online set changes.
        if self.topology_age > 30 || self.topology.keys().ne(cpus.iter()) {
            self.refresh_topology(&cpus);
        }
        self.topology_age += 1;

        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::LogicalCpu))
            .complete(Scope::Nodes(EntityKind::CpuCore))
            .complete(Scope::Nodes(EntityKind::CpuPackage))
            .complete(Scope::Edges(EdgeKind::Contains));
        let host = EntityId::host();
        let mut h = NodeUpdate::new(EntityKind::Host, host.clone())
            .metric("logical_cpus", Metric::u64(cpus.len() as u64));
        let pending = Metric::unavailable(Unavailable::Pending);
        let u = Self::usage(self.prev.get(&None), &total);
        for (i, key) in [
            "cpu_usage_percent",
            "cpu_user_percent",
            "cpu_system_percent",
            "cpu_iowait_percent",
            "cpu_steal_percent",
        ]
        .into_iter()
        .enumerate()
        {
            h.push_metric(key, u.map_or(pending, |u| Metric::f64(u[i])));
        }
        self.prev.insert(None, total);
        self.rates.begin();
        let now = ctx.now;
        for (key, v) in [
            ("context_switches_per_second", stat.context_switches),
            ("interrupts_per_second", stat.interrupts),
            ("forks_per_second", stat.forks),
        ] {
            h.push_metric(
                key,
                v.map_or(Metric::unavailable(Unavailable::Unsupported), |v| {
                    self.rates.metric(key, v, now, CounterWidth::Bits64)
                }),
            );
        }
        self.rates.sweep();
        if let Some(b) = stat.procs_blocked {
            h.push_metric("procs_blocked", Metric::u64(b));
        }
        if let Ok(model) = self.env.fs.read_string("/proc/cpuinfo", 4 << 20)
            && let Some(m) = model.lines().find_map(|l| {
                l.strip_prefix("model name")
                    .and_then(|r| r.split_once(':'))
                    .map(|(_, v)| v.trim().to_owned())
            })
        {
            h = h.text("cpu_model", &m);
        }
        patch.node(h);

        let mut packages = BTreeMap::new();
        for (cpu, times) in &stat.cpus {
            let id = EntityId::new(EntityKind::LogicalCpu, cpu);
            let mut n = NodeUpdate::new(EntityKind::LogicalCpu, id.clone()).attr("index", *cpu);
            n.push_metric(
                "cpu_usage_percent",
                Self::usage(self.prev.get(&Some(*cpu)), times)
                    .map_or(pending, |u| Metric::f64(u[0])),
            );
            let freq = self.env.fs.read_u64(&format!(
                "/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_cur_freq"
            ));
            n.push_metric(
                "frequency_mhz",
                freq.map_or(Metric::unavailable(Unavailable::Unsupported), |khz| {
                    Metric::f64(khz as f64 / 1000.0)
                }),
            );
            let topo = self.topology.get(cpu).cloned().unwrap_or_default();
            if let Some(t) = topo.core_type {
                n = n.attr("core_type", t);
            }
            patch.node(n);
            if let (Some(pkg), Some(core)) = (topo.package, topo.core) {
                let pkg_id = EntityId::new(EntityKind::CpuPackage, pkg);
                let core_id = EntityId::new(EntityKind::CpuCore, format_args!("{pkg}.{core}"));
                packages.entry(pkg).or_insert_with(|| pkg_id.clone());
                let mut c = NodeUpdate::new(EntityKind::CpuCore, core_id.clone())
                    .attr("package", pkg)
                    .attr("core", core);
                if let Some(t) = topo.core_type {
                    c = c.attr("core_type", t);
                }
                patch.node(c);
                patch.edge(EdgeUpdate::new(
                    EdgeKind::Contains,
                    pkg_id,
                    core_id.clone(),
                    Evidence::KernelConfirmed,
                ));
                patch.edge(EdgeUpdate::new(
                    EdgeKind::Contains,
                    core_id,
                    id,
                    Evidence::KernelConfirmed,
                ));
            }
            self.prev.insert(Some(*cpu), *times);
        }
        self.prev.retain(|k, _| k.is_none_or(|c| cpus.contains(&c)));
        for (pkg, id) in packages {
            patch.node(NodeUpdate::new(EntityKind::CpuPackage, id.clone()).attr("index", pkg));
            patch.edge(EdgeUpdate::new(
                EdgeKind::Contains,
                host.clone(),
                id,
                Evidence::KernelConfirmed,
            ));
        }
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
    use rtop_core::SystemGraph;
    use rtop_linux::{KernelError, MemoryKernelFs};
    use std::sync::Arc;

    /// `/proc/stat` with the aggregate line and one line per `(cpu, times)`.
    fn stat(total: &str, cpus: &[(u32, &str)], tail: &str) -> String {
        let mut s = format!("cpu  {total}\n");
        for (i, t) in cpus {
            s += &format!("cpu{i} {t}\n");
        }
        s + tail
    }

    /// `(source, target)` of every `Contains` edge, sorted.
    fn contains(g: &SystemGraph) -> Vec<(String, String)> {
        let mut v: Vec<_> = g
            .edges_of(EdgeKind::Contains)
            .map(|e| (e.key.source.to_string(), e.key.target.to_string()))
            .collect();
        v.sort();
        v
    }

    fn collector(fs: &Arc<MemoryKernelFs>) -> CpuCollector {
        CpuCollector::new(Env::simulated(fs.clone(), Arc::default()))
    }

    fn cpu(g: &SystemGraph, i: u32) -> &rtop_core::Node {
        g.node(&EntityId::new(EntityKind::LogicalCpu, i)).unwrap()
    }

    fn topology(fs: &MemoryKernelFs, cpu: u32, package: u32, core: u32) {
        let t = format!("/sys/devices/system/cpu/cpu{cpu}/topology");
        fs.file(&format!("{t}/physical_package_id"), format!("{package}\n"))
            .file(&format!("{t}/core_id"), format!("{core}\n"));
    }

    #[test]
    fn utilisation_is_the_share_of_the_ticks_between_two_samples() {
        let fs = Arc::new(MemoryKernelFs::new());
        let times = "100 10 100 770 0 10 10 0";
        fs.file("/proc/stat", stat(times, &[(0, times)], ""));
        let mut c = collector(&fs);
        let g = sample(&mut c, 1);
        let keys = [
            "cpu_usage_percent",
            "cpu_user_percent",
            "cpu_system_percent",
            "cpu_iowait_percent",
            "cpu_steal_percent",
        ];
        for key in keys {
            assert_eq!(
                host(&g).metric(key).copied(),
                na(Unavailable::Pending),
                "{key}"
            );
        }
        assert_eq!(
            cpu(&g, 0).metric("cpu_usage_percent").copied(),
            na(Unavailable::Pending)
        );
        // Over 200 ticks: user 60 + nice 20, system 30 + irq 5 + softirq 5,
        // steal 10 (all busy, 130), iowait 20 and idle 50.
        let times = "160 30 130 820 20 15 15 10";
        fs.file("/proc/stat", stat(times, &[(0, times)], ""));
        let g = sample(&mut c, 2);
        assert_eq!(
            keys.map(|k| host(&g).f64(k)),
            [Some(65.0), Some(40.0), Some(20.0), Some(10.0), Some(5.0)]
        );
        assert_eq!(cpu(&g, 0).f64("cpu_usage_percent"), Some(65.0));
    }

    #[test]
    fn an_interval_without_ticks_or_with_counters_going_back_has_no_utilisation() {
        let fs = Arc::new(MemoryKernelFs::new());
        let times = "100 0 100 800 0 0 0 0";
        fs.file("/proc/stat", stat(times, &[], ""));
        let mut c = collector(&fs);
        sample(&mut c, 1);
        let g = sample(&mut c, 2);
        assert_eq!(
            host(&g).metric("cpu_usage_percent").copied(),
            na(Unavailable::Pending),
            "no tick passed"
        );
        fs.file("/proc/stat", stat("200 0 100 800 50 0 0 0", &[], ""));
        assert_eq!(
            host(&sample(&mut c, 3)).f64("cpu_usage_percent"),
            Some(100.0 * 100.0 / 150.0)
        );
        // The total moves forward but iowait went back: no share can be
        // told honestly.
        fs.file("/proc/stat", stat("300 0 100 850 40 0 0 0", &[], ""));
        assert_eq!(
            host(&sample(&mut c, 4)).metric("cpu_user_percent").copied(),
            na(Unavailable::Pending)
        );
        fs.file("/proc/stat", stat("10 0 10 80 0 0 0 0", &[], ""));
        assert_eq!(
            host(&sample(&mut c, 5))
                .metric("cpu_usage_percent")
                .copied(),
            na(Unavailable::Pending),
            "everything went back"
        );
    }

    #[test]
    fn kernel_rates_the_model_and_blocked_tasks_are_published_when_present() {
        let fs = Arc::new(MemoryKernelFs::new());
        let kernel = |n: u64| {
            format!(
                "ctxt {}\nintr {} 1 2 3\nprocesses {}\nprocs_blocked 4\n",
                1000 * n,
                500 * n,
                10 * n
            )
        };
        fs.file("/proc/stat", stat("1 0 1 8 0 0 0 0", &[], &kernel(1)))
            .file(
                "/proc/cpuinfo",
                "processor\t: 0\nvendor_id\t: DemoVendor\nmodel name\t: Demo CPU @ 3.00GHz\n",
            );
        let mut c = collector(&fs);
        let g = sample(&mut c, 1);
        assert_eq!(host(&g).text("cpu_model"), Some("Demo CPU @ 3.00GHz"));
        assert_eq!(host(&g).f64("procs_blocked"), Some(4.0));
        assert_eq!(host(&g).f64("logical_cpus"), Some(0.0));
        assert_eq!(
            host(&g).metric("forks_per_second").copied(),
            na(Unavailable::Pending)
        );
        fs.file("/proc/stat", stat("2 0 2 16 0 0 0 0", &[], &kernel(3)));
        let g = sample(&mut c, 3);
        assert_eq!(
            [
                "context_switches_per_second",
                "interrupts_per_second",
                "forks_per_second"
            ]
            .map(|k| host(&g).f64(k)),
            [Some(1000.0), Some(500.0), Some(10.0)]
        );
    }

    #[test]
    fn what_the_kernel_does_not_report_is_absent_or_unsupported() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/stat", stat("1 0 1 8 0 0 0 0", &[], ""))
            // An architecture whose cpuinfo has no "model name".
            .file("/proc/cpuinfo", "processor\t: 0\nBogoMIPS\t: 48.00\n");
        let g = sample(&mut collector(&fs), 1);
        let h = host(&g);
        assert_eq!(h.text("cpu_model"), None);
        assert!(h.metric("procs_blocked").is_none());
        for key in [
            "context_switches_per_second",
            "interrupts_per_second",
            "forks_per_second",
        ] {
            assert_eq!(
                h.metric(key).copied(),
                na(Unavailable::Unsupported),
                "{key}"
            );
        }
        fs.remove("/proc/cpuinfo");
        assert_eq!(
            host(&sample(&mut collector(&fs), 1)).text("cpu_model"),
            None
        );
    }

    #[test]
    fn the_cpu_table_is_required_and_needs_its_aggregate_line() {
        let fs = Arc::new(MemoryKernelFs::new());
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        fs.fail("/proc/stat", KernelError::PermissionDenied);
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
        fs.file("/proc/stat", "ctxt 5\n");
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::InvalidData, "/proc/stat has no cpu line")
        );
    }

    #[test]
    fn topology_frequency_and_core_types_come_from_sysfs() {
        let fs = Arc::new(MemoryKernelFs::new());
        let t = "10 0 10 80 0 0 0 0";
        // Sparse numbering: CPU 1 is offline. CPU 5 has no topology files.
        fs.file("/proc/stat", stat(t, &[(0, t), (2, t), (3, t), (5, t)], ""));
        topology(&fs, 0, 0, 0);
        topology(&fs, 2, 0, 0);
        topology(&fs, 3, 0, 8);
        // The core id file exists, the package id does not.
        fs.file("/sys/devices/system/cpu/cpu5/topology/core_id", "1\n");
        fs.file("/sys/devices/cpu_core/cpus", "0,2\n")
            .file("/sys/devices/cpu_atom/cpus", "3-4\n")
            .file(
                "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
                "3200000\n",
            );
        let g = sample(&mut collector(&fs), 1);
        assert_eq!(host(&g).f64("logical_cpus"), Some(4.0));
        assert_eq!(
            cpu(&g, 0).metric("frequency_mhz").map(|m| m.as_f64()),
            Some(Some(3200.0))
        );
        assert_eq!(
            cpu(&g, 2).metric("frequency_mhz").copied(),
            na(Unavailable::Unsupported)
        );
        assert_eq!(
            [0, 2, 3, 5].map(|i| cpu(&g, i).text("core_type")),
            [
                Some("performance"),
                Some("performance"),
                Some("efficiency"),
                None
            ]
        );
        let core = |id: &str| {
            g.node(&EntityId::new(EntityKind::CpuCore, id))
                .unwrap_or_else(|| panic!("core {id}"))
        };
        assert_eq!(core("0.0").text("core_type"), Some("performance"));
        assert_eq!(core("0.8").text("core_type"), Some("efficiency"));
        assert_eq!(g.nodes_of(EntityKind::CpuCore).count(), 2);
        assert_eq!(g.nodes_of(EntityKind::CpuPackage).count(), 1);
        assert_eq!(
            contains(&g),
            [
                ("cpu_core:0.0", "cpu:0"),
                ("cpu_core:0.0", "cpu:2"),
                ("cpu_core:0.8", "cpu:3"),
                ("cpu_package:0", "cpu_core:0.0"),
                ("cpu_package:0", "cpu_core:0.8"),
                ("host:local", "cpu_package:0"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }

    #[test]
    fn topology_is_cached_and_refreshed_on_a_change_of_cpus_or_after_thirty_passes() {
        let fs = Arc::new(MemoryKernelFs::new());
        let t = "10 0 10 80 0 0 0 0";
        fs.file("/proc/stat", stat(t, &[(0, t)], ""));
        topology(&fs, 0, 0, 0);
        let mut c = collector(&fs);
        let core_of_cpu = |g: &SystemGraph| {
            contains(g)
                .into_iter()
                .find(|(_, cpu)| cpu == "cpu:0")
                .unwrap()
                .0
        };
        assert_eq!(core_of_cpu(&sample(&mut c, 1)), "cpu_core:0.0");
        topology(&fs, 0, 0, 7);
        // Passes 2 to 31 still show what was read on the first.
        for pass in 2..=31 {
            assert_eq!(core_of_cpu(&sample(&mut c, pass)), "cpu_core:0.0", "{pass}");
        }
        assert_eq!(core_of_cpu(&sample(&mut c, 32)), "cpu_core:0.7");
        // A CPU coming online is discovered at once.
        topology(&fs, 0, 0, 9);
        topology(&fs, 1, 0, 9);
        fs.file("/proc/stat", stat(t, &[(0, t), (1, t)], ""));
        assert_eq!(core_of_cpu(&sample(&mut c, 33)), "cpu_core:0.9");
    }

    #[test]
    fn a_cpu_that_goes_offline_loses_its_baseline() {
        let fs = Arc::new(MemoryKernelFs::new());
        let t0 = "100 0 100 800 0 0 0 0";
        fs.file("/proc/stat", stat(t0, &[(0, t0), (1, t0)], ""));
        let mut c = collector(&fs);
        sample(&mut c, 1);
        fs.file("/proc/stat", stat(t0, &[(0, t0)], ""));
        sample(&mut c, 2);
        // CPU 1 returns with counters that look like a continuation of the
        // old ones; without a baseline its first reading has no rate.
        let t1 = "150 0 150 900 0 0 0 0";
        fs.file("/proc/stat", stat(t1, &[(0, t1), (1, t1)], ""));
        let g = sample(&mut c, 3);
        assert_eq!(
            cpu(&g, 1).metric("cpu_usage_percent").copied(),
            na(Unavailable::Pending)
        );
        assert_eq!(cpu(&g, 0).f64("cpu_usage_percent"), Some(50.0));
    }
}
