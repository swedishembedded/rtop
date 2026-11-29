// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for making accelerator
// bottlenecks visible at a glance for its clients. If your team needs
// expertise in GPU observability tooling then you can procure our services
// by sending an email to info@swedishembedded.com.

//! GPU view: the GPU table, the full detail of the selected GPU (it follows
//! the cursor and mouse clicks), and the processes using GPUs. The detail
//! panel is also the deep section of a GPU's inspection page.
//!
//! The detail is a set of titled sections of aligned `label value` rows,
//! flowed into as many columns as fit; a final "Other" section lists every
//! attribute and metric no section shows, so nothing the collector reports
//! is hidden.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use rtop_app::view::RowId;
use rtop_app::{Hit, SplitId};
use rtop_core::{CollectorState, EntityKind, Node};

mod graphs;
mod sections;

use graphs::{draw_graphs, graphs};
use sections::{Section, sections};

use super::{Ctx, panel_table, resizable};
use crate::hits::{Axis, HitMap};
use crate::theme;
use crate::widgets::{self, framed};

/// Space between section columns.
const GAP: u16 = 3;
/// Narrowest graph column worth drawing.
const MIN_GRAPH_W: u16 = 24;

pub fn view(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let gpus = c.s.panel_rows(0).len() as u16;
    let selected = selected_gpu(c);
    // The table takes the rows it needs; the detail what it needs at this
    // width, but at most three fifths of the rest (it scrolls); the processes
    // the remainder. On short terminals all shrink.
    let table_h = (gpus + 3).clamp(4, (area.height / 3).max(4));
    let rest = area.height.saturating_sub(table_h);
    let detail_h = selected
        .map_or(4, |n| panel_height(c, n, area.width))
        .min((rest * 3 / 5).max(3));
    let r = resizable(
        Axis::Vertical,
        area,
        [
            Constraint::Length(table_h),
            Constraint::Length(detail_h),
            Constraint::Min(4),
        ],
        &[SplitId("gpu.table"), SplitId("gpu.detail")],
        c.s,
        hits,
    );
    panel_table(f, r[0], c, 0, hits);
    match selected {
        Some(n) => panel(f, r[1], c, n, hits),
        None => {
            let inner = framed(
                f,
                r[1],
                widgets::panel(
                    Line::from(Span::styled(" GPU detail ", theme::title())),
                    false,
                ),
            );
            f.render_widget(
                Paragraph::new(status_lines(c, true)).wrap(Wrap { trim: false }),
                inner,
            );
        }
    }
    panel_table(f, r[2], c, 1, hits);
}

/// The GPU under the table cursor, else the first one listed.
fn selected_gpu<'g>(c: &Ctx<'g>) -> Option<&'g Node> {
    let pick = |r: &RowId| {
        r.entity()
            .filter(|id| id.kind() == Some(EntityKind::Gpu))
            .and_then(|id| c.g.node(id))
    };
    c.s.location
        .tables
        .first()
        .and_then(|t| t.selected.as_ref())
        .and_then(pick)
        .or_else(|| c.s.panel_rows(0).ids.iter().find_map(pick))
}

/// The collector's own explanation when it is degraded or found nothing,
/// e.g. why NVML could not be used for some GPUs.
fn status_lines(c: &Ctx<'_>, empty: bool) -> Vec<Line<'static>> {
    let st = c.g.collector_status(rtop_collectors::gpu::ID);
    match (st.map(|s| s.state), st.and_then(|s| s.detail.as_deref())) {
        (Some(CollectorState::Degraded | CollectorState::Unavailable), Some(d)) => {
            vec![Line::from(Span::styled(
                format!("⚠ {}", rtop_core::text::sanitize(d)),
                Style::default().fg(theme::WARN),
            ))]
        }
        _ if empty => vec![Line::from(Span::styled(
            "No supported GPU or accelerator found",
            theme::faint(),
        ))],
        _ => Vec::new(),
    }
}

/// Rows of wrapped text `lines` take at `width`.
fn wrapped_rows(lines: &[Line<'_>], width: u16) -> u16 {
    let w = usize::from(width.max(1));
    lines
        .iter()
        .map(|l| l.width().max(1).div_ceil(w) as u16)
        .sum()
}

/// Whether GPU `n` has history worth a graph pane.
fn has_history(c: &Ctx<'_>, n: &Node) -> bool {
    graphs(c, n)
        .iter()
        .any(|(_, s, _, _)| s.iter().flatten().count() > 1)
}

/// Width left for the detail sections when the history pane takes its
/// minimum beside them.
fn detail_room(c: &Ctx<'_>, n: &Node, width: u16) -> u16 {
    if has_history(c, n) && width >= 2 * MIN_GRAPH_W {
        width - MIN_GRAPH_W.max(width / 4)
    } else {
        width
    }
}

/// Height the detail panel of `n` needs at `width`, frames included.
pub fn panel_height(c: &Ctx<'_>, n: &Node, width: u16) -> u16 {
    let inner_w = detail_room(c, n, width).saturating_sub(2);
    let (_, h, _) = flow(&sections(c.g, n), inner_w);
    wrapped_rows(&status_lines(c, false), inner_w) + h + 2
}

/// Full detail of GPU `n`: a pane with the warnings and the sections in
/// columns, and beside it, when there is room and history, a pane of
/// utilisation, memory and power graphs. The border between them drags.
pub fn panel(f: &mut Frame, area: Rect, c: &Ctx<'_>, n: &Node, hits: &mut HitMap) {
    let sections = sections(c.g, n);
    let room = detail_room(c, n, area.width);
    let (_, _, used_w) = flow(&sections, room.saturating_sub(2));
    let panes = if room < area.width {
        resizable(
            Axis::Horizontal,
            area,
            [Constraint::Length(used_w + 3), Constraint::Min(MIN_GRAPH_W)],
            &[SplitId("gpu.history")],
            c.s,
            hits,
        )
    } else {
        vec![area]
    };
    // The rows the sections need beyond what the pane shows can be scrolled
    // to; the title says so.
    let frame_rows = panes[0].height.saturating_sub(2);
    let status = status_lines(c, false);
    let status_h = wrapped_rows(&status, panes[0].width.saturating_sub(2)).min(frame_rows);
    let room_rows = frame_rows - status_h;
    let (_, needed, _) = flow(&sections, panes[0].width.saturating_sub(2));
    let max = usize::from(needed.saturating_sub(room_rows));
    c.s.location.detail.max.set(max);
    let offset = c.s.location.detail.offset.min(max);
    let scroll = if max > 0 {
        format!("J/K scroll {offset}/{max} ")
    } else {
        String::new()
    };
    let title = format!(
        " {} · {} ",
        rtop_app::project::label_of(c.g, &n.id),
        n.id.key()
    );
    hits.push(panes[0], Hit::Detail);
    let mut inner = framed(
        f,
        panes[0],
        widgets::panel(
            Line::from(vec![
                Span::styled(title, theme::title()),
                Span::styled(scroll, theme::faint()),
            ]),
            false,
        ),
    );
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    if !status.is_empty() {
        let h = wrapped_rows(&status, inner.width).min(inner.height);
        f.render_widget(
            Paragraph::new(status).wrap(Wrap { trim: false }),
            Rect { height: h, ..inner },
        );
        inner.y += h;
        inner.height -= h;
    }
    let (columns, _, _) = flow(&sections, inner.width);
    let right = inner.x + inner.width;
    let mut x = inner.x;
    for col in columns {
        let w = col
            .iter()
            .map(|&i| sections[i].width())
            .max()
            .unwrap_or(0)
            .min(right.saturating_sub(x));
        if w == 0 {
            break;
        }
        let mut lines = Vec::new();
        for &i in &col {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.extend(sections[i].lines());
        }
        f.render_widget(
            Paragraph::new(lines).scroll((offset as u16, 0)),
            Rect {
                x,
                width: w,
                ..inner
            },
        );
        x = x.saturating_add(w + GAP);
    }
    if let Some(&pane) = panes.get(1) {
        let inner = framed(
            f,
            pane,
            widgets::panel(Line::from(Span::styled(" History ", theme::title())), false),
        );
        draw_graphs(f, inner, graphs(c, n));
    }
}

/// Packs sections, in order, into columns that fit `width` using the
/// fewest rows: returns the columns (section indices), their height and
/// the width they use. Sections are separated by a blank line.
fn flow(sections: &[Section], width: u16) -> (Vec<Vec<usize>>, u16, u16) {
    let heights: Vec<u16> = sections.iter().map(Section::height).collect();
    let total: u16 = heights.iter().sum::<u16>() + heights.len().saturating_sub(1) as u16;
    let tallest = heights.iter().copied().max().unwrap_or(0);
    let pack = |limit: u16| {
        let mut columns: Vec<Vec<usize>> = Vec::new();
        let mut h = 0;
        for (i, &sh) in heights.iter().enumerate() {
            match columns.last_mut() {
                Some(col) if h + 1 + sh <= limit => {
                    col.push(i);
                    h += 1 + sh;
                }
                _ => {
                    columns.push(vec![i]);
                    h = sh;
                }
            }
        }
        let widths: Vec<u16> = columns
            .iter()
            .map(|c| c.iter().map(|&i| sections[i].width()).max().unwrap_or(0))
            .collect();
        let used = widths.iter().sum::<u16>() + GAP * widths.len().saturating_sub(1) as u16;
        let height = columns
            .iter()
            .map(|c| c.iter().map(|&i| heights[i]).sum::<u16>() + c.len().saturating_sub(1) as u16)
            .max()
            .unwrap_or(0);
        (columns, height, used)
    };
    for limit in tallest..=total.max(tallest) {
        let packed = pack(limit);
        if packed.2 <= width {
            return packed;
        }
    }
    pack(total.max(tallest))
}
