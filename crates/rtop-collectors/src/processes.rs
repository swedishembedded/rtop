// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The process table.
//!
//! A pass reads `/proc/PID/stat` and `/proc/PID/status` for every process;
//! everything that rarely changes (command line, user name, cgroup) is
//! cached per [`ProcessIdentity`] and refreshed at a lower rate, and
//! `/proc/PID/io` is read only while subscribed. Expensive files (smaps,
//! fd tables, threads) belong to on-demand [`crate::inspect`].
//!
//! Processes are identified by PID *and* start time, so a recycled PID is a
//! new entity with fresh counter baselines, never a continuation.

use std::collections::HashMap;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric,
    NodeUpdate, ProcessIdentity, Scope, Timestamp, Unavailable,
};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::{pid, system};

use crate::{
    Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext,
    Subscriptions, unavailable_from,
};

pub const ID: CollectorId = CollectorId("processes");
/// Upper bound on processes tracked in one pass.
pub const MAX_PROCESSES: usize = 200_000;
const METADATA_REFRESH_PASSES: u32 = 10;
const STATUS_EVERY: u64 = 5;
/// Upper bound on remembered uid-to-name mappings.
const MAX_USERS: usize = 100_000;

/// What rarely changes about a process, kept per [`ProcessIdentity`]:
/// the command line and cgroup (refreshed every `METADATA_REFRESH_PASSES`
/// passes) and `/proc/PID/status` (every `STATUS_EVERY` passes).
#[derive(Debug, Clone)]
struct Known {
    cmdline: String,
    cgroup: Option<String>,
    age: u32,
    status: pid::PidStatus,
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum Counter {
    Cpu(ProcessIdentity),
    MinFlt(ProcessIdentity),
    MajFlt(ProcessIdentity),
    ReadBytes(ProcessIdentity),
    WriteBytes(ProcessIdentity),
    Ctx(ProcessIdentity),
}

/// What one pass observes about the system, shared by every process.
struct Pass {
    now: Timestamp,
    ticks: f64,
    page: u64,
    uptime: Option<f64>,
    want_io: bool,
}

/// Host totals accumulated over the table.
#[derive(Debug, Default)]
struct Census {
    running: u64,
    blocked: u64,
    zombies: u64,
    threads: u64,
    io_denied: u64,
}

impl Census {
    fn count(&mut self, st: &pid::PidStat) {
        match st.state {
            b'R' => self.running += 1,
            b'D' => self.blocked += 1,
            b'Z' => self.zombies += 1,
            _ => {}
        }
        self.threads += st.num_threads;
    }

    fn host(&self, processes: usize) -> NodeUpdate {
        NodeUpdate::new(EntityKind::Host, EntityId::host())
            .metric("processes_total", Metric::u64(processes as u64))
            .metric("processes_running", Metric::u64(self.running))
            .metric("processes_blocked", Metric::u64(self.blocked))
            .metric("processes_zombie", Metric::u64(self.zombies))
            .metric("threads_total", Metric::u64(self.threads))
    }

    fn degraded(&self) -> Option<String> {
        (self.io_denied > 0).then(|| {
            format!(
                "I/O accounting denied for {} processes owned by other users",
                self.io_denied
            )
        })
    }
}

#[derive(Debug)]
pub struct ProcessCollector {
    env: Env,
    rates: RateTracker<Counter>,
    known: HashMap<ProcessIdentity, Known>,
    users: HashMap<u32, String>,
    buf: Vec<u8>,
    pass: u64,
}

impl ProcessCollector {
    pub fn new(env: Env) -> Self {
        ProcessCollector {
            env,
            rates: RateTracker::new(),
            known: HashMap::new(),
            users: HashMap::new(),
            buf: Vec::with_capacity(1024),
            pass: 0,
        }
    }

    /// Reads `/etc/passwd` for the first lookup and whenever a uid not seen
    /// before asks, remembering unknown uids as their number so the file is
    /// not re-read every pass.
    fn user_name(&mut self, uid: u32) -> String {
        if !self.users.contains_key(&uid) && self.users.len() < MAX_USERS {
            if let Ok(passwd) = self.env.fs.read_string("/etc/passwd", 16 << 20) {
                for line in passwd.lines() {
                    let f: Vec<&str> = line.split(':').collect();
                    if let (Some(name), Some(id)) =
                        (f.first(), f.get(2).and_then(|v| v.parse().ok()))
                    {
                        self.users.insert(id, (*name).to_owned());
                    }
                }
            }
            self.users.entry(uid).or_insert_with(|| uid.to_string());
        }
        self.users
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| uid.to_string())
    }

    /// The slow-changing state of a process: new processes read everything;
    /// then the status is re-read every `STATUS_EVERY` passes (staggered by
    /// pid, since it is costly to format) and the rest every
    /// `METADATA_REFRESH_PASSES`.
    fn known(&mut self, ident: ProcessIdentity, name: &str) -> Known {
        let fs = &self.env.fs;
        let read_status = || {
            fs.read_string(&format!("/proc/{name}/status"), SMALL)
                .map(|s| pid::status(&s))
                .unwrap_or_default()
        };
        let known = match self.known.remove(&ident) {
            Some(mut k) => {
                if (self.pass + u64::from(ident.pid)).is_multiple_of(STATUS_EVERY) {
                    k.status = read_status();
                }
                if k.age < METADATA_REFRESH_PASSES {
                    k.age += 1;
                } else {
                    (k.cmdline, k.cgroup) = read_metadata(fs.as_ref(), &mut self.buf, name);
                    k.age = 0;
                }
                k
            }
            None => {
                let (cmdline, cgroup) = read_metadata(fs.as_ref(), &mut self.buf, name);
                Known {
                    cmdline,
                    cgroup,
                    age: 0,
                    status: read_status(),
                }
            }
        };
        self.known.insert(ident, known.clone());
        known
    }

    /// The node of a process with its descriptive attributes, and its
    /// cgroup membership.
    fn describe(
        &mut self,
        ident: ProcessIdentity,
        st: &pid::PidStat,
        known: &Known,
    ) -> (NodeUpdate, Option<EdgeUpdate>) {
        let id = ident.entity_id();
        let comm = String::from_utf8_lossy(&st.comm).into_owned();
        let mut n = NodeUpdate::new(EntityKind::Process, id.clone())
            .attr("pid", ident.pid)
            .attr("ppid", st.ppid)
            .text("name", &comm)
            .text("cmdline", &known.cmdline)
            .attr("state", pid::state_name(st.state))
            .attr("state_code", (st.state as char).to_string())
            .attr("start_time_ticks", st.starttime);
        if st.ppid == 2 || ident.pid == 2 {
            n = n.attr("kernel_thread", true);
        }
        if Some(ident.pid) == self.env.self_pid {
            n = n.attr("is_self", true);
        }
        if let Some(uid) = known.status.real_uid {
            let user = self.user_name(uid);
            n = n.attr("uid", uid).text("user", &user);
        }
        let mut member_of = None;
        if let Some(cg) = &known.cgroup {
            n = n.text("cgroup", cg);
            member_of = Some(EdgeUpdate::new(
                EdgeKind::MemberOf,
                id,
                EntityId::new(EntityKind::Cgroup, cg),
                Evidence::KernelConfirmed,
            ));
        }
        if let Some(cpu) = st.processor {
            n = n.attr("last_cpu", cpu);
        }
        (n, member_of)
    }

    /// CPU, memory, fault, scheduling and age metrics.
    fn measure(
        &mut self,
        n: &mut NodeUpdate,
        pass: &Pass,
        ident: ProcessIdentity,
        st: &pid::PidStat,
        status: &pid::PidStatus,
    ) {
        let Pass {
            now, ticks, page, ..
        } = *pass;
        let cpu_ticks = st.utime + st.stime;
        let cpu_rate =
            self.rates
                .observe(Counter::Cpu(ident), cpu_ticks, now, CounterWidth::Bits64);
        n.push_metric(
            "cpu_usage_percent",
            Metric::from_result(
                cpu_rate
                    .map(|t| 100.0 * t / ticks)
                    .map_err(Unavailable::from),
            ),
        );
        n.push_metric("cpu_time_seconds", Metric::f64(cpu_ticks as f64 / ticks));
        n.push_metric("rss_bytes", Metric::u64(st.rss_pages.saturating_mul(page)));
        n.push_metric("virtual_bytes", Metric::u64(st.vsize));
        n.push_metric(
            "swap_bytes",
            status
                .vm_swap
                .map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64),
        );
        n.push_metric("threads", Metric::u64(st.num_threads));
        n.push_metric("nice", Metric::i64(st.nice));
        n.push_metric("priority", Metric::i64(st.priority));
        let faults = [
            ("minor_faults_per_second", Counter::MinFlt(ident), st.minflt),
            ("major_faults_per_second", Counter::MajFlt(ident), st.majflt),
        ];
        for (k, counter, v) in faults {
            n.push_metric(k, self.rates.metric(counter, v, now, CounterWidth::Bits64));
        }
        if let Some((v, nv)) = status
            .voluntary_ctxt_switches
            .zip(status.nonvoluntary_ctxt_switches)
        {
            n.push_metric(
                "context_switches_per_second",
                self.rates
                    .metric(Counter::Ctx(ident), v + nv, now, CounterWidth::Bits64),
            );
        }
        if let Some(up) = pass.uptime {
            n.push_metric(
                "age_seconds",
                Metric::f64((up - st.starttime as f64 / ticks).max(0.0)),
            );
        }
    }

    /// Per-process I/O rates, or the reason there are none. Returns whether
    /// the kernel denied the read.
    fn measure_io(
        &mut self,
        n: &mut NodeUpdate,
        pass: &Pass,
        ident: ProcessIdentity,
        name: &str,
    ) -> bool {
        let io = if pass.want_io {
            read_io(self.env.fs.as_ref(), name)
        } else {
            Err(Unavailable::NotCollected)
        };
        let [read, write] = match io {
            Ok(io) => [
                (Counter::ReadBytes(ident), io.read_bytes),
                (Counter::WriteBytes(ident), io.write_bytes),
            ]
            .map(|(c, v)| self.rates.metric(c, v, pass.now, CounterWidth::Bits64)),
            Err(reason) => [Metric::unavailable(reason); 2],
        };
        n.push_metric("io_read_bytes_per_second", read);
        n.push_metric("io_write_bytes_per_second", write);
        io == Err(Unavailable::PermissionDenied)
    }
}

fn read_metadata(
    fs: &dyn rtop_linux::KernelFs,
    buf: &mut Vec<u8>,
    name: &str,
) -> (String, Option<String>) {
    let cmdline = fs
        .read(&format!("/proc/{name}/cmdline"), buf, SMALL)
        .map(|()| pid::cmdline(buf))
        .unwrap_or_default();
    let cgroup = fs
        .read_string(&format!("/proc/{name}/cgroup"), SMALL)
        .ok()
        .and_then(|c| pid::cgroup_v2_path(&c).map(str::to_owned));
    (cmdline, cgroup)
}

fn read_io(fs: &dyn rtop_linux::KernelFs, name: &str) -> Result<pid::PidIo, Unavailable> {
    let text = fs
        .read_string(&format!("/proc/{name}/io"), SMALL)
        .map_err(|e| unavailable_from(&e))?;
    pid::io(&text).ok_or(Unavailable::InvalidData)
}

/// The pid a `/proc` entry names; other entries are not processes.
fn pid_of(entry: &str) -> Option<u32> {
    entry
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| entry.parse().ok())
        .flatten()
}

impl Collector for ProcessCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(5),
            isolation: Isolation::Expensive,
            essential: true,
            nice: 0,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let entries = self
            .env
            .fs
            .read_dir("/proc")
            .map_err(|e| CollectorError::from_kernel("/proc", &e))?;
        let pass = Pass {
            now: ctx.now,
            ticks: self.env.clock_ticks.max(1) as f64,
            page: self.env.page_size,
            uptime: self
                .env
                .fs
                .read_string("/proc/uptime", SMALL)
                .ok()
                .and_then(|u| system::uptime(&u))
                .map(|u| u.0),
            want_io: Subscriptions::get(&self.env.subscriptions.process_io),
        };
        let mut patch: GraphPatch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Process))
            .complete(Scope::Edges(EdgeKind::ParentOf))
            .complete(Scope::Edges(EdgeKind::MemberOf));
        let mut by_pid: HashMap<u32, ProcessIdentity> = HashMap::new();
        let mut parents: Vec<(ProcessIdentity, u32)> = Vec::new();
        let mut census = Census::default();
        let fs = self.env.fs.clone();
        self.rates.begin();

        for (name, pid_num) in entries
            .iter()
            .filter_map(|e| pid_of(e).map(|pid| (e.as_str(), pid)))
        {
            if by_pid.len() >= MAX_PROCESSES {
                break;
            }
            // A process may exit at any point during the pass: every read
            // failure simply drops it from this pass.
            let Ok(st) = fs.pid_stat(pid_num, &mut self.buf) else {
                continue;
            };
            let ident = ProcessIdentity {
                pid: pid_num,
                start_time_ticks: st.starttime,
            };
            let known = self.known(ident, name);
            by_pid.insert(pid_num, ident);
            parents.push((ident, st.ppid));
            census.count(&st);

            let (mut n, member_of) = self.describe(ident, &st, &known);
            if let Some(edge) = member_of {
                patch.edge(edge);
            }
            self.measure(&mut n, &pass, ident, &st, &known.status);
            census.io_denied += u64::from(self.measure_io(&mut n, &pass, ident, name));
            patch.node(n);
        }
        self.rates.sweep();
        self.known
            .retain(|ident, _| by_pid.get(&ident.pid) == Some(ident));
        self.pass += 1;

        for (child, ppid) in parents {
            if let Some(parent) = by_pid.get(&ppid) {
                patch.edge(EdgeUpdate::new(
                    EdgeKind::ParentOf,
                    parent.entity_id(),
                    child.entity_id(),
                    Evidence::KernelConfirmed,
                ));
            }
        }
        patch.node(census.host(by_pid.len()));
        Ok(Sample {
            patch,
            degraded: census.degraded(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{SystemGraph, Timestamp};
    use rtop_linux::{KernelFs, MemoryKernelFs};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    /// The `/proc/PID/stat` fields the collector reads.
    #[derive(Clone)]
    struct Proc {
        pid: u32,
        comm: &'static str,
        state: char,
        ppid: u32,
        minflt: u64,
        majflt: u64,
        utime: u64,
        stime: u64,
        priority: i64,
        nice: i64,
        threads: u64,
        start: u64,
        vsize: u64,
        rss_pages: u64,
        processor: u32,
    }

    fn proc(pid: u32) -> Proc {
        Proc {
            pid,
            comm: "worker",
            state: 'S',
            ppid: 1,
            minflt: 0,
            majflt: 0,
            utime: 0,
            stime: 0,
            priority: 20,
            nice: 0,
            threads: 1,
            start: u64::from(pid) * 10,
            vsize: 0,
            rss_pages: 0,
            processor: 0,
        }
    }

    fn stat_line(p: &Proc) -> String {
        // Fields 3..=52, by their number in proc(5).
        let mut f = vec!["0".to_owned(); 50];
        let mut set = |n: usize, v: String| f[n - 3] = v;
        set(3, p.state.to_string());
        set(4, p.ppid.to_string());
        set(10, p.minflt.to_string());
        set(12, p.majflt.to_string());
        set(14, p.utime.to_string());
        set(15, p.stime.to_string());
        set(18, p.priority.to_string());
        set(19, p.nice.to_string());
        set(20, p.threads.to_string());
        set(22, p.start.to_string());
        set(23, p.vsize.to_string());
        set(24, p.rss_pages.to_string());
        set(39, p.processor.to_string());
        format!("{} ({}) {}\n", p.pid, p.comm, f.join(" "))
    }

    struct Rig {
        fs: Arc<MemoryKernelFs>,
        env: Env,
        c: ProcessCollector,
    }

    impl Rig {
        fn new() -> Self {
            let fs = Arc::new(MemoryKernelFs::new());
            let dynfs: Arc<dyn KernelFs> = fs.clone();
            let env = Env::simulated(dynfs, Arc::default());
            fs.dir("/proc");
            Rig {
                c: ProcessCollector::new(env.clone()),
                env,
                fs,
            }
        }

        fn proc(&self, p: &Proc) {
            self.fs.file(&format!("/proc/{}/stat", p.pid), stat_line(p));
        }

        fn status(&self, pid: u32, uid: u32, extra: &str) {
            self.fs.file(
                &format!("/proc/{pid}/status"),
                format!("Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n{extra}"),
            );
        }

        fn sample(&mut self, secs: u64) -> (SystemGraph, Option<String>) {
            let s = self
                .c
                .sample(&SampleContext {
                    now: Timestamp::from_millis(secs * 1000),
                    sequence: secs,
                })
                .unwrap();
            let mut g = SystemGraph::default();
            g.apply(s.patch);
            (g, s.degraded)
        }

        fn graph(&mut self, secs: u64) -> SystemGraph {
            self.sample(secs).0
        }
    }

    fn pnode(g: &SystemGraph, p: &Proc) -> rtop_core::Node {
        let id = ProcessIdentity {
            pid: p.pid,
            start_time_ticks: p.start,
        };
        g.node(&id.entity_id()).unwrap().clone()
    }

    fn pending() -> Option<Metric> {
        Some(Metric::unavailable(Unavailable::Pending))
    }

    #[test]
    fn without_proc_the_collector_is_unsupported() {
        let mut c = ProcessCollector::new(Env::simulated(
            Arc::new(MemoryKernelFs::new()),
            Arc::default(),
        ));
        let e = c
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 0,
            })
            .unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
    }

    #[test]
    fn a_process_is_described_by_its_stat_status_and_metadata() {
        let mut rig = Rig::new();
        let p = Proc {
            comm: "my (odd) name",
            state: 'R',
            ppid: 7,
            nice: -5,
            priority: 15,
            threads: 4,
            start: 500,
            vsize: 123_456,
            rss_pages: 10,
            processor: 3,
            utime: 150,
            stime: 50,
            ..proc(42)
        };
        rig.proc(&p);
        rig.fs.file("/proc/42/cmdline", b"/bin/w\0--flag\0a b\0");
        rig.fs.file(
            "/proc/42/cgroup",
            "1:cpu:/old\n0::/system.slice/w.service\n",
        );
        rig.status(
            42,
            1000,
            "VmSwap:\t   8 kB\nvoluntary_ctxt_switches:\t5\nnonvoluntary_ctxt_switches:\t2\n",
        );
        rig.fs.file(
            "/etc/passwd",
            "root:x:0:0::/root:/bin/sh\nann:x:1000:1000::/home/ann:/bin/sh\nbad line\n",
        );
        rig.fs.file("/proc/uptime", "100.50 90.00\n");
        let g = rig.graph(1);
        let n = pnode(&g, &p);
        assert_eq!(n.attr("pid"), Some(&42u32.into()));
        assert_eq!(n.attr("ppid"), Some(&7u32.into()));
        assert_eq!(n.text("name"), Some("my (odd) name"));
        assert_eq!(n.text("cmdline"), Some("/bin/w --flag a b"));
        assert_eq!(n.text("state"), Some("running"));
        assert_eq!(n.text("state_code"), Some("R"));
        assert_eq!(n.attr("start_time_ticks"), Some(&500u64.into()));
        assert_eq!(n.attr("uid"), Some(&1000u32.into()));
        assert_eq!(n.text("user"), Some("ann"));
        assert_eq!(n.text("cgroup"), Some("/system.slice/w.service"));
        assert_eq!(n.attr("last_cpu"), Some(&3u32.into()));
        assert!(n.attr("kernel_thread").is_none() && n.attr("is_self").is_none());
        assert_eq!(n.f64("cpu_time_seconds"), Some(2.0));
        assert_eq!(n.metric("rss_bytes"), Some(&Metric::u64(40_960)));
        assert_eq!(n.metric("virtual_bytes"), Some(&Metric::u64(123_456)));
        assert_eq!(n.metric("swap_bytes"), Some(&Metric::u64(8192)));
        assert_eq!(n.metric("threads"), Some(&Metric::u64(4)));
        assert_eq!(n.metric("nice"), Some(&Metric::i64(-5)));
        assert_eq!(n.metric("priority"), Some(&Metric::i64(15)));
        assert_eq!(n.f64("age_seconds"), Some(100.5 - 5.0));
        assert_eq!(n.metric("cpu_usage_percent"), pending().as_ref());
        assert_eq!(n.metric("minor_faults_per_second"), pending().as_ref());
        assert_eq!(n.metric("major_faults_per_second"), pending().as_ref());
        assert_eq!(n.metric("context_switches_per_second"), pending().as_ref());
        let member: Vec<_> = g.edges_of(EdgeKind::MemberOf).collect();
        assert_eq!(member.len(), 1);
        assert_eq!(member[0].key.source, p_id(&p));
        assert_eq!(
            member[0].key.target,
            EntityId::new(EntityKind::Cgroup, "/system.slice/w.service")
        );
    }

    fn p_id(p: &Proc) -> EntityId {
        ProcessIdentity {
            pid: p.pid,
            start_time_ticks: p.start,
        }
        .entity_id()
    }

    #[test]
    fn what_cannot_be_read_is_left_out_or_unavailable() {
        let mut rig = Rig::new();
        let p = Proc {
            start: 100_000,
            ..proc(9)
        };
        // A stat line cut off before the processor field.
        let line = stat_line(&p);
        let (comm, fields) = line.split_once(") ").unwrap();
        let fields: Vec<&str> = fields.split(' ').collect();
        rig.fs.file(
            "/proc/9/stat",
            format!("{comm}) {}\n", fields[..36].join(" ")),
        );
        let g = rig.graph(1);
        let n = pnode(&g, &p);
        assert_eq!(n.text("cmdline"), Some(""));
        for k in ["uid", "user", "cgroup", "kernel_thread", "last_cpu"] {
            assert!(n.attr(k).is_none(), "{k}");
        }
        assert_eq!(
            n.metric("swap_bytes"),
            Some(&Metric::unavailable(Unavailable::Unsupported))
        );
        assert!(n.metric("context_switches_per_second").is_none());
        assert!(n.metric("age_seconds").is_none(), "no uptime, no age");
        assert_eq!(g.edges_of(EdgeKind::MemberOf).count(), 0);
        // A process that started after the uptime sample is zero seconds old.
        rig.fs.file("/proc/uptime", "5.0 1.0\n");
        let g = rig.graph(2);
        assert_eq!(pnode(&g, &p).f64("age_seconds"), Some(0.0));
    }

    #[test]
    fn context_switches_need_both_counters() {
        let mut rig = Rig::new();
        let p = proc(9);
        rig.proc(&p);
        rig.fs
            .file("/proc/9/status", "voluntary_ctxt_switches:\t5\n");
        assert!(
            pnode(&rig.graph(1), &p)
                .metric("context_switches_per_second")
                .is_none()
        );
    }

    #[test]
    fn rates_follow_counter_deltas_over_the_elapsed_time() {
        let mut rig = Rig::new();
        // pid 10 re-reads its status on the sixth pass.
        let p = proc(10);
        rig.proc(&p);
        rig.status(
            10,
            0,
            "voluntary_ctxt_switches:\t10\nnonvoluntary_ctxt_switches:\t5\n",
        );
        rig.graph(1);
        rig.proc(&Proc {
            utime: 150,
            stime: 50,
            minflt: 30,
            majflt: 4,
            ..p.clone()
        });
        let n = pnode(&rig.graph(3), &p);
        assert_eq!(n.f64("cpu_usage_percent"), Some(100.0));
        assert_eq!(n.f64("minor_faults_per_second"), Some(15.0));
        assert_eq!(n.f64("major_faults_per_second"), Some(2.0));
        // The status is still the one read on the first pass.
        assert_eq!(n.f64("context_switches_per_second"), Some(0.0));
        rig.status(
            10,
            0,
            "voluntary_ctxt_switches:\t40\nnonvoluntary_ctxt_switches:\t5\n",
        );
        for secs in 4..=6 {
            rig.graph(secs);
        }
        let n = pnode(&rig.graph(7), &p);
        assert_eq!(n.f64("context_switches_per_second"), Some(30.0));
    }

    #[test]
    fn a_counter_reset_is_explained() {
        let mut rig = Rig::new();
        let p = Proc {
            utime: 500,
            minflt: 9,
            ..proc(9)
        };
        rig.proc(&p);
        rig.graph(1);
        rig.proc(&Proc {
            utime: 10,
            minflt: 20,
            ..p.clone()
        });
        let n = pnode(&rig.graph(2), &p);
        assert_eq!(
            n.metric("cpu_usage_percent"),
            Some(&Metric::unavailable(Unavailable::CounterReset))
        );
        assert_eq!(n.f64("minor_faults_per_second"), Some(11.0));
    }

    #[test]
    fn a_zero_clock_rate_is_treated_as_one_tick_per_second() {
        let mut rig = Rig::new();
        rig.c.env.clock_ticks = 0;
        let p = Proc {
            utime: 3,
            ..proc(9)
        };
        rig.proc(&p);
        assert_eq!(pnode(&rig.graph(1), &p).f64("cpu_time_seconds"), Some(3.0));
    }

    #[test]
    fn kernel_threads_and_the_collector_itself_are_marked() {
        let mut rig = Rig::new();
        rig.c.env.self_pid = Some(30);
        let threads = [
            Proc {
                ppid: 2,
                ..proc(10)
            },
            Proc { ppid: 0, ..proc(2) },
            proc(30),
        ];
        for p in &threads {
            rig.proc(p);
        }
        let g = rig.graph(1);
        assert_eq!(
            pnode(&g, &threads[0]).attr("kernel_thread"),
            Some(&true.into())
        );
        assert_eq!(
            pnode(&g, &threads[1]).attr("kernel_thread"),
            Some(&true.into())
        );
        assert!(pnode(&g, &threads[2]).attr("kernel_thread").is_none());
        assert_eq!(pnode(&g, &threads[2]).attr("is_self"), Some(&true.into()));
        assert!(pnode(&g, &threads[0]).attr("is_self").is_none());
    }

    #[test]
    fn the_table_skips_what_is_not_a_readable_process_and_counts_states() {
        let mut rig = Rig::new();
        let table = [
            Proc {
                state: 'R',
                threads: 3,
                ..proc(1)
            },
            Proc {
                state: 'R',
                threads: 2,
                ..proc(2)
            },
            Proc {
                state: 'D',
                ..proc(3)
            },
            Proc {
                state: 'Z',
                ..proc(4)
            },
            Proc {
                state: 'S',
                ..proc(5)
            },
        ];
        for p in &table {
            rig.proc(p);
        }
        // Not processes, or processes that left or cannot be parsed.
        rig.fs.file("/proc/uptime", "10 1\n");
        rig.fs.file("/proc/12abc/stat", stat_line(&proc(12)));
        rig.fs.file("/proc/99999999999/stat", stat_line(&proc(99)));
        rig.fs.dir("/proc/77");
        rig.fs.file("/proc/78/stat", "78 (broken) S\n");
        rig.fs.file("/proc/79/stat", "garbage");
        let g = rig.graph(1);
        assert_eq!(g.nodes_of(EntityKind::Process).count(), 5);
        let h = g.node(&EntityId::host()).unwrap();
        for (k, v) in [
            ("processes_total", 5),
            ("processes_running", 2),
            ("processes_blocked", 1),
            ("processes_zombie", 1),
            ("threads_total", 3 + 2 + 1 + 1 + 1),
        ] {
            assert_eq!(h.metric(k), Some(&Metric::u64(v)), "{k}");
        }
    }

    #[test]
    fn children_are_linked_to_parents_that_are_in_the_table() {
        let mut rig = Rig::new();
        let init = Proc { ppid: 0, ..proc(1) };
        let child = Proc { ppid: 1, ..proc(2) };
        let orphan = Proc {
            ppid: 500,
            ..proc(3)
        };
        for p in [&init, &child, &orphan] {
            rig.proc(p);
        }
        let g = rig.graph(1);
        let edges: Vec<_> = g.edges_of(EdgeKind::ParentOf).collect();
        assert_eq!(edges.len(), 1);
        assert!(
            edges
                .iter()
                .any(|e| e.key.source == p_id(&init) && e.key.target == p_id(&child))
        );
        assert!(!edges.iter().any(|e| e.key.target == p_id(&orphan)));
    }

    #[test]
    fn a_recycled_pid_is_a_new_process_with_fresh_baselines() {
        let mut rig = Rig::new();
        let old = Proc {
            utime: 100,
            ..proc(9)
        };
        rig.proc(&old);
        rig.graph(1);
        let new = Proc {
            utime: 5000,
            start: old.start + 1,
            ..old.clone()
        };
        rig.proc(&new);
        let g = rig.graph(2);
        assert_eq!(g.nodes_of(EntityKind::Process).count(), 1);
        assert_eq!(
            pnode(&g, &new).metric("cpu_usage_percent"),
            pending().as_ref()
        );
    }

    #[test]
    fn a_process_that_leaves_and_returns_starts_over() {
        let mut rig = Rig::new();
        let p = proc(9);
        rig.proc(&p);
        rig.graph(1);
        rig.fs.remove("/proc/9");
        rig.graph(2);
        rig.proc(&p);
        assert_eq!(
            pnode(&rig.graph(3), &p).metric("cpu_usage_percent"),
            pending().as_ref()
        );
    }

    #[test]
    fn slow_metadata_is_refreshed_every_tenth_pass() {
        let mut rig = Rig::new();
        let p = proc(9);
        rig.proc(&p);
        rig.fs.file("/proc/9/cmdline", b"old\0");
        rig.fs.file("/proc/9/cgroup", "0::/old\n");
        rig.graph(1);
        rig.fs.file("/proc/9/cmdline", b"new\0");
        rig.fs.file("/proc/9/cgroup", "0::/new\n");
        for pass in 2..=11 {
            let n = pnode(&rig.graph(pass), &p);
            assert_eq!(n.text("cmdline"), Some("old"), "pass {pass}");
            assert_eq!(n.text("cgroup"), Some("/old"), "pass {pass}");
        }
        let n = pnode(&rig.graph(12), &p);
        assert_eq!(n.text("cmdline"), Some("new"));
        assert_eq!(n.text("cgroup"), Some("/new"));
    }

    #[test]
    fn status_is_read_for_new_processes_then_every_fifth_pass_by_pid() {
        let mut rig = Rig::new();
        let p = proc(100);
        rig.proc(&p);
        rig.status(100, 0, "VmSwap:\t1 kB\n");
        rig.graph(1);
        rig.status(100, 0, "VmSwap:\t2 kB\n");
        for pass in 2..=5 {
            let n = pnode(&rig.graph(pass), &p);
            assert_eq!(
                n.metric("swap_bytes"),
                Some(&Metric::u64(1024)),
                "pass {pass}"
            );
        }
        let n = pnode(&rig.graph(6), &p);
        assert_eq!(n.metric("swap_bytes"), Some(&Metric::u64(2048)));
        // A different pid refreshes on a different pass.
        let q = proc(101);
        rig.proc(&q);
        rig.status(101, 0, "VmSwap:\t1 kB\n");
        rig.graph(7);
        rig.status(101, 0, "VmSwap:\t2 kB\n");
        // pass counter is 7 here: (7 + 101) % 5 != 0 ... until pass 9 (index 9).
        assert_eq!(
            pnode(&rig.graph(8), &q).metric("swap_bytes"),
            Some(&Metric::u64(1024))
        );
        assert_eq!(
            pnode(&rig.graph(9), &q).metric("swap_bytes"),
            Some(&Metric::u64(1024))
        );
        assert_eq!(
            pnode(&rig.graph(10), &q).metric("swap_bytes"),
            Some(&Metric::u64(2048))
        );
    }

    #[test]
    fn user_names_are_loaded_once_and_unknown_uids_are_their_number() {
        let mut rig = Rig::new();
        let (a, b) = (proc(1), proc(2));
        rig.proc(&a);
        rig.proc(&b);
        rig.status(1, 1000, "");
        rig.status(2, 4321, "");
        rig.fs.file("/etc/passwd", "ann:x:1000:1000::/h:/sh\n");
        let g = rig.graph(1);
        assert_eq!(pnode(&g, &a).text("user"), Some("ann"));
        assert_eq!(pnode(&g, &b).text("user"), Some("4321"));
        // Known and remembered uids do not re-read /etc/passwd...
        rig.fs.file(
            "/etc/passwd",
            "bob:x:1000:1000::/h:/sh\nzed:x:4321:1::/h:/sh\n",
        );
        let g = rig.graph(2);
        assert_eq!(pnode(&g, &a).text("user"), Some("ann"));
        assert_eq!(pnode(&g, &b).text("user"), Some("4321"));
        // ... until a uid nobody has seen asks for it.
        let c = proc(3);
        rig.proc(&c);
        rig.status(3, 55, "");
        let g = rig.graph(3);
        assert_eq!(pnode(&g, &c).text("user"), Some("55"));
        let g = rig.graph(4);
        assert_eq!(pnode(&g, &a).text("user"), Some("bob"));
        assert_eq!(pnode(&g, &b).text("user"), Some("zed"));
    }

    #[test]
    fn a_full_user_table_stops_learning_names() {
        let mut rig = Rig::new();
        let p = proc(1);
        rig.proc(&p);
        rig.status(1, 1000, "");
        rig.fs.file("/etc/passwd", "ann:x:1000:1000::/h:/sh\n");
        rig.c
            .users
            .extend((0..MAX_USERS as u32).map(|i| (2_000_000 + i, String::new())));
        let g = rig.graph(1);
        assert_eq!(pnode(&g, &p).text("user"), Some("1000"));
        assert_eq!(rig.c.users.len(), MAX_USERS);
    }

    #[test]
    fn the_table_is_cut_at_the_process_limit() {
        let mut rig = Rig::new();
        for pid in 1..=MAX_PROCESSES as u32 + 10 {
            rig.proc(&proc(pid));
        }
        let g = rig.graph(1);
        assert_eq!(g.nodes_of(EntityKind::Process).count(), MAX_PROCESSES);
    }

    #[test]
    fn io_is_collected_only_while_subscribed_and_failures_are_explained() {
        let mut rig = Rig::new();
        let procs: Vec<_> = (1..=5).map(proc).collect();
        for p in &procs {
            rig.proc(p);
        }
        let io = |r: u64, w: u64| {
            format!(
                "rchar: 0\nwchar: 0\nsyscr: 0\nsyscw: 0\nread_bytes: {r}\nwrite_bytes: {w}\ncancelled_write_bytes: 0\n"
            )
        };
        rig.fs.file("/proc/1/io", io(100, 0));
        rig.fs
            .fail("/proc/2/io", rtop_linux::KernelError::PermissionDenied);
        rig.fs
            .fail("/proc/3/io", rtop_linux::KernelError::PermissionDenied);
        rig.fs.file("/proc/4/io", "rchar: 1\n");
        // pid 5 has no io file at all.
        let (g, degraded) = rig.sample(1);
        assert_eq!(degraded, None);
        let off = Some(Metric::unavailable(Unavailable::NotCollected));
        for p in &procs {
            let n = pnode(&g, p);
            assert_eq!(n.metric("io_read_bytes_per_second"), off.as_ref());
            assert_eq!(n.metric("io_write_bytes_per_second"), off.as_ref());
        }
        rig.env
            .subscriptions
            .process_io
            .store(true, Ordering::Relaxed);
        let (g, degraded) = rig.sample(2);
        assert_eq!(
            degraded.as_deref(),
            Some("I/O accounting denied for 2 processes owned by other users")
        );
        let m = |i: usize, k| pnode(&g, &procs[i]).metric(k).copied();
        assert_eq!(m(0, "io_read_bytes_per_second"), pending());
        assert_eq!(m(0, "io_write_bytes_per_second"), pending());
        let denied = Some(Metric::unavailable(Unavailable::PermissionDenied));
        assert_eq!(m(1, "io_read_bytes_per_second"), denied);
        assert_eq!(m(1, "io_write_bytes_per_second"), denied);
        let invalid = Some(Metric::unavailable(Unavailable::InvalidData));
        assert_eq!(m(3, "io_read_bytes_per_second"), invalid);
        assert_eq!(m(3, "io_write_bytes_per_second"), invalid);
        let missing = Some(Metric::unavailable(Unavailable::Unsupported));
        assert_eq!(m(4, "io_read_bytes_per_second"), missing);
        rig.fs.file("/proc/1/io", io(300, 50));
        let (g, degraded) = rig.sample(4);
        assert!(degraded.is_some());
        assert_eq!(
            pnode(&g, &procs[0]).f64("io_read_bytes_per_second"),
            Some(100.0)
        );
        assert_eq!(
            pnode(&g, &procs[0]).f64("io_write_bytes_per_second"),
            Some(25.0)
        );
    }
}
