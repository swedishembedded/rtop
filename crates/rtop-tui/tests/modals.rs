// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for confirming destructive
// operations on live systems without mistakes for its clients. If your team
// needs expertise in safe operator interfaces then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Dialogs: the sort menu, the confirmation of a signal, the signal picker,
//! the context menu and the generated help.

#[allow(dead_code)]
mod common;

use common::*;
use rtop_app::state::{MenuAction, MenuItem, Modal, Target};
use rtop_app::{Hit, SortKey};
use rtop_core::ProcessIdentity;
use rtop_tui::theme;

fn world_with_processes() -> World {
    let mut b = Build::new();
    b.nodes(
        (1..=12)
            .map(|i| process(i, &format!("job{i}"), i as f64))
            .collect(),
    );
    let mut w = world_of(b.g);
    w.keys("1");
    w
}

fn targets(n: u32) -> Vec<Target> {
    (1..=n)
        .map(|pid| Target {
            identity: ProcessIdentity {
                pid,
                start_time_ticks: 1,
            },
            name: format!("job{pid}"),
        })
        .collect()
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_sort_menu_marks_the_active_key_and_the_cursor_and_each_entry_is_a_target() {
    let mut w = world_with_processes();
    w.keys("s?");
    let shot = w.draw(100, 30);
    let modal = shot.hits.modal.expect("the menu registers its area");
    assert_eq!(
        (modal.width, modal.height),
        (36, 13),
        "one line per key and the frame"
    );
    assert!(shot.has("╭ Sort by"));
    assert_eq!(shot.fg_of("╭"), theme::BORDER_FOCUS);
    let keys = rtop_app::Panel::Processes.sort_keys();
    assert_eq!(keys.len(), 11);
    let active = w.s.location.table().sort;
    assert_eq!(active, SortKey::Cpu);
    for (i, k) in keys.iter().enumerate() {
        let y = modal.y + 1 + i as u16;
        let line = shot.line(y);
        assert!(line.contains(k.label()), "{line}");
        assert_eq!(line.contains('●'), *k == active, "{line}");
        assert_eq!(shot.hits.at(modal.x + 2, y), Some(&Hit::MenuItem(i)));
        let cursor = matches!(w.s.modal, Some(Modal::SortMenu { cursor }) if cursor == i);
        assert_eq!(
            shot.bg(modal.x + 2, y) == theme::SELECT_BG,
            cursor,
            "row {i}"
        );
    }
    // The menu is centred and clears what is beneath it.
    assert_eq!(modal.x, (100 - 36) / 2);
    assert_eq!(modal.y, (30 - 13) / 2);
    // Moving the cursor moves the highlight.
    w.keys("j");
    let moved = w.draw(100, 30);
    assert_eq!(moved.bg(modal.x + 2, modal.y + 2), theme::SELECT_BG);
    assert_ne!(moved.bg(modal.x + 2, modal.y + 1), theme::SELECT_BG);
    // On a tiny terminal it shrinks to fit rather than overflowing.
    let small = w.draw(30, 8);
    let r = small.hits.modal.unwrap();
    assert!(
        r.width <= 30 && r.height <= 8 && r.x + r.width <= 30,
        "{r:?}"
    );
}

#[test]
fn confirming_a_signal_names_the_verb_the_targets_and_the_buttons() {
    let mut w = world_with_processes();
    for (name, title, verb) in [
        ("SIGTERM", " Terminate process? ", "Terminate"),
        ("SIGKILL", " Force kill process? ", "Force kill"),
        ("SIGSTOP", " Suspend process? ", "Suspend"),
        ("SIGCONT", " Resume process? ", "Resume"),
        ("SIGHUP", " SIGHUP process? ", "SIGHUP"),
    ] {
        w.s.modal = Some(Modal::Confirm {
            targets: targets(1),
            signal: 15,
            signal_name: name,
        });
        let shot = w.draw(100, 30);
        assert!(shot.has(title), "{title}\n{}", shot.text());
        let flat = norm(&shot.text());
        assert!(
            flat.contains(&format!("y {verb} n Cancel")),
            "{verb}\n{flat}"
        );
        assert!(flat.contains("1 job1"));
        assert!(flat.contains(&format!("{name} is sent through a pidfd")));
        assert_eq!(shot.fg_of(title.trim()), theme::WARN);
        // The two buttons are targets.
        let (yx, yy) = shot.at(" y ");
        assert_eq!(shot.hits.at(yx, yy), Some(&Hit::MenuItem(0)));
        let (nx, ny) = shot.at(" n ");
        assert_eq!(shot.hits.at(nx, ny), Some(&Hit::MenuItem(1)));
        assert_eq!(yy, ny);
    }
    // On a terminal too short for the dialog's text, the buttons keep
    // their row to themselves.
    w.s.modal = Some(Modal::Confirm {
        targets: targets(2),
        signal: 15,
        signal_name: "SIGTERM",
    });
    let shot = w.draw(100, 6);
    let (_, by) = shot.at(" y ");
    let row = shot.line(by);
    let inside = row.split('│').nth(1).unwrap();
    let rest = inside
        .replacen(" y  Terminate ", "", 1)
        .replacen(" n  Cancel ", "", 1);
    assert!(rest.trim().is_empty(), "{}", shot.text());
    // Several targets: plural, and the first eight listed with a count of the rest.
    w.s.modal = Some(Modal::Confirm {
        targets: targets(2),
        signal: 9,
        signal_name: "SIGKILL",
    });
    let shot = w.draw(100, 30);
    assert!(shot.has(" Force kill processes? "));
    assert!(!shot.has("more"));
    for n in [8, 9, 12] {
        w.s.modal = Some(Modal::Confirm {
            targets: targets(n),
            signal: 15,
            signal_name: "SIGTERM",
        });
        let shot = w.draw(100, 30);
        let flat = norm(&shot.text());
        assert!(flat.contains("8 job8"), "{n}");
        assert!(!flat.contains("9 job9"), "{n}: only eight are listed");
        assert_eq!(
            flat.contains(&format!("… and {} more", n - 8)),
            n > 8,
            "{n}"
        );
        let r = shot.hits.modal.unwrap();
        assert_eq!(r.height, n.min(8) as u16 + 6);
    }
}

#[test]
fn the_signal_picker_filters_by_what_is_typed_and_scrolls_with_its_cursor() {
    let mut w = world_with_processes();
    w.s.modal = Some(Modal::Signals {
        targets: targets(1),
        query: String::new(),
        cursor: 0,
    });
    let shot = w.draw(100, 40);
    assert!(shot.has("╭ Send signal to job1 (1) "), "{}", shot.text());
    assert!(shot.has("search: ▏"));
    let flat = norm(&shot.text());
    assert!(flat.contains("SIGHUP 1 "), "{flat}");
    assert_eq!(shot.fg_of("SIGHUP"), theme::TEXT);
}

#[test]
fn the_picker_titles_many_targets_by_count_and_follows_the_cursor_down_the_list() {
    let mut w = world_with_processes();
    w.s.modal = Some(Modal::Signals {
        targets: targets(3),
        query: String::new(),
        cursor: 0,
    });
    assert!(w.draw(100, 40).has("╭ Send signal to 3 processes "));
    // A query narrows the list; a number is matched exactly.
    w.s.modal = Some(Modal::Signals {
        targets: targets(1),
        query: "kill".into(),
        cursor: 0,
    });
    let shot = w.draw(100, 40);
    assert!(shot.has("search: kill▏"));
    let flat = norm(&shot.text());
    assert!(flat.contains("SIGKILL 9"), "{flat}");
    assert!(!flat.contains("SIGHUP"));
    let r = shot.hits.modal.unwrap();
    // The match under the cursor is highlighted.
    let sel: Vec<_> = (r.y..r.y + r.height)
        .filter(|y| shot.bg(r.x + 2, *y) == theme::SELECT_BG)
        .collect();
    assert_eq!(sel.len(), 1);
    assert_eq!(shot.hits.at(r.x + 2, sel[0]), Some(&Hit::MenuItem(0)));
    let last = rtop_app::reducer::filtered_signals("").len() - 1;
    assert!(last > 10);
    // With the cursor far down a long list in a short terminal, the list scrolls to show it
    // and the entries keep their own indices.
    w.s.modal = Some(Modal::Signals {
        targets: targets(1),
        query: String::new(),
        cursor: last,
    });
    let shot = w.draw(100, 12);
    let r = shot.hits.modal.unwrap();
    let sel: Vec<_> = (r.y..r.y + r.height)
        .filter(|y| shot.bg(r.x + 2, *y) == theme::SELECT_BG)
        .collect();
    assert_eq!(sel.len(), 1, "{}", shot.text());
    assert_eq!(shot.hits.at(r.x + 2, sel[0]), Some(&Hit::MenuItem(last)));
    // Height: the list and four lines, at least six, never more than the screen leaves.
    assert!(r.height >= 6 && r.height <= 10, "{r:?}");
    w.s.modal = Some(Modal::Signals {
        targets: targets(1),
        query: "zzzz".into(),
        cursor: 0,
    });
    assert_eq!(w.draw(100, 40).hits.modal.unwrap().height, 6);
}

fn menu_item(label: &str, hint: &'static str) -> MenuItem {
    MenuItem {
        label: label.into(),
        hint,
        action: MenuAction::Inspect,
    }
}

#[test]
fn a_context_menu_opens_at_the_pointer_and_stays_on_screen() {
    let mut w = world_with_processes();
    let items = vec![
        menu_item("Inspect", "Enter"),
        menu_item("Terminate (SIGTERM)", "x"),
        menu_item("Force kill", "X"),
        menu_item("Copy", "y"),
    ];
    let open = |w: &mut World, x, y| {
        w.s.modal = Some(Modal::Context {
            targets: targets(1),
            containers: vec![],
            title: "job1 · PID 1".into(),
            items: items.clone(),
            cursor: 1,
            x,
            y,
        });
        w.draw(100, 30)
    };
    let shot = open(&mut w, 10, 5);
    let r = shot.hits.modal.unwrap();
    // Wide enough for the longest label, its hint and padding.
    assert_eq!((r.x, r.y, r.width, r.height), (10, 5, 19 + 1 + 6, 6));
    assert!(shot.has("╭ job1 · PID 1"));
    assert_eq!(shot.fg_of("Terminate"), theme::BAD);
    assert_eq!(shot.fg_of("Force kill"), theme::BAD);
    assert_eq!(shot.fg_of("Inspect"), theme::TEXT);
    assert_eq!(shot.fg_of("Copy"), theme::TEXT);
    let row = |i: u16| 6 + i;
    assert_eq!(shot.bg(r.x + 2, row(1)), theme::SELECT_BG);
    assert_ne!(shot.bg(r.x + 2, row(0)), theme::SELECT_BG);
    for (i, hint) in ["Enter", "x", "X", "y"].iter().enumerate() {
        let line: String = shot
            .line(row(i as u16))
            .chars()
            .skip(usize::from(r.x))
            .take(usize::from(r.width))
            .collect();
        assert!(line.trim_end_matches(['│', ' ']).ends_with(hint), "{line}");
        assert_eq!(
            shot.hits.at(r.x + 2, row(i as u16)),
            Some(&Hit::MenuItem(i))
        );
    }
    // Opened near the edges it is pushed back inside.
    let shot = open(&mut w, 99, 29);
    let r = shot.hits.modal.unwrap();
    assert_eq!((r.x + r.width, r.y + r.height), (100, 30));
    // A long title widens it.
    w.s.modal = Some(Modal::Context {
        targets: targets(1),
        containers: vec![],
        title: "a-rather-long-process-name - PID 4242".into(),
        items: items.clone(),
        cursor: 0,
        x: 0,
        y: 0,
    });
    assert_eq!(w.draw(100, 30).hits.modal.unwrap().width, 37 + 4);
    // Width is in cells: a title of 37 cells with non-ASCII ones too.
    w.s.modal = Some(Modal::Context {
        targets: targets(1),
        containers: vec![],
        title: "a-rather-long-process-name · PID 4242".into(),
        items: items.clone(),
        cursor: 0,
        x: 0,
        y: 0,
    });
    assert_eq!(w.draw(100, 30).hits.modal.unwrap().width, 37 + 4);
    // An empty menu is just a frame and a terminal narrower than the menu clips it.
    w.s.modal = Some(Modal::Context {
        targets: vec![],
        containers: vec![],
        title: "t".into(),
        items: vec![],
        cursor: 0,
        x: 0,
        y: 0,
    });
    assert_eq!(w.draw(100, 30).hits.modal.unwrap().width, 20);
    let _ = open(&mut w, 0, 0);
    let tiny = w.draw(22, 6);
    assert!(tiny.hits.modal.unwrap().width <= 22);
}

#[test]
fn help_lists_every_binding_in_two_columns_when_wide_and_one_when_narrow() {
    let mut w = world_with_processes();
    w.s.modal = Some(Modal::Help { scroll: 0 });
    let wide = w.draw(120, 40);
    assert!(wide.has("╭ rtop help"));
    assert!(wide.has("j/k scroll · Esc close"));
    assert!(wide.has("Every command is also reachable with the mouse"));
    assert!(wide.has("Filters: chrome · user:root"));
    assert_eq!(wide.fg_of("Filters:"), theme::DIM);
    let r = wide.hits.modal.unwrap();
    assert_eq!(
        (r.width, r.height),
        (110, 38),
        "at most 110 wide, two rows of margin"
    );
    // Group headings are accented; entries pair up side by side.
    assert_eq!(wide.fg_of("Views"), theme::ACCENT);
    let line = wide
        .lines()
        .into_iter()
        .find(|l| l.contains("System overview"))
        .unwrap();
    assert!(line.matches("  ").count() > 2, "{line}");
    assert!(
        wide.lines()
            .iter()
            .any(|l| l.contains("System overview") && l.contains("Processes")),
        "{}",
        wide.text()
    );
    // Narrow: one entry per line, so the same entries need more lines.
    let mut count = |width: u16| {
        let mut seen = std::collections::BTreeSet::new();
        for scroll in (0..200).step_by(5) {
            w.s.modal = Some(Modal::Help { scroll });
            seen.extend(w.draw(width, 30).lines());
        }
        seen.len()
    };
    let (two, one) = (count(100), count(79));
    assert!(one > two, "{one} {two}");
    // Scrolled to the end it shows the commands and values legend, and never scrolls past.
    w.s.modal = Some(Modal::Help { scroll: 10_000 });
    let end = w.draw(120, 40);
    assert!(end.has("Commands: :q  :help"));
    assert!(end.has("Values: 0 measured zero"));
    assert_eq!(end.fg_of("Commands:"), theme::DIM);
    w.s.modal = Some(Modal::Help { scroll: 1 });
    assert_ne!(w.draw(120, 40).line(3), end.line(3));
    // The help of a modest terminal still covers the screen minus its margins.
    let small = w.draw(40, 10);
    let r = small.hits.modal.unwrap();
    assert_eq!((r.width, r.height), (36, 8));
}

#[test]
fn menu_entries_never_spill_outside_their_dialog_and_buttons_sit_at_fixed_offsets() {
    let mut w = world_with_processes();
    // A long list in a short terminal.
    for height in [8, 12, 20] {
        w.s.modal = Some(Modal::Signals {
            targets: targets(1),
            query: String::new(),
            cursor: 3,
        });
        let shot = w.draw(100, height);
        let r = shot.hits.modal.unwrap();
        for (cell, hit) in shot.hits.iter() {
            if matches!(hit, Hit::MenuItem(_)) {
                assert!(
                    cell.y > r.y && cell.y + cell.height < r.y + r.height,
                    "{height}: {cell:?} outside {r:?}"
                );
            }
        }
        assert!(shot.hits.iter().any(|(_, h)| matches!(h, Hit::MenuItem(_))));
    }
    // The buttons of a confirmation: two cells in, and 24 cells in.
    w.s.modal = Some(Modal::Confirm {
        targets: targets(1),
        signal: 15,
        signal_name: "SIGTERM",
    });
    let shot = w.draw(100, 30);
    let r = shot.hits.modal.unwrap();
    let (yx, yy) = shot.at(" y ");
    let (nx, ny) = shot.at(" n ");
    assert_eq!((yx, nx), (r.x + 1 + 2, r.x + 1 + 24));
    assert_eq!((yy, ny), (r.y + r.height - 2, r.y + r.height - 2));
    assert_eq!(shot.hits.at(yx + 19, yy), Some(&Hit::MenuItem(0)));
    assert_eq!(shot.hits.at(yx + 20, yy), None);
    assert_eq!(shot.hits.at(nx + 13, ny), Some(&Hit::MenuItem(1)));
    assert_eq!(shot.hits.at(nx + 14, ny), None);
}

#[test]
fn the_picker_is_as_tall_as_its_list_needs_within_the_screen() {
    let mut w = world_with_processes();
    for query in ["zzzz", "kill", "sigu", "sigt", "sig", ""] {
        let n = rtop_app::reducer::filtered_signals(query).len() as u16;
        for rows in [10u16, 24, 80] {
            w.s.modal = Some(Modal::Signals {
                targets: targets(1),
                query: query.into(),
                cursor: 0,
            });
            let h = w.draw(100, rows).hits.modal.unwrap().height;
            let want = (n + 4).min(rows - 2).max(6);
            assert_eq!(h, want, "{query:?} ({n} signals) in {rows} rows");
        }
    }
}

#[test]
fn context_menu_hints_are_flush_with_the_right_edge() {
    let mut w = world_with_processes();
    w.s.modal = Some(Modal::Context {
        targets: targets(1),
        containers: vec![],
        title: "job1 - PID 1".into(),
        items: vec![menu_item("Inspect", "Enter"), menu_item("Copy", "y")],
        cursor: 0,
        x: 5,
        y: 5,
    });
    let shot = w.draw(100, 30);
    let r = shot.hits.modal.unwrap();
    let line = |i: u16| -> String {
        shot.line(r.y + 1 + i)
            .chars()
            .skip(usize::from(r.x))
            .take(usize::from(r.width))
            .collect()
    };
    assert_eq!(line(0), "│ Inspect  Enter │");
    assert_eq!(line(1), "│ Copy         y │");
}

#[test]
fn confirming_a_container_action_names_it_the_container_and_what_follows() {
    use rtop_app::{WorkloadAction, WorkloadTarget};
    use rtop_core::{ContainerIdentity, ContainerRuntime, EngineScope};
    let mut w = world_with_processes();
    let id = "4c1d9e8f2a7b3c6d5e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d";
    let container =
        ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, id).unwrap();
    let target = WorkloadTarget {
        entity: container.entity_id(),
        container,
        name: "api".into(),
    };
    for (action, title, effect) in [
        (WorkloadAction::Stop, " Stop container? ", "asked to stop"),
        (
            WorkloadAction::Remove,
            " Remove container? ",
            "writable layer are deleted",
        ),
    ] {
        w.s.modal = Some(Modal::ConfirmWorkload {
            targets: vec![target.clone()],
            action,
        });
        let shot = w.draw(100, 30);
        assert!(shot.has(title), "{title}\n{}", shot.text());
        let flat = norm(&shot.text());
        assert!(flat.contains("4c1d9e8f2a7b api"), "{flat}");
        assert!(flat.contains(effect), "{effect}\n{flat}");
        assert!(flat.contains("checked by its full id"), "{flat}");
        let verb = title.trim().split(' ').next().unwrap();
        assert!(flat.contains(&format!("y {verb} n Cancel")), "{flat}");
    }
}
