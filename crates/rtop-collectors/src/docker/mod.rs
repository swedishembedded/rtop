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

use std::collections::HashMap;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, ContainerIdentity, ContainerRuntime, EdgeKind, EngineScope, EntityId, EntityKind,
    Metric, NodeUpdate, Scope, Timestamp, Unavailable,
};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::net;
use serde_json::Value;

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

mod api;
mod volumes;

pub use api::{DockerApi, UnixSocketApi, parse_http_json};
use volumes::{host_mounts, volume};

pub const ID: CollectorId = CollectorId("docker");

#[derive(Debug, Clone)]
struct Inspected {
    pid: Option<u32>,
    health: Option<String>,
    restarts: Option<u64>,
}

#[derive(Debug)]
pub struct DockerCollector {
    env: Env,
    api: Option<Box<dyn DockerApi>>,
    inspected: HashMap<String, Inspected>,
    rates: RateTracker<(String, bool)>,
}

impl DockerCollector {
    pub fn new(env: Env) -> Self {
        let api = env
            .docker_socket
            .clone()
            .map(|s| Box::new(UnixSocketApi::new(s)) as Box<dyn DockerApi>);
        DockerCollector {
            env,
            api,
            inspected: HashMap::new(),
            rates: RateTracker::new(),
        }
    }

    pub fn with_api(env: Env, api: Box<dyn DockerApi>) -> Self {
        DockerCollector {
            env,
            api: Some(api),
            inspected: HashMap::new(),
            rates: RateTracker::new(),
        }
    }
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
        let api = self.api.as_ref().ok_or_else(|| {
            CollectorError::new(Unavailable::Unsupported, "no Docker socket configured")
        })?;
        let list = api.get("/containers/json?all=1")?;
        let containers = list.as_array().ok_or_else(|| {
            CollectorError::new(Unavailable::InvalidData, "container list is not an array")
        })?;
        let host_mounts = host_mounts(self.env.fs.as_ref());
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Container))
            .complete(Scope::Nodes(EntityKind::Volume))
            .complete(Scope::Edges(EdgeKind::Mounts))
            .complete(Scope::Edges(EdgeKind::BackedBy));
        let mut degraded = Vec::new();
        let mut live = Vec::new();
        self.rates.begin();
        for c in containers {
            let Some((full_id, id)) = s(c, "Id").and_then(|i| Some((i, container_id(i)?))) else {
                continue;
            };
            live.push(full_id.to_owned());
            let state = s(c, "State").unwrap_or("unknown");
            // Inspect a running container once; forget one that stopped.
            if state != "running" {
                self.inspected.remove(full_id);
            } else if !self.inspected.contains_key(full_id) {
                match inspect(api.as_ref(), full_id) {
                    Ok(i) => _ = self.inspected.insert(full_id.to_owned(), i),
                    Err(e) => degraded.push(e.detail),
                }
            }
            let name = c
                .get("Names")
                .and_then(|n| n.get(0))
                .and_then(Value::as_str)
                .unwrap_or(full_id)
                .trim_start_matches('/');
            let mut n = NodeUpdate::new(EntityKind::Container, id.clone())
                .text("name", name)
                .text("image", s(c, "Image").unwrap_or(""))
                .attr("state", state)
                .text("status", s(c, "Status").unwrap_or(""))
                .attr("runtime", "docker")
                .attr("container_id", full_id.to_owned());
            if let Some(info) = self.inspected.get(full_id) {
                let traffic = info.pid.and_then(|pid| {
                    self.env
                        .fs
                        .read_string(&format!("/proc/{pid}/net/dev"), SMALL)
                        .ok()
                });
                n = described(n, info, traffic, &mut self.rates, full_id, ctx.now);
            }
            patch.node(n);
            for m in c
                .get("Mounts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                volume(&mut patch, &id, m, &host_mounts);
            }
        }
        self.rates.sweep();
        self.inspected.retain(|k, _| live.contains(k));
        let degraded = (!degraded.is_empty()).then(|| degraded.join("; "));
        Ok(Sample { patch, degraded })
    }
}

/// What the Engine API says about a running container.
fn inspect(api: &dyn DockerApi, full_id: &str) -> Result<Inspected, CollectorError> {
    let i = api.get(&format!("/containers/{full_id}/json"))?;
    let st = i.get("State");
    Ok(Inspected {
        pid: st
            .and_then(|s| s.get("Pid"))
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0),
        health: st
            .and_then(|s| s.get("Health"))
            .and_then(|h| s_owned(h, "Status")),
        restarts: i.get("RestartCount").and_then(Value::as_u64),
    })
}

/// A container node with what its inspection gave: health, restarts, and
/// the traffic of its own network namespace (`/proc/<init pid>/net/dev`
/// in `traffic`, loopback excluded).
fn described(
    mut n: NodeUpdate,
    info: &Inspected,
    traffic: Option<String>,
    rates: &mut RateTracker<(String, bool)>,
    full_id: &str,
    now: Timestamp,
) -> NodeUpdate {
    if let Some(h) = &info.health {
        n = n.text("health", h);
    }
    if let Some(r) = info.restarts {
        n.push_metric("restarts_total", Metric::u64(r));
    }
    let Some(pid) = info.pid else {
        return n;
    };
    if let Some(dev) = traffic {
        let (rx, tx) = net::net_dev(&dev)
            .iter()
            .filter(|d| d.name != "lo")
            .fold((0u64, 0u64), |a, d| (a.0 + d.rx_bytes, a.1 + d.tx_bytes));
        for (key, v, sent) in [
            ("network_rx_bytes_per_second", rx, false),
            ("network_tx_bytes_per_second", tx, true),
        ] {
            n.push_metric(
                key,
                rates.metric((full_id.to_owned(), sent), v, now, CounterWidth::Bits64),
            );
        }
    }
    n.attr("init_pid", pid)
}

fn s_owned(v: &Value, k: &str) -> Option<String> {
    s(v, k).map(str::to_owned)
}

#[cfg(test)]
mod tests;
