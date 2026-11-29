// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What each mouse action does: the same commands as the keys.

use super::*;

pub(super) fn mouse(s: &mut AppState, g: &SystemGraph, m: MouseAction, fx: &mut Vec<Effect>) {
    if let Some(modal) = s.modal.take() {
        match (modal, m) {
            (Modal::Context { targets, items, .. }, MouseAction::Click(Hit::MenuItem(i)))
                if i < items.len() =>
            {
                run_menu(s, g, items[i].action.clone(), targets, fx)
            }
            (Modal::Signals { targets, query, .. }, MouseAction::Click(Hit::MenuItem(i))) => {
                if let Some(sig) = filtered_signals(&query).get(i) {
                    if targets.len() > 1 {
                        s.modal = Some(Modal::Confirm {
                            targets,
                            signal: sig.number,
                            signal_name: sig.name,
                        });
                    } else {
                        send(s, targets, sig.number, sig.name, fx);
                    }
                }
            }
            (Modal::SortMenu { .. }, MouseAction::Click(Hit::MenuItem(i))) => {
                if let Some(k) = s.location.table().panel.sort_keys().get(i).copied() {
                    sort(s, g, k, true);
                }
            }
            (Modal::Help { scroll }, MouseAction::Scroll { lines, .. }) => {
                s.modal = Some(Modal::Help {
                    scroll: (scroll as i64 + i64::from(lines)).max(0) as usize,
                })
            }
            (
                Modal::Confirm {
                    targets,
                    signal,
                    signal_name,
                },
                MouseAction::Click(Hit::MenuItem(0)),
            ) => send(s, targets, signal, signal_name, fx),
            (
                Modal::Confirm { signal_name, .. },
                MouseAction::Click(Hit::MenuItem(_)) | MouseAction::Dismiss,
            ) => s.notice(format!("{signal_name} cancelled; nothing was sent"), false),
            (_, MouseAction::Dismiss | MouseAction::Click(_) | MouseAction::RightClick { .. }) => {}
            (modal, _) => s.modal = Some(modal),
        }
        return;
    }
    match m {
        MouseAction::Resize { split, permille } => {
            s.splits.insert(split, permille.min(1000));
            s.dirty = true;
        }
        MouseAction::ResetSplit(split) => {
            s.dirty |= s.splits.remove(&split).is_some();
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
