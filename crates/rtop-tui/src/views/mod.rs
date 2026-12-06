// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Layouts of the ten views and the inspection page.

pub mod columns;
pub mod cpugrid;
pub mod gpu;
pub mod inspect;
pub mod modals;
mod overview;
mod tabs;
mod workloads;

use overview::insight_lines;
pub use overview::{emergency, overview};

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use rtop_app::view::View;
use rtop_app::{AppState, SplitId};
use rtop_core::units::format_bytes;
use rtop_core::{EntityId, Node, SystemGraph};

use crate::fmt::{self, Fmt};
use crate::hits::{Axis, HitMap, Splitter, boundary_at};
use crate::theme;
use crate::widgets::{self, Fill, framed, kv_line, panel, table};

#[derive(Debug)]
pub struct Ctx<'a> {
    pub s: &'a AppState,
    pub g: &'a SystemGraph,
    pub host: Option<&'a Node>,
    pub ncpu: f64,
}

impl<'a> Ctx<'a> {
    pub fn new(s: &'a AppState, g: &'a SystemGraph) -> Self {
        let host = g.node(&EntityId::host());
        Ctx {
            s,
            g,
            host,
            ncpu: host.and_then(|h| h.f64("logical_cpus")).unwrap_or(1.0),
        }
    }

    pub fn h(&self, key: &str) -> Option<f64> {
        self.host.and_then(|h| h.f64(key))
    }

    /// A summary line of host metrics: `(label, metric, format)` each.
    pub fn stats(&self, items: &[(&str, &str, Fmt)]) -> Line<'static> {
        kv_line(
            items
                .iter()
                .map(|&(label, key, f)| (label, self.hs(key, f)))
                .collect(),
        )
    }

    pub fn hs(&self, key: &str, f: Fmt) -> Span<'static> {
        match self.host {
            Some(h) => fmt::span(self.g, h, key, f),
            None => Span::styled("N/A", theme::faint()),
        }
    }

    pub fn series(&self, id: &EntityId, key: &'static str) -> Vec<Option<f64>> {
        self.s
            .history
            .get(&(id.clone(), key))
            .map(|s| s.live().collect())
            .unwrap_or_default()
    }

    pub fn host_series(&self, key: &'static str) -> Vec<Option<f64>> {
        self.series(&EntityId::host(), key)
    }
}

/// Draws table panel `idx` with its standard columns.
pub fn panel_table(f: &mut Frame, area: Rect, c: &Ctx<'_>, idx: usize, hits: &mut HitMap) {
    let Some(t) = c.s.location.tables.get(idx) else {
        return;
    };
    let cols = columns::for_panel(c.g, t.panel, c.ncpu, c.s.location.inspect.as_ref());
    table(f, area, c.s, idx, &cols, hits, columns::empty_text(t.panel));
}

fn split(dir: Direction, area: Rect, c: impl IntoIterator<Item = Constraint>) -> Vec<Rect> {
    Layout::default()
        .direction(dir)
        .constraints(c)
        .split(area)
        .to_vec()
}

pub fn rows(area: Rect, c: impl IntoIterator<Item = Constraint>) -> Vec<Rect> {
    split(Direction::Vertical, area, c)
}

pub fn cols(area: Rect, c: impl IntoIterator<Item = Constraint>) -> Vec<Rect> {
    split(Direction::Horizontal, area, c)
}

/// Smallest pane a dragged border may leave: its frame and one line.
const MIN_PANE: u16 = 3;

/// Splits `area` like a ratatui `Layout`, then moves every boundary the user dragged
/// (`ids[i]` names the boundary between pane `i` and `i + 1`) and registers
/// each boundary between two non-empty panes as a draggable border.
///
/// Without a dragged boundary the result is exactly the layout's own. A
/// dragged boundary never shrinks a pane below `MIN_PANE` (or below its
/// default, when that is smaller), and empty panes stay empty.
pub fn resizable(
    axis: Axis,
    area: Rect,
    constraints: impl IntoIterator<Item = Constraint>,
    ids: &[SplitId],
    s: &AppState,
    hits: &mut HitMap,
) -> Vec<Rect> {
    let dir = match axis {
        Axis::Vertical => Direction::Vertical,
        Axis::Horizontal => Direction::Horizontal,
    };
    let rects = split(dir, area, constraints);
    debug_assert_eq!(ids.len() + 1, rects.len(), "one id per boundary");
    // Position and length along the axis.
    let extent = |r: Rect| match axis {
        Axis::Vertical => (r.y, r.height),
        Axis::Horizontal => (r.x, r.width),
    };
    // `area` from `a` to `z` along the axis.
    let cut = |a: u16, z: u16| match axis {
        Axis::Vertical => Rect::new(area.x, a, area.width, z - a),
        Axis::Horizontal => Rect::new(a, area.y, z - a, area.height),
    };
    let (start, len) = extent(area);
    let n = rects.len();
    let size = |i: usize| extent(rects[i]).1;
    let min: Vec<u16> = (0..n).map(|i| size(i).min(MIN_PANE)).collect();
    let draggable = |i: usize| size(i) > 0 && size(i + 1) > 0;
    // e[i]..e[i + 1] is pane i; the user moves e[1..n].
    let mut e: Vec<u16> = rects.iter().map(|r| extent(*r).0).collect();
    e.push(start + len);
    for (i, id) in ids.iter().enumerate() {
        if let Some(p) = s.splits.get(id).filter(|_| draggable(i)) {
            e[i + 1] = boundary_at(start, len, *p);
        }
    }
    e[0] = start;
    // Keep every pane at its minimum: forward from the start, then back
    // from the end (the defaults satisfy both, so this always succeeds).
    for i in 1..n {
        e[i] = e[i].max(e[i - 1] + min[i - 1]);
    }
    for i in (1..n).rev() {
        e[i] = e[i].min(e[i + 1].saturating_sub(min[i]));
    }
    for (i, id) in ids.iter().enumerate().filter(|(i, _)| draggable(*i)) {
        let boundary = e[i + 1];
        hits.splitter(Splitter {
            id: *id,
            axis,
            line: cut(boundary - 1, boundary + 1),
            boundary,
            start,
            len,
        });
    }
    e.windows(2).map(|w| cut(w[0], w[1])).collect()
}

/// Columns a summary's text gets in a frame `inner_w` wide: half of them
/// when graphs sit beside it.
fn summary_text_width(inner_w: u16, has_graphs: bool) -> u16 {
    if has_graphs && inner_w >= 70 {
        inner_w / 2
    } else {
        inner_w
    }
}

fn summary_text(lines: Vec<Line<'static>>) -> Paragraph<'static> {
    Paragraph::new(lines).wrap(Wrap { trim: true })
}

/// Rows a summary block needs in an area `width` wide: its lines as
/// `summary_block` wraps them, and the frame.
fn summary_rows(lines: &[Line<'static>], has_graphs: bool, width: u16) -> u16 {
    let text_w = summary_text_width(width.saturating_sub(2), has_graphs);
    let rows = summary_text(lines.to_vec()).line_count(text_w);
    u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2)
}

fn summary_block(
    f: &mut Frame,
    area: Rect,
    title: &str,
    lines: Vec<Line<'static>>,
    graphs: Vec<(String, Vec<Option<f64>>, f64, Fill)>,
) {
    let inner = framed(
        f,
        area,
        panel(
            Line::from(Span::styled(format!(" {title} "), theme::title())),
            false,
        ),
    );
    if inner.height == 0 {
        return;
    }
    let text_w = summary_text_width(inner.width, !graphs.is_empty());
    f.render_widget(
        summary_text(lines),
        Rect {
            width: text_w,
            ..inner
        },
    );
    if text_w < inner.width {
        let gx = inner.x + text_w + 1;
        let gw = inner.width - text_w - 1;
        let each = (inner.height / graphs.len() as u16).max(1);
        for (i, (label, series, max, color)) in graphs.into_iter().enumerate() {
            let y = inner.y + i as u16 * each;
            if y >= inner.y + inner.height {
                break;
            }
            f.render_widget(
                Paragraph::new(Span::styled(label, theme::dim())),
                Rect {
                    x: gx,
                    y,
                    width: gw,
                    height: 1,
                },
            );
            let max = if max > 0.0 {
                max
            } else {
                series.iter().flatten().fold(1.0f64, |a, b| a.max(*b))
            };
            widgets::graph(
                f.buffer_mut(),
                Rect {
                    x: gx,
                    y: y + 1,
                    width: gw,
                    height: each.saturating_sub(1).max(1),
                },
                &series,
                max,
                color,
            );
        }
    }
}

fn pct_color(v: Option<f64>) -> Color {
    v.map_or(theme::FAINT, theme::level)
}

fn na_or(v: Option<f64>, f: Fmt) -> String {
    v.map_or("N/A".into(), |v| fmt::value(v, f))
}

pub fn cpu(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    // The grid gets as many rows as it needs to show every CPU, up to 60%
    // of the view; the scheduler summary sits beside it when wide enough.
    const SIDE_W: u16 = 46;
    let ncpu = c.s.panel_rows(0).len();
    let max_rows = (area.height * 3 / 5).saturating_sub(2).max(1);
    // The scheduler summary yields its space whenever the grid would
    // otherwise have to fall back to smaller cells.
    let wide = area.width >= 110 && cpugrid::full_cells(ncpu, area.width - SIDE_W - 2, max_rows);
    // Full cells take the same rows at any width they fit in, so the
    // grid's rows do not depend on the summary beside it.
    let grid_rows = cpugrid::wanted_rows(ncpu, area.width.saturating_sub(2), max_rows);
    let top_h = (grid_rows + 2)
        .max(if wide { 10 } else { 3 })
        .min(area.height.saturating_sub(4).max(3));
    let r = resizable(
        Axis::Vertical,
        area,
        [Constraint::Length(top_h), Constraint::Min(4)],
        &[SplitId("cpu.grid")],
        c.s,
        hits,
    );
    let top = if wide {
        resizable(
            Axis::Horizontal,
            r[0],
            [Constraint::Min(20), Constraint::Length(SIDE_W)],
            &[SplitId("cpu.scheduler")],
            c.s,
            hits,
        )
    } else {
        vec![r[0]]
    };
    cpugrid::render(f, top[0], c, 0, hits);
    if top.len() > 1 {
        let model = c
            .host
            .and_then(|h| h.text("cpu_model"))
            .unwrap_or("CPU")
            .to_owned();
        let lines = vec![
            Line::from(Span::styled(model, theme::title())),
            c.stats(&[
                ("busy", "cpu_usage_percent", Fmt::Percent),
                ("user", "cpu_user_percent", Fmt::Percent),
                ("system", "cpu_system_percent", Fmt::Percent),
            ]),
            c.stats(&[
                ("iowait", "cpu_iowait_percent", Fmt::Percent),
                ("steal", "cpu_steal_percent", Fmt::Percent),
            ]),
            kv_line(vec![(
                "load",
                Span::raw(format!(
                    "{} {} {}",
                    na_or(c.h("load_1"), Fmt::Float2),
                    na_or(c.h("load_5"), Fmt::Float2),
                    na_or(c.h("load_15"), Fmt::Float2)
                )),
            )]),
            c.stats(&[
                ("runnable", "tasks_runnable", Fmt::Count),
                ("blocked", "procs_blocked", Fmt::Count),
            ]),
            c.stats(&[
                (
                    "ctx switches",
                    "context_switches_per_second",
                    Fmt::PerSecond,
                ),
                ("irqs", "interrupts_per_second", Fmt::PerSecond),
            ]),
            c.stats(&[
                ("forks", "forks_per_second", Fmt::PerSecond),
                ("package", "cpu_package_power_w", Fmt::Watts),
            ]),
            c.stats(&[
                ("pressure some", "psi_cpu_some_avg10", Fmt::Percent),
                ("60s", "psi_cpu_some_avg60", Fmt::Percent),
            ]),
        ];
        summary_block(
            f,
            top[1],
            "Scheduler",
            lines,
            vec![
                (
                    "utilisation".into(),
                    c.host_series("cpu_usage_percent"),
                    100.0,
                    Fill::Lanes,
                ),
                (
                    "pressure".into(),
                    c.host_series("psi_cpu_some_avg10"),
                    100.0,
                    Fill::Lanes,
                ),
            ],
        );
    }
    panel_table(f, r[1], c, 1, hits);
}

pub fn memory(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    // Without a total a share is not finite, and its bar stays empty.
    let total = c.h("memory_total_bytes").unwrap_or(0.0);
    let share = |k: &str| c.h(k).map(|v| 100.0 * v / total);
    let bar_w = (area.width / 3).clamp(10, 40) as usize;
    let row = |label: &str, key: &'static str, fill: Fill| {
        let mut spans = vec![Span::styled(format!("{label:<12}"), theme::dim())];
        spans.extend(widgets::bar(share(key), bar_w, fill));
        spans.push(Span::raw(format!(
            " {}",
            c.h(key).map_or("N/A".into(), format_bytes)
        )));
        Line::from(spans)
    };
    let swap_pct = c
        .h("swap_used_bytes")
        .zip(c.h("swap_total_bytes"))
        .map(|(u, t)| 100.0 * u / t);
    let mut swap = vec![Span::styled(format!("{:<12}", "swap used"), theme::dim())];
    swap.extend(widgets::bar(swap_pct, bar_w, Fill::Lanes));
    swap.push(Span::raw(format!(
        " {}",
        c.h("swap_used_bytes").map_or("N/A".into(), format_bytes)
    )));
    let mut lines = vec![
        row("used", "memory_used_bytes", Fill::Lanes),
        row(
            "available",
            "memory_available_bytes",
            Fill::Solid(theme::GOOD),
        ),
        row(
            "page cache",
            "memory_cached_bytes",
            Fill::Solid(theme::CYAN),
        ),
        row(
            "anonymous",
            "memory_anon_bytes",
            Fill::Solid(theme::MAGENTA),
        ),
        row(
            "kernel slab",
            "memory_slab_unreclaimable_bytes",
            Fill::Solid(theme::WARN),
        ),
        Line::from(swap),
        c.stats(&[
            ("swap in", "swap_in_pages_per_second", Fmt::PerSecond),
            ("out", "swap_out_pages_per_second", Fmt::PerSecond),
            ("major faults", "major_faults_per_second", Fmt::PerSecond),
        ]),
        c.stats(&[
            (
                "direct reclaim",
                "direct_reclaim_pages_per_second",
                Fmt::PerSecond,
            ),
            ("PSI some", "psi_memory_some_avg10", Fmt::Percent),
            ("full", "psi_memory_full_avg10", Fmt::Percent),
        ]),
    ];
    lines.extend(insight_lines(c, 6).into_iter().filter(|l| {
        l.spans
            .iter()
            .any(|s| s.content.contains("wap") || s.content.contains("memory"))
    }));
    let top_h = summary_rows(&lines, true, area.width)
        .min(area.height / 2)
        .max(5);
    let r = resizable(
        Axis::Vertical,
        area,
        [Constraint::Length(top_h), Constraint::Min(4)],
        &[SplitId("memory.summary")],
        c.s,
        hits,
    );
    summary_block(
        f,
        r[0],
        "Memory",
        lines,
        vec![
            (
                "used %".into(),
                c.host_series("memory_used_percent"),
                100.0,
                Fill::Lanes,
            ),
            (
                "memory pressure".into(),
                c.host_series("psi_memory_some_avg10"),
                100.0,
                Fill::Lanes,
            ),
        ],
    );
    // Processes above; memory modules below, as a tab, where there is room.
    if r[1].height < 14 {
        return panel_table(f, r[1], c, 0, hits);
    }
    let t = resizable(
        Axis::Vertical,
        r[1],
        [Constraint::Percentage(70), Constraint::Min(4)],
        &[SplitId("memory.tables")],
        c.s,
        hits,
    );
    panel_table(f, t[0], c, 0, hits);
    tabs::tabbed(f, t[1], c, hits);
}

/// A summary block above two tables: title, text lines, graphs.
pub type Summary<'a> = (
    &'a str,
    Vec<Line<'static>>,
    Vec<(String, Vec<Option<f64>>, f64, Fill)>,
);

pub fn two_tables(
    f: &mut Frame,
    area: Rect,
    c: &Ctx<'_>,
    hits: &mut HitMap,
    first_pct: u16,
    summary: Option<Summary<'_>>,
    [summary_id, tables_id]: [SplitId; 2],
) {
    let mut cons = Vec::new();
    let mut ids = Vec::new();
    let sum_h = summary
        .as_ref()
        .map_or(0, |(_, l, g)| {
            summary_rows(l, !g.is_empty(), area.width).max(5)
        })
        .min(area.height / 3);
    if summary.is_some() && area.height >= 24 {
        cons.push(Constraint::Length(sum_h));
        ids.push(summary_id);
    }
    cons.push(Constraint::Percentage(first_pct));
    cons.push(Constraint::Min(4));
    ids.push(tables_id);
    let r = resizable(Axis::Vertical, area, cons, &ids, c.s, hits);
    let mut i = 0;
    if let Some((title, lines, graphs)) = summary
        && area.height >= 24
    {
        summary_block(f, r[0], title, lines, graphs);
        i = 1;
    }
    panel_table(f, r[i], c, 0, hits);
    panel_table(f, r[i + 1], c, 1, hits);
}

pub fn storage(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let lines = vec![
        c.stats(&[
            ("read", "disk_read_bytes_per_second", Fmt::Rate),
            ("write", "disk_write_bytes_per_second", Fmt::Rate),
        ]),
        c.stats(&[
            ("I/O pressure", "psi_io_some_avg10", Fmt::Percent),
            ("full", "psi_io_full_avg10", Fmt::Percent),
            ("blocked tasks", "procs_blocked", Fmt::Count),
        ]),
        Line::from(Span::styled(
            "Latency and busy time are block-layer accounting, not application-observed latency.",
            theme::faint(),
        )),
    ];
    two_tables(
        f,
        area,
        c,
        hits,
        50,
        Some((
            "Storage",
            lines,
            vec![
                (
                    "read".into(),
                    c.host_series("disk_read_bytes_per_second"),
                    0.0,
                    Fill::Solid(theme::CYAN),
                ),
                (
                    "write".into(),
                    c.host_series("disk_write_bytes_per_second"),
                    0.0,
                    Fill::Solid(theme::MAGENTA),
                ),
            ],
        )),
        [SplitId("storage.summary"), SplitId("storage.tables")],
    );
}

pub fn network(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let mut lines = vec![c.stats(&[
        ("↓", "network_rx_bytes_per_second", Fmt::Rate),
        ("↑", "network_tx_bytes_per_second", Fmt::Rate),
    ])];
    if c.h("fabric_rx_bytes_per_second").is_some() {
        lines.push(c.stats(&[
            ("fabric ↓", "fabric_rx_bytes_per_second", Fmt::Rate),
            ("↑", "fabric_tx_bytes_per_second", Fmt::Rate),
        ]));
    }
    lines.extend([
        c.stats(&[
            ("established", "tcp_established", Fmt::Count),
            ("listening", "sockets_tcp_listening", Fmt::Count),
            ("time-wait", "sockets_tcp_time_wait", Fmt::Count),
            ("udp", "sockets_udp", Fmt::Count),
            ("unix", "sockets_unix", Fmt::Count),
        ]),
        c.stats(&[
            ("retransmits", "tcp_retransmits_per_second", Fmt::PerSecond),
            (
                "failed opens",
                "tcp_attempt_fails_per_second",
                Fmt::PerSecond,
            ),
            ("udp errors", "udp_in_errors_per_second", Fmt::PerSecond),
        ]),
    ]);
    let sum_h = if area.height >= 26 {
        summary_rows(&lines, true, area.width)
    } else {
        0
    };
    let wide = area.width >= 140;
    let r = resizable(
        Axis::Vertical,
        area,
        [
            Constraint::Length(sum_h),
            Constraint::Percentage(55),
            Constraint::Min(4),
        ],
        &[
            SplitId("network.summary"),
            SplitId(if wide {
                "network.wide.tables"
            } else {
                "network.narrow.tables"
            }),
        ],
        c.s,
        hits,
    );
    summary_block(
        f,
        r[0],
        "Network",
        lines,
        vec![
            (
                "receive".into(),
                c.host_series("network_rx_bytes_per_second"),
                0.0,
                Fill::Solid(theme::GOOD),
            ),
            (
                "transmit".into(),
                c.host_series("network_tx_bytes_per_second"),
                0.0,
                Fill::Solid(theme::ACCENT),
            ),
        ],
    );
    if wide {
        let mid = resizable(
            Axis::Horizontal,
            r[1],
            [Constraint::Percentage(50), Constraint::Percentage(50)],
            &[SplitId("network.wide.columns")],
            c.s,
            hits,
        );
        panel_table(f, mid[0], c, 0, hits);
        panel_table(f, mid[1], c, 1, hits);
    } else {
        panel_table(f, r[1], c, 0, hits);
        let low = resizable(
            Axis::Vertical,
            r[2],
            [Constraint::Percentage(50), Constraint::Percentage(50)],
            &[SplitId("network.narrow.lower")],
            c.s,
            hits,
        );
        panel_table(f, low[0], c, 1, hits);
        tabs::tabbed(f, low[1], c, hits);
        return;
    }
    tabs::tabbed(f, r[2], c, hits);
}

pub fn security(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let lines = vec![
        c.stats(&[
            (
                "security events/min",
                "security_events_per_minute",
                Fmt::Count,
            ),
            ("since start", "security_events_total", Fmt::Count),
            ("OOM kills", "oom_kills_total", Fmt::Count),
            ("hardware errors", "hardware_errors_total", Fmt::Count),
        ]),
        kv_line(vec![
            (
                "firewall matches",
                c.hs("firewall_packets_per_second", Fmt::PerSecond),
            ),
            (
                "drops",
                c.hs("firewall_drop_packets_per_second", Fmt::PerSecond),
            ),
            (
                "counted rules",
                Span::raw(format!(
                    "{} of {}",
                    na_or(c.h("firewall_counted_rules"), Fmt::Count),
                    na_or(c.h("firewall_rules"), Fmt::Count)
                )),
            ),
        ]),
        c.stats(&[
            ("conntrack", "conntrack_entries", Fmt::Count),
            ("of", "conntrack_max", Fmt::Count),
            ("drops", "conntrack_drops_per_second", Fmt::PerSecond),
            ("invalid", "conntrack_invalid_per_second", Fmt::PerSecond),
        ]),
        kv_line(vec![(
            "rtop itself",
            Span::raw(format!(
                "{} CPU · {} RSS · nice {}",
                na_or(c.h("rtop_cpu_percent"), Fmt::Percent),
                c.h("rtop_rss_bytes").map_or("N/A".into(), format_bytes),
                na_or(c.h("rtop_nice"), Fmt::Count)
            )),
        )]),
        Line::from(Span::styled(
            "Observation only: rtop never changes audit, logging or firewall configuration.",
            theme::faint(),
        )),
    ];
    let sum_h = if area.height >= 28 {
        summary_rows(&lines, false, area.width).min(area.height / 2)
    } else {
        0
    };
    let r = resizable(
        Axis::Vertical,
        area,
        [
            Constraint::Length(sum_h),
            Constraint::Percentage(40),
            Constraint::Percentage(30),
            Constraint::Min(4),
        ],
        &[
            SplitId("security.summary"),
            SplitId("security.events"),
            SplitId("security.firewall"),
        ],
        c.s,
        hits,
    );
    summary_block(f, r[0], "Security & telemetry health", lines, Vec::new());
    panel_table(f, r[1], c, 0, hits);
    panel_table(f, r[2], c, 1, hits);
    panel_table(f, r[3], c, 2, hits);
}

pub fn generic(
    f: &mut Frame,
    area: Rect,
    c: &Ctx<'_>,
    hits: &mut HitMap,
    first_pct: u16,
    tables: SplitId,
) {
    // No summary, so its boundary id is never registered.
    two_tables(f, area, c, hits, first_pct, None, [tables, tables]);
}

pub fn body(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    if c.s.location.inspect.is_some() {
        return inspect::render(f, area, c, hits);
    }
    match c.s.location.view {
        View::Overview => overview(f, area, c, hits),
        View::Processes => panel_table(f, area, c, 0, hits),
        View::Cpu => cpu(f, area, c, hits),
        View::Memory => memory(f, area, c, hits),
        View::Storage => storage(f, area, c, hits),
        View::Network => network(f, area, c, hits),
        View::Containers => workloads::view(f, area, c, hits),
        View::Gpu => gpu::view(f, area, c, hits),
        View::Security => security(f, area, c, hits),
        View::Sensors => generic(f, area, c, hits, 60, SplitId("sensors.tables")),
        View::Nodes => generic(f, area, c, hits, 40, SplitId("nodes.tables")),
    }
}
