// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Container network traffic, attributed to the network namespace that
//! carries it.
//!
//! `/proc/<pid>/net/dev` counts a whole namespace. Containers can share one
//! (`--network container:<other>`, pods) or use rtop's own (`--network
//! host`), so the traffic belongs to the namespace, read once per sample from
//! a verified init process. A container alone in a namespace of its own is
//! credited with it; a shared or the host's namespace is no single
//! container's, and the host's traffic is the network collector's.

use std::collections::BTreeMap;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{EntityId, EntityKind, Metric, NodeUpdate, Timestamp, Unavailable};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::net;

use crate::SMALL;

const RX: &str = "network_rx_bytes_per_second";
const TX: &str = "network_tx_bytes_per_second";

/// The inode of the network namespace `/proc/<who>/ns/net` names.
pub(super) fn namespace_of(fs: &dyn KernelFs, who: &str) -> Option<u64> {
    let link = fs.read_link(&format!("/proc/{who}/ns/net")).ok()?;
    link.strip_prefix("net:[")?.strip_suffix(']')?.parse().ok()
}

pub(super) fn namespace_id(inode: u64) -> EntityId {
    EntityId::new(EntityKind::NetNamespace, inode)
}

/// The namespaces of one sample: their members and traffic.
#[derive(Debug, Default)]
pub(super) struct Namespaces {
    /// Inode → (members, a member's init PID, traffic rates once measured).
    seen: BTreeMap<u64, (u64, u32, Option<[Metric; 2]>)>,
    own: Option<u64>,
}

impl Namespaces {
    pub fn new(fs: &dyn KernelFs) -> Self {
        Namespaces {
            seen: BTreeMap::new(),
            own: namespace_of(fs, "self"),
        }
    }

    /// Records that a container whose init process is `pid` lives in `inode`.
    pub fn join(&mut self, inode: u64, pid: u32) {
        self.seen.entry(inode).or_insert((0, pid, None)).0 += 1;
    }

    /// Reads each namespace's traffic once; rates are keyed by namespace, so a
    /// container that moved to a new one starts a new baseline.
    pub fn measure(
        &mut self,
        fs: &dyn KernelFs,
        rates: &mut RateTracker<(u64, bool)>,
        now: Timestamp,
    ) {
        for (inode, (_, pid, traffic)) in &mut self.seen {
            if Some(*inode) == self.own {
                continue;
            }
            let Ok(dev) = fs.read_string(&format!("/proc/{pid}/net/dev"), SMALL) else {
                continue;
            };
            let (rx, tx) = net::net_dev(&dev)
                .iter()
                .filter(|d| d.name != "lo")
                .fold((0u64, 0u64), |a, d| (a.0 + d.rx_bytes, a.1 + d.tx_bytes));
            let rate = |rates: &mut RateTracker<_>, v, sent| {
                rates.metric((*inode, sent), v, now, CounterWidth::Bits64)
            };
            *traffic = Some([rate(rates, rx, false), rate(rates, tx, true)]);
        }
    }

    /// The traffic a container in `inode` is credited with: the namespace's
    /// when it is the only member of a namespace of its own.
    pub fn credit(&self, n: &mut NodeUpdate, inode: Option<u64>) {
        let traffic = inode
            .filter(|i| Some(*i) != self.own)
            .and_then(|i| self.seen.get(&i))
            .filter(|(members, _, _)| *members == 1)
            .and_then(|(_, _, t)| *t);
        let [rx, tx] = traffic.unwrap_or([Metric::unavailable(Unavailable::NotMeasurable); 2]);
        n.push_metric(RX, rx);
        n.push_metric(TX, tx);
    }

    /// One node per namespace with its member count and traffic.
    pub fn nodes(&self) -> impl Iterator<Item = NodeUpdate> + '_ {
        self.seen.iter().map(|(inode, (members, _, traffic))| {
            let mut n = NodeUpdate::new(EntityKind::NetNamespace, namespace_id(*inode))
                .attr("containers", *members)
                .authoritative();
            if let Some([rx, tx]) = traffic {
                n.push_metric(RX, *rx);
                n.push_metric(TX, *tx);
            }
            n
        })
    }
}
