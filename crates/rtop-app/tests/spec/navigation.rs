// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for navigating large live systems
// without losing your place for its clients. If your team needs expertise in
// terminal user interface state machines then you can procure our services
// by sending an email to info@swedishembedded.com.

//! Moving between views, entities and the places visited before.

use crate::support;

use crate::support::{Session, busy, edge, edge_row, identity, node, pid_id, process, row};
use rtop_app::state::{Detail, Location};
use rtop_app::{Cmd, Effect, Event, Hit, Key, KeyCode, MouseAction, Panel, RowId, SortKey, View};
use rtop_collectors::inspect::ProcessDetail;
use rtop_core::{
    CollectorId, EdgeKind, EntityId, EntityKind, EventCategory, ProcessIdentity, Severity,
    TelemetryEvent, Timestamp,
};
use rtop_linux::KernelError;

fn three() -> Session {
    Session::with(vec![
        busy(11, "alpha", 30.0),
        busy(22, "beta", 20.0),
        busy(33, "gamma", 10.0),
    ])
}

fn detail_of(pid: u32) -> Box<ProcessDetail> {
    Box::new(ProcessDetail {
        identity: identity(pid),
        exe: Err(KernelError::NotFound),
        cwd: Err(KernelError::NotFound),
        memory: Err(KernelError::NotFound),
        threads: vec![],
        threads_truncated: false,
        fds: Err(KernelError::NotFound),
        fds_truncated: false,
        limits: Err(KernelError::NotFound),
        oom_score: None,
        wchan: None,
        namespaces: vec![],
    })
}

fn inspects(fx: &[Effect]) -> Vec<Option<u32>> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Inspect(p) => Some(p.map(|p| p.pid)),
            _ => None,
        })
        .collect()
}

#[test]
fn back_and_forward_walk_the_places_visited_and_a_new_move_drops_the_forward_ones() {
    let mut t = Session::new();
    t.keys("2");
    t.keys("3");
    assert_eq!(t.s.location.view, View::Memory);
    t.press(Key::ctrl('o'));
    assert_eq!(t.s.location.view, View::Cpu);
    t.press(Key::ctrl('o'));
    assert_eq!(t.s.location.view, View::Overview);
    t.press(Key::ctrl('i'));
    t.press(Key::ctrl('i'));
    assert_eq!(t.s.location.view, View::Memory);
    // Nothing further forward: stays put, says nothing.
    t.press(Key::ctrl('i'));
    assert_eq!(t.s.location.view, View::Memory);
    t.press(Key::ctrl('o'));
    t.keys("5");
    assert_eq!(t.s.location.view, View::Network);
    t.press(Key::ctrl('i'));
    assert_eq!(
        t.s.location.view,
        View::Network,
        "forward history was dropped"
    );
    // The commands do the same.
    t.command("back");
    assert_eq!(t.s.location.view, View::Cpu);
    t.command("forward");
    assert_eq!(t.s.location.view, View::Network);
}

#[test]
fn going_back_past_the_start_says_so() {
    let mut t = Session::new();
    t.press(Key::ctrl('o'));
    assert_eq!(t.notice(), Some(("Already at the oldest location", false)));
    assert_eq!(t.s.location.view, View::Overview);
    // The back button of the mouse is the same command.
    let mut t = Session::new();
    t.keys("4");
    t.mouse(MouseAction::Click(Hit::Back));
    assert_eq!(t.s.location.view, View::Overview);
    t.mouse(MouseAction::Click(Hit::Back));
    assert!(
        t.s.current_notice().is_none(),
        "the mouse button is silent at the start"
    );
}

#[test]
fn the_back_history_keeps_the_hundred_latest_places() {
    let mut t = Session::new();
    // Alternate between two views: every key press is one move.
    for i in 0..100 {
        t.keys(if i % 2 == 0 { "1" } else { "0" });
    }
    assert_eq!(t.s.back.len(), 100);
    assert_eq!(t.s.back[0].view, View::Overview, "nothing dropped yet");
    t.keys("1");
    assert_eq!(t.s.back.len(), 100);
    assert_eq!(
        t.s.back[0].view,
        View::Processes,
        "the oldest place was dropped"
    );
    t.keys("0");
    assert_eq!(t.s.back.len(), 100);
}

#[test]
fn a_view_remembers_its_sort_and_filter_and_its_own_key_does_nothing() {
    let mut t = three();
    t.keys("sm");
    t.command("filter alpha");
    assert_eq!(t.rows().len(), 1);
    t.keys("2");
    assert_eq!(t.s.location.view, View::Cpu);
    t.keys("1");
    assert_eq!(t.s.location.table().sort, SortKey::Mem);
    assert_eq!(t.s.location.table().filter.source(), "alpha");
    // Pressing the key of the view already shown is not a move.
    let before = t.s.back.len();
    t.keys("1");
    assert_eq!(t.s.back.len(), before);
    assert!(t.s.forward.is_empty());
}

#[test]
fn leaving_an_inspection_for_a_view_goes_to_the_view_as_it_was() {
    let mut t = three();
    t.keys("sm");
    t.select(11);
    t.code(KeyCode::Enter);
    assert!(t.s.location.inspect.is_some());
    // The same view key is a move here: the inspection is not a view.
    let moves = t.s.back.len();
    t.keys("1");
    assert_eq!(t.s.location.inspect, None);
    assert_eq!(t.s.location.view, View::Processes);
    assert_eq!(t.s.location.table().panel, Panel::Processes);
    assert_eq!(t.s.location.table().sort, SortKey::Mem, "as it was");
    assert_eq!(t.selected(), Some(row(11)));
    assert_eq!(t.s.back.len(), moves + 1);
}

#[test]
fn enter_inspects_the_row_and_escape_returns_with_the_selection_intact() {
    let mut t = three();
    t.select(22);
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, Some(pid_id(22)));
    assert_eq!(inspects(&t.fx), [Some(22)]);
    t.take_fx();
    t.code(KeyCode::Esc);
    assert_eq!(t.s.location.inspect, None);
    assert_eq!(t.selected(), Some(row(22)));
    assert_eq!(inspects(&t.fx), [None]);
    // Without a selection Enter has nothing to open.
    let mut t = three();
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, None);
    assert!(t.fx.iter().all(|e| !matches!(e, Effect::Inspect(_))));
}

#[test]
fn a_row_opens_the_entity_it_leads_to() {
    // Communication edge 11 -> 22, seen from the network view.
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes.extend([process(11, "a"), process(22, "b")]);
        p.edge(edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22)));
    });
    t.keys("5");
    let e = edge_row(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22));
    t.click_row(Panel::Communication, e.clone());
    // From a table an edge leads to its source ...
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, Some(pid_id(11)));
    // ... and from an inspected end to the other end, in both directions.
    assert_eq!(
        t.selected(),
        Some(e.clone()),
        "the first relation is selected"
    );
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, Some(pid_id(22)));
    assert_eq!(t.selected(), Some(e));
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, Some(pid_id(11)));
}

#[test]
fn an_edge_row_unrelated_to_the_inspected_entity_leads_to_its_source() {
    // Not reachable by events (relationship rows are always incident to the
    // inspected entity), but the rule is defined for any row.
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes
            .extend([process(11, "a"), process(22, "b"), process(33, "c")]);
        p.edge(edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22)));
    });
    t.s.location = Location::inspecting(View::Network, pid_id(33));
    t.s.location.tables[0].selected =
        Some(edge_row(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22)));
    t.run(Cmd::Open);
    assert_eq!(t.s.location.inspect, Some(pid_id(11)));
}

#[test]
fn an_edge_from_an_entity_to_itself_reopens_it_without_new_inspection() {
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes.push(process(11, "a"));
        p.edge(edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(11)));
    });
    t.keys("1");
    t.select(11);
    t.code(KeyCode::Enter);
    t.ev(Event::Detail(Ok(detail_of(11))));
    assert!(matches!(t.s.detail, Some(Detail::Ready(_))));
    t.take_fx();
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, Some(pid_id(11)));
    assert_eq!(t.s.back.len(), 3, "it is a move like any other");
    assert!(
        inspects(&t.fx).is_empty(),
        "the same process is not inspected again"
    );
    assert!(
        matches!(t.s.detail, Some(Detail::Ready(_))),
        "its detail stays"
    );
    // A failed inspection of the same process is likewise kept.
    t.ev(Event::Detail(Err((identity(11), "gone".into()))));
    t.code(KeyCode::Enter);
    assert!(matches!(&t.s.detail, Some(Detail::Failed(i, m)) if i.pid == 11 && m == "gone"));
    assert!(inspects(&t.fx).is_empty());
}

#[test]
fn an_event_row_opens_its_first_subject_when_it_is_still_known() {
    let mut t = Session::new();
    let event = |msg: &str, subjects: Vec<EntityId>| {
        let mut e = TelemetryEvent::new(
            Timestamp(1),
            Severity::Info,
            EventCategory::Kernel,
            CollectorId("k"),
            msg,
        );
        e.subjects = subjects;
        e
    };
    let gone_gpu = EntityId::new(EntityKind::Gpu, "9");
    t.patch(|p| {
        p.nodes
            .extend([process(11, "a"), node(EntityKind::Gpu, "0", "card")]);
        p.events = vec![
            event("first", vec![pid_id(11), pid_id(22)]),
            event("nobody", vec![]),
            event("vanished gpu", vec![gone_gpu.clone()]),
            event("vanished process", vec![pid_id(44)]),
            event("a gpu", vec![EntityId::new(EntityKind::Gpu, "0")]),
        ];
    });
    t.keys("8");
    assert_eq!(t.s.location.table().panel, Panel::Events);
    let open = |t: &mut Session, seq: u64| {
        t.click_row(Panel::Events, RowId::Seq(seq));
        t.code(KeyCode::Enter);
    };
    open(&mut t, 0);
    assert_eq!(t.s.location.inspect, Some(pid_id(11)));
    t.code(KeyCode::Esc);
    // An event without subjects leads nowhere and says nothing.
    open(&mut t, 1);
    assert_eq!(t.s.location.inspect, None);
    assert!(t.s.current_notice().is_none());
    // An entity gone from the graph is reported, except a process, whose
    // identity alone is enough to open its page.
    open(&mut t, 2);
    assert_eq!(t.s.location.inspect, None);
    assert_eq!(t.notice(), Some(("gpu:9 is not currently observed", true)));
    open(&mut t, 3);
    assert_eq!(t.s.location.inspect, Some(pid_id(44)));
    t.code(KeyCode::Esc);
    // A known device opens.
    open(&mut t, 4);
    assert_eq!(
        t.s.location.inspect,
        Some(EntityId::new(EntityKind::Gpu, "0"))
    );
}

#[test]
fn rows_with_no_entity_open_nothing() {
    let mut t = Session::new();
    t.patch(|p| {
        p.events = vec![TelemetryEvent::new(
            Timestamp(1),
            Severity::Info,
            EventCategory::Kernel,
            CollectorId("k"),
            "older",
        )];
    });
    t.s.rows_generation = 0;
    t.keys("8");
    // An event older than the oldest still held (sequence below the number
    // dropped) has no subject to find.
    t.s.location.table_mut().selected = Some(RowId::Seq(0));
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, None);
    t.s.location.table_mut().selected = Some(RowId::Seq(77));
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, None);
    t.s.location.table_mut().selected = Some(RowId::Collector("k"));
    t.code(KeyCode::Enter);
    assert_eq!(t.s.location.inspect, None);
}

#[test]
fn the_inspector_follows_the_process_and_ignores_answers_for_others() {
    let mut t = three();
    t.select(11);
    t.code(KeyCode::Enter);
    assert!(matches!(&t.s.detail, Some(Detail::Loading(i)) if i.pid == 11));
    // Answers about another process are not for this page.
    t.ev(Event::Detail(Ok(detail_of(22))));
    t.ev(Event::Detail(Err((identity(22), "x".into()))));
    assert!(matches!(&t.s.detail, Some(Detail::Loading(i)) if i.pid == 11));
    t.ev(Event::Detail(Ok(detail_of(11))));
    assert!(matches!(&t.s.detail, Some(Detail::Ready(d)) if d.identity.pid == 11));
    t.ev(Event::Detail(Err((identity(11), "denied".into()))));
    assert!(matches!(&t.s.detail, Some(Detail::Failed(i, m)) if i.pid == 11 && m == "denied"));
    // Same pid, different start time: a recycled PID is another process.
    let recycled = ProcessIdentity {
        pid: 11,
        start_time_ticks: 999,
    };
    t.ev(Event::Detail(Err((recycled, "x".into()))));
    assert!(matches!(&t.s.detail, Some(Detail::Failed(_, m)) if m == "denied"));
    // Leaving the page drops the detail; a late answer is ignored.
    t.code(KeyCode::Esc);
    assert!(t.s.detail.is_none());
    t.ev(Event::Detail(Ok(detail_of(11))));
    assert!(t.s.detail.is_none());
}

#[test]
fn moving_to_another_process_asks_for_its_detail_and_a_stale_page_is_replaced() {
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes.extend([process(11, "a"), process(22, "b")]);
        p.edge(edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22)));
    });
    t.keys("1");
    t.select(11);
    t.code(KeyCode::Enter);
    t.ev(Event::Detail(Ok(detail_of(11))));
    t.take_fx();
    // Follow the relation: the page of 11 (ready) gives way to 22.
    t.code(KeyCode::Enter);
    assert_eq!(inspects(&t.fx), [Some(22)]);
    assert!(matches!(&t.s.detail, Some(Detail::Loading(i)) if i.pid == 22));
    t.take_fx();
    // Back to 11 from a loading page of 22.
    t.press(Key::ctrl('o'));
    assert_eq!(inspects(&t.fx), [Some(11)]);
    t.ev(Event::Detail(Err((identity(11), "x".into()))));
    t.take_fx();
    // Forward to 22 from a failed page of 11.
    t.press(Key::ctrl('i'));
    assert_eq!(inspects(&t.fx), [Some(22)]);
}

#[test]
fn a_ready_detail_is_refreshed_on_every_third_graph_change() {
    let mut t = three();
    t.select(11);
    t.code(KeyCode::Enter);
    // Still loading: nothing to refresh.
    for _ in 0..4 {
        t.patch(|_| {});
    }
    assert!(inspects(&t.fx).len() == 1, "only the initial request");
    t.ev(Event::Detail(Ok(detail_of(11))));
    t.take_fx();
    t.patch(|_| {});
    t.patch(|_| {});
    assert!(inspects(&t.fx).is_empty());
    t.patch(|_| {});
    assert_eq!(inspects(&t.fx), [Some(11)]);
    t.take_fx();
    t.patch(|_| {});
    t.patch(|_| {});
    assert!(inspects(&t.fx).is_empty(), "the count starts over");
    t.patch(|_| {});
    assert_eq!(inspects(&t.fx), [Some(11)]);
}

#[test]
fn escape_and_q_leave_an_inspection_but_quit_at_the_root() {
    let mut t = three();
    t.select(11);
    t.code(KeyCode::Enter);
    t.keys("q");
    assert_eq!(t.s.location.inspect, None);
    assert!(!t.s.quit);
    t.keys("q");
    assert!(t.s.quit);
    assert!(t.fx.contains(&Effect::Quit));
}

#[test]
fn q_in_an_inspection_with_nowhere_to_return_quits() {
    // After a hundred moves the first places are forgotten; an inspection can
    // then be the oldest place left, and q has no page to go back to.
    let mut t = three();
    t.s.back.clear();
    t.s.location = Location::inspecting(View::Processes, pid_id(11));
    t.keys("q");
    assert!(t.s.quit);
}

#[test]
fn escape_deselects_at_the_root_after_clearing_everything_else() {
    let mut t = three();
    t.select(11);
    t.keys(" ");
    assert!(!t.s.selection.is_empty());
    t.code(KeyCode::Esc);
    assert!(t.s.selection.is_empty());
    assert_eq!(t.selected(), Some(row(22)), "only the marks were cleared");
    t.keys("v");
    assert!(matches!(t.s.mode, rtop_app::Mode::Visual { .. }));
    t.code(KeyCode::Esc);
    assert_eq!(t.s.mode, rtop_app::Mode::Normal);
    assert!(t.selected().is_some());
    t.code(KeyCode::Esc);
    assert_eq!(t.selected(), None);
    // And at the very bottom of the stack Escape is harmless.
    t.code(KeyCode::Esc);
    assert_eq!(t.selected(), None);
}

#[test]
fn a_half_typed_key_sequence_is_abandoned_by_escape_before_anything_else() {
    let mut t = three();
    t.select(11);
    t.keys("g");
    assert_eq!(t.s.pending_keys.len(), 1);
    t.code(KeyCode::Esc);
    assert!(t.s.pending_keys.is_empty());
    assert_eq!(t.selected(), Some(row(11)), "the selection was not touched");
    // An unknown continuation also abandons it.
    t.keys("gQ");
    assert!(t.s.pending_keys.is_empty());
    // The command itself, given a pending prefix, clears the other state too.
    t.keys(" ");
    t.s.pending_keys.push(Key::ch('g'));
    t.run(Cmd::Cancel);
    assert!(t.s.selection.is_empty());
    assert_eq!(t.s.mode, rtop_app::Mode::Normal);
}

#[test]
fn views_subscribe_only_to_the_collection_they_show() {
    let all = [
        (View::Overview, (true, false, false)),
        (View::Processes, (true, false, false)),
        (View::Cpu, (false, false, false)),
        (View::Memory, (false, false, false)),
        (View::Storage, (true, false, false)),
        (View::Network, (false, true, false)),
        (View::Containers, (false, true, false)),
        (View::Gpu, (false, false, true)),
        (View::Security, (false, true, false)), // its firewall table ranks by network
        (View::Sensors, (false, false, false)),
        (View::Nodes, (false, false, true)), // its accelerator table ranks by GPU use
    ];
    for (view, (io, sockets, gpu)) in all {
        let mut t = Session::new();
        t.take_fx();
        t.s.subscriptions = (false, false, false);
        t.s.location = Location::for_view(view);
        t.ev(Event::Tick);
        let want = (io, sockets, gpu);
        assert_eq!(t.s.subscriptions, want, "{view:?}");
        let sent: Vec<_> =
            t.fx.iter()
                .filter(|e| matches!(e, Effect::Subscribe { .. }))
                .collect();
        if want == (false, false, false) {
            assert!(sent.is_empty(), "{view:?}");
        } else {
            assert_eq!(
                sent,
                [&Effect::Subscribe {
                    process_io: io,
                    socket_owners: sockets,
                    gpu_clients: gpu
                }],
                "{view:?}"
            );
        }
    }
}

#[test]
fn sorting_by_a_costly_measure_subscribes_to_it_in_any_view() {
    let mut t = Session::in_view(View::Memory);
    assert_eq!(t.s.subscriptions, (false, false, false));
    for (keys, want) in [
        ("si", (true, false, false)),
        ("sn", (false, true, false)),
        ("sg", (false, false, true)),
        ("sm", (false, false, false)),
    ] {
        t.take_fx();
        t.keys(keys);
        assert_eq!(t.s.subscriptions, want, "{keys}");
    }
    // Nothing changed, nothing is sent again.
    t.take_fx();
    t.keys("sm");
    assert!(t.fx.iter().all(|e| !matches!(e, Effect::Subscribe { .. })));
}

#[test]
fn inspecting_a_process_subscribes_to_everything_and_a_device_only_to_gpu_clients() {
    let mut t = Session::in_view(View::Memory);
    t.patch(|p| {
        p.nodes
            .extend([process(11, "a"), node(EntityKind::Gpu, "0", "card")]);
    });
    t.select(11);
    t.take_fx();
    t.code(KeyCode::Enter);
    assert_eq!(t.s.subscriptions, (true, true, true));
    t.code(KeyCode::Esc);
    assert_eq!(t.s.subscriptions, (false, false, false));
    t.s.location = Location::inspecting(View::Memory, EntityId::new(EntityKind::Gpu, "0"));
    t.ev(Event::Tick);
    assert_eq!(t.s.subscriptions, (false, false, true));
    t.s.location = Location::inspecting(View::Memory, EntityId::new(EntityKind::Interface, "e"));
    t.ev(Event::Tick);
    assert_eq!(t.s.subscriptions, (false, false, false));
}

#[test]
fn history_samples_once_a_second_and_forgets_what_is_no_longer_watched() {
    use rtop_core::Metric;
    let mut t = Session::new();
    let series = |t: &Session, id: &EntityId, k: &'static str| {
        t.s.history.get(&(id.clone(), k)).and_then(|s| s.latest())
    };
    let cpu = EntityId::new(EntityKind::LogicalCpu, "0");
    let eth = EntityId::new(EntityKind::Interface, "eth0");
    let disk = EntityId::new(EntityKind::BlockDevice, "sda");
    let gpu = EntityId::new(EntityKind::Gpu, "0");
    let mut n = rtop_core::NodeUpdate::new(EntityKind::Host, EntityId::host())
        .metric("cpu_usage_percent", Metric::f64(10.0))
        .metric("not_a_graph_series", Metric::f64(1.0));
    n.push_metric("memory_used_percent", Metric::f64(20.0));
    t.patch(|p| {
        p.nodes.push(n);
        p.nodes.push(
            support::node(EntityKind::LogicalCpu, "0", "cpu0")
                .metric("cpu_usage_percent", Metric::f64(33.0)),
        );
        p.nodes.push(
            support::node(EntityKind::Interface, "eth0", "eth0")
                .metric("rx_bytes_per_second", Metric::f64(5.0))
                .metric("unlisted", Metric::f64(5.0)),
        );
        p.nodes.push(
            support::node(EntityKind::BlockDevice, "sda", "sda")
                .metric("write_bytes_per_second", Metric::f64(6.0)),
        );
        p.nodes.push(
            support::node(EntityKind::Gpu, "0", "card")
                .metric("gpu_usage_percent", Metric::f64(77.0)),
        );
    });
    let host = EntityId::host();
    assert_eq!(series(&t, &host, "cpu_usage_percent"), Some(10.0));
    assert_eq!(series(&t, &host, "memory_used_percent"), Some(20.0));
    assert_eq!(series(&t, &host, "not_a_graph_series"), None);
    assert_eq!(series(&t, &cpu, "cpu_usage_percent"), Some(33.0));
    assert_eq!(series(&t, &eth, "rx_bytes_per_second"), Some(5.0));
    assert_eq!(series(&t, &eth, "unlisted"), None);
    assert_eq!(
        series(&t, &eth, "tx_bytes_per_second"),
        None,
        "only reported metrics"
    );
    assert_eq!(series(&t, &disk, "write_bytes_per_second"), Some(6.0));
    assert_eq!(series(&t, &gpu, "gpu_usage_percent"), Some(77.0));
    // Within a second of the last sample nothing more is recorded.
    t.advance(std::time::Duration::from_millis(949));
    t.patch(|p| {
        p.nodes.push(
            rtop_core::NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric("cpu_usage_percent", Metric::f64(11.0)),
        );
    });
    assert_eq!(series(&t, &host, "cpu_usage_percent"), Some(10.0));
    t.advance(std::time::Duration::from_millis(1));
    t.patch(|p| {
        p.nodes.push(
            rtop_core::NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric("cpu_usage_percent", Metric::f64(12.0)),
        );
    });
    assert_eq!(series(&t, &host, "cpu_usage_percent"), Some(12.0));
    // A disk that disappears takes its series with it; the others stay.
    t.advance(std::time::Duration::from_secs(1));
    t.patch(|p| {
        p.complete
            .push(rtop_core::graph::Scope::Nodes(EntityKind::BlockDevice));
    });
    assert_eq!(series(&t, &disk, "write_bytes_per_second"), None);
    assert_eq!(series(&t, &cpu, "cpu_usage_percent"), Some(33.0));
}

#[test]
fn the_inspected_entity_keeps_all_its_series_and_loses_them_when_left() {
    use rtop_core::Metric;
    let mut t = Session::new();
    t.patch(|p| {
        p.nodes
            .push(busy(11, "a", 5.0).metric("rss_bytes", Metric::u64(7)));
    });
    t.keys("1");
    t.select(11);
    t.code(KeyCode::Enter);
    t.advance(std::time::Duration::from_secs(2));
    t.patch(|_| {});
    let key = |k: &'static str| (pid_id(11), k);
    assert!(t.s.history.get(&key("rss_bytes")).is_some());
    assert!(t.s.history.get(&key("cpu_usage_percent")).is_some());
    // The entity vanished while inspected: the page keeps what it had.
    t.advance(std::time::Duration::from_secs(2));
    t.patch(|p| {
        p.complete
            .push(rtop_core::graph::Scope::Nodes(EntityKind::Process));
    });
    assert!(t.s.history.get(&key("rss_bytes")).is_some());
    // Back to the table: process series are not kept for the table.
    t.code(KeyCode::Esc);
    t.advance(std::time::Duration::from_secs(2));
    t.patch(|_| {});
    assert!(t.s.history.get(&key("rss_bytes")).is_none());
    assert!(t.s.history.get(&key("cpu_usage_percent")).is_none());
}

#[test]
fn moving_between_tables_never_starts_or_stops_an_inspection() {
    let mut t = three();
    t.keys("2");
    t.keys("3");
    t.press(Key::ctrl('o'));
    t.press(Key::ctrl('i'));
    assert!(inspects(&t.fx).is_empty(), "{:?}", t.fx);
    assert!(t.s.detail.is_none());
    assert_eq!(t.s.detail_age, 0);
}
