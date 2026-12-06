// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What needs attention in containers and what the engine holds: each
//! insight names its evidence (health the container reports, its cgroup's
//! memory and OOM counters, its restart count, the filesystem under a
//! volume, the edges nothing uses) and its subject, so it can be inspected.

use rtop_core::units::format_bytes;
use rtop_core::{EdgeKind, EntityKind, Node, Severity, SystemGraph};

use super::{Insight, push};

/// Restarts from which a container is reported as restarting.
const RESTARTS: f64 = 3.0;
/// Share of a memory limit, or of a filesystem, from which it is reported.
const NEAR_FULL: f64 = 0.9;

pub(super) fn insights(g: &SystemGraph, out: &mut Vec<Insight>) {
    for c in g.nodes_of(EntityKind::Container) {
        container(c, out);
    }
    for v in g.nodes_of(EntityKind::Volume) {
        let fs = g
            .outgoing(&v.id)
            .filter(|e| e.key.kind == EdgeKind::BackedBy)
            .find_map(|e| g.node(&e.key.target))
            .filter(|m| m.kind == EntityKind::Mount);
        if let Some((fs, used)) = fs.and_then(|m| Some((m, m.f64("used_percent")?)))
            && used >= NEAR_FULL * 100.0
        {
            let text = format!(
                "volume {} lives on {}, which is {used:.0}% full",
                v.label(),
                fs.label()
            );
            push(out, Severity::Warning, text, Some(v.id.clone()));
        }
    }
    unused(
        g,
        out,
        EntityKind::ContainerImage,
        EdgeKind::InstanceOf,
        "image",
        "no container uses",
    );
    unused(
        g,
        out,
        EntityKind::Volume,
        EdgeKind::BackedBy,
        "volume",
        "no container mounts",
    );
}

fn container(c: &Node, out: &mut Vec<Insight>) {
    let name = c.label();
    let subject = Some(c.id.clone());
    if c.text("health") == Some("unhealthy") {
        let text = format!("container {name} reports itself unhealthy");
        push(out, Severity::Critical, text, subject.clone());
    }
    if let (Some(used), Some(limit)) = (c.f64("memory_current_bytes"), c.f64("memory_limit_bytes"))
        && limit > 0.0
        && used / limit >= NEAR_FULL
    {
        let text = format!(
            "container {name} uses {:.0}% of its {} memory limit",
            100.0 * used / limit,
            format_bytes(limit)
        );
        push(out, Severity::Warning, text, subject.clone());
    }
    if let Some(kills) = c.f64("oom_kills_total").filter(|k| *k > 0.0) {
        let text = format!("container {name} had {kills:.0} out-of-memory kills");
        push(out, Severity::Critical, text, subject.clone());
    }
    if let Some(n) = c.f64("restarts_total").filter(|n| *n >= RESTARTS) {
        let text = format!("container {name} has restarted {n:.0} times");
        push(out, Severity::Warning, text, subject);
    }
}

/// Entities of `kind` no `edge` reaches: candidates for cleanup, never
/// removed by rtop on its own.
fn unused(
    g: &SystemGraph,
    out: &mut Vec<Insight>,
    kind: EntityKind,
    edge: EdgeKind,
    noun: &str,
    what: &str,
) {
    let idle: Vec<&Node> = g
        .nodes_of(kind)
        .filter(|n| !g.incoming(&n.id).any(|e| e.key.kind == edge))
        .collect();
    let Some(first) = idle.first() else {
        return;
    };
    let names: Vec<&str> = idle.iter().take(3).map(|n| n.label()).collect();
    let size: f64 = idle.iter().filter_map(|n| n.f64("image_size_bytes")).sum();
    let plural = if idle.len() == 1 { "" } else { "s" };
    let reported = if size > 0.0 {
        format!(" ({} as reported)", format_bytes(size))
    } else {
        String::new()
    };
    let text = format!(
        "{} {noun}{plural} {what}{reported}: {}",
        idle.len(),
        names.join(", ")
    );
    push(out, Severity::Info, text, Some(first.id.clone()));
}
