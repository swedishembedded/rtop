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
use rtop_core::{
    EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric, NodeUpdate,
    Timestamp, Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::net;

use crate::SMALL;

const RX: &str = "network_rx_bytes_per_second";
/// Sockets read per container namespace.
const MAX_SOCKETS: usize = 512;
const TX: &str = "network_tx_bytes_per_second";

/// The inode of the network namespace `/proc/<who>/ns/net` names.
pub(super) fn namespace_of(fs: &dyn KernelFs, who: &str) -> Option<u64> {
    let link = fs.read_link(&format!("/proc/{who}/ns/net")).ok()?;
    link.strip_prefix("net:[")?.strip_suffix(']')?.parse().ok()
}

pub(super) fn namespace_id(inode: u64) -> EntityId {
    EntityId::new(EntityKind::NetNamespace, inode)
}

/// A socket of a container namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct NsSocket {
    pub ns: u64,
    pub inode: u64,
    /// An established TCP connection, whose other end may be in another
    /// container.
    pub established: bool,
    pub local: std::net::SocketAddr,
    pub remote: std::net::SocketAddr,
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

    /// The TCP and UDP sockets of each namespace but rtop's own (whose are
    /// the socket collector's), read from a member's `/proc/<pid>/net`
    /// tables: a container leads to its connections through the namespace
    /// that `contains` them. At most [`MAX_SOCKETS`] per namespace.
    pub fn sockets(&self, fs: &dyn KernelFs, patch: &mut GraphPatch) -> Vec<NsSocket> {
        let mut found = Vec::new();
        for (inode, (_, pid, _)) in &self.seen {
            if Some(*inode) == self.own {
                continue;
            }
            let ns = inode.to_string();
            let tables = ["tcp", "tcp6", "udp", "udp6"].map(|t| {
                let text = fs
                    .read_string(&format!("/proc/{pid}/net/{t}"), crate::LARGE)
                    .unwrap_or_default();
                (t.trim_end_matches('6'), net::inet_table(&text))
            });
            let rows = tables
                .iter()
                .flat_map(|(proto, rows)| rows.iter().map(move |r| (*proto, r)));
            for (proto, r) in rows.take(MAX_SOCKETS) {
                let id = crate::sockets::socket_id(&ns, r.inode);
                let state = match proto {
                    "tcp" => net::tcp_state_name(r.state),
                    _ if r.remote.port() != 0 => "connected",
                    _ => "unconnected",
                };
                let name = match r.remote.port() {
                    0 => format!("{proto} {} (listening)", r.local),
                    _ => format!("{proto} {} → {}", r.local, r.remote),
                };
                patch.node(
                    NodeUpdate::new(EntityKind::Socket, id.clone())
                        .authoritative()
                        .text("name", &name)
                        .attr("protocol", proto)
                        .attr("inode", r.inode)
                        .attr("local_address", r.local.to_string())
                        .attr("remote_address", r.remote.to_string())
                        .attr("state", state)
                        .attr("net_namespace", ns.clone()),
                );
                patch.edge(EdgeUpdate::new(
                    EdgeKind::Contains,
                    namespace_id(*inode),
                    id,
                    Evidence::KernelConfirmed,
                ));
                found.push(NsSocket {
                    ns: *inode,
                    inode: r.inode,
                    established: proto == "tcp" && r.state == 1,
                    local: r.local,
                    remote: r.remote,
                });
            }
        }
        found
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
