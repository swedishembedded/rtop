// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The workload workspace (view 6): containers above, and below them one of
//! the other workload tables (Compose, services, images, volumes, networks),
//! chosen by a row of tabs. The tab shown is the one that had focus last, so
//! going back to the containers keeps it in view; a click on a tab focuses it.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use rtop_app::SplitId;
use rtop_app::input::Hit;

use super::{Ctx, panel_table, resizable};
use crate::hits::{Axis, HitMap};
use crate::theme;

pub fn view(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let tables = &c.s.location.tables;
    let shown =
        c.s.location
            .alternate
            .clamp(1, tables.len().saturating_sub(1).max(1));
    let r = resizable(
        Axis::Vertical,
        area,
        [Constraint::Percentage(55), Constraint::Min(5)],
        &[SplitId("workloads.tables")],
        c.s,
        hits,
    );
    panel_table(f, r[0], c, 0, hits);
    let Some(below) = r.get(1).copied().filter(|b| b.height > 1) else {
        return;
    };
    let tabs = Rect { height: 1, ..below };
    let mut x = tabs.x;
    let mut spans = Vec::new();
    for (i, t) in tables.iter().enumerate().skip(1) {
        let title = format!(" {} ", t.panel.title());
        let width = title.chars().count() as u16;
        let style = if i == shown {
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            theme::dim()
        };
        if x + width <= tabs.x + tabs.width {
            hits.push(Rect { x, width, ..tabs }, Hit::Panel(t.panel));
        }
        x = x.saturating_add(width + 1);
        spans.push(Span::styled(title, style));
        spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), tabs);
    let table = Rect {
        y: below.y + 1,
        height: below.height - 1,
        ..below
    };
    panel_table(f, table, c, shown, hits);
}
