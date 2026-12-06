// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What is read on demand about the inspected entity: a process's deep
//! inspection, refreshed every third graph change, and a container's recent
//! log, which the event loop keeps reading while it is inspected.

use rtop_collectors::inspect::ProcessDetail;
use rtop_core::ContainerIdentity;

use super::*;
use crate::state::ContainerLogs;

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

/// A detail read: kept only for the process still inspected.
pub(super) fn detail_read(
    s: &mut AppState,
    r: Result<Box<ProcessDetail>, (ProcessIdentity, String)>,
) {
    let current = current_process(s);
    match r {
        Ok(d) if Some(d.identity) == current => s.detail = Some(Detail::Ready(d)),
        Err((id, e)) if Some(id) == current => s.detail = Some(Detail::Failed(id, e)),
        _ => {} // result for a process no longer inspected
    }
    s.dirty = true;
}

/// Follows the inspected container's log, and stops when it is left.
pub(super) fn sync_logs(s: &mut AppState, fx: &mut Vec<Effect>) {
    let wanted = s
        .location
        .inspect
        .as_ref()
        .and_then(ContainerIdentity::from_entity_id);
    if s.logs.as_ref().map(|l| &l.container) != wanted.as_ref() {
        s.logs = wanted.clone().map(|container| ContainerLogs {
            container,
            lines: None,
            filter: String::new(),
        });
        s.location.detail.offset = LOG_END;
        fx.push(Effect::FollowLogs(wanted));
    }
}

/// Lines read for `container`: kept only while it is the one inspected.
pub(super) fn logs_read(
    s: &mut AppState,
    container: ContainerIdentity,
    lines: Result<Vec<rtop_linux::docker::LogLine>, String>,
) {
    if let Some(l) = s.logs.as_mut().filter(|l| l.container == container) {
        l.lines = Some(lines);
        s.dirty = true;
    }
}

/// A log's first shown line starts past its end, so the newest lines show
/// (the renderer clamps it); `K` scrolls back from there, `J` forward.
const LOG_END: usize = u32::MAX as usize;

/// `:logs <text>`: shows only the inspected container's log lines that
/// contain `text` (any case); `:logs` alone shows them all.
pub(super) fn log_filter(s: &mut AppState, text: &str) {
    match s.logs.as_mut() {
        Some(l) => {
            l.filter = text.to_lowercase();
            s.location.detail.offset = LOG_END;
            s.dirty = true;
        }
        None => s.notice("Inspect a container to search its log", true),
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
