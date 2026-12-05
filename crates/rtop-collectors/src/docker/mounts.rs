// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! A container's mounts, each an entity of its own: one volume mounted at
//! two destinations is two mounts, each with its own options.
//!
//! A named volume's mount is backed by that volume (the daemon says so); a
//! bind mount by the host filesystem that holds its source; a tmpfs by
//! nothing on disk.

use rtop_core::{EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, NodeUpdate};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::disk;
use serde_json::Value;

use super::inventory::volume_id;
use super::s;
use crate::LARGE;

/// Mount points of real filesystems, longest first, so the first that holds
/// a path is the one it lives on.
pub(super) fn host_mounts(fs: &dyn KernelFs) -> Vec<String> {
    let text = fs
        .read_string("/proc/self/mountinfo", LARGE)
        .unwrap_or_default();
    let mut mounts: Vec<String> = disk::mountinfo(&text)
        .into_iter()
        .filter(|m| !disk::is_pseudo_fs(&m.fs_type))
        .map(|m| m.mount_point)
        .collect();
    mounts.sort_by_key(|m| std::cmp::Reverse(m.len()));
    mounts
}

/// The host filesystem `path` lives on: the longest mount point that holds
/// it at a path component boundary.
pub(super) fn backing_mount<'m>(path: &str, mounts: &'m [String]) -> Option<&'m str> {
    if !path.starts_with('/') {
        return None;
    }
    mounts
        .iter()
        .find(|mp| {
            let rest = path.strip_prefix(mp.as_str());
            rest.is_some_and(|r| mp.as_str() == "/" || r.is_empty() || r.starts_with('/'))
        })
        .map(String::as_str)
}

pub(super) fn mount_id(container: &EntityId, destination: &str) -> EntityId {
    EntityId::new(
        EntityKind::ContainerMount,
        format_args!("{}:{destination}", container.key()),
    )
}

/// The mount `m` (one entry of a container's `Mounts`) of `container`.
pub(super) fn mount(patch: &mut GraphPatch, container: &EntityId, m: &Value, host: &[String]) {
    let Some(destination) = s(m, "Destination").filter(|d| !d.is_empty()) else {
        return;
    };
    let id = mount_id(container, destination);
    let ty = s(m, "Type").unwrap_or("unknown");
    let source = s(m, "Source").unwrap_or("");
    let mut n = NodeUpdate::new(EntityKind::ContainerMount, id.clone())
        .authoritative()
        .text("name", destination)
        .text("destination", destination)
        .text("mount_type", ty)
        .text("source", source)
        .attr(
            "read_write",
            m.get("RW").and_then(Value::as_bool).unwrap_or(true),
        );
    if let Some(p) = s(m, "Propagation").filter(|p| !p.is_empty()) {
        n.push_text("propagation", p);
    }
    patch.node(n);
    patch.edge(EdgeUpdate::new(
        EdgeKind::Contains,
        container.clone(),
        id.clone(),
        Evidence::RuntimeReported,
    ));
    let named = (ty == "volume")
        .then(|| s(m, "Name").and_then(volume_id))
        .flatten();
    let backing = match named {
        Some(volume) => Some((volume, Evidence::RuntimeReported)),
        None if ty == "bind" => backing_mount(source, host)
            .map(|fs| (crate::filesystems::mount_id(fs), Evidence::Inferred)),
        None => None,
    };
    if let Some((target, evidence)) = backing {
        patch.edge(EdgeUpdate::new(EdgeKind::BackedBy, id, target, evidence));
    }
}
