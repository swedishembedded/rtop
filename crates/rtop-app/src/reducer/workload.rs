// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Container actions: the same keys as for processes, applied to the
//! containers selected. They are possible only when rtop was started with
//! `--manage-containers`; stop, restart, kill and remove are confirmed
//! first. The targets are captured with their full identity when chosen.

use rtop_actions::{WorkloadAction, WorkloadOutcome, WorkloadTarget};
use rtop_core::ContainerIdentity;

use super::*;

/// Containers the next action applies to, captured now: the selected
/// containers, else the one under the cursor, else the inspected one.
pub(super) fn container_targets(s: &AppState, g: &SystemGraph) -> Vec<WorkloadTarget> {
    let target = |id: &EntityId| {
        let container = ContainerIdentity::from_entity_id(id)?;
        let name = g
            .node(id)
            .map_or(container.short_id(), |n| n.label())
            .to_owned();
        Some(WorkloadTarget {
            entity: id.clone(),
            container,
            name,
        })
    };
    let mut rows: Vec<&RowId> = s.selection.iter().collect();
    rows.extend(
        s.location
            .table()
            .selected
            .as_ref()
            .filter(|_| s.selection.is_empty()),
    );
    let mut out: Vec<WorkloadTarget> = rows
        .into_iter()
        .filter_map(RowId::entity)
        .filter_map(target)
        .collect();
    if out.is_empty()
        && let Some(id) = &s.location.inspect
    {
        out.extend(target(id));
    }
    out.dedup_by(|a, b| a.entity == b.entity);
    out
}

/// The commands that act on what is selected, containers or processes.
pub(super) fn act_cmd(s: &mut AppState, g: &SystemGraph, c: Cmd, fx: &mut Vec<Effect>) {
    match c {
        Cmd::Terminate => act(s, g, "SIGTERM", WorkloadAction::Stop, fx),
        Cmd::ForceKill => act(s, g, "SIGKILL", WorkloadAction::Kill, fx),
        Cmd::Suspend => act(s, g, "SIGSTOP", WorkloadAction::Pause, fx),
        Cmd::Resume => act(s, g, "SIGCONT", WorkloadAction::Unpause, fx),
        _ => shell(s, g, fx),
    }
}

/// A shell in the one selected container.
fn shell(s: &mut AppState, g: &SystemGraph, fx: &mut Vec<Effect>) {
    let mut targets = container_targets(s, g);
    if !s.manage_containers {
        return s.notice(
            "Container management is off: start rtop with --manage-containers (and without --read-only)",
            true,
        );
    }
    match (targets.pop(), targets.is_empty()) {
        (Some(t), true) => fx.push(Effect::Shell(t)),
        (Some(_), false) => s.notice("Select one container to open a shell in", true),
        (None, _) => s.notice("Select a container to open a shell in", true),
    }
}

/// A process command: `action` on the selected containers if there are
/// any, else `signal` to the selected processes.
pub(super) fn act(
    s: &mut AppState,
    g: &SystemGraph,
    signal: &'static str,
    action: WorkloadAction,
    fx: &mut Vec<Effect>,
) {
    let containers = container_targets(s, g);
    if containers.is_empty() {
        let confirm = signal == "SIGTERM";
        return request(s, targets(s, g), signal, confirm, fx);
    }
    request_workload(s, containers, action, fx);
}

pub(super) fn request_workload(
    s: &mut AppState,
    targets: Vec<WorkloadTarget>,
    action: WorkloadAction,
    fx: &mut Vec<Effect>,
) {
    if !s.manage_containers {
        s.notice(
            "Container management is off: start rtop with --manage-containers (and without --read-only)",
            true,
        );
        return;
    }
    if action.needs_confirmation() {
        s.modal = Some(Modal::ConfirmWorkload { targets, action });
    } else {
        send_workload(s, targets, action, fx);
    }
}

pub(super) fn send_workload(
    s: &mut AppState,
    targets: Vec<WorkloadTarget>,
    action: WorkloadAction,
    fx: &mut Vec<Effect>,
) {
    let who = match targets.as_slice() {
        [one] => one.name.clone(),
        many => format!("{} containers", many.len()),
    };
    s.notice(format!("{} {who}…", progressive(action)), false);
    s.mode = Mode::Normal;
    s.selection.clear();
    fx.push(Effect::Workload { targets, action });
}

fn progressive(action: WorkloadAction) -> &'static str {
    match action {
        WorkloadAction::Start => "Starting",
        WorkloadAction::Stop => "Stopping",
        WorkloadAction::Restart => "Restarting",
        WorkloadAction::Pause => "Pausing",
        WorkloadAction::Unpause => "Unpausing",
        WorkloadAction::Kill => "Killing",
        WorkloadAction::Remove => "Removing",
    }
}

/// The context menu entries for containers, with the keys that do the same.
pub(super) fn menu_items() -> impl Iterator<Item = MenuItem> {
    WorkloadAction::ALL.into_iter().map(|a| {
        let hint = match a {
            WorkloadAction::Stop => "x",
            WorkloadAction::Kill => "X",
            WorkloadAction::Pause => "gp",
            WorkloadAction::Unpause => "gr",
            _ => "",
        };
        let verb = a.verb();
        let mut label = verb[..1].to_ascii_uppercase() + &verb[1..];
        if a.needs_confirmation() {
            label.push('…');
        }
        MenuItem {
            label,
            hint,
            action: MenuAction::Workload(a),
        }
    })
}

pub(super) fn done(
    s: &mut AppState,
    target: &WorkloadTarget,
    action: WorkloadAction,
    outcome: &WorkloadOutcome,
) {
    let text = format!(
        "{} {} ({}): {}",
        action.verb(),
        target.name,
        target.container.short_id(),
        outcome.describe()
    );
    s.notice(text, !outcome.is_success());
}
