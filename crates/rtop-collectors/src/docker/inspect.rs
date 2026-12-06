// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What the Engine API says about running containers, kept current.
//!
//! An inspection is repeated when it is [`REINSPECT`] old and at once when
//! the container's init process is no longer the one the kernel confirmed:
//! a container restarted between two samples keeps the state `running` in
//! the list, so the list alone cannot tell. The daemon's PID is trusted only
//! when that process is in the container's own cgroup, and is pinned by its
//! start time so that a reused PID is never mistaken for it. At most
//! [`MAX_INSPECTIONS`] run per sample, so a large inventory or a slow daemon
//! cannot hold the collector past its deadline; the rest follow.

use std::collections::HashMap;
use std::time::Duration;

use rtop_core::Timestamp;
use rtop_linux::fs::{KernelFs, KernelFsExt};
use serde_json::Value;

use rtop_linux::docker::{ContainerId, DockerRead, ReadRequest};

use super::{get, s};
use crate::{CollectorError, SMALL};

pub(super) const REINSPECT: Duration = Duration::from_secs(10);
pub(super) const MAX_INSPECTIONS: usize = 8;

/// A container's init process, confirmed by the kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct InitProcess {
    pub pid: u32,
    pub start_ticks: u64,
}

/// The init process an inspection named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Init {
    /// The daemon named none (the container is starting or stopping).
    None,
    Verified(InitProcess),
    /// The daemon named a process the kernel does not place in the container.
    Unverified,
}

#[derive(Debug, Clone)]
pub(super) struct Inspection {
    at: Timestamp,
    pub init: Init,
    pub health: Option<String>,
    pub restarts: Option<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Inspections {
    cache: HashMap<String, Inspection>,
}

/// What a round of inspections could not do.
#[derive(Debug, Default)]
pub(super) struct Shortfall {
    pub errors: Vec<String>,
    pub deferred: usize,
}

impl Inspections {
    pub fn get(&self, full_id: &str) -> Option<&Inspection> {
        self.cache.get(full_id)
    }

    /// Makes the inspection of `full_id` due at once (an event concerned it).
    pub fn forget(&mut self, full_id: &str) {
        self.cache.remove(full_id);
    }

    /// Inspects the `running` containers that are due, never-inspected ones
    /// first, then the oldest; forgets every other container.
    pub fn refresh(
        &mut self,
        daemon: &dyn DockerRead,
        fs: &dyn KernelFs,
        running: &[&str],
        now: Timestamp,
    ) -> Shortfall {
        self.cache.retain(|id, _| running.contains(&id.as_str()));
        let mut due: Vec<(Option<Timestamp>, &str)> = running
            .iter()
            .filter(|id| self.due(fs, id, now))
            .map(|id| (self.cache.get(*id).map(|i| i.at), *id))
            .collect();
        due.sort();
        let mut short = Shortfall {
            deferred: due.len().saturating_sub(MAX_INSPECTIONS),
            ..Shortfall::default()
        };
        for (_, id) in due.into_iter().take(MAX_INSPECTIONS) {
            match inspect(daemon, fs, id, now) {
                Ok(i) => {
                    if i.init == Init::Unverified {
                        let short_id = id.get(..12).unwrap_or(id);
                        short.errors.push(format!(
                            "init process of {short_id} is not in the container"
                        ));
                    }
                    self.cache.insert(id.to_owned(), i);
                }
                Err(e) => {
                    self.cache.remove(id);
                    short.errors.push(e.detail);
                }
            }
        }
        short
    }

    fn due(&self, fs: &dyn KernelFs, full_id: &str, now: Timestamp) -> bool {
        let Some(i) = self.cache.get(full_id) else {
            return true;
        };
        let replaced = match i.init {
            Init::Verified(p) => start_ticks(fs, p.pid) != Some(p.start_ticks),
            Init::None | Init::Unverified => false,
        };
        replaced || now.saturating_since(i.at) >= REINSPECT
    }
}

fn start_ticks(fs: &dyn KernelFs, pid: u32) -> Option<u64> {
    fs.pid_stat(pid, &mut Vec::new()).ok().map(|s| s.starttime)
}

/// The init process `pid` of container `full_id`, if the kernel agrees.
fn verify(fs: &dyn KernelFs, pid: u32, full_id: &str) -> Init {
    let cgroup = fs
        .read_string(&format!("/proc/{pid}/cgroup"), SMALL)
        .unwrap_or_default();
    let start = start_ticks(fs, pid);
    match start {
        Some(start_ticks) if cgroup.contains(full_id) => {
            Init::Verified(InitProcess { pid, start_ticks })
        }
        _ => Init::Unverified,
    }
}

fn inspect(
    daemon: &dyn DockerRead,
    fs: &dyn KernelFs,
    full_id: &str,
    now: Timestamp,
) -> Result<Inspection, CollectorError> {
    let id = ContainerId::new(full_id).ok_or_else(|| {
        CollectorError::new(
            rtop_core::Unavailable::InvalidData,
            "docker: not a container id",
        )
    })?;
    let i = get(daemon, &ReadRequest::InspectContainer(id))?;
    let st = i.get("State");
    let pid = st
        .and_then(|s| s.get("Pid"))
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p > 0);
    Ok(Inspection {
        at: now,
        init: pid.map_or(Init::None, |pid| verify(fs, pid, full_id)),
        health: st
            .and_then(|s| s.get("Health"))
            .and_then(|h| s(h, "Status"))
            .map(str::to_owned),
        restarts: i.get("RestartCount").and_then(Value::as_u64),
    })
}
