// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for sending signals to the right
// process, and only that process, for its clients. If your team needs
// expertise in safe process control on Linux then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Choosing processes, confirming and sending signals, and the menus that
//! lead there.

use crate::support::{Session, busy, edge, identity, node, pid_id, process, row};
use rtop_actions::Outcome;
use rtop_app::reducer::filtered_signals;
use rtop_app::state::{MenuAction, Modal, Target};
use rtop_app::{Effect, Event, Key, KeyCode, Mode, Panel, RowId, View};
use rtop_core::{EdgeKind, EntityId, EntityKind};

fn signal_number(name: &str) -> i32 {
    rtop_linux::sys::signals()
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no signal {name}"))
        .number
}

fn three() -> Session {
    Session::with(vec![
        busy(11, "alpha", 30.0),
        busy(22, "beta", 20.0),
        busy(33, "gamma", 10.0),
    ])
}

fn confirm_targets(t: &Session) -> Option<Vec<u32>> {
    match &t.s.modal {
        Some(Modal::Confirm { targets, .. }) => {
            Some(targets.iter().map(|x| x.identity.pid).collect())
        }
        _ => None,
    }
}

fn notice(t: &Session) -> (String, bool) {
    let n = t.s.current_notice().expect("a notice is shown");
    (n.text.clone(), n.error)
}

#[test]
fn force_kill_of_one_process_is_sent_at_once_with_its_identity_and_signal_number() {
    let mut t = three();
    t.select(22);
    t.keys("X");
    assert_eq!(
        t.take_fx()
            .into_iter()
            .filter(|e| matches!(e, Effect::Signal { .. }))
            .collect::<Vec<_>>(),
        [Effect::Signal {
            targets: vec![Target {
                identity: identity(22),
                name: "beta".into()
            }],
            signal: signal_number("SIGKILL"),
            signal_name: "SIGKILL",
        }]
    );
    assert_eq!(notice(&t), ("Sending SIGKILL to beta (22)…".into(), false));
    assert!(t.s.modal.is_none());
}

#[test]
fn termination_is_confirmed_first_and_the_answer_decides() {
    for (answer, sent) in [
        (Key::ch('y'), true),
        (Key::ch('Y'), true),
        (Key::plain(KeyCode::Enter), true),
        (Key::ch('n'), false),
        (Key::ch('q'), false),
        (Key::plain(KeyCode::Esc), false),
    ] {
        let mut t = three();
        t.select(11);
        t.keys("x");
        assert_eq!(confirm_targets(&t), Some(vec![11]));
        assert!(t.signals().is_empty());
        t.press(answer);
        assert!(t.s.modal.is_none());
        if sent {
            assert_eq!(t.signals(), [(vec![11], "SIGTERM")], "{answer:?}");
            assert_eq!(notice(&t).0, "Sending SIGTERM to alpha (11)…");
        } else {
            assert!(t.signals().is_empty(), "{answer:?}");
            assert_eq!(
                notice(&t),
                ("SIGTERM cancelled; nothing was sent".into(), false)
            );
        }
    }
}

#[test]
fn other_keys_leave_the_confirmation_open_and_do_nothing() {
    let mut t = three();
    t.select(11);
    t.keys("x");
    for k in ["j", "x", "X", "1", "t", " "] {
        t.keys(k);
        assert_eq!(confirm_targets(&t), Some(vec![11]), "{k}");
    }
    assert!(t.signals().is_empty());
    assert_eq!(t.s.location.view, View::Processes);
    assert!(!t.s.tree);
}

#[test]
fn f9_is_the_same_confirmed_termination() {
    let mut t = three();
    t.select(11);
    t.code(KeyCode::F(9));
    assert_eq!(confirm_targets(&t), Some(vec![11]));
}

#[test]
fn suspend_and_resume_are_sent_without_confirmation() {
    let mut t = three();
    t.select(33);
    t.keys("gp");
    t.keys("gr");
    assert_eq!(t.signals(), [(vec![33], "SIGSTOP"), (vec![33], "SIGCONT")]);
}

#[test]
fn nothing_selected_or_actions_disabled_is_explained_and_sends_nothing() {
    let mut t = three();
    for k in ["x", "X", "gp", "gr", "gs"] {
        t.keys(k);
        assert_eq!(notice(&t), ("Select a process first".into(), true), "{k}");
        assert!(t.s.modal.is_none(), "{k}");
        assert!(t.signals().is_empty());
        t.s.notices.clear();
    }
    t.select(11);
    t.s.actions_enabled = false;
    for k in ["x", "X", "gp", "gr"] {
        t.keys(k);
        let (text, error) = notice(&t);
        assert!(
            error && text.starts_with("Process actions are disabled"),
            "{k}: {text}"
        );
        assert!(t.s.modal.is_none());
        assert!(t.signals().is_empty());
        t.s.notices.clear();
    }
}

#[test]
fn a_row_that_is_not_a_process_is_no_target() {
    let mut t = Session::new();
    t.patch(|p| p.nodes.push(node(EntityKind::Interface, "eth0", "uplink")));
    t.keys("5");
    t.click_row(
        Panel::Interfaces,
        RowId::Node(EntityId::new(EntityKind::Interface, "eth0")),
    );
    assert!(t.selected().is_some());
    t.keys("X");
    assert_eq!(notice(&t), ("Select a process first".into(), true));
    assert!(t.signals().is_empty());
}

#[test]
fn marked_rows_are_the_targets_whatever_the_cursor_shows_and_many_need_confirming() {
    let mut t = three();
    t.select(11);
    t.keys("  "); // marks 11 and 22; the cursor rests on 33
    assert_eq!(t.selected(), Some(row(33)));
    t.keys("X");
    assert_eq!(confirm_targets(&t), Some(vec![11, 22]));
    assert!(t.signals().is_empty());
    t.keys("y");
    assert_eq!(t.signals(), [(vec![11, 22], "SIGKILL")]);
    assert_eq!(notice(&t).0, "Sending SIGKILL to 2 processes…");
    assert!(t.s.selection.is_empty(), "the marks are spent");
    assert_eq!(t.s.mode, Mode::Normal);
}

#[test]
fn toggling_a_mark_twice_unmarks_it() {
    let mut t = three();
    t.select(11);
    t.keys(" ");
    assert_eq!(t.s.selection.len(), 1);
    t.keys("k");
    assert_eq!(t.selected(), Some(row(11)));
    t.keys(" ");
    assert!(t.s.selection.is_empty());
    assert_eq!(
        t.selected(),
        Some(row(22)),
        "the cursor moves on either way"
    );
    // Without a row under the cursor there is nothing to mark.
    let mut t = three();
    t.keys(" ");
    assert!(t.s.selection.is_empty());
}

#[test]
fn a_visual_range_is_the_target_in_either_direction() {
    for (from, motion, expected) in [
        (11, "jj", vec![11, 22, 33]),
        (33, "kk", vec![11, 22, 33]),
        (22, "j", vec![22, 33]),
        (22, "k", vec![11, 22]),
        (22, "", vec![22]),
    ] {
        let mut t = three();
        t.select(from);
        t.keys("v");
        assert!(matches!(t.s.mode, Mode::Visual { .. }));
        t.keys(motion);
        t.keys("X");
        if expected.len() > 1 {
            assert_eq!(
                confirm_targets(&t),
                Some(expected),
                "from {from} by {motion}"
            );
        } else {
            assert_eq!(t.signals(), [(expected, "SIGKILL")]);
        }
    }
}

#[test]
fn a_range_and_marks_are_one_target_set_without_repeats() {
    let mut t = three();
    t.select(22);
    t.keys(" "); // marks 22, cursor to 33
    t.keys("v");
    t.keys("k"); // range 22..33 on top of the mark of 22
    t.keys("X");
    assert_eq!(confirm_targets(&t), Some(vec![22, 33]));
}

#[test]
fn a_range_whose_anchor_vanished_falls_back_to_the_cursor_row() {
    let mut t = three();
    t.select(22);
    t.keys("v");
    t.keys("j");
    t.patch(|p| {
        p.nodes
            .extend([busy(11, "alpha", 30.0), busy(33, "gamma", 10.0)]);
        p.complete
            .push(rtop_core::graph::Scope::Nodes(EntityKind::Process));
    });
    assert!(matches!(t.s.mode, Mode::Visual { .. }));
    t.keys("X");
    assert_eq!(t.signals(), [(vec![33], "SIGKILL")]);
}

#[test]
fn visual_mode_toggles_and_needs_a_row() {
    let mut t = three();
    t.keys("v");
    assert_eq!(t.s.mode, Mode::Normal, "no row, no range");
    t.select(11);
    t.keys("v");
    assert_eq!(t.s.mode, Mode::Visual { anchor: row(11) });
    t.keys("v");
    assert_eq!(t.s.mode, Mode::Normal);
}

#[test]
fn from_an_inspection_the_target_is_the_process_at_the_other_end_of_the_relation() {
    // 11 is inspected; relations to 22 of every kind, plus a device.
    let gpu = EntityId::new(EntityKind::Gpu, "0");
    let process_kinds = [
        EdgeKind::CommunicatesWith,
        EdgeKind::UsesGpu,
        EdgeKind::OwnsSocket,
        EdgeKind::ParentOf,
        EdgeKind::MemberOf,
    ];
    for kind in EdgeKind::ALL {
        for outgoing in [true, false] {
            let mut t = Session::new();
            t.patch(|p| {
                p.nodes
                    .extend([process(11, "centre"), process(22, "other")]);
                let (a, b) = if outgoing {
                    (pid_id(11), pid_id(22))
                } else {
                    (pid_id(22), pid_id(11))
                };
                p.edge(edge(*kind, a, b));
            });
            t.keys("1");
            t.select(11);
            t.code(KeyCode::Enter);
            assert_eq!(t.s.location.table().panel, Panel::Relations);
            t.keys("X");
            let expected = if process_kinds.contains(kind) { 22 } else { 11 };
            assert_eq!(
                t.signals(),
                [(vec![expected], "SIGKILL")],
                "{kind:?} outgoing={outgoing}"
            );
        }
    }
    // A relation to a device is no process: the inspected one is the target.
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes
            .extend([process(11, "centre"), node(EntityKind::Gpu, "0", "card")]);
        p.edge(edge(EdgeKind::UsesGpu, pid_id(11), gpu.clone()));
    });
    t.keys("1");
    t.select(11);
    t.code(KeyCode::Enter);
    t.keys("X");
    assert_eq!(t.signals(), [(vec![11], "SIGKILL")]);
}

#[test]
fn relation_rows_leading_to_one_process_are_that_process_once() {
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes
            .extend([process(11, "centre"), process(22, "other")]);
        p.edge(edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22)));
        p.edge(edge(EdgeKind::ParentOf, pid_id(11), pid_id(22)));
    });
    t.keys("1");
    t.select(11);
    t.code(KeyCode::Enter);
    t.keys("  ");
    assert_eq!(t.s.selection.len(), 2);
    t.keys("X");
    assert_eq!(t.signals(), [(vec![22], "SIGKILL")]);
}

#[test]
fn an_inspected_process_missing_from_the_graph_is_still_a_target_by_pid() {
    let mut t = three();
    t.s.location = rtop_app::state::Location::inspecting(View::Processes, pid_id(77));
    t.keys("X");
    assert_eq!(
        notice(&t),
        ("Sending SIGKILL to pid 77 (77)…".into(), false)
    );
    assert_eq!(t.signals(), [(vec![77], "SIGKILL")]);
}

#[test]
fn the_outcome_of_a_signal_is_reported_and_failure_is_an_error() {
    let mut t = three();
    let target = |pid, name: &str| Target {
        identity: identity(pid),
        name: name.into(),
    };
    for (outcome, text, error) in [
        (Outcome::Exited, "SIGTERM → alpha (11): exited", false),
        (
            Outcome::Delivered,
            "SIGTERM → alpha (11): signal delivered",
            false,
        ),
        (
            Outcome::PermissionDenied,
            "SIGTERM → alpha (11): permission denied",
            true,
        ),
        (
            Outcome::Failed("boom".into()),
            "SIGTERM → alpha (11): failed: boom",
            true,
        ),
    ] {
        t.ev(Event::ActionDone {
            target: target(11, "alpha"),
            signal_name: "SIGTERM",
            outcome,
        });
        assert_eq!(notice(&t), (text.into(), error));
    }
}

#[test]
fn any_signal_can_be_chosen_from_the_menu_by_name_description_or_number() {
    // What the menu offers for a query (spec: name, description or number).
    let names = |q: &str| {
        filtered_signals(q)
            .iter()
            .map(|s| s.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(filtered_signals("").len(), rtop_linux::sys::signals().len());
    assert!(names("kill").contains(&"SIGKILL"));
    assert!(names("KiLL").contains(&"SIGKILL"));
    assert!(!names("kill").contains(&"SIGTERM"));
    // Only the description says this.
    assert_eq!(names("unconditionally"), ["SIGKILL"]);
    // Only the number says this (15 is SIGTERM, whose name and text lack it).
    assert!(names(&signal_number("SIGTERM").to_string()).contains(&"SIGTERM"));
    assert!(!names("15").contains(&"SIGKILL"));
    assert!(names("zzzz").is_empty());
}

#[test]
fn the_signal_menu_filters_as_you_type_and_sends_the_highlighted_signal() {
    let mut t = three();
    t.select(11);
    t.keys("gs");
    assert!(
        matches!(&t.s.modal, Some(Modal::Signals { query, cursor: 0, targets }) if query.is_empty() && targets.len() == 1)
    );
    t.keys("usr");
    assert!(matches!(&t.s.modal, Some(Modal::Signals { query, .. }) if query == "usr"));
    // Down moves along the filtered list, never past its end.
    t.code(KeyCode::Down);
    t.code(KeyCode::Down);
    t.code(KeyCode::Down);
    let list = filtered_signals("usr");
    assert_eq!(list.len(), 2);
    match &t.s.modal {
        Some(Modal::Signals { cursor, .. }) => assert_eq!(*cursor, 1),
        other => panic!("{other:?}"),
    }
    t.code(KeyCode::Up);
    t.code(KeyCode::Up);
    assert!(matches!(&t.s.modal, Some(Modal::Signals { cursor: 0, .. })));
    t.code(KeyCode::Down);
    // Editing the query puts the cursor back on the first match.
    t.keys("2");
    assert!(matches!(&t.s.modal, Some(Modal::Signals { cursor: 0, query, .. }) if query == "usr2"));
    t.code(KeyCode::Backspace);
    t.press(Key::ctrl('u'));
    assert!(matches!(&t.s.modal, Some(Modal::Signals { query, .. }) if query.is_empty()));
    t.keys("usr1");
    t.code(KeyCode::Enter);
    assert!(t.s.modal.is_none());
    assert_eq!(t.signals(), [(vec![11], "SIGUSR1")]);
    // The letters j, k and q are text here, not movement or closing keys.
    t.keys("gs");
    t.keys("jkq");
    assert!(matches!(&t.s.modal, Some(Modal::Signals { query, .. }) if query == "jkq"));
}

#[test]
fn the_signal_menu_ignores_enter_without_a_match_and_closes_on_escape() {
    let mut t = three();
    t.select(11);
    t.keys("gs");
    t.keys("nosuchsignal");
    t.code(KeyCode::Enter);
    assert!(matches!(&t.s.modal, Some(Modal::Signals { .. })));
    assert!(t.signals().is_empty());
    t.code(KeyCode::Esc);
    assert!(t.s.modal.is_none());
    assert!(t.signals().is_empty());
}

#[test]
fn a_signal_chosen_for_several_processes_is_confirmed_first() {
    let mut t = three();
    t.select(11);
    t.keys("  ");
    t.keys("gs");
    t.keys("hup");
    t.code(KeyCode::Enter);
    assert_eq!(confirm_targets(&t), Some(vec![11, 22]));
    match &t.s.modal {
        Some(Modal::Confirm {
            signal,
            signal_name,
            ..
        }) => {
            assert_eq!((*signal, *signal_name), (signal_number("SIGHUP"), "SIGHUP"));
        }
        other => panic!("{other:?}"),
    }
    t.keys("y");
    assert_eq!(t.signals(), [(vec![11, 22], "SIGHUP")]);
}

#[test]
fn the_signal_command_takes_names_with_or_without_prefix_and_numbers() {
    // (argument, expected modal/send)
    for (arg, name, confirmed) in [
        ("usr1", "SIGUSR1", false),
        ("SIGUSR1", "SIGUSR1", false),
        ("sigusr1", "SIGUSR1", false),
        ("hup", "SIGHUP", false),
        ("term", "SIGTERM", true),
        ("kill", "SIGKILL", true),
        ("9", "SIGKILL", true),
        ("1", "SIGHUP", false),
    ] {
        for command in ["signal", "kill", "sig"] {
            let mut t = three();
            t.select(11);
            t.command(&format!("{command} {arg}"));
            if confirmed {
                assert_eq!(confirm_targets(&t), Some(vec![11]), "{command} {arg}");
                t.keys("y");
            }
            assert_eq!(t.signals(), [(vec![11], name)], "{command} {arg}");
        }
    }
}

#[test]
fn the_signal_command_rejects_unknown_signals_and_opens_the_menu_without_argument() {
    let mut t = three();
    t.select(11);
    t.command("signal frobnicate");
    assert_eq!(notice(&t), ("Unknown signal 'frobnicate'".into(), true));
    assert!(t.s.modal.is_none());
    t.command("signal 9999");
    assert_eq!(notice(&t), ("Unknown signal '9999'".into(), true));
    t.command("kill");
    assert!(matches!(&t.s.modal, Some(Modal::Signals { .. })));
    assert!(t.signals().is_empty());
    // With no process chosen the menu cannot open.
    let mut t = three();
    t.command("kill");
    assert_eq!(notice(&t), ("Select a process first".into(), true));
}

#[test]
fn the_action_menu_lists_what_the_target_allows_and_each_item_acts() {
    let mut t = three();
    t.select(22);
    t.keys("m");
    let (title, items, x, y) = match &t.s.modal {
        Some(Modal::Context {
            title, items, x, y, ..
        }) => (title.clone(), items.clone(), *x, *y),
        other => panic!("{other:?}"),
    };
    assert_eq!(title, "beta · PID 22");
    assert_eq!((x, y), (120 / 3, 40 / 3));
    let actions: Vec<MenuAction> = items.iter().map(|i| i.action.clone()).collect();
    assert_eq!(
        actions,
        [
            MenuAction::Inspect,
            MenuAction::ShowRelations,
            MenuAction::Yank,
            MenuAction::Signal("SIGSTOP"),
            MenuAction::Signal("SIGCONT"),
            MenuAction::Signal("SIGTERM"),
            MenuAction::SignalMenu,
            MenuAction::Signal("SIGKILL"),
        ]
    );
    // Every item is reached by moving down and chosen with Enter.
    let choose = |index: usize| {
        let mut t = three();
        t.select(22);
        t.keys("m");
        for _ in 0..index {
            t.code(KeyCode::Down);
        }
        t.code(KeyCode::Enter);
        t
    };
    assert_eq!(choose(0).s.location.inspect, Some(pid_id(22)));
    assert_eq!(choose(1).s.location.inspect, Some(pid_id(22)));
    let mut yank = choose(2);
    assert!(yank.take_fx().iter().any(|e| matches!(e, Effect::Copy(_))));
    assert_eq!(choose(3).signals(), [(vec![22], "SIGSTOP")]);
    assert_eq!(choose(4).signals(), [(vec![22], "SIGCONT")]);
    let term = choose(5);
    assert_eq!(confirm_targets(&term), Some(vec![22]));
    assert!(
        matches!(&choose(6).s.modal, Some(Modal::Signals { targets, .. }) if targets.len() == 1)
    );
    assert_eq!(choose(7).signals(), [(vec![22], "SIGKILL")]);
}

#[test]
fn the_action_menu_titles_name_what_it_acts_on() {
    let title = |t: &Session| match &t.s.modal {
        Some(Modal::Context { title, items, .. }) => (title.clone(), items.len()),
        other => panic!("{other:?}"),
    };
    // Several processes.
    let mut t = three();
    t.select(11);
    t.keys("  ");
    t.keys("m");
    assert_eq!(title(&t), ("2 processes".into(), 8));
    // A row that is no process: its label, and only the entries that apply.
    let mut t = Session::new();
    t.patch(|p| p.nodes.push(node(EntityKind::Interface, "eth0", "uplink")));
    t.keys("5");
    t.click_row(
        Panel::Interfaces,
        RowId::Node(EntityId::new(EntityKind::Interface, "eth0")),
    );
    t.keys("m");
    assert_eq!(title(&t), ("uplink".into(), 3));
    // Nothing at all.
    let mut t = three();
    t.keys("m");
    assert_eq!(title(&t), ("Actions".into(), 3));
    // An event row without a subject has no label either.
    let mut t = three();
    t.keys("8");
    t.s.location.table_mut().selected = Some(RowId::Seq(5));
    t.keys("m");
    assert_eq!(title(&t), ("Actions".into(), 3));
}

#[test]
fn the_action_menu_places_itself_by_the_terminal_size() {
    let mut t = three();
    t.ev(Event::Resize {
        width: 90,
        height: 31,
    });
    assert_eq!((t.s.width, t.s.height), (90, 31));
    t.select(11);
    t.keys("m");
    assert!(matches!(
        &t.s.modal,
        Some(Modal::Context { x: 30, y: 10, .. })
    ));
}

#[test]
fn menus_move_within_their_entries_and_close_on_escape_or_q() {
    let cursor = |t: &Session| match &t.s.modal {
        Some(Modal::Context { cursor, .. } | Modal::SortMenu { cursor }) => *cursor,
        other => panic!("{other:?}"),
    };
    for open in ["m", "s?"] {
        let mut t = three();
        t.select(11);
        t.keys(open);
        let last = match &t.s.modal {
            Some(Modal::Context { items, .. }) => items.len() - 1,
            Some(Modal::SortMenu { .. }) => t.s.location.table().panel.sort_keys().len() - 1,
            other => panic!("{other:?}"),
        };
        t.keys("k");
        assert_eq!(cursor(&t), 0, "stops at the top");
        t.keys("j");
        t.code(KeyCode::Down);
        assert_eq!(cursor(&t), 2);
        t.keys("k");
        t.code(KeyCode::Up);
        assert_eq!(cursor(&t), 0);
        for _ in 0..30 {
            t.keys("j");
        }
        assert_eq!(cursor(&t), last, "stops at the bottom");
        // Control keys are not movement, and other letters do nothing.
        t.press(Key::ctrl('j'));
        t.press(Key {
            code: KeyCode::Down,
            ctrl: true,
            alt: false,
        });
        t.keys("x");
        assert_eq!(cursor(&t), last);
        assert!(t.signals().is_empty());
        t.keys("q");
        assert!(t.s.modal.is_none(), "{open}");
        t.keys(open);
        t.code(KeyCode::Esc);
        assert!(t.s.modal.is_none(), "{open}");
    }
}

#[test]
fn the_sort_menu_sorts_by_the_chosen_key_and_choosing_the_current_one_reverses_it() {
    let mut t = three();
    t.keys("s?");
    t.keys("j"); // second key: memory
    t.code(KeyCode::Enter);
    assert!(t.s.modal.is_none());
    assert_eq!(t.s.location.table().sort, rtop_app::SortKey::Mem);
    assert!(t.s.location.table().descending);
    t.keys("s?");
    t.code(KeyCode::Down);
    t.code(KeyCode::Enter);
    assert!(!t.s.location.table().descending, "same key again reverses");
    // Past the end clamps to the last key.
    t.keys("s?");
    for _ in 0..40 {
        t.code(KeyCode::Down);
    }
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.table().sort, rtop_app::SortKey::Name);
}

#[test]
fn help_scrolls_and_closes_and_leaves_the_rest_alone() {
    let scroll = |t: &Session| match &t.s.modal {
        Some(Modal::Help { scroll }) => *scroll,
        other => panic!("{other:?}"),
    };
    let mut t = three();
    t.code(KeyCode::F(1));
    assert_eq!(scroll(&t), 0);
    t.keys("k");
    t.code(KeyCode::Up);
    assert_eq!(scroll(&t), 0, "does not scroll above the top");
    t.keys("j");
    t.code(KeyCode::Down);
    assert_eq!(scroll(&t), 2);
    t.code(KeyCode::PageDown);
    assert_eq!(scroll(&t), 12);
    t.keys(" ");
    assert_eq!(scroll(&t), 22);
    t.code(KeyCode::PageUp);
    assert_eq!(scroll(&t), 12);
    t.code(KeyCode::PageUp);
    t.code(KeyCode::PageUp);
    assert_eq!(scroll(&t), 0);
    t.press(Key::ctrl('j'));
    t.keys("x1");
    assert_eq!(scroll(&t), 0);
    assert_eq!(t.s.location.view, View::Processes);
    for close in [
        Key::plain(KeyCode::Esc),
        Key::ch('q'),
        Key::plain(KeyCode::F(1)),
    ] {
        t.code(KeyCode::F(1));
        t.press(close);
        assert!(t.s.modal.is_none(), "{close:?}");
    }
    t.command("help");
    assert!(matches!(t.s.modal, Some(Modal::Help { .. })));
}

#[test]
fn quitting_works_from_everywhere() {
    for setup in ["gs", "x", "m", "s?", "/", ":", "F", "g", "v", "?"] {
        for quit in [Key::ctrl('c'), Key::plain(KeyCode::F(10))] {
            let mut t = three();
            t.select(11);
            t.keys(setup);
            t.press(quit);
            assert!(t.s.quit, "{setup} then {quit:?}");
            assert!(t.s.modal.is_none());
            assert_eq!(t.s.mode, Mode::Normal);
            assert!(t.s.pending_keys.is_empty());
            assert!(t.fx.contains(&Effect::Quit));
            assert!(t.signals().is_empty());
        }
    }
}

#[test]
fn a_confirmation_survives_the_table_reordering_under_it() {
    let mut t = three();
    t.select(33);
    t.keys("x");
    t.patch(|p| p.nodes.push(busy(33, "gamma", 99.0)));
    assert_eq!(confirm_targets(&t), Some(vec![33]));
    t.keys("y");
    assert_eq!(t.signals(), [(vec![33], "SIGTERM")]);
}

#[test]
fn a_menu_cursor_beyond_its_entries_chooses_nothing_and_keeps_the_menu() {
    // The cursor is kept in range by the movement keys; a state built any
    // other way must still not index past the list.
    let mut t = three();
    t.select(22);
    t.keys("m");
    match &mut t.s.modal {
        Some(Modal::Context { cursor, .. }) => *cursor = 99,
        other => panic!("{other:?}"),
    }
    t.code(KeyCode::Enter);
    assert!(t.signals().is_empty());
    assert!(matches!(t.s.modal, Some(Modal::Context { cursor: 99, .. })));
    let mut t = three();
    let sort = t.s.location.table().sort;
    t.s.modal = Some(Modal::SortMenu { cursor: 99 });
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.table().sort, sort);
    assert_eq!(t.s.modal, Some(Modal::SortMenu { cursor: 99 }));
}

#[test]
fn enter_on_a_signal_menu_that_offers_nothing_changes_nothing() {
    let mut t = three();
    t.select(11);
    let before = Modal::Signals {
        targets: vec![],
        query: "zzz".into(),
        cursor: 3,
    };
    t.s.modal = Some(before.clone());
    t.code(KeyCode::Enter);
    assert_eq!(t.s.modal, Some(before));
    assert!(t.signals().is_empty());
}
