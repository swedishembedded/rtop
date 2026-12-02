// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for proving what a terminal
// interface really shows its users for its clients. If your team needs
// expertise in terminal user interface verification then you can procure
// our services by sending an email to info@swedishembedded.com.

//! Shared helpers of the rendering tests: a frame drawn headlessly and read
//! back as text, styles and clickable regions, graphs built from invented
//! machines, and the invented demo machine.

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use rtop_app::input::{Key, KeyCode};
use rtop_app::{AppState, Event, reduce};
use rtop_collectors::demo::DemoMachine;
use rtop_collectors::{Collector, SampleContext, Subscriptions};
use rtop_core::{
    CollectorId, CollectorState, CollectorStatus, EntityId, EntityKind, GraphPatch, Metric,
    NodeUpdate, SystemGraph, Timestamp, Unavailable,
};
use rtop_tui::HitMap;

/// One drawn frame.
pub struct Shot {
    pub buf: Buffer,
    pub hits: HitMap,
    pub width: u16,
    pub height: u16,
}

pub fn draw(s: &AppState, g: &SystemGraph, width: u16, height: u16) -> Shot {
    let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut hits = HitMap::default();
    t.draw(|f| rtop_tui::render(f, s, g, &mut hits)).unwrap();
    Shot {
        buf: t.backend().buffer().clone(),
        hits,
        width,
        height,
    }
}

/// A frame drawn by `f` instead of the whole screen.
pub fn draw_with(
    width: u16,
    height: u16,
    f: impl FnOnce(&mut ratatui::Frame, &mut HitMap),
) -> Shot {
    let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut hits = HitMap::default();
    t.draw(|fr| f(fr, &mut hits)).unwrap();
    Shot {
        buf: t.backend().buffer().clone(),
        hits,
        width,
        height,
    }
}

impl Shot {
    /// The text of row `y`, one symbol per cell.
    pub fn line(&self, y: u16) -> String {
        (0..self.width).map(|x| self.buf[(x, y)].symbol()).collect()
    }

    pub fn lines(&self) -> Vec<String> {
        (0..self.height).map(|y| self.line(y)).collect()
    }

    pub fn text(&self) -> String {
        self.lines().join("\n")
    }

    /// Cell position of the first occurrence of `needle` on any row.
    pub fn find(&self, needle: &str) -> Option<(u16, u16)> {
        (0..self.height).find_map(|y| self.find_in_row(needle, y).map(|x| (x, y)))
    }

    pub fn find_in_row(&self, needle: &str, y: u16) -> Option<u16> {
        let mut text = String::new();
        let mut starts = Vec::new();
        for x in 0..self.width {
            starts.push((text.len(), x));
            text.push_str(self.buf[(x, y)].symbol());
        }
        let at = text.find(needle)?;
        starts.iter().find(|(o, _)| *o == at).map(|(_, x)| *x)
    }

    #[track_caller]
    pub fn at(&self, needle: &str) -> (u16, u16) {
        self.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{}", self.text()))
    }

    pub fn style(&self, x: u16, y: u16) -> Style {
        self.buf[(x, y)].style()
    }

    pub fn fg(&self, x: u16, y: u16) -> Color {
        self.buf[(x, y)].fg
    }

    pub fn bg(&self, x: u16, y: u16) -> Color {
        self.buf[(x, y)].bg
    }

    pub fn modifier(&self, x: u16, y: u16) -> Modifier {
        self.buf[(x, y)].modifier
    }

    /// The style of the first cell of `needle`.
    #[track_caller]
    pub fn style_of(&self, needle: &str) -> Style {
        let (x, y) = self.at(needle);
        self.style(x, y)
    }

    #[track_caller]
    pub fn fg_of(&self, needle: &str) -> Color {
        let (x, y) = self.at(needle);
        self.fg(x, y)
    }

    #[track_caller]
    pub fn has(&self, needle: &str) -> bool {
        self.text().contains(needle)
    }
}

pub fn id(kind: EntityKind, key: &str) -> EntityId {
    EntityId::new(kind, key)
}

/// A collector name of the invented machines below.
pub const SRC: CollectorId = CollectorId("test");
/// A second collector, whose data the tests age.
pub const OLD: CollectorId = CollectorId("old");

/// Graphs assembled patch by patch.
pub struct Build {
    pub g: SystemGraph,
    seq: u64,
}

impl Build {
    pub fn new() -> Self {
        Build {
            g: SystemGraph::default(),
            seq: 0,
        }
    }

    pub fn patch(&mut self, source: CollectorId, nodes: Vec<NodeUpdate>) -> &mut Self {
        self.seq += 1;
        let mut p = GraphPatch::new(source, self.seq, Timestamp::from_millis(self.seq * 1000));
        for n in nodes {
            p.node(n);
        }
        self.g.apply(p);
        self
    }

    pub fn nodes(&mut self, nodes: Vec<NodeUpdate>) -> &mut Self {
        self.patch(SRC, nodes)
    }

    pub fn edges(&mut self, edges: Vec<rtop_core::EdgeUpdate>) -> &mut Self {
        self.seq += 1;
        let mut p = GraphPatch::new(SRC, self.seq, Timestamp::from_millis(self.seq * 1000));
        for e in edges {
            p.edge(e);
        }
        self.g.apply(p);
        self
    }

    pub fn status(&mut self, source: CollectorId, state: CollectorState) -> &mut Self {
        let mut st = CollectorStatus::pending(std::time::Duration::from_secs(1));
        st.state = state;
        self.g.set_collector_status(source, st);
        self
    }
}

/// An invented host with the metrics the summary views read.
pub fn host() -> NodeUpdate {
    NodeUpdate::new(EntityKind::Host, EntityId::host())
        .text("hostname", "testhost")
        .metric("uptime_seconds", Metric::u64(93_784))
        .metric("logical_cpus", Metric::u64(4))
}

pub fn unavailable(r: Unavailable) -> Metric {
    Metric::unavailable(r)
}

/// A state and graph of the invented demo machine, sampled three times.
pub struct World {
    pub g: SystemGraph,
    pub s: AppState,
    t: u64,
}

pub fn world() -> World {
    let m = DemoMachine::new();
    let mut cs: Vec<Box<dyn Collector>> = m.collectors(&m.env(Subscriptions::all()));
    let mut w = World {
        g: SystemGraph::default(),
        s: AppState::new(true),
        t: 0,
    };
    for i in 1..=3 {
        for c in &mut cs {
            if let Ok(x) = c.sample(&SampleContext {
                now: Timestamp::from_millis(i * 1000),
                sequence: i,
            }) {
                w.g.apply(x.patch);
            }
        }
        m.advance(1.0);
        w.ev(Event::GraphChanged);
    }
    w
}

/// A state over an assembled graph, rows projected.
pub fn world_of(g: SystemGraph) -> World {
    let mut w = World {
        g,
        s: AppState::new(true),
        t: 0,
    };
    w.ev(Event::GraphChanged);
    w
}

impl World {
    pub fn ev(&mut self, e: Event) {
        self.t += 1;
        reduce(
            &mut self.s,
            &self.g,
            e,
            Timestamp::from_millis(10_000 + self.t),
            &mut Vec::new(),
        );
    }

    pub fn keys(&mut self, k: &str) {
        for c in k.chars() {
            self.key(match c {
                '\r' => Key::plain(KeyCode::Enter),
                '\x1b' => Key::plain(KeyCode::Esc),
                c => Key::ch(c),
            });
        }
    }

    pub fn key(&mut self, k: Key) {
        self.ev(Event::Key(k));
    }

    pub fn refresh(&mut self) {
        self.ev(Event::GraphChanged);
    }

    pub fn resize(&mut self, w: u16, h: u16) {
        self.ev(Event::Resize {
            width: w,
            height: h,
        });
    }

    pub fn draw(&self, width: u16, height: u16) -> Shot {
        draw(&self.s, &self.g, width, height)
    }
}

/// An invented process.
pub fn process(pid: u64, name: &str, cpu: f64) -> NodeUpdate {
    NodeUpdate::new(
        EntityKind::Process,
        EntityId::new(EntityKind::Process, format!("{pid}:1")),
    )
    .attr("pid", pid)
    .text("name", name)
    .text("cmdline", name)
    .metric("cpu_usage_percent", Metric::f64(cpu))
}
