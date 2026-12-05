// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for observing GPU clusters and
// HPC jobs end to end for its clients. If your team needs expertise in
// Slurm, accelerator fleets and fabric telemetry then you can procure our
// services by sending an email to info@swedishembedded.com.

//! The other nodes of the Slurm job rtop runs in.
//!
//! When rtop's own cgroup places it in a Slurm job, this collector lists
//! the job's nodes with what Slurm knows about them (`scontrol show node`,
//! refreshed every [`SLURM_REFRESH_SAMPLES`] samples) and keeps one
//! `rtop --agent` per other node, started as an overlapping job step
//! (`srun --overlap --gres=gpu:<n>`, so it may open every GPU of its node).
//! An agent writes one JSON line per sample on stdout ([`encode_report`]);
//! the step ends when rtop closes the agent's stdin or exits. Remote GPUs
//! join the graph as `gpu:<node>/<pci address>`; each node becomes a
//! `cluster_node` with its CPU, memory, GPU and fabric summary.
//!
//! Only registered metrics ([`crate::metrics`]) and the attributes in
//! [`CARRIED_ATTRS`] cross the wire; a line is bounded to
//! [`MAX_LINE_BYTES`].

use std::collections::HashMap;
use std::io::{BufRead, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod wire;

pub use wire::{
    CARRIED_ATTRS, MAX_LINE_BYTES, PROTOCOL, RemoteNode, Report, decode_report, encode_report,
    write_report,
};

use rtop_core::{
    CollectorId, EntityId, EntityKind, GraphPatch, Metric, NodeUpdate, Scope, Timestamp,
    Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("cluster");

/// Samples between two `scontrol show node` queries.
pub const SLURM_REFRESH_SAMPLES: u32 = 15;
/// Wait before restarting an agent that exited or failed to start.
pub const AGENT_RETRY: Duration = Duration::from_secs(30);
/// How long a sample waits for freshly started agents to deliver two
/// reports (so their rates are real), e.g. for `rtop --stats`.
pub const AGENT_WARMUP: Duration = Duration::from_secs(8);
/// An agent silent for this long is shown as stale.
pub const AGENT_STALE: Duration = Duration::from_secs(5);

pub fn node_id(name: &str) -> EntityId {
    EntityId::new(EntityKind::ClusterNode, name)
}

// ----- Slurm ------------------------------------------------------------------

/// `(job, step)` of the Slurm step process `pid` runs in, from its cgroup
/// path (`…/job_<id>/step_<name>/…`).
pub fn slurm_step(fs: &dyn KernelFs, pid: Option<u32>) -> Option<(String, String)> {
    let cg = fs
        .read_string(&format!("/proc/{}/cgroup", pid?), SMALL)
        .ok()?;
    job_of_cgroup(&cg)
}

/// `(job, step)` in a `/proc/PID/cgroup` text.
pub fn job_of_cgroup(cg: &str) -> Option<(String, String)> {
    let mut job = None;
    for part in cg.lines().flat_map(|l| l.split('/')) {
        if let Some(j) = part.strip_prefix("job_") {
            job = Some(j.to_owned());
        } else if let (Some(j), Some(st)) = (&job, part.strip_prefix("step_")) {
            return Some((j.clone(), st.to_owned()));
        }
    }
    None
}

/// Expands a Slurm host list (`n[1-3,7],gpu01`) into names; bounded to
/// `limit` names.
pub fn expand_hostlist(list: &str, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut groups = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (i, c) in list.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            ',' if depth == 0 => {
                groups.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    groups.push(&list[start..]);
    for g in groups.into_iter().map(str::trim).filter(|g| !g.is_empty()) {
        let Some((prefix, rest)) = g.split_once('[') else {
            out.push(g.to_owned());
            continue;
        };
        let Some((ranges, suffix)) = rest.split_once(']') else {
            continue;
        };
        for r in ranges.split(',') {
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            let (Ok(lo), Ok(hi)) = (a.parse::<u64>(), b.parse::<u64>()) else {
                continue;
            };
            for n in lo..=hi.min(lo.saturating_add(limit as u64)) {
                if out.len() >= limit {
                    return out;
                }
                out.push(format!("{prefix}{n:0w$}{suffix}", w = a.len()));
            }
        }
    }
    out.truncate(limit);
    out
}

/// What Slurm reports about a node (`scontrol show node -o`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlurmNode {
    pub name: String,
    pub state: String,
    pub partitions: String,
    pub cpus: Option<u64>,
    pub cpus_allocated: Option<u64>,
    /// Load average as Slurm sees it.
    pub cpu_load: Option<f64>,
    pub memory_bytes: Option<u64>,
    pub memory_allocated_bytes: Option<u64>,
    pub memory_free_bytes: Option<u64>,
    pub gpus: Option<u64>,
    pub gpus_allocated: Option<u64>,
}

/// GPUs in a `gres/gpu=N` TRES list or a `gpu:<type>:N(...)` Gres string.
fn gpu_count(s: &str) -> Option<u64> {
    s.split(',').find_map(|t| {
        if let Some(n) = t.strip_prefix("gres/gpu=") {
            return n.parse().ok();
        }
        let t = t.strip_prefix("gpu:")?;
        let n = t.split('(').next()?.rsplit(':').next()?;
        n.parse().ok()
    })
}

/// Parses `scontrol show node -o` output, one node per line.
pub fn parse_nodes(text: &str) -> Vec<SlurmNode> {
    text.lines()
        .filter_map(|line| {
            let mut n = SlurmNode::default();
            for tok in line.split_whitespace() {
                let Some((k, v)) = tok.split_once('=') else {
                    continue;
                };
                let mib = |v: &str| v.parse::<u64>().ok().map(|m| m << 20);
                match k {
                    "NodeName" => n.name = v.to_owned(),
                    "State" => n.state = v.to_owned(),
                    "Partitions" => n.partitions = v.to_owned(),
                    "CPUTot" => n.cpus = v.parse().ok(),
                    "CPUAlloc" => n.cpus_allocated = v.parse().ok(),
                    "CPULoad" => n.cpu_load = v.parse().ok(),
                    "RealMemory" => n.memory_bytes = mib(v),
                    "AllocMem" => n.memory_allocated_bytes = mib(v),
                    "FreeMem" => n.memory_free_bytes = mib(v),
                    "Gres" => n.gpus = gpu_count(v),
                    "AllocTRES" => n.gpus_allocated = gpu_count(v).or(Some(0)),
                    _ => {}
                }
            }
            (!n.name.is_empty()).then_some(n)
        })
        .collect()
}

/// `NodeList=` of `scontrol show job -o`.
pub fn job_nodelist(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find_map(|t| t.strip_prefix("NodeList="))
        .filter(|l| !l.is_empty() && *l != "(null)")
}

// ----- sources ----------------------------------------------------------------

/// A started agent: its line stream, and the process to stop on drop.
pub struct AgentProcess {
    pub lines: Box<dyn BufRead + Send>,
    pub child: Option<Child>,
    /// The agent's diagnostics (stderr), if captured.
    pub errors: Option<Box<dyn Read + Send>>,
}

impl std::fmt::Debug for AgentProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentProcess")
            .field("pid", &self.child.as_ref().map(Child::id))
            .finish()
    }
}

/// Access to Slurm and to agents on other nodes.
pub trait ClusterSource: Send + Sync + std::fmt::Debug {
    /// The Slurm job this process runs in.
    fn job(&self) -> Result<String, String>;
    /// Runs `scontrol` with `args`; its standard output.
    fn scontrol(&self, args: &[&str]) -> Result<String, String>;
    /// Starts an agent on `node` of `job` with `gpus` GPUs.
    fn launch(&self, job: &str, node: &str, gpus: u64) -> Result<AgentProcess, String>;
}

/// No cluster (simulated systems).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoCluster;

impl ClusterSource for NoCluster {
    fn job(&self) -> Result<String, String> {
        Err("not running in a Slurm job".into())
    }
    fn scontrol(&self, _: &[&str]) -> Result<String, String> {
        Err("no Slurm on a captured or simulated system".into())
    }
    fn launch(&self, _: &str, _: &str, _: u64) -> Result<AgentProcess, String> {
        Err("no Slurm on a captured or simulated system".into())
    }
}

/// The real Slurm commands on `PATH`.
#[derive(Debug, Clone)]
pub struct SlurmCli {
    /// rtop binary the agents run (on a shared file system).
    pub exe: std::path::PathBuf,
    /// Words placed between `srun …` and the agent, e.g.
    /// `apptainer exec --nv image.sif`.
    pub wrapper: Vec<String>,
    pub interval: Duration,
}

impl ClusterSource for SlurmCli {
    fn job(&self) -> Result<String, String> {
        let cg = rtop_linux::RealKernelFs::live()
            .read_string("/proc/self/cgroup", crate::SMALL)
            .map_err(|e| format!("/proc/self/cgroup: {e}"))?;
        job_of_cgroup(&cg)
            .map(|(job, _)| job)
            .ok_or_else(|| "not running in a Slurm job".into())
    }

    fn scontrol(&self, args: &[&str]) -> Result<String, String> {
        let out = Command::new("scontrol")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("scontrol: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "scontrol {}: {}",
                args.join(" "),
                err.lines().last().unwrap_or("failed")
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn launch(&self, job: &str, node: &str, gpus: u64) -> Result<AgentProcess, String> {
        let mut cmd = Command::new("srun");
        cmd.args([
            &format!("--jobid={job}"),
            "--overlap",
            "--nodes=1",
            "--ntasks=1",
            "--quiet",
            "--job-name=rtop-agent",
            &format!("--nodelist={node}"),
        ]);
        if gpus > 0 {
            cmd.arg(format!("--gres=gpu:{gpus}"));
        }
        cmd.args(&self.wrapper)
            .arg(&self.exe)
            .arg("--agent")
            .arg(format!("--interval={}ms", self.interval.as_millis()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Stops srun (and so the step) if rtop dies without cleaning up.
        rtop_linux::sys::terminate_with_parent(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("srun: {e}"))?;
        let stdout = child.stdout.take().ok_or("srun: no stdout")?;
        let errors = child
            .stderr
            .take()
            .map(|e| Box::new(e) as Box<dyn Read + Send>);
        Ok(AgentProcess {
            lines: Box::new(std::io::BufReader::new(stdout)),
            child: Some(child),
            errors,
        })
    }
}

// ----- agents ---------------------------------------------------------------

/// What an agent's reader thread has seen.
#[derive(Debug, Default)]
struct Shared {
    latest: Option<Report>,
    reports: u64,
    /// Why the agent stopped, when it has.
    ended: Option<String>,
}

/// An agent as the collector tracks it, on the time of its samples.
#[derive(Debug)]
struct Agent {
    shared: Arc<Mutex<Shared>>,
    child: Option<Child>,
    started: Timestamp,
    /// Reports counted at the last sample, and the sample that last saw a
    /// new one.
    seen: u64,
    fresh_at: Option<Timestamp>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            // Closing stdin ends the agent; the kill covers a stuck srun.
            drop(c.stdin.take());
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Agent {
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Notes at `now` whether a report arrived since the last sample.
    fn observe(&mut self, now: Timestamp) {
        let reports = self.shared().reports;
        if reports != self.seen {
            self.seen = reports;
            self.fresh_at = Some(now);
        }
    }

    fn is_fresh(&self, now: Timestamp) -> bool {
        self.fresh_at
            .is_some_and(|at| now.saturating_since(at) < AGENT_STALE)
    }
}

/// Reads lines into `shared` until the stream ends or misbehaves.
fn pump(
    mut lines: Box<dyn BufRead + Send>,
    shared: Arc<Mutex<Shared>>,
    errors: Option<Box<dyn Read + Send>>,
) {
    let mut buf = Vec::new();
    let end = loop {
        buf.clear();
        match (&mut lines)
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) => break "agent exited".to_owned(),
            Ok(_) if buf.len() > MAX_LINE_BYTES => break "agent line too long".to_owned(),
            Ok(_) => match decode_report(&String::from_utf8_lossy(&buf)) {
                Ok(r) => {
                    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                    s.latest = Some(r);
                    s.reports += 1;
                }
                Err(e) => break e,
            },
            Err(e) => break format!("reading agent: {e}"),
        }
    };
    // The last diagnostic line explains most failures (e.g. srun refusing
    // the GRES request).
    let mut detail = String::new();
    if let Some(mut e) = errors {
        let _ = e.by_ref().take(64 << 10).read_to_string(&mut detail);
    }
    let last = detail.lines().rev().find(|l| !l.trim().is_empty());
    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
    s.ended = Some(match last {
        Some(l) => format!("{end}: {}", rtop_core::text::sanitize(l.trim())),
        None => end,
    });
}

fn start(src: &dyn ClusterSource, job: &str, node: &str, gpus: u64, now: Timestamp) -> Agent {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let child = match src.launch(job, node, gpus) {
        Ok(p) => {
            let sh = shared.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("rtop-agent-{node}"))
                .spawn(move || pump(p.lines, sh, p.errors));
            if let Err(e) = spawned {
                shared.lock().unwrap_or_else(|p| p.into_inner()).ended =
                    Some(format!("cannot start reader thread: {e}"));
            }
            p.child
        }
        Err(e) => {
            shared.lock().unwrap_or_else(|p| p.into_inner()).ended = Some(e);
            None
        }
    };
    Agent {
        shared,
        child,
        started: now,
        seen: 0,
        fresh_at: None,
    }
}

/// Waits, at most `patience`, until the agents started by this sample have
/// reported twice (so their rates are real) or stopped.
fn warm_up(agents: &HashMap<String, Agent>, now: Timestamp, patience: Duration) {
    let deadline = Instant::now() + patience;
    let warming = || {
        agents.values().filter(|a| a.started == now).any(|a| {
            let s = a.shared();
            s.ended.is_none() && s.reports < 2
        })
    };
    while warming() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ----- collector --------------------------------------------------------------

#[derive(Debug)]
pub struct ClusterCollector {
    env: Env,
    /// Job id and its nodes, found once.
    job: Option<Result<(String, Vec<String>), String>>,
    slurm: Vec<SlurmNode>,
    slurm_error: Option<String>,
    samples: u32,
    agents: HashMap<String, Agent>,
    /// How long a sample waits for agents it started ([`AGENT_WARMUP`]).
    warmup: Duration,
}

impl ClusterCollector {
    pub fn new(env: Env) -> Self {
        ClusterCollector {
            env,
            job: None,
            slurm: Vec::new(),
            slurm_error: None,
            samples: 0,
            agents: HashMap::new(),
            warmup: AGENT_WARMUP,
        }
    }

    fn discover(&self) -> Result<(String, Vec<String>), String> {
        let job = self.env.cluster.job()?;
        let text = self
            .env
            .cluster
            .scontrol(&["show", "job", "--oneliner", &job])?;
        let list = job_nodelist(&text).ok_or("the job lists no nodes")?;
        Ok((job, expand_hostlist(list, 1024)))
    }

    /// Refreshes what Slurm says about the nodes every
    /// [`SLURM_REFRESH_SAMPLES`] samples.
    fn refresh_slurm(&mut self, nodes: &[String]) {
        if self.samples.is_multiple_of(SLURM_REFRESH_SAMPLES) {
            let list = nodes.join(",");
            match self
                .env
                .cluster
                .scontrol(&["show", "node", "--oneliner", &list])
            {
                Ok(t) => {
                    self.slurm = parse_nodes(&t);
                    self.slurm_error = None;
                }
                Err(e) => self.slurm_error = Some(e),
            }
        }
        self.samples = self.samples.wrapping_add(1);
    }

    /// One agent per other node; one that stopped is restarted after
    /// [`AGENT_RETRY`].
    fn keep_agents(&mut self, job: &str, nodes: &[String], host: &str, now: Timestamp) {
        let src = self.env.cluster.clone();
        for node in nodes.iter().filter(|n| *n != host) {
            let restart = self.agents.get(node).is_none_or(|a| {
                a.shared().ended.is_some() && now.saturating_since(a.started) >= AGENT_RETRY
            });
            if restart {
                let slurm = self.slurm.iter().find(|s| &s.name == node);
                let gpus = slurm.and_then(|s| s.gpus).unwrap_or(0);
                self.agents.remove(node);
                self.agents
                    .insert(node.clone(), start(src.as_ref(), job, node, gpus, now));
            }
        }
        self.agents.retain(|n, _| nodes.contains(n));
        warm_up(&self.agents, now, self.warmup);
        for a in self.agents.values_mut() {
            a.observe(now);
        }
    }
}

/// Mean of the values present.
fn mean(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (s, n) = v.fold((0.0, 0u32), |(s, n), x| (s + x, n + 1));
    (n > 0).then(|| s / f64::from(n))
}

/// A node of the job with what Slurm says about it.
fn slurm_node(name: &str, job: &str, local: bool, slurm: Option<&SlurmNode>) -> NodeUpdate {
    let mut n = NodeUpdate::new(EntityKind::ClusterNode, node_id(name))
        .text("name", name)
        .attr("job", job.to_owned())
        .attr("local", local);
    let Some(s) = slurm else {
        return n;
    };
    n = n
        .text("slurm_state", &s.state)
        .text("partitions", &s.partitions);
    for (k, v) in [
        ("slurm_cpus", s.cpus),
        ("slurm_cpus_allocated", s.cpus_allocated),
        ("slurm_memory_bytes", s.memory_bytes),
        ("slurm_memory_allocated_bytes", s.memory_allocated_bytes),
        ("slurm_memory_free_bytes", s.memory_free_bytes),
        ("slurm_gpus", s.gpus),
        ("slurm_gpus_allocated", s.gpus_allocated),
    ] {
        if let Some(v) = v {
            n.push_metric(k, Metric::u64(v));
        }
    }
    if let Some(l) = s.cpu_load {
        n.push_metric("slurm_cpu_load", Metric::f64(l));
    }
    n
}

/// Host metrics summarised on a cluster node.
const NODE_METRICS: [&str; 6] = [
    "cpu_usage_percent",
    "memory_used_bytes",
    "memory_total_bytes",
    "load_1",
    "fabric_rx_bytes_per_second",
    "fabric_tx_bytes_per_second",
];

/// A remote node's report: its host metrics on `n`, its GPUs as nodes of
/// their own and their summary on `n`. Measurements of a stale report are
/// timed out.
fn add_report(
    report: &Report,
    name: &str,
    fresh: bool,
    n: &mut NodeUpdate,
    patch: &mut GraphPatch,
) {
    let value = |m: &Metric| {
        if fresh {
            *m
        } else {
            Metric::unavailable(Unavailable::TimedOut)
        }
    };
    let (mut gpu_busy, mut gpu_power) = (Vec::new(), Vec::new());
    for r in &report.nodes {
        match r.kind {
            EntityKind::Host => {
                for (k, m) in r.metrics.iter().filter(|(k, _)| NODE_METRICS.contains(k)) {
                    n.push_metric(k, value(m));
                }
            }
            EntityKind::Gpu => {
                let mut g = NodeUpdate::new(
                    EntityKind::Gpu,
                    EntityId::new(EntityKind::Gpu, format!("{name}/{}", r.key)),
                )
                .attr("node", name.to_owned());
                for (k, a) in &r.attrs {
                    g.push_attr(k, a.clone());
                }
                for (k, m) in &r.metrics {
                    g.push_metric(k, value(m));
                    match (*k, m.as_f64()) {
                        ("gpu_usage_percent", Some(v)) => gpu_busy.push(v),
                        ("power_w", Some(v)) => gpu_power.push(v),
                        _ => {}
                    }
                }
                patch.node(g);
            }
            _ => {}
        }
    }
    n.push_metric("gpus", Metric::u64(gpu_busy.len() as u64));
    if let Some(m) = mean(gpu_busy.into_iter()) {
        n.push_metric("gpu_usage_percent", Metric::f64(m));
    }
    if !gpu_power.is_empty() {
        n.push_metric("gpu_power_w", Metric::f64(gpu_power.iter().sum()));
    }
}

impl Collector for ClusterCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(10),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let found = match self.job.take() {
            Some(found) => found,
            None => self.discover(),
        };
        self.job = Some(found.clone());
        let (job, nodes) = found.map_err(|e| CollectorError::new(Unavailable::Unsupported, e))?;
        let host = self
            .env
            .fs
            .read_string("/proc/sys/kernel/hostname", SMALL)
            .map(|h| h.trim().to_owned())
            .unwrap_or_default();
        self.refresh_slurm(&nodes);
        self.keep_agents(&job, &nodes, &host, ctx.now);

        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::ClusterNode))
            .complete(Scope::Nodes(EntityKind::Gpu));
        let mut problems: Vec<String> = self.slurm_error.iter().cloned().collect();
        for name in &nodes {
            let slurm = self.slurm.iter().find(|s| &s.name == name);
            let mut n = slurm_node(name, &job, *name == host, slurm);
            if *name == host {
                n.push_attr("agent", "local");
                patch.node(n);
                continue;
            }
            let Some(agent) = self.agents.get(name) else {
                continue;
            };
            let fresh = agent.is_fresh(ctx.now);
            let s = agent.shared();
            let status = match (&s.ended, &s.latest) {
                (Some(e), _) => {
                    problems.push(format!("{name}: {e}"));
                    format!("stopped: {e}")
                }
                (None, None) => "starting".to_owned(),
                (None, Some(_)) if fresh => "streaming".to_owned(),
                (None, Some(_)) => "stale".to_owned(),
            };
            n.push_attr("agent", status);
            if let Some(report) = &s.latest {
                add_report(report, name, fresh, &mut n, &mut patch);
            }
            drop(s);
            patch.node(n);
        }
        let degraded = (!problems.is_empty()).then(|| problems.join("; "));
        Ok(Sample { patch, degraded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{Attr, SystemGraph, Timestamp};

    /// Slurm with three nodes; agents answer from canned lines.
    #[derive(Debug, Default)]
    struct FakeSlurm {
        launches: Mutex<Vec<(String, u64)>>,
    }

    impl ClusterSource for FakeSlurm {
        fn job(&self) -> Result<String, String> {
            Ok("77".into())
        }
        fn scontrol(&self, args: &[&str]) -> Result<String, String> {
            Ok(match args {
                ["show", "job", ..] => "JobId=77 NodeList=n[1-3] BatchHost=n1".into(),
                ["show", "node", ..] => "NodeName=n1 CPUTot=8 Gres=gpu:a:2(S:0) State=MIXED AllocTRES=cpu=8,gres/gpu=2\nNodeName=n2 CPUTot=8 Gres=gpu:a:1 State=ALLOCATED\nNodeName=n3 CPUTot=8 Gres=(null) State=IDLE\n".into(),
                _ => return Err("unexpected".into()),
            })
        }

        fn launch(&self, _: &str, node: &str, gpus: u64) -> Result<AgentProcess, String> {
            self.launches.lock().unwrap().push((node.to_owned(), gpus));
            if node == "n3" {
                return Err("srun: error: Unable to create step".into());
            }
            let mut g = SystemGraph::default();
            let mut p = rtop_core::GraphPatch::new(
                CollectorId("t"),
                1,
                rtop_core::Timestamp::from_millis(1),
            );
            p.node(
                NodeUpdate::new(
                    EntityKind::Gpu,
                    EntityId::new(EntityKind::Gpu, "0000:01:00.0"),
                )
                .text("name", "Remote GPU")
                .metric("gpu_usage_percent", Metric::f64(80.0))
                .metric("power_w", Metric::f64(300.0)),
            );
            p.node(
                NodeUpdate::new(EntityKind::Host, EntityId::host())
                    .metric("cpu_usage_percent", Metric::f64(12.5)),
            );
            g.apply(p);
            let line = encode_report(&g, node) + "\n";
            Ok(AgentProcess {
                lines: Box::new(std::io::Cursor::new(line.repeat(2).into_bytes())),
                child: None,
                errors: None,
            })
        }
    }

    #[test]
    fn job_nodes_and_remote_gpus_join_the_graph() {
        let fs = rtop_linux::MemoryKernelFs::new();
        fs.file("/proc/sys/kernel/hostname", "n1\n");
        let mut env = Env::simulated(Arc::new(fs), Arc::new(crate::Subscriptions::default()));
        let slurm = Arc::new(FakeSlurm::default());
        env.cluster = slurm.clone();
        let mut c = ClusterCollector::new(env);
        let s = c
            .sample(&SampleContext {
                now: rtop_core::Timestamp::from_millis(1000),
                sequence: 1,
            })
            .unwrap();
        // Agents on the other nodes only, each asking for its node's GPUs.
        let mut launched = slurm.launches.lock().unwrap().clone();
        launched.sort();
        assert_eq!(launched, [("n2".to_owned(), 1), ("n3".to_owned(), 0)]);
        assert!(
            s.degraded
                .unwrap()
                .contains("n3: srun: error: Unable to create step")
        );
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        assert_eq!(g.nodes_of(EntityKind::ClusterNode).count(), 3);
        let n1 = g.node(&node_id("n1")).unwrap();
        assert_eq!(n1.text("agent"), Some("local"));
        assert_eq!(n1.f64("slurm_gpus_allocated"), Some(2.0));
        let n2 = g.node(&node_id("n2")).unwrap();
        assert_eq!(n2.text("slurm_state"), Some("ALLOCATED"));
        assert_eq!(n2.f64("gpu_usage_percent"), Some(80.0));
        assert_eq!(n2.f64("cpu_usage_percent"), Some(12.5));
        let gpu = g
            .node(&EntityId::new(EntityKind::Gpu, "n2/0000:01:00.0"))
            .expect("remote GPU");
        assert_eq!(
            (gpu.text("node"), gpu.text("name")),
            (Some("n2"), Some("Remote GPU"))
        );
        assert!(
            g.node(&node_id("n3"))
                .unwrap()
                .text("agent")
                .unwrap()
                .starts_with("stopped")
        );
    }

    #[test]
    fn outside_slurm_the_collector_is_unsupported() {
        let fs = rtop_linux::MemoryKernelFs::new();
        let env = Env::simulated(Arc::new(fs), Arc::new(crate::Subscriptions::default()));
        let e = ClusterCollector::new(env)
            .sample(&SampleContext {
                now: rtop_core::Timestamp::from_millis(1000),
                sequence: 1,
            })
            .unwrap_err();
        assert!(format!("{e:?}").contains("not running in a Slurm job"));
    }

    #[test]
    fn slurm_jobs_come_from_the_cgroup_path() {
        assert_eq!(
            job_of_cgroup("0::/system.slice/slurmstepd.scope/job_77/step_3/user/task_0\n"),
            Some(("77".into(), "3".into()))
        );
        assert_eq!(job_of_cgroup("0::/user.slice/session-1.scope\n"), None);
    }

    #[test]
    fn hostlists_expand() {
        assert_eq!(
            expand_hostlist("n[457,466,566-567],gpu01", 100),
            ["n457", "n466", "n566", "n567", "gpu01"]
        );
        assert_eq!(expand_hostlist("a[001-003]", 100), ["a001", "a002", "a003"]);
        assert_eq!(expand_hostlist("x[1-1000000]", 3).len(), 3);
    }

    #[test]
    fn scontrol_nodes_parse() {
        let t = "NodeName=n466 Arch=aarch64 CPUAlloc=288 CPUEfctv=288 CPUTot=288 CPULoad=5.27 Gres=gpu:nvidia_gh200_120gb:4(S:0-3) RealMemory=485854 AllocMem=420192 FreeMem=258452 State=ALLOCATED Partitions=gpu AllocTRES=cpu=288,mem=420192M,gres/gpu=4,gres/gpu:nvidia_gh200_120gb=4\n";
        let n = &parse_nodes(t)[0];
        assert_eq!(n.name, "n466");
        assert_eq!(
            (n.cpus, n.cpus_allocated, n.gpus, n.gpus_allocated),
            (Some(288), Some(288), Some(4), Some(4))
        );
        assert_eq!(n.memory_bytes, Some(485_854 << 20));
        assert_eq!(n.cpu_load, Some(5.27));
        assert_eq!(n.state, "ALLOCATED");
        assert_eq!(
            job_nodelist("JobId=5 NodeList=n[1-2] BatchHost=n1"),
            Some("n[1-2]")
        );
        assert_eq!(job_nodelist("JobId=5 NodeList=(null)"), None);
        assert_eq!(job_nodelist("JobId=5 NodeList= BatchHost=n1"), None);
    }

    #[test]
    fn reports_round_trip_registered_keys_only() {
        let mut g = SystemGraph::default();
        let mut p =
            rtop_core::GraphPatch::new(CollectorId("t"), 1, rtop_core::Timestamp::from_millis(1));
        p.node(
            NodeUpdate::new(
                EntityKind::Gpu,
                EntityId::new(EntityKind::Gpu, "0000:01:00.0"),
            )
            .text("name", "GPU")
            .attr("index", 3u32)
            .metric("nvlink_links", Metric::u64(18))
            .attr("secret_thing", "x")
            .metric("gpu_usage_percent", Metric::f64(42.0))
            .metric("power_w", Metric::unavailable(Unavailable::Unsupported)),
        );
        g.apply(p);
        let r = decode_report(&encode_report(&g, "n9")).unwrap();
        assert_eq!(r.host, "n9");
        let gpu = &r.nodes[0];
        assert_eq!(
            (gpu.kind, gpu.key.as_str()),
            (EntityKind::Gpu, "0000:01:00.0")
        );
        assert!(gpu.attrs.contains(&("index", Attr::UInt(3))));
        assert!(!gpu.attrs.iter().any(|(k, _)| *k == "secret_thing"));
        assert!(
            gpu.metrics
                .contains(&("gpu_usage_percent", Metric::f64(42.0)))
        );
        assert!(gpu.metrics.contains(&("nvlink_links", Metric::u64(18))));
        assert!(
            gpu.metrics
                .contains(&("power_w", Metric::unavailable(Unavailable::Unsupported)))
        );
        assert!(decode_report(r#"{"v":99,"host":"x","nodes":[]}"#).is_err());
        // Only the kinds an agent reports are accepted; others are dropped.
        let r = decode_report(&format!(
            r#"{{"v":{PROTOCOL},"host":"x","nodes":[{{"kind":"process","key":"1"}},{{"kind":"host","key":"n9"}}]}}"#
        ))
        .unwrap();
        assert_eq!(
            r.nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
            [EntityKind::Host]
        );
        // Every JSON value an agent may send keeps its type.
        let r = decode_report(&format!(
            r#"{{"v":{PROTOCOL},"host":"x","nodes":[{{"kind":"gpu","key":"0","attrs":{{"serial":true,"index":-3,"uuid":7}},"metrics":{{"temperature_celsius":-5,"power_w":12.5}}}}]}}"#
        ))
        .unwrap();
        let n = &r.nodes[0];
        assert_eq!(
            n.attrs,
            [
                ("index", Attr::Int(-3)),
                ("serial", Attr::Bool(true)),
                ("uuid", Attr::UInt(7)),
            ]
        );
        assert_eq!(
            n.metrics,
            [
                ("power_w", Metric::f64(12.5)),
                ("temperature_celsius", Metric::i64(-5)),
            ]
        );
    }

    /// One remote node whose agent delivers the lines a test sends, when
    /// it sends them.
    #[derive(Debug, Default)]
    struct ScriptedSlurm {
        feeds: Mutex<Vec<std::sync::mpsc::Receiver<String>>>,
        launches: Mutex<u32>,
        /// What the agent writes on stderr.
        stderr: Option<&'static str>,
    }

    struct Feed(std::sync::mpsc::Receiver<String>, Vec<u8>);

    impl Read for Feed {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(line) => self.1 = line.into_bytes(),
                    Err(_) => return Ok(0),
                }
            }
            let n = buf.len().min(self.1.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    impl ClusterSource for ScriptedSlurm {
        fn job(&self) -> Result<String, String> {
            Ok("9".into())
        }
        fn scontrol(&self, args: &[&str]) -> Result<String, String> {
            Ok(match args {
                ["show", "job", ..] => "JobId=9 NodeList=a,b".into(),
                _ => "NodeName=b CPUTot=4 State=IDLE\n".into(),
            })
        }
        fn launch(&self, _: &str, _: &str, _: u64) -> Result<AgentProcess, String> {
            *self.launches.lock().unwrap() += 1;
            let feed = self.feeds.lock().unwrap().pop().ok_or("no feed left")?;
            Ok(AgentProcess {
                lines: Box::new(std::io::BufReader::new(Feed(feed, Vec::new()))),
                child: None,
                errors: self
                    .stderr
                    .map(|e| Box::new(std::io::Cursor::new(e)) as Box<dyn Read + Send>),
            })
        }
    }

    /// A report of node `b`: its host, and a GPU when `gpu` is given.
    fn report(gpu: Option<f64>) -> String {
        let mut g = SystemGraph::default();
        let mut p = rtop_core::GraphPatch::new(CollectorId("t"), 1, Timestamp::from_millis(1));
        p.node(
            NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric("cpu_usage_percent", Metric::f64(5.0)),
        );
        if let Some(busy) = gpu {
            p.node(
                NodeUpdate::new(
                    EntityKind::Gpu,
                    EntityId::new(EntityKind::Gpu, "0000:02:00.0"),
                )
                .metric("gpu_usage_percent", Metric::f64(busy)),
            );
        }
        g.apply(p);
        encode_report(&g, "b") + "\n"
    }

    /// A collector on host `a` of the scripted job, and the senders of the
    /// agents it will start, in order.
    fn scripted(
        agents: usize,
        stderr: Option<&'static str>,
    ) -> (
        ClusterCollector,
        Arc<ScriptedSlurm>,
        Vec<std::sync::mpsc::Sender<String>>,
    ) {
        let fs = rtop_linux::MemoryKernelFs::new();
        fs.file("/proc/sys/kernel/hostname", "a\n");
        let mut env = Env::simulated(Arc::new(fs), Arc::new(crate::Subscriptions::default()));
        let slurm = Arc::new(ScriptedSlurm {
            stderr,
            ..ScriptedSlurm::default()
        });
        let mut senders = Vec::new();
        for _ in 0..agents {
            let (tx, rx) = std::sync::mpsc::channel();
            senders.push(tx);
            slurm.feeds.lock().unwrap().insert(0, rx);
        }
        env.cluster = slurm.clone();
        let mut c = ClusterCollector::new(env);
        c.warmup = Duration::from_millis(200);
        (c, slurm, senders)
    }

    /// Samples at `secs` and returns node `b` and its GPU (if any).
    fn sample_at(
        c: &mut ClusterCollector,
        secs: u64,
    ) -> (rtop_core::Node, Option<rtop_core::Node>, Option<String>) {
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(secs * 1000),
                sequence: secs,
            })
            .unwrap();
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        let gpu = g
            .node(&EntityId::new(EntityKind::Gpu, "b/0000:02:00.0"))
            .cloned();
        (g.node(&node_id("b")).unwrap().clone(), gpu, s.degraded)
    }

    /// Waits (at most five seconds) until node `b`'s reader thread has
    /// taken what was sent.
    fn settle(c: &ClusterCollector, done: impl Fn(&Shared) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&c.agents["b"].shared()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn an_agent_is_fresh_stale_stopped_and_retried_on_sample_time() {
        let (mut c, slurm, tx) = scripted(2, None);
        let [first, _second] = <[_; 2]>::try_from(tx).unwrap();
        first.send(report(Some(60.0))).unwrap();
        first.send(report(Some(70.0))).unwrap();
        let (b, gpu, _) = sample_at(&mut c, 1);
        assert_eq!(b.text("agent"), Some("streaming"));
        assert_eq!(gpu.unwrap().f64("gpu_usage_percent"), Some(70.0));
        // No report for less than the stale time: still fresh.
        let (b, _, _) = sample_at(&mut c, 5);
        assert_eq!(b.text("agent"), Some("streaming"));
        let (b, gpu, _) = sample_at(&mut c, 6);
        assert_eq!(b.text("agent"), Some("stale"));
        assert_eq!(
            gpu.unwrap().metric("gpu_usage_percent").copied(),
            Some(Metric::unavailable(Unavailable::TimedOut))
        );
        // A report freshens it again; a report without GPUs has no summary.
        first.send(report(None)).unwrap();
        settle(&c, |s| s.reports == 3);
        let (b, gpu, _) = sample_at(&mut c, 7);
        assert_eq!(b.text("agent"), Some("streaming"));
        assert_eq!(
            (b.f64("gpus"), b.f64("gpu_usage_percent")),
            (Some(0.0), None)
        );
        assert!(gpu.is_none() && b.f64("gpu_power_w").is_none());
        // The stream ends: stopped, and restarted only after the retry time.
        drop(first);
        settle(&c, |s| s.ended.is_some());
        let (b, _, degraded) = sample_at(&mut c, 8);
        assert_eq!(b.text("agent"), Some("stopped: agent exited"));
        assert_eq!(degraded.as_deref(), Some("b: agent exited"));
        sample_at(&mut c, 30);
        assert_eq!(*slurm.launches.lock().unwrap(), 1);
        let (b, _, _) = sample_at(&mut c, 31);
        assert_eq!(*slurm.launches.lock().unwrap(), 2);
        assert_eq!(b.text("agent"), Some("starting"));
    }

    #[test]
    fn an_overlong_line_stops_the_agent_with_its_last_diagnostic() {
        let (mut c, _slurm, tx) = scripted(1, Some("srun: warning\nsrun: error: no GRES\n\n"));
        tx[0].send("x".repeat(MAX_LINE_BYTES + 1)).unwrap();
        // The first sample starts the agent; its reader rejects the line on its own time.
        sample_at(&mut c, 1);
        settle(&c, |s| s.ended.is_some());
        let (b, _, _) = sample_at(&mut c, 2);
        // The agent's last diagnostic line says why.
        assert_eq!(
            b.text("agent"),
            Some("stopped: agent line too long: srun: error: no GRES")
        );
    }
}
