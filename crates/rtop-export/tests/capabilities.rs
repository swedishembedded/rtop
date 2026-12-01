// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for exposing system telemetry as
// stable, scriptable machine-readable interfaces for its clients. If your
// team needs expertise in observability data contracts then you can procure
// our services by sending an email to info@swedishembedded.com.

//! The `--capabilities` document: which resources have which measurements,
//! and what nothing collects.

use std::time::Duration;

use rtop_core::{
    CollectorId, CollectorState, CollectorStatus, EntityId, EntityKind, GraphPatch, Metric,
    NodeUpdate, SystemGraph, Timestamp, Unavailable, Value,
};
use rtop_export::{Doc, SCHEMA_VERSION, capabilities};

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

fn id(kind: EntityKind, key: &str) -> EntityId {
    EntityId::new(kind, key)
}

fn describe(key: &str) -> Option<&'static str> {
    match key {
        "temp_celsius" => Some("Temperature"),
        "fan_rpm" => Some("Fan speed \u{1b}"),
        _ => None,
    }
}

fn fixture() -> SystemGraph {
    let mut g = SystemGraph::default();
    let mut p = GraphPatch::new(CollectorId("fixture"), 1, Timestamp(1));
    p.node(
        NodeUpdate::new(EntityKind::Sensor, id(EntityKind::Sensor, "s0"))
            .attr("name", "core0")
            .attr("class", "thermal")
            .attr("driver", "drv")
            .attr("provider", "prov")
            .attr("pci_address", "0000:00:01.0")
            .attr("ignored", "x")
            .metric("temp_celsius", Metric::Valid(Value::F64(40.0)))
            .metric("fan_rpm", Metric::Estimated(Value::U64(900)))
            .metric("power_watts", Metric::Unavailable(Unavailable::Unsupported)),
    );
    p.node(
        NodeUpdate::new(EntityKind::Gpu, id(EntityKind::Gpu, "g0"))
            .metric("temp_celsius", Metric::Valid(Value::F64(1.0))),
    );
    // Resources without measurements are not capabilities.
    p.node(NodeUpdate::new(EntityKind::Mount, id(EntityKind::Mount, "empty")).attr("name", "m"));
    // Activity on the machine is not a resource, with or without metrics.
    p.node(
        NodeUpdate::new(EntityKind::Process, id(EntityKind::Process, "1:1"))
            .metric("cpu_percent", Metric::Valid(Value::F64(1.0))),
    );
    p.node(
        NodeUpdate::new(EntityKind::Socket, id(EntityKind::Socket, "1"))
            .metric("rx_bytes", Metric::Valid(Value::U64(1))),
    );
    g.apply(p);
    g.set_collector_status(
        CollectorId("fixture"),
        CollectorStatus {
            samples: 2,
            state: CollectorState::Available,
            ..CollectorStatus::pending(Duration::from_secs(1))
        },
    );
    g
}

#[test]
fn resources_list_identity_and_the_status_of_every_measurement() {
    let uncollected = [("hwmon", vec!["fan1".to_owned(), "in0".to_owned()])];
    let d = capabilities(&fixture(), &describe, &uncollected);
    let expected = map(vec![
        ("schema_version", Doc::UInt(SCHEMA_VERSION)),
        (
            "resources",
            Doc::List(vec![
                map(vec![
                    ("id", s("gpu:g0")),
                    ("kind", s("gpu")),
                    (
                        "capabilities",
                        map(vec![(
                            "temp_celsius",
                            map(vec![
                                ("status", s("available")),
                                ("description", s("Temperature")),
                            ]),
                        )]),
                    ),
                ]),
                map(vec![
                    ("id", s("sensor:s0")),
                    ("kind", s("sensor")),
                    ("name", s("core0")),
                    ("class", s("thermal")),
                    ("driver", s("drv")),
                    ("provider", s("prov")),
                    ("pci_address", s("0000:00:01.0")),
                    (
                        "capabilities",
                        map(vec![
                            (
                                "fan_rpm",
                                map(vec![
                                    ("status", s("estimated")),
                                    ("description", s("Fan speed \\x1b")),
                                ]),
                            ),
                            ("power_watts", map(vec![("status", s("unsupported"))])),
                            (
                                "temp_celsius",
                                map(vec![
                                    ("status", s("available")),
                                    ("description", s("Temperature")),
                                ]),
                            ),
                        ]),
                    ),
                ]),
            ]),
        ),
        (
            "unimplemented",
            Doc::List(vec![map(vec![
                ("interface", s("hwmon")),
                ("status", s("unimplemented")),
                ("entries", Doc::List(vec![s("fan1"), s("in0")])),
            ])]),
        ),
        (
            "collectors",
            map(vec![(
                "fixture",
                map(vec![("status", s("available")), ("samples", Doc::UInt(2))]),
            )]),
        ),
    ]);
    assert_eq!(d, expected);
}

#[test]
fn an_empty_graph_has_no_resources_and_no_unimplemented_interfaces() {
    let d = capabilities(&SystemGraph::default(), &describe, &[]);
    assert_eq!(
        d,
        map(vec![
            ("schema_version", Doc::UInt(SCHEMA_VERSION)),
            ("resources", Doc::List(vec![])),
            ("unimplemented", Doc::List(vec![])),
            ("collectors", Doc::Map(vec![])),
        ])
    );
}
