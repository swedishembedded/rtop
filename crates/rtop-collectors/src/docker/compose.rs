// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What a listed container is part of and attached to: its Compose project
//! and service (from Compose's canonical labels), its image, its networks
//! and its published ports.
//!
//! Projects and services are those that exist, discovered from running and
//! stopped containers; a service never instantiated is not known. Only the
//! project and service names are taken from labels, and only when they are
//! names Compose itself would accept; other label values, such as working
//! directories and configuration paths, are never taken up.

use rtop_core::{EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, NodeUpdate};
use serde_json::Value;

use super::inventory::{image_id, network_id};
use super::s;

const ENGINE: &str = "docker:local";
const PROJECT: &str = "com.docker.compose.project";
const SERVICE: &str = "com.docker.compose.service";

/// Compose project names: lower-case letters, digits, `-` and `_`,
/// starting with a letter or digit.
pub fn project_id(name: &str) -> Option<EntityId> {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    let first = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric());
    (first && name.bytes().all(ok) && name.len() <= 255)
        .then(|| EntityId::new(EntityKind::ComposeProject, format_args!("{ENGINE}:{name}")))
}

/// Compose service names: letters, digits, `.`, `-` and `_`.
pub fn service_id(project: &str, name: &str) -> Option<EntityId> {
    project_id(project)?;
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    let first = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric());
    (first && name.bytes().all(ok) && name.len() <= 255).then(|| {
        EntityId::new(
            EntityKind::ComposeService,
            format_args!("{ENGINE}:{project}/{name}"),
        )
    })
}

/// A project whose file the operator named, which exists whether or not
/// any of its containers does.
pub(super) fn named(patch: &mut GraphPatch, name: &str) {
    if let Some(p) = project_id(name) {
        patch.node(
            NodeUpdate::new(EntityKind::ComposeProject, p)
                .text("name", name)
                .text("compose_file", "named"),
        );
    }
}

/// The project and service container `id` (listed as `c`) belongs to, its
/// image and its networks.
pub(super) fn relations(patch: &mut GraphPatch, id: &EntityId, c: &Value) {
    let labels = c.get("Labels");
    let label = |k| labels.and_then(|l| s(l, k));
    if let (Some(project), Some(service)) = (label(PROJECT), label(SERVICE))
        && let (Some(p), Some(sv)) = (project_id(project), service_id(project, service))
    {
        patch.node(NodeUpdate::new(EntityKind::ComposeProject, p.clone()).text("name", project));
        patch.node(
            NodeUpdate::new(EntityKind::ComposeService, sv.clone())
                .text("name", service)
                .text("project", project),
        );
        reported(patch, EdgeKind::Contains, p, sv.clone());
        reported(patch, EdgeKind::Contains, sv, id.clone());
    }
    if let Some(image) = s(c, "ImageID").and_then(image_id) {
        reported(patch, EdgeKind::InstanceOf, id.clone(), image);
    }
    let networks = c
        .get("NetworkSettings")
        .and_then(|n| n.get("Networks"))
        .and_then(Value::as_object);
    for attached in networks.into_iter().flat_map(|n| n.values()) {
        let Some(net) = s(attached, "NetworkID").and_then(network_id) else {
            continue;
        };
        let mut e = EdgeUpdate::new(
            EdgeKind::MemberOf,
            id.clone(),
            net,
            Evidence::RuntimeReported,
        );
        if let Some(ip) = s(attached, "IPAddress").filter(|ip| !ip.is_empty()) {
            e = e.attr("ip_address", rtop_core::text::sanitize(ip).into_owned());
        }
        patch.edge(e);
    }
}

fn reported(patch: &mut GraphPatch, kind: EdgeKind, from: EntityId, to: EntityId) {
    patch.edge(EdgeUpdate::new(kind, from, to, Evidence::RuntimeReported));
}

/// Published and exposed ports, as `docker ps` shows them:
/// `0.0.0.0:8080->80/tcp` or `9000/udp`.
pub(super) fn ports(c: &Value) -> String {
    let all = c
        .get("Ports")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let shown: Vec<String> = all
        .filter_map(|p| {
            let private = p.get("PrivatePort").and_then(Value::as_u64)?;
            let proto = s(p, "Type").unwrap_or("tcp");
            Some(match p.get("PublicPort").and_then(Value::as_u64) {
                Some(public) => {
                    let ip = s(p, "IP").unwrap_or("");
                    format!("{ip}:{public}->{private}/{proto}")
                }
                None => format!("{private}/{proto}"),
            })
        })
        .collect();
    shown.join(", ")
}
