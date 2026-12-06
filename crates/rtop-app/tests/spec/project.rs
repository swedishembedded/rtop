// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for stable, sortable and
// filterable views of live system data for its clients. If your team needs
// expertise in table projections of large telemetry graphs then you can
// procure our services by sending an email to info@swedishembedded.com.

//! What each table shows and in which order.

use std::collections::HashSet;
use std::time::Duration;

use crate::support::{busy, edge, edge_row, node, pid_id, process, row};
use rtop_app::filter::Filter;
use rtop_app::project::{ProjectionContext, label_of, project};
use rtop_app::state::TableState;
use rtop_app::{Panel, RowId, SortKey};
use rtop_core::graph::GraphLimits;
use rtop_core::{
    CollectorId, CollectorStatus, EdgeKind, EntityId, EntityKind, EventCategory, GraphPatch,
    Metric, NodeUpdate, Severity, SystemGraph, TelemetryEvent, Timestamp,
};

fn graph(nodes: Vec<NodeUpdate>) -> SystemGraph {
    let mut g = SystemGraph::default();
    let mut p = GraphPatch::new(CollectorId("t"), 1, Timestamp(1));
    p.nodes = nodes;
    g.apply(p);
    g
}

fn patched(g: &mut SystemGraph, sequence: u64, build: impl FnOnce(&mut GraphPatch)) {
    let mut p = GraphPatch::new(CollectorId("u"), sequence, Timestamp(2));
    build(&mut p);
    g.apply(p);
}

fn table(panel: Panel, sort: SortKey, descending: bool, filter: &str) -> TableState {
    let mut t = TableState::new(panel, sort);
    t.descending = descending;
    t.filter = Filter::parse(filter).unwrap();
    t
}

fn rows_of(g: &SystemGraph, t: &TableState) -> Vec<RowId> {
    let collapsed = HashSet::new();
    project(
        g,
        t,
        ProjectionContext {
            tree: false,
            collapsed: &collapsed,
            inspect: None,
        },
    )
    .ids
}

fn pids(rows: &[RowId]) -> Vec<String> {
    rows.iter()
        .map(|r| match r {
            RowId::Node(id) => id.key().split(':').next().unwrap().to_owned(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn every_sort_key_orders_processes_by_its_own_measurement() {
    // Three processes 11, 22, 33; the measurement ranks them as listed
    // (ascending): the key under test, then what it reads.
    type Setup = fn(u32, f64) -> NodeUpdate;
    let metric = |name: &'static str| -> Setup {
        match name {
            "cpu_usage_percent" => |p, v| busy(p, "n", v),
            "rss_bytes" => |p, v| process(p, "n").metric("rss_bytes", Metric::f64(v)),
            "memory_current_bytes" => {
                |p, v| process(p, "n").metric("memory_current_bytes", Metric::f64(v))
            }
            "vram_used_bytes" => |p, v| process(p, "n").metric("vram_used_bytes", Metric::f64(v)),
            "used_percent" => |p, v| process(p, "n").metric("used_percent", Metric::f64(v)),
            "pss_bytes" => |p, v| process(p, "n").metric("pss_bytes", Metric::f64(v)),
            "virtual_bytes" => |p, v| process(p, "n").metric("virtual_bytes", Metric::f64(v)),
            "threads" => |p, v| process(p, "n").metric("threads", Metric::f64(v)),
            "age_seconds" => |p, v| process(p, "n").metric("age_seconds", Metric::f64(v)),
            "value" => |p, v| process(p, "n").metric("value", Metric::f64(v)),
            "gpu_usage_percent" => {
                |p, v| process(p, "n").metric("gpu_usage_percent", Metric::f64(v))
            }
            "io_read_bytes_per_second" => {
                |p, v| process(p, "n").metric("io_read_bytes_per_second", Metric::f64(v))
            }
            "io_write_bytes_per_second" => {
                |p, v| process(p, "n").metric("io_write_bytes_per_second", Metric::f64(v))
            }
            "read_bytes_per_second" => {
                |p, v| process(p, "n").metric("read_bytes_per_second", Metric::f64(v))
            }
            "write_bytes_per_second" => {
                |p, v| process(p, "n").metric("write_bytes_per_second", Metric::f64(v))
            }
            "tcp_rx_bytes_per_second" => {
                |p, v| process(p, "n").metric("tcp_rx_bytes_per_second", Metric::f64(v))
            }
            "tcp_tx_bytes_per_second" => {
                |p, v| process(p, "n").metric("tcp_tx_bytes_per_second", Metric::f64(v))
            }
            "network_rx_bytes_per_second" => {
                |p, v| process(p, "n").metric("network_rx_bytes_per_second", Metric::f64(v))
            }
            "network_tx_bytes_per_second" => {
                |p, v| process(p, "n").metric("network_tx_bytes_per_second", Metric::f64(v))
            }
            "packets_per_second" => {
                |p, v| process(p, "n").metric("packets_per_second", Metric::f64(v))
            }
            "rx_bytes_per_second" => {
                |p, v| process(p, "n").metric("rx_bytes_per_second", Metric::f64(v))
            }
            "tx_bytes_per_second" => {
                |p, v| process(p, "n").metric("tx_bytes_per_second", Metric::f64(v))
            }
            other => panic!("{other}"),
        }
    };
    let cases: Vec<(SortKey, &'static str)> = vec![
        (SortKey::Cpu, "cpu_usage_percent"),
        (SortKey::Mem, "rss_bytes"),
        (SortKey::Mem, "memory_current_bytes"),
        (SortKey::Mem, "vram_used_bytes"),
        (SortKey::Mem, "used_percent"),
        (SortKey::Pss, "pss_bytes"),
        (SortKey::Virt, "virtual_bytes"),
        (SortKey::Threads, "threads"),
        (SortKey::Age, "age_seconds"),
        (SortKey::Value, "value"),
        (SortKey::Gpu, "gpu_usage_percent"),
        (SortKey::Io, "io_read_bytes_per_second"),
        (SortKey::Io, "io_write_bytes_per_second"),
        (SortKey::Io, "read_bytes_per_second"),
        (SortKey::Io, "write_bytes_per_second"),
        (SortKey::Net, "tcp_rx_bytes_per_second"),
        (SortKey::Net, "tcp_tx_bytes_per_second"),
        (SortKey::Net, "network_rx_bytes_per_second"),
        (SortKey::Net, "network_tx_bytes_per_second"),
        (SortKey::Net, "packets_per_second"),
        (SortKey::Net, "rx_bytes_per_second"),
        (SortKey::Net, "tx_bytes_per_second"),
    ];
    for (key, name) in cases {
        let make = metric(name);
        // 22 is lowest, 33 middle, 11 highest, so no id order explains it.
        let g = graph(vec![make(11, 30.0), make(22, 10.0), make(33, 20.0)]);
        let up = rows_of(&g, &table(Panel::Processes, key, false, ""));
        assert_eq!(
            pids(&up),
            ["22", "33", "11"],
            "{key:?} by {name}, ascending"
        );
        let down = rows_of(&g, &table(Panel::Processes, key, true, ""));
        assert_eq!(
            pids(&down),
            ["11", "33", "22"],
            "{key:?} by {name}, descending"
        );
    }
}

#[test]
fn memory_prefers_resident_then_cgroup_then_device_then_percent() {
    // Each process has a lower-ranked measure that would reverse the order.
    let g = graph(vec![
        process(11, "n")
            .metric("rss_bytes", Metric::f64(1.0))
            .metric("memory_current_bytes", Metric::f64(99.0)),
        process(22, "n")
            .metric("memory_current_bytes", Metric::f64(2.0))
            .metric("vram_used_bytes", Metric::f64(99.0)),
        process(33, "n")
            .metric("vram_used_bytes", Metric::f64(3.0))
            .metric("used_percent", Metric::f64(99.0)),
        process(44, "n").metric("used_percent", Metric::f64(4.0)),
    ]);
    let up = rows_of(&g, &table(Panel::Processes, SortKey::Mem, false, ""));
    assert_eq!(pids(&up), ["11", "22", "33", "44"]);
}

#[test]
fn rates_are_summed_across_their_family() {
    let io = |p, r: f64, w: f64| {
        process(p, "n")
            .metric("io_read_bytes_per_second", Metric::f64(r))
            .metric("io_write_bytes_per_second", Metric::f64(w))
    };
    // 11 reads the most, 22 reads and writes the most together.
    let g = graph(vec![io(11, 10.0, 0.0), io(22, 6.0, 6.0)]);
    let down = rows_of(&g, &table(Panel::Processes, SortKey::Io, true, ""));
    assert_eq!(pids(&down), ["22", "11"]);
    let net = |p, a: f64, b: f64| {
        process(p, "n")
            .metric("tcp_rx_bytes_per_second", Metric::f64(a))
            .metric("tcp_tx_bytes_per_second", Metric::f64(b))
    };
    let g = graph(vec![net(11, 10.0, 0.0), net(22, 6.0, 6.0)]);
    let down = rows_of(&g, &table(Panel::Processes, SortKey::Net, true, ""));
    assert_eq!(pids(&down), ["22", "11"]);
}

#[test]
fn gpu_use_falls_back_to_the_sum_over_the_processes_gpu_edges() {
    let g0 = EntityId::new(EntityKind::Gpu, "0");
    let g1 = EntityId::new(EntityKind::Gpu, "1");
    let mut g = graph(vec![
        process(11, "n"),
        process(22, "n"),
        process(33, "n").metric("gpu_usage_percent", Metric::f64(5.0)),
        process(44, "n"),
        node(EntityKind::Gpu, "0", "gpu0"),
        node(EntityKind::Gpu, "1", "gpu1"),
    ]);
    patched(&mut g, 2, |p| {
        for (proc, gpu, v) in [(11, &g0, 4.0), (11, &g1, 4.0), (22, &g0, 7.0)] {
            p.edge(
                edge(EdgeKind::UsesGpu, pid_id(proc), gpu.clone())
                    .metric("gpu_usage_percent", Metric::f64(v)),
            );
        }
        // Another kind of edge does not count.
        p.edge(
            edge(EdgeKind::CommunicatesWith, pid_id(44), g0.clone())
                .metric("gpu_usage_percent", Metric::f64(100.0)),
        );
    });
    let down = rows_of(&g, &table(Panel::Processes, SortKey::Gpu, true, ""));
    // 11 sums to 8, 22 is 7, 33 its own 5; 44 has none and sorts last.
    assert_eq!(pids(&down), ["11", "22", "33", "44"]);
}

#[test]
fn names_sort_case_insensitively_and_pid_falls_back_to_the_index() {
    let g = graph(vec![
        process(11, "beta"),
        process(22, "Alpha"),
        process(33, "gamma"),
    ]);
    assert_eq!(
        pids(&rows_of(
            &g,
            &table(Panel::Processes, SortKey::Name, false, "")
        )),
        ["22", "11", "33"]
    );
    let g = graph(vec![
        process(11, "a").attr("pid", 30u64),
        process(22, "b").attr("pid", 10u64),
        process(33, "c").attr("pid", 20u64),
    ]);
    assert_eq!(
        pids(&rows_of(
            &g,
            &table(Panel::Processes, SortKey::Pid, false, "")
        )),
        ["22", "33", "11"]
    );
    // A node without a PID is ranked by its device index.
    let by_pid = TableState::new(Panel::Interfaces, SortKey::Pid);
    let g = graph(vec![
        node(EntityKind::Interface, "a", "a").attr("index", 3u64),
        node(EntityKind::Interface, "b", "b").attr("index", 1u64),
    ]);
    assert_eq!(
        rows_of(&g, &by_pid),
        [
            RowId::Node(EntityId::new(EntityKind::Interface, "b")),
            RowId::Node(EntityId::new(EntityKind::Interface, "a"))
        ]
    );
}

#[test]
fn unavailable_values_sort_last_both_ways_and_ties_break_by_id() {
    let g = graph(vec![
        busy(11, "n", 5.0),
        process(22, "n"), // no CPU figure
        busy(33, "n", 5.0),
        busy(44, "n", 9.0),
        process(55, "n"),
    ]);
    for descending in [false, true] {
        let got = pids(&rows_of(
            &g,
            &table(Panel::Processes, SortKey::Cpu, descending, ""),
        ));
        let (head, tail) = got.split_at(3);
        assert_eq!(tail, ["22", "55"], "missing last, descending={descending}");
        let expected = if descending {
            ["44", "11", "33"]
        } else {
            ["11", "33", "44"]
        };
        assert_eq!(head, expected, "descending={descending}");
    }
}

#[test]
fn the_filter_removes_rows_before_they_are_sorted() {
    let g = graph(vec![
        busy(11, "alpha", 1.0),
        busy(22, "beta", 3.0),
        busy(33, "alpine", 2.0),
    ]);
    let got = rows_of(&g, &table(Panel::Processes, SortKey::Cpu, true, "al"));
    assert_eq!(pids(&got), ["33", "11"]);
}

#[test]
fn cpus_in_name_order_follow_their_index_and_reverse_when_descending() {
    let cpu = |i: u64| {
        node(EntityKind::LogicalCpu, &i.to_string(), &format!("cpu{i}"))
            .attr("index", i)
            .metric("cpu_usage_percent", Metric::f64((10 - i) as f64))
    };
    let unnumbered = node(EntityKind::LogicalCpu, "x", "cpux");
    let g = graph(vec![cpu(2), unnumbered, cpu(10), cpu(1)]);
    let idx = |rows: &[RowId]| {
        rows.iter()
            .map(|r| r.entity().unwrap().key().to_owned())
            .collect::<Vec<_>>()
    };
    // 10 follows 2: the index is numeric, not alphabetic; unnumbered last.
    assert_eq!(
        idx(&rows_of(&g, &table(Panel::Cpus, SortKey::Name, false, ""))),
        ["1", "2", "10", "x"]
    );
    assert_eq!(
        idx(&rows_of(&g, &table(Panel::Cpus, SortKey::Name, true, ""))),
        ["x", "10", "2", "1"]
    );
    // By usage the CPUs rank like any other table (1 is busiest).
    assert_eq!(
        idx(&rows_of(&g, &table(Panel::Cpus, SortKey::Cpu, true, ""))),
        ["1", "2", "10", "x"]
    );
    // The filter applies to CPUs too.
    assert_eq!(
        idx(&rows_of(
            &g,
            &table(Panel::Cpus, SortKey::Name, false, "cpu1")
        )),
        ["1", "10"]
    );
}

#[test]
fn each_panel_lists_the_entities_of_its_kind() {
    let kinds = [
        (Panel::BlockDevices, EntityKind::BlockDevice),
        (Panel::Mounts, EntityKind::Mount),
        (Panel::Interfaces, EntityKind::Interface),
        (Panel::Sockets, EntityKind::Socket),
        (Panel::Containers, EntityKind::Container),
        (Panel::Services, EntityKind::Service),
        (Panel::Images, EntityKind::ContainerImage),
        (Panel::Volumes, EntityKind::Volume),
        (Panel::Networks, EntityKind::ContainerNetwork),
        (Panel::PciDevices, EntityKind::PciDevice),
        (Panel::Gpus, EntityKind::Gpu),
        (Panel::ClusterNodes, EntityKind::ClusterNode),
        (Panel::Sensors, EntityKind::Sensor),
        (Panel::Firewall, EntityKind::FirewallRule),
    ];
    // One entity of every kind in the graph; each panel shows only its own.
    let nodes: Vec<NodeUpdate> = kinds.iter().map(|(_, k)| node(*k, "one", "one")).collect();
    let g = graph(nodes);
    for (panel, kind) in kinds {
        let t = TableState::new(panel, panel.default_sort());
        assert_eq!(
            rows_of(&g, &t),
            [RowId::Node(EntityId::new(kind, "one"))],
            "{panel:?}"
        );
    }
}

#[test]
fn batteries_panel_lists_batteries_before_power_supplies_and_filters_both() {
    let g = graph(vec![
        node(EntityKind::PowerSupply, "ac", "ac"),
        node(EntityKind::Battery, "bat0", "bat0"),
        node(EntityKind::Battery, "bat1", "other"),
    ]);
    let t = table(Panel::Batteries, SortKey::Name, false, "");
    assert_eq!(rows_of(&g, &t).len(), 3);
    assert_eq!(
        rows_of(&g, &t)[2],
        RowId::Node(EntityId::new(EntityKind::PowerSupply, "ac"))
    );
    let t = table(Panel::Batteries, SortKey::Name, false, "bat0 OR ac");
    assert_eq!(rows_of(&g, &t).len(), 2);
}

#[test]
fn collectors_panel_lists_every_reporting_collector() {
    let mut g = SystemGraph::default();
    for id in ["procfs", "gpu"] {
        g.set_collector_status(
            CollectorId(id),
            CollectorStatus::pending(Duration::from_secs(1)),
        );
    }
    let got = rows_of(&g, &TableState::new(Panel::Collectors, SortKey::Name));
    assert_eq!(got.len(), 2);
    assert!(got.contains(&RowId::Collector("procfs")));
    assert!(got.contains(&RowId::Collector("gpu")));
}

fn event(message: &str) -> TelemetryEvent {
    TelemetryEvent::new(
        Timestamp(1),
        Severity::Info,
        EventCategory::Kernel,
        CollectorId("k"),
        message,
    )
}

#[test]
fn events_are_listed_newest_first_by_a_sequence_that_survives_rotation() {
    let mut g = SystemGraph::new(GraphLimits {
        max_events: 3,
        ..GraphLimits::default()
    });
    patched(&mut g, 1, |p| {
        p.events = ["one", "two", "Three", "four", "five"].map(event).into();
    });
    // Two events rotated out; the sequence numbers count from the first ever.
    let all = TableState::new(Panel::Events, SortKey::Name);
    assert_eq!(
        rows_of(&g, &all),
        [RowId::Seq(4), RowId::Seq(3), RowId::Seq(2)]
    );
    // The message filter is plain, case-insensitive text.
    let f = table(Panel::Events, SortKey::Name, false, "THREE");
    assert_eq!(rows_of(&g, &f), [RowId::Seq(2)]);
    let f = table(Panel::Events, SortKey::Name, false, "o");
    assert_eq!(rows_of(&g, &f), [RowId::Seq(3)]); // "four"; "one"/"two" rotated out
    let f = table(Panel::Events, SortKey::Name, false, "absent");
    assert!(rows_of(&g, &f).is_empty());
}

#[test]
fn edge_tables_keep_edges_with_a_matching_endpoint_and_sort_by_traffic() {
    let mut g = graph(vec![
        process(11, "alpha"),
        process(22, "beta"),
        process(33, "gamma"),
    ]);
    let ghost = pid_id(99); // never observed
    patched(&mut g, 2, |p| {
        p.edge(
            edge(EdgeKind::CommunicatesWith, pid_id(11), pid_id(22))
                .metric("tx_bytes_per_second", Metric::f64(50.0)),
        );
        p.edge(
            edge(EdgeKind::CommunicatesWith, pid_id(33), pid_id(22))
                .metric("tx_bytes_per_second", Metric::f64(5.0)),
        );
        p.edge(
            edge(EdgeKind::CommunicatesWith, pid_id(33), ghost.clone())
                .metric("tx_bytes_per_second", Metric::f64(500.0)),
        );
        p.edge(edge(
            EdgeKind::CommunicatesWith,
            ghost.clone(),
            pid_id(99 + 1),
        ));
    });
    let e = |s: u32, t: EntityId| edge_row(EdgeKind::CommunicatesWith, pid_id(s), t);
    let sorted = rows_of(&g, &table(Panel::Communication, SortKey::Net, true, ""));
    assert_eq!(
        sorted,
        [
            e(33, ghost.clone()),
            e(11, pid_id(22)),
            e(33, pid_id(22)),
            e(99, pid_id(100)),
        ]
    );
    // An endpoint matching is enough; a missing node never matches.
    let f = |expr: &str| rows_of(&g, &table(Panel::Communication, SortKey::Net, true, expr));
    assert_eq!(f("alpha"), [e(11, pid_id(22))]);
    assert_eq!(f("gamma"), [e(33, ghost.clone()), e(33, pid_id(22))]);
    assert_eq!(f("beta"), [e(11, pid_id(22)), e(33, pid_id(22))]);
    assert!(f("nobody").is_empty());
    // By name an edge reads "source target".
    let by_name = rows_of(&g, &table(Panel::Communication, SortKey::Name, false, ""));
    assert_eq!(
        by_name,
        [
            e(11, pid_id(22)),
            e(33, pid_id(22)),
            e(33, ghost.clone()),
            e(99, pid_id(100)),
        ]
    );
}

#[test]
fn gpu_client_edges_sort_by_the_first_measure_the_edge_has() {
    let gpu = EntityId::new(EntityKind::Gpu, "0");
    let mut g = graph(vec![
        process(11, "a"),
        process(22, "b"),
        process(33, "c"),
        node(EntityKind::Gpu, "0", "gpu0"),
    ]);
    patched(&mut g, 2, |p| {
        // Transmit rate outranks usage, which outranks memory.
        p.edge(
            edge(EdgeKind::UsesGpu, pid_id(11), gpu.clone())
                .metric("tx_bytes_per_second", Metric::f64(1.0))
                .metric("gpu_usage_percent", Metric::f64(90.0)),
        );
        p.edge(
            edge(EdgeKind::UsesGpu, pid_id(22), gpu.clone())
                .metric("gpu_usage_percent", Metric::f64(2.0))
                .metric("gpu_memory_bytes", Metric::f64(99.0)),
        );
        p.edge(
            edge(EdgeKind::UsesGpu, pid_id(33), gpu.clone())
                .metric("gpu_memory_bytes", Metric::f64(3.0)),
        );
    });
    let up = rows_of(&g, &table(Panel::GpuClients, SortKey::Gpu, false, ""));
    assert_eq!(
        up,
        [
            edge_row(EdgeKind::UsesGpu, pid_id(11), gpu.clone()),
            edge_row(EdgeKind::UsesGpu, pid_id(22), gpu.clone()),
            edge_row(EdgeKind::UsesGpu, pid_id(33), gpu.clone()),
        ]
    );
}

#[test]
fn relationships_of_the_inspected_entity_group_by_kind_direction_and_label() {
    let a = pid_id(11);
    let mut g = graph(vec![
        process(11, "centre"),
        process(22, "zed"),
        process(33, "amy"),
        process(44, "parent"),
        node(EntityKind::Gpu, "0", "card")
            .attr("index", 1u64)
            .text("node", "n1"),
    ]);
    let gpu = EntityId::new(EntityKind::Gpu, "0");
    patched(&mut g, 2, |p| {
        p.edge(edge(EdgeKind::CommunicatesWith, a.clone(), pid_id(22)));
        p.edge(edge(EdgeKind::CommunicatesWith, a.clone(), pid_id(33)));
        p.edge(edge(EdgeKind::ParentOf, pid_id(44), a.clone()));
        p.edge(edge(EdgeKind::UsesGpu, a.clone(), gpu.clone()));
    });
    let relations = |filter: &str, inspect: Option<&EntityId>| {
        let t = table(Panel::Relations, SortKey::Name, false, filter);
        let collapsed = HashSet::new();
        project(
            &g,
            &t,
            ProjectionContext {
                tree: false,
                collapsed: &collapsed,
                inspect,
            },
        )
        .ids
    };
    let all = relations("", Some(&a));
    // Ordered by edge kind, then outgoing before incoming, then label.
    assert_eq!(
        all,
        [
            edge_row(EdgeKind::ParentOf, pid_id(44), a.clone()),
            edge_row(EdgeKind::CommunicatesWith, a.clone(), pid_id(33)),
            edge_row(EdgeKind::CommunicatesWith, a.clone(), pid_id(22)),
            edge_row(EdgeKind::UsesGpu, a.clone(), gpu.clone()),
        ]
    );
    // The filter matches the other end's label, case-insensitively.
    assert_eq!(
        relations("AMY", Some(&a)),
        [edge_row(EdgeKind::CommunicatesWith, a.clone(), pid_id(33))]
    );
    // The label is searched as one text, not term by term.
    assert_eq!(relations("n1 #1", Some(&a)).len(), 1);
    assert!(relations("n1 card", Some(&a)).is_empty());
    assert!(relations("nobody", Some(&a)).is_empty());
    // Nothing is inspected: no relationships.
    assert!(relations("", None).is_empty());
}

#[test]
fn labels_name_processes_with_pid_and_accelerators_with_node_and_index() {
    let g = graph(vec![
        process(42, "chrome"),
        node(EntityKind::Gpu, "a", "A100")
            .text("node", "n1")
            .attr("index", 3u64),
        node(EntityKind::Gpu, "b", "A100").attr("index", 4u64),
        node(EntityKind::Gpu, "c", "A100").text("node", "n2"),
        node(EntityKind::Gpu, "d", "A100"),
        node(EntityKind::Interface, "eth0", "uplink").attr("index", 2u64),
    ]);
    let label = |kind, key: &str| label_of(&g, &EntityId::new(kind, key));
    assert_eq!(label_of(&g, &pid_id(42)), "chrome (42)");
    assert_eq!(label(EntityKind::Gpu, "a"), "n1 #3 A100");
    assert_eq!(label(EntityKind::Gpu, "b"), "#4 A100");
    assert_eq!(label(EntityKind::Gpu, "c"), "n2 A100");
    assert_eq!(label(EntityKind::Gpu, "d"), "A100");
    // Only accelerators get an index; others keep their plain name.
    assert_eq!(label(EntityKind::Interface, "eth0"), "uplink");
    // An entity not in the graph is named by its id.
    assert_eq!(label_of(&g, &pid_id(7)), pid_id(7).to_string());
}

fn tree(
    g: &SystemGraph,
    collapsed: &HashSet<EntityId>,
    sort: SortKey,
) -> (Vec<RowId>, Vec<u16>, Vec<bool>) {
    let t = TableState::new(Panel::Processes, sort);
    let r = project(
        g,
        &t,
        ProjectionContext {
            tree: true,
            collapsed,
            inspect: None,
        },
    );
    (r.ids, r.depth, r.has_children)
}

fn parent(p: &mut GraphPatch, from: u32, to: u32) {
    p.edge(edge(EdgeKind::ParentOf, pid_id(from), pid_id(to)));
}

#[test]
fn the_process_tree_shows_each_process_once_under_its_parent() {
    let mut g = graph((1..=5).map(|i| busy(i * 11, "n", f64::from(i))).collect());
    patched(&mut g, 2, |p| {
        parent(p, 11, 22);
        parent(p, 11, 33);
        parent(p, 22, 44);
        parent(p, 33, 44); // a second parent: shown once, under the first reached
        parent(p, 44, 44); // a process is not its own parent
        parent(p, 99, 55); // parent not observed: 55 is a root
        parent(p, 55, 98); // child not observed: ignored
    });
    let (ids, depth, kids) = tree(&g, &HashSet::new(), SortKey::Cpu);
    // Roots by CPU descending order of the table's own sort (ascending here
    // is Cpu default desc: 55 busiest first), children likewise.
    assert_eq!(pids(&ids), ["55", "11", "33", "44", "22"]);
    assert_eq!(depth, [0, 0, 1, 2, 1]);
    assert_eq!(kids, [false, true, true, false, true]);
}

#[test]
fn a_cycle_below_a_root_is_walked_once() {
    let mut g = graph((1..=3).map(|i| busy(i * 11, "n", f64::from(i))).collect());
    patched(&mut g, 2, |p| {
        parent(p, 11, 22);
        parent(p, 22, 33);
        parent(p, 33, 22);
    });
    let (ids, depth, _) = tree(&g, &HashSet::new(), SortKey::Cpu);
    assert_eq!(pids(&ids), ["11", "22", "33"]);
    assert_eq!(depth, [0, 1, 2]);
}

#[test]
fn collapsing_hides_descendants_but_keeps_the_marker() {
    let mut g = graph((1..=3).map(|i| busy(i * 11, "n", f64::from(i))).collect());
    patched(&mut g, 2, |p| {
        parent(p, 11, 22);
        parent(p, 22, 33);
    });
    let collapsed: HashSet<EntityId> = [pid_id(22)].into();
    let (ids, _, kids) = tree(&g, &collapsed, SortKey::Cpu);
    assert_eq!(pids(&ids), ["11", "22"]);
    assert_eq!(kids, [true, true]);
}

#[test]
fn a_filter_turns_the_tree_into_a_flat_table() {
    let mut g = graph(vec![busy(11, "alpha", 1.0), busy(22, "alpine", 2.0)]);
    patched(&mut g, 2, |p| parent(p, 11, 22));
    let mut t = table(Panel::Processes, SortKey::Cpu, true, "al");
    t.filter = Filter::parse("al").unwrap();
    let collapsed = HashSet::new();
    let r = project(
        &g,
        &t,
        ProjectionContext {
            tree: true,
            collapsed: &collapsed,
            inspect: None,
        },
    );
    assert_eq!(pids(&r.ids), ["22", "11"]);
    assert_eq!(r.depth, [0, 0]);
    assert_eq!(r.has_children, [false, false]);
    // The position index agrees with the order.
    assert_eq!(r.position(&row(22)), Some(0));
    assert_eq!(r.position(&row(11)), Some(1));
    assert_eq!(r.position(&row(33)), None);
    assert_eq!(r.len(), 2);
    assert!(!r.is_empty());
}

#[test]
fn compose_lists_projects_with_their_services_by_their_containers_totals() {
    let p = |k: &str| EntityId::new(EntityKind::ComposeProject, k);
    let sv = |k: &str| EntityId::new(EntityKind::ComposeService, k);
    let c = |k: &str| EntityId::new(EntityKind::Container, k);
    let running = |k: &str, cpu: f64| {
        node(EntityKind::Container, k, k)
            .attr("state", "running")
            .metric("cpu_usage_percent", Metric::f64(cpu))
    };
    let mut g = graph(vec![
        node(EntityKind::ComposeProject, "shop", "shop"),
        node(EntityKind::ComposeProject, "blog", "blog"),
        node(EntityKind::ComposeService, "shop/web", "web"),
        node(EntityKind::ComposeService, "shop/db", "db"),
        node(EntityKind::ComposeService, "blog/app", "app"),
        running("w1", 10.0),
        running("w2", 10.0),
        running("d1", 50.0),
        running("a1", 5.0),
    ]);
    patched(&mut g, 2, |patch| {
        for (from, to) in [
            (p("shop"), sv("shop/web")),
            (p("shop"), sv("shop/db")),
            (p("blog"), sv("blog/app")),
            (sv("shop/web"), c("w1")),
            (sv("shop/web"), c("w2")),
            (sv("shop/db"), c("d1")),
            (sv("blog/app"), c("a1")),
        ] {
            patch.edge(edge(EdgeKind::Contains, from, to));
        }
    });
    // By CPU: the busiest project first, each followed by its services, busiest first.
    let t = table(Panel::Compose, SortKey::Cpu, true, "");
    let collapsed = HashSet::new();
    let ctx = ProjectionContext {
        tree: false,
        collapsed: &collapsed,
        inspect: None,
    };
    let rows = project(&g, &t, ctx);
    assert_eq!(
        rows.ids,
        [
            p("shop"),
            sv("shop/db"),
            sv("shop/web"),
            p("blog"),
            sv("blog/app")
        ]
        .map(RowId::Node)
    );
    assert_eq!(rows.depth, [0, 1, 1, 0, 1]);
    // A filter keeps a matching service with its project, and a matching project whole.
    let t = table(Panel::Compose, SortKey::Name, false, "web");
    assert_eq!(
        rows_of(&g, &t),
        [p("shop"), sv("shop/web")].map(RowId::Node)
    );
}

#[test]
fn the_workload_events_tab_lists_only_workload_events_newest_first() {
    let mut g = graph(vec![]);
    patched(&mut g, 2, |patch| {
        for (category, text) in [
            (EventCategory::Workload, "container api started"),
            (EventCategory::Security, "denied"),
            (EventCategory::Workload, "container api is unhealthy"),
        ] {
            patch.events.push(TelemetryEvent::new(
                Timestamp::ZERO,
                Severity::Info,
                category,
                CollectorId("t"),
                text,
            ));
        }
    });
    let t = table(Panel::WorkloadEvents, SortKey::Name, false, "");
    assert_eq!(rows_of(&g, &t), [RowId::Seq(2), RowId::Seq(0)]);
    let t = table(Panel::WorkloadEvents, SortKey::Name, false, "unhealthy");
    assert_eq!(rows_of(&g, &t), [RowId::Seq(2)]);
}

#[test]
fn memory_lists_each_controller_followed_by_its_modules() {
    let mc = |k: &str| EntityId::new(EntityKind::MemoryController, k);
    let dimm = |k: &str| EntityId::new(EntityKind::MemoryModule, k);
    let mut g = graph(vec![
        node(EntityKind::MemoryController, "mc0", "MC#0"),
        node(EntityKind::MemoryController, "mc1", "MC#1"),
        node(EntityKind::MemoryModule, "mc0/dimm0", "DIMM A"),
        node(EntityKind::MemoryModule, "mc1/dimm0", "DIMM B"),
    ]);
    patched(&mut g, 2, |patch| {
        patch.edge(edge(EdgeKind::Contains, mc("mc0"), dimm("mc0/dimm0")));
        patch.edge(edge(EdgeKind::Contains, mc("mc1"), dimm("mc1/dimm0")));
    });
    let t = table(Panel::MemoryModules, SortKey::Name, false, "");
    assert_eq!(
        rows_of(&g, &t),
        [mc("mc0"), dimm("mc0/dimm0"), mc("mc1"), dimm("mc1/dimm0")].map(RowId::Node)
    );
}

#[test]
fn rdma_lists_each_device_followed_by_its_ports() {
    let dev = |k: &str| EntityId::new(EntityKind::RdmaDevice, k);
    let port = |k: &str| EntityId::new(EntityKind::RdmaPort, k);
    let mut g = graph(vec![
        node(EntityKind::RdmaDevice, "mlx5_1", "mlx5_1"),
        node(EntityKind::RdmaDevice, "mlx5_0", "mlx5_0"),
        node(EntityKind::RdmaPort, "mlx5_0/1", "mlx5_0 port 1"),
        node(EntityKind::RdmaPort, "mlx5_1/1", "mlx5_1 port 1"),
    ]);
    patched(&mut g, 2, |patch| {
        patch.edge(edge(EdgeKind::Contains, dev("mlx5_0"), port("mlx5_0/1")));
        patch.edge(edge(EdgeKind::Contains, dev("mlx5_1"), port("mlx5_1/1")));
    });
    let t = table(Panel::Rdma, SortKey::Name, false, "");
    assert_eq!(
        rows_of(&g, &t),
        [
            dev("mlx5_0"),
            port("mlx5_0/1"),
            dev("mlx5_1"),
            port("mlx5_1/1")
        ]
        .map(RowId::Node)
    );
}
