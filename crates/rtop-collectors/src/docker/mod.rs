// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Docker Engine metadata: names, images, lifecycle, mounts and network.
//!
//! Resource accounting comes from cgroups (see [`crate::cgroups`]); this
//! collector adds what only the daemon knows. It talks HTTP/1.0 over the
//! Engine's Unix socket with strict timeouts and response size limits, and
//! never changes permissions on, or escalates access to, that socket: when
//! it is not readable, containers stay visible from cgroups alone.
//!
//! Volumes report the backing filesystem's capacity, never as if it were
//! the volume's own usage: exclusive per-volume usage is not cheaply
//! measurable and is reported as such.

use std::sync::Arc;
use std::time::Duration;

use rtop_core::counter::RateTracker;
use rtop_core::{
    CollectorId, ContainerIdentity, ContainerRuntime, EdgeKind, EdgeUpdate, EngineScope, EntityId,
    EntityKind, Evidence, Metric, NodeUpdate, Scope, Unavailable,
};
use rtop_linux::docker::{DockerError, DockerRead, ReadRequest};
use serde_json::Value;

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub mod compose;
mod connections;
mod events;
mod inspect;
pub mod inventory;
#[cfg(test)]
mod inventory_tests;
pub mod logs;
mod mounts;
mod netns;

use events::EventLog;
#[cfg(test)]
use events::MAX_EVENTS;
use inspect::{Init, Inspection, Inspections};
#[cfg(test)]
use inspect::{MAX_INSPECTIONS, REINSPECT};
use mounts::{backing_mount, host_mounts, mount};
use netns::{Namespaces, namespace_id, namespace_of};

pub const ID: CollectorId = CollectorId("docker");

pub struct DockerCollector {
    env: Env,
    daemon: Result<Arc<dyn DockerRead>, String>,
    inspections: Inspections,
    rates: RateTracker<(u64, bool)>,
    events: EventLog,
    /// Unix seconds now: the end of each event window.
    wall: Box<dyn Fn() -> i64 + Send>,
}

impl std::fmt::Debug for DockerCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DockerCollector")
            .field("daemon", &self.daemon)
            .field("events", &self.events)
            .finish_non_exhaustive()
    }
}

/// Unix seconds on `env`'s clock: when the collector started, plus the time
/// since on the observed system's clock, so a simulated machine's windows
/// follow its own time.
fn unix_clock(env: &Env) -> Box<dyn Fn() -> i64 + Send> {
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (clock, origin) = (env.clock.clone(), env.clock.now());
    Box::new(move || start + clock.now().saturating_since(origin).as_secs() as i64)
}

impl DockerCollector {
    pub fn new(env: Env) -> Self {
        DockerCollector {
            daemon: env.docker.clone(),
            wall: unix_clock(&env),
            env,
            inspections: Inspections::default(),
            rates: RateTracker::new(),
            events: EventLog::default(),
        }
    }
}

/// The configured daemon, or why there is none.
fn daemon(
    configured: &Result<Arc<dyn DockerRead>, String>,
) -> Result<&dyn DockerRead, CollectorError> {
    match configured {
        Ok(d) => Ok(d.as_ref()),
        Err(why) => Err(CollectorError::new(Unavailable::Unsupported, why.clone())),
    }
}

/// The daemon's reply to `request`, as JSON.
fn get(daemon: &dyn DockerRead, request: &ReadRequest) -> Result<Value, CollectorError> {
    let body = daemon.read(request).map_err(|e| {
        let reason = match e {
            DockerError::PermissionDenied(_) => Unavailable::PermissionDenied,
            DockerError::TimedOut => Unavailable::TimedOut,
            // The container went away between the list and its inspection.
            DockerError::Status { code: 404, .. } => Unavailable::Removed,
            DockerError::Unreachable(_) | DockerError::UnsupportedVersion(_) => {
                Unavailable::Unsupported
            }
            DockerError::Status { .. } | DockerError::Protocol(_) | DockerError::TooLarge => {
                Unavailable::InvalidData
            }
        };
        CollectorError::new(reason, e.to_string())
    })?;
    serde_json::from_slice(&body)
        .map_err(|_| CollectorError::new(Unavailable::InvalidData, "docker: invalid JSON"))
}

/// The graph id of this host's Docker container `full_id`; `None` for
/// anything but a full id.
pub fn container_id(full_id: &str) -> Option<EntityId> {
    ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, full_id)
        .map(|c| c.entity_id())
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// The strings of the array `k`.
fn texts(v: &Value, k: &str) -> Vec<String> {
    let all = v.get(k).and_then(Value::as_array).into_iter().flatten();
    all.filter_map(Value::as_str).map(str::to_owned).collect()
}

impl Collector for DockerCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(5),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let daemon = daemon(&self.daemon)?;
        let list = get(daemon, &ReadRequest::Containers)?;
        let containers: Vec<(&str, EntityId, &Value)> = list
            .as_array()
            .ok_or_else(|| {
                CollectorError::new(Unavailable::InvalidData, "container list is not an array")
            })?
            .iter()
            .filter_map(|c| s(c, "Id").and_then(|i| Some((i, container_id(i)?, c))))
            .collect();
        let fs = self.env.fs.as_ref();
        let names = containers
            .iter()
            .map(|(full_id, _, c)| (*full_id, name_of(c, full_id)));
        let mut degraded = Vec::new();
        let polled = self
            .events
            .poll(daemon, ID, ((self.wall)(), ctx.now), &names.collect());
        let polled = polled.unwrap_or_else(|e| {
            degraded.push(e.detail);
            Default::default()
        });
        // An event is a hint: what it concerns is inspected again now.
        polled
            .containers
            .iter()
            .for_each(|c| self.inspections.forget(c));
        if polled.dropped > 0 {
            degraded.push(format!(
                "{} Docker events beyond {} in one sample were not logged",
                polled.dropped,
                events::MAX_EVENTS
            ));
        }
        let running: Vec<&str> = containers
            .iter()
            .filter(|(_, _, c)| s(c, "State") == Some("running"))
            .map(|(full_id, _, _)| *full_id)
            .collect();
        let short = self.inspections.refresh(daemon, fs, &running, ctx.now);
        // The namespace of each verified init process, and who shares it.
        let mut namespaces = Namespaces::new(fs);
        let inode_of = |i: &Inspection| match i.init {
            Init::Verified(p) => namespace_of(fs, &p.pid.to_string()).map(|ns| (ns, p.pid)),
            Init::None | Init::Unverified => None,
        };
        let inodes: Vec<Option<u64>> = containers
            .iter()
            .map(|(full_id, _, c)| {
                let running = s(c, "State") == Some("running");
                let i = self.inspections.get(full_id).filter(|_| running)?;
                let (ns, pid) = inode_of(i)?;
                namespaces.join(ns, pid);
                Some(ns)
            })
            .collect();
        self.rates.begin();
        namespaces.measure(fs, &mut self.rates, ctx.now);
        self.rates.sweep();

        let host_mounts = host_mounts(fs);
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Container))
            .complete(Scope::Nodes(EntityKind::ContainerMount))
            .complete(Scope::Nodes(EntityKind::NetNamespace))
            .complete(Scope::Nodes(EntityKind::Socket))
            .complete(Scope::Nodes(EntityKind::ComposeProject))
            .complete(Scope::Nodes(EntityKind::ComposeService))
            .complete(Scope::Edges(EdgeKind::InstanceOf))
            .complete(Scope::Edges(EdgeKind::OwnsSocket))
            .complete(Scope::Edges(EdgeKind::ConnectedTo))
            .complete(Scope::Edges(EdgeKind::CommunicatesWith))
            .complete(Scope::Edges(EdgeKind::Contains))
            .complete(Scope::Edges(EdgeKind::BackedBy))
            .complete(Scope::Edges(EdgeKind::MemberOf));
        for name in &self.env.compose_projects {
            compose::named(&mut patch, name);
        }
        for ((full_id, id, c), inode) in containers.iter().zip(inodes) {
            let mut n = listed(id, full_id, c);
            if let Some(i) = self.inspections.get(full_id) {
                n = inspected(n, i);
                namespaces.credit(&mut n, inode);
            }
            patch.node(n);
            compose::relations(&mut patch, id, c);
            if let Some(ns) = inode {
                patch.edge(EdgeUpdate::new(
                    EdgeKind::MemberOf,
                    id.clone(),
                    namespace_id(ns),
                    Evidence::KernelConfirmed,
                ));
            }
            for m in c
                .get("Mounts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                mount(&mut patch, id, m, &host_mounts);
            }
        }
        namespaces.nodes().for_each(|n| patch.node(n));
        let sockets = namespaces.sockets(fs, &mut patch);
        connections::link(fs, &sockets, &mut patch);
        patch.events = polled.events;
        degraded.extend(short.errors);
        if short.deferred > 0 {
            degraded.push(format!("{} container inspections deferred", short.deferred));
        }
        let degraded = (!degraded.is_empty()).then(|| degraded.join("; "));
        Ok(Sample { patch, degraded })
    }
}

/// What the container list says about a container. Authoritative: what is
/// not said again (health, init process of a container that stopped) no
/// longer applies.
/// The container's name, without Docker's leading `/`.
fn name_of<'c>(c: &'c Value, full_id: &'c str) -> &'c str {
    let first = c
        .get("Names")
        .and_then(|n| n.get(0))
        .and_then(Value::as_str);
    first.unwrap_or(full_id).trim_start_matches('/')
}

fn listed(id: &EntityId, full_id: &str, c: &Value) -> NodeUpdate {
    let name = name_of(c, full_id);
    let mut n = NodeUpdate::new(EntityKind::Container, id.clone())
        .authoritative()
        .text("name", name)
        .text("image", s(c, "Image").unwrap_or(""))
        .text("state", s(c, "State").unwrap_or("unknown"))
        .text("status", s(c, "Status").unwrap_or(""))
        .attr("runtime", "docker")
        .attr("container_id", full_id.to_owned());
    let ports = compose::ports(c);
    if !ports.is_empty() {
        n.push_text("ports", &ports);
    }
    n
}

/// Adds what the inspection of a running container gave.
fn inspected(mut n: NodeUpdate, i: &Inspection) -> NodeUpdate {
    if let Some(h) = &i.health {
        n.push_text("health", h);
    }
    if let Some(r) = i.restarts {
        n.push_metric("restarts_total", Metric::u64(r));
    }
    if let Init::Verified(p) = i.init {
        n.push_attr("init_pid", p.pid);
    }
    n
}

#[cfg(test)]
mod tests;
