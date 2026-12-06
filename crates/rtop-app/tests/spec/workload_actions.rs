// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for managing containerised
// workloads safely from operator tools for its clients. If your team needs
// expertise in container lifecycle management then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Container actions: opt-in, captured by full identity, confirmed when they
//! interrupt a workload, and the same keys as for processes.

use crate::support::{Session, busy};
use rtop_actions::{WorkloadAction, WorkloadOutcome, WorkloadTarget};
use rtop_app::state::{MenuAction, Modal};
use rtop_app::{Effect, Event, KeyCode, Panel, View};
use rtop_core::{ContainerIdentity, ContainerRuntime, EngineScope, EntityKind, NodeUpdate};

const ID: &str = "4c1d9e8f2a7b3c6d5e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d";

fn api() -> ContainerIdentity {
    ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, ID).unwrap()
}

/// View 6 with one container, `api`, under the cursor.
fn workloads(managed: bool) -> Session {
    let mut t = Session::new();
    t.s.manage_containers = managed;
    t.patch(|p| {
        p.node(
            NodeUpdate::new(EntityKind::Container, api().entity_id())
                .text("name", "api")
                .attr("state", "running"),
        );
        p.node(busy(11, "alpha", 30.0));
    });
    t.keys("6gg");
    t
}

fn sent(t: &mut Session) -> Vec<(Vec<String>, WorkloadAction)> {
    t.take_fx()
        .into_iter()
        .filter_map(|e| match e {
            Effect::Workload { targets, action } => {
                Some((targets.into_iter().map(|x| x.name).collect(), action))
            }
            _ => None,
        })
        .collect()
}

fn confirming(t: &Session) -> Option<(Vec<String>, WorkloadAction)> {
    match &t.s.modal {
        Some(Modal::ConfirmWorkload { targets, action }) => {
            Some((targets.iter().map(|x| x.name.clone()).collect(), *action))
        }
        _ => None,
    }
}

#[test]
fn container_management_is_off_unless_asked_for() {
    let mut t = workloads(false);
    t.keys("x");
    assert_eq!((t.s.modal.is_none(), sent(&mut t)), (true, vec![]));
    let (text, error) = t.notice().unwrap();
    assert!(error && text.contains("--manage-containers"), "{text}");
}

#[test]
fn the_process_keys_act_on_a_selected_container() {
    let mut t = workloads(true);
    // Stop and kill interrupt the workload: confirmed first.
    for (keys, action) in [("x", WorkloadAction::Stop), ("X", WorkloadAction::Kill)] {
        t.keys(keys);
        assert_eq!(confirming(&t), Some((vec!["api".into()], action)), "{keys}");
        t.code(KeyCode::Esc);
        assert_eq!(sent(&mut t), vec![], "{keys} cancelled");
    }
    t.keys("x");
    t.code(KeyCode::Enter);
    assert_eq!(
        sent(&mut t),
        vec![(vec!["api".into()], WorkloadAction::Stop)]
    );
    assert_eq!(t.notice(), Some(("Stopping api…", false)));
    // Pause and unpause change nothing lasting: at once.
    t.keys("gp");
    assert_eq!(
        sent(&mut t),
        vec![(vec!["api".into()], WorkloadAction::Pause)]
    );
    t.keys("gr");
    assert_eq!(
        sent(&mut t),
        vec![(vec!["api".into()], WorkloadAction::Unpause)]
    );
    // The target is the full identity captured when it was chosen.
    t.keys("gp");
    let fx = t.take_fx();
    let Some(Effect::Workload { targets, .. }) =
        fx.iter().find(|e| matches!(e, Effect::Workload { .. }))
    else {
        panic!("no effect in {fx:?}");
    };
    assert_eq!(targets[0].container, api());
    // A process row still gets signals.
    t.keys("1gg");
    t.keys("x");
    assert!(matches!(t.s.modal, Some(Modal::Confirm { .. })));
}

#[test]
fn the_context_menu_of_a_container_offers_every_action() {
    let mut t = workloads(true);
    t.keys("m");
    let Some(Modal::Context { items, .. }) = &t.s.modal else {
        panic!("no menu");
    };
    let offered: Vec<WorkloadAction> = items
        .iter()
        .filter_map(|i| match i.action {
            MenuAction::Workload(a) => Some(a),
            _ => None,
        })
        .collect();
    assert_eq!(offered, WorkloadAction::ALL);
    let remove = items
        .iter()
        .position(|i| i.action == MenuAction::Workload(WorkloadAction::Remove));
    for _ in 0..remove.unwrap() {
        t.keys("j");
    }
    t.code(KeyCode::Enter);
    assert_eq!(
        confirming(&t),
        Some((vec!["api".into()], WorkloadAction::Remove))
    );
    // Start is not confirmed.
    t.code(KeyCode::Esc);
    t.keys("m");
    let start = match &t.s.modal {
        Some(Modal::Context { items, .. }) => items
            .iter()
            .position(|i| i.action == MenuAction::Workload(WorkloadAction::Start)),
        _ => None,
    };
    for _ in 0..start.unwrap() {
        t.keys("j");
    }
    t.code(KeyCode::Enter);
    assert_eq!(
        sent(&mut t),
        vec![(vec!["api".into()], WorkloadAction::Start)]
    );
}

#[test]
fn an_outcome_is_announced_with_its_container() {
    let mut t = workloads(true);
    let target = WorkloadTarget {
        entity: api().entity_id(),
        container: api(),
        name: "api".into(),
    };
    t.ev(Event::WorkloadDone {
        target: target.clone(),
        action: WorkloadAction::Restart,
        outcome: WorkloadOutcome::Done,
    });
    assert_eq!(
        t.notice(),
        Some(("restart api (4c1d9e8f2a7b): done", false))
    );
    t.ev(Event::WorkloadDone {
        target,
        action: WorkloadAction::Remove,
        outcome: WorkloadOutcome::Refused("the container is running".into()),
    });
    let (text, error) = t.notice().unwrap();
    assert!(
        error && text.ends_with("not sent: the container is running"),
        "{text}"
    );
    // Still in the workload view, on the containers.
    assert_eq!(
        (t.s.location.view, t.s.location.table().panel),
        (View::Containers, Panel::Containers)
    );
}

#[test]
fn an_inspected_containers_log_is_followed_and_kept_for_it_alone() {
    use rtop_linux::docker::{LogLine, LogStream};
    let mut t = workloads(false);
    t.take_fx();
    let follows = |t: &mut Session| {
        t.take_fx()
            .into_iter()
            .filter_map(|e| match e {
                Effect::FollowLogs(c) => Some(c),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    t.code(KeyCode::Enter);
    assert_eq!(follows(&mut t), [Some(api())]);
    let line = |text: &str| LogLine {
        stream: LogStream::Stderr,
        text: text.into(),
    };
    t.ev(Event::Logs {
        container: api(),
        lines: Ok(vec![line("boom")]),
    });
    let shown =
        t.s.logs
            .as_ref()
            .map(|l| (l.container.clone(), l.lines.clone()));
    assert_eq!(shown, Some((api(), Some(Ok(vec![line("boom")])))));
    // Lines for another container are not this one's.
    let other = ContainerIdentity::new(
        ContainerRuntime::Docker,
        EngineScope::Local,
        &"b".repeat(64),
    )
    .unwrap();
    t.ev(Event::Logs {
        container: other,
        lines: Ok(vec![line("other")]),
    });
    assert_eq!(
        t.s.logs.as_ref().unwrap().lines,
        Some(Ok(vec![line("boom")]))
    );
    // Leaving stops following and forgets the lines.
    t.code(KeyCode::Esc);
    assert_eq!(follows(&mut t), [None]);
    assert!(t.s.logs.is_none());
}

#[test]
fn e_opens_a_shell_in_the_selected_container_when_management_is_on() {
    let shells = |t: &mut Session| {
        t.take_fx()
            .into_iter()
            .filter_map(|e| match e {
                Effect::Shell(target) => Some(target.container),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut t = workloads(false);
    t.keys("e");
    assert_eq!(shells(&mut t), []);
    assert!(t.notice().unwrap().0.contains("--manage-containers"));
    let mut t = workloads(true);
    t.keys("e");
    assert_eq!(shells(&mut t), [api()]);
    // Only a container has a shell to open.
    t.keys("1gge");
    assert_eq!(shells(&mut t), []);
    assert_eq!(
        t.notice(),
        Some(("Select a container to open a shell in", true))
    );
}

#[test]
fn an_image_or_volume_is_removed_only_when_confirmed() {
    use rtop_actions::{CleanupTarget, Unused};
    let hex = "9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e9d8c7b6a5f4e3d2c1b0a9f8e";
    let mut t = workloads(true);
    t.patch(|p| {
        let image =
            rtop_core::EntityId::new(EntityKind::ContainerImage, format!("docker:local:{hex}"));
        p.node(NodeUpdate::new(EntityKind::ContainerImage, image).text("name", "app:0.9"));
    });
    // The Images tab, its only row.
    t.keys("lllgg");
    assert_eq!(t.s.location.table().panel, Panel::Images);
    t.keys("x");
    let Some(Modal::ConfirmCleanup { targets }) = &t.s.modal else {
        panic!("no confirmation: {:?}", t.s.modal);
    };
    assert_eq!(
        targets
            .iter()
            .map(|c| (&c.what, c.name.as_str()))
            .collect::<Vec<_>>(),
        [(&Unused::Image(format!("sha256:{hex}")), "app:0.9")]
    );
    t.code(KeyCode::Esc);
    assert!(t.take_fx().iter().all(|e| !matches!(e, Effect::Cleanup(_))));
    t.keys("x");
    t.code(KeyCode::Enter);
    let removed: Vec<Vec<CleanupTarget>> = t
        .take_fx()
        .into_iter()
        .filter_map(|e| match e {
            Effect::Cleanup(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(t.notice(), Some(("Removing app:0.9…", false)));
    t.ev(Event::CleanupDone {
        target: removed[0][0].clone(),
        outcome: WorkloadOutcome::Refused("container web uses it".into()),
    });
    assert_eq!(
        t.notice(),
        Some(("remove app:0.9: not sent: container web uses it", true))
    );
}

#[test]
fn a_compose_project_or_service_acts_on_the_containers_it_holds() {
    let mut t = workloads(true);
    let other = ContainerIdentity::new(
        ContainerRuntime::Docker,
        EngineScope::Local,
        &"b".repeat(64),
    )
    .unwrap();
    let project = rtop_core::EntityId::new(EntityKind::ComposeProject, "docker:local:shop");
    let service = rtop_core::EntityId::new(EntityKind::ComposeService, "docker:local:shop/web");
    t.patch(|p| {
        p.node(
            NodeUpdate::new(EntityKind::Container, other.entity_id())
                .text("name", "worker")
                .attr("state", "running"),
        );
        p.node(NodeUpdate::new(EntityKind::ComposeProject, project.clone()).text("name", "shop"));
        p.node(NodeUpdate::new(EntityKind::ComposeService, service.clone()).text("name", "web"));
        for (from, to) in [
            (&project, &service),
            (&service, &api().entity_id()),
            (&service, &other.entity_id()),
        ] {
            p.edge(rtop_core::EdgeUpdate::new(
                rtop_core::EdgeKind::Contains,
                from.clone(),
                to.clone(),
                rtop_core::Evidence::RuntimeReported,
            ));
        }
    });
    // The Compose tab: the project's row first.
    t.keys("lgg");
    assert_eq!(t.s.location.table().panel, Panel::Compose);
    t.keys("x");
    let mut names = confirming(&t).map(|c| c.0).unwrap_or_default();
    names.sort();
    assert_eq!(names, ["api", "worker"]);
    t.code(KeyCode::Enter);
    let sent = sent(&mut t);
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].0.len(), sent[0].1), (2, WorkloadAction::Stop));
    assert_eq!(t.notice(), Some(("Stopping 2 containers…", false)));
}

#[test]
fn the_log_is_searched_with_a_command_that_outlives_each_refresh() {
    use rtop_linux::docker::{LogLine, LogStream};
    let mut t = workloads(false);
    t.code(KeyCode::Enter);
    let line = |text: &str| LogLine {
        stream: LogStream::Stdout,
        text: text.into(),
    };
    t.ev(Event::Logs {
        container: api(),
        lines: Ok(vec![line("GET /a"), line("warn: slow")]),
    });
    t.command("logs WARN");
    assert_eq!(t.s.logs.as_ref().map(|l| l.filter.as_str()), Some("warn"));
    t.ev(Event::Logs {
        container: api(),
        lines: Ok(vec![line("warn: again")]),
    });
    assert_eq!(
        t.s.logs.as_ref().map(|l| l.filter.as_str()),
        Some("warn"),
        "kept across a refresh"
    );
    t.command("logs");
    assert_eq!(t.s.logs.as_ref().map(|l| l.filter.as_str()), Some(""));
    // Without an inspected container there is no log to search.
    t.code(KeyCode::Esc);
    t.command("logs x");
    assert!(t.notice().unwrap().1);
}

#[test]
fn a_trusted_compose_project_is_brought_up_pulled_built_and_down() {
    use rtop_linux::docker::ComposeAction;
    let mut t = workloads(true);
    let project = rtop_core::EntityId::new(EntityKind::ComposeProject, "docker:local:shop");
    let other = rtop_core::EntityId::new(EntityKind::ComposeProject, "docker:local:blog");
    t.patch(|p| {
        p.node(NodeUpdate::new(EntityKind::ComposeProject, project.clone()).text("name", "shop"));
        p.node(NodeUpdate::new(EntityKind::ComposeProject, other.clone()).text("name", "blog"));
    });
    t.s.trusted_compose = vec!["shop".into()];
    let offered = |t: &Session| match &t.s.modal {
        Some(Modal::Context { items, .. }) => items
            .iter()
            .filter_map(|i| match i.action {
                MenuAction::Compose(a) => Some(a),
                _ => None,
            })
            .collect::<Vec<_>>(),
        _ => vec![],
    };
    // The Compose tab: blog, then shop, by name.
    t.keys("lgg");
    t.keys("m");
    assert_eq!(offered(&t), [], "blog's file was not named");
    t.code(KeyCode::Esc);
    t.keys("jm");
    assert_eq!(
        offered(&t),
        [
            ComposeAction::Up,
            ComposeAction::Pull,
            ComposeAction::Build,
            ComposeAction::Down
        ]
    );
    let pick = |t: &mut Session, a: ComposeAction| {
        let Some(Modal::Context { items, .. }) = &t.s.modal else {
            panic!("no menu")
        };
        let i = items
            .iter()
            .position(|i| i.action == MenuAction::Compose(a))
            .unwrap();
        for _ in 0..i {
            t.keys("j");
        }
        t.code(KeyCode::Enter);
    };
    pick(&mut t, ComposeAction::Up);
    let composed = |t: &mut Session| {
        t.take_fx()
            .into_iter()
            .filter_map(|e| match e {
                Effect::Compose { project, action } => Some((project, action)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(composed(&mut t), [("shop".to_owned(), ComposeAction::Up)]);
    // Down removes the project's containers: confirmed first.
    t.keys("m");
    pick(&mut t, ComposeAction::Down);
    assert!(matches!(t.s.modal, Some(Modal::ConfirmCompose { .. })));
    assert_eq!(composed(&mut t), []);
    t.code(KeyCode::Enter);
    assert_eq!(composed(&mut t), [("shop".to_owned(), ComposeAction::Down)]);
    t.ev(Event::ComposeDone {
        project: "shop".into(),
        action: ComposeAction::Down,
        outcome: WorkloadOutcome::Done,
    });
    assert_eq!(t.notice(), Some(("compose down shop: done", false)));
}
