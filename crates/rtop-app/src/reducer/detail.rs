// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What is read on demand about the inspected entity: a process's deep
//! inspection, refreshed every third graph change.

use super::*;

pub(super) fn current_process(s: &AppState) -> Option<ProcessIdentity> {
    s.location
        .inspect
        .as_ref()
        .and_then(ProcessIdentity::from_entity_id)
}

/// Asks for the inspected process's detail when it changed.
pub(super) fn sync_detail(s: &mut AppState, fx: &mut Vec<Effect>) {
    let p = current_process(s);
    let wanted = p.map(Detail::Loading);
    let changed = match (&s.detail, p) {
        (Some(Detail::Ready(d)), Some(id)) => d.identity != id,
        (Some(Detail::Loading(a) | Detail::Failed(a, _)), Some(id)) => *a != id,
        (None, None) => false,
        _ => true,
    };
    if changed {
        s.detail = wanted;
        s.detail_age = 0;
        fx.push(Effect::Inspect(p));
    }
}

/// Reads a shown detail again every third graph change.
pub(super) fn age_detail(s: &mut AppState, fx: &mut Vec<Effect>) {
    if let Some(Detail::Ready(d)) = &s.detail {
        s.detail_age += 1;
        if s.detail_age >= 3 {
            s.detail_age = 0;
            fx.push(Effect::Inspect(Some(d.identity)));
        }
    }
}
