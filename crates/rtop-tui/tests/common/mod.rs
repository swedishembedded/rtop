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

    /// Records `series` (oldest first) as the history of `key` of `id`, one
    /// sample per second.
    pub fn history(&mut self, id: &EntityId, key: &'static str, series: &[Option<f64>]) {
        for (i, v) in series.iter().enumerate() {
            self.s.history.push(
                (id.clone(), key),
                *v,
                Timestamp::from_millis(1000 * (i as u64 + 1)),
            );
        }
    }

    /// Adds `nodes` and `edges` to the graph as a later collector's patch.
    pub fn add(&mut self, nodes: Vec<NodeUpdate>, edges: Vec<rtop_core::EdgeUpdate>) {
        self.t += 1;
        let mut p = GraphPatch::new(CollectorId("more"), self.t, Timestamp::from_millis(self.t));
        p.nodes = nodes;
        p.edges = edges;
        self.g.apply(p);
        self.refresh();
    }

    /// Forgets every recorded series, so a test supplies exactly the ones it checks.
    pub fn clear_history(&mut self) {
        self.s.history = rtop_core::history::HistoryStore::new(1024, 240, 10, 360);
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

/// Logical CPU `i` of an invented machine: even ones are performance cores.
pub fn cpu(i: u64, usage: Option<f64>, mhz: Option<f64>) -> NodeUpdate {
    let mut n = NodeUpdate::new(
        EntityKind::LogicalCpu,
        EntityId::new(EntityKind::LogicalCpu, i),
    )
    .attr("index", i)
    .text("name", &format!("cpu{i}"));
    if let Some(u) = usage {
        n = n.metric("cpu_usage_percent", Metric::f64(u));
    }
    if let Some(f) = mhz {
        n = n.metric("frequency_mhz", Metric::f64(f));
    }
    n
}

/// An invented host carrying `metrics` on top of the basics.
pub fn host_with(metrics: &[(&'static str, f64)]) -> NodeUpdate {
    let mut h = host();
    for (k, v) in metrics {
        h = h.metric(k, Metric::f64(*v));
    }
    h
}

pub fn nu(kind: EntityKind, key: &str) -> NodeUpdate {
    NodeUpdate::new(kind, EntityId::new(kind, key))
}

/// A machine with something to say in every card.
pub fn machine(extra: &[(&'static str, f64)]) -> World {
    let mut metrics = vec![
        ("cpu_usage_percent", 40.0),
        ("load_1", 1.5),
        ("psi_cpu_some_avg10", 12.0),
        ("memory_used_percent", 62.5),
        ("memory_available_bytes", 3e9),
        ("memory_total_bytes", 8e9),
        ("swap_used_bytes", 4e8),
        ("swap_total_bytes", 1e9),
        ("swap_in_pages_per_second", 10.0),
        ("psi_memory_some_avg10", 1.0),
        ("disk_read_bytes_per_second", 1e6),
        ("disk_write_bytes_per_second", 2e6),
        ("network_rx_bytes_per_second", 3e6),
        ("network_tx_bytes_per_second", 4e6),
        ("tcp_established", 12.0),
        ("sockets_tcp_listening", 3.0),
        ("tcp_retransmits_per_second", 5.0),
        ("temperature_max_celsius", 71.0),
        ("cpu_package_power_w", 33.0),
        ("security_events_per_minute", 4.0),
        ("conntrack_entries", 100.0),
        ("conntrack_drops_per_second", 0.0),
    ];
    metrics.extend_from_slice(extra);
    let mut b = Build::new();
    b.nodes(vec![
        host_with(&metrics),
        process(1, "init", 1.0),
        nu(EntityKind::Gpu, "g0")
            .text("name", "Demo Card")
            .metric("gpu_usage_percent", Metric::f64(55.0))
            .metric("vram_used_bytes", Metric::u64(1 << 30)),
        nu(EntityKind::Gpu, "g1")
            .text("name", "Remote Card")
            .text("node", "n2")
            .metric("gpu_usage_percent", Metric::f64(10.0)),
        nu(EntityKind::Container, "web")
            .text("name", "web")
            .text("state", "running")
            .metric("cpu_usage_percent", Metric::f64(12.0))
            .metric("memory_current_bytes", Metric::u64(1 << 28)),
        nu(EntityKind::Container, "cache")
            .text("name", "cache")
            .metric("cpu_usage_percent", Metric::f64(3.0)),
        nu(EntityKind::Container, "db")
            .text("name", "db")
            .text("state", "exited"),
        nu(EntityKind::Battery, "BAT0")
            .metric("capacity_percent", Metric::f64(80.0))
            .text("status", "Charging"),
        nu(EntityKind::Mount, "/")
            .text("mount_point", "/")
            .metric("used_percent", Metric::f64(70.0)),
        nu(EntityKind::BlockDevice, "sda").metric("utilization_percent", Metric::f64(80.0)),
        nu(EntityKind::BlockDevice, "sda1")
            .attr("partition", true)
            .metric("utilization_percent", Metric::f64(99.0)),
    ]);
    world_of(b.g)
}
