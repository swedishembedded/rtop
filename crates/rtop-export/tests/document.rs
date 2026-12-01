// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for exposing system telemetry as
// stable, scriptable machine-readable interfaces for its clients. If your
// team needs expertise in observability data contracts then you can procure
// our services by sending an email to info@swedishembedded.com.

//! The structure of the `--stats` document built from a graph: which keys
//! exist, their order, and when optional parts appear.

use std::time::Duration;

use rtop_core::{
    CollectorId, CollectorState, CollectorStatus, EdgeKind, EdgeUpdate, EntityId, EntityKind,
    EventCategory, Evidence, GraphPatch, Metric, NodeUpdate, Severity, SystemGraph, TelemetryEvent,
    Timestamp, Unavailable, Value,
};
use rtop_export::{Doc, ExportOptions, SCHEMA_VERSION, document};

const COLLECTOR: CollectorId = CollectorId("fixture");

fn s(text: &str) -> Doc {
    Doc::Str(text.to_owned())
}

fn map(entries: Vec<(&str, Doc)>) -> Doc {
    Doc::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn field<'a>(d: &'a Doc, key: &str) -> Option<&'a Doc> {
    match d {
        Doc::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn keys(d: &Doc) -> Vec<&str> {
    match d {
        Doc::Map(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
        other => panic!("not a map: {other:?}"),
    }
}

fn item(d: &Doc, index: usize) -> &Doc {
    match d {
        Doc::List(items) => &items[index],
        other => panic!("not a list: {other:?}"),
    }
}

fn export(g: &SystemGraph) -> Doc {
    document(
        g,
        ExportOptions {
            sample_window_ms: 250,
        },
    )
}

fn process(n: u32) -> EntityId {
    EntityId::new(EntityKind::Process, format_args!("{n}:1"))
}

fn status(state: CollectorState) -> CollectorStatus {
    CollectorStatus {
        state,
        ..CollectorStatus::pending(Duration::from_secs(1))
    }
}

fn apply(g: &mut SystemGraph, sequence: u64, f: impl FnOnce(&mut GraphPatch)) {
    let mut p = GraphPatch::new(COLLECTOR, sequence, Timestamp(sequence));
    f(&mut p);
    g.apply(p);
}

#[test]
fn an_empty_graph_exports_the_fixed_header_and_empty_sections() {
    let d = export(&SystemGraph::default());
    assert_eq!(
        keys(&d),
        [
            "schema_version",
            "generator",
            "sample_window_ms",
            "complete",
            "nodes",
            "edges",
            "events",
            "collectors"
        ]
    );
    assert_eq!(
        field(&d, "schema_version"),
        Some(&Doc::UInt(SCHEMA_VERSION))
    );
    assert_eq!(
        field(&d, "generator"),
        Some(&s(concat!("rtop ", env!("CARGO_PKG_VERSION"))))
    );
    assert_eq!(field(&d, "sample_window_ms"), Some(&Doc::UInt(250)));
    assert_eq!(field(&d, "complete"), Some(&Doc::Bool(true)));
    for empty in ["nodes", "edges", "events", "collectors"] {
        let want = if empty == "collectors" {
            Doc::Map(vec![])
        } else {
            Doc::List(vec![])
        };
        assert_eq!(field(&d, empty), Some(&want), "{empty}");
    }
}

#[test]
fn complete_is_true_only_while_every_collector_delivers_data() {
    let cases = [
        (CollectorState::Available, true),
        (CollectorState::Degraded, true),
        (CollectorState::Pending, false),
        (CollectorState::Stale, false),
        (CollectorState::Blocked, false),
        (CollectorState::Unavailable, false),
        (CollectorState::Disabled, false),
    ];
    for (state, complete) in cases {
        let mut g = SystemGraph::default();
        g.set_collector_status(CollectorId("good"), status(CollectorState::Available));
        g.set_collector_status(CollectorId("other"), status(state));
        assert_eq!(
            field(&export(&g), "complete"),
            Some(&Doc::Bool(complete)),
            "{state:?}"
        );
    }
}

#[test]
fn nodes_carry_identity_then_attributes_then_metric_sections_in_order() {
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        p.node(
            NodeUpdate::new(EntityKind::Process, process(1))
                .attr("name", "a\x1bb")
                .attr("threads", 4u64)
                .attr("nice", -5i64)
                .attr("alive", true)
                .metric("cpu_percent", Metric::Valid(Value::F64(1.23456)))
                .metric("rss_bytes", Metric::Valid(Value::U64(4096)))
                .metric("delta_count", Metric::Valid(Value::I64(-3)))
                .metric("guess_ratio", Metric::Estimated(Value::F64(0.5)))
                .metric(
                    "secret_bytes",
                    Metric::Unavailable(Unavailable::PermissionDenied),
                ),
        );
    });
    let d = export(&g);
    let node = item(field(&d, "nodes").unwrap(), 0);
    assert_eq!(
        node,
        &map(vec![
            ("id", s("process:1:1")),
            ("kind", s("process")),
            ("alive", Doc::Bool(true)),
            ("name", s("a\\x1bb")),
            ("nice", Doc::Int(-5)),
            ("threads", Doc::UInt(4)),
            (
                "metrics",
                map(vec![
                    ("cpu_percent", Doc::Float(1.235)),
                    ("delta_count", Doc::Int(-3)),
                    ("guess_ratio", Doc::Float(0.5)),
                    ("rss_bytes", Doc::UInt(4096)),
                    ("secret_bytes", Doc::Null),
                ])
            ),
            (
                "unavailable",
                map(vec![("secret_bytes", s("permission_denied"))])
            ),
            ("estimated", Doc::List(vec![s("guess_ratio")])),
        ])
    );
}

#[test]
fn float_metrics_are_rounded_to_three_decimals() {
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        p.node(
            NodeUpdate::new(EntityKind::Process, process(1))
                .metric("a_ratio", Metric::Valid(Value::F64(2.0004)))
                .metric("b_ratio", Metric::Valid(Value::F64(2.0006)))
                .metric("c_ratio", Metric::Valid(Value::F64(-0.0014)))
                .metric("d_ratio", Metric::Valid(Value::F64(1234.5678))),
        );
    });
    let d = export(&g);
    let node = item(field(&d, "nodes").unwrap(), 0);
    assert_eq!(
        field(node, "metrics"),
        Some(&map(vec![
            ("a_ratio", Doc::Float(2.0)),
            ("b_ratio", Doc::Float(2.001)),
            ("c_ratio", Doc::Float(-0.001)),
            ("d_ratio", Doc::Float(1234.568)),
        ]))
    );
}

#[test]
fn attributes_named_like_document_fields_never_shadow_them() {
    const RESERVED: [&str; 11] = [
        "id",
        "kind",
        "source",
        "target",
        "evidence",
        "resolved",
        "metrics",
        "unavailable",
        "stale",
        "estimated",
        "first_seen_ms",
    ];
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        let mut node = NodeUpdate::new(EntityKind::Process, process(1)).attr("legit", "kept");
        let mut edge = EdgeUpdate::new(
            EdgeKind::ParentOf,
            process(1),
            process(2),
            Evidence::Inferred,
        )
        .attr("legit", "kept");
        for key in RESERVED {
            node.push_attr(key, "shadow");
            edge = edge.attr(key, "shadow");
        }
        p.node(node);
        p.edge(edge);
    });
    let d = export(&g);
    let node = item(field(&d, "nodes").unwrap(), 0);
    assert_eq!(
        node,
        &map(vec![
            ("id", s("process:1:1")),
            ("kind", s("process")),
            ("legit", s("kept")),
        ])
    );
    let edge = item(field(&d, "edges").unwrap(), 0);
    assert_eq!(
        edge,
        &map(vec![
            ("kind", s("parent_of")),
            ("source", s("process:1:1")),
            ("target", s("process:2:1")),
            ("evidence", s("inferred")),
            ("resolved", Doc::Bool(false)),
            ("legit", s("kept")),
        ])
    );
}

fn edge_between<'a>(d: &'a Doc, source: &str, target: &str) -> &'a Doc {
    let Some(Doc::List(edges)) = field(d, "edges") else {
        panic!("no edges");
    };
    edges
        .iter()
        .find(|e| field(e, "source") == Some(&s(source)) && field(e, "target") == Some(&s(target)))
        .unwrap_or_else(|| panic!("no edge {source} -> {target}"))
}

#[test]
fn edges_are_resolved_only_when_both_endpoints_exist() {
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        p.node(NodeUpdate::new(EntityKind::Process, process(1)));
        p.node(NodeUpdate::new(EntityKind::Process, process(2)));
        let edge = |from, to| {
            EdgeUpdate::new(
                EdgeKind::ParentOf,
                process(from),
                process(to),
                Evidence::Inferred,
            )
        };
        p.edge(edge(1, 2).metric("lag_seconds", Metric::Valid(Value::U64(2))));
        p.edge(edge(2, 9));
        p.edge(edge(8, 2));
        p.edge(edge(8, 9));
    });
    let d = export(&g);
    let resolved = |a: &str, b: &str| field(edge_between(&d, a, b), "resolved").cloned();
    assert_eq!(
        resolved("process:1:1", "process:2:1"),
        Some(Doc::Bool(true))
    );
    assert_eq!(
        resolved("process:2:1", "process:9:1"),
        Some(Doc::Bool(false))
    );
    assert_eq!(
        resolved("process:8:1", "process:2:1"),
        Some(Doc::Bool(false))
    );
    assert_eq!(
        resolved("process:8:1", "process:9:1"),
        Some(Doc::Bool(false))
    );
    assert_eq!(
        field(edge_between(&d, "process:1:1", "process:2:1"), "metrics"),
        Some(&map(vec![("lag_seconds", Doc::UInt(2))]))
    );
}

#[test]
fn metrics_are_listed_stale_only_when_their_collector_is_stale_and_they_have_a_value() {
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        p.node(
            NodeUpdate::new(EntityKind::Process, process(1))
                .metric("v_count", Metric::Valid(Value::U64(1)))
                .metric("e_count", Metric::Estimated(Value::U64(2)))
                .metric("u_count", Metric::Unavailable(Unavailable::Removed)),
        );
    });
    // Unknown collector: nothing is stale.
    let node = |g: &SystemGraph| item(field(&export(g), "nodes").unwrap(), 0).clone();
    assert_eq!(field(&node(&g), "stale"), None);
    g.set_collector_status(COLLECTOR, status(CollectorState::Available));
    assert_eq!(field(&node(&g), "stale"), None);
    g.set_collector_status(COLLECTOR, status(CollectorState::Degraded));
    assert_eq!(field(&node(&g), "stale"), None);
    for state in [
        CollectorState::Stale,
        CollectorState::Blocked,
        CollectorState::Disabled,
    ] {
        g.set_collector_status(COLLECTOR, status(state));
        let n = node(&g);
        assert_eq!(
            field(&n, "stale"),
            Some(&Doc::List(vec![s("e_count"), s("v_count")])),
            "{state:?}"
        );
        assert_eq!(field(&n, "estimated"), Some(&Doc::List(vec![s("e_count")])));
        assert_eq!(
            field(&n, "unavailable"),
            Some(&map(vec![("u_count", s("removed"))]))
        );
    }
}

#[test]
fn empty_metric_sections_are_omitted() {
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        p.node(NodeUpdate::new(EntityKind::Process, process(1)));
        p.node(
            NodeUpdate::new(EntityKind::Process, process(2))
                .metric("v_count", Metric::Valid(Value::U64(1))),
        );
    });
    let d = export(&g);
    let nodes = field(&d, "nodes").unwrap();
    assert_eq!(keys(item(nodes, 0)), ["id", "kind"]);
    assert_eq!(keys(item(nodes, 1)), ["id", "kind", "metrics"]);
}

#[test]
fn events_lead_with_whole_second_wall_time_when_known_and_list_subjects_when_present() {
    let mut g = SystemGraph::default();
    apply(&mut g, 1, |p| {
        let plain = TelemetryEvent::new(
            Timestamp(1),
            Severity::Info,
            EventCategory::Kernel,
            COLLECTOR,
            "boot\x1b",
        );
        let mut timed = TelemetryEvent::new(
            Timestamp(2),
            Severity::Critical,
            EventCategory::Oom,
            COLLECTOR,
            "killed",
        );
        timed.wall_time = Some(1_700_000_000.75);
        timed.subjects = vec![process(1), process(2)];
        let mut negative = TelemetryEvent::new(
            Timestamp(3),
            Severity::Warning,
            EventCategory::Device,
            COLLECTOR,
            "odd",
        );
        negative.wall_time = Some(-0.5);
        p.events = vec![plain, timed, negative];
    });
    let d = export(&g);
    let events = field(&d, "events").unwrap();
    assert_eq!(
        item(events, 0),
        &map(vec![
            ("severity", s("info")),
            ("category", s("kernel")),
            ("source", s("fixture")),
            ("message", s("boot\\x1b")),
        ])
    );
    assert_eq!(
        item(events, 1),
        &map(vec![
            ("unix_time", Doc::Float(1_700_000_000.0)),
            ("severity", s("critical")),
            ("category", s("oom")),
            ("source", s("fixture")),
            ("message", s("killed")),
            (
                "subjects",
                Doc::List(vec![s("process:1:1"), s("process:2:1")])
            ),
        ])
    );
    assert_eq!(field(item(events, 2), "unix_time"), Some(&Doc::Float(-1.0)));
}

#[test]
fn collector_entries_show_optional_fields_only_when_they_have_content() {
    let mut g = SystemGraph::default();
    g.set_collector_status(CollectorId("bare"), status(CollectorState::Pending));
    g.set_collector_status(
        CollectorId("busy"),
        CollectorStatus {
            reason: Some(Unavailable::PermissionDenied),
            detail: Some("no \u{1b}access".to_owned()),
            last_duration: Some(Duration::from_micros(12_360)),
            samples: 7,
            failures: 1,
            ..status(CollectorState::Degraded)
        },
    );
    g.set_collector_status(
        CollectorId("fast"),
        CollectorStatus {
            last_duration: Some(Duration::from_millis(250)),
            samples: 3,
            failures: 0,
            ..status(CollectorState::Available)
        },
    );
    let d = export(&g);
    let collectors = field(&d, "collectors").unwrap();
    assert_eq!(keys(collectors), ["bare", "busy", "fast"]);
    assert_eq!(
        field(collectors, "bare"),
        Some(&map(vec![
            ("status", s("pending")),
            ("samples", Doc::UInt(0))
        ]))
    );
    assert_eq!(
        field(collectors, "busy"),
        Some(&map(vec![
            ("status", s("degraded")),
            ("reason", s("permission_denied")),
            ("detail", s("no \\x1baccess")),
            ("duration_ms", Doc::Float(12.4)),
            ("samples", Doc::UInt(7)),
            ("failures", Doc::UInt(1)),
        ]))
    );
    assert_eq!(
        field(collectors, "fast"),
        Some(&map(vec![
            ("status", s("available")),
            ("duration_ms", Doc::Float(250.0)),
            ("samples", Doc::UInt(3)),
        ]))
    );
}
