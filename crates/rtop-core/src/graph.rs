// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The unified system telemetry graph and its patch reconciliation rules.
//!
//! # Ownership and reconciliation
//!
//! Only the graph owner calls [`SystemGraph::apply`]. Collectors describe
//! what they observed in a [`GraphPatch`]:
//!
//! * Every node, edge, attribute and metric remembers which collector
//!   asserted it (its *contributors*). A collector can only ever retract its
//!   own contributions; it cannot delete another collector's observations.
//! * A patch lists the [`Scope`]s it observed *exhaustively*. For those
//!   scopes, anything the collector asserted earlier but not in this patch is
//!   retracted. A partial scan simply omits the scope and deletes nothing.
//! * An entity disappears when its last contributor retracts it; its
//!   incident edges go with it.
//! * Patches carry a per-collector sequence number; an older or duplicate
//!   patch is rejected, so a slow worker can never overwrite newer data.
//! * Edges may reference entities that are not (yet) in the graph — a
//!   socket can be seen before its owning process. They are kept and
//!   reported as unresolved until the endpoint appears.
//!
//! Because collectors publish full observations of their scopes, a newer
//! patch supersedes an older unconsumed one completely. The runtime relies on
//! this to keep only the latest patch per collector under backpressure.
//!
//! Storage uses ordered maps keyed by stable ids rather than a slot arena:
//! ids embed collision-free kernel identities (PID + start time, ...), so
//! there are no recycled slots to guard against, iteration order is
//! deterministic for exports, and all nodes of one kind form a contiguous
//! key range.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;
use std::time::Duration;

use crate::identity::{CollectorId, EdgeKey, EdgeKind, EntityId, EntityKind, Evidence};
use crate::metric::{Attr, Metric, Unavailable};
use crate::text::sanitize;
use crate::time::Timestamp;

#[derive(Debug, Clone, PartialEq)]
pub struct MetricEntry {
    pub metric: Metric,
    pub source: CollectorId,
    pub observed_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttrEntry {
    pub value: Attr,
    pub source: CollectorId,
}

type Attrs = BTreeMap<&'static str, AttrEntry>;
type Metrics = BTreeMap<&'static str, MetricEntry>;

fn attr_of<'a>(attrs: &'a Attrs, key: &str) -> Option<&'a Attr> {
    attrs.get(key).map(|e| &e.value)
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: EntityId,
    pub kind: EntityKind,
    pub attrs: Attrs,
    pub metrics: Metrics,
    pub first_seen: Timestamp,
    pub last_seen: Timestamp,
    contributors: BTreeMap<CollectorId, u64>,
}

impl Node {
    pub fn attr(&self, key: &str) -> Option<&Attr> {
        attr_of(&self.attrs, key)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.attr(key).and_then(Attr::as_text)
    }

    /// `None` means no collector reported the metric at all, which is itself
    /// a form of unavailability (see [`Node::metric_or_missing`]).
    pub fn metric(&self, key: &str) -> Option<&Metric> {
        self.metrics.get(key).map(|e| &e.metric)
    }

    pub fn metric_or_missing(&self, key: &str) -> Metric {
        self.metric(key)
            .copied()
            .unwrap_or(Metric::Unavailable(Unavailable::NotCollected))
    }

    pub fn f64(&self, key: &str) -> Option<f64> {
        self.metric(key).and_then(Metric::as_f64)
    }

    pub fn contributors(&self) -> impl Iterator<Item = CollectorId> + '_ {
        self.contributors.keys().copied()
    }

    /// Display name: `name` attribute, falling back to the id key.
    pub fn label(&self) -> &str {
        self.text("name").unwrap_or_else(|| self.id.key())
    }
}

#[derive(Debug, Clone)]
pub struct Edge {
    pub key: EdgeKey,
    pub evidence: Evidence,
    pub attrs: Attrs,
    pub metrics: Metrics,
    pub first_seen: Timestamp,
    pub last_seen: Timestamp,
    contributors: BTreeMap<CollectorId, u64>,
}

impl Edge {
    pub fn attr(&self, key: &str) -> Option<&Attr> {
        attr_of(&self.attrs, key)
    }

    pub fn metric(&self, key: &str) -> Option<&Metric> {
        self.metrics.get(key).map(|e| &e.metric)
    }
}

/// What nodes and edges share: attributes and metrics, each from the
/// collector that observed it, and the collectors contributing.
trait Observed {
    fn parts(&mut self) -> (&mut Attrs, &mut Metrics, &mut BTreeMap<CollectorId, u64>);
    fn last_seen(&mut self) -> &mut Timestamp;

    /// Records what `src` observed in its patch `seq` at `at`.
    fn observe(
        &mut self,
        (src, seq, at): (CollectorId, u64, Timestamp),
        attrs: Vec<(&'static str, Attr)>,
        metrics: Vec<(&'static str, Metric)>,
    ) {
        let last = self.last_seen();
        *last = (*last).max(at);
        let (a, m, contributors) = self.parts();
        contributors.insert(src, seq);
        a.extend(
            attrs
                .into_iter()
                .map(|(k, value)| (k, AttrEntry { value, source: src })),
        );
        m.extend(metrics.into_iter().map(|(k, metric)| {
            let entry = MetricEntry {
                metric,
                source: src,
                observed_at: at,
            };
            (k, entry)
        }));
    }

    /// Withdraws everything `src` contributed; whether nobody contributes
    /// any more.
    fn withdraw(&mut self, src: CollectorId) -> bool {
        let (a, m, contributors) = self.parts();
        contributors.remove(&src);
        m.retain(|_, e| e.source != src);
        a.retain(|_, e| e.source != src);
        contributors.is_empty()
    }
}

impl Observed for Node {
    fn parts(&mut self) -> (&mut Attrs, &mut Metrics, &mut BTreeMap<CollectorId, u64>) {
        (&mut self.attrs, &mut self.metrics, &mut self.contributors)
    }
    fn last_seen(&mut self) -> &mut Timestamp {
        &mut self.last_seen
    }
}

impl Observed for Edge {
    fn parts(&mut self) -> (&mut Attrs, &mut Metrics, &mut BTreeMap<CollectorId, u64>) {
        (&mut self.attrs, &mut self.metrics, &mut self.contributors)
    }
    fn last_seen(&mut self) -> &mut Timestamp {
        &mut self.last_seen
    }
}

/// Whether `src` contributed, other than in its patch `keep`.
fn contributed(
    contributors: &BTreeMap<CollectorId, u64>,
    src: CollectorId,
    keep: Option<u64>,
) -> bool {
    contributors.get(&src).is_some_and(|s| Some(*s) != keep)
}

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
}

impl NodeUpdate {
    pub fn new(kind: EntityKind, id: EntityId) -> Self {
        NodeUpdate {
            id,
            kind,
            attrs: Vec::new(),
            metrics: Vec::new(),
            create: true,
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

/// What one node update did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admitted {
    Added,
    Updated,
    /// An update of a node that does not exist and was not to be created.
    Ignored,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied {
        added: usize,
        removed: usize,
        rejected: usize,
    },
    /// Sequence not newer than the last applied patch from this collector.
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CollectorState {
    /// Discovered but no sample completed yet.
    Pending,
    Available,
    /// Some sources failed; partial data.
    Degraded,
    /// Sample overdue; last data kept and marked stale.
    Stale,
    /// Worker has not returned for longer than its timeout.
    Blocked,
    /// Not usable on this system (unsupported, permission denied).
    Unavailable,
    /// Switched off (e.g. emergency mode).
    Disabled,
}

impl CollectorState {
    pub fn as_str(self) -> &'static str {
        match self {
            CollectorState::Pending => "pending",
            CollectorState::Available => "available",
            CollectorState::Degraded => "degraded",
            CollectorState::Stale => "stale",
            CollectorState::Blocked => "blocked",
            CollectorState::Unavailable => "unavailable",
            CollectorState::Disabled => "disabled",
        }
    }

    /// Whether data from a collector in this state should be shown as stale.
    pub fn is_stale(self) -> bool {
        matches!(
            self,
            CollectorState::Stale | CollectorState::Blocked | CollectorState::Disabled
        )
    }
}

/// Health of one collector, maintained by the runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectorStatus {
    pub state: CollectorState,
    pub reason: Option<Unavailable>,
    pub detail: Option<String>,
    pub last_duration: Option<Duration>,
    pub last_success: Option<Timestamp>,
    pub interval: Duration,
    pub samples: u64,
    pub failures: u64,
    pub missed_deadlines: u64,
}

impl CollectorStatus {
    pub fn pending(interval: Duration) -> Self {
        CollectorStatus {
            state: CollectorState::Pending,
            reason: None,
            detail: None,
            last_duration: None,
            last_success: None,
            interval,
            samples: 0,
            failures: 0,
            missed_deadlines: 0,
        }
    }
}

/// Limits that keep the graph bounded however large the system is.
#[derive(Debug, Clone, Copy)]
pub struct GraphLimits {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_events: usize,
}

impl Default for GraphLimits {
    fn default() -> Self {
        GraphLimits {
            max_nodes: 500_000,
            max_edges: 2_000_000,
            max_events: 1024,
        }
    }
}

type AdjKey = (EntityId, EdgeKind, EntityId);

/// The live model of the observable system.
#[derive(Debug)]
pub struct SystemGraph {
    generation: u64,
    observed_at: Timestamp,
    nodes: BTreeMap<EntityId, Node>,
    edges: BTreeMap<EdgeKey, Edge>,
    outgoing: BTreeSet<AdjKey>,
    incoming: BTreeSet<AdjKey>,
    events: VecDeque<TelemetryEvent>,
    events_dropped: u64,
    collectors: BTreeMap<CollectorId, CollectorStatus>,
    last_sequence: HashMap<CollectorId, u64>,
    limits: GraphLimits,
    rejected_total: u64,
}

impl Default for SystemGraph {
    fn default() -> Self {
        Self::new(GraphLimits::default())
    }
}

impl SystemGraph {
    pub fn new(limits: GraphLimits) -> Self {
        SystemGraph {
            generation: 0,
            observed_at: Timestamp::ZERO,
            nodes: BTreeMap::new(),
            edges: BTreeMap::new(),
            outgoing: BTreeSet::new(),
            incoming: BTreeSet::new(),
            events: VecDeque::new(),
            events_dropped: 0,
            collectors: BTreeMap::new(),
            last_sequence: HashMap::new(),
            limits,
            rejected_total: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn observed_at(&self) -> Timestamp {
        self.observed_at
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Updates that were refused (kind mismatch or size limits).
    pub fn rejected_total(&self) -> u64 {
        self.rejected_total
    }

    pub fn events_dropped(&self) -> u64 {
        self.events_dropped
    }

    pub fn apply(&mut self, patch: GraphPatch) -> ApplyOutcome {
        let src = patch.source;
        let seq = patch.sequence;
        if self
            .last_sequence
            .get(&src)
            .is_some_and(|last| seq <= *last)
        {
            return ApplyOutcome::Stale;
        }
        self.last_sequence.insert(src, seq);
        let at = patch.observed_at;
        let (mut added, mut removed, mut rejected) = (0, 0, 0);
        let stamp = (src, seq, at);
        for upd in patch.nodes {
            match self.put_node(upd, stamp) {
                Admitted::Added => added += 1,
                Admitted::Rejected => rejected += 1,
                Admitted::Updated | Admitted::Ignored => {}
            }
        }
        for upd in patch.edges {
            rejected += usize::from(!self.put_edge(upd, stamp));
        }

        for scope in &patch.complete {
            removed += match *scope {
                Scope::Nodes(kind) => self.retract_nodes(src, Some(kind), Some(seq)),
                Scope::Edges(kind) => self.retract_edges(src, Some(kind), Some(seq)),
            };
        }

        for ev in patch.events {
            self.push_event(ev);
        }

        self.rejected_total += rejected as u64;
        self.generation += 1;
        self.observed_at = self.observed_at.max(at);
        ApplyOutcome::Applied {
            added,
            removed,
            rejected,
        }
    }

    /// Adds or updates the node of `upd`. A node is created only when the
    /// update asks for it and the graph has room; an id of another kind is
    /// rejected.
    fn put_node(&mut self, upd: NodeUpdate, stamp: (CollectorId, u64, Timestamp)) -> Admitted {
        let at = stamp.2;
        if upd.id.kind() != Some(upd.kind) {
            return Admitted::Rejected;
        }
        let admitted = match self.nodes.contains_key(&upd.id) {
            true => Admitted::Updated,
            false if !upd.create => return Admitted::Ignored,
            false if self.nodes.len() >= self.limits.max_nodes => return Admitted::Rejected,
            false => Admitted::Added,
        };
        let node = self.nodes.entry(upd.id.clone()).or_insert_with(|| Node {
            id: upd.id.clone(),
            kind: upd.kind,
            attrs: BTreeMap::new(),
            metrics: BTreeMap::new(),
            first_seen: at,
            last_seen: at,
            contributors: BTreeMap::new(),
        });
        node.observe(stamp, upd.attrs, upd.metrics);
        admitted
    }

    /// Adds or updates the edge of `upd`, indexing a new one both ways;
    /// `false` when the graph has no room for a new edge.
    fn put_edge(&mut self, upd: EdgeUpdate, stamp: (CollectorId, u64, Timestamp)) -> bool {
        let at = stamp.2;
        let k = &upd.key;
        if !self.edges.contains_key(k) {
            if self.edges.len() >= self.limits.max_edges {
                return false;
            }
            self.outgoing
                .insert((k.source.clone(), k.kind, k.target.clone()));
            self.incoming
                .insert((k.target.clone(), k.kind, k.source.clone()));
        }
        let edge = self.edges.entry(upd.key.clone()).or_insert_with(|| Edge {
            key: upd.key.clone(),
            evidence: upd.evidence,
            attrs: BTreeMap::new(),
            metrics: BTreeMap::new(),
            first_seen: at,
            last_seen: at,
            contributors: BTreeMap::new(),
        });
        // Strongest evidence wins; enum order lists strongest first.
        edge.evidence = edge.evidence.min(upd.evidence);
        edge.observe(stamp, upd.attrs, upd.metrics);
        true
    }

    /// Removes every contribution of `src` (e.g. a permanently failed
    /// provider). Returns how many entities and edges disappeared.
    pub fn retire_collector(&mut self, src: CollectorId) -> usize {
        let n = self.retract_nodes(src, None, None) + self.retract_edges(src, None, None);
        self.generation += 1;
        n
    }

    /// Withdraws `src` from the nodes (of `kind`, or all) it contributed to
    /// other than in its patch `keep`; removes those nobody contributes to.
    fn retract_nodes(
        &mut self,
        src: CollectorId,
        kind: Option<EntityKind>,
        keep: Option<u64>,
    ) -> usize {
        let prefix = kind.map(EntityId::kind_prefix).unwrap_or_default();
        let candidates: Vec<EntityId> = self
            .nodes
            .range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
            .take_while(|(id, _)| id.as_str().starts_with(&prefix))
            .filter(|(_, n)| contributed(&n.contributors, src, keep))
            .map(|(id, _)| id.clone())
            .collect();
        let mut removed = 0;
        for id in candidates {
            if self.nodes.get_mut(&id).is_some_and(|n| n.withdraw(src)) {
                self.remove_node(&id);
                removed += 1;
            }
        }
        removed
    }

    /// As [`Self::retract_nodes`], for edges.
    fn retract_edges(
        &mut self,
        src: CollectorId,
        kind: Option<EdgeKind>,
        keep: Option<u64>,
    ) -> usize {
        let from = kind.map(|kind| EdgeKey {
            kind,
            source: EntityId::min(),
            target: EntityId::min(),
        });
        let edges = match &from {
            Some(lo) => self.edges.range(lo..),
            None => self.edges.range(..),
        };
        let candidates: Vec<EdgeKey> = edges
            .take_while(|(key, _)| kind.is_none_or(|k| key.kind == k))
            .filter(|(_, e)| contributed(&e.contributors, src, keep))
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = 0;
        for key in candidates {
            if self.edges.get_mut(&key).is_some_and(|e| e.withdraw(src)) {
                self.remove_edge(&key);
                removed += 1;
            }
        }
        removed
    }

    fn remove_node(&mut self, id: &EntityId) {
        self.nodes.remove(id);
        let incident: Vec<EdgeKey> = self
            .outgoing_keys(id)
            .chain(self.incoming_keys(id))
            .collect();
        for key in incident {
            self.remove_edge(&key);
        }
    }

    fn remove_edge(&mut self, key: &EdgeKey) {
        if self.edges.remove(key).is_some() {
            self.outgoing
                .remove(&(key.source.clone(), key.kind, key.target.clone()));
            self.incoming
                .remove(&(key.target.clone(), key.kind, key.source.clone()));
        }
    }

    fn adj_range<'a>(
        set: &'a BTreeSet<AdjKey>,
        id: &'a EntityId,
    ) -> impl Iterator<Item = &'a AdjKey> + 'a {
        let lo = (id.clone(), EdgeKind::ALL[0], EntityId::min());
        set.range(lo..).take_while(move |(a, _, _)| a == id)
    }

    fn outgoing_keys<'a>(&'a self, id: &'a EntityId) -> impl Iterator<Item = EdgeKey> + 'a {
        Self::adj_range(&self.outgoing, id).map(|(s, k, t)| EdgeKey {
            kind: *k,
            source: s.clone(),
            target: t.clone(),
        })
    }

    fn incoming_keys<'a>(&'a self, id: &'a EntityId) -> impl Iterator<Item = EdgeKey> + 'a {
        Self::adj_range(&self.incoming, id).map(|(t, k, s)| EdgeKey {
            kind: *k,
            source: s.clone(),
            target: t.clone(),
        })
    }

    fn push_event(&mut self, ev: TelemetryEvent) {
        if self.limits.max_events == 0 {
            self.events_dropped += 1;
            return;
        }
        if self.events.len() >= self.limits.max_events {
            self.events.pop_front();
            self.events_dropped += 1;
        }
        self.events.push_back(ev);
    }

    // ----- queries -------------------------------------------------------

    pub fn node(&self, id: &EntityId) -> Option<&Node> {
        self.nodes.get(id)
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// All nodes of one kind, in id order.
    pub fn nodes_of(&self, kind: EntityKind) -> impl Iterator<Item = &Node> {
        let prefix = EntityId::kind_prefix(kind);
        let start = prefix.clone();
        self.nodes
            .range::<str, _>((Bound::Included(start.as_str()), Bound::Unbounded))
            .take_while(move |(id, _)| id.as_str().starts_with(&prefix))
            .map(|(_, n)| n)
    }

    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.values()
    }

    pub fn edges_of(&self, kind: EdgeKind) -> impl Iterator<Item = &Edge> {
        let lo = EdgeKey {
            kind,
            source: EntityId::min(),
            target: EntityId::min(),
        };
        self.edges
            .range(lo..)
            .take_while(move |(k, _)| k.kind == kind)
            .map(|(_, e)| e)
    }

    pub fn edge(&self, key: &EdgeKey) -> Option<&Edge> {
        self.edges.get(key)
    }

    /// Edges leaving `id`.
    pub fn outgoing<'a>(&'a self, id: &'a EntityId) -> impl Iterator<Item = &'a Edge> + 'a {
        self.outgoing_keys(id)
            .filter_map(move |k| self.edges.get(&k))
    }

    /// Edges arriving at `id`.
    pub fn incoming<'a>(&'a self, id: &'a EntityId) -> impl Iterator<Item = &'a Edge> + 'a {
        self.incoming_keys(id)
            .filter_map(move |k| self.edges.get(&k))
    }

    /// Whether both endpoints of an edge are present.
    pub fn is_resolved(&self, edge: &Edge) -> bool {
        self.nodes.contains_key(&edge.key.source) && self.nodes.contains_key(&edge.key.target)
    }

    pub fn events(&self) -> impl DoubleEndedIterator<Item = &TelemetryEvent> + ExactSizeIterator {
        self.events.iter()
    }

    pub fn set_collector_status(&mut self, id: CollectorId, status: CollectorStatus) {
        if self.collectors.get(&id) != Some(&status) {
            self.collectors.insert(id, status);
            self.generation += 1;
        }
    }

    pub fn collector_status(&self, id: CollectorId) -> Option<&CollectorStatus> {
        self.collectors.get(&id)
    }

    pub fn collectors(&self) -> impl Iterator<Item = (&CollectorId, &CollectorStatus)> {
        self.collectors.iter()
    }

    /// Whether the data `source` contributed should be shown as stale.
    pub fn is_stale(&self, source: CollectorId) -> bool {
        self.collectors
            .get(&source)
            .is_some_and(|s| s.state.is_stale())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn text_attributes_never_carry_terminal_escapes() {
        let mut n = NodeUpdate::new(EntityKind::Host, EntityId::host()).text("a", "x\x1b[2Jy");
        n.push_text("b", "x\x1b[2Jy");
        assert_eq!(
            n.attrs,
            [
                ("a", Attr::from("x\\x1b[2Jy")),
                ("b", Attr::from("x\\x1b[2Jy"))
            ]
        );
    }

    #[test]
    fn nodes_and_edges_remember_when_they_were_first_and_last_seen() {
        let mut g = SystemGraph::default();
        let host = EntityId::host();
        let cpu = EntityId::new(EntityKind::LogicalCpu, "0");
        for (seq, ms) in [(1, 1_000), (2, 5_000), (3, 3_000)] {
            let mut p = GraphPatch::new(CollectorId("c"), seq, Timestamp::from_millis(ms));
            p.node(NodeUpdate::new(EntityKind::Host, host.clone()));
            p.node(NodeUpdate::new(EntityKind::LogicalCpu, cpu.clone()));
            p.edge(EdgeUpdate::new(
                EdgeKind::Contains,
                host.clone(),
                cpu.clone(),
                Evidence::KernelConfirmed,
            ));
            g.apply(p);
        }
        let n = g.node(&host).unwrap();
        // An older observation never moves last_seen back.
        assert_eq!(
            (n.first_seen, n.last_seen),
            (Timestamp::from_millis(1_000), Timestamp::from_millis(5_000))
        );
        let e = g.edges().next().unwrap();
        assert_eq!(
            (e.first_seen, e.last_seen),
            (Timestamp::from_millis(1_000), Timestamp::from_millis(5_000))
        );
    }

    const PROC: CollectorId = CollectorId("processes");
    const SOCK: CollectorId = CollectorId("sockets");

    fn pid(n: u32) -> EntityId {
        EntityId::new(EntityKind::Process, format_args!("{n}:1"))
    }

    fn sock(n: u32) -> EntityId {
        EntityId::new(EntityKind::Socket, format_args!("net1:{n}"))
    }

    fn procs(seq: u64, pids: &[u32]) -> GraphPatch {
        let mut p =
            GraphPatch::new(PROC, seq, Timestamp(seq)).complete(Scope::Nodes(EntityKind::Process));
        for &n in pids {
            p.node(NodeUpdate::new(EntityKind::Process, pid(n)).metric("cpu", Metric::f64(1.0)));
        }
        p
    }

    #[test]
    fn complete_scope_removes_unseen_entities_and_their_edges() {
        let mut g = SystemGraph::default();
        g.apply(procs(1, &[1, 2]));
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.edge(EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(2),
            sock(9),
            Evidence::KernelConfirmed,
        ));
        g.apply(s);
        assert_eq!(g.edge_count(), 1);
        g.apply(procs(2, &[1]));
        assert!(g.node(&pid(2)).is_none());
        assert_eq!(
            g.edge_count(),
            0,
            "obsolete relationship removed with its process"
        );
    }

    #[test]
    fn partial_scan_does_not_delete() {
        let mut g = SystemGraph::default();
        g.apply(procs(1, &[1, 2]));
        let mut p = GraphPatch::new(PROC, 2, Timestamp(2));
        p.node(NodeUpdate::new(EntityKind::Process, pid(1)));
        g.apply(p);
        assert!(g.node(&pid(2)).is_some());
    }

    #[test]
    fn old_and_duplicate_patches_are_rejected() {
        let mut g = SystemGraph::default();
        g.apply(procs(5, &[1]));
        assert_eq!(g.apply(procs(5, &[1, 2])), ApplyOutcome::Stale);
        assert_eq!(g.apply(procs(4, &[])), ApplyOutcome::Stale);
        assert!(g.node(&pid(1)).is_some());
        assert!(g.node(&pid(2)).is_none());
    }

    #[test]
    fn collector_cannot_remove_other_collectors_observations() {
        let mut g = SystemGraph::default();
        g.apply(procs(1, &[1]));
        let mut s =
            GraphPatch::new(SOCK, 1, Timestamp(1)).complete(Scope::Nodes(EntityKind::Process));
        s.node(NodeUpdate::new(EntityKind::Process, pid(1)).metric("sockets", Metric::u64(3)));
        g.apply(s);
        // sockets no longer reports pid 1: only its metric goes.
        g.apply(GraphPatch::new(SOCK, 2, Timestamp(2)).complete(Scope::Nodes(EntityKind::Process)));
        let n = g.node(&pid(1)).expect("still owned by processes");
        assert!(n.metric("sockets").is_none());
        assert!(n.metric("cpu").is_some());
    }

    #[test]
    fn socket_seen_before_process_is_unresolved_then_reconciled() {
        let mut g = SystemGraph::default();
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.node(NodeUpdate::new(EntityKind::Socket, sock(9)));
        s.edge(EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(7),
            sock(9),
            Evidence::KernelConfirmed,
        ));
        g.apply(s);
        let e = g.edges().next().unwrap().clone();
        assert!(!g.is_resolved(&e));
        g.apply(procs(1, &[7]));
        assert!(g.is_resolved(&e));
        assert_eq!(g.outgoing(&pid(7)).count(), 1);
        assert_eq!(g.incoming(&sock(9)).count(), 1);
    }

    #[test]
    fn augment_never_creates_entities() {
        let mut g = SystemGraph::default();
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.node(NodeUpdate::augment(EntityKind::Process, pid(1)).metric("rx", Metric::u64(1)));
        g.apply(s);
        assert!(g.node(&pid(1)).is_none());
        g.apply(procs(1, &[1]));
        let mut s = GraphPatch::new(SOCK, 2, Timestamp(2));
        s.node(NodeUpdate::augment(EntityKind::Process, pid(1)).metric("rx", Metric::u64(1)));
        g.apply(s);
        assert!(g.node(&pid(1)).unwrap().metric("rx").is_some());
    }

    #[test]
    fn shared_socket_has_multiple_owners() {
        let mut g = SystemGraph::default();
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.node(NodeUpdate::new(EntityKind::Socket, sock(9)));
        s.edge(EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(1),
            sock(9),
            Evidence::KernelConfirmed,
        ));
        s.edge(EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(2),
            sock(9),
            Evidence::KernelConfirmed,
        ));
        g.apply(s);
        assert_eq!(g.incoming(&sock(9)).count(), 2);
    }

    #[test]
    fn kind_mismatch_and_limits_are_rejected() {
        let mut g = SystemGraph::new(GraphLimits {
            max_nodes: 2,
            max_edges: 10,
            max_events: 2,
        });
        let mut p = GraphPatch::new(PROC, 1, Timestamp(1));
        p.node(NodeUpdate::new(EntityKind::Socket, pid(1)));
        for n in 0..5 {
            p.node(NodeUpdate::new(EntityKind::Process, pid(n)));
        }
        assert_eq!(
            g.apply(p),
            ApplyOutcome::Applied {
                added: 2,
                removed: 0,
                rejected: 4
            }
        );
    }

    #[test]
    fn event_ring_is_bounded() {
        let mut g = SystemGraph::new(GraphLimits {
            max_events: 3,
            ..Default::default()
        });
        let mut p = GraphPatch::new(PROC, 1, Timestamp(1));
        for i in 0..10 {
            p.events.push(TelemetryEvent::new(
                Timestamp(i),
                Severity::Info,
                EventCategory::Kernel,
                PROC,
                "x",
            ));
        }
        g.apply(p);
        assert_eq!(g.events().len(), 3);
        assert_eq!(g.events_dropped(), 7);
    }

    #[test]
    fn edge_limit_rejects_new_edges_but_updates_existing_ones() {
        let mut g = SystemGraph::new(GraphLimits {
            max_edges: 1,
            ..Default::default()
        });
        let edge = |owner: u32| {
            EdgeUpdate::new(
                EdgeKind::OwnsSocket,
                pid(owner),
                sock(9),
                Evidence::KernelConfirmed,
            )
        };
        let mut p = GraphPatch::new(SOCK, 1, Timestamp(1));
        p.edge(edge(1));
        p.edge(edge(2));
        assert_eq!(
            g.apply(p),
            ApplyOutcome::Applied {
                added: 0,
                removed: 0,
                rejected: 1
            }
        );
        assert_eq!(g.edge_count(), 1);
        // The edge already present is still refreshed at the limit.
        let mut p = GraphPatch::new(SOCK, 2, Timestamp(2));
        p.edge(edge(1));
        assert_eq!(
            g.apply(p),
            ApplyOutcome::Applied {
                added: 0,
                removed: 0,
                rejected: 0
            }
        );
        assert_eq!(g.edges().next().unwrap().last_seen, Timestamp(2));
    }

    #[test]
    fn zero_event_capacity_drops_every_event() {
        let mut g = SystemGraph::new(GraphLimits {
            max_events: 0,
            ..Default::default()
        });
        let mut p = GraphPatch::new(PROC, 1, Timestamp(1));
        for _ in 0..2 {
            p.events.push(TelemetryEvent::new(
                Timestamp(1),
                Severity::Info,
                EventCategory::Kernel,
                PROC,
                "x",
            ));
        }
        g.apply(p);
        assert_eq!(g.events().len(), 0);
        assert_eq!(g.events_dropped(), 2);
    }

    #[test]
    fn edge_is_resolved_only_when_both_endpoints_exist() {
        let mut g = SystemGraph::default();
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.node(NodeUpdate::new(EntityKind::Socket, sock(9)));
        s.edge(EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(7),
            sock(9),
            Evidence::KernelConfirmed,
        ));
        s.edge(EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(7),
            sock(8),
            Evidence::KernelConfirmed,
        ));
        g.apply(s);
        g.apply(procs(1, &[7]));
        let mut resolved: Vec<bool> = g.edges().map(|e| g.is_resolved(e)).collect();
        resolved.sort();
        // pid 7 exists; sock 9 exists, sock 8 does not.
        assert_eq!(resolved, vec![false, true]);
        // Source missing, target present.
        g.apply(procs(2, &[]));
        assert!(g.edges().all(|e| !g.is_resolved(e)));
    }

    #[test]
    fn unchanged_collector_status_does_not_advance_the_generation() {
        let mut g = SystemGraph::default();
        let status = CollectorStatus::pending(Duration::from_secs(1));
        g.set_collector_status(PROC, status.clone());
        let generation = g.generation();
        g.set_collector_status(PROC, status.clone());
        assert_eq!(g.generation(), generation);
        let mut changed = status;
        changed.samples = 1;
        g.set_collector_status(PROC, changed.clone());
        assert_eq!(g.generation(), generation + 1);
        assert_eq!(g.collector_status(PROC), Some(&changed));
    }

    fn owns(owner: u32, socket: u32) -> EdgeUpdate {
        EdgeUpdate::new(
            EdgeKind::OwnsSocket,
            pid(owner),
            sock(socket),
            Evidence::KernelConfirmed,
        )
    }

    #[test]
    fn node_and_edge_accessors_expose_what_collectors_asserted() {
        let mut g = SystemGraph::default();
        let mut p = GraphPatch::new(PROC, 1, Timestamp(5));
        let mut named = NodeUpdate::new(EntityKind::Process, pid(1))
            .text("name", "init")
            .attr("threads", 3u64)
            .metric("cpu", Metric::f64(2.5));
        named.push_metric("rss", Metric::u64(10));
        named.push_attr("tty", true);
        p.node(named);
        p.node(NodeUpdate::new(EntityKind::Process, pid(2)));
        p.node(NodeUpdate::new(EntityKind::Socket, sock(9)));
        p.edge(owns(1, 9).attr("fd", 4u64).metric("rx", Metric::u64(7)));
        p.edge(EdgeUpdate::new(
            EdgeKind::ConnectedTo,
            sock(9),
            sock(8),
            Evidence::Inferred,
        ));
        g.apply(p);

        let n = g.node(&pid(1)).unwrap();
        assert_eq!(n.text("name"), Some("init"));
        assert_eq!(n.text("threads"), None);
        assert_eq!(n.attr("threads"), Some(&Attr::UInt(3)));
        assert_eq!(n.attr("tty"), Some(&Attr::Bool(true)));
        assert_eq!(n.attr("absent"), None);
        assert_eq!(n.f64("cpu"), Some(2.5));
        assert_eq!(n.f64("rss"), Some(10.0));
        assert_eq!(n.f64("absent"), None);
        assert_eq!(n.label(), "init");
        assert_eq!(g.node(&pid(2)).unwrap().label(), "2:1");
        assert_eq!(n.contributors().collect::<Vec<_>>(), vec![PROC]);

        assert_eq!(g.node_count(), 3);
        assert_eq!(g.nodes().count(), 3);
        assert_eq!(g.nodes_of(EntityKind::Process).count(), 2);
        assert_eq!(g.nodes_of(EntityKind::Socket).count(), 1);
        assert_eq!(g.nodes_of(EntityKind::Thread).count(), 0);
        assert_eq!(g.observed_at(), Timestamp(5));

        assert_eq!(g.edges_of(EdgeKind::OwnsSocket).count(), 1);
        assert_eq!(g.edges_of(EdgeKind::ConnectedTo).count(), 1);
        assert_eq!(g.edges_of(EdgeKind::Contains).count(), 0);
        let key = EdgeKey {
            kind: EdgeKind::OwnsSocket,
            source: pid(1),
            target: sock(9),
        };
        let e = g.edge(&key).unwrap();
        assert_eq!(e.attr("fd"), Some(&Attr::UInt(4)));
        assert_eq!(e.attr("absent"), None);
        assert_eq!(e.metric("rx"), Some(&Metric::u64(7)));
        assert_eq!(e.metric("absent"), None);
        assert!(
            g.edge(&EdgeKey {
                kind: EdgeKind::Contains,
                ..key
            })
            .is_none()
        );
    }

    #[test]
    fn enum_names_and_staleness_are_stable() {
        let severities = [
            (Severity::Info, "info"),
            (Severity::Warning, "warning"),
            (Severity::Critical, "critical"),
        ];
        for (v, name) in severities {
            assert_eq!(v.as_str(), name);
        }
        let categories = [
            (EventCategory::Security, "security"),
            (EventCategory::Oom, "oom"),
            (EventCategory::Process, "process"),
            (EventCategory::Device, "device"),
            (EventCategory::Collector, "collector"),
            (EventCategory::Kernel, "kernel"),
        ];
        for (v, name) in categories {
            assert_eq!(v.as_str(), name);
        }
        let states = [
            (CollectorState::Pending, "pending", false),
            (CollectorState::Available, "available", false),
            (CollectorState::Degraded, "degraded", false),
            (CollectorState::Stale, "stale", true),
            (CollectorState::Blocked, "blocked", true),
            (CollectorState::Unavailable, "unavailable", false),
            (CollectorState::Disabled, "disabled", true),
        ];
        for (v, name, stale) in states {
            assert_eq!(v.as_str(), name);
            assert_eq!(v.is_stale(), stale, "{name}");
        }
    }

    #[test]
    fn collector_staleness_follows_its_reported_state() {
        let mut g = SystemGraph::default();
        let mut status = CollectorStatus::pending(Duration::from_secs(1));
        assert!(!g.is_stale(PROC), "an unknown collector is not stale");
        g.set_collector_status(PROC, status.clone());
        assert!(!g.is_stale(PROC));
        status.state = CollectorState::Stale;
        g.set_collector_status(PROC, status);
        assert!(g.is_stale(PROC));
        assert!(!g.is_stale(SOCK));
        assert_eq!(
            g.collectors().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![PROC]
        );
    }

    #[test]
    fn apply_reports_counts_and_advances_generation_and_rejections() {
        let mut g = SystemGraph::default();
        assert_eq!((g.generation(), g.rejected_total()), (0, 0));
        let bad = |seq| {
            let mut p = GraphPatch::new(PROC, seq, Timestamp(seq));
            p.node(NodeUpdate::new(EntityKind::Socket, pid(1)));
            if seq == 2 {
                p.node(NodeUpdate::new(EntityKind::Socket, pid(2)));
            }
            p
        };
        assert!(matches!(
            g.apply(bad(1)),
            ApplyOutcome::Applied { rejected: 1, .. }
        ));
        assert_eq!((g.generation(), g.rejected_total()), (1, 1));
        g.apply(bad(2));
        assert_eq!((g.generation(), g.rejected_total()), (2, 3));
        // A stale patch changes nothing.
        assert_eq!(g.apply(bad(2)), ApplyOutcome::Stale);
        assert_eq!((g.generation(), g.rejected_total()), (2, 3));

        g.apply(procs(3, &[1, 2, 3]));
        let mut p = procs(4, &[1]);
        p.complete.push(Scope::Edges(EdgeKind::OwnsSocket));
        assert_eq!(
            g.apply(p),
            ApplyOutcome::Applied {
                added: 0,
                removed: 2,
                rejected: 0
            }
        );
    }

    #[test]
    fn retiring_a_collector_removes_only_what_it_alone_asserted() {
        let mut g = SystemGraph::default();
        g.apply(procs(1, &[1, 2]));
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.node(NodeUpdate::new(EntityKind::Process, pid(1)));
        s.node(NodeUpdate::new(EntityKind::Socket, sock(9)));
        s.edge(owns(1, 9));
        g.apply(s);
        let mut p = GraphPatch::new(PROC, 2, Timestamp(2));
        p.node(NodeUpdate::new(EntityKind::Process, pid(1)));
        p.node(NodeUpdate::new(EntityKind::Process, pid(2)));
        p.edge(owns(2, 9));
        p.edge(EdgeUpdate::new(
            EdgeKind::ListensOn,
            pid(1),
            sock(9),
            Evidence::KernelConfirmed,
        ));
        g.apply(p);
        let generation = g.generation();

        // pid 2 (sole contributor) goes with its incident owns edge; the
        // listen edge is asserted only by the retired collector and goes on
        // its own; pid 1 and the socket edge remain because another
        // collector asserted them.
        assert_eq!(g.retire_collector(PROC), 2);
        assert_eq!(g.generation(), generation + 1);
        assert!(g.node(&pid(2)).is_none());
        assert_eq!(
            g.node(&pid(1)).unwrap().contributors().collect::<Vec<_>>(),
            vec![SOCK]
        );
        assert_eq!(g.edge_count(), 1);
        assert_eq!(g.edges_of(EdgeKind::OwnsSocket).count(), 1);
        assert_eq!(g.retire_collector(PROC), 0);
        assert_eq!(g.retire_collector(SOCK), 2);
        assert_eq!((g.node_count(), g.edge_count()), (0, 0));
    }

    #[test]
    fn completing_an_edge_scope_retracts_only_that_kind_and_older_sequences() {
        let mut g = SystemGraph::default();
        let edge = |kind, n| EdgeUpdate::new(kind, pid(n), pid(n + 10), Evidence::Inferred);
        let mut p = GraphPatch::new(SOCK, 1, Timestamp(1));
        p.edge(edge(EdgeKind::ParentOf, 1));
        p.edge(edge(EdgeKind::OwnsSocket, 2));
        p.edge(edge(EdgeKind::OwnsSocket, 3));
        p.edge(edge(EdgeKind::ConnectedTo, 4));
        g.apply(p);
        let kinds = |g: &SystemGraph, k| g.edges_of(k).count();

        // Re-asserted edges stay; only the one left out is retracted.
        let mut p =
            GraphPatch::new(SOCK, 2, Timestamp(2)).complete(Scope::Edges(EdgeKind::OwnsSocket));
        p.edge(edge(EdgeKind::OwnsSocket, 3));
        assert_eq!(
            g.apply(p),
            ApplyOutcome::Applied {
                added: 0,
                removed: 1,
                rejected: 0
            }
        );
        assert_eq!(kinds(&g, EdgeKind::OwnsSocket), 1);
        assert_eq!(kinds(&g, EdgeKind::ParentOf), 1);
        assert_eq!(kinds(&g, EdgeKind::ConnectedTo), 1);

        // A scope with nothing asserted removes every edge of that kind.
        g.apply(
            GraphPatch::new(SOCK, 3, Timestamp(3)).complete(Scope::Edges(EdgeKind::OwnsSocket)),
        );
        assert_eq!(kinds(&g, EdgeKind::OwnsSocket), 0);
        assert_eq!(g.edge_count(), 2);
    }

    #[test]
    fn retraction_keeps_other_collectors_attributes_and_metrics() {
        let mut g = SystemGraph::default();
        let mut p = GraphPatch::new(PROC, 1, Timestamp(1));
        p.node(
            NodeUpdate::new(EntityKind::Process, pid(1))
                .attr("a", 1u64)
                .metric("m1", Metric::u64(1)),
        );
        p.edge(owns(1, 9).attr("a", 1u64).metric("m1", Metric::u64(1)));
        g.apply(p);
        let mut s = GraphPatch::new(SOCK, 1, Timestamp(1));
        s.node(
            NodeUpdate::new(EntityKind::Process, pid(1))
                .attr("b", 2u64)
                .metric("m2", Metric::u64(2)),
        );
        s.edge(owns(1, 9).attr("b", 2u64).metric("m2", Metric::u64(2)));
        g.apply(s);

        let s = GraphPatch::new(SOCK, 2, Timestamp(2))
            .complete(Scope::Nodes(EntityKind::Process))
            .complete(Scope::Edges(EdgeKind::OwnsSocket));
        assert_eq!(
            g.apply(s),
            ApplyOutcome::Applied {
                added: 0,
                removed: 0,
                rejected: 0
            }
        );
        let n = g.node(&pid(1)).unwrap();
        assert_eq!(
            (n.attr("a").is_some(), n.attr("b").is_some()),
            (true, false)
        );
        assert_eq!(
            (n.metric("m1").is_some(), n.metric("m2").is_some()),
            (true, false)
        );
        let e = g.edges().next().unwrap();
        assert_eq!(
            (e.attr("a").is_some(), e.attr("b").is_some()),
            (true, false)
        );
        assert_eq!(
            (e.metric("m1").is_some(), e.metric("m2").is_some()),
            (true, false)
        );
    }

    #[derive(Debug, Clone)]
    enum Op {
        Patch {
            src: bool,
            seq: u64,
            complete: bool,
            nodes: Vec<u8>,
            edges: Vec<(u8, u8)>,
        },
        Retire(bool),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (
                any::<bool>(),
                0u64..20,
                any::<bool>(),
                proptest::collection::vec(0u8..12, 0..8),
                proptest::collection::vec((0u8..12, 0u8..12), 0..8)
            )
                .prop_map(|(src, seq, complete, nodes, edges)| Op::Patch {
                    src,
                    seq,
                    complete,
                    nodes,
                    edges
                }),
            any::<bool>().prop_map(Op::Retire),
        ]
    }

    proptest! {
        #[test]
        fn graph_invariants_hold_after_arbitrary_patches(ops in proptest::collection::vec(op(), 0..40)) {
            let mut g = SystemGraph::default();
            for op in ops {
                match op {
                    Op::Patch { src, seq, complete, nodes, edges } => {
                        let source = if src { PROC } else { SOCK };
                        let mut p = GraphPatch::new(source, seq, Timestamp(seq));
                        if complete {
                            p = p.complete(Scope::Nodes(EntityKind::Process)).complete(Scope::Edges(EdgeKind::ParentOf));
                        }
                        for n in nodes { p.node(NodeUpdate::new(EntityKind::Process, pid(u32::from(n)))); }
                        for (a, b) in edges { p.edge(EdgeUpdate::new(EdgeKind::ParentOf, pid(u32::from(a)), pid(u32::from(b)), Evidence::KernelConfirmed)); }
                        g.apply(p);
                    }
                    Op::Retire(src) => { g.retire_collector(if src { PROC } else { SOCK }); }
                }
                // Adjacency indexes mirror the edge store exactly.
                prop_assert_eq!(g.outgoing.len(), g.edges.len());
                prop_assert_eq!(g.incoming.len(), g.edges.len());
                for e in g.edges() {
                    prop_assert!(!e.contributors.is_empty());
                    prop_assert!(g.outgoing.contains(&(e.key.source.clone(), e.key.kind, e.key.target.clone())));
                }
                for n in g.nodes() {
                    prop_assert!(!n.contributors.is_empty());
                    prop_assert_eq!(n.id.kind(), Some(n.kind));
                }
            }
        }
    }
}
