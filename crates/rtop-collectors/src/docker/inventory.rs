// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What a Docker engine holds besides containers: the engine itself, its
//! images, every volume (mounted or not) and its networks.
//!
//! These change slowly and their lists can be long, so they are read by a
//! collector of their own on a longer interval, never delaying the container
//! inventory. An image is known by its content id, never by a tag (tags
//! move). A list the daemon refuses is reported and leaves that kind's
//! earlier observation in place: it is not complete, so nothing is retracted.

use std::time::Duration;

use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric,
    NodeUpdate, Scope, Unavailable,
};
use rtop_linux::docker::ReadRequest;
use serde_json::Value;

use super::{get, host_mounts, s, texts};
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("docker-inventory");
/// This host's Docker engine: `<runtime>:<scope>`, the prefix of every key below.
const ENGINE: &str = "docker:local";

pub fn engine_id() -> EntityId {
    EntityId::new(EntityKind::ContainerEngine, ENGINE)
}

fn hex64(id: &str) -> Option<String> {
    let full = id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit());
    full.then(|| id.to_ascii_lowercase())
}

/// An image by its content id (the 64 digits after `sha256:`).
pub fn image_id(hex: &str) -> Option<EntityId> {
    let hex = hex64(hex.strip_prefix("sha256:").unwrap_or(hex))?;
    Some(EntityId::new(
        EntityKind::ContainerImage,
        format_args!("{ENGINE}:{hex}"),
    ))
}

/// A named volume; Docker's names are `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
pub fn volume_id(name: &str) -> Option<EntityId> {
    let mut bytes = name.bytes();
    let first = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric());
    let rest = bytes.all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    (first && rest && name.len() <= 255)
        .then(|| EntityId::new(EntityKind::Volume, format_args!("{ENGINE}:{name}")))
}

pub fn network_id(hex: &str) -> Option<EntityId> {
    let hex = hex64(hex)?;
    Some(EntityId::new(
        EntityKind::ContainerNetwork,
        format_args!("{ENGINE}:{hex}"),
    ))
}

#[derive(Debug)]
pub struct DockerInventoryCollector {
    env: Env,
}

impl DockerInventoryCollector {
    pub fn new(env: Env) -> Self {
        DockerInventoryCollector { env }
    }
}

impl Collector for DockerInventoryCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(10),
            timeout: Duration::from_secs(8),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 10,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let daemon = super::daemon(&self.env.docker)?;
        let version = get(daemon, &ReadRequest::Version)?;
        let info = get(daemon, &ReadRequest::Info)?;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::ContainerEngine))
            .complete(Scope::Edges(EdgeKind::BackedBy));
        patch.node(engine(&version, &info));
        let mut degraded = Vec::new();
        let mounts = host_mounts(self.env.fs.as_ref());
        type Part = fn(&mut GraphPatch, &Value, &[String]);
        let parts: [(ReadRequest, EntityKind, &str, Part); 3] = [
            (
                ReadRequest::Images,
                EntityKind::ContainerImage,
                "images",
                images,
            ),
            (ReadRequest::Volumes, EntityKind::Volume, "volumes", volumes),
            (
                ReadRequest::Networks,
                EntityKind::ContainerNetwork,
                "networks",
                networks,
            ),
        ];
        for (request, kind, what, part) in parts {
            match get(daemon, &request) {
                Ok(list) => {
                    patch.complete.push(Scope::Nodes(kind));
                    part(&mut patch, &list, &mounts);
                }
                Err(e) => degraded.push(format!("{what}: {}", e.detail)),
            }
        }
        let degraded = (!degraded.is_empty()).then(|| degraded.join("; "));
        Ok(Sample { patch, degraded })
    }
}

/// The engine: what it runs and how. Its host name is the host's own, so it
/// is not published again.
fn engine(version: &Value, info: &Value) -> NodeUpdate {
    let rootless = info
        .get("SecurityOptions")
        .and_then(Value::as_array)
        .is_some_and(|o| o.iter().any(|o| o.as_str() == Some("name=rootless")));
    let mut n = NodeUpdate::new(EntityKind::ContainerEngine, engine_id())
        .authoritative()
        .text("name", "docker")
        .attr("rootless", rootless);
    for (key, from, field) in [
        ("version", version, "Version"),
        ("api_version", version, "ApiVersion"),
        ("os", version, "Os"),
        ("arch", version, "Arch"),
        ("storage_driver", info, "Driver"),
        ("cgroup_driver", info, "CgroupDriver"),
    ] {
        if let Some(v) = s(from, field) {
            n.push_text(key, v);
        }
    }
    for (key, field) in [
        ("containers_running", "ContainersRunning"),
        ("containers_paused", "ContainersPaused"),
        ("containers_stopped", "ContainersStopped"),
        ("images", "Images"),
    ] {
        if let Some(v) = info.get(field).and_then(Value::as_u64) {
            n.push_metric(key, Metric::u64(v));
        }
    }
    n
}

fn images(patch: &mut GraphPatch, list: &Value, _: &[String]) {
    for i in list.as_array().into_iter().flatten() {
        let Some(id) = s(i, "Id").and_then(image_id) else {
            continue;
        };
        let tags = texts(i, "RepoTags");
        let name = tags.first().map_or("<none>", String::as_str);
        let mut n = NodeUpdate::new(EntityKind::ContainerImage, id)
            .authoritative()
            .text("name", name)
            .text("tags", &tags.join(", "));
        if let Some(digest) = texts(i, "RepoDigests").first() {
            n.push_text("digest", digest);
        }
        if let Some(created) = i.get("Created").and_then(Value::as_u64) {
            n.push_attr("created", created);
        }
        if let Some(size) = i.get("Size").and_then(Value::as_u64) {
            n.push_metric("image_size_bytes", Metric::u64(size));
        }
        patch.node(n);
    }
}

/// Every volume, and the host filesystem its mount point lives on. Its own
/// usage is not cheaply measurable; the filesystem's capacity is never
/// presented as the volume's.
fn volumes(patch: &mut GraphPatch, list: &Value, mounts: &[String]) {
    let all = list.get("Volumes").and_then(Value::as_array);
    for v in all.into_iter().flatten() {
        let Some(id) = s(v, "Name").and_then(volume_id) else {
            continue;
        };
        let mountpoint = s(v, "Mountpoint").unwrap_or("");
        patch.node(
            NodeUpdate::new(EntityKind::Volume, id.clone())
                .authoritative()
                .text("name", s(v, "Name").unwrap_or(""))
                .text("driver", s(v, "Driver").unwrap_or(""))
                .text("scope", s(v, "Scope").unwrap_or(""))
                .text("mountpoint", mountpoint)
                .metric(
                    "exclusive_bytes",
                    Metric::unavailable(Unavailable::NotMeasurable),
                ),
        );
        if let Some(fs) = super::backing_mount(mountpoint, mounts) {
            patch.edge(EdgeUpdate::new(
                EdgeKind::BackedBy,
                id,
                crate::filesystems::mount_id(fs),
                Evidence::Inferred,
            ));
        }
    }
}

/// Networks, with their address ranges and the Linux bridge the daemon says
/// carries them.
fn networks(patch: &mut GraphPatch, list: &Value, _: &[String]) {
    for net in list.as_array().into_iter().flatten() {
        let Some(id) = s(net, "Id").and_then(network_id) else {
            continue;
        };
        let config = net
            .get("IPAM")
            .and_then(|i| i.get("Config"))
            .and_then(Value::as_array);
        let field = |k| {
            let all = config.into_iter().flatten().filter_map(|c| s(c, k));
            all.collect::<Vec<_>>().join(", ")
        };
        let mut n = NodeUpdate::new(EntityKind::ContainerNetwork, id.clone())
            .authoritative()
            .text("name", s(net, "Name").unwrap_or(""))
            .text("driver", s(net, "Driver").unwrap_or(""))
            .text("scope", s(net, "Scope").unwrap_or(""))
            .attr(
                "internal",
                net.get("Internal")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            );
        for (key, value) in [("subnets", field("Subnet")), ("gateways", field("Gateway"))] {
            if !value.is_empty() {
                n.push_text(key, &value);
            }
        }
        patch.node(n);
        let bridge = net
            .get("Options")
            .and_then(|o| s(o, "com.docker.network.bridge.name"));
        if let Some(bridge) = bridge {
            patch.edge(EdgeUpdate::new(
                EdgeKind::BackedBy,
                id,
                crate::network::interface_id(bridge),
                Evidence::RuntimeReported,
            ));
        }
    }
}
