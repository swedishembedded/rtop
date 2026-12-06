// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Acting on what is selected: whom an action applies to, its
//! confirmation, the signal and context menus, and the effect that carries
//! it out.

use super::*;

pub(super) fn target_of(g: &SystemGraph, id: &EntityId) -> Option<Target> {
    let identity = ProcessIdentity::from_entity_id(id)?;
    let name = g
        .node(id)
        .map(|n| n.label().to_owned())
        .unwrap_or_else(|| format!("pid {}", identity.pid));
    Some(Target { identity, name })
}

pub(super) fn row_process(s: &AppState, row: &RowId) -> Option<EntityId> {
    match row {
        RowId::Node(id) if id.kind() == Some(EntityKind::Process) => Some(id.clone()),
        RowId::Edge(k)
            if matches!(
                k.kind,
                EdgeKind::CommunicatesWith
                    | EdgeKind::UsesGpu
                    | EdgeKind::OwnsSocket
                    | EdgeKind::ParentOf
                    | EdgeKind::MemberOf
            ) =>
        {
            let other = if s.location.inspect.as_ref() == Some(&k.source) {
                &k.target
            } else {
                &k.source
            };
            (other.kind() == Some(EntityKind::Process)).then(|| other.clone())
        }
        _ => None,
    }
}

/// Processes the next action applies to, captured now: the selection set,
/// else the visual range, else the cursor row, else the inspected process.
pub(super) fn targets(s: &AppState, g: &SystemGraph) -> Vec<Target> {
    let mut rows: Vec<RowId> = s.selection.iter().cloned().collect();
    if let Mode::Visual { anchor } = &s.mode {
        let r = s.focused_rows();
        if let (Some(a), Some(c)) = (r.position(anchor), s.cursor()) {
            rows.extend(r.ids[a.min(c)..=a.max(c)].iter().cloned());
        }
    }
    if rows.is_empty()
        && let Some(r) = s.location.table().selected.clone()
        && (row_process(s, &r).is_some() || s.location.inspect.is_none())
    {
        rows.push(r);
    }
    let mut out: Vec<Target> = rows
        .iter()
        .filter_map(|r| row_process(s, r))
        .filter_map(|id| target_of(g, &id))
        .collect();
    if out.is_empty()
        && let Some(id) = s.location.inspect.clone()
    {
        out.extend(target_of(g, &id));
    }
    out.sort_by_key(|t| t.identity);
    out.dedup();
    out
}

/// Signals `targets` by name, unless process actions are off or there is
/// nothing to signal; asks for confirmation first when `confirm` or when
/// the signal reaches more than one process.
pub(super) fn request(
    s: &mut AppState,
    targets: Vec<Target>,
    name: &'static str,
    confirm: bool,
    fx: &mut Vec<Effect>,
) {
    if !s.actions_enabled {
        s.notice(
            "Process actions are disabled (not observing the live system, or no pidfd support)",
            true,
        );
        return;
    }
    if targets.is_empty() {
        s.notice("Select a process first", true);
        return;
    }
    let signal = signal_number(name);
    if confirm || targets.len() > 1 {
        s.modal = Some(Modal::Confirm {
            targets,
            signal,
            signal_name: name,
        });
    } else {
        send(s, targets, signal, name, fx);
    }
}

pub(super) fn send(
    s: &mut AppState,
    targets: Vec<Target>,
    signal: i32,
    name: &'static str,
    fx: &mut Vec<Effect>,
) {
    let who = match targets.as_slice() {
        [one] => format!("{} ({})", one.name, one.identity.pid),
        many => format!("{} processes", many.len()),
    };
    s.notice(format!("Sending {name} to {who}…"), false);
    s.mode = Mode::Normal;
    s.selection.clear();
    fx.push(Effect::Signal {
        targets,
        signal,
        signal_name: name,
    });
}

pub(super) fn signal_list() -> Vec<rtop_linux::sys::SignalInfo> {
    rtop_linux::sys::signals()
}

pub fn filtered_signals(query: &str) -> Vec<rtop_linux::sys::SignalInfo> {
    let q = query.to_ascii_lowercase();
    signal_list()
        .into_iter()
        .filter(|s| {
            q.is_empty()
                || s.name.to_ascii_lowercase().contains(&q)
                || s.description.to_ascii_lowercase().contains(&q)
                || s.number.to_string() == q
        })
        .collect()
}

pub(super) fn context_menu(s: &mut AppState, g: &SystemGraph, x: u16, y: u16) {
    let t = targets(s, g);
    let row = s.location.table().selected.clone();
    let title = match t.as_slice() {
        [one] => format!("{} · PID {}", one.name, one.identity.pid),
        [] => row
            .as_ref()
            .and_then(|r| row_target(s, g, r))
            .map(|id| crate::project::label_of(g, &id))
            .unwrap_or_else(|| "Actions".into()),
        many => format!("{} processes", many.len()),
    };
    let mut items = vec![
        MenuItem {
            label: "Inspect".into(),
            hint: "Enter",
            action: MenuAction::Inspect,
        },
        MenuItem {
            label: "Show relationships".into(),
            hint: "",
            action: MenuAction::ShowRelations,
        },
        MenuItem {
            label: "Copy information".into(),
            hint: "y",
            action: MenuAction::Yank,
        },
    ];
    let containers = container_targets(s, g);
    items.extend(compose_items(s, g));
    if !containers.is_empty() {
        items.extend(menu_items());
    } else if !cleanup_targets(s, g).is_empty() {
        items.push(MenuItem {
            label: "Remove (if no container uses it)…".into(),
            hint: "x",
            action: MenuAction::Cleanup,
        });
    } else if !t.is_empty() {
        items.extend([
            MenuItem {
                label: "Suspend (SIGSTOP)".into(),
                hint: "gp",
                action: MenuAction::Signal("SIGSTOP"),
            },
            MenuItem {
                label: "Resume (SIGCONT)".into(),
                hint: "gr",
                action: MenuAction::Signal("SIGCONT"),
            },
            MenuItem {
                label: "Terminate (SIGTERM)".into(),
                hint: "x",
                action: MenuAction::Signal("SIGTERM"),
            },
            MenuItem {
                label: "Send signal…".into(),
                hint: "gs",
                action: MenuAction::SignalMenu,
            },
            MenuItem {
                label: "Force kill (SIGKILL)".into(),
                hint: "X",
                action: MenuAction::Signal("SIGKILL"),
            },
        ]);
    }
    s.modal = Some(Modal::Context {
        targets: t,
        containers,
        title,
        items,
        cursor: 0,
        x,
        y,
    });
}

/// Signal number by name from the architecture's signal table.
pub(super) fn signal_number(name: &str) -> i32 {
    static TABLE: std::sync::OnceLock<Vec<rtop_linux::sys::SignalInfo>> =
        std::sync::OnceLock::new();
    TABLE
        .get_or_init(rtop_linux::sys::signals)
        .iter()
        .find(|s| s.name == name)
        .map_or(0, |s| s.number)
}

pub(super) fn run_menu(
    s: &mut AppState,
    g: &SystemGraph,
    action: MenuAction,
    (targets, containers): (Vec<Target>, Vec<rtop_actions::WorkloadTarget>),
    fx: &mut Vec<Effect>,
) {
    s.modal = None;
    match action {
        MenuAction::Inspect | MenuAction::ShowRelations => open(s, g, fx),
        MenuAction::Yank => run(s, g, Cmd::Yank, fx),
        MenuAction::SignalMenu => {
            s.modal = Some(Modal::Signals {
                targets,
                query: String::new(),
                cursor: 0,
            })
        }
        MenuAction::Signal(name) => request(s, targets, name, name == "SIGTERM", fx),
        MenuAction::Workload(action) => request_workload(s, containers, action, fx),
        MenuAction::Cleanup => request_cleanup(s, cleanup_targets(s, g)),
        MenuAction::Compose(action) => request_compose(s, g, action, fx),
    }
}

/// A signal chosen from the signal menu: sent, or confirmed first when it
/// reaches more than one process.
pub(super) fn choose(
    s: &mut AppState,
    targets: Vec<Target>,
    sig: rtop_linux::sys::SignalInfo,
    fx: &mut Vec<Effect>,
) {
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

pub(super) fn cancelled(s: &mut AppState, signal_name: &str) {
    s.notice(format!("{signal_name} cancelled; nothing was sent"), false);
}
