// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Security-relevant activity: kernel log denials, OOM kills, firewall log
//! matches and connection-tracking failures.
//!
//! Strictly observational: rtop reads `/dev/kmsg` like `dmesg` does and
//! never reconfigures audit, logging or the firewall. Reading the kernel log
//! needs `CAP_SYSLOG` when `kernel.dmesg_restrict=1`; without it the kernel
//! log source is reported unavailable and the remaining sources continue.

use std::collections::VecDeque;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, EntityId, EntityKind, EventCategory, Metric, NodeUpdate, Severity, TelemetryEvent,
    Timestamp, Unavailable,
};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::kmsg::Kmsg;
use rtop_linux::parse::{kmsg, system};

use crate::identity_of;
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("security");
const MAX_RECORDS_PER_SAMPLE: usize = 4096;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug)]
enum Source {
    Live(Option<Kmsg>),
    /// Simulated systems: records in a file, consumed once.
    Snapshot {
        consumed: bool,
    },
}

#[derive(Debug)]
pub struct SecurityCollector {
    env: Env,
    source: Source,
    kmsg_error: Option<Unavailable>,
    boot_time: Option<u64>,
    recent: VecDeque<Timestamp>,
    totals: Totals,
    rates: RateTracker<&'static str>,
}

impl SecurityCollector {
    pub fn new(env: Env) -> Self {
        let source = if env.fs.is_live() {
            Source::Live(None)
        } else {
            Source::Snapshot { consumed: false }
        };
        SecurityCollector {
            env,
            source,
            kmsg_error: None,
            boot_time: None,
            recent: VecDeque::new(),
            totals: Totals::default(),
            rates: RateTracker::new(),
        }
    }

    fn read_records(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        match &mut self.source {
            Source::Snapshot { consumed } => {
                if !*consumed {
                    *consumed = true;
                    match self.env.fs.read_string("/dev/kmsg", 8 << 20) {
                        Ok(t) => {
                            out.extend(t.lines().filter(|l| !l.starts_with(' ')).map(str::to_owned))
                        }
                        Err(e) => self.kmsg_error = Some(crate::unavailable_from(&e)),
                    }
                }
            }
            Source::Live(log) => {
                if log.is_none() && self.kmsg_error.is_none() {
                    match Kmsg::open() {
                        Ok(k) => *log = Some(k),
                        Err(e) => self.kmsg_error = Some(crate::unavailable_from(&e)),
                    }
                }
                if let Some(log) = log {
                    log.read_pending(&mut out, MAX_RECORDS_PER_SAMPLE);
                }
            }
        }
        out
    }
}

impl SecurityCollector {
    /// The event a classified kernel log record is: its severity and
    /// category, wall time, and the process it names if that still exists.
    fn event(
        &self,
        rec: &kmsg::KmsgRecord,
        kind: kmsg::KernelEventKind,
        now: Timestamp,
    ) -> TelemetryEvent {
        use kmsg::KernelEventKind as K;
        let severity = match kind {
            K::HardwareError if kmsg::hardware_corrected(&rec.message) => Severity::Warning,
            K::OomKill | K::HardwareError => Severity::Critical,
            K::Segfault | K::FirewallLog | K::AuditOther => Severity::Info,
            _ => Severity::Warning,
        };
        let category = match kind {
            k if k.is_security() => EventCategory::Security,
            K::OomKill => EventCategory::Oom,
            K::HardwareError => EventCategory::Hardware,
            _ => EventCategory::Kernel,
        };
        let text = format!("{}: {}", kind.describe(), rec.message);
        let mut ev = TelemetryEvent::new(now, severity, category, ID, &text);
        ev.wall_time = self
            .boot_time
            .map(|b| b as f64 + rec.timestamp_us as f64 / 1e6);
        if let Some(subject) = kmsg::subject_pid(&rec.message)
            .and_then(|p| identity_of(self.env.fs.as_ref(), p, &mut Vec::new()))
        {
            ev.subjects.push(subject.entity_id());
        }
        if kind == K::HardwareError {
            ev.subjects
                .extend(kmsg::hardware_source(&rec.message).map(hardware_id));
        }
        ev
    }

    /// Connection tracking usage, and its per-CPU statistics summed into
    /// rates (fields this kernel does not have are left out).
    fn conntrack(&mut self, h: &mut NodeUpdate, now: Timestamp) {
        let fs = self.env.fs.as_ref();
        self.rates.begin();
        match (
            fs.read_u64("/proc/sys/net/netfilter/nf_conntrack_count"),
            fs.read_u64("/proc/sys/net/netfilter/nf_conntrack_max"),
        ) {
            (Ok(c), Ok(m)) => {
                h.push_metric("conntrack_entries", Metric::u64(c));
                h.push_metric("conntrack_max", Metric::u64(m));
            }
            (Err(e), _) | (_, Err(e)) => h.push_metric(
                "conntrack_entries",
                Metric::unavailable(crate::unavailable_from(&e)),
            ),
        }
        if let Ok(t) = fs.read_string("/proc/net/stat/nf_conntrack", SMALL) {
            let mut lines = t.lines();
            let header: Vec<&str> = lines.next().unwrap_or("").split_whitespace().collect();
            let mut sums = vec![0u64; header.len()];
            for l in lines {
                for (i, v) in l.split_whitespace().enumerate().take(sums.len()) {
                    sums[i] = sums[i].saturating_add(u64::from_str_radix(v, 16).unwrap_or(0));
                }
            }
            for (field, key) in [
                ("drop", "conntrack_drops_per_second"),
                ("early_drop", "conntrack_early_drops_per_second"),
                ("insert_failed", "conntrack_insert_failed_per_second"),
                ("invalid", "conntrack_invalid_per_second"),
            ] {
                if let Some(i) = header.iter().position(|h| *h == field) {
                    let m = self.rates.metric(key, sums[i], now, CounterWidth::Bits64);
                    h.push_metric(key, m);
                }
            }
        }
        self.rates.sweep();
    }
}

/// The entity a hardware error report names.
fn hardware_id(source: kmsg::HardwareSource) -> EntityId {
    match source {
        kmsg::HardwareSource::Pci(address) => crate::pci::device_id(&address),
        kmsg::HardwareSource::MemoryController(n) => {
            EntityId::new(EntityKind::MemoryController, format_args!("mc{n}"))
        }
        kmsg::HardwareSource::Cpu(n) => EntityId::new(EntityKind::LogicalCpu, n),
    }
}

/// Security, out-of-memory and hardware error events counted since rtop
/// started.
#[derive(Debug, Default)]
struct Totals {
    security: u64,
    oom: u64,
    hardware: u64,
}

impl Collector for SecurityCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(3),
            isolation: Isolation::Fast,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        if self.boot_time.is_none() {
            self.boot_time = self
                .env
                .fs
                .read_string("/proc/stat", SMALL)
                .ok()
                .and_then(|s| system::proc_stat(&s).boot_time);
        }
        let mut patch = ctx.patch(ID);
        for raw in self.read_records() {
            let Some(rec) = kmsg::record(&raw) else {
                continue;
            };
            let Some(kind) = kmsg::classify(&rec.message) else {
                continue;
            };
            let ev = self.event(&rec, kind, ctx.now);
            match ev.category {
                EventCategory::Security => {
                    self.totals.security += 1;
                    self.recent.push_back(ctx.now);
                }
                EventCategory::Oom => self.totals.oom += 1,
                EventCategory::Hardware => self.totals.hardware += 1,
                _ => {}
            }
            patch.events.push(ev);
        }
        while self
            .recent
            .front()
            .is_some_and(|t| ctx.now.saturating_since(*t) > WINDOW)
        {
            self.recent.pop_front();
        }
        let mut h = NodeUpdate::new(EntityKind::Host, EntityId::host());
        let counts = [
            ("security_events_total", self.totals.security),
            ("security_events_per_minute", self.recent.len() as u64),
            ("kernel_oom_events_total", self.totals.oom),
            ("hardware_errors_total", self.totals.hardware),
        ];
        for (k, v) in counts {
            h.push_metric(
                k,
                self.kmsg_error.map_or(Metric::u64(v), Metric::unavailable),
            );
        }
        self.conntrack(&mut h, ctx.now);
        patch.node(h);
        let degraded = self.kmsg_error.map(|r| {
            format!("kernel log unavailable ({r}); needs CAP_SYSLOG when dmesg_restrict=1")
        });
        Ok(Sample { patch, degraded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{Node, ProcessIdentity, SystemGraph};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Arc;

    fn sample(c: &mut SecurityCollector, secs: u64) -> (SystemGraph, Option<String>) {
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(secs * 1000),
                sequence: secs,
            })
            .unwrap();
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        (g, s.degraded)
    }

    fn host(g: &SystemGraph) -> &Node {
        g.node(&EntityId::host()).unwrap()
    }

    #[test]
    fn hardware_errors_are_counted_and_lead_to_the_hardware_they_name() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/stat", "cpu 1 0 0 0\nbtime 1000\n");
        let log = [
            "4,1,1000000,-;pcieport 0000:00:1c.0: AER: Corrected error received: 0000:05:00.0",
            "4,2,2000000,-;EDAC MC1: 1 CE memory read error on DIMM#0",
            "2,3,3000000,-;mce: [Hardware Error]: CPU 3: Machine Check: 0 Bank 5: be00",
            "2,4,4000000,-;mce: [Hardware Error]: Machine check events logged",
        ];
        fs.file("/dev/kmsg", log.join("\n"));
        let mut c = SecurityCollector::new(Env::simulated(fs, Arc::default()));
        let (g, _) = sample(&mut c, 10);
        let events: Vec<_> = g.events().collect();
        assert!(events.iter().all(|e| e.category == EventCategory::Hardware));
        // Corrected errors warn; anything else may have lost data.
        let severities: Vec<_> = events.iter().map(|e| e.severity).collect();
        assert_eq!(
            severities,
            [
                Severity::Warning,
                Severity::Warning,
                Severity::Critical,
                Severity::Critical
            ]
        );
        let subjects: Vec<_> = events.iter().map(|e| e.subjects.clone()).collect();
        assert_eq!(
            subjects,
            [
                vec![crate::pci::device_id("0000:05:00.0")],
                vec![EntityId::new(EntityKind::MemoryController, "mc1")],
                vec![EntityId::new(EntityKind::LogicalCpu, 3)],
                vec![],
            ]
        );
        assert_eq!(host(&g).f64("hardware_errors_total"), Some(4.0));
    }

    #[test]
    fn kernel_log_events_are_classified_counted_and_attributed() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/stat", "cpu 1 0 0 0\nbtime 1000\n");
        fs.file(
            "/proc/77/stat",
            format!(
                "77 (victim) S {}",
                ["0"; 49].join(" ").replacen(
                    "0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0",
                    "1 1 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 555",
                    1
                )
            ),
        );
        let log = [
            "3,1,2000000,-;audit: type=1400 apparmor=\"DENIED\" operation=\"open\" pid=77 comm=\"victim\"",
            " SUBSYSTEM=continuation line",
            "3,2,3000000,-;Out of memory: Killed process 88 (big)",
            "6,3,4000000,-;victim[77]: segfault at 0 ip 0 sp 0 error 4",
            "4,4,5000000,-;[UFW BLOCK] IN=eth0 OUT= MAC= SRC=192.0.2.1 PROTO=TCP",
            "4,5,6000000,-;mce: Machine check events logged",
            "6,6,7000000,-;usb 1-1: new device",
            "garbage",
        ];
        fs.file("/dev/kmsg", log.join("\n"));
        let mut c = SecurityCollector::new(Env::simulated(fs.clone(), Arc::default()));
        let (g, degraded) = sample(&mut c, 10);
        assert_eq!(degraded, None);
        let events: Vec<_> = g.events().collect();
        let kinds: Vec<_> = events.iter().map(|e| (e.severity, e.category)).collect();
        assert_eq!(
            kinds,
            [
                (Severity::Warning, EventCategory::Security),
                (Severity::Critical, EventCategory::Oom),
                (Severity::Info, EventCategory::Kernel),
                (Severity::Info, EventCategory::Security),
                (Severity::Critical, EventCategory::Hardware),
            ]
        );
        assert!(
            events[0]
                .message
                .starts_with("AppArmor access denied: audit:")
        );
        assert_eq!(events[0].wall_time, Some(1002.0));
        // A subject whose stat is readable is named by its identity.
        let victim = ProcessIdentity {
            pid: 77,
            start_time_ticks: 555,
        }
        .entity_id();
        assert_eq!(events[0].subjects, [victim]);
        assert!(events[1].subjects.is_empty(), "pid 88 is gone");
        let h = host(&g);
        assert_eq!(
            (
                h.f64("security_events_total"),
                h.f64("security_events_per_minute"),
                h.f64("kernel_oom_events_total")
            ),
            (Some(2.0), Some(2.0), Some(1.0))
        );
        // The log is consumed once; the per-minute count forgets old events.
        let (g, _) = sample(&mut c, 71);
        assert_eq!(g.events().len(), 0);
        let h = host(&g);
        assert_eq!(
            (
                h.f64("security_events_total"),
                h.f64("security_events_per_minute")
            ),
            (Some(2.0), Some(0.0))
        );
    }

    #[test]
    fn an_unreadable_kernel_log_is_reported_not_counted_as_zero() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.fail("/dev/kmsg", rtop_linux::KernelError::PermissionDenied);
        let mut c = SecurityCollector::new(Env::simulated(fs, Arc::default()));
        let (g, degraded) = sample(&mut c, 1);
        let denied = Metric::unavailable(Unavailable::PermissionDenied);
        for k in [
            "security_events_total",
            "security_events_per_minute",
            "kernel_oom_events_total",
        ] {
            assert_eq!(host(&g).metric(k).copied(), Some(denied), "{k}");
        }
        assert_eq!(
            degraded.as_deref(),
            Some(
                "kernel log unavailable (permission_denied); needs CAP_SYSLOG when dmesg_restrict=1"
            )
        );
        assert_eq!(
            host(&g).metric("conntrack_entries").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
    }

    #[test]
    fn a_kernel_log_that_failed_to_open_is_not_reopened_every_sample() {
        let mut c = SecurityCollector::new(Env::simulated(
            Arc::new(MemoryKernelFs::new()),
            Arc::default(),
        ));
        c.source = Source::Live(None);
        c.kmsg_error = Some(Unavailable::PermissionDenied);
        for secs in 1..=2 {
            let (g, degraded) = sample(&mut c, secs);
            assert_eq!(
                host(&g).metric("security_events_total").copied(),
                Some(Metric::unavailable(Unavailable::PermissionDenied))
            );
            assert!(
                degraded
                    .unwrap()
                    .starts_with("kernel log unavailable (permission_denied)")
            );
        }
    }

    #[test]
    fn conntrack_usage_and_per_cpu_statistics_become_metrics() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/dev/kmsg", "");
        fs.file("/proc/sys/net/netfilter/nf_conntrack_count", "120\n");
        fs.file("/proc/sys/net/netfilter/nf_conntrack_max", "65536\n");
        let stat = |drop: u64| {
            format!(
                "entries searched found new invalid drop early_drop\n00000078 0 0 0 00000002 {drop:08x} 1\n00000078 0 0 0 00000001 {drop:08x} 1\n"
            )
        };
        fs.file("/proc/net/stat/nf_conntrack", stat(5));
        let mut c = SecurityCollector::new(Env::simulated(fs.clone(), Arc::default()));
        let (g, _) = sample(&mut c, 1);
        let h = host(&g);
        assert_eq!(
            (h.f64("conntrack_entries"), h.f64("conntrack_max")),
            (Some(120.0), Some(65536.0))
        );
        assert_eq!(
            h.metric("conntrack_drops_per_second").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        // insert_failed is not in this kernel's header: not published.
        assert!(h.metric("conntrack_insert_failed_per_second").is_none());
        fs.file("/proc/net/stat/nf_conntrack", stat(15));
        let (g, _) = sample(&mut c, 3);
        let h = host(&g);
        // Both CPUs' drops (10 + 10) over two seconds.
        assert_eq!(
            (
                h.f64("conntrack_drops_per_second"),
                h.f64("conntrack_invalid_per_second")
            ),
            (Some(10.0), Some(0.0))
        );
    }
}
