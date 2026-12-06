// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for managing containerised
// workloads safely from operator tools for its clients. If your team needs
// expertise in container lifecycle management then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Changing a container's lifecycle: start, stop, restart, pause, unpause,
//! kill, remove.
//!
//! A target is the container's full identity, captured when the operator
//! chose it. Docker has no equivalent of a pidfd that binds a request to one
//! incarnation of a container, so each action first inspects the container
//! by that identity: one that is gone is reported as gone, and a running one
//! is never removed. That narrows the race between choosing and acting; it
//! does not close it as process signalling does. A request is sent once and
//! never retried, and a timeout is reported as an unknown effect.

use std::sync::Arc;

use rtop_core::{ContainerIdentity, ContainerRuntime, EngineScope, EntityId};
use rtop_linux::docker::{
    Change, ContainerId, ControlRequest, DockerControl, DockerError, DockerRead, ImageId,
    ReadRequest, VolumeName,
};

/// What can be done to a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkloadAction {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
    Kill,
    Remove,
}

impl WorkloadAction {
    pub const ALL: [WorkloadAction; 7] = [
        WorkloadAction::Start,
        WorkloadAction::Stop,
        WorkloadAction::Restart,
        WorkloadAction::Pause,
        WorkloadAction::Unpause,
        WorkloadAction::Kill,
        WorkloadAction::Remove,
    ];

    pub fn verb(self) -> &'static str {
        match self {
            WorkloadAction::Start => "start",
            WorkloadAction::Stop => "stop",
            WorkloadAction::Restart => "restart",
            WorkloadAction::Pause => "pause",
            WorkloadAction::Unpause => "unpause",
            WorkloadAction::Kill => "kill",
            WorkloadAction::Remove => "remove",
        }
    }

    /// Whether the operator confirms it first: everything that interrupts a
    /// workload or loses its container does.
    pub fn needs_confirmation(self) -> bool {
        matches!(
            self,
            WorkloadAction::Stop
                | WorkloadAction::Restart
                | WorkloadAction::Kill
                | WorkloadAction::Remove
        )
    }

    fn request(self, id: ContainerId) -> ControlRequest {
        match self {
            WorkloadAction::Start => ControlRequest::Start(id),
            WorkloadAction::Stop => ControlRequest::Stop(id),
            WorkloadAction::Restart => ControlRequest::Restart(id),
            WorkloadAction::Pause => ControlRequest::Pause(id),
            WorkloadAction::Unpause => ControlRequest::Unpause(id),
            WorkloadAction::Kill => ControlRequest::Kill(id),
            WorkloadAction::Remove => ControlRequest::Remove(id),
        }
    }
}

/// A container an action will be applied to, captured when it was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkloadTarget {
    pub entity: EntityId,
    pub container: ContainerIdentity,
    /// The name shown when it was chosen.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadOutcome {
    /// The daemon carried it out.
    Done,
    /// The container already was as asked.
    Unchanged,
    /// No container has that identity any more; nothing was sent.
    Gone,
    /// Not sent, and why.
    Refused(String),
    PermissionDenied(String),
    /// The daemon did not answer in time; whether it acted is unknown.
    Unknown,
    Failed(String),
}

impl WorkloadOutcome {
    pub fn describe(&self) -> String {
        match self {
            WorkloadOutcome::Done => "done".into(),
            WorkloadOutcome::Unchanged => "already so; nothing changed".into(),
            WorkloadOutcome::Gone => "not sent: the container no longer exists".into(),
            WorkloadOutcome::Refused(why) => format!("not sent: {why}"),
            WorkloadOutcome::PermissionDenied(why) => format!("permission denied: {why}"),
            WorkloadOutcome::Unknown => {
                "no answer in time: whether it happened is unknown; the container list will show"
                    .into()
            }
            WorkloadOutcome::Failed(e) => format!("failed: {e}"),
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self, WorkloadOutcome::Done | WorkloadOutcome::Unchanged)
    }
}

/// An image or volume to remove because nothing uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unused {
    /// By content id (`sha256:<64 digits>`).
    Image(String),
    Volume(String),
}

/// What a removal applies to, captured when it was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupTarget {
    pub entity: EntityId,
    pub what: Unused,
    pub name: String,
}

/// Carries out container actions, and removes what no container uses.
pub trait WorkloadController: Send + std::fmt::Debug {
    fn act(&self, target: &WorkloadTarget, action: WorkloadAction) -> WorkloadOutcome;
    fn remove_unused(&self, target: &CleanupTarget) -> WorkloadOutcome;
}

/// Refuses every action, saying why.
#[derive(Debug)]
pub struct DisabledWorkloads(pub String);

impl WorkloadController for DisabledWorkloads {
    fn act(&self, _: &WorkloadTarget, _: WorkloadAction) -> WorkloadOutcome {
        WorkloadOutcome::Refused(self.0.clone())
    }

    fn remove_unused(&self, _: &CleanupTarget) -> WorkloadOutcome {
        WorkloadOutcome::Refused(self.0.clone())
    }
}

/// Acts on this host's Docker engine.
#[derive(Debug)]
pub struct DockerWorkloads {
    read: Arc<dyn DockerRead>,
    control: Arc<dyn DockerControl>,
}

impl DockerWorkloads {
    pub fn new(read: Arc<dyn DockerRead>, control: Arc<dyn DockerControl>) -> Self {
        DockerWorkloads { read, control }
    }

    /// The container's state as the daemon has it now, by its full id.
    fn state(&self, id: &ContainerId) -> Result<String, WorkloadOutcome> {
        let body = self
            .read
            .read(&ReadRequest::InspectContainer(id.clone()))
            .map_err(outcome)?;
        let v: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| WorkloadOutcome::Failed("docker: invalid JSON".into()))?;
        let state = v.get("State").and_then(|s| s.get("Status"));
        Ok(state
            .and_then(|s| s.as_str())
            .unwrap_or("unknown")
            .to_owned())
    }
}

impl WorkloadController for DockerWorkloads {
    fn act(&self, target: &WorkloadTarget, action: WorkloadAction) -> WorkloadOutcome {
        let c = &target.container;
        if c.runtime != ContainerRuntime::Docker || c.scope != EngineScope::Local {
            return WorkloadOutcome::Refused(format!(
                "only this host's Docker containers are managed, not {} ones",
                c.runtime
            ));
        }
        let Some(id) = ContainerId::new(c.native_id()) else {
            return WorkloadOutcome::Refused("not a full container id".into());
        };
        let state = match self.state(&id) {
            Ok(s) => s,
            Err(o) => return o,
        };
        if action == WorkloadAction::Remove
            && !matches!(state.as_str(), "exited" | "created" | "dead")
        {
            return WorkloadOutcome::Refused(format!(
                "the container is {state}; only a stopped container is removed (stop it first)"
            ));
        }
        changed(self.control.control(&action.request(id)))
    }

    /// Removes an image or volume once the containers, read again now,
    /// show that none uses it; the daemon, never asked to force, refuses
    /// one that is used as well.
    fn remove_unused(&self, target: &CleanupTarget) -> WorkloadOutcome {
        let request = match &target.what {
            Unused::Image(id) => ImageId::new(id).map(ControlRequest::RemoveImage),
            Unused::Volume(name) => VolumeName::new(name).map(ControlRequest::RemoveVolume),
        };
        let Some(request) = request else {
            return WorkloadOutcome::Refused("not an image id or volume name".into());
        };
        let list = match self.read.read(&ReadRequest::Containers) {
            Ok(body) => serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default(),
            Err(e) => return outcome(e),
        };
        let user = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| uses(c, &target.what));
        if let Some(c) = user {
            let name = c["Names"][0]
                .as_str()
                .unwrap_or("a container")
                .trim_start_matches('/');
            return WorkloadOutcome::Refused(format!("container {name} uses it"));
        }
        changed(self.control.control(&request))
    }
}

/// Whether container `c` (as listed) uses `what`.
fn uses(c: &serde_json::Value, what: &Unused) -> bool {
    match what {
        Unused::Image(id) => c["ImageID"].as_str() == Some(id.as_str()),
        Unused::Volume(name) => c["Mounts"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["Type"] == "volume" && m["Name"].as_str() == Some(name.as_str())),
    }
}

fn changed(r: Result<Change, DockerError>) -> WorkloadOutcome {
    match r {
        Ok(Change::Done) => WorkloadOutcome::Done,
        Ok(Change::Unchanged) => WorkloadOutcome::Unchanged,
        Err(e) => outcome(e),
    }
}

fn outcome(e: DockerError) -> WorkloadOutcome {
    match e {
        DockerError::Status { code: 404, .. } => WorkloadOutcome::Gone,
        DockerError::PermissionDenied(why) => WorkloadOutcome::PermissionDenied(why),
        DockerError::TimedOut => WorkloadOutcome::Unknown,
        DockerError::Status { code: 409, message } => WorkloadOutcome::Refused(message),
        e => WorkloadOutcome::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const ID: &str = "4c1d9e8f2a7b3c6d5e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d";

    /// A daemon with one container in `state` (none when `None`), answering
    /// changes with `reply` and recording them.
    #[derive(Debug)]
    struct Daemon {
        state: Option<&'static str>,
        reply: Result<Change, DockerError>,
        sent: Mutex<Vec<ControlRequest>>,
    }

    const USED: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    impl DockerRead for Daemon {
        fn read(&self, r: &ReadRequest) -> Result<Vec<u8>, DockerError> {
            if *r == ReadRequest::Containers {
                let c = serde_json::json!([{"Names": ["/web"], "ImageID": format!("sha256:{USED}"),
                    "Mounts": [{"Type": "volume", "Name": "data"}]}]);
                return Ok(c.to_string().into_bytes());
            }
            match (r, self.state) {
                (ReadRequest::InspectContainer(id), Some(s)) if id.as_str() == ID => {
                    Ok(format!(r#"{{"State":{{"Status":"{s}"}}}}"#).into_bytes())
                }
                _ => Err(DockerError::Status {
                    code: 404,
                    message: "No such container".into(),
                }),
            }
        }
    }

    impl DockerControl for Daemon {
        fn control(&self, r: &ControlRequest) -> Result<Change, DockerError> {
            self.sent.lock().unwrap().push(r.clone());
            self.reply.clone()
        }
    }

    fn target(runtime: ContainerRuntime) -> WorkloadTarget {
        let container = ContainerIdentity::new(runtime, EngineScope::Local, ID).unwrap();
        WorkloadTarget {
            entity: container.entity_id(),
            container,
            name: "api".into(),
        }
    }

    fn act(
        state: Option<&'static str>,
        reply: Result<Change, DockerError>,
        action: WorkloadAction,
    ) -> (WorkloadOutcome, Vec<ControlRequest>) {
        let d = Arc::new(Daemon {
            state,
            reply,
            sent: Mutex::default(),
        });
        let w = DockerWorkloads::new(d.clone(), d.clone());
        let o = w.act(&target(ContainerRuntime::Docker), action);
        let sent = d.sent.lock().unwrap().clone();
        (o, sent)
    }

    #[test]
    fn an_action_reaches_only_the_container_it_was_chosen_for() {
        let id = ContainerId::new(ID).unwrap();
        for action in WorkloadAction::ALL
            .into_iter()
            .filter(|a| *a != WorkloadAction::Remove)
        {
            let (o, sent) = act(Some("running"), Ok(Change::Done), action);
            assert_eq!(
                (o, sent),
                (WorkloadOutcome::Done, vec![action.request(id.clone())]),
                "{action:?}"
            );
        }
        assert_eq!(
            act(
                Some("running"),
                Ok(Change::Unchanged),
                WorkloadAction::Start
            )
            .0,
            WorkloadOutcome::Unchanged
        );
        // Gone since it was chosen: nothing is sent.
        assert_eq!(
            act(None, Ok(Change::Done), WorkloadAction::Stop),
            (WorkloadOutcome::Gone, vec![])
        );
    }

    #[test]
    fn a_running_container_is_never_removed_and_a_stopped_one_is() {
        for state in ["running", "paused", "restarting"] {
            let (o, sent) = act(Some(state), Ok(Change::Done), WorkloadAction::Remove);
            assert!(matches!(o, WorkloadOutcome::Refused(_)), "{state}: {o:?}");
            assert!(sent.is_empty());
        }
        assert_eq!(
            act(Some("exited"), Ok(Change::Done), WorkloadAction::Remove).0,
            WorkloadOutcome::Done
        );
    }

    #[test]
    fn only_what_no_container_uses_is_removed() {
        let d = Arc::new(Daemon {
            state: None,
            reply: Ok(Change::Done),
            sent: Mutex::default(),
        });
        let w = DockerWorkloads::new(d.clone(), d.clone());
        let t = |what: Unused| CleanupTarget {
            entity: EntityId::host(),
            what,
            name: "x".into(),
        };
        let unused_image = format!("sha256:{ID}");
        for (what, done) in [
            (Unused::Image(format!("sha256:{USED}")), false),
            (Unused::Volume("data".into()), false),
            (Unused::Image(unused_image.clone()), true),
            (Unused::Volume("orphan".into()), true),
        ] {
            let o = w.remove_unused(&t(what.clone()));
            match done {
                true => assert_eq!(o, WorkloadOutcome::Done, "{what:?}"),
                false => assert_eq!(
                    o,
                    WorkloadOutcome::Refused("container web uses it".into()),
                    "{what:?}"
                ),
            }
        }
        assert_eq!(
            d.sent.lock().unwrap().as_slice(),
            [
                ControlRequest::RemoveImage(ImageId::new(&unused_image).unwrap()),
                ControlRequest::RemoveVolume(VolumeName::new("orphan").unwrap())
            ]
        );
    }

    #[test]
    fn an_unanswered_request_is_an_unknown_effect_and_refusals_say_why() {
        assert_eq!(
            act(
                Some("running"),
                Err(DockerError::TimedOut),
                WorkloadAction::Stop
            )
            .0,
            WorkloadOutcome::Unknown
        );
        assert_eq!(
            act(
                Some("running"),
                Err(DockerError::PermissionDenied("authorization denied".into())),
                WorkloadAction::Kill
            )
            .0,
            WorkloadOutcome::PermissionDenied("authorization denied".into())
        );
        let d = Arc::new(Daemon {
            state: Some("running"),
            reply: Ok(Change::Done),
            sent: Mutex::default(),
        });
        let w = DockerWorkloads::new(d.clone(), d.clone());
        assert!(matches!(
            w.act(&target(ContainerRuntime::Podman), WorkloadAction::Stop),
            WorkloadOutcome::Refused(_)
        ));
        assert!(d.sent.lock().unwrap().is_empty());
        assert!(matches!(
            DisabledWorkloads("started with --read-only".into()).act(&target(ContainerRuntime::Docker), WorkloadAction::Start),
            WorkloadOutcome::Refused(why) if why == "started with --read-only"
        ));
    }
}
