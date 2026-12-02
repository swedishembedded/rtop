// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for terminal interfaces that
// stay readable at any window size for its clients. If your team needs
// expertise in adaptive terminal layouts then you can procure our
// services by sending an email to info@swedishembedded.com.

//! The frame around every view: the header with its tabs, host, uptime and
//! state badge, and the status line with its mode, prompt, notices and hints.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::style::Modifier;
use rtop_app::state::Mode;
use rtop_app::{Hit, View};
use rtop_core::{EntityId, EntityKind, Metric, NodeUpdate, SystemGraph};
use rtop_tui::theme;

fn base() -> World {
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0)]);
    world_of(b.g)
}

#[test]
fn a_terminal_too_small_to_draw_asks_to_be_enlarged() {
    let w = base();
    for (cols, rows, small) in [
        (19, 24, true),
        (20, 24, false),
        (80, 5, true),
        (80, 6, false),
    ] {
        let shot = w.draw(cols, rows);
        assert_eq!(shot.has("rtop: e"), small, "{cols}x{rows}");
        if small {
            assert!(shot.hits.is_empty());
            assert_eq!(shot.hits.modal, None);
        }
    }
    let shot = w.draw(30, 5);
    assert_eq!(shot.line(0).trim_end(), "rtop: enlarge terminal");
    assert_eq!(shot.fg_of("rtop"), theme::DIM);
    assert_eq!(shot.bg(0, 0), theme::BG);
}

#[test]
fn the_header_shows_the_logo_host_uptime_and_state_at_the_right_edge() {
    let w = base();
    let shot = w.draw(150, 24);
    let head = shot.line(0);
    assert!(head.starts_with(" rtop  "), "{head}");
    assert_eq!(shot.bg(1, 0), theme::ACCENT);
    assert!(shot.modifier(1, 0).contains(Modifier::BOLD));
    assert!(
        head.trim_end().ends_with("testhost up 1d02h  LIVE 1s"),
        "{head}"
    );
    assert_eq!(shot.fg_of("testhost"), theme::TEXT);
    assert!(
        shot.modifier(shot.at("testhost").0, 0)
            .contains(Modifier::BOLD)
    );
    assert_eq!(shot.fg_of("up 1d02h"), theme::DIM);
    assert_eq!(shot.fg_of("LIVE"), theme::GOOD);
    assert_eq!(shot.bg(0, 0), theme::ACCENT);
    assert_eq!(shot.bg(40, 0), theme::PANEL, "the bar is a panel");
}

#[test]
fn a_host_without_a_name_or_uptime_is_a_question_mark() {
    let w = world_of(SystemGraph::default());
    let shot = w.draw(150, 24);
    assert!(
        shot.line(0).trim_end().ends_with("? up   LIVE 1s"),
        "{}",
        shot.line(0)
    );
}

#[test]
fn the_state_badge_is_emergency_then_paused_then_live_with_the_interval() {
    let mut w = base();
    let badge = |w: &World| {
        let shot = w.draw(150, 24);
        let (x, _) = shot
            .find("LIVE")
            .or_else(|| shot.find("PAUSED"))
            .or_else(|| shot.find("EMERGENCY"))
            .unwrap();
        (
            shot.line(0)[..]
                .trim_end()
                .rsplit("  ")
                .next()
                .unwrap()
                .to_owned(),
            shot.bg(x, 0),
            shot.fg(x, 0),
        )
    };
    w.s.interval_scale = 2.5;
    assert_eq!(badge(&w).0, "LIVE 2.5s");
    w.s.paused = true;
    let (t, bg, _) = badge(&w);
    assert_eq!((t.trim(), bg), ("PAUSED", theme::WARN));
    // Emergency wins over a pause.
    w.s.emergency = true;
    let (t, bg, _) = badge(&w);
    assert_eq!((t.trim(), bg), ("EMERGENCY", theme::BAD));
    w.s.paused = false;
    assert_eq!(badge(&w).1, theme::BAD);
}

/// The tab labels on row 0, from the logo to the host name.
fn tabs_text(shot: &Shot) -> String {
    let head = shot.line(0);
    let end = head.find("testhost").unwrap();
    head[7..end].trim_end().to_owned()
}

#[test]
fn the_tabs_use_full_titles_then_short_ones_then_bare_keys_as_the_width_shrinks() {
    let w = base();
    let full = tabs_text(&w.draw(160, 24));
    assert_eq!(
        full,
        " 0 Overview  1 Processes  2 CPU  3 Memory  4 Storage  5 Network  6 Containers  7 GPU  8 Security  9 Sensors"
    );
    // The threshold is the room the titles need beside the host, uptime and badge.
    let need = |w: &World, cols: u16| tabs_text(&w.draw(cols, 24));
    assert!(need(&w, 145).contains("Overview"));
    assert!(!need(&w, 144).contains("Overview"));
    assert!(need(&w, 144).contains("Proc"));
    let short = need(&w, 120);
    assert_eq!(
        short,
        " 0 All  1 Proc  2 CPU  3 Mem  4 Disk  5 Net  6 Cont  7 GPU  8 Sec  9 Sens"
    );
    assert!(need(&w, 111).contains("Sens"));
    assert!(!need(&w, 110).contains("Sens"));
    assert_eq!(need(&w, 80), " 0  1  2  3  4  5  6  7  8  9");
}

#[test]
fn every_tab_is_a_click_target_exactly_over_its_label_and_the_current_one_is_marked() {
    let mut w = base();
    w.keys("2");
    let shot = w.draw(160, 24);
    let mut x = 7;
    for v in View::ALL {
        let label = format!(" {} {} ", v.key(), v.title());
        let width = label.chars().count() as u16;
        assert_eq!(shot.hits.at(x, 0), Some(&Hit::Tab(v)), "{v:?} first cell");
        assert_eq!(
            shot.hits.at(x + width - 1, 0),
            Some(&Hit::Tab(v)),
            "{v:?} last cell"
        );
        let style = shot.style(x + 1, 0);
        if v == View::Cpu {
            assert_eq!((style.bg, style.fg), (Some(theme::TEXT), Some(theme::BG)));
        } else {
            assert_eq!(style.fg, Some(theme::DIM), "{v:?}");
        }
        x += width;
    }
    // Hits are per row: nothing registered on the cell right of the last tab.
    assert_ne!(shot.hits.at(x, 0), Some(&Hit::Tab(View::Sensors)));
}

#[test]
fn the_nodes_tab_exists_inside_a_slurm_job_or_while_it_is_open() {
    let mut w = base();
    assert!(!w.draw(160, 24).has("c Nodes"));
    w.keys("c");
    assert_eq!(w.s.location.view, View::Nodes);
    assert!(w.draw(160, 24).has(" c Nodes "), "open view keeps its tab");
    // A cluster node in the graph brings the tab along on every view.
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        NodeUpdate::new(
            EntityKind::ClusterNode,
            EntityId::new(EntityKind::ClusterNode, "n1"),
        ),
    ]);
    let w = world_of(b.g);
    let shot = w.draw(160, 24);
    assert!(shot.has(" c Nodes "), "{}", shot.line(0));
    let (x, _) = shot.at("c Nodes");
    assert_eq!(shot.hits.at(x, 0), Some(&Hit::Tab(View::Nodes)));
}

#[test]
fn inspecting_replaces_the_tabs_with_a_back_button_and_the_breadcrumb() {
    let mut w = base();
    w.keys("1j\r");
    assert!(w.s.location.inspect.is_some());
    let shot = w.draw(120, 30);
    let head = shot.line(0);
    assert!(head.contains(" ← back  Processes › init"), "{head}");
    assert!(!head.contains("Overview"));
    assert_eq!(shot.hits.at(7, 0), Some(&Hit::Back));
    assert_eq!(shot.hits.at(14, 0), Some(&Hit::Back));
    assert_ne!(shot.hits.at(15, 0), Some(&Hit::Back));
    assert_eq!(shot.bg(8, 0), theme::DIM, "drawn as a key");
    assert_eq!(shot.fg_of("Processes ›"), theme::DIM);
    assert_eq!(shot.fg_of("init"), theme::TEXT);
    assert!(head.trim_end().ends_with("LIVE 1s"));
}

// ----- the status line ----------------------------------------------------------

fn status(w: &World) -> (Shot, String) {
    let shot = w.draw(160, 24);
    let line = shot.line(23);
    (shot, line)
}

#[test]
fn the_mode_badge_names_the_mode_and_pending_keys_replace_it() {
    let mut w = base();
    let (shot, line) = status(&w);
    assert!(line.starts_with(" NORMAL  "), "{line}");
    assert_eq!(shot.bg(1, 23), theme::ACCENT);
    w.key(rtop_app::Key::ch('g'));
    let (shot, line) = status(&w);
    assert!(line.starts_with(" g  "), "{line}");
    assert_eq!(shot.bg(1, 23), theme::WARN);
    assert!(!line.contains("NORMAL"));
    w.keys("g");
    assert!(
        status(&w).1.starts_with(" NORMAL "),
        "the sequence completed"
    );
    w.key(rtop_app::Key::ch('v'));
    let (shot, line) = status(&w);
    assert!(line.starts_with(" VISUAL  "), "{line}");
    assert_eq!(shot.bg(1, 23), theme::WARN);
}

#[test]
fn prompts_show_what_is_being_typed_with_a_caret_and_the_error_beside_it() {
    let mut w = base();
    for (mode, badge, color, prompt) in [
        (
            Mode::Search {
                backward: false,
                input: "ab".into(),
            },
            " SEARCH ",
            theme::GOOD,
            "/ab▏",
        ),
        (
            Mode::Search {
                backward: true,
                input: "ab".into(),
            },
            " SEARCH ",
            theme::GOOD,
            "?ab▏",
        ),
        (
            Mode::Filter {
                input: "cpu>5".into(),
                original: String::new(),
            },
            " FILTER ",
            theme::WARN,
            "filter: cpu>5▏",
        ),
        (
            Mode::Command {
                input: "sort".into(),
            },
            " COMMAND ",
            theme::MAGENTA,
            ":sort▏",
        ),
    ] {
        w.s.mode = mode;
        let (shot, line) = status(&w);
        assert!(line.starts_with(&format!("{badge} {prompt}")), "{line}");
        assert_eq!(shot.bg(1, 23), color);
        assert_eq!(shot.fg_of(prompt.trim_end_matches('▏')), theme::TEXT);
        assert_eq!(shot.fg_of("▏"), theme::ACCENT);
        // No hints while typing.
        assert!(!line.contains("views"));
        assert!(!line.contains("bad input"));
    }
    w.s.prompt_error = Some("bad input".into());
    let (shot, line) = status(&w);
    assert!(line.contains(":sort▏  bad input"), "{line}");
    assert_eq!(shot.fg_of("bad input"), theme::BAD);
    // A prompt error outside a prompt is not shown.
    w.s.mode = Mode::Normal;
    assert!(!status(&w).1.contains("bad input"));
}

#[test]
fn notices_replace_the_hints_and_errors_are_red() {
    let mut w = base();
    w.s.notice("copied 3 rows", false);
    let (shot, line) = status(&w);
    assert!(line.starts_with(" NORMAL  copied 3 rows"), "{line}");
    assert_eq!(shot.fg_of("copied"), theme::TEXT);
    assert!(!line.contains("views"));
    w.s.notice("permission denied", true);
    let (shot, _) = status(&w);
    assert_eq!(shot.fg_of("permission"), theme::BAD);
    // Six seconds later it is gone and the hints are back.
    let t0 = w.s.now;
    let later = |ms| t0.plus(std::time::Duration::from_millis(ms));
    w.s.now = later(6_000);
    let (_, line) = status(&w);
    assert!(
        line.contains("views") && !line.contains("permission"),
        "{line}"
    );
    w.s.now = later(5_999);
    assert!(status(&w).1.contains("permission"));
    // A prompt takes the line from a notice.
    w.s.now = t0;
    w.s.mode = Mode::Command { input: "q".into() };
    assert!(!status(&w).1.contains("permission"));
}

#[test]
fn hints_depend_on_whether_an_entity_is_inspected() {
    let mut w = base();
    let (shot, line) = status(&w);
    for want in [
        "0-9",
        "views",
        "hjkl",
        "move",
        "/",
        "search",
        "F",
        "filter",
        "Enter",
        "inspect",
        "sort",
        "!",
        "emergency",
        "F1",
        "help",
    ] {
        assert!(line.contains(want), "{want}: {line}");
    }
    assert!(!line.contains("follow"));
    assert_eq!(shot.bg(shot.at("0-9").0, 23), theme::DIM, "keys are badges");
    assert_eq!(shot.fg_of("views"), theme::DIM);
    w.keys("1j\r");
    let (_, line) = status(&w);
    for want in [
        "Enter",
        "follow",
        "Esc",
        "back",
        "terminate",
        "kill",
        "menu",
        "F1",
        "help",
    ] {
        assert!(line.contains(want), "{want}: {line}");
    }
    assert!(!line.contains("emergency"));
}

#[test]
fn rtops_own_footprint_is_shown_at_the_right_when_the_host_reports_it() {
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0)]);
    let w = world_of(b.g);
    assert!(
        !status(&w).1.contains("rtop "),
        "nothing without a measurement"
    );

    let with = |mutate: fn(NodeUpdate) -> NodeUpdate| {
        let mut b = Build::new();
        b.nodes(vec![mutate(host()), process(1, "init", 1.0)]);
        world_of(b.g)
    };
    let w = with(|h| h.metric("rtop_rss_bytes", Metric::u64(52_428_800)));
    let (shot, line) = status(&w);
    assert!(line.trim_end().ends_with("rtop … · 50.0 MiB"), "{line}");
    assert_eq!(shot.fg_of("rtop …"), theme::FAINT);
    let w = with(|h| {
        h.metric("rtop_rss_bytes", Metric::u64(52_428_800))
            .metric("rtop_cpu_percent", Metric::f64(1.26))
    });
    assert!(
        status(&w).1.trim_end().ends_with("rtop 1.3% · 50.0 MiB"),
        "{}",
        status(&w).1
    );
    // Its CPU alone is not enough.
    let w = with(|h| h.metric("rtop_cpu_percent", Metric::f64(1.26)));
    assert!(!status(&w).1.contains("rtop 1"));
}

#[test]
fn the_right_side_is_dropped_when_it_would_not_fit_beside_the_left() {
    let mut b = Build::new();
    b.nodes(vec![
        host()
            .metric("rtop_rss_bytes", Metric::u64(1024))
            .metric("rtop_cpu_percent", Metric::f64(0.5)),
        process(1, "init", 1.0),
    ]);
    let mut w = world_of(b.g);
    w.s.notice("abc", false);
    // " NORMAL " + " " + "abc" = 12 columns; "rtop 0.5% · 1.00 KiB " is 21.
    let right = "rtop 0.5% · 1.00 KiB ";
    let fit = 12 + right.chars().count() as u16;
    assert!(w.draw(fit + 1, 24).line(23).contains(right));
    assert!(
        !w.draw(fit, 24).line(23).contains("rtop"),
        "equal widths leave no room"
    );
    assert!(w.draw(fit, 24).line(23).contains("abc"));
}
