// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The interactive event loop.
//!
//! One thread owns the application state and the graph. Everything slow or
//! blocking happens elsewhere: collectors on runtime workers, deep
//! inspection on an inspector thread, process signals on an action thread,
//! terminal output on a writer thread. The loop drains keyboard input before
//! telemetry and executes the effects of a key (e.g. a SIGKILL request)
//! before it renders anything.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, select};
use rtop_actions::{Outcome, ProcessController};
use rtop_app::state::Target;
use rtop_app::{AppState, Effect, Event, reduce};
use rtop_collectors::Subscriptions;
use rtop_collectors::inspect::{self, ProcessDetail};
use rtop_core::{Clock, MonotonicClock, ProcessIdentity, SystemGraph};
use rtop_linux::KernelFs;
use rtop_runtime::Runtime;
use rtop_tui::HitMap;
use rtop_tui::terminal::{Input, MouseTracker, Term, spawn_input};

pub struct Session {
    pub collectors: Vec<Box<dyn rtop_collectors::Collector>>,
    pub subscriptions: Arc<Subscriptions>,
    pub fs: Arc<dyn KernelFs>,
    pub clock_ticks: u64,
    pub controller: Box<dyn ProcessController>,
    pub actions_enabled: bool,
    pub mouse: bool,
    /// Simulated machine to advance in real time (demo mode).
    pub tick: Option<Box<dyn Fn() + Send>>,
}

type ActionRequest = (Vec<Target>, i32, &'static str);
type ActionResult = (Target, &'static str, Outcome);
type DetailResult = Result<Box<ProcessDetail>, (ProcessIdentity, String)>;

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

pub fn run(mut session: Session) -> std::io::Result<()> {
    // Interaction first: the event loop asks for the highest priority it is
    // allowed; refusal (no CAP_SYS_NICE / RLIMIT_NICE) is fine.
    rtop_linux::sys::set_thread_nice(-10);
    let clock: Arc<dyn Clock> = Arc::new(MonotonicClock::new());
    let mut rt = Runtime::start(std::mem::take(&mut session.collectors), clock.clone());
    let (action_tx, action_rx) = spawn_actions(session.controller);
    let (inspect_tx, inspect_rx) = spawn_inspector(session.fs.clone(), session.clock_ticks);
    let signal_rx = spawn_signals();
    let stop = Arc::new(AtomicBool::new(false));
    let mut term = Term::start(session.mouse)?;
    let input_rx = spawn_input(stop.clone());
    let (tick_tx, tick_rx) = bounded::<()>(1);
    if let Some(tick) = session.tick.take() {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(1));
                tick();
                let _ = tick_tx.try_send(());
            }
        });
    }

    let mut state = AppState::new(session.actions_enabled);
    let (w, h) = term.size();
    let mut graph = SystemGraph::default();
    let mut hits = HitMap::default();
    let mut mouse = MouseTracker::default();
    let mut effects = Vec::new();
    reduce(
        &mut state,
        &graph,
        Event::Resize {
            width: w,
            height: h,
        },
        clock.now(),
        &mut effects,
    );

    let mut last_frame = Instant::now() - FRAME;
    let mut graph_dirty = false;
    let mut urgent = true;
    // The live heap is flat (see tests/leak.rs), but glibc keeps freed
    // pages of its per-thread arenas, so resident memory would creep up to
    // the allocator's high-water mark. Return them periodically.
    let mut last_trim = Instant::now();

    let result = loop {
        rt.dispatch(&mut graph);
        // Keys before telemetry: drain pending input first (bounded).
        let mut events: Vec<Event> = Vec::new();
        for _ in 0..64 {
            match input_rx.try_recv() {
                Ok(i) => {
                    urgent = true;
                    events.extend(input_event(i, &mut term, &hits, &mut mouse));
                }
                Err(_) => break,
            }
        }
        if events.is_empty() {
            let since_frame = last_frame.elapsed();
            if refresh_due(graph_dirty, since_frame) {
                graph_dirty = false;
                reduce(
                    &mut state,
                    &graph,
                    Event::GraphChanged,
                    clock.now(),
                    &mut effects,
                );
            }
            if draw_due(state.dirty, urgent, since_frame, || term.ready()) {
                if let Err(e) = term.draw(|f| rtop_tui::render(f, &state, &graph, &mut hits)) {
                    break Err(e);
                }
                state.dirty = false;
                urgent = false;
                last_frame = Instant::now();
            }
            let waiting = graph_dirty || state.dirty;
            let timeout = sleep_for(rt.next_deadline(), waiting, last_frame.elapsed());
            select! {
                recv(input_rx) -> i => match i {
                    Ok(i) => {
                        urgent = true;
                        events.extend(input_event(i, &mut term, &hits, &mut mouse));
                    }
                    Err(_) => break Ok(()),
                },
                recv(rt.completions()) -> c => {
                    if let Ok(c) = c {
                        rt.complete(c, &mut graph);
                        // Coalesce whatever else finished meanwhile.
                        while let Ok(c) = rt.completions().try_recv() {
                            rt.complete(c, &mut graph);
                        }
                        graph_dirty = true;
                    }
                },
                recv(action_rx) -> r => if let Ok((target, signal_name, outcome)) = r {
                    urgent = true;
                    events.push(Event::ActionDone { target, signal_name, outcome });
                },
                recv(inspect_rx) -> d => if let Ok(d) = d {
                    events.push(Event::Detail(d));
                },
                recv(signal_rx) -> _ => break Ok(()),
                recv(tick_rx) -> _ => {},
                default(timeout) => events.push(Event::Tick),
            }
        }
        if last_trim.elapsed() >= Duration::from_secs(60) {
            last_trim = Instant::now();
            release_free_memory();
        }
        let mut quit = false;
        let mut fatal = None;
        for ev in events {
            reduce(&mut state, &graph, ev, clock.now(), &mut effects);
            for fx in effects.drain(..) {
                match fx {
                    Effect::Signal {
                        targets,
                        signal,
                        signal_name,
                    } => {
                        if action_tx.try_send((targets, signal, signal_name)).is_err() {
                            state.notice(
                                "Too many pending actions; wait for earlier ones to finish",
                                true,
                            );
                        }
                    }
                    Effect::Inspect(Some(id)) => {
                        let _ = inspect_tx.try_send(id);
                    }
                    Effect::Inspect(None) => {}
                    Effect::Subscribe {
                        process_io,
                        socket_owners,
                        gpu_clients,
                    } => {
                        session
                            .subscriptions
                            .process_io
                            .store(process_io, Ordering::Relaxed);
                        session
                            .subscriptions
                            .socket_ownership
                            .store(socket_owners, Ordering::Relaxed);
                        session
                            .subscriptions
                            .gpu_clients
                            .store(gpu_clients, Ordering::Relaxed);
                    }
                    Effect::Emergency(on) => rt.set_emergency(on, &mut graph),
                    Effect::Pause(p) => rt.set_paused(p),
                    Effect::IntervalScale(s) => rt.set_interval_scale(s),
                    Effect::Copy(text) => term.copy(&text),
                    Effect::SuspendSelf => match term.suspend() {
                        Ok(()) => state.dirty = true,
                        Err(e) => fatal = Some(e),
                    },
                    Effect::Quit => quit = true,
                }
            }
        }
        if let Some(e) = fatal {
            break Err(e);
        }
        if quit {
            break Ok(());
        }
    };
    stop.store(true, Ordering::Relaxed);
    drop(term);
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

fn input_event(
    i: Input,
    term: &mut Term,
    hits: &HitMap,
    mouse: &mut MouseTracker,
) -> Option<Event> {
    match i {
        Input::Key(k) => Some(Event::Key(k)),
        Input::Mouse(m) => mouse.translate(m, hits, Instant::now()).map(Event::Mouse),
        Input::Resize(w, h) => {
            let _ = term.resized();
            Some(Event::Resize {
                width: w,
                height: h,
            })
        }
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
}
