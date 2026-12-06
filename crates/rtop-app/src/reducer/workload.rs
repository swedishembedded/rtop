// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Container actions: the same keys as for processes, applied to the
//! containers selected. They are possible only when rtop was started with
//! `--manage-containers`; stop, restart, kill and remove are confirmed
//! first. The targets are captured with their full identity when chosen.

use rtop_actions::{CleanupTarget, Unused, WorkloadAction, WorkloadOutcome, WorkloadTarget};
use rtop_core::ContainerIdentity;

use super::*;

/// Containers the next action applies to, captured now: the selected
/// containers (a Compose project or service: its containers), else the one
/// under the cursor, else the inspected one.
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
    // A Compose project or service stands for the containers it holds now.
    let mut out: Vec<WorkloadTarget> = rows
        .into_iter()
        .filter_map(RowId::entity)
        .flat_map(|id| match id.kind() {
            Some(EntityKind::ComposeProject | EntityKind::ComposeService) => {
                rtop_core::workload::containers(g, id)
                    .into_iter()
                    .map(|n| n.id.clone())
                    .collect()
            }
            _ => vec![id.clone()],
        })
        .filter_map(|id| target(&id))
        .collect();
    if out.is_empty()
        && let Some(id) = &s.location.inspect
    {
        out.extend(target(id));
    }
    out.sort_by(|a, b| a.entity.cmp(&b.entity));
    out.dedup_by(|a, b| a.entity == b.entity);
    out
}

/// The commands that act on what is selected, containers or processes.
pub(super) fn act_cmd(s: &mut AppState, g: &SystemGraph, c: Cmd, fx: &mut Vec<Effect>) {
    match c {
        Cmd::Terminate if !cleanup_targets(s, g).is_empty() => {
            request_cleanup(s, cleanup_targets(s, g))
        }
        Cmd::Terminate => act(s, g, "SIGTERM", WorkloadAction::Stop, fx),
        Cmd::ForceKill => act(s, g, "SIGKILL", WorkloadAction::Kill, fx),
        Cmd::Suspend => act(s, g, "SIGSTOP", WorkloadAction::Pause, fx),
        Cmd::Resume => act(s, g, "SIGCONT", WorkloadAction::Unpause, fx),
        _ => shell(s, g, fx),
    }
}

/// The selected images and volumes, captured now.
pub(super) fn cleanup_targets(s: &AppState, g: &SystemGraph) -> Vec<CleanupTarget> {
    let mut rows: Vec<&RowId> = s.selection.iter().collect();
    rows.extend(
        s.location
            .table()
            .selected
            .as_ref()
            .filter(|_| s.selection.is_empty()),
    );
    rows.into_iter()
        .filter_map(RowId::entity)
        .filter_map(|id| {
            let key = id.key().strip_prefix("docker:local:")?;
            let what = match id.kind()? {
                EntityKind::ContainerImage => Unused::Image(format!("sha256:{key}")),
                EntityKind::Volume => Unused::Volume(key.to_owned()),
                _ => return None,
            };
            let name = g.node(id).map_or(key, |n| n.label()).to_owned();
            Some(CleanupTarget {
                entity: id.clone(),
                what,
                name,
            })
        })
        .collect()
}

/// Asks to confirm removing `targets`: always, since a removal is final.
pub(super) fn request_cleanup(s: &mut AppState, targets: Vec<CleanupTarget>) {
    if !s.manage_containers {
        return s.notice(
            "Container management is off: start rtop with --manage-containers (and without --read-only)",
            true,
        );
    }
    s.modal = Some(Modal::ConfirmCleanup { targets });
}

/// The results of container, removal and Compose work, announced.
pub(super) fn workload_event(s: &mut AppState, ev: Event) {
    match ev {
        Event::CleanupDone { target, outcome } => cleaned(s, &target, &outcome),
        Event::WorkloadDone {
            target,
            action,
            outcome,
        } => done(s, &target, action, &outcome),
        Event::ComposeDone {
            project,
            action,
            outcome,
        } => {
            let text = format!(
                "compose {} {project}: {}",
                action.verb(),
                outcome.describe()
            );
            s.notice(text, !outcome.is_success());
        }
        _ => {}
    }
}

/// The selected Compose project, when its file was named (trusted).
fn trusted_project(s: &AppState, g: &SystemGraph) -> Option<String> {
    let id = s.location.table().selected.as_ref()?.entity()?;
    let name = g
        .node(id)
        .filter(|n| n.kind == EntityKind::ComposeProject)?
        .label();
    s.trusted_compose.iter().find(|t| *t == name).cloned()
}

/// Compose operations on the selected project, if it is trusted.
pub(super) fn compose_items(s: &AppState, g: &SystemGraph) -> Vec<MenuItem> {
    use rtop_linux::docker::ComposeAction as A;
    if trusted_project(s, g).is_none() {
        return Vec::new();
    }
    [
        (A::Up, "Compose up"),
        (A::Pull, "Compose pull"),
        (A::Build, "Compose build"),
        (A::Down, "Compose down…"),
    ]
    .map(|(action, label)| MenuItem {
        label: label.into(),
        hint: "",
        action: MenuAction::Compose(action),
    })
    .to_vec()
}

pub(super) fn request_compose(
    s: &mut AppState,
    g: &SystemGraph,
    action: rtop_linux::docker::ComposeAction,
    fx: &mut Vec<Effect>,
) {
    let Some(project) = trusted_project(s, g) else {
        return s.notice(
            "Compose operations need the project's file: start rtop with --compose-file",
            true,
        );
    };
    if action == rtop_linux::docker::ComposeAction::Down {
        s.modal = Some(Modal::ConfirmCompose { project, action });
    } else {
        s.notice(format!("compose {} {project}…", action.verb()), false);
        fx.push(Effect::Compose { project, action });
    }
}

/// A container action or removal confirmed (entry 0) or cancelled.
pub(super) fn confirmed(s: &mut AppState, modal: Modal, i: usize, fx: &mut Vec<Effect>) {
    match modal {
        Modal::ConfirmWorkload { targets, action } if i == 0 => {
            send_workload(s, targets, action, fx)
        }
        Modal::ConfirmWorkload { action, .. } => cancelled(s, action.verb()),
        Modal::ConfirmCompose { project, action } if i == 0 => {
            s.notice(format!("compose {} {project}…", action.verb()), false);
            fx.push(Effect::Compose { project, action });
        }
        Modal::ConfirmCleanup { targets } if i == 0 => {
            let who = match targets.as_slice() {
                [one] => one.name.clone(),
                many => format!("{} images and volumes", many.len()),
            };
            s.notice(format!("Removing {who}…"), false);
            s.selection.clear();
            fx.push(Effect::Cleanup(targets));
        }
        _ => cancelled(s, "remove"),
    }
}

pub(super) fn cleaned(s: &mut AppState, target: &CleanupTarget, outcome: &WorkloadOutcome) {
    let text = format!("remove {}: {}", target.name, outcome.describe());
    s.notice(text, !outcome.is_success());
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
