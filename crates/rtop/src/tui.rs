// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The interactive event loop.
//!
//! One thread owns the application state and the graph. Everything slow or
//! blocking happens elsewhere: collectors on runtime workers, deep
//! inspection on an inspector thread, process signals on an action thread,
//! container actions on a thread of their own (a slow daemon never delays a
//! signal), terminal output on a writer thread. The loop drains keyboard input before
//! telemetry and executes the effects of a key (e.g. a SIGKILL request)
//! before it renders anything.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, select};
use rtop_actions::{
    CleanupTarget, Outcome, ProcessController, WorkloadAction, WorkloadController, WorkloadTarget,
};
use rtop_actions::{ComposeController, ComposeProject};
use rtop_app::state::Target;
use rtop_app::{AppState, Effect, Event, reduce};
use rtop_collectors::Subscriptions;
use rtop_collectors::inspect::{self, ProcessDetail};
use rtop_core::{Clock, ContainerIdentity, MonotonicClock, ProcessIdentity, SystemGraph};
use rtop_linux::KernelFs;
use rtop_linux::docker::{ComposeAction, ContainerId, DockerRead, Endpoint, LogLine, exec_shell};
use rtop_runtime::Runtime;
use rtop_tui::HitMap;
use rtop_tui::terminal::{Input, MouseTracker, Term, spawn_held_input};

pub struct Session {
    pub collectors: Vec<Box<dyn rtop_collectors::Collector>>,
    pub subscriptions: Arc<Subscriptions>,
    pub fs: Arc<dyn KernelFs>,
    pub clock_ticks: u64,
    pub controller: Box<dyn ProcessController>,
    pub actions_enabled: bool,
    /// Container actions, and whether the operator asked for them.
    pub workloads: Box<dyn WorkloadController>,
    pub manage_containers: bool,
    /// The Docker daemon whose container logs are read, if any.
    pub docker: Option<Arc<dyn DockerRead>>,
    /// Where shells in containers are opened: only on the live system with
    /// --manage-containers.
    pub shell: Option<Endpoint>,
    /// Compose projects whose files the operator named, and who runs them.
    pub compose: (Vec<ComposeProject>, Box<dyn ComposeController>),
    pub mouse: bool,
    /// Simulated machine to advance in real time (demo mode).
    pub tick: Option<Box<dyn Fn() + Send>>,
}

type ActionRequest = (Vec<Target>, i32, &'static str);
type ActionResult = (Target, &'static str, Outcome);
type DetailResult = Result<Box<ProcessDetail>, (ProcessIdentity, String)>;
/// What the workload thread is asked to do.
enum WorkloadRequest {
    Act(Vec<WorkloadTarget>, WorkloadAction),
    Remove(Vec<CleanupTarget>),
}

/// Carries out container actions one at a time on a thread of their own.
fn spawn_workloads(
    controller: Box<dyn WorkloadController>,
) -> (Sender<WorkloadRequest>, Receiver<Event>) {
    let (tx, rx) = bounded::<WorkloadRequest>(16);
    let (done_tx, done_rx) = bounded::<Event>(64);
    let _ = std::thread::Builder::new()
        .name("rtop-workloads".into())
        .spawn(move || {
            for request in rx {
                let done: Vec<Event> = match request {
                    WorkloadRequest::Act(targets, action) => targets
                        .into_iter()
                        .map(|target| {
                            let outcome = controller.act(&target, action);
                            Event::WorkloadDone {
                                target,
                                action,
                                outcome,
                            }
                        })
                        .collect(),
                    WorkloadRequest::Remove(targets) => targets
                        .into_iter()
                        .map(|target| {
                            let outcome = controller.remove_unused(&target);
                            Event::CleanupDone { target, outcome }
                        })
                        .collect(),
                };
                for d in done {
                    if done_tx.send(d).is_err() {
                        return;
                    }
                }
            }
        });
    (tx, done_rx)
}

fn spawn_actions(
    controller: Box<dyn ProcessController>,
) -> (Sender<ActionRequest>, Receiver<ActionResult>) {
    let (tx, rx) = bounded::<ActionRequest>(64);
    let (done_tx, done_rx) = bounded::<ActionResult>(256);
    let _ = std::thread::Builder::new()
        .name("rtop-actions".into())
        .spawn(move || {
            rtop_linux::sys::set_thread_nice(-5);
            for (targets, signal, name) in rx {
                for t in targets {
                    let outcome = controller.signal(t.identity, signal);
                    if done_tx.send((t, name, outcome)).is_err() {
                        return;
                    }
                }
            }
        });
    (tx, done_rx)
}

/// Runs Compose operations one at a time on a thread of their own: a long
/// build or pull never delays container actions.
fn spawn_compose(
    controller: Box<dyn ComposeController>,
) -> (Sender<(ComposeProject, ComposeAction)>, Receiver<Event>) {
    let (tx, rx) = bounded::<(ComposeProject, ComposeAction)>(1);
    let (done_tx, done_rx) = bounded::<Event>(4);
    let _ = std::thread::Builder::new()
        .name("rtop-compose".into())
        .spawn(move || {
            for (project, action) in rx {
                let outcome = controller.run(&project, action);
                let done = Event::ComposeDone {
                    project: project.name,
                    action,
                    outcome,
                };
                if done_tx.send(done).is_err() {
                    return;
                }
            }
        });
    (tx, done_rx)
}

type LogResult = (ContainerIdentity, Result<Vec<LogLine>, String>);

/// Reads the followed container's recent log every two seconds, on a thread
/// of its own, until told to follow another or none.
fn spawn_logs(
    docker: Option<Arc<dyn DockerRead>>,
) -> (Sender<Option<ContainerIdentity>>, Receiver<LogResult>) {
    let (tx, rx) = bounded::<Option<ContainerIdentity>>(4);
    let (done_tx, done_rx) = bounded::<LogResult>(2);
    let _ = std::thread::Builder::new()
        .name("rtop-logs".into())
        .spawn(move || {
            rtop_linux::sys::set_thread_nice(5);
            let mut followed: Option<ContainerIdentity> = None;
            loop {
                let wait = if followed.is_some() {
                    Duration::from_secs(2)
                } else {
                    Duration::from_secs(3600)
                };
                match rx.recv_timeout(wait) {
                    Ok(next) => followed = next,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                }
                let Some(c) = followed.clone() else { continue };
                let lines = match &docker {
                    Some(d) => rtop_collectors::docker::logs::logs(d.as_ref(), &c),
                    None => Err("no Docker daemon to read logs from".into()),
                };
                // A full channel means the loop has not taken the last lines yet.
                let _ = done_tx.try_send((c, lines));
            }
        });
    (tx, done_rx)
}

fn spawn_inspector(
    fs: Arc<dyn KernelFs>,
    ticks: u64,
) -> (Sender<ProcessIdentity>, Receiver<DetailResult>) {
    let (tx, rx) = bounded::<ProcessIdentity>(1);
    let (done_tx, done_rx) = bounded::<DetailResult>(4);
    let _ = std::thread::Builder::new()
        .name("rtop-inspect".into())
        .spawn(move || {
            rtop_linux::sys::set_thread_nice(5);
            for id in rx {
                let r = inspect::inspect(fs.as_ref(), id, ticks)
                    .map(Box::new)
                    .map_err(|e| (id, e.to_string()));
                if done_tx.send(r).is_err() {
                    return;
                }
            }
        });
    (tx, done_rx)
}

fn spawn_signals() -> Receiver<i32> {
    let (tx, rx) = bounded::<i32>(4);
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ]) {
        let _ = std::thread::Builder::new()
            .name("rtop-signals".into())
            .spawn(move || {
                for s in signals.forever() {
                    let _ = tx.try_send(s);
                }
            });
    }
    rx
}

/// Telemetry changes are coalesced into at most one view refresh and frame
/// per FRAME (collectors sample at most once a second); input is drawn at
/// once.
const FRAME: Duration = Duration::from_millis(500);

/// Whether a changed graph is turned into the view now.
fn refresh_due(graph_dirty: bool, since_frame: Duration) -> bool {
    graph_dirty && since_frame >= FRAME
}

/// Whether a changed view is drawn now: at once for input, else once a
/// frame, and only when the terminal takes output (asked last).
fn draw_due(
    dirty: bool,
    urgent: bool,
    since_frame: Duration,
    ready: impl FnOnce() -> bool,
) -> bool {
    dirty && (urgent || since_frame >= FRAME) && ready()
}

/// How long the loop may sleep: until the runtime's next deadline (5 ms to
/// a second), and while something waits to be shown, no later than the
/// next frame.
fn sleep_for(deadline: Duration, waiting: bool, since_frame: Duration) -> Duration {
    let min = Duration::from_millis(5);
    let timeout = deadline.clamp(min, Duration::from_secs(1));
    match waiting {
        true => timeout.min(FRAME.saturating_sub(since_frame).max(min)),
        false => timeout,
    }
}

/// Where the loop's events come from besides the runtime.
struct Inbox {
    input: Receiver<Input>,
    actions: Receiver<ActionResult>,
    workloads: Receiver<Event>,
    logs: Receiver<LogResult>,
    compose: Receiver<Event>,
    details: Receiver<DetailResult>,
    signals: Receiver<i32>,
    /// The demo machine advanced; the next sample shows it.
    ticks: Receiver<()>,
}

/// What the event loop owns.
struct Loop {
    /// First, so that the terminal is restored before anything else stops.
    term: Term,
    state: AppState,
    graph: SystemGraph,
    rt: Runtime,
    clock: Arc<dyn Clock>,
    hits: HitMap,
    mouse: MouseTracker,
    effects: Vec<Effect>,
    actions: Sender<ActionRequest>,
    workloads: Sender<WorkloadRequest>,
    follow: Sender<Option<ContainerIdentity>>,
    compose: Sender<(ComposeProject, ComposeAction)>,
    projects: Vec<ComposeProject>,
    /// Set while a shell has the terminal: the input thread reads nothing.
    held: Arc<AtomicBool>,
    shell: Option<Endpoint>,
    inspect: Sender<ProcessIdentity>,
    subscriptions: Arc<Subscriptions>,
    last_frame: Instant,
    graph_dirty: bool,
    /// Input arrived since the last frame: draw without waiting for one.
    urgent: bool,
}

impl Loop {
    fn input(&mut self, i: Input, events: &mut Vec<Event>) {
        self.urgent = true;
        events.extend(match i {
            Input::Key(k) => Some(Event::Key(k)),
            Input::Mouse(m) => self
                .mouse
                .translate(m, &self.hits, Instant::now())
                .map(Event::Mouse),
            Input::Resize(width, height) => {
                let _ = self.term.resized();
                Some(Event::Resize { width, height })
            }
        });
    }

    /// Keys before telemetry: pending input, at most a batch of it.
    fn drain_input(&mut self, inbox: &Inbox) -> Vec<Event> {
        let mut events = Vec::new();
        for i in inbox.input.try_iter().take(64) {
            self.input(i, &mut events);
        }
        events
    }

    /// Turns a changed graph into the view and draws a changed view when
    /// they are due.
    fn show(&mut self) -> std::io::Result<()> {
        let since_frame = self.last_frame.elapsed();
        if refresh_due(self.graph_dirty, since_frame) {
            self.graph_dirty = false;
            self.reduce(Event::GraphChanged);
        }
        if draw_due(self.state.dirty, self.urgent, since_frame, || {
            self.term.ready()
        }) {
            let (state, graph, hits) = (&self.state, &self.graph, &mut self.hits);
            self.term
                .draw(|f| rtop_tui::render(f, state, graph, hits))?;
            self.state.dirty = false;
            self.urgent = false;
            self.last_frame = Instant::now();
        }
        Ok(())
    }

    /// Waits for the next event, the next deadline or the next frame.
    /// `Some` ends the loop.
    fn wait(&mut self, inbox: &Inbox, events: &mut Vec<Event>) -> Option<std::io::Result<()>> {
        let waiting = self.graph_dirty || self.state.dirty;
        let timeout = sleep_for(self.rt.next_deadline(), waiting, self.last_frame.elapsed());
        select! {
            recv(inbox.input) -> i => match i {
                Ok(i) => self.input(i, events),
                Err(_) => return Some(Ok(())),
            },
            recv(self.rt.completions()) -> c => if let Ok(c) = c {
                self.rt.complete(c, &mut self.graph);
                // Coalesce whatever else finished meanwhile.
                while let Ok(c) = self.rt.completions().try_recv() {
                    self.rt.complete(c, &mut self.graph);
                }
                self.graph_dirty = true;
            },
            recv(inbox.actions) -> r => if let Ok((target, signal_name, outcome)) = r {
                self.urgent = true;
                events.push(Event::ActionDone { target, signal_name, outcome });
            },
            recv(inbox.workloads) -> r => if let Ok(done) = r {
                self.urgent = true;
                events.push(done);
            },
            recv(inbox.compose) -> r => if let Ok(done) = r {
                self.urgent = true;
                events.push(done);
            },
            recv(inbox.logs) -> r => if let Ok((container, lines)) = r {
                events.push(Event::Logs { container, lines });
            },
            recv(inbox.details) -> d => if let Ok(d) = d {
                events.push(Event::Detail(d));
            },
            recv(inbox.signals) -> _ => return Some(Ok(())),
            recv(inbox.ticks) -> _ => {},
            default(timeout) => events.push(Event::Tick),
        }
        None
    }

    /// Reduces an event; its effects wait in `effects` until performed.
    fn reduce(&mut self, ev: Event) {
        let now = self.clock.now();
        reduce(&mut self.state, &self.graph, ev, now, &mut self.effects);
    }

    /// Reduces every event and performs its effects. A failure ends the
    /// loop over a request to quit; either waits until all are performed.
    fn handle(&mut self, events: Vec<Event>) -> Option<std::io::Result<()>> {
        let mut end = None;
        for ev in events {
            self.reduce(ev);
            let mut fx = std::mem::take(&mut self.effects);
            for f in fx.drain(..) {
                match self.perform(f) {
                    Err(e) => end = Some(Err(e)),
                    Ok(true) if end.is_none() => end = Some(Ok(())),
                    Ok(_) => {}
                }
            }
            self.effects = fx;
        }
        end
    }

    /// Queues work for the workload thread, saying so when it is behind.
    fn workload(&mut self, request: WorkloadRequest) {
        if self.workloads.try_send(request).is_err() {
            self.state.notice(
                "Too many pending container actions; wait for earlier ones to finish",
                true,
            );
        }
    }

    /// Hands the terminal to a shell in `t` until it exits.
    /// Hands a Compose operation to its thread, unless one is running.
    fn compose(&mut self, project: &str, action: ComposeAction) {
        let found = self.projects.iter().find(|p| p.name == project).cloned();
        match found.map(|p| self.compose.try_send((p, action))) {
            Some(Ok(())) => {}
            Some(Err(_)) => self
                .state
                .notice("A Compose operation is still running", true),
            None => self
                .state
                .notice(format!("No --compose-file names {project}"), true),
        }
    }

    fn shell(&mut self, t: &WorkloadTarget) -> std::io::Result<()> {
        let id = ContainerId::new(t.container.native_id());
        let (Some(endpoint), Some(id)) = (self.shell.clone(), id) else {
            self.state.notice(
                "Shells are opened only in this host's Docker containers",
                true,
            );
            return Ok(());
        };
        self.held.store(true, Ordering::Relaxed);
        // The input thread notices the hold within its poll interval.
        std::thread::sleep(Duration::from_millis(150));
        let status = self.term.hand_over(|| exec_shell(&endpoint, &id));
        self.held.store(false, Ordering::Relaxed);
        let text = match status? {
            Ok(s) => format!("Shell in {} ended ({s})", t.name),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                "No shell: the docker command is not installed".to_owned()
            }
            Err(e) => format!("No shell: {e}"),
        };
        self.state.notice(text, false);
        self.state.dirty = true;
        self.urgent = true;
        Ok(())
    }

    /// Performs one effect; `true` asks to quit.
    fn perform(&mut self, fx: Effect) -> std::io::Result<bool> {
        match fx {
            Effect::Signal {
                targets,
                signal,
                signal_name,
            } => {
                if self
                    .actions
                    .try_send((targets, signal, signal_name))
                    .is_err()
                {
                    self.state.notice(
                        "Too many pending actions; wait for earlier ones to finish",
                        true,
                    );
                }
            }
            Effect::Cleanup(targets) => self.workload(WorkloadRequest::Remove(targets)),
            Effect::Workload { targets, action } => {
                self.workload(WorkloadRequest::Act(targets, action))
            }
            Effect::Shell(t) => self.shell(&t)?,
            Effect::Compose { project, action } => self.compose(&project, action),
            Effect::FollowLogs(c) => {
                let _ = self.follow.try_send(c);
            }
            Effect::Inspect(Some(id)) => {
                let _ = self.inspect.try_send(id);
            }
            Effect::Inspect(None) => {}
            Effect::Subscribe {
                process_io,
                socket_owners,
                gpu_clients,
            } => {
                let s = &self.subscriptions;
                s.process_io.store(process_io, Ordering::Relaxed);
                s.socket_ownership.store(socket_owners, Ordering::Relaxed);
                s.gpu_clients.store(gpu_clients, Ordering::Relaxed);
            }
            Effect::Emergency(on) => self.rt.set_emergency(on, &mut self.graph),
            Effect::Pause(p) => self.rt.set_paused(p),
            Effect::IntervalScale(s) => self.rt.set_interval_scale(s),
            Effect::Copy(text) => self.term.copy(&text),
            Effect::SuspendSelf => {
                self.term.suspend()?;
                self.state.dirty = true;
            }
            Effect::Quit => return Ok(true),
        }
        Ok(false)
    }
}

/// Advances the demo machine once a second until `stop`.
fn spawn_ticks(tick: Box<dyn Fn() + Send>, stop: Arc<AtomicBool>) -> Receiver<()> {
    let (tx, rx) = bounded::<()>(1);
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
            tick();
            let _ = tx.try_send(());
        }
    });
    rx
}

pub fn run(mut session: Session) -> std::io::Result<()> {
    // Interaction first: the event loop asks for the highest priority it is
    // allowed; refusal (no CAP_SYS_NICE / RLIMIT_NICE) is fine.
    rtop_linux::sys::set_thread_nice(-10);
    let clock: Arc<dyn Clock> = Arc::new(MonotonicClock::new());
    let rt = Runtime::start(std::mem::take(&mut session.collectors), clock.clone());
    let (actions, action_rx) = spawn_actions(session.controller);
    let (workloads, workload_rx) = spawn_workloads(session.workloads);
    let (follow, logs) = spawn_logs(session.docker);
    let (projects, compose_controller) = session.compose;
    let (compose, compose_done) = spawn_compose(compose_controller);
    let (inspect, details) = spawn_inspector(session.fs.clone(), session.clock_ticks);
    let signals = spawn_signals();
    let stop = Arc::new(AtomicBool::new(false));
    let term = Term::start(session.mouse)?;
    let held = Arc::new(AtomicBool::new(false));
    let inbox = Inbox {
        signals,
        input: spawn_held_input(stop.clone(), held.clone()),
        actions: action_rx,
        workloads: workload_rx,
        logs,
        compose: compose_done,
        details,
        ticks: match session.tick.take() {
            Some(tick) => spawn_ticks(tick, stop.clone()),
            None => crossbeam_channel::never(),
        },
    };
    let (width, height) = term.size();
    let mut l = Loop {
        state: AppState {
            manage_containers: session.manage_containers,
            trusted_compose: projects.iter().map(|p| p.name.clone()).collect(),
            ..AppState::new(session.actions_enabled)
        },
        graph: SystemGraph::default(),
        rt,
        term,
        clock,
        hits: HitMap::default(),
        mouse: MouseTracker::default(),
        effects: Vec::new(),
        actions,
        workloads,
        follow,
        compose,
        projects: projects.clone(),
        held,
        shell: session.shell,
        inspect,
        subscriptions: session.subscriptions,
        last_frame: Instant::now() - FRAME,
        graph_dirty: false,
        urgent: true,
    };
    l.reduce(Event::Resize { width, height });
    // The live heap is flat (see tests/leak.rs), but glibc keeps freed
    // pages of its per-thread arenas, so resident memory would creep up to
    // the allocator's high-water mark. Return them periodically.
    let mut last_trim = Instant::now();

    let result = loop {
        l.rt.dispatch(&mut l.graph);
        let mut events = l.drain_input(&inbox);
        if events.is_empty() {
            if let Err(e) = l.show() {
                break Err(e);
            }
            if let Some(end) = l.wait(&inbox, &mut events) {
                break end;
            }
        }
        if last_trim.elapsed() >= Duration::from_secs(60) {
            last_trim = Instant::now();
            release_free_memory();
        }
        if let Some(end) = l.handle(events) {
            break end;
        }
    };
    stop.store(true, Ordering::Relaxed);
    drop(l);
    result
}

/// Returns free heap pages to the operating system (glibc only).
fn release_free_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim has no preconditions.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_changed_graph_is_shown_at_most_once_a_frame() {
        assert!(refresh_due(true, FRAME));
        assert!(!refresh_due(true, FRAME - MS));
        assert!(!refresh_due(false, FRAME * 2));
    }

    #[test]
    fn a_view_is_drawn_for_input_at_once_else_once_a_frame_when_the_terminal_is_ready() {
        let yes = || true;
        assert!(draw_due(true, true, Duration::ZERO, yes));
        assert!(draw_due(true, false, FRAME, yes));
        assert!(!draw_due(true, false, FRAME - MS, yes));
        assert!(!draw_due(false, true, FRAME, yes));
        assert!(!draw_due(true, true, FRAME, || false));
        // The terminal is asked only when there is something to draw.
        assert!(!draw_due(false, true, FRAME, || panic!("asked")));
    }

    #[test]
    fn the_loop_sleeps_to_the_next_deadline_or_frame_within_bounds() {
        assert_eq!(sleep_for(Duration::ZERO, false, Duration::ZERO), MS * 5);
        assert_eq!(
            sleep_for(Duration::from_secs(9), false, Duration::ZERO),
            Duration::from_secs(1)
        );
        assert_eq!(sleep_for(MS * 300, false, Duration::ZERO), MS * 300);
        // Something to show: no later than the next frame, at least 5 ms.
        assert_eq!(sleep_for(MS * 300, true, FRAME - MS * 100), MS * 100);
        assert_eq!(sleep_for(MS * 300, true, FRAME * 3), MS * 5);
        assert_eq!(sleep_for(MS * 50, true, Duration::ZERO), MS * 50);
    }

    /// Polls `condition` until it holds, for at most ten seconds.
    fn eventually(mut condition: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if condition() {
                return true;
            }
            std::thread::sleep(MS * 5);
        }
        false
    }

    fn target(pid: u32) -> Target {
        Target {
            identity: ProcessIdentity {
                pid,
                start_time_ticks: 1,
            },
            name: format!("p{pid}"),
        }
    }

    #[derive(Debug)]
    struct Delivering;

    impl ProcessController for Delivering {
        fn signal(&self, _: ProcessIdentity, _: i32) -> Outcome {
            Outcome::Delivered
        }
    }

    #[test]
    fn every_target_of_a_request_is_signalled_and_reported() {
        let (requests, results) = spawn_actions(Box::new(Delivering));
        requests
            .send((vec![target(7), target(8)], libc::SIGTERM, "SIGTERM"))
            .unwrap();
        let wait = Duration::from_secs(10);
        for pid in [7, 8] {
            let (t, name, outcome) = results.recv_timeout(wait).unwrap();
            assert_eq!((t.identity.pid, name), (pid, "SIGTERM"));
            assert_eq!(outcome, Outcome::Delivered);
        }
    }

    #[test]
    fn the_action_worker_ends_when_nobody_collects_its_results() {
        let (requests, results) = spawn_actions(Box::new(Delivering));
        drop(results);
        requests
            .send((vec![target(7)], libc::SIGTERM, "SIGTERM"))
            .unwrap();
        // The worker has gone once its request queue has no receiver.
        assert!(eventually(|| requests
            .try_send((Vec::new(), 0, ""))
            .is_err_and(|e| e.is_disconnected())));
    }

    #[test]
    fn the_inspector_reports_failures_and_ends_when_nobody_collects_results() {
        let fs = rtop_collectors::demo::DemoMachine::new().fs();
        let (requests, results) = spawn_inspector(fs.clone(), 100);
        let missing = ProcessIdentity {
            pid: u32::MAX,
            start_time_ticks: 1,
        };
        requests.send(missing).unwrap();
        let failed = results.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(failed, Err((id, _)) if id == missing));

        drop(results);
        let _ = requests.send(missing);
        assert!(eventually(|| requests
            .try_send(missing)
            .is_err_and(|e| e.is_disconnected())));
    }

    #[test]
    fn the_demo_clock_stops_ticking_once_asked_to_stop() {
        let stopped = Arc::new(AtomicBool::new(true));
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = ticks.clone();
        let rx = spawn_ticks(
            Box::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }),
            stopped,
        );
        // The thread ends at once, dropping its sender, without a tick.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        assert_eq!(ticks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_demo_clock_ticks_once_a_second_until_stopped() {
        let stop = Arc::new(AtomicBool::new(false));
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = ticks.clone();
        let rx = spawn_ticks(
            Box::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }),
            stop.clone(),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(()));
        assert!(ticks.load(Ordering::Relaxed) >= 1);
        stop.store(true, Ordering::Relaxed);
        // The tick in flight completes; then the thread ends.
        assert!(eventually(|| rx
            .try_recv()
            .is_err_and(|e| e.is_disconnected())));
    }
}
