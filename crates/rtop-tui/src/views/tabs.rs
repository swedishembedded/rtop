// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! A view's other tables shared in one pane, chosen by a row of tabs: the
//! tab shown is the table that had focus last ([`rtop_app::state::Location::alternate`]),
//! so focusing the first table keeps it in view; a click on a tab focuses it.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use rtop_app::input::Hit;

use super::{Ctx, panel_table};
use crate::hits::HitMap;
use crate::theme;

/// Tabs for every table but the first, and the one shown, in `area`.
pub fn tabbed(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let tables = &c.s.location.tables;
    let shown =
        c.s.location
            .alternate
            .clamp(1, tables.len().saturating_sub(1).max(1));
    if area.height <= 1 {
        return;
    }
    let tabs = Rect { height: 1, ..area };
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
        y: area.y + 1,
        height: area.height - 1,
        ..area
    };
    panel_table(f, table, c, shown, hits);
}
