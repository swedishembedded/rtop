// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Entity inspection (progressive reveal levels 2 and 3): every attribute,
//! every metric with its availability, every relationship (navigable), and
//! for processes the on-demand deep detail.

use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use rtop_app::SplitId;
use rtop_app::state::Detail;
use rtop_collectors::inspect::ProcessDetail;
use rtop_collectors::metrics::{Unit, describe, unit_of};
use rtop_core::EntityKind;
use rtop_core::units::format_bytes;

use super::{Ctx, cols, panel_table, resizable};
use crate::fmt::{self, Fmt};
use crate::hits::{Axis, HitMap};
use crate::theme;
use crate::widgets::{framed, panel};

pub(crate) fn fmt_for(key: &str) -> Fmt {
    match unit_of(key) {
        Unit::Percent => Fmt::Percent,
        Unit::Bytes => Fmt::Bytes,
        Unit::BytesPerSecond => Fmt::Rate,
        Unit::PerSecond => Fmt::PerSecond,
        Unit::Seconds => Fmt::Duration,
        Unit::Milliseconds => Fmt::Ms,
        Unit::Celsius => Fmt::Celsius,
        Unit::Watts => Fmt::Watts,
        Unit::Mhz => Fmt::Mhz,
        Unit::Count => Fmt::Count,
        _ => Fmt::Float2,
    }
}

pub fn render(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let Some(id) = c.s.location.inspect.clone() else {
        return;
    };
    let node = c.g.node(&id);
    let kind = id.kind().map_or("entity", |k| k.as_str());
    let title = node.map_or_else(
        || id.key().to_owned(),
        |n| rtop_app::project::label_of(c.g, &n.id),
    );
    // Header: identity and descriptive attributes.
    let mut head = vec![Line::from(vec![
        Span::styled(format!("{kind} "), theme::dim()),
        Span::styled(title, theme::title().fg(theme::ACCENT)),
        Span::styled(format!("  {id}"), theme::faint()),
    ])];
    match node {
        None => head.push(Line::from(Span::styled(
            "No longer observed: the entity exited or was removed. Actions on it are refused.",
            Style::default().fg(theme::WARN),
        ))),
        Some(n) => {
            let mut spans = Vec::new();
            for (k, a) in n
                .attrs
                .iter()
                .filter(|(k, _)| !matches!(**k, "name" | "cmdline"))
            {
                spans.push(Span::styled(format!("{k} "), theme::dim()));
                spans.push(Span::raw(format!(
                    "{}  ",
                    fmt::truncate(&a.value.to_string(), 48)
                )));
            }
            head.push(Line::from(spans));
            if let Some(cmd) = n.text("cmdline").filter(|c| !c.is_empty()) {
                head.push(Line::from(vec![
                    Span::styled("cmd ", theme::dim()),
                    Span::raw(cmd.to_owned()),
                ]));
            }
        }
    }
    let head_h = head.len() as u16 + 2;
    let r = resizable(
        Axis::Vertical,
        area,
        [
            Constraint::Length(head_h.min(area.height / 3)),
            Constraint::Min(4),
        ],
        &[SplitId("inspect.head")],
        c.s,
        hits,
    );
    let inner = framed(
        f,
        r[0],
        panel(Line::from(Span::styled(" Inspect ", theme::title())), false),
    );
    f.render_widget(
        Paragraph::new(head).wrap(ratatui::widgets::Wrap { trim: false }),
        inner,
    );

    let is_process = id.kind() == Some(EntityKind::Process);
    let is_container = id.kind() == Some(EntityKind::Container);
    let gpu = node.filter(|n| n.id.kind() == Some(EntityKind::Gpu));
    let wide = area.width >= 110;
    let body = if (is_process || is_container || gpu.is_some()) && r[1].height >= 16 {
        resizable(
            Axis::Vertical,
            r[1],
            [Constraint::Percentage(55), Constraint::Min(6)],
            &[SplitId("inspect.deep")],
            c.s,
            hits,
        )
    } else {
        vec![r[1]]
    };
    let top = if wide {
        resizable(
            Axis::Horizontal,
            body[0],
            [Constraint::Percentage(42), Constraint::Percentage(58)],
            &[SplitId("inspect.columns")],
            c.s,
            hits,
        )
    } else {
        resizable(
            Axis::Vertical,
            body[0],
            [Constraint::Percentage(50), Constraint::Percentage(50)],
            &[SplitId("inspect.rows")],
            c.s,
            hits,
        )
    };

    // Metrics with value, availability and meaning.
    let mut lines = Vec::new();
    if let Some(n) = node {
        for (k, e) in &n.metrics {
            let (v, st) = fmt::entry(c.g, Some(e), fmt_for(k));
            let desc = describe(k).map_or("", |d| d.description);
            let series: Vec<Option<f64>> = c.series(&n.id, k);
            let spark = if series.iter().flatten().count() > 1 {
                crate::widgets::sparkline(
                    &series,
                    12,
                    series.iter().flatten().fold(0.0f64, |a, b| a.max(*b)),
                    theme::ACCENT,
                )
            } else {
                Span::raw(" ".repeat(12))
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{:<28}", fmt::truncate(k, 28)), theme::dim()),
                Span::styled(format!("{v:>12} "), st),
                spark,
                Span::styled(format!(" {desc}"), theme::faint()),
            ]));
        }
    }
    let minner = framed(
        f,
        top[0],
        panel(Line::from(Span::styled(" Metrics ", theme::title())), false),
    );
    f.render_widget(Paragraph::new(lines), minner);
    panel_table(f, top[1], c, 0, hits);

    if body.len() > 1 {
        match gpu {
            Some(n) => super::gpu::panel(f, body[1], c, n, hits),
            None if is_container => logs(f, body[1], c),
            None => detail(f, body[1], c),
        }
    }
}

/// The inspected container's recent log, newest at the bottom, stderr
/// marked; its text is sanitised, so it can never drive the terminal.
fn logs(f: &mut Frame, area: Rect, c: &Ctx<'_>) {
    use rtop_linux::docker::LogStream;
    let height = area.height.saturating_sub(2) as usize;
    let status = |text: String, style: Style| vec![Line::from(Span::styled(text, style))];
    let mut note = String::new();
    let lines: Vec<Line<'static>> = match c.s.logs.as_ref().and_then(|l| l.lines.as_ref()) {
        None => status("Reading the log…".into(), theme::dim()),
        Some(Err(e)) => status(
            format!("Log unavailable: {e}"),
            Style::default().fg(theme::WARN),
        ),
        Some(Ok(all)) => {
            let filter = c.s.logs.as_ref().map_or("", |l| l.filter.as_str());
            let shown: Vec<_> = all
                .iter()
                .filter(|l| filter.is_empty() || l.text.to_lowercase().contains(filter))
                .collect();
            // The first line shown: the newest page unless scrolled back (K, J).
            let last_page = shown.len().saturating_sub(height);
            c.s.location.detail.max.set(last_page);
            let first = c.s.location.detail.offset.min(last_page);
            note = match (filter.is_empty(), first < last_page) {
                (true, false) => String::new(),
                (true, true) => format!("scrolled back {} lines", last_page - first),
                (false, _) => format!("{} of {} lines with \"{filter}\"", shown.len(), all.len()),
            };
            if shown.is_empty() {
                status("No line to show.".into(), theme::dim())
            } else {
                shown
                    .into_iter()
                    .skip(first)
                    .take(height)
                    .map(|line| {
                        let text = rtop_core::text::sanitize(&line.text).into_owned();
                        match line.stream {
                            LogStream::Stderr => {
                                Line::from(Span::styled(text, Style::default().fg(theme::WARN)))
                            }
                            LogStream::Stdout => Line::from(Span::raw(text)),
                        }
                    })
                    .collect()
            }
        }
    };
    let title = match note.as_str() {
        "" => format!(
            " Log (last {} lines; K back, J forward, :logs <text> searches) ",
            rtop_collectors::docker::logs::TAIL
        ),
        n => format!(" Log: {n} "),
    };
    let inner = framed(
        f,
        area,
        panel(Line::from(Span::styled(title, theme::title())), false),
    );
    f.render_widget(Paragraph::new(lines), inner);
}

/// The deep inspection of the selected process: its state while it is read,
/// else what it found in two columns.
fn detail(f: &mut Frame, area: Rect, c: &Ctx<'_>) {
    let status = |text: String, style: Style| (vec![Line::from(Span::styled(text, style))], vec![]);
    let (mut left, right) = match &c.s.detail {
        None => status("No detail requested".into(), theme::faint()),
        Some(Detail::Loading(_)) => status(
            "Reading threads, descriptors and memory maps…".into(),
            theme::dim(),
        ),
        Some(Detail::Failed(_, e)) => status(
            format!("Detail unavailable: {e}"),
            Style::default().fg(theme::WARN),
        ),
        Some(Detail::Ready(d)) => {
            let mut out = Found {
                folded: &c.s.folded,
                rows: area.height as usize,
                lines: Vec::new(),
            };
            out.process(d);
            let left = std::mem::take(&mut out.lines);
            out.resources(d);
            (left, out.lines)
        }
    };
    let inner = framed(
        f,
        area,
        panel(
            Line::from(vec![
                Span::styled(" Deep inspection ", theme::title()),
                Span::styled("zc/zo fold · zM/zR all ", theme::faint()),
            ]),
            false,
        ),
    );
    let parts = if inner.width >= 100 {
        cols(
            inner,
            [Constraint::Percentage(50), Constraint::Percentage(50)],
        )
    } else {
        vec![inner]
    };
    if parts.len() == 2 {
        f.render_widget(Paragraph::new(left), parts[0]);
        f.render_widget(Paragraph::new(right), parts[1]);
    } else {
        left.extend(right);
        f.render_widget(Paragraph::new(left), parts[0]);
    }
}

/// Builds the lines of a ready inspection, sections folded as asked.
struct Found<'a> {
    folded: &'a HashSet<&'static str>,
    /// Rows the pane has: longer lists are cut there.
    rows: usize,
    lines: Vec<Line<'static>>,
}

impl Found<'_> {
    fn heading(&mut self, marker: &str, title: String) {
        self.lines.push(Line::from(Span::styled(
            format!("{marker} {title}"),
            theme::title().add_modifier(Modifier::UNDERLINED),
        )));
    }

    /// A foldable section's heading; `true` when it is open.
    fn section(&mut self, name: &str, title: String) -> bool {
        let open = !self.folded.contains(name);
        self.heading(if open { "▾" } else { "▸" }, title);
        open
    }

    fn unavailable(&mut self, what: &str, e: &impl std::fmt::Display) {
        self.lines.push(Line::from(Span::styled(
            format!("▾ {what}: N/A ({e})"),
            theme::faint(),
        )));
    }

    /// Memory, paths, OOM score, wait channel and threads.
    fn process(&mut self, d: &ProcessDetail) {
        match &d.memory {
            Ok(m) => {
                self.heading("▾", "Memory (smaps_rollup)".into());
                let b = |v: Option<u64>| v.map_or("N/A".into(), |v| format_bytes(v as f64));
                self.lines.push(Line::from(format!(
                    "  RSS {}   PSS {}   private {}   shared {}   swap {}",
                    b(m.rss),
                    b(m.pss),
                    b(m.private),
                    b(m.shared),
                    b(m.swap)
                )));
            }
            Err(e) => self.unavailable("Memory", e),
        }
        let path = |p: &Result<String, _>| p.clone().unwrap_or_else(|e| format!("N/A ({e})"));
        self.lines.push(Line::from(vec![
            Span::styled("  exe ", theme::dim()),
            Span::raw(path(&d.exe)),
            Span::styled("  cwd ", theme::dim()),
            Span::raw(path(&d.cwd)),
        ]));
        self.lines.push(Line::from(vec![
            Span::styled("  oom score ", theme::dim()),
            Span::raw(d.oom_score.map_or("N/A".into(), |v| v.to_string())),
            Span::styled("  waiting in ", theme::dim()),
            Span::raw(d.wchan.clone().unwrap_or_else(|| "—".into())),
        ]));
        let more = if d.threads_truncated { "+" } else { "" };
        if !self.section("threads", format!("Threads ({}{more})", d.threads.len())) {
            return;
        }
        for t in d.threads.iter().take(self.rows) {
            self.lines.push(Line::from(vec![
                Span::styled(format!("  {:>7} ", t.tid), theme::dim()),
                Span::raw(format!("{:<16} ", fmt::truncate(&t.name, 16))),
                Span::styled(format!("{:<11}", t.state), theme::dim()),
                Span::raw(format!("{:>9.1}s", t.cpu_time_seconds)),
                Span::styled(
                    t.last_cpu.map_or(String::new(), |c| format!("  cpu{c}")),
                    theme::faint(),
                ),
            ]));
        }
    }

    /// Descriptors, namespaces and the limits that matter most.
    fn resources(&mut self, d: &ProcessDetail) {
        match &d.fds {
            Ok(fds) => {
                let more = if d.fds_truncated { "+" } else { "" };
                let title = format!("Open descriptors ({}{more})", fds.len());
                if self.section("descriptors", title) {
                    for fd in fds.iter().take(self.rows) {
                        self.lines.push(Line::from(vec![
                            Span::styled(format!("  {:>4} ", fd.fd), theme::dim()),
                            Span::styled(
                                format!("{:<10} ", fd.kind),
                                Style::default().fg(theme::CYAN),
                            ),
                            Span::raw(fd.target.clone()),
                        ]));
                    }
                }
            }
            Err(e) => self.unavailable("Descriptors", e),
        }
        if self.section("namespaces", "Namespaces".into()) {
            let ns: Vec<String> = d
                .namespaces
                .iter()
                .map(|(k, v)| format!("{k}={}", v.trim_start_matches(&format!("{k}:"))))
                .collect();
            self.lines.push(Line::from(format!("  {}", ns.join("  "))));
        }
        const SHOWN: [&str; 5] = ["open files", "processes", "address", "locked", "stack"];
        if let Ok(limits) = &d.limits
            && self.section("limits", "Resource limits (soft / hard)".into())
        {
            for (name, soft, hard) in limits
                .iter()
                .filter(|(n, _, _)| SHOWN.iter().any(|s| n.contains(s)))
            {
                self.lines.push(Line::from(vec![
                    Span::styled(format!("  {name:<22}"), theme::dim()),
                    Span::raw(format!("{soft} / {hard}")),
                ]));
            }
        }
    }
}
