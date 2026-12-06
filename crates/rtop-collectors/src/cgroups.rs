// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! cgroup v2 workloads: services, containers and their resource accounting.
//!
//! The unified hierarchy is walked (bounded in depth and count). Groups that
//! belong to a container runtime become `container` entities and systemd
//! `.service` groups become `service` entities, each `accounted_to` its
//! cgroup. Their member processes are linked by the process collector's
//! `member_of` edges, so a container's processes are a graph traversal away.
//!
//! Memory is reported raw (`memory.current`) and as a working-set estimate
//! (current minus inactive file cache, Docker's definition on cgroup v2),
//! which is explicitly marked estimated.

use std::collections::HashSet;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, ContainerIdentity, ContainerRuntime, EdgeKind, EdgeUpdate, EngineScope, EntityId,
    EntityKind, Evidence, GraphPatch, Metric, NodeUpdate, Scope, Timestamp, Unavailable, Value,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::{cgroup, find_key, system};

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("cgroups");
const ROOT: &str = "/sys/fs/cgroup";
const MAX_DEPTH: usize = 8;
const MAX_GROUPS: usize = 8192;
/// Processes linked to one workload; a group with more still counts them all.
const MAX_MEMBERS: usize = 512;

#[derive(Debug)]
pub struct CgroupCollector {
    env: Env,
    rates: RateTracker<(String, &'static str)>,
}

impl CgroupCollector {
    pub fn new(env: Env) -> Self {
        CgroupCollector {
            env,
            rates: RateTracker::new(),
        }
    }
}

pub fn cgroup_id(path: &str) -> EntityId {
    EntityId::new(EntityKind::Cgroup, path)
}

/// The child groups among the `entries` of the group at `path`:
/// directories with plain names or systemd unit names (interface files
/// contain a '.', and so may a few directories that are not groups).
fn children(fs: &dyn KernelFs, path: &str, entries: Vec<String>) -> Vec<String> {
    let base = path.trim_end_matches('/');
    let unit = |e: &str| {
        [".slice", ".scope", ".service", ".mount", ".socket"]
            .iter()
            .any(|s| e.ends_with(s))
    };
    entries
        .into_iter()
        .filter(|e| !e.contains('.') || unit(e))
        .map(|e| format!("{base}/{e}"))
        .filter(|child| fs.read_dir(&format!("{ROOT}{child}")).is_ok())
        .collect()
}

/// CPU counters of `cpu.stat`: (key, metric, scale). Microseconds per
/// second scaled by 1e-4 are percent of one CPU.
const CPU_COUNTERS: [(&str, &str, f64); 3] = [
    ("usage_usec", "cpu_usage_percent", 1e-4),
    ("throttled_usec", "cpu_throttled_percent", 1e-4),
    ("nr_throttled", "cpu_throttle_events_per_second", 1.0),
];

impl CgroupCollector {
    /// What the interface files of the group at `path` account for.
    fn account(&mut self, path: &str, now: Timestamp) -> Vec<(&'static str, Metric)> {
        let fs = self.env.fs.clone();
        let dir = format!("{ROOT}{}", path.trim_end_matches('/'));
        let read = |f: &str| fs.read_string(&format!("{dir}/{f}"), SMALL).ok();
        let mut rate = |k: &'static str, v: u64, scale: f64| {
            self.rates
                .scaled((path.to_owned(), k), v, now, CounterWidth::Bits64, scale)
        };
        let mut metrics = Vec::new();
        cpu(&read, &mut rate, &mut metrics);
        memory(&read, &mut metrics);
        io(&read, &mut rate, &mut metrics);
        for (k, f) in [
            ("psi_cpu_some_avg10", "cpu.pressure"),
            ("psi_memory_some_avg10", "memory.pressure"),
            ("psi_io_some_avg10", "io.pressure"),
        ] {
            if let Some(p) = read(f).and_then(|s| system::pressure(&s).some) {
                metrics.push((k, Metric::f64(p.avg10)));
            }
        }
        if let Some(procs) = read("cgroup.procs") {
            let n = procs.lines().filter(|l| !l.is_empty()).count();
            metrics.push(("processes", Metric::u64(n as u64)));
        }
        metrics
    }
}

/// Reads an interface file of the group being accounted.
type Read<'a> = dyn Fn(&str) -> Option<String> + 'a;
/// The rate of a counter of the group being accounted, scaled.
type Rate<'a> = dyn FnMut(&'static str, u64, f64) -> Metric + 'a;
type Metrics = Vec<(&'static str, Metric)>;

/// CPU time, throttling and quota.
fn cpu(read: &Read<'_>, rate: &mut Rate<'_>, out: &mut Metrics) {
    if let Some(cpu) = read("cpu.stat") {
        for (key, metric, scale) in CPU_COUNTERS {
            if let Some(v) = find_key(&cpu, key) {
                out.push((metric, rate(metric, v, scale)));
                if key == "usage_usec" {
                    out.push(("cpu_time_seconds", Metric::f64(v as f64 / 1e6)));
                }
            }
        }
    }
    if let Some(max) = read("cpu.max").and_then(|s| cgroup::cpu_max(&s)) {
        out.push((
            "cpu_quota_cpus",
            max.map_or(Metric::unavailable(Unavailable::NotMeasurable), Metric::f64),
        ));
    }
}

/// Memory use by kind, working set, peak, swap, process count, limit and
/// OOM kills.
fn memory(read: &Read<'_>, out: &mut Metrics) {
    let read_u64 = |f: &str| read(f).and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(cur) = read_u64("memory.current") {
        out.push(("memory_current_bytes", Metric::u64(cur)));
        if let Some(stat) = read("memory.stat") {
            let g = |k| find_key(&stat, k);
            for (k, f) in [
                ("memory_anon_bytes", "anon"),
                ("memory_file_bytes", "file"),
                ("memory_kernel_bytes", "kernel"),
                ("memory_shmem_bytes", "shmem"),
            ] {
                out.extend(g(f).map(|v| (k, Metric::u64(v))));
            }
            if let Some(inactive) = g("inactive_file") {
                out.push((
                    "memory_working_set_bytes",
                    Metric::Estimated(Value::U64(cur.saturating_sub(inactive))),
                ));
            }
        }
    }
    for (k, f) in [
        ("memory_peak_bytes", "memory.peak"),
        ("swap_current_bytes", "memory.swap.current"),
        ("pids_current", "pids.current"),
    ] {
        out.extend(read_u64(f).map(|v| (k, Metric::u64(v))));
    }
    if let Some(l) = read("memory.max").and_then(|s| cgroup::limit(&s)) {
        out.push((
            "memory_limit_bytes",
            match l {
                cgroup::Limit::Bytes(b) => Metric::u64(b),
                cgroup::Limit::Unlimited => Metric::unavailable(Unavailable::NotMeasurable),
            },
        ));
    }
    if let Some(v) = read("memory.events").and_then(|ev| find_key(&ev, "oom_kill")) {
        out.push(("oom_kills_total", Metric::u64(v)));
    }
}

/// Bytes read and written per second over all devices.
fn io(read: &Read<'_>, rate: &mut Rate<'_>, out: &mut Metrics) {
    if let Some(io) = read("io.stat") {
        let (r, w) = cgroup::io_stat(&io).iter().fold((0u64, 0u64), |(r, w), s| {
            (r.saturating_add(s.rbytes), w.saturating_add(s.wbytes))
        });
        for (k, v) in [
            ("io_read_bytes_per_second", r),
            ("io_write_bytes_per_second", w),
        ] {
            out.push((k, rate(k, v, 1.0)));
        }
    }
}

/// The container of this host whose group is at `path`, if any.
fn container_of(path: &str) -> Option<ContainerIdentity> {
    let (runtime, native) = cgroup::container_from_path(path)?;
    ContainerIdentity::new(
        ContainerRuntime::parse(runtime)?,
        EngineScope::Local,
        &native,
    )
}

/// The workload a group accounts for, if any: the container whose group it
/// is (once, however many of its groups there are), or the systemd service.
fn workload(
    fs: &dyn KernelFs,
    patch: &mut GraphPatch,
    group: &EntityId,
    path: &str,
    metrics: &[(&'static str, Metric)],
    containers: &mut HashSet<EntityId>,
) {
    let name = path.rsplit('/').next().unwrap_or_default();
    let node = if let Some(c) = container_of(path) {
        let id = c.entity_id();
        if !containers.insert(id.clone()) {
            return;
        }
        NodeUpdate::new(EntityKind::Container, id)
            .attr("runtime", c.runtime.as_str())
            .attr("container_id", c.native_id().to_owned())
    } else if let Some(unit) = name.strip_suffix(".service") {
        NodeUpdate::new(
            EntityKind::Service,
            EntityId::new(EntityKind::Service, name),
        )
        .text("name", unit)
        .text("unit", name)
    } else {
        return;
    };
    let mut node = node.attr("cgroup", path.to_owned());
    for (k, m) in metrics {
        node.push_metric(k, *m);
    }
    let workload = node.id.clone();
    patch.node(node);
    patch.edge(EdgeUpdate::new(
        EdgeKind::AccountedTo,
        workload.clone(),
        group.clone(),
        Evidence::KernelConfirmed,
    ));
    // Its processes, so a container leads to them (and their connections) at once.
    let procs = fs
        .read_string(
            &format!("{ROOT}{}/cgroup.procs", path.trim_end_matches('/')),
            SMALL,
        )
        .unwrap_or_default();
    let mut buf = Vec::new();
    let pids = procs.lines().filter_map(|l| l.trim().parse::<u32>().ok());
    for p in pids
        .take(MAX_MEMBERS)
        .filter_map(|p| crate::identity_of(fs, p, &mut buf))
    {
        patch.edge(EdgeUpdate::new(
            EdgeKind::Contains,
            workload.clone(),
            p.entity_id(),
            Evidence::KernelConfirmed,
        ));
    }
}

impl Collector for CgroupCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(5),
            isolation: Isolation::Expensive,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        if self
            .env
            .fs
            .read_attr(&format!("{ROOT}/cgroup.controllers"))
            .is_err()
        {
            return Err(CollectorError::new(
                Unavailable::Unsupported,
                "cgroup v2 unified hierarchy not mounted at /sys/fs/cgroup",
            ));
        }
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Cgroup))
            .complete(Scope::Nodes(EntityKind::Container))
            .complete(Scope::Nodes(EntityKind::Service))
            .complete(Scope::Edges(EdgeKind::AccountedTo))
            .complete(Scope::Edges(EdgeKind::Contains));
        self.rates.begin();
        let mut stack = vec![(String::from("/"), 0usize)];
        let (mut visited, mut containers) = (0usize, HashSet::new());
        while let Some((path, depth)) = stack.pop() {
            if visited >= MAX_GROUPS {
                break;
            }
            visited += 1;
            let dir = format!("{ROOT}{}", path.trim_end_matches('/'));
            let Ok(entries) = self.env.fs.read_dir(&dir) else {
                continue;
            };
            if depth < MAX_DEPTH {
                let found = children(self.env.fs.as_ref(), &path, entries);
                stack.extend(found.into_iter().map(|c| (c, depth + 1)));
            }
            let metrics = self.account(&path, ctx.now);
            let id = cgroup_id(&path);
            let name = path
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("/");
            let mut n = NodeUpdate::new(EntityKind::Cgroup, id.clone())
                .text("name", name)
                .text("path", &path)
                .attr("depth", depth as u64);
            for (k, m) in &metrics {
                n.push_metric(k, *m);
            }
            patch.node(n);
            workload(
                self.env.fs.as_ref(),
                &mut patch,
                &id,
                &path,
                &metrics,
                &mut containers,
            );
        }
        self.rates.sweep();
        let degraded = (visited >= MAX_GROUPS)
            .then(|| format!("cgroup walk truncated at {MAX_GROUPS} groups"));
        Ok(Sample { patch, degraded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Arc;

    fn collector(fs: MemoryKernelFs) -> CgroupCollector {
        CgroupCollector::new(Env::simulated(Arc::new(fs), Arc::default()))
    }

    fn sample(
        c: &mut CgroupCollector,
        secs: u64,
    ) -> Result<(SystemGraph, Option<String>), CollectorError> {
        let s = c.sample(&SampleContext {
            now: Timestamp::from_millis(secs * 1000),
            sequence: secs,
        })?;
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        Ok((g, s.degraded))
    }

    fn unified() -> MemoryKernelFs {
        let fs = MemoryKernelFs::new();
        fs.file(
            &format!("{ROOT}/cgroup.controllers"),
            "cpu memory io pids\n",
        );
        fs
    }

    #[test]
    fn without_the_unified_hierarchy_the_collector_is_unsupported() {
        let e = sample(&mut collector(MemoryKernelFs::new()), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
    }

    #[test]
    fn the_walk_follows_group_directories_within_its_bounds() {
        let fs = unified();
        // Groups: plain names and systemd units; a directory whose name
        // looks like an interface file is not a group.
        for d in [
            "a",
            "a/b",
            "system.slice",
            "system.slice/sshd.service",
            "odd.dir",
        ] {
            fs.dir(&format!("{ROOT}/{d}"));
        }
        fs.file(&format!("{ROOT}/a/cpu.stat"), "usage_usec 10\n");
        let deep: String = (0..10).map(|i| format!("/d{i}")).collect();
        fs.dir(&format!("{ROOT}{deep}"));
        let (g, degraded) = sample(&mut collector(fs), 1).unwrap();
        let paths: Vec<String> = g
            .nodes_of(EntityKind::Cgroup)
            .filter_map(|n| n.text("path").map(str::to_owned))
            .collect();
        for p in [
            "/",
            "/a",
            "/a/b",
            "/system.slice",
            "/system.slice/sshd.service",
        ] {
            assert!(paths.iter().any(|x| x == p), "{p} in {paths:?}");
        }
        assert!(!paths.iter().any(|x| x == "/odd.dir"));
        // Depth 8 is the deepest group visited.
        assert!(paths.iter().any(|x| x == "/d0/d1/d2/d3/d4/d5/d6/d7"));
        assert!(!paths.iter().any(|x| x.ends_with("/d8")));
        assert_eq!(degraded, None);
        let service = g
            .node(&EntityId::new(EntityKind::Service, "sshd.service"))
            .unwrap();
        assert_eq!(service.text("name"), Some("sshd"));
    }

    #[test]
    fn containers_are_known_by_their_full_id_under_their_runtime() {
        let fs = unified();
        let a = format!("{}{}", "ab".repeat(6), "0".repeat(52));
        let b = format!("{}{}", "ab".repeat(6), "1".repeat(52));
        for d in [
            format!("system.slice/docker-{a}.scope"),
            format!("system.slice/docker-{b}.scope"),
            format!("machine.slice/libpod-{a}.scope"),
        ] {
            fs.dir(&format!("{ROOT}/{d}"));
        }
        let (g, _) = sample(&mut collector(fs), 1).unwrap();
        let mut ids: Vec<String> = g
            .nodes_of(EntityKind::Container)
            .map(|n| n.id.to_string())
            .collect();
        ids.sort();
        // Same 12-digit prefix, and the same id under another runtime: three containers,
        // with the id the Docker collector gives them.
        assert_eq!(
            ids,
            [
                crate::docker::container_id(&a).unwrap().to_string(),
                crate::docker::container_id(&b).unwrap().to_string(),
                format!("container:podman:local:{a}"),
            ]
        );
        let shown = g.node(&crate::docker::container_id(&a).unwrap()).unwrap();
        assert_eq!(shown.label(), "abababababab");
    }

    #[test]
    fn a_workload_contains_the_processes_of_its_group() {
        let fs = unified();
        let id = "ab".repeat(32);
        let stat = |pid: u32, start: u64| {
            format!(
                "{pid} (p) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start} 1000 10 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n"
            )
        };
        fs.file(
            &format!("{ROOT}/system.slice/docker-{id}.scope/cgroup.procs"),
            "10\n11\n99\n",
        );
        fs.file(
            &format!("{ROOT}/system.slice/sshd.service/cgroup.procs"),
            "12\n",
        );
        for (pid, start) in [(10, 5), (11, 6), (12, 7)] {
            fs.file(&format!("/proc/{pid}/stat"), stat(pid, start));
        }
        let (g, _) = sample(&mut collector(fs), 1).unwrap();
        let contained = |from: &EntityId| {
            let mut to: Vec<(String, Evidence)> = g
                .edges_of(EdgeKind::Contains)
                .filter(|e| &e.key.source == from)
                .map(|e| (e.key.target.to_string(), e.evidence))
                .collect();
            to.sort();
            to
        };
        let container = crate::docker::container_id(&id).unwrap();
        // 99 has gone: no process, no edge.
        assert_eq!(
            contained(&container),
            [
                ("process:10:5".to_owned(), Evidence::KernelConfirmed),
                ("process:11:6".to_owned(), Evidence::KernelConfirmed)
            ]
        );
        let sshd = EntityId::new(EntityKind::Service, "sshd.service");
        assert_eq!(
            contained(&sshd),
            [("process:12:7".to_owned(), Evidence::KernelConfirmed)]
        );
    }

    #[test]
    fn a_walk_over_the_group_budget_is_truncated_and_says_so() {
        let fs = unified();
        for i in 0..MAX_GROUPS {
            fs.dir(&format!("{ROOT}/g{i}"));
        }
        let (g, degraded) = sample(&mut collector(fs), 1).unwrap();
        assert_eq!(g.nodes_of(EntityKind::Cgroup).count(), MAX_GROUPS);
        assert_eq!(
            degraded.as_deref(),
            Some("cgroup walk truncated at 8192 groups")
        );
    }

    #[test]
    fn accounting_files_become_metrics_and_missing_parts_stay_missing() {
        let fs = unified();
        let id = "0123456789abcdef".repeat(4);
        let g = format!("{ROOT}/system.slice/docker-{id}.scope");
        fs.file(
            &format!("{g}/cpu.stat"),
            "usage_usec 2000000\nthrottled_usec 500000\nnr_throttled 4\n",
        );
        fs.file(&format!("{g}/cpu.max"), "200000 100000\n");
        fs.file(&format!("{g}/memory.current"), "1000\n");
        fs.file(
            &format!("{g}/memory.stat"),
            "anon 600\nfile 300\ninactive_file 250\n",
        );
        fs.file(&format!("{g}/memory.max"), "max\n");
        fs.file(&format!("{g}/memory.events"), "low 0\noom_kill 2\n");
        fs.file(&format!("{g}/pids.current"), "7\n");
        fs.file(&format!("{g}/cgroup.procs"), "10\n11\n\n");
        fs.file(
            &format!("{g}/io.stat"),
            "8:0 rbytes=100 wbytes=50 rios=1 wios=1\n8:16 rbytes=1 wbytes=2 rios=1 wios=1\n",
        );
        fs.file(
            &format!("{g}/cpu.pressure"),
            "some avg10=1.50 avg60=0 avg300=0 total=9\n",
        );
        // The same container under another driver's path is not a second one.
        fs.file(&format!("{ROOT}/docker/{id}/memory.current"), "1\n");
        let other = format!("{ROOT}/b");
        fs.file(&format!("{other}/cpu.stat"), "nr_periods 0\n");
        fs.file(&format!("{other}/memory.current"), "5\n");
        fs.file(&format!("{other}/memory.events"), "low 0\n");
        // A stat file without inactive_file leaves the working set unknown.
        let no_inactive = format!("{ROOT}/c");
        fs.file(&format!("{no_inactive}/memory.current"), "9\n");
        fs.file(&format!("{no_inactive}/memory.stat"), "anon 4\n");
        let mut c = collector(fs);
        let (graph, _) = sample(&mut c, 1).unwrap();
        let path = format!("/system.slice/docker-{id}.scope");
        let path = path.as_str();
        let n = graph.node(&cgroup_id(path)).unwrap();
        assert_eq!(n.f64("cpu_time_seconds"), Some(2.0));
        assert_eq!(n.f64("cpu_quota_cpus"), Some(2.0));
        assert_eq!(n.f64("memory_current_bytes"), Some(1000.0));
        assert_eq!(
            (n.f64("memory_anon_bytes"), n.f64("memory_kernel_bytes")),
            (Some(600.0), None)
        );
        assert_eq!(
            n.metric("memory_working_set_bytes").copied(),
            Some(Metric::Estimated(Value::U64(750)))
        );
        assert_eq!(
            n.metric("memory_limit_bytes").copied(),
            Some(Metric::unavailable(Unavailable::NotMeasurable))
        );
        assert_eq!(
            (n.f64("oom_kills_total"), n.f64("pids_current")),
            (Some(2.0), Some(7.0))
        );
        assert_eq!(
            (n.f64("processes"), n.f64("psi_cpu_some_avg10")),
            (Some(2.0), Some(1.5))
        );
        // Rates exist from the second sample on.
        assert_eq!(
            n.metric("io_read_bytes_per_second").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        let containers: Vec<_> = graph.nodes_of(EntityKind::Container).collect();
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].text("cgroup"), Some(path));
        assert_eq!(containers[0].f64("memory_current_bytes"), Some(1000.0));
        // Missing keys and files publish nothing, never zero.
        let b = graph.node(&cgroup_id("/b")).unwrap();
        assert_eq!(
            (b.f64("cpu_time_seconds"), b.f64("oom_kills_total")),
            (None, None)
        );
        assert_eq!(
            (b.f64("memory_anon_bytes"), b.f64("memory_current_bytes")),
            (None, Some(5.0))
        );
        let c_node = graph.node(&cgroup_id("/c")).unwrap();
        assert_eq!(
            (
                c_node.f64("memory_anon_bytes"),
                c_node.metric("memory_working_set_bytes")
            ),
            (Some(4.0), None)
        );
        let (graph, _) = sample(&mut c, 3).unwrap();
        let n = graph.node(&cgroup_id(path)).unwrap();
        assert_eq!(n.f64("io_read_bytes_per_second"), Some(0.0));
        assert_eq!(n.f64("cpu_usage_percent"), Some(0.0));
    }
}
