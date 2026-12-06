// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for fast keyboard-driven
// operation of system monitors for its clients. If your team needs expertise
// in Vim-style modal interfaces then you can procure our services by sending
// an email to info@swedishembedded.com.

//! Keys, prompts and `:` commands: motion, search, filter, sort, folding and
//! the switches of the monitor itself.

use crate::support::{Session, busy, edge, node, pid_id, process, row};
use rtop_app::state::{Location, Modal, SECTIONS};
use rtop_app::{Cmd, Effect, Event, Key, KeyCode, Mode, Panel, RowId, SortKey, View};
use rtop_core::{EdgeKind, EntityKind};

fn named(names: &[&str]) -> Session {
    let mut t = Session::with(
        names
            .iter()
            .enumerate()
            .map(|(i, n)| busy(11 * (i as u32 + 1), n, 50.0))
            .collect(),
    );
    t.command("sort name asc");
    t
}

fn colours() -> Session {
    // Rows in name order: amber(0) blue(1) cyan(2) dune(3) ember(4).
    named(&["amber", "blue", "cyan", "dune", "ember"])
}

fn cursor(t: &Session) -> Option<usize> {
    t.s.cursor()
}

fn notice(t: &Session) -> Option<(String, bool)> {
    t.s.current_notice().map(|n| (n.text.clone(), n.error))
}

fn at(t: &mut Session, index: usize) {
    let id = t.rows()[index].clone();
    t.click_row(Panel::Processes, id);
    assert_eq!(cursor(t), Some(index));
}

fn fifty() -> Session {
    let t = Session::with(
        (0..50)
            .map(|i| busy(100 + i, "p", 100.0 - f64::from(i)))
            .collect(),
    );
    t.s.location.table().viewport.set(10);
    t
}

#[test]
fn the_cursor_moves_by_line_page_and_screen_and_stays_inside_the_table() {
    let mut t = fifty();
    t.keys("j");
    assert_eq!(cursor(&t), Some(0), "the first motion selects the top row");
    t.keys("jj");
    t.code(KeyCode::Down);
    assert_eq!(cursor(&t), Some(3));
    t.keys("k");
    t.code(KeyCode::Up);
    assert_eq!(cursor(&t), Some(1));
    t.keys("kkk");
    assert_eq!(cursor(&t), Some(0), "not above the first row");
    t.press(Key::ctrl('d'));
    assert_eq!(cursor(&t), Some(5));
    t.press(Key::ctrl('f'));
    assert_eq!(cursor(&t), Some(15));
    t.code(KeyCode::PageDown);
    assert_eq!(cursor(&t), Some(25));
    t.press(Key::ctrl('u'));
    assert_eq!(cursor(&t), Some(20));
    t.press(Key::ctrl('b'));
    assert_eq!(cursor(&t), Some(10));
    t.code(KeyCode::PageUp);
    assert_eq!(cursor(&t), Some(0));
    t.keys("G");
    assert_eq!(cursor(&t), Some(49));
    t.keys("j");
    assert_eq!(cursor(&t), Some(49), "not below the last row");
    t.press(Key::ctrl('f'));
    assert_eq!(cursor(&t), Some(49));
    t.keys("gg");
    assert_eq!(cursor(&t), Some(0));
    t.code(KeyCode::End);
    assert_eq!(cursor(&t), Some(49));
    t.code(KeyCode::Home);
    assert_eq!(cursor(&t), Some(0));
}

#[test]
fn a_page_is_at_least_one_row() {
    let mut t = fifty();
    t.s.location.table().viewport.set(0);
    at(&mut t, 10);
    t.press(Key::ctrl('f'));
    assert_eq!(cursor(&t), Some(11));
    t.press(Key::ctrl('b'));
    assert_eq!(cursor(&t), Some(10));
}

#[test]
fn h_m_and_l_pick_the_top_middle_and_bottom_of_what_is_on_screen() {
    let mut t = fifty();
    for (offset, expected) in [(5, [5, 10, 14]), (25, [25, 30, 34]), (45, [45, 47, 49])] {
        t.s.location.table().offset.set(offset);
        for (key, want) in ["H", "M", "L"].into_iter().zip(expected) {
            t.keys(key);
            assert_eq!(cursor(&t), Some(want), "{key} at offset {offset}");
        }
    }
    // Fewer rows than the screen holds: the rows there are the screen.
    let mut t = Session::with(vec![
        busy(11, "a", 3.0),
        busy(22, "b", 2.0),
        busy(33, "c", 1.0),
    ]);
    t.keys("M");
    assert_eq!(cursor(&t), Some(1));
    t.keys("L");
    assert_eq!(cursor(&t), Some(2));
    t.keys("H");
    assert_eq!(cursor(&t), Some(0));
}

#[test]
fn motions_on_an_empty_table_do_nothing() {
    let mut t = Session::new();
    t.keys("1");
    for k in ["j", "k", "G", "gg", "H", "M", "L", "n"] {
        t.keys(k);
    }
    t.press(Key::ctrl('d'));
    assert_eq!(t.selected(), None);
    assert_eq!(
        t.s.current_notice().map(|n| n.text.as_str()),
        Some("No previous search")
    );
}

#[test]
fn the_first_motion_without_a_selection_picks_the_row_at_the_top_of_the_screen() {
    let mut t = fifty();
    t.s.location.table().offset.set(7);
    t.keys("k");
    assert_eq!(cursor(&t), Some(7));
    let mut t = fifty();
    t.s.location.table().offset.set(99);
    t.keys("j");
    assert_eq!(
        cursor(&t),
        Some(49),
        "an offset past the end is the last row"
    );
}

#[test]
fn focus_moves_between_panels_around_the_ring() {
    let mut t = Session::in_view(View::Cpu);
    assert_eq!(t.s.location.focus, 0);
    t.keys("l");
    assert_eq!(t.s.location.focus, 1);
    t.keys("l");
    assert_eq!(t.s.location.focus, 0);
    t.keys("h");
    assert_eq!(t.s.location.focus, 1);
    t.code(KeyCode::Left);
    assert_eq!(t.s.location.focus, 0);
    t.code(KeyCode::Right);
    t.code(KeyCode::Tab);
    assert_eq!(t.s.location.focus, 0);
    t.code(KeyCode::BackTab);
    assert_eq!(t.s.location.focus, 1);
    // Four panels: forward and back visit each.
    let mut t = Session::in_view(View::Network);
    let seen: Vec<usize> = (0..5)
        .map(|_| {
            t.keys("l");
            t.s.location.focus
        })
        .collect();
    assert_eq!(seen, [1, 2, 3, 0, 1]);
    let back: Vec<usize> = (0..4)
        .map(|_| {
            t.keys("h");
            t.s.location.focus
        })
        .collect();
    assert_eq!(back, [0, 3, 2, 1]);
}

#[test]
fn w_and_b_cycle_the_sort_column_around_the_table_keys() {
    let mut t = Session::new();
    t.keys("1");
    let sorted = |t: &Session| (t.s.location.table().sort, t.s.location.table().descending);
    assert_eq!(sorted(&t), (SortKey::Cpu, true));
    t.keys("w");
    assert_eq!(sorted(&t), (SortKey::Mem, true));
    t.keys("b");
    t.keys("b");
    assert_eq!(
        sorted(&t),
        (SortKey::Name, false),
        "before the first is the last"
    );
    t.keys("w");
    assert_eq!(
        sorted(&t),
        (SortKey::Cpu, true),
        "after the last is the first"
    );
    // The key list of a smaller table.
    let mut t = Session::in_view(View::Sensors);
    assert_eq!(t.s.location.table().sort, SortKey::Name);
    t.keys("w");
    assert_eq!(t.s.location.table().sort, SortKey::Value);
    t.keys("w");
    assert_eq!(t.s.location.table().sort, SortKey::Name);
}

#[test]
fn a_sort_key_the_table_cannot_use_is_refused_with_the_reason() {
    let mut t = Session::in_view(View::Sensors);
    t.keys("sc");
    assert_eq!(
        notice(&t),
        Some(("Sensors cannot be sorted by CPU".into(), true))
    );
    assert_eq!(t.s.location.table().sort, SortKey::Name);
    t.keys("sr");
    assert!(t.s.location.table().descending, "sr reverses the order");
    t.keys("sr");
    assert!(!t.s.location.table().descending);
    // A refused :sort changes nothing, its direction included.
    t.command("sort cpu desc");
    assert_eq!(
        (t.s.location.table().sort, t.s.location.table().descending),
        (SortKey::Name, false)
    );
}

#[test]
fn sorting_by_a_key_sets_its_natural_direction_and_pss_says_it_is_inspection_only() {
    let mut t = Session::new();
    t.keys("1");
    t.keys("sd");
    assert_eq!(
        (t.s.location.table().sort, t.s.location.table().descending),
        (SortKey::Pid, false)
    );
    t.keys("sm");
    assert_eq!(
        (t.s.location.table().sort, t.s.location.table().descending),
        (SortKey::Mem, true)
    );
    assert!(t.s.current_notice().is_none());
    t.keys("sp");
    assert_eq!(
        notice(&t),
        Some((
            "PSS is measured on inspection only; processes without it sort last".into(),
            false
        ))
    );
    // Choosing the key already in use by key does not reverse it.
    t.keys("sp");
    assert!(t.s.location.table().descending);
}

#[test]
fn the_sort_command_takes_a_key_and_an_optional_direction() {
    let mut t = Session::new();
    t.keys("1");
    let sorted = |t: &Session| (t.s.location.table().sort, t.s.location.table().descending);
    for (line, want) in [
        ("sort mem", (SortKey::Mem, true)),
        ("sort name", (SortKey::Name, false)),
        ("sort name desc", (SortKey::Name, true)),
        ("sort threads asc", (SortKey::Threads, false)),
        ("sort cpu sideways", (SortKey::Cpu, true)),
        ("sort  pid   desc ", (SortKey::Pid, true)),
        ("sort rss", (SortKey::Mem, true)),
        ("sort vsz", (SortKey::Virt, true)),
        ("sort disk", (SortKey::Io, true)),
        ("sort net", (SortKey::Net, true)),
        ("sort g", (SortKey::Gpu, true)),
        ("sort a", (SortKey::Age, true)),
        ("sort PSS", (SortKey::Pss, true)),
    ] {
        t.command(line);
        assert_eq!(sorted(&t), want, "{line}");
    }
    for line in ["sort", "sort bogus", "sort value desc"] {
        t.command(line);
        let (text, error) = notice(&t).unwrap();
        assert!(error, "{line}");
        assert!(
            text.starts_with("Usage: :sort") || text.contains("cannot be sorted by"),
            "{line}: {text}"
        );
        t.s.notices.clear();
    }
}

#[test]
fn commands_reach_the_same_actions_as_keys() {
    let mut t = Session::new();
    t.command("tree");
    assert!(t.s.tree);
    t.command("  tree  ");
    assert!(!t.s.tree);
    t.command("pause");
    assert!(t.s.paused);
    t.command("resume");
    assert!(!t.s.paused);
    t.command("emergency");
    assert!(t.s.emergency);
    t.command("emergency");
    assert!(!t.s.emergency);
    t.command("h");
    assert!(matches!(t.s.modal, Some(Modal::Help { .. })));
    t.code(KeyCode::Esc);
    t.command("view mem");
    assert_eq!(t.s.location.view, View::Memory);
    t.command("v 5");
    assert_eq!(t.s.location.view, View::Network);
    t.command("v net");
    assert_eq!(t.s.location.view, View::Network);
    t.command("3");
    assert_eq!(t.s.location.view, View::Memory);
    t.command("0");
    assert_eq!(t.s.location.view, View::Overview);
    t.command("view nodes");
    assert_eq!(t.s.location.view, View::Nodes);
    // Empty commands are nothing at all.
    t.s.notices.clear();
    let before = t.s.back.len();
    t.command("");
    t.command("   ");
    assert_eq!(t.s.back.len(), before);
    assert!(t.s.current_notice().is_none());
    for q in ["q", "quit", "q!", "qa"] {
        let mut t = Session::new();
        t.command(q);
        assert!(t.s.quit, "{q}");
        assert_eq!(
            t.take_fx().iter().filter(|e| **e == Effect::Quit).count(),
            1
        );
    }
}

#[test]
fn view_names_resolve_by_prefix_and_unknown_ones_are_reported() {
    let mut t = Session::new();
    for (arg, want) in [
        ("GPU", View::Gpu),
        ("sens", View::Sensors),
        ("sec", View::Security),
        ("c", View::Cpu),
        ("co", View::Containers),
        ("no", View::Nodes),
        ("7", View::Gpu),
    ] {
        t.command(&format!("view {arg}"));
        assert_eq!(t.s.location.view, want, "{arg}");
    }
    // No view named: nothing happens but a hint.
    t.s.notices.clear();
    let before = t.s.location.view;
    t.command("view");
    assert_eq!(t.s.location.view, before);
    assert_eq!(
        notice(&t),
        Some(("Usage: :view <name or number>".into(), true))
    );
    for arg in ["x", "10", "99"] {
        t.s.notices.clear();
        t.command(&format!("view {arg}"));
        assert_eq!(
            notice(&t),
            Some((format!("Unknown view '{}'", arg.trim()), true)),
            "{arg:?}"
        );
    }
    for line in ["bogus", "10", "-1"] {
        t.s.notices.clear();
        t.command(line);
        assert_eq!(
            notice(&t),
            Some((
                format!("Not an editor command: {line} (:help lists commands)"),
                true
            )),
            "{line}"
        );
    }
}

#[test]
fn the_interval_scale_is_set_within_its_range_only() {
    let mut t = Session::new();
    for (arg, ok) in [
        ("1", true),
        ("0.25", true),
        ("16", true),
        ("2.5", true),
        ("0.24", false),
        ("16.01", false),
        ("0", false),
        ("-1", false),
        ("fast", false),
        ("", false),
        ("nan", false),
        ("inf", false),
    ] {
        t.s.notices.clear();
        t.take_fx();
        t.command(&format!("interval {arg}"));
        let effects: Vec<_> =
            t.fx.iter()
                .filter(|e| matches!(e, Effect::IntervalScale(_)))
                .cloned()
                .collect();
        if ok {
            let x: f64 = arg.parse().unwrap();
            assert_eq!(effects, [Effect::IntervalScale(x)], "{arg}");
            assert_eq!(t.s.interval_scale, x);
            assert!(t.s.current_notice().is_none());
        } else {
            assert!(effects.is_empty(), "{arg}");
            assert_eq!(
                notice(&t),
                Some(("Usage: :interval <factor 0.25–16>".into(), true)),
                "{arg}"
            );
        }
    }
}

#[test]
fn plus_and_minus_halve_and_double_the_interval_within_limits() {
    let mut t = Session::new();
    let mut scales = Vec::new();
    for k in ["+", "+", "+", "-", "-", "-", "-", "-", "-", "-"] {
        t.take_fx();
        t.keys(k);
        assert!(t.fx.contains(&Effect::IntervalScale(t.s.interval_scale)));
        scales.push(t.s.interval_scale);
    }
    assert_eq!(
        scales,
        [0.5, 0.25, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 16.0]
    );
    assert_eq!(notice(&t), Some(("Refresh interval ×16".into(), false)));
}

#[test]
fn switches_announce_themselves_and_tell_the_runtime() {
    let mut t = Session::new();
    t.take_fx();
    t.keys("p");
    assert!(t.fx.contains(&Effect::Pause(true)));
    assert_eq!(
        notice(&t),
        Some(("Updates paused (p to resume)".into(), false))
    );
    t.keys("p");
    assert!(t.fx.contains(&Effect::Pause(false)));
    assert_eq!(notice(&t), Some(("Updates resumed".into(), false)));
    t.take_fx();
    t.keys("!");
    assert!(t.fx.contains(&Effect::Emergency(true)));
    assert_eq!(
        notice(&t),
        Some((
            "EMERGENCY MODE: only CPU, memory, pressure and processes are collected".into(),
            true
        ))
    );
    t.keys("!");
    assert!(t.fx.contains(&Effect::Emergency(false)));
    assert_eq!(
        notice(&t),
        Some(("Emergency mode off: full monitoring restored".into(), false))
    );
    t.keys("t");
    assert_eq!(
        notice(&t),
        Some(("Process tree on (zo/zc expand/collapse)".into(), false))
    );
    t.keys("t");
    assert_eq!(notice(&t), Some(("Process tree off".into(), false)));
    t.take_fx();
    t.press(Key::ctrl('z'));
    assert_eq!(t.fx, [Effect::SuspendSelf]);
}

#[test]
fn a_forward_search_finds_the_next_match_and_says_when_it_wrapped() {
    for (from, pattern, hit, wrapped) in [
        (0, "cyan", 2, false),
        (3, "amber", 0, true),
        (2, "ember", 4, false),
        (4, "dune", 3, true),
        // The only match is the row itself: a full lap.
        (2, "cyan", 2, true),
    ] {
        let mut t = colours();
        at(&mut t, from);
        t.keys(&format!("/{pattern}"));
        assert_eq!(
            t.s.mode,
            Mode::Search {
                backward: false,
                input: pattern.into()
            }
        );
        t.code(KeyCode::Enter);
        assert_eq!(t.s.mode, Mode::Normal);
        assert_eq!(cursor(&t), Some(hit), "/{pattern} from {from}");
        let expected = wrapped.then(|| ("search hit BOTTOM, continuing at TOP".to_string(), false));
        assert_eq!(notice(&t), expected, "/{pattern} from {from}");
    }
}

#[test]
fn a_backward_search_finds_the_previous_match_and_says_when_it_wrapped() {
    for (from, pattern, hit, wrapped) in [
        (3, "amber", 0, false),
        (3, "cyan", 2, false),
        (0, "ember", 4, true),
        (2, "dune", 3, true),
        // The only match is the row itself: a full lap, as forward.
        (2, "cyan", 2, true),
    ] {
        let mut t = colours();
        at(&mut t, from);
        t.keys(&format!("?{pattern}"));
        assert_eq!(
            t.s.mode,
            Mode::Search {
                backward: true,
                input: pattern.into()
            }
        );
        t.code(KeyCode::Enter);
        assert_eq!(cursor(&t), Some(hit), "?{pattern} from {from}");
        let expected = wrapped.then(|| ("search hit TOP, continuing at BOTTOM".to_string(), false));
        assert_eq!(notice(&t), expected, "?{pattern} from {from}");
    }
}

#[test]
fn n_and_capital_n_repeat_the_search_in_and_against_its_direction() {
    // "b" is in amber(0), blue(1) and ember(4).
    let mut t = colours();
    at(&mut t, 2);
    t.keys("/b");
    t.code(KeyCode::Enter);
    assert_eq!(cursor(&t), Some(4));
    t.keys("n");
    assert_eq!(cursor(&t), Some(0));
    assert_eq!(
        notice(&t).unwrap().0,
        "search hit BOTTOM, continuing at TOP"
    );
    t.keys("n");
    assert_eq!(cursor(&t), Some(1));
    t.keys("N");
    assert_eq!(cursor(&t), Some(0));
    t.s.notices.clear();
    t.keys("N");
    assert_eq!(cursor(&t), Some(4));
    assert_eq!(
        notice(&t).unwrap().0,
        "search hit TOP, continuing at BOTTOM"
    );
    // After a backward search n goes on backward and N turns around.
    let mut t = colours();
    at(&mut t, 2);
    t.keys("?b");
    t.code(KeyCode::Enter);
    assert_eq!(cursor(&t), Some(1));
    t.keys("n");
    assert_eq!(cursor(&t), Some(0));
    t.keys("N");
    assert_eq!(cursor(&t), Some(1));
}

#[test]
fn a_search_without_a_selection_starts_from_the_top() {
    let mut t = colours();
    t.code(KeyCode::Esc);
    assert_eq!(cursor(&t), None);
    t.keys("/e");
    t.code(KeyCode::Enter);
    assert_eq!(cursor(&t), Some(1), "the first match after the first row");
}

#[test]
fn searches_that_find_nothing_or_cannot_run_say_so() {
    let mut t = colours();
    t.keys("n");
    assert_eq!(notice(&t), Some(("No previous search".into(), true)));
    t.keys("N");
    assert_eq!(notice(&t), Some(("No previous search".into(), true)));
    t.keys("/zzz");
    t.code(KeyCode::Enter);
    assert_eq!(notice(&t), Some(("Pattern not found: zzz".into(), true)));
    // It is remembered, so n tries again with the same outcome.
    t.s.notices.clear();
    t.keys("n");
    assert_eq!(notice(&t), Some(("Pattern not found: zzz".into(), true)));
    // A malformed expression is reported instead of run.
    t.keys("/cpu>");
    t.code(KeyCode::Enter);
    assert_eq!(notice(&t).map(|n| n.1), Some(true));
    assert!(notice(&t).unwrap().0.contains("cannot read"));
    assert_eq!(t.s.mode, Mode::Normal);
    // An empty search does nothing and keeps the last one.
    t.s.notices.clear();
    t.keys("/");
    t.code(KeyCode::Enter);
    assert_eq!(notice(&t), None);
    assert_eq!(t.s.last_search.as_ref().map(|s| s.0.source()), Some("zzz"));
    // A search over a table with no rows has nowhere to go.
    let mut t = colours();
    t.command("filter nomatchatall");
    assert!(t.rows().is_empty());
    t.keys("/blue");
    t.code(KeyCode::Enter);
    assert_eq!(notice(&t), None);
    t.keys("n");
    assert_eq!(notice(&t), None);
}

#[test]
fn typing_a_search_shows_the_error_of_an_incomplete_expression_until_it_is_valid() {
    let mut t = colours();
    t.keys("/cpu>");
    assert!(
        t.s.prompt_error
            .as_deref()
            .is_some_and(|e| e.contains("cannot read"))
    );
    t.keys("5");
    assert_eq!(t.s.prompt_error, None);
    t.code(KeyCode::Esc);
    assert_eq!(t.s.mode, Mode::Normal);
    assert!(t.s.last_search.is_none(), "escape runs nothing");
    // Opening a prompt starts with a clean error line.
    t.keys("/cpu>");
    t.code(KeyCode::Esc);
    t.keys(":");
    assert_eq!(t.s.prompt_error, None);
}

#[test]
fn prompt_editing_keys() {
    let mut t = colours();
    t.keys("/abc def");
    let input = |t: &Session| match &t.s.mode {
        Mode::Search { input, .. } => input.clone(),
        other => panic!("{other:?}"),
    };
    t.press(Key::ctrl('w'));
    assert_eq!(input(&t), "abc ");
    t.press(Key::ctrl('w'));
    assert_eq!(input(&t), "");
    t.keys("xyz uvw");
    t.press(Key::ctrl('u'));
    assert_eq!(input(&t), "");
    t.keys("ab");
    t.code(KeyCode::Backspace);
    assert_eq!(input(&t), "a");
    t.code(KeyCode::Backspace);
    t.code(KeyCode::Backspace);
    assert_eq!(input(&t), "");
    // Other control keys and non-text keys neither type nor leave.
    t.keys("a");
    t.press(Key::ctrl('x'));
    t.code(KeyCode::Tab);
    t.code(KeyCode::Left);
    assert_eq!(input(&t), "a");
    // Trailing blanks do not shield the last word from ctrl-w.
    t.keys("b  ");
    t.press(Key::ctrl('w'));
    assert_eq!(input(&t), "");
}

#[test]
fn the_command_prompt_edits_runs_and_a_backspace_on_nothing_leaves_it() {
    let mut t = Session::new();
    t.keys(":");
    assert_eq!(
        t.s.mode,
        Mode::Command {
            input: String::new()
        }
    );
    t.code(KeyCode::Backspace);
    assert_eq!(t.s.mode, Mode::Normal);
    t.keys(":ab");
    t.code(KeyCode::Backspace);
    assert_eq!(t.s.mode, Mode::Command { input: "a".into() });
    t.press(Key::ctrl('u'));
    assert_eq!(
        t.s.mode,
        Mode::Command {
            input: String::new()
        }
    );
    t.keys("tree");
    t.press(Key::ctrl('w'));
    assert_eq!(
        t.s.mode,
        Mode::Command {
            input: String::new()
        }
    );
    t.press(Key::ctrl('x'));
    assert_eq!(
        t.s.mode,
        Mode::Command {
            input: String::new()
        }
    );
    t.code(KeyCode::Esc);
    assert_eq!(t.s.mode, Mode::Normal);
    assert!(!t.s.tree);
    // Enter runs it and leaves the prompt.
    t.keys(":tree");
    t.code(KeyCode::Enter);
    assert!(t.s.tree);
    assert_eq!(t.s.mode, Mode::Normal);
}

#[test]
fn the_filter_prompt_filters_as_you_type_and_escape_restores_what_was_there() {
    let mut t = colours();
    assert_eq!(t.rows().len(), 5);
    t.keys("Fbl");
    assert_eq!(t.rows().len(), 1);
    t.keys("ue");
    assert_eq!(t.rows().len(), 1);
    t.code(KeyCode::Enter);
    assert_eq!(t.s.mode, Mode::Normal);
    assert_eq!(t.s.location.table().filter.source(), "blue");
    // The prompt starts from the filter in force; escape returns to it.
    t.keys("F");
    assert_eq!(
        t.s.mode,
        Mode::Filter {
            input: "blue".into(),
            original: "blue".into()
        }
    );
    t.press(Key::ctrl('u'));
    assert_eq!(t.rows().len(), 5);
    t.keys("cyan");
    assert_eq!(t.rows().len(), 1);
    t.code(KeyCode::Esc);
    assert_eq!(t.s.location.table().filter.source(), "blue");
    assert_eq!(t.rows().len(), 1);
    // An incomplete expression is reported and the last good filter holds.
    t.keys("F");
    t.press(Key::ctrl('u'));
    t.keys("amber cpu>");
    assert!(t.s.prompt_error.is_some());
    assert_eq!(
        t.s.location.table().filter.source(),
        "amber cpu",
        "the last valid text"
    );
    assert!(t.rows().is_empty());
    t.code(KeyCode::Enter);
    assert_eq!(t.s.prompt_error, None);
    assert_eq!(t.s.location.table().filter.source(), "amber cpu");
    // :nofilter clears; :filter sets; a bad expression is a notice.
    t.command("nofilter");
    assert_eq!(t.rows().len(), 5);
    t.command("f dune");
    assert_eq!(t.rows().len(), 1);
    t.command("nof");
    assert_eq!(t.rows().len(), 5);
    t.command("filter nope>");
    assert_eq!(t.s.location.table().filter.source(), "");
    assert!(notice(&t).is_some_and(|n| n.1));
}

#[test]
fn the_filter_belongs_to_the_focused_table() {
    let mut t = Session::in_view(View::Cpu);
    t.keys("l");
    t.command("filter foo");
    assert_eq!(t.s.location.tables[1].filter.source(), "foo");
    assert_eq!(t.s.location.tables[0].filter.source(), "");
}

#[test]
fn a_selected_row_that_vanishes_passes_the_cursor_to_the_row_that_took_its_place() {
    let mut t = Session::with(vec![
        busy(11, "a", 40.0),
        busy(22, "b", 30.0),
        busy(33, "c", 20.0),
        busy(44, "d", 10.0),
    ]);
    t.select(22);
    t.keys("  ");
    assert_eq!(t.s.selection.len(), 2, "22 and 33 are marked");
    let keep = |t: &mut Session, pids: &[u32]| {
        let nodes = pids.iter().map(|p| busy(*p, "x", 1.0)).collect::<Vec<_>>();
        t.patch(|p| {
            p.nodes.extend(nodes);
            p.complete
                .push(rtop_core::graph::Scope::Nodes(EntityKind::Process));
        });
    };
    // The cursor is on 44 (after the marks); it vanishes, so it moves up.
    keep(&mut t, &[11, 22, 33]);
    assert_eq!(t.selected(), Some(row(33)));
    assert_eq!(t.s.selection.len(), 2);
    // Row 33 goes: its slot is taken by what follows, here nothing: clamped.
    keep(&mut t, &[11, 22]);
    assert_eq!(t.selected(), Some(row(22)));
    assert_eq!(t.s.selection.len(), 1, "the mark of 33 went with it");
    keep(&mut t, &[]);
    assert_eq!(t.selected(), None);
    assert!(t.s.selection.is_empty());
    // A row vanishing from the middle hands over to its follower.
    let mut t = Session::with(vec![
        busy(11, "a", 3.0),
        busy(22, "b", 2.0),
        busy(33, "c", 1.0),
    ]);
    t.select(22);
    t.patch(|p| {
        p.nodes.extend([busy(11, "a", 3.0), busy(33, "c", 1.0)]);
        p.complete
            .push(rtop_core::graph::Scope::Nodes(EntityKind::Process));
    });
    assert_eq!(t.selected(), Some(row(33)));
}

fn family() -> Session {
    // 11 -> 22 -> 33, 11 -> 44.
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes.extend([
            busy(11, "init", 4.0),
            busy(22, "shell", 3.0),
            busy(33, "job", 2.0),
            busy(44, "daemon", 1.0),
        ]);
        for (a, b) in [(11, 22), (22, 33), (11, 44)] {
            p.edge(edge(EdgeKind::ParentOf, pid_id(a), pid_id(b)));
        }
    });
    t.keys("1");
    t.keys("t");
    t
}

fn pids(t: &Session) -> Vec<RowId> {
    t.rows()
}

#[test]
fn the_tree_folds_and_unfolds_branches_one_at_a_time_or_all() {
    let mut t = family();
    assert_eq!(pids(&t), [row(11), row(22), row(33), row(44)]);
    assert_eq!(t.s.focused_rows().depth, [0, 1, 2, 1]);
    t.select(22);
    t.keys("zc");
    assert_eq!(pids(&t), [row(11), row(22), row(44)]);
    t.keys("zo");
    assert_eq!(pids(&t).len(), 4);
    t.keys("zM");
    assert_eq!(pids(&t), [row(11)], "every branch is folded");
    t.keys("zR");
    assert_eq!(pids(&t).len(), 4);
    // With no selected row there is no branch to fold.
    t.code(KeyCode::Esc);
    t.keys("zc");
    assert_eq!(pids(&t).len(), 4);
    assert!(t.s.collapsed.is_empty());
}

#[test]
fn folding_all_skips_rows_that_are_not_entities() {
    // Only tree rows have children, and those are always entities; a row
    // list claiming otherwise must still not fold an entity it does not have.
    let mut t = family();
    let mut rows = t.s.rows[0].clone();
    rows.ids.push(RowId::Seq(1));
    rows.has_children.push(true);
    rows.depth.push(0);
    t.s.rows[0] = rows;
    let collapsed_before = t.s.collapsed.len();
    t.run(Cmd::CollapseAll);
    assert!(t.s.collapsed.len() > collapsed_before);
}

#[test]
fn in_the_inspector_the_fold_commands_fold_its_sections() {
    let mut t = family();
    t.select(11);
    t.code(KeyCode::Enter);
    assert!(t.s.folded.is_empty());
    t.keys("zM");
    assert_eq!(t.s.folded.len(), SECTIONS.len());
    t.keys("zR");
    assert!(t.s.folded.is_empty());
    t.keys("zc");
    assert_eq!(t.s.folded.len(), SECTIONS.len());
    t.keys("zo");
    assert!(t.s.folded.is_empty());
    // Folding the sections does not fold the tree branches.
    assert!(t.s.collapsed.is_empty());
}

#[test]
fn yanking_copies_a_one_line_summary_of_the_row_or_the_inspected_entity() {
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes.extend([
            process(42, "chrome")
                .text("user", "alice")
                .text("state", "sleeping")
                .text("cmdline", "/opt/chrome --type=renderer"),
            process(7, "bare").attr("user", 5u64).attr("state", -3i64),
            process(8, "emptycmd").text("cmdline", ""),
            node(EntityKind::Interface, "eth0", "uplink"),
        ]);
    });
    t.keys("1");
    t.select(42);
    t.take_fx();
    t.keys("y");
    assert_eq!(
        t.take_fx(),
        [Effect::Copy(
            "chrome pid=42 user=alice state=sleeping cmd=/opt/chrome --type=renderer id=process:42:100".into()
        )]
    );
    assert_eq!(notice(&t), Some(("Copied to clipboard".into(), false)));
    // Numbers are shown as numbers; an empty command line is left out.
    t.select(7);
    t.keys("y");
    assert_eq!(
        t.take_fx(),
        [Effect::Copy(
            "bare pid=7 user=5 state=-3 id=process:7:100".into()
        )]
    );
    t.select(8);
    t.keys("y");
    assert_eq!(
        t.take_fx(),
        [Effect::Copy("emptycmd pid=8 id=process:8:100".into())]
    );
    // Without a row, an inspected entity is described; with neither, nothing.
    let mut t = Session::new();
    t.keys("y");
    assert!(t.fx.iter().all(|e| !matches!(e, Effect::Copy(_))));
    assert!(t.s.current_notice().is_none());
    t.s.location = Location::inspecting(View::Processes, pid_id(77));
    t.keys("y");
    assert!(t.take_fx().contains(&Effect::Copy("process:77:100".into())));
}

#[test]
fn only_the_row_under_the_cursor_is_yanked_in_a_relations_page() {
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes.extend([busy(11, "a", 1.0), busy(22, "b", 1.0)]);
        p.edge(edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22)));
    });
    t.keys("1");
    t.select(11);
    t.code(KeyCode::Enter);
    t.take_fx();
    t.keys("y");
    assert_eq!(
        t.take_fx(),
        [Effect::Copy("b pid=22 id=process:22:100".into())]
    );
}

#[test]
fn resizing_updates_the_size_and_marks_the_screen_dirty() {
    let mut t = Session::new();
    t.s.dirty = false;
    t.ev(Event::Resize {
        width: 77,
        height: 33,
    });
    assert_eq!((t.s.width, t.s.height), (77, 33));
    assert!(t.s.dirty);
}
