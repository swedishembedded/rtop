// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The overview screen: a card per subsystem and the insights below them;
//! and the reduced screen of emergency mode.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use rtop_app::insight::insights;
use rtop_app::view::View;
use rtop_app::{Hit, SplitId};
use rtop_core::units::{format_bytes, format_rate};
use rtop_core::{EntityId, EntityKind, Node, Severity, SystemGraph};

use super::{Ctx, na_or, panel_table, pct_color, resizable, rows};
use crate::fmt::{self, Fmt};
use crate::hits::{Axis, HitMap};
use crate::theme;
use crate::widgets::{self, Fill, framed, kv_line, panel};

// ----- overview cards -----------------------------------------------------

/// Borders between rows of overview cards (at most four rows).
const CARD_ROW_IDS: [SplitId; 3] = [
    SplitId("overview.cards.row1"),
    SplitId("overview.cards.row2"),
    SplitId("overview.cards.row3"),
];
/// Borders between card columns, four or two cards to a row.
const CARD_COL_IDS_4: [SplitId; 3] = [
    SplitId("overview.cards4.col1"),
    SplitId("overview.cards4.col2"),
    SplitId("overview.cards4.col3"),
];
const CARD_COL_IDS_2: [SplitId; 1] = [SplitId("overview.cards2.col1")];

struct Card {
    view: View,
    title: &'static str,
    value: String,
    value_color: Color,
    /// The graph is a load on a 0–100 scale, drawn in load lanes.
    lanes: bool,
    series: Vec<Option<f64>>,
    series_max: f64,
    lines: Vec<Line<'static>>,
}

fn card(f: &mut Frame, area: Rect, c: Card, hits: &mut HitMap) {
    let title = Line::from(vec![
        Span::styled(format!(" {} ", c.view.index()), theme::key()),
        Span::styled(format!(" {} ", c.title), theme::title()),
    ]);
    let inner = framed(f, area, panel(title, false));
    hits.push(area, Hit::Tab(c.view));
    if inner.height == 0 {
        return;
    }
    let mut y = inner.y;
    let head = Span::styled(
        c.value.clone(),
        Style::default()
            .fg(c.value_color)
            .add_modifier(Modifier::BOLD),
    );
    f.render_widget(
        Paragraph::new(Line::from(head)),
        Rect {
            y,
            height: 1,
            ..inner
        },
    );
    y += 1;
    let lines_needed = c.lines.len() as u16;
    let graph_h = inner.height.saturating_sub(1 + lines_needed);
    if graph_h > 0 && !c.series.is_empty() {
        let max = if c.series_max > 0.0 {
            c.series_max
        } else {
            c.series.iter().flatten().fold(1.0f64, |a, b| a.max(*b))
        };
        widgets::graph(
            f.buffer_mut(),
            Rect {
                y,
                height: graph_h,
                ..inner
            },
            &c.series,
            max,
            if c.lanes {
                Fill::Lanes
            } else {
                Fill::Solid(c.value_color)
            },
        );
        y += graph_h;
    }
    for l in c.lines {
        if y >= inner.y + inner.height {
            break;
        }
        f.render_widget(
            Paragraph::new(l),
            Rect {
                y,
                height: 1,
                ..inner
            },
        );
        y += 1;
    }
}

/// One line per accelerator of this machine: name, load and memory in use.
fn accelerator_lines(g: &SystemGraph) -> Vec<Line<'static>> {
    let lines: Vec<Line<'static>> = g
        .nodes_of(EntityKind::Gpu)
        // Accelerators of other Slurm nodes belong to the Nodes view.
        .filter(|n| n.attr("node").is_none())
        .map(|n| {
            let load = n.f64("gpu_usage_percent");
            let memory = [
                "vram_used_bytes",
                "memory_used_bytes",
                "client_memory_resident_bytes",
            ]
            .iter()
            .find_map(|k| n.f64(k));
            Line::from(vec![
                Span::raw(format!("{:<24} ", fmt::truncate(n.label(), 24))),
                Span::styled(
                    format!("{:>6} ", na_or(load, Fmt::Percent)),
                    Style::default().fg(pct_color(load)),
                ),
                Span::styled(memory.map_or(String::new(), format_bytes), theme::dim()),
            ])
        })
        .collect();
    if lines.is_empty() {
        vec![Line::from(Span::styled(
            "no accelerator found",
            theme::faint(),
        ))]
    } else {
        lines
    }
}

fn cards(c: &Ctx<'_>) -> Vec<Card> {
    let g = c.g;
    let cpu = c.h("cpu_usage_percent");
    let mem = c.h("memory_used_percent");
    let swap_pct = c
        .h("swap_used_bytes")
        .zip(c.h("swap_total_bytes"))
        .filter(|(_, t)| *t > 0.0)
        .map(|(u, t)| 100.0 * u / t);
    let busiest_disk = g
        .nodes_of(EntityKind::BlockDevice)
        .filter(|d| d.attr("partition") != Some(&rtop_core::Attr::Bool(true)))
        .max_by(|a, b| {
            a.f64("utilization_percent")
                .unwrap_or(-1.0)
                .total_cmp(&b.f64("utilization_percent").unwrap_or(-1.0))
        });
    let root = g.node(&EntityId::new(EntityKind::Mount, "/"));
    let gpu = g.nodes_of(EntityKind::Gpu).max_by(|a, b| {
        a.f64("gpu_usage_percent")
            .unwrap_or(-1.0)
            .total_cmp(&b.f64("gpu_usage_percent").unwrap_or(-1.0))
    });
    let containers: Vec<&Node> = g.nodes_of(EntityKind::Container).collect();
    let top_container = containers.iter().max_by(|a, b| {
        a.f64("cpu_usage_percent")
            .unwrap_or(-1.0)
            .total_cmp(&b.f64("cpu_usage_percent").unwrap_or(-1.0))
    });
    let battery = g.nodes_of(EntityKind::Battery).next();
    let psi_cpu = c.h("psi_cpu_some_avg10");
    let disk_series: Vec<Option<f64>> = c
        .host_series("disk_read_bytes_per_second")
        .iter()
        .zip(c.host_series("disk_write_bytes_per_second"))
        .map(|(a, b)| a.zip(b).map(|(a, b)| a + b))
        .collect();
    let line = |pairs: Vec<(&str, Span<'static>)>| kv_line(pairs);
    let dim = |s: String| Span::styled(s, theme::dim());
    vec![
        Card {
            view: View::Cpu,
            title: "CPU",
            value: na_or(cpu, Fmt::Percent),
            value_color: pct_color(cpu),
            lanes: true,
            series: c.host_series("cpu_usage_percent"),
            series_max: 100.0,
            lines: vec![line(vec![
                ("load", c.hs("load_1", Fmt::Float2)),
                ("cpus", c.hs("logical_cpus", Fmt::Count)),
                (
                    "wait",
                    Span::styled(
                        na_or(psi_cpu, Fmt::Percent),
                        Style::default().fg(pct_color(psi_cpu.map(|p| p * 3.0))),
                    ),
                ),
            ])],
        },
        Card {
            view: View::Memory,
            title: "Memory",
            value: na_or(mem, Fmt::Percent),
            value_color: pct_color(mem),
            lanes: true,
            series: c.host_series("memory_used_percent"),
            series_max: 100.0,
            lines: vec![
                line(vec![
                    ("avail", c.hs("memory_available_bytes", Fmt::Bytes)),
                    ("of", c.hs("memory_total_bytes", Fmt::Bytes)),
                ]),
                line(vec![
                    (
                        "swap",
                        Span::styled(
                            na_or(swap_pct, Fmt::Percent),
                            Style::default().fg(pct_color(swap_pct)),
                        ),
                    ),
                    ("in", c.hs("swap_in_pages_per_second", Fmt::PerSecond)),
                    ("psi", c.hs("psi_memory_some_avg10", Fmt::Percent)),
                ]),
            ],
        },
        Card {
            view: View::Storage,
            title: "Storage",
            value: format!(
                "{} r · {} w",
                c.h("disk_read_bytes_per_second")
                    .map_or("N/A".into(), format_rate),
                c.h("disk_write_bytes_per_second")
                    .map_or("N/A".into(), format_rate)
            ),
            value_color: theme::CYAN,
            lanes: false,
            series: disk_series,
            series_max: 0.0,
            lines: vec![line(vec![
                (
                    "busiest",
                    dim(busiest_disk.map_or("—".into(), |d| {
                        format!(
                            "{} {}",
                            d.label(),
                            na_or(d.f64("utilization_percent"), Fmt::Percent)
                        )
                    })),
                ),
                (
                    "/",
                    Span::styled(
                        root.and_then(|r| r.f64("used_percent"))
                            .map_or("N/A".into(), |u| format!("{u:.0}% full")),
                        Style::default().fg(pct_color(root.and_then(|r| r.f64("used_percent")))),
                    ),
                ),
            ])],
        },
        Card {
            view: View::Network,
            title: "Network",
            value: format!(
                "↓ {}  ↑ {}",
                c.h("network_rx_bytes_per_second")
                    .map_or("N/A".into(), format_rate),
                c.h("network_tx_bytes_per_second")
                    .map_or("N/A".into(), format_rate)
            ),
            value_color: theme::GOOD,
            lanes: false,
            series: c.host_series("network_rx_bytes_per_second"),
            series_max: 0.0,
            lines: vec![line(vec![
                ("tcp", c.hs("tcp_established", Fmt::Count)),
                ("listen", c.hs("sockets_tcp_listening", Fmt::Count)),
                (
                    "retrans",
                    c.hs("tcp_retransmits_per_second", Fmt::PerSecond),
                ),
            ])],
        },
        Card {
            view: View::Gpu,
            title: "GPU",
            value: gpu.map_or("N/A".into(), |g| {
                na_or(g.f64("gpu_usage_percent"), Fmt::Percent)
            }),
            value_color: theme::MAGENTA,
            lanes: true,
            series: gpu
                .map(|g| c.series(&g.id, "gpu_usage_percent"))
                .unwrap_or_default(),
            series_max: 100.0,
            lines: accelerator_lines(g),
        },
        Card {
            view: View::Containers,
            title: "Containers",
            value: if containers.is_empty() {
                "none".into()
            } else {
                format!(
                    "{} running",
                    containers
                        .iter()
                        .filter(|c| c.text("state").is_none_or(|s| s == "running"))
                        .count()
                )
            },
            value_color: theme::ACCENT,
            lanes: false,
            series: Vec::new(),
            series_max: 0.0,
            lines: top_container
                .map(|t| {
                    vec![line(vec![
                        ("top", Span::raw(fmt::truncate(t.label(), 14))),
                        (
                            "cpu",
                            Span::raw(na_or(t.f64("cpu_usage_percent"), Fmt::Percent)),
                        ),
                        (
                            "mem",
                            Span::raw(
                                t.f64("memory_current_bytes")
                                    .map_or("N/A".into(), format_bytes),
                            ),
                        ),
                    ])]
                })
                .unwrap_or_else(|| {
                    vec![Line::from(Span::styled(
                        "no container cgroups found",
                        theme::faint(),
                    ))]
                }),
        },
        Card {
            view: View::Sensors,
            title: "Sensors & power",
            value: c
                .h("temperature_max_celsius")
                .map_or("N/A".into(), |t| format!("{t:.0}°C")),
            value_color: c
                .h("temperature_max_celsius")
                .map_or(theme::FAINT, theme::level),
            lanes: false,
            series: c.host_series("temperature_max_celsius"),
            series_max: 110.0,
            lines: vec![line(vec![
                ("cpu", c.hs("cpu_package_power_w", Fmt::Watts)),
                (
                    "battery",
                    Span::raw(battery.map_or("—".into(), |b| {
                        format!(
                            "{} {}",
                            na_or(b.f64("capacity_percent"), Fmt::Count) + "%",
                            b.text("status").unwrap_or("")
                        )
                    })),
                ),
            ])],
        },
        Card {
            view: View::Security,
            title: "Security",
            value: c.h("security_events_per_minute").map_or_else(
                || {
                    c.host.map_or("N/A".into(), |h| {
                        fmt::metric(c.g, h, "security_events_per_minute", Fmt::Count).0
                    })
                },
                |e| format!("{e:.0} events/min"),
            ),
            value_color: if c.h("security_events_per_minute").unwrap_or(0.0) > 0.0 {
                theme::WARN
            } else {
                theme::GOOD
            },
            lanes: false,
            series: Vec::new(),
            series_max: 0.0,
            lines: vec![line(vec![
                ("conntrack", c.hs("conntrack_entries", Fmt::Count)),
                ("drops", c.hs("conntrack_drops_per_second", Fmt::PerSecond)),
            ])],
        },
    ]
}

pub(super) fn insight_lines(c: &Ctx<'_>, max: usize) -> Vec<Line<'static>> {
    insights(c.g)
        .into_iter()
        .take(max)
        .map(|i| {
            let (mark, color) = match i.severity {
                Severity::Critical => ("▲", theme::BAD),
                Severity::Warning => ("●", theme::WARN),
                Severity::Info => ("ℹ", theme::ACCENT),
            };
            Line::from(vec![
                Span::styled(format!("{mark} "), Style::default().fg(color)),
                Span::raw(i.text),
            ])
        })
        .collect()
}

pub fn overview(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    if c.s.emergency {
        return emergency(f, area, c, hits);
    }
    let all = cards(c);
    let (w, h) = (area.width, area.height);
    if w < 60 || h < 18 {
        // Compact: one summary line per resource, then the table.
        let lines: Vec<Line<'static>> = all
            .iter()
            .take(4)
            .map(|k| {
                Line::from(vec![
                    Span::styled(format!("{:<8}", k.title), theme::dim()),
                    Span::styled(k.value.clone(), Style::default().fg(k.value_color)),
                ])
            })
            .collect();
        let n = lines.len() as u16;
        let r = rows(area, [Constraint::Length(n), Constraint::Min(3)]);
        f.render_widget(Paragraph::new(lines), r[0]);
        return panel_table(f, r[1], c, 0, hits);
    }
    let per_row: usize = if w >= 100 { 4 } else { 2 };
    let card_h: u16 = if h >= 40 {
        8
    } else if h >= 30 {
        7
    } else {
        5
    };
    let max_rows = ((h.saturating_sub(8)) / card_h).max(1) as usize;
    let card_rows = (all.len().div_ceil(per_row))
        .min(max_rows)
        .min(CARD_ROW_IDS.len() + 1);
    let shown = card_rows * per_row;
    let mut constraints: Vec<Constraint> =
        (0..card_rows).map(|_| Constraint::Length(card_h)).collect();
    // Boundaries: between card rows, below the cards, above the table.
    let mut ids: Vec<SplitId> = CARD_ROW_IDS[..card_rows - 1].to_vec();
    ids.push(SplitId("overview.cards"));
    let insight = insight_lines(c, if w >= 140 { 8 } else { 2 });
    let side = w >= 140 && !insight.is_empty();
    let inline_insights = if side { 0 } else { insight.len().min(2) as u16 };
    if inline_insights > 0 {
        constraints.push(Constraint::Length(inline_insights));
        ids.push(SplitId("overview.insights.inline"));
    }
    constraints.push(Constraint::Min(4));
    let r = resizable(Axis::Vertical, area, constraints, &ids, c.s, hits);
    // Column borders are shared by every row of cards.
    let col_ids: &[SplitId] = if per_row == 4 {
        &CARD_COL_IDS_4
    } else {
        &CARD_COL_IDS_2
    };
    for (row, chunk) in all
        .into_iter()
        .take(shown)
        .collect::<Vec<_>>()
        .chunks_mut(per_row)
        .enumerate()
    {
        let cells = resizable(
            Axis::Horizontal,
            r[row],
            (0..per_row).map(|_| Constraint::Ratio(1, per_row as u32)),
            col_ids,
            c.s,
            hits,
        );
        for (i, k) in chunk.iter_mut().enumerate() {
            let k = std::mem::replace(
                k,
                Card {
                    view: View::Overview,
                    title: "",
                    value: String::new(),
                    value_color: theme::TEXT,
                    lanes: false,
                    series: Vec::new(),
                    series_max: 0.0,
                    lines: Vec::new(),
                },
            );
            card(f, cells[i], k, hits);
        }
    }
    let mut next = card_rows;
    if inline_insights > 0 {
        f.render_widget(Paragraph::new(insight.clone()), r[next]);
        next += 1;
    }
    let bottom = r[next];
    if side {
        let parts = resizable(
            Axis::Horizontal,
            bottom,
            [Constraint::Percentage(64), Constraint::Percentage(36)],
            &[SplitId("overview.insights")],
            c.s,
            hits,
        );
        panel_table(f, parts[0], c, 0, hits);
        let inner = framed(
            f,
            parts[1],
            panel(
                Line::from(Span::styled(" Insights ", theme::title())),
                false,
            ),
        );
        f.render_widget(Paragraph::new(insight).wrap(Wrap { trim: true }), inner);
    } else {
        panel_table(f, bottom, c, 0, hits);
    }
}

/// Emergency layout: a minimal summary and the process table, nothing that
/// depends on non-essential collectors.
pub fn emergency(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let summary = vec![
        Line::from(Span::styled(
            "EMERGENCY MODE — minimal collection; press ! to restore",
            Style::default().fg(theme::BAD).add_modifier(Modifier::BOLD),
        )),
        kv_line(vec![
            ("cpu", c.hs("cpu_usage_percent", Fmt::Percent)),
            ("load", c.hs("load_1", Fmt::Float2)),
            ("mem", c.hs("memory_used_percent", Fmt::Percent)),
            ("avail", c.hs("memory_available_bytes", Fmt::Bytes)),
            (
                "psi cpu/mem/io",
                Span::raw(format!(
                    "{} / {} / {}",
                    na_or(c.h("psi_cpu_some_avg10"), Fmt::Percent),
                    na_or(c.h("psi_memory_some_avg10"), Fmt::Percent),
                    na_or(c.h("psi_io_some_avg10"), Fmt::Percent)
                )),
            ),
            ("blocked", c.hs("processes_blocked", Fmt::Count)),
        ]),
    ];
    let r = rows(area, [Constraint::Length(2), Constraint::Min(3)]);
    f.render_widget(Paragraph::new(summary), r[0]);
    panel_table(f, r[1], c, 0, hits);
}
