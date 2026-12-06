// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What collectors hand the graph: node and edge observations, the scopes a
//! patch observed exhaustively, and timestamped events.

use crate::identity::{CollectorId, EdgeKey, EdgeKind, EntityId, EntityKind, Evidence};
use crate::metric::{Attr, Metric};
use crate::text::sanitize;
use crate::time::Timestamp;

/// A node observation.
#[derive(Debug, Clone)]
pub struct NodeUpdate {
    pub id: EntityId,
    pub kind: EntityKind,
    pub attrs: Vec<(&'static str, Attr)>,
    pub metrics: Vec<(&'static str, Metric)>,
    /// When false the update only augments an entity another collector
    /// owns; it is dropped if the entity does not exist (yet).
    pub create: bool,
    /// When true the update lists every field its collector knows about the
    /// entity: what that collector reported before and omits now no longer
    /// applies and is removed (a stopped container's health). Updates of the
    /// same entity within one patch add up.
    pub authoritative: bool,
}

impl NodeUpdate {
    pub fn new(kind: EntityKind, id: EntityId) -> Self {
        NodeUpdate {
            id,
            kind,
            attrs: Vec::new(),
            metrics: Vec::new(),
            create: true,
            authoritative: false,
        }
    }

    /// An update that adds metrics/attributes to an existing entity without
    /// ever creating it (e.g. network rates for a process).
    pub fn augment(kind: EntityKind, id: EntityId) -> Self {
        NodeUpdate {
            create: false,
            ..NodeUpdate::new(kind, id)
        }
    }

    /// Marks the update as listing every field its collector knows (see
    /// [`NodeUpdate::authoritative`](NodeUpdate#structfield.authoritative)).
    pub fn authoritative(mut self) -> Self {
        self.authoritative = true;
        self
    }

    pub fn attr(mut self, key: &'static str, value: impl Into<Attr>) -> Self {
        self.attrs.push((key, value.into()));
        self
    }

    /// Sets a text attribute after neutralising control characters.
    pub fn text(self, key: &'static str, value: &str) -> Self {
        let clean = sanitize(value).into_owned();
        self.attr(key, clean)
    }

    pub fn metric(mut self, key: &'static str, value: Metric) -> Self {
        self.metrics.push((key, value));
        self
    }

    pub fn push_metric(&mut self, key: &'static str, value: Metric) {
        self.metrics.push((key, value));
    }

    pub fn push_attr(&mut self, key: &'static str, value: impl Into<Attr>) {
        self.attrs.push((key, value.into()));
    }

    /// [`NodeUpdate::text`] on an update held by reference.
    pub fn push_text(&mut self, key: &'static str, value: &str) {
        self.push_attr(key, sanitize(value).into_owned());
    }
}

/// An edge observation.
#[derive(Debug, Clone)]
pub struct EdgeUpdate {
    pub key: EdgeKey,
    pub evidence: Evidence,
    pub attrs: Vec<(&'static str, Attr)>,
    pub metrics: Vec<(&'static str, Metric)>,
}

impl EdgeUpdate {
    pub fn new(kind: EdgeKind, source: EntityId, target: EntityId, evidence: Evidence) -> Self {
        EdgeUpdate {
            key: EdgeKey {
                kind,
                source,
                target,
            },
            evidence,
            attrs: Vec::new(),
            metrics: Vec::new(),
        }
    }

    pub fn attr(mut self, key: &'static str, value: impl Into<Attr>) -> Self {
        self.attrs.push((key, value.into()));
        self
    }

    pub fn metric(mut self, key: &'static str, value: Metric) -> Self {
        self.metrics.push((key, value));
        self
    }
}

/// What a patch observed exhaustively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Nodes(EntityKind),
    Edges(EdgeKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventCategory {
    Security,
    Oom,
    Process,
    Device,
    Collector,
    Kernel,
    /// Containers, images, networks and volumes, as their runtime reports them.
    Workload,
    /// Errors the hardware reported: machine checks, PCIe (AER) and memory
    /// (EDAC) errors.
    Hardware,
}

impl EventCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            EventCategory::Security => "security",
            EventCategory::Oom => "oom",
            EventCategory::Process => "process",
            EventCategory::Device => "device",
            EventCategory::Collector => "collector",
            EventCategory::Kernel => "kernel",
            EventCategory::Workload => "workload",
            EventCategory::Hardware => "hardware",
        }
    }
}

/// A timestamped occurrence (denial, OOM kill, collector failure, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryEvent {
    pub at: Timestamp,
    /// Seconds since the Unix epoch, when the source provides wall time.
    pub wall_time: Option<f64>,
    pub severity: Severity,
    pub category: EventCategory,
    pub source: CollectorId,
    pub message: String,
    pub subjects: Vec<EntityId>,
}

impl TelemetryEvent {
    pub fn new(
        at: Timestamp,
        severity: Severity,
        category: EventCategory,
        source: CollectorId,
        message: &str,
    ) -> Self {
        TelemetryEvent {
            at,
            wall_time: None,
            severity,
            category,
            source,
            message: sanitize(message).into_owned(),
            subjects: Vec::new(),
        }
    }
}

/// A collector's observations at one point in time.
#[derive(Debug, Clone)]
pub struct GraphPatch {
    pub source: CollectorId,
    pub sequence: u64,
    pub observed_at: Timestamp,
    pub complete: Vec<Scope>,
    pub nodes: Vec<NodeUpdate>,
    pub edges: Vec<EdgeUpdate>,
    pub events: Vec<TelemetryEvent>,
}

impl GraphPatch {
    pub fn new(source: CollectorId, sequence: u64, observed_at: Timestamp) -> Self {
        GraphPatch {
            source,
            sequence,
            observed_at,
            complete: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            events: Vec::new(),
        }
    }

    pub fn complete(mut self, scope: Scope) -> Self {
        self.complete.push(scope);
        self
    }

    pub fn node(&mut self, n: NodeUpdate) {
        self.nodes.push(n);
    }

    pub fn edge(&mut self, e: EdgeUpdate) {
        self.edges.push(e);
    }
}
