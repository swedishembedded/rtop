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
            ReadRequest::Version | ReadRequest::Info | ReadRequest::InspectContainer(_) => 4 << 20,
        }
    }
}
