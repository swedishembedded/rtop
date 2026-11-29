// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Tables of interfaces, sockets and who talks to whom.

use ratatui::style::Style;
use rtop_app::project::label_of;
use rtop_app::view::{RowId, SortKey};
use rtop_core::{EdgeKind, SystemGraph};

use super::{edge_endpoints, edge_metric, m, node, pair, text};
use crate::fmt::{self, Fmt};
use crate::theme;
use crate::widgets::Column;

/// A fabric metric; blank for interfaces that are not fabric NICs.
fn fabric<'g>(
    g: &'g SystemGraph,
    key: &'static str,
) -> impl Fn(&RowId, usize, usize) -> (String, Style) + 'g {
    move |r, _, _| match node(g, r).filter(|n| n.metric(key).is_some()) {
        Some(n) => {
            let (v, st) = fmt::metric(g, n, key, Fmt::Rate);
            (
                v,
                if st == Style::default() {
                    Style::default().fg(theme::CYAN)
                } else {
                    st
                },
            )
        }
        None => (String::new(), Style::default()),
    }
}

pub fn interfaces(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("INTERFACE", 10, move |r, _, _| {
            (
                node(g, r).map_or("", |n| n.label()).to_owned(),
                Style::default(),
            )
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("STATE", 6, move |r, _, _| {
            let s = node(g, r)
                .and_then(|n| n.text("operstate"))
                .unwrap_or("?")
                .to_owned();
            let st = if s == "up" {
                Style::default().fg(theme::GOOD)
            } else {
                theme::dim()
            };
            (s, st)
        }),
        Column::new("RX", 10, m(g, "rx_bytes_per_second", Fmt::Rate))
            .right()
            .sort(SortKey::Net),
        Column::new("TX", 10, m(g, "tx_bytes_per_second", Fmt::Rate)).right(),
        // Fabric NICs (Slingshot/CXI): all traffic, RDMA included.
        Column::new("FABRIC ↓", 10, fabric(g, "fabric_rx_bytes_per_second"))
            .right()
            .prio(4),
        Column::new("FABRIC ↑", 10, fabric(g, "fabric_tx_bytes_per_second"))
            .right()
            .prio(4),
        Column::new("RX PKT", 8, m(g, "rx_packets_per_second", Fmt::PerSecond))
            .right()
            .prio(2),
        Column::new("TX PKT", 8, m(g, "tx_packets_per_second", Fmt::PerSecond))
            .right()
            .prio(2),
        Column::new(
            "DROPS",
            7,
            pair(
                g,
                "rx_dropped_per_second",
                "tx_dropped_per_second",
                Fmt::PerSecond,
            ),
        )
        .right()
        .prio(3),
        Column::new(
            "ERRS",
            7,
            pair(
                g,
                "rx_errors_per_second",
                "tx_errors_per_second",
                Fmt::PerSecond,
            ),
        )
        .right()
        .prio(3),
        Column::new("LINK", 9, move |r, _, _| {
            node(g, r).map_or((String::new(), Style::default()), |n| {
                match n.f64("link_speed_mbps") {
                    Some(v) if v >= 1000.0 => (format!("{:.0} Gb/s", v / 1000.0), theme::dim()),
                    Some(v) => (format!("{v:.0} Mb/s"), theme::dim()),
                    None => ("—".into(), theme::faint()),
                }
            })
        })
        .right()
        .prio(1),
    ]
}

fn owner_of(g: &SystemGraph, r: &RowId) -> String {
    let Some(id) = r.entity() else {
        return String::new();
    };
    let owners: Vec<String> = g
        .incoming(id)
        .filter(|e| e.key.kind == EdgeKind::OwnsSocket)
        .map(|e| label_of(g, &e.key.source))
        .collect();
    match owners.len() {
        0 => "—".into(),
        1 => owners[0].clone(),
        n => format!("{} +{}", owners[0], n - 1),
    }
}

pub fn sockets(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("PROTO", 6, text(g, "protocol")),
        Column::new("LOCAL", 21, move |r, _, _| {
            (
                node(g, r)
                    .and_then(|n| {
                        n.text("local_address")
                            .or_else(|| n.text("path").filter(|p| !p.is_empty()))
                    })
                    .unwrap_or("(unnamed)")
                    .to_owned(),
                Style::default(),
            )
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("REMOTE", 21, move |r, _, _| {
            let n = node(g, r);
            // Unix peers: show who is on the other end, not a socket number.
            let peer = r
                .entity()
                .and_then(|id| g.outgoing(id).find(|e| e.key.kind == EdgeKind::ConnectedTo))
                .map(|e| {
                    let owner = owner_of(g, &RowId::Node(e.key.target.clone()));
                    if owner == "—" {
                        label_of(g, &e.key.target)
                    } else {
                        format!("peer {owner}")
                    }
                });
            (
                n.and_then(|n| n.text("remote_address"))
                    .map(str::to_owned)
                    .or(peer)
                    .unwrap_or_default(),
                Style::default(),
            )
        })
        .prio(6),
        Column::new("STATE", 11, move |r, _, _| {
            let s = node(g, r)
                .and_then(|n| n.text("state"))
                .unwrap_or("")
                .to_owned();
            let st = match s.as_str() {
                "established" | "connected" => Style::default().fg(theme::GOOD),
                "listen" => Style::default().fg(theme::CYAN),
                _ => theme::dim(),
            };
            (s, st)
        })
        .prio(5),
        Column::new("RX", 10, m(g, "rx_bytes_per_second", Fmt::Rate))
            .right()
            .prio(4)
            .sort(SortKey::Net),
        Column::new("TX", 10, m(g, "tx_bytes_per_second", Fmt::Rate))
            .right()
            .prio(4),
        Column::new("OWNER", 16, move |r, _, _| (owner_of(g, r), theme::dim())).prio(7),
    ]
}

pub fn communication(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("FROM", 18, move |r, _, _| {
            (edge_endpoints(g, r).0, Style::default())
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("", 1, |_, _, _| ("→".into(), theme::dim())),
        Column::new("TO", 18, move |r, _, _| {
            (edge_endpoints(g, r).1, Style::default())
        })
        .flex(),
        Column::new("PROTO", 5, move |r, _, _| match r {
            RowId::Edge(k) => (
                g.edge(k)
                    .and_then(|e| e.attr("protocol"))
                    .and_then(|a| a.as_text())
                    .unwrap_or("")
                    .to_uppercase(),
                Style::default().fg(theme::CYAN),
            ),
            _ => (String::new(), Style::default()),
        }),
        Column::new(
            "TX RATE",
            10,
            edge_metric(g, "tx_bytes_per_second", Fmt::Rate),
        )
        .right()
        .sort(SortKey::Net),
        Column::new("SOCK", 4, edge_metric(g, "sockets", Fmt::Count))
            .right()
            .prio(2),
        Column::new("EVIDENCE", 13, move |r, _, _| match r {
            RowId::Edge(k) => (
                g.edge(k)
                    .map_or("", |e| e.evidence.as_str())
                    .replace('_', " "),
                theme::dim(),
            ),
            _ => (String::new(), Style::default()),
        })
        .prio(3),
    ]
}
