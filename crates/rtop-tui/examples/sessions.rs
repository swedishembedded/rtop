// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for proving that interactive
// software behaves the same after a rewrite for its clients. If your team
// needs expertise in terminal user interfaces then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Scripted interaction sessions on the demo machine. Every key binding is
//! pressed in two places (the overview, and the process table with a row
//! selected), and a set of longer sessions walks through modes, menus,
//! confirmations and the mouse. Each step records the event, the effects it
//! emitted and the screen: every line's text and a fingerprint of its
//! styles. `make verify/equivalence` compares the files with those of the
//! baseline release; any difference is a change of behaviour.
//!
//! Uses only the reducer's and renderer's public interface, so the same
//! file builds against earlier releases.
//!
//! cargo run -p rtop-tui --example sessions -- <out-dir>

use std::fmt::Write as _;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rtop_app::input::{Key, KeyCode};
use rtop_app::{AppState, BINDINGS, Event, MouseAction, reduce};
use rtop_collectors::demo::DemoMachine;
use rtop_collectors::{SampleContext, Subscriptions};
use rtop_core::{SystemGraph, Timestamp};
use rtop_tui::HitMap;

const WIDTH: u16 = 120;
const HEIGHT: u16 = 36;

/// Samples every collector once and records its health the way the
/// runtime would (with an invented duration).
fn sample_into(cs: &mut [Box<dyn rtop_collectors::Collector>], g: &mut SystemGraph, seq: u64) {
    for c in cs.iter_mut() {
        let d = c.descriptor();
        let r = c.sample(&SampleContext {
            now: Timestamp::from_millis(seq * 1000),
            sequence: seq,
        });
        let mut st = rtop_core::CollectorStatus::pending(d.interval);
        st.last_duration = Some(d.interval / 2000);
        st.samples = seq;
        match r {
            Ok(x) => {
                st.state = if x.degraded.is_some() {
                    rtop_core::CollectorState::Degraded
                } else {
                    rtop_core::CollectorState::Available
                };
                st.detail = x.degraded;
                g.apply(x.patch);
            }
            Err(e) => {
                st.state = rtop_core::CollectorState::Unavailable;
                st.reason = Some(e.reason);
                st.detail = Some(e.detail);
            }
        }
        g.set_collector_status(d.id, st);
    }
}

struct Session {
    m: DemoMachine,
    collectors: Vec<Box<dyn rtop_collectors::Collector>>,
    g: SystemGraph,
    s: AppState,
    hits: HitMap,
    pass: u64,
    log: String,
}

impl Session {
    /// A fresh machine, sampled long enough for rates and history.
    fn new() -> Session {
        let m = DemoMachine::new();
        let collectors = m.collectors(&m.env(Subscriptions::all()));
        let mut s = Session {
            m,
            collectors,
            g: SystemGraph::default(),
            s: AppState::new(true),
            hits: HitMap::default(),
            pass: 0,
            log: String::new(),
        };
        s.event(Event::Resize {
            width: WIDTH,
            height: HEIGHT,
        });
        for _ in 0..8 {
            s.sample();
        }
        s.log.clear();
        s
    }

    fn sample(&mut self) {
        self.pass += 1;
        sample_into(&mut self.collectors, &mut self.g, self.pass);
        self.m.advance(1.0);
        self.event(Event::GraphChanged);
    }

    fn event(&mut self, e: Event) {
        let mut fx = Vec::new();
        let _ = writeln!(self.log, "> {e:?}");
        reduce(
            &mut self.s,
            &self.g,
            e,
            Timestamp::from_millis(self.pass * 1000),
            &mut fx,
        );
        for f in &fx {
            let _ = writeln!(self.log, "effect: {f:?}");
        }
        self.screen();
    }

    /// Renders and records the screen: text and a style fingerprint per line.
    fn screen(&mut self) {
        let mut t = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).expect("test backend");
        let mut hits = HitMap::default();
        t.draw(|f| rtop_tui::render(f, &self.s, &self.g, &mut hits))
            .expect("draw");
        self.hits = hits;
        let buf = t.backend().buffer();
        for y in 0..HEIGHT {
            let (mut text, mut style) = (String::new(), 0xcbf2_9ce4_8422_2325u64);
            for x in 0..WIDTH {
                let c = &buf[(x, y)];
                text.push_str(c.symbol());
                for b in format!("{:?}{:?}{:?}", c.fg, c.bg, c.modifier).bytes() {
                    style = (style ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
            let _ = writeln!(self.log, "{:016x} {}", style, text.trim_end());
        }
    }

    /// Keys in a small notation: characters, `<Enter>`, `<Esc>`, `<Tab>`,
    /// `<BackTab>`, `<Up>`, `<Down>`, `<Left>`, `<Right>`, `<Home>`,
    /// `<End>`, `<PageUp>`, `<PageDown>`, `<Backspace>`, `<F1>`, `<C-x>`,
    /// and `~` for one more sample of the machine.
    fn keys(&mut self, script: &str) {
        let mut rest = script;
        while let Some(c) = rest.chars().next() {
            if c == '~' {
                self.sample();
                rest = &rest[1..];
                continue;
            }
            if c == '<'
                && let Some(end) = rest.find('>')
            {
                let name = &rest[1..end];
                rest = &rest[end + 1..];
                let key = match name {
                    "Enter" => Key::plain(KeyCode::Enter),
                    "Esc" => Key::plain(KeyCode::Esc),
                    "Tab" => Key::plain(KeyCode::Tab),
                    "BackTab" => Key::plain(KeyCode::BackTab),
                    "Up" => Key::plain(KeyCode::Up),
                    "Down" => Key::plain(KeyCode::Down),
                    "Left" => Key::plain(KeyCode::Left),
                    "Right" => Key::plain(KeyCode::Right),
                    "Home" => Key::plain(KeyCode::Home),
                    "End" => Key::plain(KeyCode::End),
                    "PageUp" => Key::plain(KeyCode::PageUp),
                    "PageDown" => Key::plain(KeyCode::PageDown),
                    "Backspace" => Key::plain(KeyCode::Backspace),
                    "F1" => Key::plain(KeyCode::F(1)),
                    n if n.starts_with("C-") => Key::ctrl(n[2..].chars().next().expect("key")),
                    n => panic!("unknown key <{n}>"),
                };
                self.event(Event::Key(key));
                continue;
            }
            self.event(Event::Key(Key::ch(c)));
            rest = &rest[c.len_utf8()..];
        }
    }

    /// Clicks (in every way the mouse can) the first hit region on each of
    /// a few screen rows, then scrolls.
    fn mouse(&mut self) {
        for y in [1, 3, 6, 10, 16, 24] {
            let Some(hit) = (0..WIDTH).find_map(|x| self.hits.at(x, y).cloned()) else {
                continue;
            };
            self.event(Event::Mouse(MouseAction::Click(hit.clone())));
            self.event(Event::Mouse(MouseAction::ToggleClick(hit.clone())));
            self.event(Event::Mouse(MouseAction::RangeClick(hit.clone())));
            self.event(Event::Mouse(MouseAction::DoubleClick(hit.clone())));
            self.keys("<Esc>");
            self.event(Event::Mouse(MouseAction::RightClick { hit, x: 30, y }));
            self.keys("<Esc>");
        }
        for lines in [3, -2, 40, -40] {
            self.event(Event::Mouse(MouseAction::Scroll { panel: None, lines }));
        }
    }
}

/// Longer sessions: (name, keys before the mouse, whether to use the mouse).
const SESSIONS: &[(&str, &str, bool)] = &[
    (
        "navigate",
        "1jjjkG<Home>gg<C-d><C-u><PageDown><PageUp>HML<End>",
        false,
    ),
    ("tree", "1tjjzczozMzRt", false),
    ("sort", "1>><<", false),
    ("search", "1/demo<Enter>nNn/nomatch<Enter>N", false),
    (
        "filter",
        "1Fuser:demo<Enter>~F<Backspace><Backspace><Esc>Fcpu>1 rss>10<Enter>",
        false,
    ),
    ("visual", "1jVjjj<Esc>jvj", false),
    ("signal", "1jjx<Esc>jjxy~", false),
    ("signal-menu", "1jgsTERM<Down><Up><Enter>", false),
    ("command", "1:sort cpu<Enter>:bogus<Enter>:<Esc>", false),
    ("sort-menu", "1S<Down><Down><Enter>", false),
    ("help", "<F1><Down><Down><PageDown><Esc>", false),
    ("inspect", "1jj<Enter>~<Esc>6j<Enter><Esc>", false),
    ("panels", "4<Tab><Tab><BackTab>j~", false),
    ("refresh", "1jj~~~p~~p+-", false),
    ("emergency", "!~!", false),
    ("history", "12345<C-o><C-o><C-i>", false),
    ("resize", "1", false),
    ("mouse-overview", "", true),
    ("mouse-processes", "1", true),
    ("mouse-gpu", "7", true),
    ("mouse-storage", "4", true),
];

fn main() {
    let out = std::path::PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/sessions".into()),
    );
    std::fs::create_dir_all(&out).expect("create output directory");
    let write = |name: &str, s: Session| {
        std::fs::write(out.join(format!("{name}.txt")), s.log).expect("write session");
    };
    for (i, b) in BINDINGS.iter().enumerate() {
        for (place, prefix) in [("overview", ""), ("rows", "1j")] {
            let mut s = Session::new();
            s.keys(prefix);
            s.log.clear();
            for k in b.keys {
                s.event(Event::Key(*k));
            }
            write(&format!("binding-{i:03}-{place}"), s);
        }
    }
    for (name, keys, mouse) in SESSIONS {
        let mut s = Session::new();
        s.keys(keys);
        if *mouse {
            s.mouse();
        }
        if *name == "resize" {
            for (width, height) in [(50, 16), (200, 60), (WIDTH, HEIGHT)] {
                s.event(Event::Resize { width, height });
            }
        }
        write(name, s);
    }
}
