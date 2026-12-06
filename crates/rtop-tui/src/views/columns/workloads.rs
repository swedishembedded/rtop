// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Columns of the workload tables: containers and services, Compose
//! projects and services (their containers' totals), images, volumes and
//! networks.

use ratatui::style::{Modifier, Style};
use rtop_app::view::{RowId, SortKey};
use rtop_core::{EdgeKind, EntityKind, SystemGraph, workload};

use super::{colored_pct, disk_io, label, node, num, num_pair, text};
use crate::fmt::Fmt;
use crate::theme;
use crate::widgets::Column;

pub fn workloads(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new(
            "NAME",
            16,
            label(g, Style::default().add_modifier(Modifier::BOLD)),
        )
        .flex()
        .sort(SortKey::Name),
        Column::new("STATE", 9, move |r, _, _| {
            let n = node(g, r);
            let s = n
                .and_then(|n| n.text("health").or_else(|| n.text("state")))
                .unwrap_or("—")
                .to_owned();
            let st = match s.as_str() {
                "running" | "healthy" => Style::default().fg(theme::GOOD),
                "unhealthy" | "exited" | "dead" => Style::default().fg(theme::BAD),
                _ => theme::dim(),
            };
            (s, st)
        })
        .prio(6),
        Column::new("CPU%", 6, colored_pct(g, "cpu_usage_percent", 1.0))
            .right()
            .sort(SortKey::Cpu),
        num(g, "MEMORY", 9, "memory_current_bytes", Fmt::Bytes).sort(SortKey::Mem),
        num(g, "WORKSET", 9, "memory_working_set_bytes", Fmt::Bytes).prio(3),
        num(g, "LIMIT", 9, "memory_limit_bytes", Fmt::Bytes).prio(2),
        num(g, "THROTTLE", 8, "cpu_throttled_percent", Fmt::Percent).prio(4),
        num_pair(
            g,
            "NET",
            10,
            ("network_rx_bytes_per_second", "network_tx_bytes_per_second"),
            Fmt::Rate,
        )
        .prio(5)
        .sort(SortKey::Net),
        disk_io(g),
        num(g, "PIDS", 5, "pids_current", Fmt::Count).prio(1),
        Column::new("IMAGE / UNIT", 14, move |r, _, _| {
            (
                node(g, r)
                    .and_then(|n| n.text("image").or_else(|| n.text("unit")))
                    .unwrap_or("")
                    .to_owned(),
                theme::dim(),
            )
        })
        .prio(1),
    ]
}

/// Compose projects and their services, with their containers' totals.
pub fn compose(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("PROJECT / SERVICE", 18, move |r, depth, _| {
            let name = node(g, r).map_or("", |n| n.label());
            match depth {
                0 => (
                    name.to_owned(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                _ => (format!("└ {name}"), Style::default()),
            }
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("RUNNING", 7, move |r, _, _| {
            let Some(id) = r.entity() else {
                return (String::new(), Style::default());
            };
            let (running, all) = workload::replicas(g, id);
            let st = if running < all {
                Style::default().fg(theme::WARN)
            } else {
                theme::dim()
            };
            (format!("{running}/{all}"), st)
        })
        .right()
        .prio(6),
        Column::new("HEALTH", 9, move |r, _, _| {
            let health = r.entity().and_then(|id| workload::health(g, id));
            let st = match health {
                Some("unhealthy") => Style::default().fg(theme::BAD),
                Some("starting") => Style::default().fg(theme::WARN),
                Some(_) => Style::default().fg(theme::GOOD),
                None => theme::dim(),
            };
            (health.unwrap_or("—").to_owned(), st)
        })
        .prio(5),
        Column::new("CPU%", 6, colored_pct(g, "cpu_usage_percent", 1.0))
            .right()
            .sort(SortKey::Cpu),
        num(g, "MEMORY", 9, "memory_current_bytes", Fmt::Bytes).sort(SortKey::Mem),
        num_pair(
            g,
            "NET",
            10,
            ("network_rx_bytes_per_second", "network_tx_bytes_per_second"),
            Fmt::Rate,
        )
        .prio(4)
        .sort(SortKey::Net),
        disk_io(g),
    ]
}

/// How many `kind` edges reach the row's entity from entities of `from`.
fn used_by(g: &SystemGraph, r: &RowId, kind: EdgeKind, from: EntityKind) -> usize {
    r.entity().map_or(0, |id| {
        g.incoming(id)
            .filter(|e| e.key.kind == kind && e.key.source.kind() == Some(from))
            .count()
    })
}

/// A count of users, "unused" (dim) when there are none.
fn users<'g>(
    g: &'g SystemGraph,
    title: &'static str,
    kind: EdgeKind,
    from: EntityKind,
) -> Column<'g> {
    Column::new(title, 10, move |r, _, _| match used_by(g, r, kind, from) {
        0 => ("unused".to_owned(), theme::faint()),
        n => (n.to_string(), Style::default()),
    })
    .right()
}

/// Images by tag, with their content id and reported size.
pub fn images(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new(
            "IMAGE",
            22,
            label(g, Style::default().add_modifier(Modifier::BOLD)),
        )
        .flex()
        .sort(SortKey::Name),
        Column::new("ID", 12, move |r, _, _| {
            // The content id is the last part of the key; its first 12 digits are shown.
            let hex = r
                .entity()
                .and_then(|id| id.key().rsplit(':').next())
                .unwrap_or("");
            (hex.chars().take(12).collect(), theme::dim())
        })
        .prio(3),
        num(g, "SIZE", 9, "image_size_bytes", Fmt::Bytes).prio(4),
        users(g, "CONTAINERS", EdgeKind::InstanceOf, EntityKind::Container).prio(5),
        Column::new("TAGS", 20, text(g, "tags")).prio(1),
    ]
}

/// Volumes, how many mounts use them, and where they live.
pub fn volumes(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new(
            "VOLUME",
            20,
            label(g, Style::default().add_modifier(Modifier::BOLD)),
        )
        .flex()
        .sort(SortKey::Name),
        Column::new("DRIVER", 8, text(g, "driver")).prio(3),
        users(g, "MOUNTS", EdgeKind::BackedBy, EntityKind::ContainerMount).prio(5),
        Column::new("FILESYSTEM", 14, move |r, _, _| {
            let fs = r.entity().and_then(|id| {
                g.outgoing(id)
                    .find(|e| e.key.kind == EdgeKind::BackedBy)
                    .map(|e| e.key.target.key().to_owned())
            });
            (fs.unwrap_or_default(), theme::dim())
        })
        .prio(2),
        Column::new("MOUNTPOINT", 24, text(g, "mountpoint")).prio(1),
    ]
}

/// Networks, their address ranges and how many containers are on them.
pub fn networks(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new(
            "NETWORK",
            18,
            label(g, Style::default().add_modifier(Modifier::BOLD)),
        )
        .flex()
        .sort(SortKey::Name),
        Column::new("DRIVER", 8, text(g, "driver")).prio(3),
        users(g, "CONTAINERS", EdgeKind::MemberOf, EntityKind::Container).prio(5),
        Column::new("SUBNETS", 18, text(g, "subnets")).prio(4),
        Column::new("BRIDGE", 12, move |r, _, _| {
            let bridge = r.entity().and_then(|id| {
                g.outgoing(id)
                    .find(|e| e.key.kind == EdgeKind::BackedBy)
                    .map(|e| e.key.target.key().to_owned())
            });
            (bridge.unwrap_or_default(), theme::dim())
        })
        .prio(2),
    ]
}
