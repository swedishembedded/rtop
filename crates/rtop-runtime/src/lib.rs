// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for monitoring software that stays
// responsive when the system it watches is overloaded or failing. If your
// team needs expertise in fault-tolerant real-time runtimes then you can
// procure our services by sending an email to info@swedishembedded.com.

//! The collector runtime.
//!
//! Every collector runs on its own worker thread, at its own nice value, and
//! is driven by a deadline scheduler owned by the caller's event loop. The
//! invariants that keep rtop responsive:
//!
//! * **At most one outstanding sample per collector.** A collector slower
//!   than its interval never queues work; it misses deadlines, which are
//!   counted, and its interval stretches adaptively.
//! * **Blocked collectors are contained.** A worker that has not answered
//!   within its timeout is marked [`CollectorState::Blocked`]; its last data
//!   stays visible as stale, and no replacement thread is spawned (a thread
//!   stuck in uninterruptible kernel sleep cannot be killed, so spawning
//!   more would only leak threads).
//! * **Bounded everything.** One request slot per worker and one result slot
//!   per outstanding request: the result channel can never hold more than
//!   one message per collector.
//! * **Failures back off.** Errors double the retry interval up to a cap;
//!   permanently unsupported sources are retried rarely.
//! * **No polling.** [`Runtime::next_deadline`] tells the event loop how long
//!   it may sleep.

use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};
use rtop_collectors::{Collector, CollectorError, Descriptor, Sample, SampleContext};
use rtop_core::{Clock, CollectorState, CollectorStatus, SystemGraph, Timestamp, Unavailable};

const MAX_BACKOFF: Duration = Duration::from_secs(60);
const UNSUPPORTED_RETRY: Duration = Duration::from_secs(30);
const MAX_STRETCH: u32 = 10;

/// A finished sample travelling back from a worker.
#[derive(Debug)]
pub struct Completion {
    index: usize,
    result: Result<Sample, CollectorError>,
    duration: Duration,
}

#[derive(Debug)]
struct Worker {
    desc: Descriptor,
    requests: Sender<SampleContext>,
    /// When the request the worker is answering was sent. A request goes
    /// out only while this is `None` and the request channel holds one, so
    /// every completion answers exactly this request.
    in_flight: Option<Timestamp>,
    next_due: Timestamp,
    status: CollectorStatus,
    enabled: bool,
    sequence: u64,
    consecutive_failures: u32,
    effective_interval: Duration,
}

/// Runs `collector` on a thread of its own: every request is one sample,
/// whose completion goes to `done`. Returns where requests go, and whether
/// the thread started.
fn spawn_worker(
    index: usize,
    mut collector: Box<dyn Collector>,
    desc: Descriptor,
    done: Sender<Completion>,
    clock: std::sync::Arc<dyn Clock>,
) -> (Sender<SampleContext>, std::io::Result<()>) {
    let (requests, incoming) = bounded::<SampleContext>(1);
    let spawned = std::thread::Builder::new()
        .name(format!("rtop-{}", desc.id))
        .spawn(move || {
            if desc.nice != 0 {
                rtop_linux::sys::set_thread_nice(desc.nice);
            }
            for ctx in incoming {
                let started = clock.now();
                let result = collector.sample(&ctx);
                let duration = clock.now().saturating_since(started);
                let c = Completion {
                    index,
                    result,
                    duration,
                };
                if done.send(c).is_err() {
                    break;
                }
            }
        });
    (requests, spawned.map(drop))
}

impl Worker {
    /// A worker whose thread started (or did not: `failure`) at `now`.
    fn new(
        desc: Descriptor,
        requests: Sender<SampleContext>,
        failure: Option<std::io::Error>,
        now: Timestamp,
    ) -> Worker {
        let mut status = CollectorStatus::pending(desc.interval);
        if let Some(e) = failure {
            status.state = CollectorState::Unavailable;
            status.detail = Some(format!("cannot start worker thread: {e}"));
        }
        Worker {
            desc,
            requests,
            in_flight: None,
            // Slow, infrequent collectors (disk health) usually augment
            // entities other collectors create; let those exist first.
            next_due: if desc.interval >= Duration::from_secs(30) {
                now.plus(Duration::from_secs(2))
            } else {
                now
            },
            status,
            enabled: true,
            sequence: 0,
            consecutive_failures: 0,
            effective_interval: desc.interval,
        }
    }

    /// A worker still sampling since `sent`: blocked once past its timeout;
    /// a deadline it misses meanwhile is counted, not queued.
    fn still_busy(&mut self, sent: Timestamp, now: Timestamp, scale: f64, graph: &mut SystemGraph) {
        let waited = now.saturating_since(sent);
        if waited > self.desc.timeout && self.status.state != CollectorState::Blocked {
            self.block(format!("no answer for {:.1} s", waited.as_secs_f64()));
            graph.set_collector_status(self.desc.id, self.status.clone());
        }
        if now >= self.next_due {
            self.status.missed_deadlines += 1;
            self.next_due = now.plus(self.interval(scale));
        }
    }

    /// Asks for the next sample.
    fn request(&mut self, now: Timestamp, scale: f64) {
        self.sequence += 1;
        let ctx = SampleContext {
            now,
            sequence: self.sequence,
        };
        if self.requests.try_send(ctx).is_ok() {
            self.in_flight = Some(now);
        }
        self.next_due = now.plus(self.interval(scale));
    }

    fn interval(&self, scale: f64) -> Duration {
        self.effective_interval.mul_f64(scale)
    }

    fn block(&mut self, detail: String) {
        self.status.state = CollectorState::Blocked;
        self.status.reason = Some(Unavailable::TimedOut);
        self.status.detail = Some(detail);
    }
}

/// How long a collector that took `took` waits between samples: twice its
/// duration, so it cannot take more than half its CPU share, within one to
/// [`MAX_STRETCH`] times its configured interval.
fn stretched(interval: Duration, took: Duration) -> Duration {
    took.saturating_mul(2)
        .max(interval)
        .min(interval * MAX_STRETCH)
}

/// When a collector that failed `failures` times in a row is tried again:
/// rarely for a source that cannot work here, else doubling up to a cap.
fn retry_after(interval: Duration, failures: u32, reason: Unavailable) -> Duration {
    match reason {
        Unavailable::Unsupported | Unavailable::PermissionDenied | Unavailable::NotMeasurable => {
            UNSUPPORTED_RETRY
        }
        _ => (interval * 2u32.pow(failures.min(8))).min(MAX_BACKOFF),
    }
}

/// Deadline scheduler and supervisor for a set of collectors. Every change
/// of a collector's status and every sample goes into the graph the caller
/// passes.
#[derive(Debug)]
pub struct Runtime {
    workers: Vec<Worker>,
    completions: Receiver<Completion>,
    clock: std::sync::Arc<dyn Clock>,
    interval_scale: f64,
    paused: bool,
}

impl Runtime {
    /// Starts one worker thread per collector.
    pub fn start(collectors: Vec<Box<dyn Collector>>, clock: std::sync::Arc<dyn Clock>) -> Self {
        let (done_tx, done_rx) = bounded::<Completion>(collectors.len().max(1));
        let now = clock.now();
        let workers = collectors
            .into_iter()
            .enumerate()
            .map(|(index, collector)| {
                let desc = collector.descriptor();
                let (requests, spawned) =
                    spawn_worker(index, collector, desc, done_tx.clone(), clock.clone());
                Worker::new(desc, requests, spawned.err(), now)
            })
            .collect();
        Runtime {
            workers,
            completions: done_rx,
            clock,
            interval_scale: 1.0,
            paused: false,
        }
    }

    /// Channel to select on in the event loop.
    pub fn completions(&self) -> &Receiver<Completion> {
        &self.completions
    }

    /// Emergency mode keeps only essential collectors (CPU, memory, PSI,
    /// processes). Switching is immediate and never waits for workers.
    pub fn set_emergency(&mut self, on: bool, graph: &mut SystemGraph) {
        let now = self.clock.now();
        for w in &mut self.workers {
            let enabled = !on || w.desc.essential;
            if enabled == w.enabled {
                continue;
            }
            w.enabled = enabled;
            if enabled {
                w.next_due = now;
                w.status.state = CollectorState::Pending;
                w.status.reason = None;
            } else {
                w.status.state = CollectorState::Disabled;
                w.status.reason = Some(Unavailable::Disabled);
            }
            graph.set_collector_status(w.desc.id, w.status.clone());
        }
    }

    /// Pauses all sampling (UI "freeze"); data stays as last seen. Resuming
    /// samples every collector that fell due meanwhile at once.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if !paused {
            let now = self.clock.now();
            for w in &mut self.workers {
                w.next_due = w.next_due.min(now);
            }
        }
    }

    /// Multiplies every collector interval (user-selected refresh rate).
    pub fn set_interval_scale(&mut self, scale: f64) {
        self.interval_scale = scale.clamp(0.25, 20.0);
    }

    /// Sends due requests and marks workers that stopped answering as
    /// blocked. Never blocks.
    pub fn dispatch(&mut self, graph: &mut SystemGraph) {
        let now = self.clock.now();
        let scale = self.interval_scale;
        for w in &mut self.workers {
            match w.in_flight {
                Some(sent) => w.still_busy(sent, now, scale, graph),
                None if w.enabled && !self.paused && now >= w.next_due => w.request(now, scale),
                None => {}
            }
        }
    }

    /// Applies one completion from a worker to `graph`.
    pub fn complete(&mut self, c: Completion, graph: &mut SystemGraph) {
        let now = self.clock.now();
        let scale = self.interval_scale;
        let w = &mut self.workers[c.index];
        w.in_flight = None;
        w.status.last_duration = Some(c.duration);
        w.effective_interval = stretched(w.desc.interval, c.duration);
        let patch = match c.result {
            Ok(sample) => {
                w.consecutive_failures = 0;
                w.status.samples += 1;
                w.status.last_success = Some(now);
                w.status.reason = None;
                w.status.state = if !w.enabled {
                    CollectorState::Disabled
                } else if sample.degraded.is_some() {
                    CollectorState::Degraded
                } else {
                    CollectorState::Available
                };
                w.status.detail = sample.degraded;
                Some(sample.patch)
            }
            Err(e) => {
                w.consecutive_failures += 1;
                w.status.failures += 1;
                let retry = retry_after(w.desc.interval, w.consecutive_failures, e.reason);
                w.status.state = CollectorState::Unavailable;
                w.status.reason = Some(e.reason);
                w.status.detail = Some(e.detail);
                w.next_due = now.plus(retry.mul_f64(scale.max(1.0)));
                None
            }
        };
        w.status.interval = w.interval(scale);
        if let Some(p) = patch {
            graph.apply(p);
        }
        graph.set_collector_status(w.desc.id, w.status.clone());
    }

    /// Time until the next scheduled action (dispatch or timeout check), at
    /// most a second.
    pub fn next_deadline(&self) -> Duration {
        let now = self.clock.now();
        self.workers
            .iter()
            .filter(|w| w.enabled && !self.paused)
            .map(|w| match w.in_flight {
                Some(sent) if w.status.state != CollectorState::Blocked => {
                    sent.plus(w.desc.timeout).saturating_since(now) + Duration::from_millis(1)
                }
                Some(_) => w.desc.interval.mul_f64(self.interval_scale),
                None => w.next_due.saturating_since(now),
            })
            .min()
            .unwrap_or(Duration::from_secs(1))
            .min(Duration::from_secs(1))
    }

    /// Requests a sample of every collector now and applies the answers
    /// that arrive before `limit`.
    fn round(&mut self, graph: &mut SystemGraph, limit: Instant) {
        let round_start = self.clock.now();
        for w in &mut self.workers {
            w.next_due = round_start;
        }
        self.dispatch(graph);
        while self
            .workers
            .iter()
            .any(|w| w.in_flight.is_some_and(|sent| sent >= round_start))
        {
            let left = limit.saturating_duration_since(Instant::now());
            match self.completions.recv_timeout(left) {
                Ok(c) => self.complete(c, graph),
                Err(_) => break,
            }
        }
    }
}

/// Builds a complete graph in one shot: two samples of every collector
/// separated by `window` so rates are real, bounded by `timeout` overall.
/// `between_rounds` runs between the baseline and the second round
/// (simulated machines advance their counters there). Collectors that do
/// not answer in time are reported as timed out; their threads are
/// abandoned (they cannot be interrupted) and die with the process.
pub fn snapshot(
    collectors: Vec<Box<dyn Collector>>,
    clock: std::sync::Arc<dyn Clock>,
    window: Duration,
    timeout: Duration,
    between_rounds: impl FnOnce(),
) -> SystemGraph {
    let mut rt = Runtime::start(collectors, clock);
    let mut graph = SystemGraph::default();
    for w in &rt.workers {
        graph.set_collector_status(w.desc.id, w.status.clone());
    }
    let start = Instant::now();
    // The baseline round may use half the budget, so one hung collector
    // cannot starve the second round of every other collector.
    rt.round(&mut graph, start + window.max(timeout / 2));
    between_rounds();
    std::thread::sleep((start + window).saturating_duration_since(Instant::now()));
    rt.round(&mut graph, start + timeout.max(window));
    for w in rt.workers.iter_mut().filter(|w| w.in_flight.is_some()) {
        w.block(format!(
            "did not finish within {:.1} s",
            timeout.as_secs_f64()
        ));
        graph.set_collector_status(w.desc.id, w.status.clone());
    }
    graph
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_collectors::{Isolation, Subscriptions};
    use rtop_core::CollectorId;
    use rtop_core::{EntityId, EntityKind, MonotonicClock, NodeUpdate, VirtualClock};
    use rtop_linux::memfs::Gate;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    const INTERVAL: Duration = Duration::from_millis(200);
    const TIMEOUT: Duration = Duration::from_millis(600);

    #[derive(Debug, Default)]
    struct Fake {
        id: &'static str,
        gate: Option<Arc<Gate>>,
        fail: Option<Unavailable>,
        degraded: bool,
        essential: bool,
        nice: i32,
        /// The nice value of the thread the last sample ran on.
        ran_at: Arc<std::sync::atomic::AtomicI32>,
        calls: Arc<AtomicU32>,
    }

    impl Collector for Fake {
        fn descriptor(&self) -> Descriptor {
            Descriptor {
                id: CollectorId(self.id),
                interval: INTERVAL,
                timeout: TIMEOUT,
                isolation: Isolation::MayBlock,
                essential: self.essential,
                nice: self.nice,
            }
        }
        fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.ran_at
                .store(rtop_linux::sys::thread_nice(), Ordering::SeqCst);
            if let Some(g) = &self.gate {
                g.wait();
            }
            if let Some(reason) = self.fail {
                return Err(CollectorError::new(reason, "boom"));
            }
            let mut p = ctx.patch(CollectorId(self.id));
            p.node(
                NodeUpdate::new(EntityKind::Host, EntityId::host())
                    .metric(self.id, rtop_core::Metric::u64(ctx.sequence)),
            );
            Ok(Sample {
                patch: p,
                degraded: self.degraded.then(|| "partial".to_owned()),
            })
        }
    }

    /// A runtime on a virtual clock, its graph, and its fakes' call counts
    /// and gates.
    struct Rig {
        rt: Runtime,
        graph: SystemGraph,
        clock: VirtualClock,
        calls: Vec<Arc<AtomicU32>>,
        gates: Vec<Option<Arc<Gate>>>,
    }

    impl Rig {
        fn new(fakes: Vec<Fake>) -> Rig {
            let clock = VirtualClock::new(Timestamp::from_millis(1_000));
            let calls = fakes.iter().map(|f| f.calls.clone()).collect();
            let gates = fakes.iter().map(|f| f.gate.clone()).collect();
            let collectors = fakes
                .into_iter()
                .map(|f| Box::new(f) as Box<dyn Collector>)
                .collect();
            Rig {
                rt: Runtime::start(collectors, Arc::new(clock.clone())),
                graph: SystemGraph::default(),
                clock,
                calls,
                gates,
            }
        }

        /// Dispatches, then applies the answer of every worker in flight
        /// that is not held at a gate.
        fn step(&mut self) {
            self.rt.dispatch(&mut self.graph);
            let answering = (0..self.rt.workers.len())
                .filter(|i| self.rt.workers[*i].in_flight.is_some() && self.gates[*i].is_none())
                .count();
            for _ in 0..answering {
                let c = self.rt.completions().recv_timeout(Duration::from_secs(5));
                self.rt
                    .complete(c.expect("worker answers"), &mut self.graph);
            }
        }

        /// Opens worker `i`'s gate and applies its answer.
        fn release(&mut self, i: usize) {
            self.gates[i].take().expect("held").open();
            let c = self.rt.completions().recv_timeout(Duration::from_secs(5));
            self.rt
                .complete(c.expect("worker answers"), &mut self.graph);
        }

        fn status(&self, id: &'static str) -> CollectorStatus {
            self.graph
                .collector_status(CollectorId(id))
                .unwrap()
                .clone()
        }

        fn calls(&self, i: usize) -> u32 {
            self.calls[i].load(Ordering::SeqCst)
        }
    }

    fn fake(id: &'static str) -> Fake {
        Fake {
            id,
            ..Fake::default()
        }
    }

    #[test]
    fn a_collector_is_sampled_exactly_when_due() {
        let mut r = Rig::new(vec![fake("a")]);
        r.step();
        assert_eq!(r.status("a").samples, 1);
        r.clock.advance(INTERVAL - Duration::from_nanos(1));
        r.step();
        assert_eq!(r.status("a").samples, 1, "not due yet");
        r.clock.advance(Duration::from_nanos(1));
        r.step();
        assert_eq!(r.status("a").samples, 2, "due at the deadline itself");
        assert_eq!(r.status("a").state, CollectorState::Available);
        assert_eq!(r.rt.next_deadline(), INTERVAL);
    }

    #[test]
    fn each_collector_runs_at_its_own_nice_value() {
        let background = Fake {
            nice: 5,
            ..fake("background")
        };
        let at = background.ran_at.clone();
        let mut r = Rig::new(vec![background]);
        r.step();
        assert_eq!(at.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn pausing_moves_no_deadline() {
        let slow = Fake {
            gate: Some(Gate::new()),
            ..fake("slow")
        };
        let mut r = Rig::new(vec![slow]);
        r.step();
        r.rt.set_paused(true);
        r.step();
        assert_eq!(r.rt.workers[0].status.missed_deadlines, 0);
        r.release(0);
    }

    #[test]
    fn pausing_suppresses_sampling_and_resuming_samples_at_once() {
        let mut r = Rig::new(vec![fake("a")]);
        r.step();
        r.rt.set_paused(true);
        r.clock.advance(INTERVAL * 3);
        r.step();
        assert_eq!(r.status("a").samples, 1);
        assert_eq!(
            r.rt.next_deadline(),
            Duration::from_secs(1),
            "nothing scheduled"
        );
        r.rt.set_paused(false);
        r.step();
        assert_eq!(r.status("a").samples, 2);
        // Resuming refreshes even what was not due yet.
        r.rt.set_paused(true);
        r.rt.set_paused(false);
        r.step();
        assert_eq!(r.status("a").samples, 3);
    }

    #[test]
    fn emergency_keeps_only_essential_collectors() {
        let core = Fake {
            essential: true,
            ..fake("core")
        };
        let mut r = Rig::new(vec![fake("extra"), core]);
        r.step();
        r.rt.set_emergency(true, &mut r.graph);
        let extra = r.status("extra");
        assert_eq!(extra.state, CollectorState::Disabled);
        assert_eq!(extra.reason, Some(Unavailable::Disabled));
        assert_eq!(r.status("core").state, CollectorState::Available);
        r.clock.advance(INTERVAL);
        r.step();
        assert_eq!((r.calls(0), r.calls(1)), (1, 2));
        // The disabled collector's missed deadline does not wake anyone.
        assert_eq!(r.rt.next_deadline(), INTERVAL);
        // Leaving it samples the re-enabled collector at once.
        r.rt.set_emergency(false, &mut r.graph);
        assert_eq!(r.status("extra").state, CollectorState::Pending);
        r.step();
        assert_eq!((r.calls(0), r.calls(1)), (2, 2));
        assert_eq!(r.status("extra").state, CollectorState::Available);
    }

    #[test]
    fn a_sample_finishing_after_its_collector_was_disabled_keeps_it_disabled() {
        let slow = Fake {
            gate: Some(Gate::new()),
            ..fake("slow")
        };
        let mut r = Rig::new(vec![slow]);
        r.step();
        r.rt.set_emergency(true, &mut r.graph);
        r.release(0);
        let s = r.status("slow");
        assert_eq!((s.state, s.samples), (CollectorState::Disabled, 1));
    }

    #[test]
    fn a_busy_collector_gets_no_second_request_and_is_blocked_once_timed_out() {
        let slow = Fake {
            gate: Some(Gate::new()),
            ..fake("slow")
        };
        let mut r = Rig::new(vec![slow]);
        r.step();
        r.clock.advance(INTERVAL);
        r.step();
        assert_eq!(r.rt.workers[0].status.missed_deadlines, 1);
        assert_eq!(
            r.rt.next_deadline(),
            TIMEOUT - INTERVAL + Duration::from_millis(1),
            "wakes for the timeout"
        );
        r.clock.advance(TIMEOUT - INTERVAL);
        r.step();
        assert_eq!(
            r.rt.workers[0].status.state,
            CollectorState::Pending,
            "not blocked at the timeout itself"
        );
        r.clock.advance(Duration::from_nanos(1));
        r.step();
        let s = r.status("slow");
        assert_eq!(s.state, CollectorState::Blocked);
        assert_eq!(s.reason, Some(Unavailable::TimedOut));
        assert_eq!(s.detail.as_deref(), Some("no answer for 0.6 s"));
        assert!(r.graph.is_stale(CollectorId("slow")));
        assert_eq!(
            r.rt.next_deadline(),
            INTERVAL,
            "blocked: check once an interval"
        );
        // Still one request, however long it takes.
        r.clock.advance(TIMEOUT * 10);
        r.step();
        assert_eq!(
            r.status("slow").detail.as_deref(),
            Some("no answer for 0.6 s")
        );
        assert!(r.rt.workers[0].status.missed_deadlines > 1);
        r.release(0);
        assert_eq!(r.calls(0), 1);
        assert_eq!(r.status("slow").state, CollectorState::Available);
    }

    #[test]
    fn failures_back_off_and_unusable_sources_wait_long() {
        let flaky = Fake {
            fail: Some(Unavailable::InvalidData),
            ..fake("flaky")
        };
        let absent = Fake {
            fail: Some(Unavailable::Unsupported),
            ..fake("absent")
        };
        let mut r = Rig::new(vec![flaky, absent]);
        r.step();
        let s = r.status("flaky");
        assert_eq!(s.state, CollectorState::Unavailable);
        assert_eq!(
            (s.reason, s.detail.as_deref()),
            (Some(Unavailable::InvalidData), Some("boom"))
        );
        // First retry after two intervals, then four.
        r.clock.advance(INTERVAL * 2 - Duration::from_nanos(1));
        r.step();
        assert_eq!(r.calls(0), 1);
        r.clock.advance(Duration::from_nanos(1));
        r.step();
        assert_eq!(r.calls(0), 2);
        r.clock.advance(INTERVAL * 4);
        r.step();
        assert_eq!((r.calls(0), r.status("flaky").failures), (3, 3));
        assert_eq!(r.calls(1), 1, "unsupported: retried after 30 s");
    }

    #[test]
    fn a_degraded_sample_is_published_and_says_why() {
        let mut r = Rig::new(vec![Fake {
            degraded: true,
            ..fake("part")
        }]);
        r.step();
        let s = r.status("part");
        assert_eq!(s.state, CollectorState::Degraded);
        assert_eq!(s.detail.as_deref(), Some("partial"));
        assert!(
            r.graph
                .node(&EntityId::host())
                .unwrap()
                .metrics
                .contains_key("part")
        );
    }

    #[test]
    fn the_refresh_rate_scales_intervals_within_bounds() {
        let mut r = Rig::new(vec![fake("a")]);
        r.rt.set_interval_scale(50.0);
        r.step();
        assert_eq!(r.status("a").interval, INTERVAL * 20);
        r.rt.set_interval_scale(0.1);
        r.clock.advance(INTERVAL * 20);
        r.step();
        assert_eq!(r.status("a").interval, INTERVAL / 4);
    }

    #[test]
    fn retries_and_stretching_follow_their_policies() {
        let s = Duration::from_secs(1);
        for reason in [
            Unavailable::Unsupported,
            Unavailable::PermissionDenied,
            Unavailable::NotMeasurable,
        ] {
            assert_eq!(retry_after(s, 1, reason), UNSUPPORTED_RETRY);
        }
        let transient = |n| retry_after(s, n, Unavailable::TimedOut);
        assert_eq!([transient(1), transient(3)], [s * 2, s * 8]);
        assert_eq!([transient(6), transient(50)], [MAX_BACKOFF, MAX_BACKOFF]);
        // Twice the time taken, between one and ten intervals.
        assert_eq!(stretched(s, Duration::ZERO), s);
        assert_eq!(stretched(s, s * 3 / 4), s * 3 / 2);
        assert_eq!(stretched(s, s * 100), s * MAX_STRETCH);
    }

    #[test]
    fn snapshot_is_bounded_by_timeout_and_reports_blocked() {
        let gate = Gate::new();
        let collectors: Vec<Box<dyn Collector>> = vec![
            Box::new(Fake {
                gate: Some(gate.clone()),
                ..fake("blocked")
            }),
            Box::new(fake("healthy")),
        ];
        let t = std::time::Instant::now();
        let g = snapshot(
            collectors,
            Arc::new(MonotonicClock::new()),
            Duration::from_millis(50),
            Duration::from_millis(300),
            || {},
        );
        assert!(t.elapsed() < Duration::from_secs(2));
        let blocked = g.collector_status(CollectorId("blocked")).unwrap();
        assert_eq!(blocked.state, CollectorState::Blocked);
        assert_eq!(
            blocked.detail.as_deref(),
            Some("did not finish within 0.3 s")
        );
        assert_eq!(
            g.collector_status(CollectorId("healthy")).unwrap().samples,
            2
        );
        gate.open();
    }

    #[test]
    fn snapshot_of_demo_machine_has_rates_over_the_window() {
        let m = rtop_collectors::demo::DemoMachine::new();
        let env = m.env(Subscriptions::all());
        let window = Duration::from_millis(200);
        let t = std::time::Instant::now();
        let g = snapshot(
            m.collectors(&env),
            Arc::new(MonotonicClock::new()),
            window,
            Duration::from_secs(5),
            || m.advance(1.0),
        );
        assert!(
            t.elapsed() >= window,
            "the second round waits out the window"
        );
        assert!(
            g.node(&EntityId::host())
                .unwrap()
                .f64("cpu_usage_percent")
                .is_some()
        );
    }
}
