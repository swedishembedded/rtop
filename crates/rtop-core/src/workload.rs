// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Totals of a workload made of containers (a Compose service or project),
//! derived from the graph alone.
//!
//! The graph keeps what collectors observed: a service `contains` its
//! containers (the runtime's word) and each container's resources are its
//! cgroup's (the kernel's). A total adds the running containers' values and
//! is published only when every one of them has the value: a sum over part
//! of a service is not that service's, so it is unavailable for the reason
//! the first one gave. A stopped container uses nothing and is not counted.
//! Network traffic belongs to namespaces, so each namespace counts once,
//! however many containers share it.

use std::collections::BTreeSet;

use crate::graph::{Node, SystemGraph};
use crate::identity::{EdgeKind, EntityId, EntityKind};
use crate::metric::{Metric, Unavailable, Value};

/// The containers `id` holds, directly or through the services it holds.
pub fn containers<'g>(g: &'g SystemGraph, id: &EntityId) -> Vec<&'g Node> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut frontier = vec![id.clone()];
    // A project holds services, a service containers: two levels at most.
    for _ in 0..2 {
        let mut next = Vec::new();
        for from in &frontier {
            for e in g
                .outgoing(from)
                .filter(|e| e.key.kind == EdgeKind::Contains)
            {
                let Some(n) = g.node(&e.key.target) else {
                    continue;
                };
                if !seen.insert(n.id.clone()) {
                    continue;
                }
                match n.kind {
                    EntityKind::Container => found.push(n),
                    EntityKind::ComposeService => next.push(n.id.clone()),
                    _ => {}
                }
            }
        }
        frontier = next;
    }
    found
}

fn running(n: &Node) -> bool {
    n.text("state") == Some("running")
}

/// The running containers of `id`: how many there are of all its containers.
pub fn replicas(g: &SystemGraph, id: &EntityId) -> (usize, usize) {
    let all = containers(g, id);
    (all.iter().filter(|c| running(c)).count(), all.len())
}

/// The sum of `key` over the running containers of `id`; `None` when none runs.
pub fn total(g: &SystemGraph, id: &EntityId, key: &str) -> Option<Metric> {
    sum(containers(g, id)
        .iter()
        .filter(|c| running(c))
        .map(|c| c.metric(key)))
}

/// Network traffic `key` of the running containers of `id`, each network
/// namespace counted once.
pub fn network_total(g: &SystemGraph, id: &EntityId, key: &str) -> Option<Metric> {
    let mut namespaces = BTreeSet::new();
    let mut parts = Vec::new();
    for c in containers(g, id).iter().filter(|c| running(c)) {
        let ns = g
            .outgoing(&c.id)
            .find(|e| {
                e.key.kind == EdgeKind::MemberOf
                    && e.key.target.kind() == Some(EntityKind::NetNamespace)
            })
            .map(|e| e.key.target.clone());
        match ns {
            Some(ns) if !namespaces.insert(ns.clone()) => {}
            Some(ns) => parts.push(g.node(&ns).and_then(|n| n.metric(key))),
            None => parts.push(None),
        }
    }
    sum(parts.into_iter())
}

fn sum<'m>(parts: impl Iterator<Item = Option<&'m Metric>>) -> Option<Metric> {
    let mut total = 0.0;
    let mut estimated = false;
    let mut any = false;
    for part in parts {
        any = true;
        match part.copied() {
            Some(Metric::Valid(v)) => total += v.as_f64(),
            Some(Metric::Estimated(v)) => {
                total += v.as_f64();
                estimated = true;
            }
            Some(Metric::Unavailable(why)) => return Some(Metric::unavailable(why)),
            None => return Some(Metric::unavailable(Unavailable::NotCollected)),
        }
    }
    let total = Value::F64(total);
    any.then_some(if estimated {
        Metric::Estimated(total)
    } else {
        Metric::Valid(total)
    })
}

/// Whether `kind`'s metrics are derived from its containers rather than observed.
pub fn is_derived(kind: EntityKind) -> bool {
    matches!(
        kind,
        EntityKind::ComposeProject | EntityKind::ComposeService
    )
}

/// `key` of `n`: as observed, or for a Compose service or project, its total.
pub fn metric(g: &SystemGraph, n: &Node, key: &str) -> Option<Metric> {
    match n.kind {
        k if !is_derived(k) => n.metric(key).copied(),
        _ if key.starts_with("network_") => network_total(g, &n.id, key),
        _ => total(g, &n.id, key),
    }
}

/// [`metric`] as a number, when it has one.
pub fn value(g: &SystemGraph, n: &Node, key: &str) -> Option<f64> {
    metric(g, n, key).and_then(|m| m.as_f64())
}

/// The worst health among the containers of `id` that report one:
/// unhealthy, then starting, then healthy.
pub fn health<'g>(g: &'g SystemGraph, id: &EntityId) -> Option<&'g str> {
    let rank = |h: &str| match h {
        "unhealthy" => 0,
        "starting" => 1,
        _ => 2,
    };
    containers(g, id)
        .into_iter()
        .filter_map(|c| c.text("health"))
        .min_by_key(|h| rank(h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{EdgeUpdate, GraphPatch, NodeUpdate};
    use crate::identity::{CollectorId, Evidence};
    use crate::time::Timestamp;

    fn graph(nodes: Vec<NodeUpdate>, edges: Vec<(EdgeKind, &EntityId, &EntityId)>) -> SystemGraph {
        let mut p = GraphPatch::new(CollectorId("t"), 1, Timestamp::ZERO);
        nodes.into_iter().for_each(|n| p.node(n));
        for (kind, from, to) in edges {
            p.edge(EdgeUpdate::new(
                kind,
                from.clone(),
                to.clone(),
                Evidence::RuntimeReported,
            ));
        }
        let mut g = SystemGraph::default();
        g.apply(p);
        g
    }

    fn id(kind: EntityKind, key: &str) -> EntityId {
        EntityId::new(kind, key)
    }

    fn container(key: &str, state: &str, cpu: Option<Metric>) -> NodeUpdate {
        let mut n = NodeUpdate::new(EntityKind::Container, id(EntityKind::Container, key))
            .attr("state", state);
        if let Some(m) = cpu {
            n.push_metric("cpu_usage_percent", m);
        }
        n
    }

    #[test]
    fn a_total_is_every_running_replicas_or_says_why_not() {
        let project = id(EntityKind::ComposeProject, "p");
        let web = id(EntityKind::ComposeService, "p/web");
        let db = id(EntityKind::ComposeService, "p/db");
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|k| id(EntityKind::Container, k));
        let nodes = |c_cpu: Option<Metric>| {
            vec![
                NodeUpdate::new(EntityKind::ComposeProject, project.clone()),
                NodeUpdate::new(EntityKind::ComposeService, web.clone()),
                NodeUpdate::new(EntityKind::ComposeService, db.clone()),
                container("a", "running", Some(Metric::f64(10.0))),
                container("b", "running", Some(Metric::f64(5.0))),
                container("c", "running", c_cpu),
                // Stopped: uses nothing, counted among the replicas only.
                container("d", "exited", None),
            ]
        };
        let edges = vec![
            (EdgeKind::Contains, &project, &web),
            (EdgeKind::Contains, &project, &db),
            (EdgeKind::Contains, &web, &a),
            (EdgeKind::Contains, &web, &b),
            (EdgeKind::Contains, &web, &d),
            (EdgeKind::Contains, &db, &c),
        ];
        let g = graph(nodes(Some(Metric::f64(1.0))), edges.clone());
        assert_eq!(
            total(&g, &web, "cpu_usage_percent"),
            Some(Metric::f64(15.0))
        );
        assert_eq!(
            total(&g, &project, "cpu_usage_percent"),
            Some(Metric::f64(16.0))
        );
        assert_eq!(replicas(&g, &web), (2, 3));
        assert_eq!(replicas(&g, &project), (3, 4));
        // One replica without the value: the total is not the service's.
        let g = graph(
            nodes(Some(Metric::unavailable(Unavailable::Pending))),
            edges.clone(),
        );
        assert_eq!(
            total(&g, &db, "cpu_usage_percent"),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        assert_eq!(
            total(&g, &project, "cpu_usage_percent"),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        let g = graph(nodes(None), edges.clone());
        assert_eq!(
            total(&g, &db, "cpu_usage_percent"),
            Some(Metric::unavailable(Unavailable::NotCollected))
        );
        // An estimate in the sum makes the sum an estimate.
        let g = graph(nodes(Some(Metric::Estimated(Value::F64(1.0)))), edges);
        assert_eq!(
            total(&g, &project, "cpu_usage_percent"),
            Some(Metric::Estimated(Value::F64(16.0)))
        );
        // Nothing runs: no total at all.
        let g = graph(
            vec![
                container("d", "exited", None),
                NodeUpdate::new(EntityKind::ComposeService, web.clone()),
            ],
            vec![(EdgeKind::Contains, &web, &d)],
        );
        assert_eq!(total(&g, &web, "cpu_usage_percent"), None);
    }

    #[test]
    fn traffic_counts_each_namespace_once_and_health_is_the_worst() {
        let svc = id(EntityKind::ComposeService, "p/web");
        let [a, b, c] = ["a", "b", "c"].map(|k| id(EntityKind::Container, k));
        let [shared, own] = ["1", "2"].map(|k| id(EntityKind::NetNamespace, k));
        let rx = |v| {
            NodeUpdate::new(
                EntityKind::NetNamespace,
                if v == 100.0 {
                    shared.clone()
                } else {
                    own.clone()
                },
            )
            .metric("network_rx_bytes_per_second", Metric::f64(v))
        };
        let g = graph(
            vec![
                NodeUpdate::new(EntityKind::ComposeService, svc.clone()),
                container("a", "running", None).attr("health", "healthy"),
                container("b", "running", None).attr("health", "starting"),
                container("c", "running", None),
                rx(100.0),
                rx(7.0),
            ],
            vec![
                (EdgeKind::Contains, &svc, &a),
                (EdgeKind::Contains, &svc, &b),
                (EdgeKind::Contains, &svc, &c),
                (EdgeKind::MemberOf, &a, &shared),
                (EdgeKind::MemberOf, &b, &shared),
                (EdgeKind::MemberOf, &c, &own),
            ],
        );
        assert_eq!(
            network_total(&g, &svc, "network_rx_bytes_per_second"),
            Some(Metric::f64(107.0))
        );
        assert_eq!(health(&g, &svc), Some("starting"));
    }
}
