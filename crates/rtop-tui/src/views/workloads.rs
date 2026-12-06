// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The workload workspace (view 6): containers above, and below them one of
//! the other workload tables (Compose, services, images, volumes, networks,
//! events), chosen by tabs (see [`super::tabs`]).

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use rtop_app::SplitId;

use super::{Ctx, panel_table, resizable};
use crate::hits::{Axis, HitMap};

pub fn view(f: &mut Frame, area: Rect, c: &Ctx<'_>, hits: &mut HitMap) {
    let r = resizable(
        Axis::Vertical,
        area,
        [Constraint::Percentage(55), Constraint::Min(5)],
        &[SplitId("workloads.tables")],
        c.s,
        hits,
    );
    panel_table(f, r[0], c, 0, hits);
    if let Some(below) = r.get(1) {
        super::tabs::tabbed(f, *below, c, hits);
    }
}
