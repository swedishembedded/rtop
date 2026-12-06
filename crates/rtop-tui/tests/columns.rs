// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for tables that tell a measured
// value from a missing one for its clients. If your team needs expertise in
// systems telemetry presentation then you can procure our services by
// sending an email to info@swedishembedded.com.

//! What every table panel shows for a row: the text of each column, its
//! style where the style carries meaning (load level, health, state), and
//! the column set each panel gets.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::style::{Modifier, Style};
use rtop_app::{Panel, RowId, SortKey};
use rtop_core::graph::GraphLimits;
use rtop_core::{
    CollectorId, CollectorState, CollectorStatus, EdgeKind, EdgeUpdate, EntityId, EntityKind,
    EventCategory, Evidence, GraphPatch, Metric, NodeUpdate, Severity, SystemGraph, TelemetryEvent,
    Timestamp, Unavailable,
};
use rtop_tui::theme;
use rtop_tui::views::columns::{self, empty_text, for_panel};
use rtop_tui::widgets::Column;

fn nid(kind: EntityKind, key: &str) -> EntityId {
    EntityId::new(kind, key)
}

fn nu(kind: EntityKind, key: &str) -> NodeUpdate {
    NodeUpdate::new(kind, nid(kind, key))
}

fn r(kind: EntityKind, key: &str) -> RowId {
    RowId::Node(nid(kind, key))
}

fn graph(nodes: Vec<NodeUpdate>) -> SystemGraph {
    let mut b = Build::new();
    b.nodes(nodes);
    b.g
}

fn col<'a, 'g>(cols: &'a [Column<'g>], title: &str, nth: usize) -> &'a Column<'g> {
    cols.iter()
        .filter(|c| c.title == title)
        .nth(nth)
        .unwrap_or_else(|| panic!("no column {title:?} #{nth}"))
}

/// The cell of column `title` for `row`, at depth 0 and a wide cell.
#[track_caller]
fn cell(cols: &[Column<'_>], title: &str, row: &RowId) -> (String, Style) {
    (col(cols, title, 0).cell)(row, 0, 20)
}

fn fg(c: ratatui::style::Color) -> Style {
    Style::default().fg(c)
}

fn bold(c: ratatui::style::Color) -> Style {
    fg(c).add_modifier(Modifier::BOLD)
}

#[test]
fn every_panel_gets_its_columns_and_its_empty_text() {
    let g = SystemGraph::default();
    let me = nid(EntityKind::Process, "1:1");
    let all = [
        (Panel::Processes, "PID", "Nothing to show"),
        (Panel::Cpus, "CPU", "Nothing to show"),
        (Panel::BlockDevices, "DEVICE", "Nothing to show"),
        (Panel::Mounts, "MOUNT", "Nothing to show"),
        (Panel::Interfaces, "INTERFACE", "Nothing to show"),
        (Panel::Sockets, "PROTO", "Nothing to show"),
        (
            Panel::Communication,
            "FROM",
            "No process-to-process connections observed",
        ),
        (
            Panel::Containers,
            "NAME",
            "No containers: no Docker/Podman/containerd cgroups found",
        ),
        (Panel::Services, "NAME", "Nothing to show"),
        (
            Panel::Compose,
            "PROJECT / SERVICE",
            "No Compose project among the containers",
        ),
        (
            Panel::Images,
            "IMAGE",
            "No Docker engine inventory (see Telemetry sources)",
        ),
        (
            Panel::Volumes,
            "VOLUME",
            "No Docker engine inventory (see Telemetry sources)",
        ),
        (
            Panel::Networks,
            "NETWORK",
            "No Docker engine inventory (see Telemetry sources)",
        ),
        (Panel::Gpus, "GPU", "No supported GPU or accelerator found"),
        (
            Panel::GpuClients,
            "PROCESS",
            "No process is using a GPU (or per-process accounting is unavailable)",
        ),
        (
            Panel::ClusterNodes,
            "NODE",
            "Not running inside a Slurm job (or scontrol is unavailable)",
        ),
        (Panel::Sensors, "SENSOR", "Nothing to show"),
        (Panel::Batteries, "SUPPLY", "No battery or power supply"),
        (
            Panel::Events,
            "TIME",
            "No security-related events observed since start",
        ),
        (
            Panel::Firewall,
            "RULE",
            "No nftables rules (or reading them needs CAP_NET_ADMIN; see Telemetry sources)",
        ),
        (Panel::Collectors, "SOURCE", "Nothing to show"),
        (Panel::Relations, "RELATION", "No relationships observed"),
    ];
    for (panel, first, empty) in all {
        let cols = for_panel(&g, panel, 4.0, Some(&me));
        assert_eq!(cols[0].title, first, "{panel:?}");
        assert_eq!(empty_text(panel), empty, "{panel:?}");
    }
}

#[test]
fn every_panel_lists_its_columns_in_order_with_their_sort_keys() {
    let g = SystemGraph::default();
    let me = nid(EntityKind::Process, "1:1");
    // (title, width, sort key, dropped-first priority) of every column.
    type Spec = &'static [(&'static str, u16, Option<SortKey>, u8)];
    let all: [(Panel, Spec); 17] = [
        (
            Panel::Processes,
            &[
                ("PID", 7, Some(SortKey::Pid), 9),
                ("USER", 9, None, 4),
                ("S", 1, None, 3),
                ("CPU%", 6, Some(SortKey::Cpu), 9),
                ("MEM", 9, Some(SortKey::Mem), 8),
                ("VIRT", 9, Some(SortKey::Virt), 1),
                ("THR", 4, Some(SortKey::Threads), 2),
                ("DISK I/O", 10, Some(SortKey::Io), 5),
                ("NET", 10, Some(SortKey::Net), 3),
                ("AGE", 7, Some(SortKey::Age), 2),
                ("COMMAND", 18, Some(SortKey::Name), 0),
            ],
        ),
        (
            Panel::Cpus,
            &[
                ("CPU", 5, Some(SortKey::Name), 5),
                ("TYPE", 4, None, 2),
                ("USAGE", 14, None, 0),
                ("%", 6, Some(SortKey::Cpu), 5),
                ("FREQ", 9, None, 3),
            ],
        ),
        (
            Panel::BlockDevices,
            &[
                ("DEVICE", 10, Some(SortKey::Name), 5),
                ("MODEL", 12, None, 1),
                ("READ", 10, Some(SortKey::Io), 8),
                ("WRITE", 10, None, 8),
                ("R IOPS", 7, None, 3),
                ("W IOPS", 7, None, 3),
                ("R LAT", 9, None, 4),
                ("W LAT", 9, None, 4),
                ("BUSY", 6, None, 6),
                ("QD", 5, None, 2),
                ("SIZE", 9, None, 2),
                ("HEALTH", 8, None, 7),
                ("WEAR", 6, None, 3),
                ("TEMP", 5, None, 3),
            ],
        ),
        (
            Panel::Mounts,
            &[
                ("MOUNT", 14, Some(SortKey::Name), 0),
                ("FS", 6, None, 3),
                ("USED", 12, None, 2),
                ("%", 6, Some(SortKey::Mem), 5),
                ("USED", 9, None, 5),
                ("FREE", 9, None, 6),
                ("SIZE", 9, None, 4),
                ("SOURCE", 14, None, 1),
            ],
        ),
        (
            Panel::Interfaces,
            &[
                ("INTERFACE", 10, Some(SortKey::Name), 0),
                ("STATE", 6, None, 5),
                ("RX", 10, Some(SortKey::Net), 5),
                ("TX", 10, None, 5),
                ("FABRIC ↓", 10, None, 4),
                ("FABRIC ↑", 10, None, 4),
                ("RX PKT", 8, None, 2),
                ("TX PKT", 8, None, 2),
                ("DROPS", 7, None, 3),
                ("ERRS", 7, None, 3),
                ("LINK", 9, None, 1),
            ],
        ),
        (
            Panel::Sockets,
            &[
                ("PROTO", 6, None, 5),
                ("LOCAL", 21, Some(SortKey::Name), 0),
                ("REMOTE", 21, None, 6),
                ("STATE", 11, None, 5),
                ("RX", 10, Some(SortKey::Net), 4),
                ("TX", 10, None, 4),
                ("OWNER", 16, None, 7),
            ],
        ),
        (
            Panel::Communication,
            &[
                ("FROM", 18, Some(SortKey::Name), 0),
                ("", 1, None, 5),
                ("TO", 18, None, 0),
                ("PROTO", 5, None, 5),
                ("TX RATE", 10, Some(SortKey::Net), 5),
                ("SOCK", 4, None, 2),
                ("EVIDENCE", 13, None, 3),
            ],
        ),
        (
            Panel::Containers,
            &[
                ("NAME", 16, Some(SortKey::Name), 0),
                ("STATE", 9, None, 6),
                ("CPU%", 6, Some(SortKey::Cpu), 5),
                ("MEMORY", 9, Some(SortKey::Mem), 5),
                ("WORKSET", 9, None, 3),
                ("LIMIT", 9, None, 2),
                ("THROTTLE", 8, None, 4),
                ("NET", 10, Some(SortKey::Net), 5),
                ("DISK I/O", 10, Some(SortKey::Io), 5),
                ("PIDS", 5, None, 1),
                ("IMAGE / UNIT", 14, None, 1),
            ],
        ),
        (
            Panel::Gpus,
            &[
                ("GPU", 18, Some(SortKey::Name), 0),
                ("TYPE", 5, None, 3),
                ("DRIVER", 9, None, 2),
                ("UTIL", 10, None, 3),
                ("%", 6, Some(SortKey::Gpu), 5),
                ("MEM", 9, Some(SortKey::Mem), 5),
                ("OF", 9, None, 2),
                ("TEMP", 6, None, 4),
                ("POWER", 8, None, 4),
                ("LIMIT", 8, None, 1),
                ("CLOCK", 9, None, 1),
                ("P", 3, None, 1),
            ],
        ),
        (
            Panel::GpuClients,
            &[
                ("PROCESS", 18, Some(SortKey::Name), 0),
                ("DEVICE", 18, None, 3),
                ("ENGINE%", 8, Some(SortKey::Gpu), 5),
                ("MEMORY", 9, Some(SortKey::Mem), 5),
                ("ENGINES", 28, None, 2),
            ],
        ),
        (
            Panel::ClusterNodes,
            &[
                ("NODE", 8, Some(SortKey::Name), 0),
                ("STATE", 10, None, 2),
                ("AGENT", 10, None, 3),
                ("CPU%", 6, Some(SortKey::Cpu), 5),
                ("LOAD", 6, None, 1),
                ("MEMORY", 19, Some(SortKey::Mem), 2),
                ("GPUS", 4, None, 5),
                ("GPU UTIL", 10, None, 3),
                ("GPU%", 6, Some(SortKey::Gpu), 5),
                ("GPU POWER", 9, None, 2),
                ("FABRIC ↓", 10, None, 2),
                ("FABRIC ↑", 10, None, 2),
            ],
        ),
        (
            Panel::Sensors,
            &[
                ("SENSOR", 20, Some(SortKey::Name), 0),
                ("KIND", 11, None, 2),
                ("VALUE", 10, Some(SortKey::Value), 5),
                ("HIGH", 7, None, 3),
                ("CRIT", 7, None, 3),
            ],
        ),
        (
            Panel::Batteries,
            &[
                ("SUPPLY", 8, Some(SortKey::Name), 5),
                ("STATUS", 12, None, 5),
                ("CHARGE", 12, None, 0),
                ("%", 5, None, 5),
                ("POWER", 8, None, 4),
                ("LEFT", 7, None, 5),
                ("HEALTH", 7, None, 3),
                ("CYCLES", 6, None, 2),
            ],
        ),
        (
            Panel::Events,
            &[
                ("TIME", 8, None, 5),
                ("SEV", 4, None, 5),
                ("TYPE", 8, None, 3),
                ("EVENT", 30, None, 0),
            ],
        ),
        (
            Panel::Firewall,
            &[
                ("RULE", 20, Some(SortKey::Name), 0),
                ("CHAIN", 14, None, 4),
                ("VERDICT", 8, None, 5),
                ("PKT/S", 9, Some(SortKey::Net), 5),
                ("RATE", 10, None, 5),
                ("PACKETS", 10, None, 3),
                ("BYTES", 9, None, 2),
            ],
        ),
        (
            Panel::Collectors,
            &[
                ("SOURCE", 11, None, 5),
                ("STATUS", 11, None, 5),
                ("COST", 8, None, 4),
                ("EVERY", 6, None, 3),
                ("MISSED", 6, None, 2),
                ("DETAIL", 20, None, 0),
            ],
        ),
        (
            Panel::Relations,
            &[
                ("RELATION", 13, None, 5),
                ("ENTITY", 24, None, 0),
                ("TRAFFIC", 10, None, 2),
                ("EVIDENCE", 13, None, 1),
            ],
        ),
    ];
    for (panel, want) in all {
        let cols = for_panel(&g, panel, 4.0, Some(&me));
        let got: Vec<_> = cols
            .iter()
            .map(|c| (c.title, c.width, c.sort, c.priority))
            .collect();
        assert_eq!(got, want, "{panel:?}");
    }
    // Services share the workloads' columns.
    let a: Vec<_> = for_panel(&g, Panel::Services, 1.0, None)
        .iter()
        .map(|c| c.title)
        .collect();
    let b: Vec<_> = for_panel(&g, Panel::Containers, 1.0, None)
        .iter()
        .map(|c| c.title)
        .collect();
    assert_eq!(a, b);
}

#[test]
fn flexible_columns_are_the_ones_that_absorb_spare_width() {
    let g = SystemGraph::default();
    let me = nid(EntityKind::Process, "1:1");
    for (panel, flex) in [
        (Panel::Processes, vec!["COMMAND"]),
        (Panel::Cpus, vec!["USAGE"]),
        (Panel::BlockDevices, vec!["MODEL"]),
        (Panel::Mounts, vec!["MOUNT"]),
        (Panel::Interfaces, vec!["INTERFACE"]),
        (Panel::Sockets, vec!["LOCAL"]),
        (Panel::Communication, vec!["FROM", "TO"]),
        (Panel::Containers, vec!["NAME"]),
        (Panel::Gpus, vec!["GPU"]),
        (Panel::GpuClients, vec!["PROCESS"]),
        (Panel::ClusterNodes, vec!["NODE"]),
        (Panel::Sensors, vec!["SENSOR"]),
        (Panel::Batteries, vec!["CHARGE"]),
        (Panel::Events, vec!["EVENT"]),
        (Panel::Firewall, vec!["RULE"]),
        (Panel::Collectors, vec!["DETAIL"]),
        (Panel::Relations, vec!["ENTITY"]),
    ] {
        let cols = for_panel(&g, panel, 4.0, Some(&me));
        let got: Vec<_> = cols.iter().filter(|c| c.flex).map(|c| c.title).collect();
        assert_eq!(got, flex, "{panel:?}");
    }
    let right = |panel, titles: &[&str]| {
        let cols = for_panel(&g, panel, 4.0, Some(&me));
        let got: Vec<_> = cols.iter().filter(|c| c.right).map(|c| c.title).collect();
        assert_eq!(got, titles, "{panel:?}");
    };
    right(
        Panel::Processes,
        &[
            "PID", "CPU%", "MEM", "VIRT", "THR", "DISK I/O", "NET", "AGE",
        ],
    );
    right(Panel::Cpus, &["%", "FREQ"]);
    right(Panel::Sensors, &["VALUE", "HIGH", "CRIT"]);
    right(Panel::Events, &[]);
}

#[test]
fn process_cells_show_identity_state_load_and_the_command() {
    let g = graph(vec![
        nu(EntityKind::Process, "1:1")
            .attr("pid", 11u64)
            .text("name", "demo")
            .text("cmdline", "/opt/demo/bin/demo --serve")
            .text("user", "alice")
            .text("state_code", "R")
            .metric("cpu_usage_percent", Metric::f64(340.0))
            .metric("rss_bytes", Metric::u64(3 * 1024 * 1024))
            .metric("virtual_bytes", unavailable(Unavailable::PermissionDenied))
            .metric("threads", Metric::u64(12))
            .metric("io_read_bytes_per_second", Metric::f64(1024.0))
            .metric("io_write_bytes_per_second", Metric::f64(1024.0))
            .metric("age_seconds", Metric::u64(3_700)),
        nu(EntityKind::Process, "2:1")
            .attr("pid", 2u64)
            .text("name", "kworker")
            .attr("kernel_thread", true)
            .text("state_code", "D")
            .metric("cpu_usage_percent", Metric::f64(100.0)),
        nu(EntityKind::Process, "3:1")
            .attr("pid", 3u64)
            .text("name", "rtop")
            .attr("is_self", true)
            .text("state_code", "Z")
            .metric("cpu_usage_percent", Metric::f64(250.0)),
        nu(EntityKind::Process, "4:1")
            .attr("pid", 4u64)
            .text("name", "plain")
            .text("cmdline", "")
            .text("state_code", "T")
            .metric("cpu_usage_percent", Metric::f64(0.0)),
        nu(EntityKind::Process, "5:1").text("state_code", "S"),
        nu(EntityKind::Process, "6:1").text("name", "other"),
    ]);
    let cols = columns::processes(&g, 4.0);
    let p = |k: &str| r(EntityKind::Process, k);
    let gone = r(EntityKind::Process, "99:9");

    assert_eq!(cell(&cols, "PID", &p("1:1")), ("11".into(), theme::dim()));
    assert_eq!(cell(&cols, "PID", &p("5:1")), (String::new(), theme::dim()));
    assert_eq!(cell(&cols, "PID", &gone), (String::new(), theme::dim()));
    assert_eq!(cell(&cols, "USER", &p("1:1")).0, "alice");
    assert_eq!(cell(&cols, "USER", &p("2:1")).0, "");

    // The state letter and its colour: running is good, a stuck one is loud.
    assert_eq!(cell(&cols, "S", &p("1:1")), ("R".into(), fg(theme::GOOD)));
    assert_eq!(cell(&cols, "S", &p("2:1")), ("D".into(), bold(theme::BAD)));
    assert_eq!(cell(&cols, "S", &p("3:1")), ("Z".into(), fg(theme::WARN)));
    assert_eq!(cell(&cols, "S", &p("4:1")), ("T".into(), fg(theme::WARN)));
    assert_eq!(cell(&cols, "S", &p("5:1")), ("S".into(), theme::dim()));
    assert_eq!(cell(&cols, "S", &p("6:1")), ("?".into(), theme::dim()));

    // CPU% is a share of all CPUs on the level scale: 340 % of 4 CPUs is 85 %.
    assert_eq!(
        cell(&cols, "CPU%", &p("1:1")),
        ("340.0%".into(), fg(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "CPU%", &p("3:1")),
        ("250.0%".into(), fg(theme::WARN))
    );
    assert_eq!(
        cell(&cols, "CPU%", &p("2:1")),
        ("100.0%".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "CPU%", &p("4:1")),
        ("0.0%".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "CPU%", &p("5:1")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "CPU%", &gone),
        (String::new(), Style::default())
    );
    // Fewer than one CPU counts as one.
    let one = columns::processes(&g, 0.0);
    assert_eq!(cell(&one, "CPU%", &p("3:1")).1, fg(theme::BAD));
    assert_eq!(cell(&one, "CPU%", &p("2:1")).1, fg(theme::BAD));

    assert_eq!(
        cell(&cols, "MEM", &p("1:1")),
        ("3.00 MiB".into(), Style::default())
    );
    assert_eq!(cell(&cols, "MEM", &gone), (String::new(), Style::default()));
    assert_eq!(
        cell(&cols, "VIRT", &p("1:1")),
        ("N/A (perm)".into(), theme::faint())
    );
    assert_eq!(cell(&cols, "THR", &p("1:1")).0, "12");
    assert_eq!(cell(&cols, "DISK I/O", &p("1:1")).0, "2.00 KiB/s");
    assert_eq!(
        cell(&cols, "DISK I/O", &p("2:1")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "NET", &p("1:1")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(cell(&cols, "AGE", &p("1:1")).0, "1h01m");
}

#[test]
fn the_command_column_shows_the_command_line_the_tree_and_the_kind_of_process() {
    let g = graph(vec![
        nu(EntityKind::Process, "1:1")
            .attr("pid", 11u64)
            .text("name", "demo")
            .text("cmdline", "/opt/demo --serve"),
        nu(EntityKind::Process, "2:1")
            .attr("pid", 2u64)
            .text("name", "kworker")
            .attr("kernel_thread", false),
        nu(EntityKind::Process, "3:1")
            .attr("pid", 3u64)
            .text("name", "rtop")
            .text("cmdline", "rtop")
            .attr("is_self", false),
        nu(EntityKind::Process, "4:1")
            .text("name", "x")
            .text("cmdline", ""),
    ]);
    let cols = columns::processes(&g, 4.0);
    let command = &col(&cols, "COMMAND", 0).cell;
    let at = |k: &str, depth| command(&r(EntityKind::Process, k), depth, 40);
    assert_eq!(at("1:1", 0), ("/opt/demo --serve".into(), Style::default()));
    // Tree depth: one level is a corner, deeper levels indent two cells each.
    assert_eq!(at("1:1", 1).0, "└ /opt/demo --serve");
    assert_eq!(at("1:1", 2).0, "  └ /opt/demo --serve");
    assert_eq!(at("1:1", 3).0, "    └ /opt/demo --serve");
    // No command line: the name in brackets, dimmed for kernel threads.
    assert_eq!(at("2:1", 0), ("[kworker]".into(), theme::dim()));
    assert_eq!(at("4:1", 0), ("[x]".into(), Style::default()));
    assert_eq!(at("3:1", 0), ("rtop".into(), fg(theme::CYAN)));
    assert_eq!(
        command(&r(EntityKind::Process, "9:9"), 2, 40),
        (String::new(), Style::default())
    );
}

#[test]
fn cpu_cells_show_core_type_a_bar_and_the_load_level() {
    let g = graph(vec![
        nu(EntityKind::LogicalCpu, "0")
            .attr("index", 0u64)
            .text("core_type", "performance")
            .metric("cpu_usage_percent", Metric::f64(95.0))
            .metric("frequency_mhz", Metric::f64(4200.0)),
        nu(EntityKind::LogicalCpu, "1")
            .attr("index", 12u64)
            .text("core_type", "efficiency")
            .metric("cpu_usage_percent", Metric::f64(10.0)),
        nu(EntityKind::LogicalCpu, "2").attr("index", 3u64),
    ]);
    let cols = columns::cpus(&g);
    let c = |k: &str| r(EntityKind::LogicalCpu, k);
    assert_eq!(cell(&cols, "CPU", &c("0")), ("cpu0".into(), theme::dim()));
    assert_eq!(cell(&cols, "CPU", &c("1")).0, "cpu12");
    assert_eq!(cell(&cols, "CPU", &r(EntityKind::LogicalCpu, "9")).0, "");
    assert_eq!(
        cell(&cols, "TYPE", &c("0")),
        ("P".into(), fg(theme::MAGENTA))
    );
    assert_eq!(cell(&cols, "TYPE", &c("1")).0, "E");
    assert_eq!(cell(&cols, "TYPE", &c("2")).0, "");
    let usage = &col(&cols, "USAGE", 0).cell;
    assert_eq!(usage(&c("0"), 0, 10), ("█████████▌".into(), fg(theme::BAD)));
    assert_eq!(
        usage(&c("1"), 0, 10),
        ("█·········".into(), fg(theme::GOOD))
    );
    assert_eq!(usage(&c("2"), 0, 10), ("··········".into(), fg(theme::DIM)));
    assert_eq!(cell(&cols, "%", &c("0")), ("95.0%".into(), fg(theme::BAD)));
    assert_eq!(cell(&cols, "%", &c("2")), ("N/A".into(), theme::faint()));
    assert_eq!(cell(&cols, "FREQ", &c("0")).0, "4.20 GHz");
}

#[test]
fn storage_cells_mark_partitions_health_and_usage() {
    let g = graph(vec![
        nu(EntityKind::BlockDevice, "sda")
            .text("model", "Invented Disk 1000")
            .text("health", "ok")
            .metric("utilization_percent", Metric::f64(85.0))
            .metric("read_latency_ms", Metric::f64(1.5)),
        nu(EntityKind::BlockDevice, "sda1")
            .attr("partition", true)
            .text("health", "warning"),
        nu(EntityKind::BlockDevice, "sdb")
            .attr("partition", false)
            .text("health", "failing"),
        nu(EntityKind::BlockDevice, "sdc").text("health", "smart-unknown"),
        nu(EntityKind::BlockDevice, "sdd"),
        nu(EntityKind::Mount, "/")
            .text("mount_point", "/")
            .text("fs_type", "ext4")
            .text("source", "/dev/sda1")
            .metric("used_percent", Metric::f64(55.0))
            .metric("used_bytes", Metric::u64(1 << 30)),
        nu(EntityKind::Mount, "/data").metric("used_percent", Metric::f64(10.0)),
        nu(EntityKind::Mount, "/none"),
    ]);
    let cols = columns::block_devices(&g);
    let d = |k: &str| r(EntityKind::BlockDevice, k);
    assert_eq!(
        cell(&cols, "DEVICE", &d("sda")),
        ("sda".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "DEVICE", &d("sda1")),
        (" sda1".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "DEVICE", &d("sdb")),
        ("sdb".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "DEVICE", &r(EntityKind::BlockDevice, "x")),
        (String::new(), Style::default())
    );
    assert_eq!(cell(&cols, "MODEL", &d("sda")).0, "Invented Disk 1000");
    assert_eq!(
        cell(&cols, "HEALTH", &d("sda")),
        ("ok".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "HEALTH", &d("sda1")),
        ("warning".into(), bold(theme::WARN))
    );
    assert_eq!(
        cell(&cols, "HEALTH", &d("sdb")),
        ("failing".into(), bold(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "HEALTH", &d("sdc")),
        ("smart-unknown".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "HEALTH", &d("sdd")),
        ("—".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "BUSY", &d("sda")),
        ("85.0%".into(), fg(theme::BAD))
    );
    assert_eq!(cell(&cols, "R LAT", &d("sda")).0, "1.50 ms");

    let cols = columns::mounts(&g);
    let m = |k: &str| r(EntityKind::Mount, k);
    assert_eq!(cell(&cols, "MOUNT", &m("/")).0, "/");
    assert_eq!(cell(&cols, "FS", &m("/")).0, "ext4");
    assert_eq!(cell(&cols, "SOURCE", &m("/")).0, "/dev/sda1");
    let used_bar = &col(&cols, "USED", 0).cell;
    assert_eq!(
        used_bar(&m("/"), 0, 10),
        ("█████▌····".into(), fg(theme::WARN))
    );
    assert_eq!(
        used_bar(&m("/data"), 0, 10),
        ("█·········".into(), fg(theme::GOOD))
    );
    assert_eq!(
        used_bar(&m("/none"), 0, 10),
        ("··········".into(), fg(theme::DIM))
    );
    assert_eq!(cell(&cols, "%", &m("/")), ("55.0%".into(), fg(theme::WARN)));
    assert_eq!((col(&cols, "USED", 1).cell)(&m("/"), 0, 9).0, "1.00 GiB");
}

#[test]
fn workload_cells_show_state_and_what_it_runs() {
    let g = graph(vec![
        nu(EntityKind::Container, "web")
            .text("name", "web")
            .text("state", "running")
            .text("image", "registry.example.test/web:1")
            .text("unit", "ignored.service"),
        nu(EntityKind::Container, "db")
            .text("health", "unhealthy")
            .text("state", "running")
            .text("unit", "db.service"),
        nu(EntityKind::Container, "ok").text("health", "healthy"),
        nu(EntityKind::Container, "old").text("state", "exited"),
        nu(EntityKind::Container, "dead").text("state", "dead"),
        nu(EntityKind::Container, "odd").text("state", "paused"),
        nu(EntityKind::Container, "none"),
    ]);
    let cols = columns::workloads(&g);
    let c = |k: &str| r(EntityKind::Container, k);
    assert_eq!(
        cell(&cols, "NAME", &c("web")),
        ("web".into(), Style::default().add_modifier(Modifier::BOLD))
    );
    assert_eq!(cell(&cols, "NAME", &r(EntityKind::Container, "x")).0, "");
    assert_eq!(
        cell(&cols, "STATE", &c("web")),
        ("running".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "STATE", &c("db")),
        ("unhealthy".into(), fg(theme::BAD)),
        "health beats state"
    );
    assert_eq!(
        cell(&cols, "STATE", &c("ok")),
        ("healthy".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "STATE", &c("old")),
        ("exited".into(), fg(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "STATE", &c("dead")),
        ("dead".into(), fg(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "STATE", &c("odd")),
        ("paused".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "STATE", &c("none")), ("—".into(), theme::dim()));
    assert_eq!(
        cell(&cols, "IMAGE / UNIT", &c("web")),
        ("registry.example.test/web:1".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "IMAGE / UNIT", &c("db")).0, "db.service");
    assert_eq!(cell(&cols, "IMAGE / UNIT", &c("none")).0, "");
}

#[test]
fn sensor_cells_use_their_unit_and_colour_temperatures_by_their_limit() {
    let sensor = |k: &str, unit: &str| nu(EntityKind::Sensor, k).text("unit", unit);
    let g = graph(vec![
        sensor("hot", "celsius")
            .metric("value", Metric::f64(90.0))
            .metric("critical", Metric::f64(100.0))
            .metric("max", Metric::f64(50.0))
            .text("sensor_kind", "temperature"),
        sensor("warm", "celsius")
            .metric("value", Metric::f64(60.0))
            .metric("max", Metric::f64(100.0)),
        sensor("cool", "celsius")
            .metric("value", Metric::f64(20.0))
            .metric("critical", Metric::f64(100.0)),
        sensor("nolimit", "celsius").metric("value", Metric::f64(70.0)),
        sensor("zerolimit", "celsius")
            .metric("value", Metric::f64(70.0))
            .metric("critical", Metric::f64(0.0)),
        sensor("nolimitvalue", "celsius").metric("critical", Metric::f64(100.0)),
        sensor("stale", "celsius")
            .metric("value", unavailable(Unavailable::PermissionDenied))
            .metric("critical", Metric::f64(100.0)),
        sensor("power", "watts")
            .metric("value", Metric::f64(12.34))
            .metric("critical", Metric::f64(10.0)),
        sensor("fan", "rpm").metric("value", Metric::f64(1234.4)),
        sensor("fan2", "rpm"),
        sensor("rail", "volts").metric("value", Metric::f64(11.9876)),
        sensor("rail2", "volts"),
        sensor("other", "ratio").metric("value", Metric::f64(0.256)),
        NodeUpdate::new(EntityKind::Sensor, nid(EntityKind::Sensor, "nounit"))
            .metric("value", Metric::f64(3.0)),
    ]);
    let cols = columns::sensors(&g);
    let s = |k: &str| r(EntityKind::Sensor, k);
    let value = |k: &str| cell(&cols, "VALUE", &s(k));
    // Critical wins over max; the colour is the share of the limit.
    assert_eq!(value("hot"), ("90°C".into(), fg(theme::BAD)));
    assert_eq!(value("warm"), ("60°C".into(), fg(theme::WARN)));
    assert_eq!(value("cool"), ("20°C".into(), fg(theme::GOOD)));
    assert_eq!(value("nolimit"), ("70°C".into(), Style::default()));
    assert_eq!(value("zerolimit"), ("70°C".into(), Style::default()));
    assert_eq!(value("nolimitvalue"), ("N/A".into(), theme::faint()));
    assert_eq!(value("stale"), ("N/A (perm)".into(), theme::faint()));
    // Other units never take a level colour.
    assert_eq!(value("power"), ("12.3 W".into(), Style::default()));
    assert_eq!(value("fan"), ("1234 RPM".into(), Style::default()));
    assert_eq!(value("fan2"), ("N/A".into(), Style::default()));
    assert_eq!(value("rail"), ("11.988 V".into(), Style::default()));
    assert_eq!(value("rail2"), ("N/A".into(), Style::default()));
    assert_eq!(value("other"), ("0.26".into(), Style::default()));
    assert_eq!(value("nounit"), ("3.00".into(), Style::default()));
    assert_eq!(
        cell(&cols, "VALUE", &r(EntityKind::Sensor, "x")),
        (String::new(), Style::default())
    );
    assert_eq!(cell(&cols, "SENSOR", &s("hot")).0, "hot");
    assert_eq!(cell(&cols, "KIND", &s("hot")).0, "temperature");
    assert_eq!(cell(&cols, "HIGH", &s("hot")).0, "50.0");
    assert_eq!(cell(&cols, "CRIT", &s("hot")).0, "100.0");
}

#[test]
fn power_cells_name_the_status_and_flag_a_low_charge() {
    let g = graph(vec![
        nu(EntityKind::Battery, "BAT0")
            .text("status", "Discharging")
            .metric("capacity_percent", Metric::f64(19.0))
            .metric("power_w", Metric::f64(7.5))
            .metric("time_remaining_seconds", Metric::u64(5_400)),
        nu(EntityKind::Battery, "BAT1")
            .text("status", "Full")
            .metric("capacity_percent", Metric::f64(20.0)),
        nu(EntityKind::PowerSupply, "AC").attr("online", true),
        nu(EntityKind::PowerSupply, "AC2").attr("online", false),
        nu(EntityKind::PowerSupply, "USB"),
    ]);
    let cols = columns::power(&g);
    let b = |k: &str| r(EntityKind::Battery, k);
    let p = |k: &str| r(EntityKind::PowerSupply, k);
    assert_eq!(cell(&cols, "SUPPLY", &b("BAT0")).0, "BAT0");
    assert_eq!(cell(&cols, "STATUS", &b("BAT0")).0, "Discharging");
    assert_eq!(cell(&cols, "STATUS", &p("AC")).0, "online");
    assert_eq!(cell(&cols, "STATUS", &p("AC2")).0, "offline");
    assert_eq!(cell(&cols, "STATUS", &p("USB")).0, "");
    assert_eq!(cell(&cols, "STATUS", &r(EntityKind::Battery, "none")).0, "");
    let charge = &col(&cols, "CHARGE", 0).cell;
    assert_eq!(
        charge(&b("BAT0"), 0, 10),
        ("█▉········".into(), fg(theme::BAD))
    );
    assert_eq!(
        charge(&b("BAT1"), 0, 10),
        ("██········".into(), fg(theme::GOOD))
    );
    assert_eq!(
        charge(&p("AC"), 0, 10),
        ("··········".into(), fg(theme::GOOD))
    );
    assert_eq!(cell(&cols, "%", &b("BAT0")).0, "19");
    assert_eq!(cell(&cols, "POWER", &b("BAT0")).0, "7.5 W");
    assert_eq!(cell(&cols, "LEFT", &b("BAT0")).0, "1h30m");
}

#[test]
fn relationship_cells_read_from_the_inspected_entitys_side() {
    let me = nid(EntityKind::Process, "1:1");
    let other = nid(EntityKind::Process, "2:1");
    let ghost = nid(EntityKind::Socket, "ghost");
    let mut b = Build::new();
    b.nodes(vec![
        nu(EntityKind::Process, "1:1")
            .attr("pid", 1u64)
            .text("name", "me"),
        nu(EntityKind::Process, "2:1")
            .attr("pid", 2u64)
            .text("name", "other"),
        nu(EntityKind::Socket, "sk"),
    ]);
    b.edges(vec![
        EdgeUpdate::new(
            EdgeKind::ParentOf,
            me.clone(),
            other.clone(),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::CommunicatesWith,
            other.clone(),
            me.clone(),
            Evidence::ConntrackCorrelated,
        )
        .metric("tx_bytes_per_second", Metric::f64(2048.0)),
        EdgeUpdate::new(
            EdgeKind::HasThread,
            me.clone(),
            ghost.clone(),
            Evidence::Unresolved,
        ),
    ]);
    let g = b.g;
    let key = |kind, s: &EntityId, t: &EntityId| {
        RowId::Edge(rtop_core::EdgeKey {
            kind,
            source: s.clone(),
            target: t.clone(),
        })
    };
    let parent = key(EdgeKind::ParentOf, &me, &other);
    let comm = key(EdgeKind::CommunicatesWith, &other, &me);
    let thread = key(EdgeKind::HasThread, &me, &ghost);

    let cols = columns::relations(&g, Some(&me));
    assert_eq!(
        cell(&cols, "RELATION", &parent),
        ("child".into(), fg(theme::CYAN))
    );
    assert_eq!(cell(&cols, "RELATION", &comm).0, "receives from");
    assert_eq!(
        cell(&cols, "RELATION", &thread).0,
        "has_thread",
        "kinds without a phrase are named"
    );
    assert_eq!(
        cell(&cols, "ENTITY", &parent),
        ("other (2)  process".into(), Style::default())
    );
    assert_eq!(cell(&cols, "ENTITY", &comm).0, "other (2)  process");
    assert_eq!(
        cell(&cols, "ENTITY", &thread),
        ("socket:ghost  socket".into(), theme::faint())
    );
    assert_eq!(cell(&cols, "TRAFFIC", &comm).0, "2.00 KiB/s");
    assert_eq!(
        cell(&cols, "TRAFFIC", &parent),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "EVIDENCE", &comm),
        ("conntrack correlated".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "EVIDENCE", &parent).0, "kernel confirmed");
    // From the other side the same edge reads the other way round.
    let cols = columns::relations(&g, Some(&other));
    assert_eq!(cell(&cols, "RELATION", &parent).0, "parent");
    assert_eq!(cell(&cols, "RELATION", &comm).0, "sends to");
    assert_eq!(cell(&cols, "ENTITY", &parent).0, "me (1)  process");
    // Without an inspected entity every edge is seen from its target.
    let cols = columns::relations(&g, None);
    assert_eq!(cell(&cols, "RELATION", &parent).0, "parent");
    // Rows that are not edges have no cells.
    for t in ["RELATION", "ENTITY", "TRAFFIC", "EVIDENCE"] {
        assert_eq!(
            cell(&cols, t, &r(EntityKind::Process, "1:1")),
            (String::new(), Style::default()),
            "{t}"
        );
    }
    // Every phrase of the table, outgoing and incoming.
    let phrases = [
        (EdgeKind::ParentOf, "child", "parent"),
        (EdgeKind::OwnsSocket, "socket", "owned by"),
        (EdgeKind::MemberOf, "member of", "member"),
        (EdgeKind::Contains, "contains", "inside"),
        (EdgeKind::AccountedTo, "accounted to", "workload"),
        (EdgeKind::CommunicatesWith, "sends to", "receives from"),
        (EdgeKind::ConnectedTo, "peer", "peer"),
        (EdgeKind::UsesGpu, "uses GPU", "GPU client"),
        (EdgeKind::BackedBy, "backed by", "backs"),
        (EdgeKind::InstanceOf, "instance of", "instance"),
    ];
    let g = SystemGraph::default();
    for (kind, out, inc) in phrases {
        let e = key(kind, &me, &other);
        let cols = columns::relations(&g, Some(&me));
        assert_eq!(cell(&cols, "RELATION", &e).0, out, "{kind:?} out");
        let cols = columns::relations(&g, Some(&other));
        assert_eq!(cell(&cols, "RELATION", &e).0, inc, "{kind:?} in");
    }
}

// ----- accelerators and cluster nodes -----------------------------------------

#[test]
fn gpu_cells_fall_back_through_the_metrics_a_device_has_and_dim_the_borrowed_ones() {
    let g = graph(vec![
        nu(EntityKind::Gpu, "g0")
            .text("name", "Demo Card")
            .attr("index", 1u64)
            .text("node", "n2")
            .text("class", "gpu")
            .text("driver", "demo")
            .text("performance_state", "P0")
            .metric("gpu_usage_percent", Metric::f64(45.0))
            .metric("vram_used_bytes", Metric::u64(1 << 30))
            .metric("vram_total_bytes", Metric::u64(8 << 30))
            .metric("temperature_celsius", Metric::f64(61.0))
            .metric("package_temperature_celsius", Metric::f64(50.0))
            .metric("power_w", Metric::f64(75.0))
            .metric("power_limit_w", Metric::f64(100.0))
            .metric("frequency_mhz", Metric::f64(1500.0)),
        nu(EntityKind::Gpu, "g1")
            .text("name", "Shared Graphics")
            .metric("memory_used_bytes", Metric::u64(2 << 20))
            .metric("shared_memory_total_bytes", Metric::u64(4 << 30))
            .metric("package_temperature_celsius", Metric::f64(50.0)),
        nu(EntityKind::Gpu, "g2")
            .text("name", "Buffers Only")
            .metric("client_memory_resident_bytes", Metric::u64(3 << 20)),
        nu(EntityKind::Gpu, "g3")
            .text("name", "Locked")
            .metric(
                "vram_used_bytes",
                unavailable(Unavailable::PermissionDenied),
            )
            .metric("temperature_celsius", unavailable(Unavailable::Unsupported)),
        nu(EntityKind::Gpu, "g4").text("name", "Bare"),
    ]);
    let cols = columns::gpus(&g);
    let gpu = |k: &str| r(EntityKind::Gpu, k);
    assert_eq!(
        cell(&cols, "GPU", &gpu("g0")),
        (
            "n2 #1 Demo Card".into(),
            Style::default().add_modifier(Modifier::BOLD)
        )
    );
    assert_eq!(
        cell(&cols, "GPU", &r(EntityKind::Gpu, "none")).0,
        "gpu:none"
    );
    assert_eq!(cell(&cols, "GPU", &RowId::Seq(1)).0, "");
    assert_eq!(cell(&cols, "TYPE", &gpu("g0")).0, "gpu");
    assert_eq!(cell(&cols, "DRIVER", &gpu("g0")).0, "demo");
    assert_eq!(cell(&cols, "P", &gpu("g0")).0, "P0");
    assert_eq!(
        cell(&cols, "UTIL", &gpu("g0")),
        (
            rtop_tui::widgets::bar_text(Some(45.0), 20),
            fg(theme::ACCENT)
        )
    );
    assert_eq!(
        cell(&cols, "%", &gpu("g0")),
        ("45.0%".into(), fg(theme::GOOD))
    );
    assert_eq!(cell(&cols, "POWER", &gpu("g0")).0, "75.0 W");
    assert_eq!(cell(&cols, "LIMIT", &gpu("g0")).0, "100.0 W");
    assert_eq!(cell(&cols, "CLOCK", &gpu("g0")).0, "1.50 GHz");

    // The first key it has is shown plainly, a later one dimmed.
    let mem = |k: &str| cell(&cols, "MEM", &gpu(k));
    assert_eq!(mem("g0"), ("1.00 GiB".into(), Style::default()));
    assert_eq!(mem("g1"), ("2.00 MiB".into(), theme::dim()));
    assert_eq!(mem("g2"), ("3.00 MiB".into(), theme::dim()));
    // None measured: the first key's own reason, or N/A.
    assert_eq!(mem("g3"), ("N/A (perm)".into(), theme::faint()));
    assert_eq!(mem("g4"), ("N/A".into(), theme::faint()));
    assert_eq!(cell(&cols, "OF", &gpu("g0")).0, "8.00 GiB");
    assert_eq!(
        cell(&cols, "OF", &gpu("g1")),
        ("4.00 GiB".into(), theme::dim())
    );
    // A package sensor stands in for the device's own, dimmed.
    assert_eq!(
        cell(&cols, "TEMP", &gpu("g0")),
        ("61°C".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "TEMP", &gpu("g1")),
        ("50°C".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "TEMP", &gpu("g3")),
        ("N/A (unsup)".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "TEMP", &r(EntityKind::Gpu, "missing")),
        (String::new(), Style::default())
    );
}

#[test]
fn a_stale_first_choice_is_still_the_first_choice() {
    let mut b = Build::new();
    b.patch(
        OLD,
        vec![nu(EntityKind::Gpu, "g0").metric("vram_used_bytes", Metric::u64(1 << 30))],
    );
    b.status(OLD, CollectorState::Stale);
    let cols = columns::gpus(&b.g);
    assert_eq!(
        cell(&cols, "MEM", &r(EntityKind::Gpu, "g0")),
        ("1.00 GiB*".into(), theme::dim())
    );
}

#[test]
fn accelerator_processes_list_their_busiest_engines_first() {
    let gpu = nid(EntityKind::Gpu, "g0");
    let p1 = nid(EntityKind::Process, "1:1");
    let p2 = nid(EntityKind::Process, "2:1");
    let mut b = Build::new();
    b.nodes(vec![
        NodeUpdate::new(EntityKind::Gpu, gpu.clone()).text("name", "Demo Card"),
        NodeUpdate::new(EntityKind::Process, p1.clone())
            .attr("pid", 1u64)
            .text("name", "render-job"),
        NodeUpdate::new(EntityKind::Process, p2.clone())
            .attr("pid", 2u64)
            .text("name", "idle-job"),
    ]);
    b.edges(vec![
        EdgeUpdate::new(
            EdgeKind::UsesGpu,
            p1.clone(),
            gpu.clone(),
            Evidence::KernelConfirmed,
        )
        .metric("gpu_usage_percent", Metric::f64(70.0))
        .metric("gpu_memory_bytes", Metric::u64(5 << 20))
        .metric("compute_usage_percent", Metric::f64(20.4))
        .metric("video_enhance_usage_percent", Metric::f64(61.0))
        .metric("copy_usage_percent", Metric::f64(0.0))
        .metric("gfx_usage_percent", unavailable(Unavailable::Pending))
        .metric("render_total_bytes", Metric::f64(99.0)),
        EdgeUpdate::new(
            EdgeKind::UsesGpu,
            p2.clone(),
            gpu.clone(),
            Evidence::KernelConfirmed,
        ),
    ]);
    let cols = columns::gpu_clients(&b.g);
    let edge = |p: &EntityId| {
        RowId::Edge(rtop_core::EdgeKey {
            kind: EdgeKind::UsesGpu,
            source: p.clone(),
            target: gpu.clone(),
        })
    };
    assert_eq!(
        cell(&cols, "PROCESS", &edge(&p1)),
        ("render-job (1)".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "DEVICE", &edge(&p1)),
        ("Demo Card".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "ENGINE%", &edge(&p1)).0, "70.0%");
    assert_eq!(cell(&cols, "MEMORY", &edge(&p1)).0, "5.00 MiB");
    assert_eq!(
        cell(&cols, "ENGINES", &edge(&p1)),
        ("video enhance 61%  compute 20%".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "ENGINES", &edge(&p2)).0, "");
    assert_eq!(
        cell(&cols, "ENGINES", &edge(&nid(EntityKind::Process, "9:9"))).0,
        ""
    );
    assert_eq!(cell(&cols, "ENGINES", &r(EntityKind::Gpu, "g0")).0, "");
    assert_eq!(cell(&cols, "PROCESS", &r(EntityKind::Gpu, "g0")).0, "");
}

#[test]
fn cluster_node_cells_are_the_agents_numbers_except_for_this_machine() {
    let g = graph(vec![
        nu(EntityKind::Host, "localhost"),
        host()
            .metric("cpu_usage_percent", Metric::f64(12.5))
            .metric("load_1", Metric::f64(0.55))
            .metric("memory_used_bytes", Metric::u64(2 << 30))
            .metric("memory_total_bytes", Metric::u64(8 << 30))
            .metric("fabric_rx_bytes_per_second", Metric::f64(2048.0)),
        nu(EntityKind::Gpu, "l0")
            .metric("gpu_usage_percent", Metric::f64(40.0))
            .metric("power_w", Metric::f64(100.0)),
        nu(EntityKind::Gpu, "l1")
            .metric("gpu_usage_percent", Metric::f64(60.0))
            .metric("power_w", Metric::f64(50.0)),
        nu(EntityKind::Gpu, "remote")
            .text("node", "c1")
            .metric("gpu_usage_percent", Metric::f64(99.0))
            .metric("power_w", Metric::f64(999.0)),
        nu(EntityKind::ClusterNode, "c0")
            .text("name", "c0")
            .attr("local", true)
            .text("agent", "local"),
        nu(EntityKind::ClusterNode, "c1")
            .text("name", "c1")
            .attr("local", false)
            .text("agent", "streaming")
            .text("slurm_state", "mixed")
            .metric("cpu_usage_percent", Metric::f64(85.0))
            .metric("load_1", Metric::f64(7.25))
            .metric("memory_used_bytes", Metric::u64(1 << 30))
            .metric("memory_total_bytes", Metric::u64(4 << 30))
            .metric("gpus", Metric::u64(8))
            .metric("gpu_usage_percent", Metric::f64(55.0))
            .metric("gpu_power_w", Metric::f64(640.0))
            .metric("fabric_rx_bytes_per_second", Metric::f64(1024.0))
            .metric("fabric_tx_bytes_per_second", Metric::f64(512.0)),
        nu(EntityKind::ClusterNode, "c2")
            .text("name", "c2")
            .text("agent", "starting")
            .metric("memory_used_bytes", Metric::u64(1)),
        nu(EntityKind::ClusterNode, "c3")
            .text("name", "c3")
            .text("agent", "lost"),
        nu(EntityKind::ClusterNode, "c4")
            .text("name", "c4")
            .attr("local", true),
    ]);
    let cols = columns::cluster_nodes(&g);
    let c = |k: &str| r(EntityKind::ClusterNode, k);
    assert_eq!(
        cell(&cols, "NODE", &c("c0")),
        (
            "c0 (here)".into(),
            Style::default().add_modifier(Modifier::BOLD)
        )
    );
    assert_eq!(cell(&cols, "NODE", &c("c1")).0, "c1");
    assert_eq!(
        cell(&cols, "NODE", &r(EntityKind::ClusterNode, "none")).0,
        ""
    );
    assert_eq!(cell(&cols, "NODE", &RowId::Seq(0)).0, "");
    assert_eq!(cell(&cols, "STATE", &c("c1")).0, "mixed");
    assert_eq!(
        cell(&cols, "AGENT", &c("c0")),
        ("local".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "AGENT", &c("c1")),
        ("streaming".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "AGENT", &c("c2")),
        ("starting".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "AGENT", &c("c3")),
        ("lost".into(), fg(theme::WARN))
    );
    assert_eq!(
        cell(&cols, "AGENT", &c("c4")),
        (String::new(), fg(theme::WARN))
    );

    // A remote node reports its own numbers.
    assert_eq!(
        cell(&cols, "CPU%", &c("c1")),
        ("85.0%".into(), fg(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "LOAD", &c("c1")),
        ("7.2".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "MEMORY", &c("c1")),
        ("1.00 GiB / 4.00 GiB".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "GPUS", &c("c1")),
        ("8".into(), Style::default())
    );
    assert_eq!(
        cell(&cols, "GPU%", &c("c1")),
        ("55.0%".into(), fg(theme::WARN))
    );
    assert_eq!(
        cell(&cols, "GPU UTIL", &c("c1")),
        (
            rtop_tui::widgets::bar_text(Some(55.0), 20),
            fg(theme::ACCENT)
        )
    );
    assert_eq!(cell(&cols, "GPU POWER", &c("c1")).0, "640.0 W");
    assert_eq!(cell(&cols, "FABRIC ↓", &c("c1")).0, "1.00 KiB/s");
    assert_eq!(cell(&cols, "FABRIC ↑", &c("c1")).0, "512 B/s");
    assert_eq!(
        cell(&cols, "CPU%", &c("c3")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "MEMORY", &c("c2")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "GPUS", &c("c3")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "GPU%", &c("c3")),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "CPU%", &RowId::Seq(0)),
        ("N/A".into(), theme::faint())
    );

    // This machine: its host's metrics, and its own (not remote) accelerators.
    assert_eq!(
        cell(&cols, "CPU%", &c("c0")),
        ("12.5%".into(), fg(theme::GOOD))
    );
    assert_eq!(cell(&cols, "LOAD", &c("c0")).0, "0.6");
    assert_eq!(cell(&cols, "MEMORY", &c("c0")).0, "2.00 GiB / 8.00 GiB");
    assert_eq!(
        cell(&cols, "GPUS", &c("c0")).0,
        "2",
        "the remote accelerator is not ours"
    );
    assert_eq!(
        cell(&cols, "GPU%", &c("c0")),
        ("50.0%".into(), fg(theme::WARN))
    );
    assert_eq!(cell(&cols, "GPU POWER", &c("c0")).0, "150.0 W");
    assert_eq!(cell(&cols, "FABRIC ↓", &c("c0")).0, "2.00 KiB/s");
    // Metrics the host lacks fall back to what the node itself says.
    assert_eq!(cell(&cols, "FABRIC ↑", &c("c0")).0, "N/A");
    // No accelerators: a count of none, but no load or power.
    let g = graph(vec![
        nu(EntityKind::ClusterNode, "c0")
            .attr("local", true)
            .metric("fabric_tx_bytes_per_second", Metric::f64(1024.0)),
    ]);
    let cols = columns::cluster_nodes(&g);
    assert_eq!(cell(&cols, "GPUS", &c("c0")).0, "0");
    assert_eq!(cell(&cols, "GPU%", &c("c0")).0, "N/A");
    assert_eq!(cell(&cols, "GPU POWER", &c("c0")).0, "N/A");
    assert_eq!(cell(&cols, "FABRIC ↑", &c("c0")).0, "1.00 KiB/s");
    assert_eq!(cell(&cols, "CPU%", &c("c0")).0, "N/A");
}

// ----- network ------------------------------------------------------------------

#[test]
fn interface_cells_show_state_link_speed_and_fabric_traffic_only_for_fabric_nics() {
    let g = graph(vec![
        nu(EntityKind::Interface, "eth0")
            .text("operstate", "up")
            .metric("rx_bytes_per_second", Metric::f64(2048.0))
            .metric("rx_dropped_per_second", Metric::f64(1.0))
            .metric("tx_dropped_per_second", Metric::f64(2.0))
            .metric("rx_errors_per_second", unavailable(Unavailable::Pending))
            .metric("link_speed_mbps", Metric::f64(10_000.0)),
        nu(EntityKind::Interface, "lo")
            .text("operstate", "unknown")
            .metric("link_speed_mbps", Metric::f64(100.0)),
        nu(EntityKind::Interface, "cxi0")
            .metric("fabric_rx_bytes_per_second", Metric::f64(4096.0))
            .metric(
                "fabric_tx_bytes_per_second",
                unavailable(Unavailable::Unsupported),
            )
            .metric("link_speed_mbps", Metric::f64(999.0)),
        nu(EntityKind::Interface, "wl0"),
    ]);
    let cols = columns::interfaces(&g);
    let i = |k: &str| r(EntityKind::Interface, k);
    assert_eq!(cell(&cols, "INTERFACE", &i("eth0")).0, "eth0");
    assert_eq!(
        cell(&cols, "INTERFACE", &r(EntityKind::Interface, "x")).0,
        ""
    );
    assert_eq!(cell(&cols, "INTERFACE", &RowId::Seq(0)).0, "");
    assert_eq!(
        cell(&cols, "STATE", &i("eth0")),
        ("up".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "STATE", &i("lo")),
        ("unknown".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "STATE", &i("wl0")), ("?".into(), theme::dim()));
    assert_eq!(cell(&cols, "RX", &i("eth0")).0, "2.00 KiB/s");
    assert_eq!(cell(&cols, "DROPS", &i("eth0")).0, "3.0/s");
    assert_eq!(
        cell(&cols, "ERRS", &i("eth0")),
        ("…".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "LINK", &i("eth0")),
        ("10 Gb/s".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "LINK", &i("cxi0")),
        ("999 Mb/s".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "LINK", &i("lo")).0, "100 Mb/s");
    assert_eq!(cell(&cols, "LINK", &i("wl0")), ("—".into(), theme::faint()));
    assert_eq!(
        cell(&cols, "LINK", &RowId::Seq(0)),
        (String::new(), Style::default())
    );
    // 1000 Mb/s is a gigabit.
    let g = graph(vec![
        nu(EntityKind::Interface, "e").metric("link_speed_mbps", Metric::f64(1000.0)),
    ]);
    assert_eq!(
        cell(
            &columns::interfaces(&g),
            "LINK",
            &r(EntityKind::Interface, "e")
        )
        .0,
        "1 Gb/s"
    );

    assert_eq!(
        cell(&cols, "FABRIC ↓", &i("cxi0")),
        ("4.00 KiB/s".into(), fg(theme::CYAN))
    );
    assert_eq!(
        cell(&cols, "FABRIC ↑", &i("cxi0")),
        ("N/A (unsup)".into(), theme::faint())
    );
    assert_eq!(
        cell(&cols, "FABRIC ↓", &i("eth0")),
        (String::new(), Style::default())
    );
    assert_eq!(
        cell(&cols, "FABRIC ↓", &RowId::Seq(0)),
        (String::new(), Style::default())
    );
}

#[test]
fn socket_cells_name_the_endpoints_the_state_and_who_owns_it() {
    let p1 = nid(EntityKind::Process, "1:1");
    let p2 = nid(EntityKind::Process, "2:1");
    let p3 = nid(EntityKind::Process, "3:1");
    let sk = |k: &str| nid(EntityKind::Socket, k);
    let mut b = Build::new();
    b.nodes(vec![
        NodeUpdate::new(EntityKind::Process, p1.clone())
            .attr("pid", 1u64)
            .text("name", "web"),
        NodeUpdate::new(EntityKind::Process, p2.clone())
            .attr("pid", 2u64)
            .text("name", "proxy"),
        NodeUpdate::new(EntityKind::Process, p3.clone())
            .attr("pid", 3u64)
            .text("name", "cron"),
        nu(EntityKind::Socket, "tcp1")
            .text("protocol", "tcp")
            .text("local_address", "192.0.2.10:80")
            .text("remote_address", "198.51.100.7:5555")
            .text("state", "established")
            .metric("tx_bytes_per_second", Metric::f64(10.0)),
        nu(EntityKind::Socket, "listen")
            .text("local_address", "0.0.0.0:22")
            .text("state", "listen"),
        nu(EntityKind::Socket, "u1")
            .text("path", "/run/demo.sock")
            .text("state", "connected"),
        nu(EntityKind::Socket, "u2")
            .text("path", "")
            .text("state", "closed"),
        nu(EntityKind::Socket, "u3"),
        nu(EntityKind::Socket, "peerless").text("path", "/run/x"),
        nu(EntityKind::Socket, "lonely-peer"),
    ]);
    b.edges(vec![
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            p1.clone(),
            sk("tcp1"),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            p1.clone(),
            sk("listen"),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            p2.clone(),
            sk("listen"),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            p3.clone(),
            sk("listen"),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            p2.clone(),
            sk("u1"),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::ConnectedTo,
            sk("u1"),
            sk("u2"),
            Evidence::SocketPeerConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            p3.clone(),
            sk("u2"),
            Evidence::KernelConfirmed,
        ),
        EdgeUpdate::new(
            EdgeKind::ConnectedTo,
            sk("peerless"),
            sk("lonely-peer"),
            Evidence::SocketPeerConfirmed,
        ),
    ]);
    let g = b.g;
    let cols = columns::sockets(&g);
    let s = |k: &str| r(EntityKind::Socket, k);
    assert_eq!(cell(&cols, "PROTO", &s("tcp1")).0, "tcp");
    assert_eq!(cell(&cols, "LOCAL", &s("tcp1")).0, "192.0.2.10:80");
    assert_eq!(cell(&cols, "LOCAL", &s("u1")).0, "/run/demo.sock");
    assert_eq!(
        cell(&cols, "LOCAL", &s("u2")).0,
        "(unnamed)",
        "an empty path is no name"
    );
    assert_eq!(cell(&cols, "LOCAL", &s("u3")).0, "(unnamed)");
    assert_eq!(cell(&cols, "LOCAL", &RowId::Seq(0)).0, "(unnamed)");
    assert_eq!(cell(&cols, "REMOTE", &s("tcp1")).0, "198.51.100.7:5555");
    // A unix peer is shown as the process behind it, else as its own name.
    assert_eq!(cell(&cols, "REMOTE", &s("u1")).0, "peer cron (3)");
    assert_eq!(cell(&cols, "REMOTE", &s("peerless")).0, "lonely-peer");
    assert_eq!(cell(&cols, "REMOTE", &s("u3")).0, "");
    assert_eq!(
        cell(&cols, "STATE", &s("tcp1")),
        ("established".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "STATE", &s("u1")),
        ("connected".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "STATE", &s("listen")),
        ("listen".into(), fg(theme::CYAN))
    );
    assert_eq!(
        cell(&cols, "STATE", &s("u2")),
        ("closed".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "STATE", &s("u3")),
        (String::new(), theme::dim())
    );
    assert_eq!(cell(&cols, "TX", &s("tcp1")).0, "10 B/s");
    assert_eq!(
        cell(&cols, "OWNER", &s("tcp1")),
        ("web (1)".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "OWNER", &s("listen")).0, "web (1) +2");
    assert_eq!(cell(&cols, "OWNER", &s("u3")).0, "—");
    assert_eq!(cell(&cols, "OWNER", &RowId::Seq(0)).0, "");
}

#[test]
fn communication_cells_name_both_ends_the_protocol_and_the_evidence() {
    let a = nid(EntityKind::Process, "1:1");
    let c = nid(EntityKind::Process, "2:1");
    let mut b = Build::new();
    b.nodes(vec![
        NodeUpdate::new(EntityKind::Process, a.clone())
            .attr("pid", 1u64)
            .text("name", "web"),
        NodeUpdate::new(EntityKind::Process, c.clone())
            .attr("pid", 2u64)
            .text("name", "db"),
    ]);
    b.edges(vec![
        EdgeUpdate::new(
            EdgeKind::CommunicatesWith,
            a.clone(),
            c.clone(),
            Evidence::EndpointMatched,
        )
        .attr("protocol", "tcp")
        .metric("tx_bytes_per_second", Metric::f64(1536.0))
        .metric("sockets", Metric::u64(3)),
        EdgeUpdate::new(
            EdgeKind::CommunicatesWith,
            c.clone(),
            a.clone(),
            Evidence::Inferred,
        ),
    ]);
    let cols = columns::communication(&b.g);
    let e = |s: &EntityId, t: &EntityId| {
        RowId::Edge(rtop_core::EdgeKey {
            kind: EdgeKind::CommunicatesWith,
            source: s.clone(),
            target: t.clone(),
        })
    };
    let ab = e(&a, &c);
    assert_eq!(
        cell(&cols, "FROM", &ab),
        ("web (1)".into(), Style::default())
    );
    assert_eq!(cell(&cols, "TO", &ab).0, "db (2)");
    assert_eq!(cell(&cols, "", &ab), ("→".into(), theme::dim()));
    assert_eq!(cell(&cols, "PROTO", &ab), ("TCP".into(), fg(theme::CYAN)));
    assert_eq!(cell(&cols, "TX RATE", &ab).0, "1.50 KiB/s");
    assert_eq!(cell(&cols, "SOCK", &ab).0, "3");
    assert_eq!(
        cell(&cols, "EVIDENCE", &ab),
        ("endpoint matched".into(), theme::dim())
    );
    let ba = e(&c, &a);
    assert_eq!(cell(&cols, "PROTO", &ba), (String::new(), fg(theme::CYAN)));
    assert_eq!(cell(&cols, "EVIDENCE", &ba).0, "inferred");
    // A row that is not an edge: nothing.
    for t in ["FROM", "TO", "PROTO", "EVIDENCE"] {
        assert_eq!(cell(&cols, t, &r(EntityKind::Process, "1:1")).0, "", "{t}");
    }
    assert_eq!(cell(&cols, "EVIDENCE", &e(&c, &c)).0, "");
}

// ----- security -----------------------------------------------------------------

#[test]
fn firewall_cells_colour_the_verdict() {
    let g = graph(vec![
        nu(EntityKind::FirewallRule, "r1")
            .text("name", "ssh in")
            .text("family", "ip")
            .text("chain", "input")
            .text("verdict", "accept")
            .metric("packets_per_second", Metric::f64(12.0))
            .metric("bytes_per_second", Metric::f64(2048.0))
            .metric("packets_total", Metric::u64(900))
            .metric("bytes_total", Metric::u64(1 << 20)),
        nu(EntityKind::FirewallRule, "r2").text("verdict", "drop"),
        nu(EntityKind::FirewallRule, "r3").text("verdict", "reject"),
        nu(EntityKind::FirewallRule, "r4").text("verdict", "counter"),
        nu(EntityKind::FirewallRule, "r5"),
    ]);
    let cols = columns::firewall(&g);
    let f = |k: &str| r(EntityKind::FirewallRule, k);
    assert_eq!(cell(&cols, "RULE", &f("r1")).0, "ssh in");
    assert_eq!(cell(&cols, "RULE", &RowId::Seq(0)).0, "");
    assert_eq!(
        cell(&cols, "CHAIN", &f("r1")),
        ("ip input".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "CHAIN", &f("r5")).0, " ");
    assert_eq!(cell(&cols, "CHAIN", &RowId::Seq(0)).0, "");
    assert_eq!(
        cell(&cols, "VERDICT", &f("r1")),
        ("accept".into(), fg(theme::GOOD))
    );
    assert_eq!(
        cell(&cols, "VERDICT", &f("r2")),
        ("drop".into(), fg(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "VERDICT", &f("r3")),
        ("reject".into(), fg(theme::BAD))
    );
    assert_eq!(
        cell(&cols, "VERDICT", &f("r4")),
        ("counter".into(), theme::dim())
    );
    assert_eq!(
        cell(&cols, "VERDICT", &f("r5")),
        (String::new(), theme::dim())
    );
    assert_eq!(cell(&cols, "PKT/S", &f("r1")).0, "12.0/s");
    assert_eq!(cell(&cols, "RATE", &f("r1")).0, "2.00 KiB/s");
    assert_eq!(cell(&cols, "PACKETS", &f("r1")).0, "900");
    assert_eq!(cell(&cols, "BYTES", &f("r1")).0, "1.00 MiB");
}

fn event(sev: Severity, cat: EventCategory, wall: Option<f64>, msg: &str) -> TelemetryEvent {
    let mut e = TelemetryEvent::new(Timestamp::from_millis(1), sev, cat, SRC, msg);
    e.wall_time = wall;
    e
}

#[test]
fn event_cells_show_the_clock_severity_and_message_by_stable_sequence_number() {
    let mut g = SystemGraph::new(GraphLimits {
        max_nodes: 100,
        max_edges: 100,
        max_events: 3,
    });
    let mut p = GraphPatch::new(SRC, 1, Timestamp::from_millis(1));
    p.events = vec![
        event(Severity::Info, EventCategory::Kernel, None, "first"),
        event(Severity::Info, EventCategory::Device, None, "second"),
        event(
            Severity::Critical,
            EventCategory::Oom,
            Some(90_061.0),
            "oom kill of demo",
        ),
        event(
            Severity::Warning,
            EventCategory::Security,
            Some(59.9),
            "denied",
        ),
        event(
            Severity::Info,
            EventCategory::Process,
            Some(86_399.0),
            "last",
        ),
    ];
    g.apply(p);
    assert_eq!(g.events_dropped(), 2);
    let cols = columns::events(&g);
    let seq = |n: u64| RowId::Seq(n);
    // Sequence numbers count from the oldest event ever seen: 0 and 1 are gone.
    assert_eq!(cell(&cols, "EVENT", &seq(2)).0, "oom kill of demo");
    assert_eq!(cell(&cols, "EVENT", &seq(3)).0, "denied");
    assert_eq!(cell(&cols, "EVENT", &seq(4)).0, "last");
    assert_eq!(cell(&cols, "EVENT", &seq(1)).0, "");
    assert_eq!(cell(&cols, "EVENT", &seq(5)).0, "");
    assert_eq!(cell(&cols, "EVENT", &r(EntityKind::Host, "x")).0, "");
    // UTC clock of a Unix time; a day wraps.
    assert_eq!(
        cell(&cols, "TIME", &seq(2)),
        ("01:01:01".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "TIME", &seq(3)).0, "00:00:59");
    assert_eq!(cell(&cols, "TIME", &seq(4)).0, "23:59:59");
    drop(cols);
    let mut p = GraphPatch::new(SRC, 2, Timestamp::from_millis(2));
    p.events = vec![event(
        Severity::Info,
        EventCategory::Kernel,
        None,
        "no clock",
    )];
    g.apply(p);
    let cols = columns::events(&g);
    assert_eq!(cell(&cols, "TIME", &seq(5)).0, "—");
    assert_eq!(cell(&cols, "TIME", &seq(1)).0, "—");
    // Severities and categories.
    assert_eq!(
        cell(&cols, "SEV", &seq(3)),
        ("WARN".into(), fg(theme::WARN))
    );
    assert_eq!(cell(&cols, "SEV", &seq(4)), ("INFO".into(), theme::dim()));
    assert_eq!(
        cell(&cols, "SEV", &seq(0)),
        (String::new(), Style::default())
    );
    assert_eq!(
        cell(&cols, "TYPE", &seq(3)),
        ("security".into(), fg(theme::CYAN))
    );
    drop(cols);
    let mut p = GraphPatch::new(SRC, 3, Timestamp::from_millis(3));
    p.events = vec![event(Severity::Critical, EventCategory::Oom, None, "x")];
    g.apply(p);
    let cols = columns::events(&g);
    assert_eq!(
        cell(&cols, "SEV", &seq(6)),
        ("CRIT".into(), bold(theme::BAD))
    );
}

#[test]
fn collector_cells_show_health_cost_cadence_and_why() {
    let mut b = Build::new();
    let status = |state, last: Option<u64>, ms: u64, missed: u64, detail: Option<&str>, reason| {
        let mut st = CollectorStatus::pending(std::time::Duration::from_millis(ms));
        st.state = state;
        st.last_duration = last.map(std::time::Duration::from_micros);
        st.missed_deadlines = missed;
        st.detail = detail.map(str::to_owned);
        st.reason = reason;
        st
    };
    for (name, st) in [
        (
            "good",
            status(CollectorState::Available, Some(1_250), 1000, 0, None, None),
        ),
        (
            "slow",
            status(
                CollectorState::Degraded,
                Some(12_000),
                2500,
                3,
                Some("partial: no netlink"),
                None,
            ),
        ),
        (
            "wait",
            status(CollectorState::Pending, None, 500, 0, None, None),
        ),
        (
            "off",
            status(CollectorState::Disabled, None, 500, 0, None, None),
        ),
        (
            "stuck",
            status(CollectorState::Blocked, None, 500, 9, None, None),
        ),
        (
            "gone",
            status(
                CollectorState::Unavailable,
                None,
                500,
                0,
                None,
                Some(Unavailable::PermissionDenied),
            ),
        ),
        (
            "late",
            status(
                CollectorState::Stale,
                None,
                500,
                0,
                Some("kept"),
                Some(Unavailable::TimedOut),
            ),
        ),
    ] {
        b.g.set_collector_status(CollectorId(name), st);
    }
    let cols = columns::collectors(&b.g);
    let c = |k: &'static str| RowId::Collector(k);
    assert_eq!(
        cell(&cols, "SOURCE", &c("good")),
        ("good".into(), Style::default())
    );
    assert_eq!(cell(&cols, "SOURCE", &r(EntityKind::Host, "h")).0, "");
    for (name, text, color) in [
        ("good", "available", theme::GOOD),
        ("slow", "degraded", theme::WARN),
        ("wait", "pending", theme::WARN),
        ("off", "disabled", theme::WARN),
        ("stuck", "blocked", theme::BAD),
        ("gone", "unavailable", theme::BAD),
        ("late", "stale", theme::BAD),
    ] {
        assert_eq!(
            cell(&cols, "STATUS", &c(name)),
            (text.into(), fg(color)),
            "{name}"
        );
    }
    assert_eq!(
        cell(&cols, "STATUS", &c("unknown")),
        (String::new(), Style::default())
    );
    assert_eq!(
        cell(&cols, "COST", &c("good")),
        ("1.2 ms".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "COST", &c("slow")).0, "12.0 ms");
    assert_eq!(cell(&cols, "COST", &c("wait")).0, "—");
    assert_eq!(cell(&cols, "COST", &c("unknown")).0, "—");
    assert_eq!(
        cell(&cols, "EVERY", &c("slow")),
        ("2.5s".into(), theme::dim())
    );
    assert_eq!(cell(&cols, "EVERY", &c("unknown")).0, "");
    assert_eq!(cell(&cols, "MISSED", &c("stuck")).0, "9");
    assert_eq!(cell(&cols, "MISSED", &c("unknown")).0, "");
    assert_eq!(cell(&cols, "DETAIL", &c("slow")).0, "partial: no netlink");
    assert_eq!(cell(&cols, "DETAIL", &c("gone")).0, "permission_denied");
    assert_eq!(
        cell(&cols, "DETAIL", &c("late")).0,
        "kept",
        "the detail wins over the reason"
    );
    assert_eq!(cell(&cols, "DETAIL", &c("good")).0, "");
    assert_eq!(cell(&cols, "DETAIL", &c("unknown")).0, "");
}

#[test]
fn a_load_that_comes_from_a_stale_collector_is_dimmed_not_coloured_by_level() {
    let mut b = Build::new();
    b.patch(
        OLD,
        vec![
            nu(EntityKind::Process, "1:1").metric("cpu_usage_percent", Metric::f64(300.0)),
            nu(EntityKind::LogicalCpu, "0").metric("cpu_usage_percent", Metric::f64(95.0)),
        ],
    );
    b.status(OLD, CollectorState::Stale);
    let cols = columns::processes(&b.g, 4.0);
    assert_eq!(
        cell(&cols, "CPU%", &r(EntityKind::Process, "1:1")),
        ("300.0%*".into(), theme::dim())
    );
    let cols = columns::cpus(&b.g);
    assert_eq!(
        cell(&cols, "%", &r(EntityKind::LogicalCpu, "0")),
        ("95.0%*".into(), theme::dim())
    );
}

// ----- workloads -------------------------------------------------------------

#[test]
fn compose_rows_show_their_containers_totals_and_inventories_their_users() {
    let svc = nid(EntityKind::ComposeService, "p/web");
    let [a, b] = ["a", "b"].map(|k| nid(EntityKind::Container, k));
    let image = nid(
        EntityKind::ContainerImage,
        "docker:local:aa11aa11aa11aa11ffff",
    );
    let unused = nid(EntityKind::ContainerImage, "docker:local:bb22");
    let volume = nid(EntityKind::Volume, "docker:local:db");
    let mount = nid(EntityKind::ContainerMount, "x:/data");
    let mut build = Build::new();
    build.nodes(vec![
        nu(EntityKind::ComposeService, "p/web").text("name", "web"),
        nu(EntityKind::Container, "a")
            .attr("state", "running")
            .attr("health", "healthy")
            .metric("cpu_usage_percent", Metric::f64(30.0))
            .metric("memory_current_bytes", Metric::u64(1 << 20)),
        nu(EntityKind::Container, "b")
            .attr("state", "exited")
            .attr("health", "unhealthy"),
        NodeUpdate::new(EntityKind::ContainerImage, image.clone()).text("name", "web:1"),
        NodeUpdate::new(EntityKind::ContainerImage, unused.clone()).text("name", "web:0"),
        NodeUpdate::new(EntityKind::Volume, volume.clone()).text("name", "db"),
        NodeUpdate::new(EntityKind::ContainerMount, mount.clone()),
    ]);
    let e = |kind, from: &EntityId, to: &EntityId| {
        rtop_core::EdgeUpdate::new(
            kind,
            from.clone(),
            to.clone(),
            rtop_core::Evidence::RuntimeReported,
        )
    };
    build.edges(vec![
        e(EdgeKind::Contains, &svc, &a),
        e(EdgeKind::Contains, &svc, &b),
        e(EdgeKind::InstanceOf, &a, &image),
        e(EdgeKind::BackedBy, &mount, &volume),
    ]);
    let g = build.g;
    let cols = columns::compose(&g);
    let web = RowId::Node(svc);
    assert_eq!(
        cell(&cols, "RUNNING", &web),
        ("1/2".into(), fg(theme::WARN))
    );
    assert_eq!(
        cell(&cols, "HEALTH", &web),
        ("unhealthy".into(), fg(theme::BAD))
    );
    assert_eq!(cell(&cols, "CPU%", &web).0, "30.0%");
    assert_eq!(cell(&cols, "MEMORY", &web).0, "1.00 MiB");
    // A service's own name is bold at the top level and marked as a child below it.
    assert_eq!(
        (col(&cols, "PROJECT / SERVICE", 0).cell)(&web, 1, 20).0,
        "└ web"
    );
    let cols = columns::images(&g);
    assert_eq!(
        cell(&cols, "CONTAINERS", &RowId::Node(image.clone())).0,
        "1"
    );
    assert_eq!(
        cell(&cols, "CONTAINERS", &RowId::Node(unused)),
        ("unused".into(), theme::faint())
    );
    assert_eq!(cell(&cols, "ID", &RowId::Node(image)).0, "aa11aa11aa11");
    let cols = columns::volumes(&g);
    assert_eq!(cell(&cols, "MOUNTS", &RowId::Node(volume)).0, "1");
}
