// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What each mouse action does: the same commands as the keys.

use super::*;

pub(super) fn mouse(s: &mut AppState, g: &SystemGraph, m: MouseAction, fx: &mut Vec<Effect>) {
    if let Some(modal) = s.modal.take() {
        match (modal, m) {
            // A click elsewhere closes the menu, as one on a missing entry does.
            (modal, MouseAction::Click(Hit::MenuItem(i))) => {
                activate(s, g, modal, i, fx);
            }
            (Modal::Help { scroll }, MouseAction::Scroll { lines, .. }) => {
                s.modal = Some(Modal::Help {
                    scroll: scroll.saturating_add_signed(lines as isize),
                })
            }
            (Modal::Confirm { signal_name, .. }, MouseAction::Dismiss) => cancelled(s, signal_name),
            (Modal::ConfirmWorkload { action, .. }, MouseAction::Dismiss) => {
                cancelled(s, action.verb())
            }
            (Modal::ConfirmCleanup { .. }, MouseAction::Dismiss) => cancelled(s, "remove"),
            (_, MouseAction::Dismiss | MouseAction::Click(_) | MouseAction::RightClick { .. }) => {}
            (modal, _) => s.modal = Some(modal),
        }
        return;
    }
    match m {
        MouseAction::Resize { split, permille } => {
            s.splits.insert(split, permille.min(1000));
        }
        MouseAction::ResetSplit(split) => {
            s.splits.remove(&split);
        }
        MouseAction::Click(Hit::Tab(v)) => switch_view(s, g, v, fx),
        MouseAction::Click(Hit::Back) => {
            back(s, g, fx);
        }
        MouseAction::Click(Hit::Row { panel, row }) => {
            select_row(s, panel, &row);
        }
        MouseAction::DoubleClick(Hit::Row { panel, row }) => {
            if select_row(s, panel, &row) {
                open(s, g, fx);
            }
        }
        MouseAction::RightClick {
            hit: Hit::Row { panel, row },
            x,
            y,
        } => {
            if select_row(s, panel, &row) {
                context_menu(s, g, x, y);
            }
        }
        MouseAction::ToggleClick(Hit::Row { panel, row }) => {
            if select_row(s, panel, &row) && !s.selection.remove(&row) {
                s.selection.insert(row);
            }
        }
        MouseAction::RangeClick(Hit::Row { panel, row }) => {
            let from = s.cursor();
            if select_row(s, panel, &row)
                && let (Some(a), Some(b)) = (from, s.cursor())
            {
                let ids = s.focused_rows().ids[a.min(b)..=a.max(b)].to_vec();
                s.selection.extend(ids);
            }
        }
        MouseAction::Click(Hit::Header { panel, sort: key })
        | MouseAction::DoubleClick(Hit::Header { panel, sort: key }) => {
            if focus_panel(s, panel).is_some() {
                sort(s, g, key, true);
            }
        }
        MouseAction::Click(Hit::Panel(p)) => {
            focus_panel(s, p);
        }
        MouseAction::ScrollDetail { lines } => s.location.detail.by(i64::from(lines)),
        MouseAction::Scroll { panel, lines } => {
            let idx = panel
                .and_then(|p| s.location.tables.iter().position(|t| t.panel == p))
                .unwrap_or(s.location.focus);
            if s.location.tables[idx].selected.is_some() {
                move_cursor(s, idx, i64::from(lines));
            } else {
                // Without a selection the wheel scrolls the view itself.
                let len = s.panel_rows(idx).len();
                let t = &s.location.tables[idx];
                let max = len.saturating_sub(t.viewport.get().max(1));
                t.offset
                    .set((t.offset.get() as i64 + i64::from(lines)).clamp(0, max as i64) as usize);
            }
        }
        _ => {}
    }
}
