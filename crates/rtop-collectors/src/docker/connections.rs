// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Who holds a container's sockets, and which containers talk to each other.
//!
//! The socket collector sees rtop's own network namespace; the sockets of a
//! container's namespace (see [`super::netns`]) are owned by the processes
//! whose `/proc/<pid>/ns/net` is that namespace and whose descriptors link
//! to them. Two established TCP sockets in different namespaces whose
//! endpoints mirror each other are the two ends of one connection between
//! containers (over a Docker network): the sockets are `connected_to` each
//! other and their owners `communicate_with` each other, as matched
//! endpoints, not as a kernel-confirmed peer.

use std::collections::{BTreeMap, HashMap, HashSet};

use rtop_core::{EdgeKind, EdgeUpdate, Evidence, GraphPatch, Metric, ProcessIdentity};
use rtop_linux::fs::KernelFs;

use super::netns::{NsSocket, namespace_of};
use crate::sockets::socket_id;

/// Processes and descriptors looked at per sample.
const MAX_PROCESSES: usize = 8192;
const MAX_FDS: usize = 200_000;

pub(super) fn link(fs: &dyn KernelFs, sockets: &[NsSocket], patch: &mut GraphPatch) {
    if sockets.is_empty() {
        return;
    }
    let owners = owners(fs, sockets);
    let id = |s: &NsSocket| socket_id(&s.ns.to_string(), s.inode);
    for (s, procs) in &owners {
        for p in procs {
            patch.edge(EdgeUpdate::new(
                EdgeKind::OwnsSocket,
                p.entity_id(),
                id(s),
                Evidence::KernelConfirmed,
            ));
        }
    }
    let ends: HashMap<_, &NsSocket> = sockets
        .iter()
        .filter(|s| s.established)
        .map(|s| ((s.local, s.remote), s))
        .collect();
    let mut talks: BTreeMap<(ProcessIdentity, ProcessIdentity), u64> = BTreeMap::new();
    let none = Vec::new();
    for a in sockets.iter().filter(|s| s.established) {
        let Some(b) = ends.get(&(a.remote, a.local)).filter(|b| b.ns != a.ns) else {
            continue;
        };
        patch.edge(EdgeUpdate::new(
            EdgeKind::ConnectedTo,
            id(a),
            id(b),
            Evidence::EndpointMatched,
        ));
        for pa in owners.get(a).unwrap_or(&none) {
            for pb in owners.get(*b).unwrap_or(&none) {
                *talks.entry((*pa, *pb)).or_default() += 1;
            }
        }
    }
    for ((a, b), n) in talks {
        patch.edge(
            EdgeUpdate::new(
                EdgeKind::CommunicatesWith,
                a.entity_id(),
                b.entity_id(),
                Evidence::EndpointMatched,
            )
            .attr("protocol", "tcp")
            .metric("sockets", Metric::u64(n)),
        );
    }
}

/// The processes holding each socket: those in the socket's namespace whose
/// descriptors link to it.
fn owners(fs: &dyn KernelFs, sockets: &[NsSocket]) -> HashMap<NsSocket, Vec<ProcessIdentity>> {
    let by_ns: HashMap<(u64, u64), &NsSocket> =
        sockets.iter().map(|s| ((s.ns, s.inode), s)).collect();
    let namespaces: HashSet<u64> = sockets.iter().map(|s| s.ns).collect();
    let mut owners: HashMap<NsSocket, Vec<ProcessIdentity>> = HashMap::new();
    let entries = fs.read_dir("/proc").unwrap_or_default();
    let pids = entries.iter().filter_map(|p| p.parse::<u32>().ok());
    let (mut buf, mut fds) = (Vec::new(), 0usize);
    for pid in pids.take(MAX_PROCESSES) {
        let ns = namespace_of(fs, &pid.to_string()).filter(|n| namespaces.contains(n));
        let (Some(ns), Some(p)) = (ns, crate::identity_of(fs, pid, &mut buf)) else {
            continue;
        };
        for fd in fs.read_dir(&format!("/proc/{pid}/fd")).unwrap_or_default() {
            fds += 1;
            if fds > MAX_FDS {
                return owners;
            }
            let link = fs
                .read_link(&format!("/proc/{pid}/fd/{fd}"))
                .unwrap_or_default();
            let inode = link
                .strip_prefix("socket:[")
                .and_then(|r| r.strip_suffix(']'))
                .and_then(|i| i.parse().ok());
            if let Some(s) = inode.and_then(|i| by_ns.get(&(ns, i))) {
                owners.entry(**s).or_default().push(p);
            }
        }
    }
    owners
}
