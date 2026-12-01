// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Helpers the collectors' tests share: sampling a collector at a chosen
//! second and reading the resulting graph.

use rtop_core::{
    CollectorId, EntityId, GraphPatch, Metric, Node, NodeUpdate, SystemGraph, Timestamp,
    Unavailable,
};

use crate::{Collector, CollectorError, Sample, SampleContext};

/// One sample at `secs` seconds after the start of the run.
pub fn try_sample(c: &mut dyn Collector, secs: u64) -> Result<Sample, CollectorError> {
    c.sample(&SampleContext {
        now: Timestamp::from_millis(secs * 1000),
        sequence: secs,
    })
}

/// The graph one sample at `secs` produces, and its degraded message.
pub fn sample_with_note(c: &mut dyn Collector, secs: u64) -> (SystemGraph, Option<String>) {
    let s = try_sample(c, secs).expect("the sample succeeds");
    let mut g = SystemGraph::default();
    g.apply(s.patch);
    (g, s.degraded)
}

/// The graph one sample at `secs` produces.
pub fn sample(c: &mut dyn Collector, secs: u64) -> SystemGraph {
    sample_with_note(c, secs).0
}

/// The host node of `g`.
pub fn host(g: &SystemGraph) -> &Node {
    g.node(&EntityId::host()).expect("a host node")
}

/// A metric that is unavailable for `reason`.
pub fn na(reason: Unavailable) -> Option<Metric> {
    Some(Metric::unavailable(reason))
}

/// The node `update` makes in an empty graph.
pub fn node_of(update: NodeUpdate) -> Node {
    let id = update.id.clone();
    let mut patch = GraphPatch::new(CollectorId("test"), 1, Timestamp::from_millis(1000));
    patch.node(update);
    let mut g = SystemGraph::default();
    g.apply(patch);
    g.node(&id).expect("the node was created").clone()
}
