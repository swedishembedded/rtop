// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The requests rtop makes, and the validated ids they carry.

/// A container's full 64-digit hexadecimal id, in lower case.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContainerId(String);

impl ContainerId {
    pub fn new(id: &str) -> Option<ContainerId> {
        let full = id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit());
        full.then(|| ContainerId(id.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An image's content id: `sha256:` and 64 hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageId(String);

impl ImageId {
    pub fn new(id: &str) -> Option<ImageId> {
        let hex = id.strip_prefix("sha256:").unwrap_or(id);
        ContainerId::new(hex).map(|h| ImageId(format!("sha256:{}", h.as_str())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A volume's name, as Docker allows them: `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VolumeName(String);

impl VolumeName {
    pub fn new(name: &str) -> Option<VolumeName> {
        let mut bytes = name.bytes();
        let first = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric());
        let rest = bytes.all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
        (first && rest && name.len() <= 255).then(|| VolumeName(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Seconds the daemon waits for a container to stop before killing it.
pub const STOP_SECONDS: u64 = 10;

/// A request that changes one container. Removal is never forced: only a
/// stopped container is removed, and its volumes are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlRequest {
    Start(ContainerId),
    /// Stop: the main process gets the stop signal, then is killed after
    /// [`STOP_SECONDS`].
    Stop(ContainerId),
    Restart(ContainerId),
    Pause(ContainerId),
    Unpause(ContainerId),
    /// The kill signal, at once.
    Kill(ContainerId),
    Remove(ContainerId),
    /// An image no container uses; the daemon refuses one that is used.
    RemoveImage(ImageId),
    /// A volume no container uses; the daemon refuses one that is used.
    RemoveVolume(VolumeName),
}

impl ControlRequest {
    /// The HTTP method and the path without the API version prefix.
    pub fn route(&self) -> (&'static str, String) {
        let post =
            |id: &ContainerId, what: &str| ("POST", format!("/containers/{}/{what}", id.as_str()));
        match self {
            ControlRequest::Start(id) => post(id, "start"),
            ControlRequest::Stop(id) => post(id, &format!("stop?t={STOP_SECONDS}")),
            ControlRequest::Restart(id) => post(id, &format!("restart?t={STOP_SECONDS}")),
            ControlRequest::Pause(id) => post(id, "pause"),
            ControlRequest::Unpause(id) => post(id, "unpause"),
            ControlRequest::Kill(id) => post(id, "kill"),
            ControlRequest::Remove(id) => ("DELETE", format!("/containers/{}", id.as_str())),
            ControlRequest::RemoveImage(id) => ("DELETE", format!("/images/{}", id.as_str())),
            ControlRequest::RemoveVolume(v) => ("DELETE", format!("/volumes/{}", v.as_str())),
        }
    }

    /// How long the daemon may take beyond an ordinary request: a stop waits
    /// for the container, then kills it and reaps it, which takes a moment
    /// more (a main process that ignores the stop signal takes all of it).
    pub(super) fn grace(&self) -> std::time::Duration {
        match self {
            ControlRequest::Stop(_) | ControlRequest::Restart(_) => {
                std::time::Duration::from_secs(STOP_SECONDS + 10)
            }
            _ => std::time::Duration::ZERO,
        }
    }
}

/// A request that only reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadRequest {
    /// Reachability and the daemon's API version; never versioned itself.
    Ping,
    Version,
    Info,
    /// Every container, running or not.
    Containers,
    InspectContainer(ContainerId),
    Images,
    /// Every volume, mounted or not.
    Volumes,
    Networks,
    /// Lifecycle events of containers, images, networks and volumes in
    /// `since..until` (Unix seconds); bounded at both ends, so the reply
    /// ends instead of streaming.
    Events {
        since: i64,
        until: i64,
    },
    /// The last `tail` lines of a container's stdout and stderr, as they are
    /// now (never followed).
    Logs {
        id: ContainerId,
        tail: u32,
    },
}

impl ReadRequest {
    /// The path without the API version prefix.
    pub fn path(&self) -> String {
        match self {
            ReadRequest::Ping => "/_ping".into(),
            ReadRequest::Version => "/version".into(),
            ReadRequest::Info => "/info".into(),
            ReadRequest::Containers => "/containers/json?all=1".into(),
            ReadRequest::InspectContainer(id) => format!("/containers/{}/json", id.as_str()),
            ReadRequest::Images => "/images/json".into(),
            ReadRequest::Volumes => "/volumes".into(),
            ReadRequest::Networks => "/networks".into(),
            ReadRequest::Logs { id, tail } => format!(
                "/containers/{}/logs?stdout=1&stderr=1&tail={tail}",
                id.as_str()
            ),
            // filters={"type":["container","image","network","volume"]}
            ReadRequest::Events { since, until } => format!(
                "/events?since={since}&until={until}&filters=%7B%22type%22%3A%5B%22container%22%2C%22image%22%2C%22network%22%2C%22volume%22%5D%7D"
            ),
        }
    }

    /// Bytes its reply may have: inventories of thousands of objects, a
    /// few kilobytes for the rest.
    pub(super) fn body_limit(&self) -> usize {
        match self {
            ReadRequest::Containers
            | ReadRequest::Images
            | ReadRequest::Volumes
            | ReadRequest::Networks => 32 << 20,
            ReadRequest::Ping => 4 << 10,
            ReadRequest::Version
            | ReadRequest::Info
            | ReadRequest::InspectContainer(_)
            | ReadRequest::Events { .. }
            | ReadRequest::Logs { .. } => 4 << 20,
        }
    }
}
