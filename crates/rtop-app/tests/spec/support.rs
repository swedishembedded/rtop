// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for deterministic, replayable
// terminal user interfaces for its clients. If your team needs expertise in
// state-machine driven application design then you can procure our services
// by sending an email to info@swedishembedded.com.

//! A scripted session over a hand-built graph: exact control of every node,
//! edge and event the reducer sees, with the clock under the test's control.

#![allow(dead_code)] // every test crate uses its own part of the toolbox

use std::time::Duration;

use rtop_app::reducer::run;
use rtop_app::{
    AppState, Cmd, Effect, Event, Hit, Key, KeyCode, MouseAction, Panel, RowId, View, reduce,
};
use rtop_core::{
    CollectorId, EdgeKey, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric,
    NodeUpdate, ProcessIdentity, SystemGraph, Timestamp,
};

/// Start time shared by every test process; only the PID tells them apart.
const START_TICKS: u64 = 100;

pub fn pid_id(pid: u32) -> EntityId {
    ProcessIdentity {
        pid,
        start_time_ticks: START_TICKS,
    }
    .entity_id()
}

pub fn identity(pid: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time_ticks: START_TICKS,
    }
}

pub fn row(pid: u32) -> RowId {
    RowId::Node(pid_id(pid))
}

/// A process node with a name and a PID attribute.
pub fn process(pid: u32, name: &str) -> NodeUpdate {
    NodeUpdate::new(EntityKind::Process, pid_id(pid))
        .attr("pid", u64::from(pid))
        .text("name", name)
}

/// A process node ranked by CPU usage.
pub fn busy(pid: u32, name: &str, cpu: f64) -> NodeUpdate {
    process(pid, name).metric("cpu_usage_percent", Metric::f64(cpu))
}

pub fn node(kind: EntityKind, key: &str, name: &str) -> NodeUpdate {
    NodeUpdate::new(kind, EntityId::new(kind, key)).text("name", name)
}

pub fn edge(kind: EdgeKind, source: EntityId, target: EntityId) -> EdgeUpdate {
    EdgeUpdate::new(kind, source, target, Evidence::KernelConfirmed)
}

pub fn edge_row(kind: EdgeKind, source: EntityId, target: EntityId) -> RowId {
    RowId::Edge(EdgeKey {
        kind,
        source,
        target,
    })
}

pub struct Session {
    pub s: AppState,
    pub g: SystemGraph,
    pub fx: Vec<Effect>,
    pub now: Timestamp,
    sequence: u64,
}

impl Session {
    pub fn new() -> Self {
        Session {
            s: AppState::new(true),
            g: SystemGraph::default(),
            fx: Vec::new(),
            now: Timestamp::from_millis(1_000),
            sequence: 0,
        }
    }

    /// A session already showing `view`.
    pub fn in_view(view: View) -> Self {
        let mut t = Session::new();
        t.ev(Event::Key(Key::ch(view.key())));
        t
    }

    /// A session whose graph holds `nodes`, showing the processes view.
    pub fn with(nodes: Vec<NodeUpdate>) -> Self {
        let mut t = Session::new();
        t.patch(|p| p.nodes.extend(nodes));
        t.keys("1");
        t
    }

    /// Applies one patch to the graph and tells the reducer.
    pub fn patch(&mut self, build: impl FnOnce(&mut GraphPatch)) {
        self.sequence += 1;
        let mut p = GraphPatch::new(CollectorId("test"), self.sequence, self.now);
        build(&mut p);
        self.g.apply(p);
        self.ev(Event::GraphChanged);
    }

    pub fn advance(&mut self, by: Duration) {
        self.now = self.now.plus(by);
    }

    pub fn ev(&mut self, e: Event) {
        reduce(&mut self.s, &self.g, e, self.now, &mut self.fx);
    }

    pub fn keys(&mut self, ks: &str) {
        for c in ks.chars() {
            self.press(Key::ch(c));
        }
    }

    pub fn press(&mut self, k: Key) {
        self.ev(Event::Key(k));
    }

    pub fn code(&mut self, k: KeyCode) {
        self.press(Key::plain(k));
    }

    /// Types `:line` and runs it.
    pub fn command(&mut self, line: &str) {
        self.keys(":");
        self.keys(line);
        self.code(KeyCode::Enter);
    }

    pub fn mouse(&mut self, m: MouseAction) {
        self.ev(Event::Mouse(m));
    }

    pub fn click_row(&mut self, panel: Panel, row: RowId) {
        self.mouse(MouseAction::Click(Hit::Row { panel, row }));
    }

    pub fn run(&mut self, cmd: Cmd) {
        run(&mut self.s, &self.g, cmd, &mut self.fx);
    }

    /// Selects the row of `pid` in the focused table, as a click would.
    pub fn select(&mut self, pid: u32) {
        let panel = self.s.location.table().panel;
        self.click_row(panel, row(pid));
        assert_eq!(self.selected(), Some(row(pid)), "row of {pid} is visible");
    }

    pub fn selected(&self) -> Option<RowId> {
        self.s.location.table().selected.clone()
    }

    pub fn rows(&self) -> Vec<RowId> {
        self.s.focused_rows().ids.clone()
    }

    pub fn take_fx(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.fx)
    }

    /// PIDs and signal names of every signal effect so far.
    pub fn signals(&mut self) -> Vec<(Vec<u32>, &'static str)> {
        self.take_fx()
            .into_iter()
            .filter_map(|e| match e {
                Effect::Signal {
                    targets,
                    signal_name,
                    ..
                } => Some((
                    targets.iter().map(|t| t.identity.pid).collect(),
                    signal_name,
                )),
                _ => None,
            })
            .collect()
    }

    /// Text of the notice currently shown, if any.
    pub fn notice(&self) -> Option<(&str, bool)> {
        self.s.current_notice().map(|n| (n.text.as_str(), n.error))
    }
}
