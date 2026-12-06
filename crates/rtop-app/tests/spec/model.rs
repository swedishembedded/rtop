// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for predictable interface state
// and key bindings that document themselves for its clients. If your team
// needs expertise in modal interface design then you can procure our
// services by sending an email to info@swedishembedded.com.

//! The vocabulary of the application: views, panels, sort keys, key
//! bindings and the plain state they act on.

use crate::support;

use std::time::Duration;

use crate::support::{Session, process};
use rtop_app::keymap::{Resolution, describe, resolve};
use rtop_app::state::{DetailScroll, Location, SECTIONS};
use rtop_app::{AppState, BINDINGS, Cmd, Event, Key, KeyCode, Panel, SortKey, View};
use rtop_core::Timestamp;

#[test]
fn views_are_numbered_titled_and_found_by_name_or_digit() {
    let all = [
        (View::Overview, '0', "Overview", "All"),
        (View::Processes, '1', "Processes", "Proc"),
        (View::Cpu, '2', "CPU", "CPU"),
        (View::Memory, '3', "Memory", "Mem"),
        (View::Storage, '4', "Storage", "Disk"),
        (View::Network, '5', "Network", "Net"),
        (View::Containers, '6', "Containers", "Cont"),
        (View::Gpu, '7', "GPU", "GPU"),
        (View::Security, '8', "Security", "Sec"),
        (View::Sensors, '9', "Sensors", "Sens"),
        (View::Nodes, 'c', "Nodes", "Node"),
    ];
    for (i, (view, key, title, short)) in all.into_iter().enumerate() {
        assert_eq!(view.key(), key);
        assert_eq!(view.title(), title);
        assert_eq!(view.short(), short);
        if view != View::Nodes {
            assert_eq!(view.index(), i);
            assert_eq!(View::from_digit(i as u32), Some(view));
            assert_eq!(View::parse(&i.to_string()), Some(view));
            assert_eq!(View::ALL[i], view);
        }
        assert_eq!(
            View::parse(&title.to_ascii_uppercase()),
            Some(view),
            "{title}"
        );
    }
    assert_eq!(
        View::Nodes.index(),
        View::ALL.len(),
        "the Nodes view has no digit"
    );
    assert_eq!(View::from_digit(10), None);
    assert_eq!(View::parse("10"), None);
    assert_eq!(View::parse("nonsense"), None);
    assert_eq!(View::parse(""), None);
    // A prefix picks the first view that starts with it.
    assert_eq!(View::parse("c"), Some(View::Cpu));
    assert_eq!(View::parse("proc"), Some(View::Processes));
    assert_eq!(View::parse("n"), Some(View::Network));
    assert_eq!(View::parse("nod"), Some(View::Nodes));
}

#[test]
fn every_view_has_its_panels_and_its_default_sort() {
    let table = [
        (View::Overview, vec![Panel::Processes], SortKey::Cpu),
        (View::Processes, vec![Panel::Processes], SortKey::Cpu),
        (View::Cpu, vec![Panel::Cpus, Panel::Processes], SortKey::Cpu),
        (
            View::Memory,
            vec![Panel::Processes, Panel::MemoryModules],
            SortKey::Mem,
        ),
        (
            View::Storage,
            vec![Panel::BlockDevices, Panel::Mounts],
            SortKey::Io,
        ),
        (
            View::Network,
            vec![
                Panel::Communication,
                Panel::Sockets,
                Panel::Interfaces,
                Panel::Rdma,
            ],
            SortKey::Net,
        ),
        (
            View::Containers,
            vec![
                Panel::Containers,
                Panel::Compose,
                Panel::Services,
                Panel::Images,
                Panel::Volumes,
                Panel::Networks,
                Panel::WorkloadEvents,
            ],
            SortKey::Cpu,
        ),
        (
            View::Gpu,
            vec![Panel::Gpus, Panel::GpuClients, Panel::PciDevices],
            SortKey::Gpu,
        ),
        (
            View::Security,
            vec![Panel::Events, Panel::Firewall, Panel::Collectors],
            SortKey::Cpu,
        ),
        (
            View::Sensors,
            vec![Panel::Sensors, Panel::Batteries],
            SortKey::Cpu,
        ),
        (
            View::Nodes,
            vec![Panel::ClusterNodes, Panel::Gpus],
            SortKey::Name,
        ),
    ];
    for (view, panels, sort) in table {
        assert_eq!(view.panels(), panels, "{view:?}");
        assert_eq!(view.default_sort(), sort, "{view:?}");
    }
}

#[test]
fn a_fresh_location_has_one_table_per_panel_and_only_processes_follow_the_view_sort() {
    let l = Location::for_view(View::Cpu);
    assert_eq!(l.tables.len(), 2);
    assert_eq!(l.tables[0].panel, Panel::Cpus);
    assert_eq!(l.tables[0].sort, SortKey::Name, "the panel's own default");
    assert!(!l.tables[0].descending);
    assert_eq!(l.tables[1].panel, Panel::Processes);
    assert_eq!(l.tables[1].sort, SortKey::Cpu);
    assert!(l.tables[1].descending);
    let l = Location::for_view(View::Memory);
    assert_eq!(
        l.tables[0].sort,
        SortKey::Mem,
        "the view's default for processes"
    );
    let l = Location::for_view(View::Storage);
    assert_eq!(l.tables[0].sort, SortKey::Io);
    assert_eq!(l.tables[1].sort, SortKey::Mem);
    assert_eq!((l.focus, l.inspect.is_none()), (0, true));
    // An inspection has a single relationship table in name order.
    let l = Location::inspecting(View::Gpu, support::pid_id(1));
    assert_eq!(l.view, View::Gpu);
    assert_eq!(l.tables.len(), 1);
    assert_eq!(
        (l.tables[0].panel, l.tables[0].sort, l.tables[0].descending),
        (Panel::Relations, SortKey::Name, false)
    );
}

#[test]
fn names_and_pids_start_ascending_and_measures_start_descending() {
    for (sort, descending) in [
        (SortKey::Name, false),
        (SortKey::Pid, false),
        (SortKey::Cpu, true),
        (SortKey::Mem, true),
        (SortKey::Threads, true),
        (SortKey::Age, true),
        (SortKey::Value, true),
    ] {
        let t = rtop_app::state::TableState::new(Panel::Processes, sort);
        assert_eq!(t.descending, descending, "{sort:?}");
        assert_eq!(
            (
                t.selected.clone(),
                t.last_index,
                t.offset.get(),
                t.viewport.get()
            ),
            (None, 0, 0, 20)
        );
    }
}

#[test]
fn the_focused_table_is_clamped_to_the_tables_there_are() {
    let mut l = Location::for_view(View::Cpu);
    l.focus = 99;
    assert_eq!(l.table().panel, Panel::Processes);
    assert_eq!(l.table_mut().panel, Panel::Processes);
    l.focus = 0;
    assert_eq!(l.table().panel, Panel::Cpus);
    l.table_mut().descending = true;
    assert!(l.tables[0].descending);
}

#[test]
fn panels_have_titles_sort_keys_and_a_natural_direction() {
    let titles = [
        (Panel::Processes, "Processes"),
        (Panel::Cpus, "Logical CPUs"),
        (Panel::BlockDevices, "Block devices"),
        (Panel::Mounts, "Filesystems"),
        (Panel::Interfaces, "Interfaces"),
        (Panel::Sockets, "Connections"),
        (Panel::Communication, "Communication"),
        (Panel::Containers, "Containers"),
        (Panel::Services, "Services"),
        (Panel::Gpus, "GPUs & accelerators"),
        (Panel::GpuClients, "Accelerator processes"),
        (Panel::ClusterNodes, "Slurm job nodes"),
        (Panel::Sensors, "Sensors"),
        (Panel::Batteries, "Power"),
        (Panel::Events, "Security & kernel events"),
        (Panel::Firewall, "Firewall rules"),
        (Panel::Collectors, "Telemetry sources"),
        (Panel::Relations, "Relationships"),
    ];
    for (panel, title) in titles {
        assert_eq!(panel.title(), title);
        assert!(!panel.sort_keys().is_empty());
        assert_eq!(panel.default_sort(), panel.sort_keys()[0]);
        assert_eq!(
            panel.default_descending(),
            panel.default_sort() != SortKey::Name,
            "{panel:?}"
        );
    }
    assert!(Panel::Processes.default_descending());
    assert!(!Panel::Relations.default_descending());
    assert_eq!(Panel::Sensors.sort_keys(), [SortKey::Name, SortKey::Value]);
    assert_eq!(Panel::Processes.sort_keys().len(), 11);
}

#[test]
fn sort_keys_are_labelled_and_parsed_by_name_and_short_forms() {
    let all = [
        (SortKey::Cpu, "CPU", &["cpu", "c"][..]),
        (SortKey::Mem, "memory", &["mem", "memory", "rss", "m"]),
        (SortKey::Pss, "proportional memory", &["pss", "p"]),
        (SortKey::Virt, "virtual memory", &["virt", "vsz", "v"]),
        (SortKey::Io, "storage I/O", &["io", "disk", "i"]),
        (SortKey::Net, "network", &["net", "network", "n"]),
        (SortKey::Gpu, "GPU", &["gpu", "g"]),
        (SortKey::Threads, "threads", &["threads", "t"]),
        (SortKey::Age, "age", &["age", "a"]),
        (SortKey::Pid, "PID", &["pid", "d"]),
        (SortKey::Name, "name", &["name"]),
        (SortKey::Value, "value", &["value"]),
    ];
    for (key, label, names) in all {
        assert_eq!(key.label(), label);
        for n in names {
            assert_eq!(SortKey::parse(n), Some(key), "{n}");
            assert_eq!(SortKey::parse(&n.to_uppercase()), Some(key), "{n}");
        }
    }
    for bad in ["", "x", "cpus", "ram"] {
        assert_eq!(SortKey::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn the_detail_panel_scrolls_within_what_the_renderer_drew() {
    let mut d = DetailScroll::default();
    d.by(5);
    assert_eq!(d.offset, 0, "nothing was drawn to scroll");
    d.max.set(10);
    d.by(4);
    d.by(4);
    assert_eq!(d.offset, 8);
    d.by(4);
    assert_eq!(d.offset, 10);
    d.by(-3);
    assert_eq!(d.offset, 7);
    d.by(-100);
    assert_eq!(d.offset, 0);
    assert_eq!(SECTIONS, ["threads", "descriptors", "limits", "namespaces"]);
}

#[test]
fn a_new_state_shows_nothing_until_the_graph_is_read() {
    let s = AppState::new(false);
    assert!(!s.actions_enabled);
    assert!(s.focused_rows().is_empty());
    assert!(s.panel_rows(7).is_empty());
    assert_eq!(s.cursor(), None);
    assert_eq!(s.location.view, View::Overview);
    assert!(!s.quit && s.dirty && !s.paused && !s.emergency && !s.tree);
    assert_eq!((s.width, s.height, s.interval_scale), (120, 40, 1.0));
}

#[test]
fn a_notice_is_shown_for_six_seconds_and_only_the_last_one() {
    let mut s = AppState::new(true);
    s.now = Timestamp::from_millis(10_000);
    s.dirty = false;
    s.notice("first", false);
    assert!(s.dirty);
    s.now = Timestamp::from_millis(11_000);
    s.notice("second", true);
    let shown = |s: &AppState, at_ms: u64| {
        let mut c = AppState::new(true);
        c.notices = s.notices.clone();
        c.now = Timestamp::from_millis(at_ms);
        c.current_notice().map(|n| (n.text.clone(), n.error))
    };
    assert_eq!(shown(&s, 11_000), Some(("second".into(), true)));
    assert_eq!(shown(&s, 16_999), Some(("second".into(), true)));
    assert_eq!(shown(&s, 17_000), None);
    assert!(AppState::new(true).current_notice().is_none());
}

#[test]
fn only_the_latest_thirty_two_notices_are_kept() {
    let mut s = AppState::new(true);
    for i in 0..32 {
        s.notice(format!("n{i}"), false);
    }
    assert_eq!(s.notices.len(), 32);
    assert_eq!(s.notices.front().unwrap().text, "n0");
    s.notice("n32", false);
    assert_eq!(s.notices.len(), 32);
    assert_eq!(s.notices.front().unwrap().text, "n1");
    assert_eq!(s.notices.back().unwrap().text, "n32");
}

#[test]
fn a_tick_redraws_only_when_the_notice_is_about_to_expire() {
    // The notice leaves the screen after six seconds; the redraw that clears
    // it is wanted in the two seconds after that and not again.
    for (age_ms, redraw) in [
        (0, false),
        (5_999, false),
        (6_000, true),
        (7_999, true),
        (8_000, false),
        (60_000, false),
    ] {
        let mut t = Session::new();
        t.now = Timestamp::from_millis(100_000);
        t.s.now = t.now;
        t.s.notice("hello", false);
        t.s.dirty = false;
        t.now = t.now.plus(Duration::from_millis(age_ms));
        t.ev(Event::Tick);
        assert_eq!(t.s.dirty, redraw, "age {age_ms} ms");
    }
    // No notice, nothing to redraw.
    let mut t = Session::new();
    t.s.dirty = false;
    t.ev(Event::Tick);
    assert!(!t.s.dirty);
}

#[test]
fn every_event_updates_the_clock_of_the_state() {
    let mut t = Session::new();
    t.now = Timestamp::from_millis(42_000);
    t.ev(Event::Tick);
    assert_eq!(t.s.now, Timestamp::from_millis(42_000));
    t.patch(|p| p.nodes.push(process(1, "a")));
    assert_eq!(t.s.rows_generation, t.g.generation());
}

#[test]
fn keys_resolve_to_commands_and_prefixes_wait() {
    let r = |pending: &[Key], k: Key| resolve(pending, k);
    assert_eq!(r(&[], Key::ch('j')), Resolution::Cmd(Cmd::Down));
    assert_eq!(
        r(&[], Key::plain(KeyCode::Down)),
        Resolution::Cmd(Cmd::Down)
    );
    assert_eq!(r(&[], Key::ctrl('c')), Resolution::Cmd(Cmd::ForceQuit));
    assert_eq!(
        r(&[], Key::plain(KeyCode::F(10))),
        Resolution::Cmd(Cmd::ForceQuit)
    );
    for prefix in ['g', 's', 'z'] {
        assert_eq!(r(&[], Key::ch(prefix)), Resolution::Pending, "{prefix}");
    }
    assert_eq!(
        r(&[Key::ch('z')], Key::ch('M')),
        Resolution::Cmd(Cmd::CollapseAll)
    );
    assert_eq!(
        r(&[Key::ch('g')], Key::ch('s')),
        Resolution::Cmd(Cmd::SignalMenu)
    );
    assert_eq!(r(&[Key::ch('g')], Key::ch('Q')), Resolution::Unbound);
    assert_eq!(r(&[], Key::ch('Q')), Resolution::Unbound);
    // Control is part of the binding: ctrl-j is not j, ctrl-d is not d.
    assert_eq!(r(&[], Key::ctrl('j')), Resolution::Unbound);
    assert_eq!(r(&[], Key::ch('d')), Resolution::Unbound);
    // Alt is ignored, as terminals report it inconsistently.
    let alt = Key {
        code: KeyCode::Char('j'),
        ctrl: false,
        alt: true,
    };
    assert_eq!(r(&[], alt), Resolution::Cmd(Cmd::Down));
    let alt_ctrl = Key {
        code: KeyCode::Char('d'),
        ctrl: true,
        alt: true,
    };
    assert_eq!(r(&[], alt_ctrl), Resolution::Cmd(Cmd::HalfPageDown));
}

#[test]
fn key_names_read_as_they_are_typed() {
    let cases: Vec<(Vec<Key>, &str)> = vec![
        (vec![Key::ch('g'), Key::ch('g')], "gg"),
        (vec![Key::ctrl('d')], "Ctrl+d"),
        (vec![Key::ch(' ')], "Space"),
        (vec![Key::plain(KeyCode::Enter)], "Enter"),
        (vec![Key::plain(KeyCode::Esc)], "Esc"),
        (vec![Key::plain(KeyCode::Backspace)], "Backspace"),
        (vec![Key::plain(KeyCode::Tab)], "Tab"),
        (vec![Key::plain(KeyCode::BackTab)], "Shift+Tab"),
        (vec![Key::plain(KeyCode::Up)], "↑"),
        (vec![Key::plain(KeyCode::Down)], "↓"),
        (vec![Key::plain(KeyCode::Left)], "←"),
        (vec![Key::plain(KeyCode::Right)], "→"),
        (vec![Key::plain(KeyCode::Home)], "Home"),
        (vec![Key::plain(KeyCode::End)], "End"),
        (vec![Key::plain(KeyCode::PageUp)], "PgUp"),
        (vec![Key::plain(KeyCode::PageDown)], "PgDn"),
        (vec![Key::plain(KeyCode::Delete)], "Del"),
        (vec![Key::plain(KeyCode::F(10))], "F10"),
        (vec![Key::ch('s'), Key::ch('?')], "s?"),
        (vec![], ""),
    ];
    for (keys, text) in cases {
        assert_eq!(describe(&keys), text);
    }
}

#[test]
fn every_binding_is_documented_and_reaches_its_command() {
    for b in BINDINGS {
        assert!(
            !b.help.is_empty() && !b.group.is_empty(),
            "{}",
            describe(b.keys)
        );
        let (last, prefix) = b.keys.split_last().unwrap();
        assert_eq!(
            resolve(prefix, *last),
            Resolution::Cmd(b.cmd),
            "{}",
            describe(b.keys)
        );
        for n in 1..b.keys.len() {
            assert_eq!(
                resolve(&b.keys[..n - 1], b.keys[n - 1]),
                Resolution::Pending
            );
        }
    }
}

#[test]
fn a_view_remembers_which_of_its_other_panels_had_focus_last() {
    let mut t = Session::in_view(View::Containers);
    // Until another panel had focus, the second panel is the one shown beside the first.
    assert_eq!(t.s.location.alternate, 1);
    t.run(Cmd::FocusNext);
    t.run(Cmd::FocusNext);
    t.run(Cmd::FocusNext);
    assert_eq!(t.s.location.table().panel, Panel::Images);
    // Tab past the last panel wraps to the first; the last other panel stays shown beside it.
    t.run(Cmd::FocusNext);
    t.run(Cmd::FocusNext);
    t.run(Cmd::FocusNext);
    t.run(Cmd::FocusNext);
    assert_eq!(t.s.location.focus, 0);
    assert_eq!(
        t.s.location.tables[t.s.location.alternate].panel,
        Panel::WorkloadEvents
    );
    // A click focuses too.
    t.click_row(
        Panel::Volumes,
        rtop_app::RowId::Node(rtop_core::EntityId::host()),
    );
    assert_eq!(
        t.s.location.tables[t.s.location.alternate].panel,
        Panel::Volumes
    );
}

#[test]
fn the_network_views_lower_pane_keeps_the_tab_last_focused() {
    let mut t = Session::in_view(View::Network);
    // Communication and Connections are always shown; Interfaces and RDMA
    // share the lower pane, Interfaces until RDMA had focus.
    assert_eq!(
        t.s.location.tables[t.s.location.alternate].panel,
        Panel::Interfaces
    );
    for _ in 0..3 {
        t.run(Cmd::FocusNext);
    }
    assert_eq!(t.s.location.table().panel, Panel::Rdma);
    // Back to the connections: RDMA stays in the lower pane.
    t.run(Cmd::FocusNext);
    t.run(Cmd::FocusNext);
    assert_eq!(t.s.location.table().panel, Panel::Sockets);
    assert_eq!(
        t.s.location.tables[t.s.location.alternate].panel,
        Panel::Rdma
    );
}
