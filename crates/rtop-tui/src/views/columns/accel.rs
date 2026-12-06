// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Tables of accelerators, the processes using them and cluster nodes.

use ratatui::style::{Modifier, Style};
use rtop_app::project::label_of;
use rtop_app::view::{RowId, SortKey};
use rtop_core::{Node, SystemGraph};

use super::{colored_pct, edge_endpoints, edge_metric, label, node, num, text};
use crate::fmt::{self, Fmt};
use crate::theme;
use crate::widgets::Column;

pub fn gpus(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("GPU", 18, move |r, _, _| {
            (
                r.entity().map_or_else(String::new, |id| label_of(g, id)),
                Style::default().add_modifier(Modifier::BOLD),
            )
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("TYPE", 5, text(g, "class")).prio(3),
        Column::new("DRIVER", 9, text(g, "driver")).prio(2),
        Column::new("UTIL", 10, move |r, _, w| {
            let v = node(g, r).and_then(|n| n.f64("gpu_usage_percent"));
            (
                crate::widgets::bar_text(v, w),
                Style::default().fg(theme::ACCENT),
            )
        })
        .prio(3),
        Column::new("%", 6, colored_pct(g, "gpu_usage_percent", 1.0))
            .right()
            .sort(SortKey::Gpu),
        Column::new(
            "MEM",
            9,
            first_of(
                g,
                [
                    "vram_used_bytes",
                    "memory_used_bytes",
                    "client_memory_resident_bytes",
                ],
                Fmt::Bytes,
            ),
        )
        .right()
        .sort(SortKey::Mem),
        Column::new(
            "OF",
            9,
            first_of(
                g,
                ["vram_total_bytes", "shared_memory_total_bytes"],
                Fmt::Bytes,
            ),
        )
        .right()
        .prio(2),
        // A device without a sensor of its own shows its package's, dimmed.
        Column::new(
            "TEMP",
            6,
            first_of(
                g,
                ["temperature_celsius", "package_temperature_celsius"],
                Fmt::Celsius,
            ),
        )
        .right()
        .prio(4),
        num(g, "POWER", 8, "power_w", Fmt::Watts).prio(4),
        num(g, "LIMIT", 8, "power_limit_w", Fmt::Watts).prio(1),
        num(g, "CLOCK", 9, "frequency_mhz", Fmt::Mhz).prio(1),
        Column::new("P", 3, text(g, "performance_state")).prio(1),
    ]
}

/// The first of `keys` the node measures, dimmed unless it is the first;
/// else the first one's reason for not being measured.
fn first_of<'g, const N: usize>(
    g: &'g SystemGraph,
    keys: [&'static str; N],
    f: Fmt,
) -> impl Fn(&RowId, usize, usize) -> (String, Style) + 'g {
    move |r, _, _| {
        let Some(n) = node(g, r) else {
            return (String::new(), Style::default());
        };
        let found = keys.iter().position(|k| n.f64(k).is_some());
        let (v, style) = fmt::metric(g, n, keys[found.unwrap_or(0)], f);
        match found {
            Some(i) if i > 0 => (v, theme::dim()),
            _ => (v, style),
        }
    }
}

/// The busy engine classes of a process on a device, busiest first.
fn busy_engines(g: &SystemGraph, r: &RowId) -> String {
    let RowId::Edge(key) = r else {
        return String::new();
    };
    let Some(edge) = g.edge(key) else {
        return String::new();
    };
    let mut busy: Vec<(f64, &str)> = edge
        .metrics
        .iter()
        .filter(|(k, _)| **k != "gpu_usage_percent")
        .filter_map(|(k, e)| {
            let class = k.strip_suffix("_usage_percent")?;
            Some((e.metric.as_f64().filter(|v| *v > 0.0)?, class))
        })
        .collect();
    busy.sort_by(|a, b| b.0.total_cmp(&a.0));
    busy.iter()
        .map(|(v, class)| format!("{} {v:.0}%", class.replace('_', " ")))
        .collect::<Vec<_>>()
        .join("  ")
}

/// A node metric; for rtop's own node, taken from this machine's host and
/// GPU entities (agents run only on the other nodes).
fn node_value(g: &SystemGraph, n: &Node, key: &str) -> Option<f64> {
    if !matches!(n.attr("local"), Some(rtop_core::Attr::Bool(true))) {
        return n.f64(key);
    }
    let local_gpus = || {
        g.nodes_of(rtop_core::EntityKind::Gpu)
            .filter(|n| n.text("node").is_none())
    };
    match key {
        "gpus" => Some(local_gpus().count() as f64),
        "gpu_usage_percent" => {
            let v: Vec<f64> = local_gpus().filter_map(|n| n.f64(key)).collect();
            (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
        }
        "gpu_power_w" => {
            let v: Vec<f64> = local_gpus().filter_map(|n| n.f64("power_w")).collect();
            (!v.is_empty()).then(|| v.iter().sum())
        }
        k => g
            .node(&rtop_core::EntityId::host())
            .and_then(|h| h.f64(k))
            .or_else(|| n.f64(k)),
    }
}

/// A node value, styled by `style` of it.
fn nv<'g>(
    g: &'g SystemGraph,
    key: &'static str,
    f: Fmt,
    style: fn(f64) -> Style,
) -> impl Fn(&RowId, usize, usize) -> (String, Style) + 'g {
    move |r, _, _| match node(g, r).and_then(|n| node_value(g, n, key)) {
        Some(v) => (fmt::value(v, f), style(v)),
        None => ("N/A".into(), theme::faint()),
    }
}

fn plain(_: f64) -> Style {
    Style::default()
}

fn by_level(percent: f64) -> Style {
    Style::default().fg(theme::level(percent))
}

pub fn cluster_nodes(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("NODE", 8, move |r, _, _| {
            let n = node(g, r);
            let local =
                n.is_some_and(|n| matches!(n.attr("local"), Some(rtop_core::Attr::Bool(true))));
            (
                format!(
                    "{}{}",
                    n.map_or("", |n| n.label()),
                    if local { " (here)" } else { "" }
                ),
                Style::default().add_modifier(Modifier::BOLD),
            )
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("STATE", 10, text(g, "slurm_state")).prio(2),
        Column::new("AGENT", 10, move |r, _, _| {
            let a = node(g, r).and_then(|n| n.text("agent")).unwrap_or("");
            let st = match a {
                "streaming" | "local" => theme::dim(),
                "starting" => theme::faint(),
                _ => Style::default().fg(theme::WARN),
            };
            (a.to_owned(), st)
        })
        .prio(3),
        Column::new(
            "CPU%",
            6,
            nv(g, "cpu_usage_percent", Fmt::Percent, by_level),
        )
        .right()
        .sort(SortKey::Cpu),
        Column::new("LOAD", 6, nv(g, "load_1", Fmt::Float1, plain))
            .right()
            .prio(1),
        Column::new("MEMORY", 19, move |r, _, _| {
            let n = node(g, r);
            let used = n.and_then(|n| node_value(g, n, "memory_used_bytes"));
            let total = n.and_then(|n| node_value(g, n, "memory_total_bytes"));
            match (used, total) {
                (Some(u), Some(t)) => (
                    format!(
                        "{} / {}",
                        fmt::value(u, Fmt::Bytes),
                        fmt::value(t, Fmt::Bytes)
                    ),
                    Style::default(),
                ),
                _ => ("N/A".into(), theme::faint()),
            }
        })
        .right()
        .sort(SortKey::Mem)
        .prio(2),
        Column::new("GPUS", 4, nv(g, "gpus", Fmt::Count, plain)).right(),
        Column::new("GPU UTIL", 10, move |r, _, w| {
            let v = node(g, r).and_then(|n| node_value(g, n, "gpu_usage_percent"));
            (
                crate::widgets::bar_text(v, w),
                Style::default().fg(theme::ACCENT),
            )
        })
        .prio(3),
        Column::new(
            "GPU%",
            6,
            nv(g, "gpu_usage_percent", Fmt::Percent, by_level),
        )
        .right()
        .sort(SortKey::Gpu),
        Column::new("GPU POWER", 9, nv(g, "gpu_power_w", Fmt::Watts, plain))
            .right()
            .prio(2),
        Column::new(
            "FABRIC ↓",
            10,
            nv(g, "fabric_rx_bytes_per_second", Fmt::Rate, plain),
        )
        .right()
        .prio(2),
        Column::new(
            "FABRIC ↑",
            10,
            nv(g, "fabric_tx_bytes_per_second", Fmt::Rate, plain),
        )
        .right()
        .prio(2),
    ]
}

pub fn gpu_clients(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("PROCESS", 18, move |r, _, _| {
            (edge_endpoints(g, r).0, Style::default())
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("DEVICE", 18, move |r, _, _| {
            (edge_endpoints(g, r).1, theme::dim())
        })
        .prio(3),
        Column::new(
            "ENGINE%",
            8,
            edge_metric(g, "gpu_usage_percent", Fmt::Percent),
        )
        .right()
        .sort(SortKey::Gpu),
        Column::new("MEMORY", 9, edge_metric(g, "gpu_memory_bytes", Fmt::Bytes))
            .right()
            .sort(SortKey::Mem),
        Column::new("ENGINES", 28, move |r, _, _| {
            (busy_engines(g, r), theme::dim())
        })
        .prio(2),
    ]
}

/// Every PCI function: what it is, its driver, its link now against what it
/// could be, and the errors it reported.
pub fn pci_devices(g: &SystemGraph) -> Vec<Column<'_>> {
    let link = move |r: &RowId| {
        let n = node(g, r)?;
        let (speed, width) = (n.f64("link_speed_gts")?, n.f64("link_width")?);
        let full = (n.f64("max_link_speed_gts"), n.f64("max_link_width"));
        Some((
            format!("{speed:.1} GT/s x{width:.0}"),
            full == (Some(speed), Some(width)),
            full.1.is_some_and(|m| width < m),
        ))
    };
    vec![
        Column::new(
            "ADDRESS",
            12,
            label(g, Style::default().add_modifier(Modifier::BOLD)),
        )
        .sort(SortKey::Name),
        Column::new("KIND", 22, text(g, "kind")).flex(),
        Column::new("DRIVER", 12, text(g, "driver")).prio(4),
        Column::new("LINK", 14, move |r, _, _| match link(r) {
            Some((t, _, true)) => (t, Style::default().fg(theme::WARN)),
            Some((t, true, _)) => (t, Style::default()),
            Some((t, false, _)) => (t, theme::dim()),
            None => ("—".into(), theme::faint()),
        })
        .prio(5),
        Column::new("ERRORS", 7, move |r, _, _| {
            let n = node(g, r);
            let total: Option<f64> = [
                "pcie_correctable_errors_total",
                "pcie_nonfatal_errors_total",
                "pcie_fatal_errors_total",
            ]
            .iter()
            .filter_map(|k| n.and_then(|n| n.f64(k)))
            .reduce(|a, b| a + b);
            match total {
                Some(t) if t > 0.0 => (format!("{t:.0}"), Style::default().fg(theme::WARN)),
                Some(_) => ("0".into(), theme::dim()),
                None => ("—".into(), theme::faint()),
            }
        })
        .right()
        .prio(3),
        Column::new("IOMMU", 5, text(g, "iommu_group"))
            .right()
            .prio(1),
    ]
}

/// Memory controllers and their modules, with the errors they counted.
pub fn memory_modules(g: &SystemGraph) -> Vec<Column<'_>> {
    let errors = move |key: &'static str, bad: ratatui::style::Color| {
        move |r: &RowId, _: usize, _: usize| match node(g, r).and_then(|n| n.f64(key)) {
            Some(v) if v > 0.0 => (format!("{v:.0}"), Style::default().fg(bad)),
            Some(_) => ("0".into(), theme::dim()),
            None => ("—".into(), theme::faint()),
        }
    };
    vec![
        Column::new("CONTROLLER / MODULE", 22, move |r, depth, _| {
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
        Column::new("TYPE", 18, text(g, "memory_type")).prio(3),
        num(g, "SIZE", 9, "memory_size_bytes", Fmt::Bytes).prio(4),
        Column::new(
            "CORRECTED",
            9,
            errors("memory_corrected_errors_total", theme::WARN),
        )
        .right()
        .prio(5),
        Column::new(
            "LOST",
            6,
            errors("memory_uncorrected_errors_total", theme::BAD),
        )
        .right()
        .prio(5),
        Column::new("ECC", 7, text(g, "ecc")).prio(2),
        Column::new("LOCATION", 16, text(g, "location")).prio(1),
    ]
}
