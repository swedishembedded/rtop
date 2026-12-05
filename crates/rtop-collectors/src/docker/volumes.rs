// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Container mounts: volumes, and the host filesystem each lives on.

use rtop_core::{
    EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric, NodeUpdate,
    Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::disk;
use serde_json::Value;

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

/// A mount of container `id`: the volume (named, or by its source), the
/// mount, and the host filesystem the volume lives on.
pub(super) fn volume(patch: &mut GraphPatch, id: &EntityId, m: &Value, host_mounts: &[String]) {
    let ty = s(m, "Type").unwrap_or("unknown");
    let src = s(m, "Source").unwrap_or("");
    let dest = s(m, "Destination").unwrap_or("");
    let vname = s(m, "Name").filter(|n| !n.is_empty()).unwrap_or(src);
    if vname.is_empty() {
        return;
    }
    let vid = EntityId::new(EntityKind::Volume, vname);
    patch.node(
        NodeUpdate::new(EntityKind::Volume, vid.clone())
            .text("name", vname)
            .attr("mount_type", ty)
            .text("source", src)
            .metric(
                "exclusive_bytes",
                Metric::unavailable(Unavailable::NotMeasurable),
            ),
    );
    patch.edge(
        EdgeUpdate::new(
            EdgeKind::Mounts,
            id.clone(),
            vid.clone(),
            Evidence::RuntimeReported,
        )
        .attr("destination", dest.to_owned())
        .attr(
            "read_write",
            m.get("RW").and_then(Value::as_bool).unwrap_or(true),
        ),
    );
    // A mount point holds a path when the path continues at a component
    // boundary below it.
    let holds = |mp: &&String| {
        let rest = src.strip_prefix(mp.as_str());
        rest.is_some_and(|r| mp.as_str() == "/" || r.is_empty() || r.starts_with('/'))
    };
    if let Some(mp) = host_mounts.iter().find(holds) {
        patch.edge(EdgeUpdate::new(
            EdgeKind::BackedBy,
            vid,
            crate::filesystems::mount_id(mp),
            Evidence::Inferred,
        ));
    }
}
