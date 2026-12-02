// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Sockets, their owners and who talks to whom.
//!
//! Relationships are only asserted with evidence:
//!
//! * `owns_socket` — `/proc/PID/fd/N` links to `socket:[inode]`
//!   (kernel-confirmed). A socket held by several processes (inherited
//!   across fork, passed with `SCM_RIGHTS`) has several owners.
//! * `connected_to` between Unix sockets — the kernel's `UNIX_DIAG_PEER`
//!   (socket-peer-confirmed). Between TCP sockets — both endpoints observed
//!   in this namespace with mirrored addresses (endpoint-matched).
//! * `communicates_with` between processes — derived from the two above;
//!   never inferred from compatible-looking addresses alone.
//!
//! Throughput is the TCP payload counted by the kernel in `tcp_info`
//! (`bytes_received`, `bytes_acked`). Sockets without such counters (UDP,
//! Unix, procfs fallback) report traffic as unavailable rather than
//! borrowing interface-wide rates.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric,
    NodeUpdate, ProcessIdentity, Scope, Timestamp, Unavailable,
};
use rtop_linux::KernelError;
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::{net, pid};
use rtop_linux::sockdiag::{InetProto, InetSocket, UnixSocket};

use crate::{
    Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext,
    Subscriptions,
};

pub const ID: CollectorId = CollectorId("sockets");
const MAX_SOCKETS: usize = 100_000;
const MAX_FDS_PER_PASS: usize = 2_000_000;
const MAX_REMOTES: usize = 10_000;

#[derive(Debug)]
pub struct SocketCollector {
    env: Env,
    rates: RateTracker<(u64, SocketAddr, SocketAddr, bool)>,
    buf: Vec<u8>,
}

impl SocketCollector {
    pub fn new(env: Env) -> Self {
        SocketCollector {
            env,
            rates: RateTracker::new(),
            buf: Vec::new(),
        }
    }

    fn netns(&self) -> String {
        self.env
            .fs
            .read_link("/proc/self/ns/net")
            .ok()
            .and_then(|l| {
                l.strip_prefix("net:[")
                    .and_then(|r| r.strip_suffix(']'))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "0".into())
    }
}

pub fn socket_id(netns: &str, inode: u64) -> EntityId {
    EntityId::new(EntityKind::Socket, format_args!("{netns}:{inode}"))
}

fn proto_name(s: &InetSocket) -> &'static str {
    match (s.proto, s.local.is_ipv4()) {
        (InetProto::Tcp, true) => "tcp",
        (InetProto::Tcp, false) => "tcp6",
        (InetProto::Udp, true) => "udp",
        (InetProto::Udp, false) => "udp6",
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Traffic {
    rx: Option<f64>,
    tx: Option<f64>,
}

impl Collector for SocketCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(5),
            isolation: Isolation::Expensive,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Socket))
            .complete(Scope::Nodes(EntityKind::RemoteEndpoint))
            .complete(Scope::Nodes(EntityKind::Process))
            .complete(Scope::Edges(EdgeKind::OwnsSocket))
            .complete(Scope::Edges(EdgeKind::ConnectedTo))
            .complete(Scope::Edges(EdgeKind::CommunicatesWith));

        // Without a view that shows individual sockets, only cheap host
        // counts are collected: full sock_diag dumps walk socket tables that
        // the kernel shares across network namespaces, which dominates an
        // idle rtop's cost on a busy container host.
        if !Subscriptions::get(&self.env.subscriptions.socket_ownership) {
            patch.node(self.cheap_counts());
            return Ok(Sample {
                patch,
                degraded: None,
            });
        }
        let Tables {
            inet,
            unix,
            mut degraded,
        } = self.dumps()?;
        let ns = self.netns();
        let mut traffic: HashMap<u64, Traffic> = HashMap::new();
        let mut ids: HashMap<u64, EntityId> = HashMap::new();
        let mut by_tuple: HashMap<(SocketAddr, SocketAddr), u64> = HashMap::new();
        let mut remotes = Remotes::new(&inet);
        self.rates.begin();
        // TIME_WAIT and orphaned sockets (inode 0) have no owner.
        for s in inet.iter().take(MAX_SOCKETS).filter(|s| s.inode != 0) {
            let id = socket_id(&ns, s.inode);
            let (node, t) = self.inet_node(&id, s, ctx.now);
            patch.node(node);
            traffic.insert(s.inode, t);
            ids.insert(s.inode, id.clone());
            if s.proto == InetProto::Tcp && s.state == 1 {
                by_tuple.insert((s.local, s.remote), s.inode);
                remotes.add(id, s.remote.ip(), t);
            }
        }
        self.rates.sweep();

        // TCP peers inside this namespace: mirrored 4-tuples.
        let mut peers: Vec<Peer> = by_tuple
            .iter()
            .filter_map(|(&(l, r), &ino)| by_tuple.get(&(r, l)).map(|&p| (ino, p)))
            .map(|(a, b)| (a, b, Evidence::EndpointMatched, "tcp"))
            .collect();
        for u in unix.iter().take(MAX_SOCKETS) {
            let id = socket_id(&ns, u.inode);
            patch.node(unix_node(&id, u));
            ids.insert(u.inode, id);
            if let Some(peer) = u.peer {
                peers.push((u.inode, peer, Evidence::SocketPeerConfirmed, "unix"));
            }
        }
        for (a, b, ev, proto) in &peers {
            if let (Some(ia), Some(ib)) = (ids.get(a), ids.get(b)) {
                patch.edge(
                    EdgeUpdate::new(EdgeKind::ConnectedTo, ia.clone(), ib.clone(), *ev)
                        .attr("protocol", *proto),
                );
            }
        }
        remotes.publish(&mut patch);
        self.attribute(&mut patch, &ids, &traffic, &peers, &mut degraded);
        patch.node(host_counts(&inet, &unix));
        let degraded = (!degraded.is_empty()).then(|| degraded.join("; "));
        Ok(Sample { patch, degraded })
    }
}

/// The socket tables of one sample, and why any is missing.
#[derive(Debug)]
struct Tables {
    inet: Vec<InetSocket>,
    unix: Vec<UnixSocket>,
    degraded: Vec<String>,
}

/// Two connected sockets: (inode, peer inode, evidence, protocol).
type Peer = (u64, u64, Evidence, &'static str);

/// The remote hosts of established TCP connections (not loopback, not one
/// of this host's addresses), at most [`MAX_REMOTES`] of them.
#[derive(Debug)]
struct Remotes {
    local: HashSet<IpAddr>,
    hosts: BTreeMap<IpAddr, (Traffic, u64)>,
    edges: Vec<(EntityId, EntityId)>,
}

impl Remotes {
    fn new(inet: &[InetSocket]) -> Remotes {
        Remotes {
            local: inet
                .iter()
                .map(|s| s.local.ip())
                .filter(|ip| !ip.is_unspecified())
                .collect(),
            hosts: BTreeMap::new(),
            edges: Vec::new(),
        }
    }

    fn add(&mut self, socket: EntityId, ip: IpAddr, t: Traffic) {
        let full = self.hosts.len() >= MAX_REMOTES && !self.hosts.contains_key(&ip);
        if ip.is_loopback() || self.local.contains(&ip) || full {
            return;
        }
        let e = self.hosts.entry(ip).or_default();
        e.0.rx = Some(e.0.rx.unwrap_or(0.0) + t.rx.unwrap_or(0.0));
        e.0.tx = Some(e.0.tx.unwrap_or(0.0) + t.tx.unwrap_or(0.0));
        e.1 += 1;
        self.edges
            .push((socket, EntityId::new(EntityKind::RemoteEndpoint, ip)));
    }

    fn publish(self, patch: &mut GraphPatch) {
        let opt =
            |v: Option<f64>| v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::f64);
        for (ip, (t, count)) in &self.hosts {
            patch.node(
                NodeUpdate::new(
                    EntityKind::RemoteEndpoint,
                    EntityId::new(EntityKind::RemoteEndpoint, ip),
                )
                .attr("name", ip.to_string())
                .attr("address", ip.to_string())
                .metric("connections", Metric::u64(*count))
                .metric("rx_bytes_per_second", opt(t.rx))
                .metric("tx_bytes_per_second", opt(t.tx)),
            );
        }
        for (s, r) in self.edges {
            patch.edge(
                EdgeUpdate::new(EdgeKind::ConnectedTo, s, r, Evidence::KernelConfirmed)
                    .attr("protocol", "tcp"),
            );
        }
    }
}

impl SocketCollector {
    /// Every socket table this host gives; a table that fails is reported,
    /// and when no table is readable the collector is unsupported.
    fn dumps(&self) -> Result<Tables, CollectorError> {
        let mut degraded = Vec::new();
        let mut inet = Vec::new();
        for proto in [InetProto::Tcp, InetProto::Udp] {
            match self.env.diag.inet(proto) {
                Ok(v) => inet.extend(v),
                Err(KernelError::NotFound) => {}
                Err(e) => degraded.push(format!("{} sockets: {e}", proto.as_str())),
            }
        }
        let unix = self.env.diag.unix().unwrap_or_else(|e| {
            degraded.push(format!("unix sockets: {e}"));
            Vec::new()
        });
        if inet.is_empty() && unix.is_empty() && !degraded.is_empty() {
            return Err(CollectorError::new(
                Unavailable::Unsupported,
                degraded.join("; "),
            ));
        }
        Ok(Tables {
            inet,
            unix,
            degraded,
        })
    }

    /// An internet socket and the traffic it carries.
    fn inet_node(
        &mut self,
        id: &EntityId,
        s: &InetSocket,
        now: Timestamp,
    ) -> (NodeUpdate, Traffic) {
        let state = match s.proto {
            InetProto::Tcp => net::tcp_state_name(s.state),
            InetProto::Udp if s.remote.port() != 0 => "connected",
            InetProto::Udp => "unconnected",
        };
        let name = if s.remote.port() == 0 {
            format!("{} {} (listening)", proto_name(s), s.local)
        } else {
            format!("{} {} → {}", proto_name(s), s.local, s.remote)
        };
        let mut n = NodeUpdate::new(EntityKind::Socket, id.clone())
            .attr("name", name)
            .attr("protocol", proto_name(s))
            .attr("inode", s.inode)
            .attr("local_address", s.local.to_string())
            .attr("remote_address", s.remote.to_string())
            .attr("state", state)
            .attr("uid", s.uid)
            .metric("rx_queue_bytes", Metric::u64(s.rx_queue))
            .metric("tx_queue_bytes", Metric::u64(s.tx_queue));
        let Some(tcp) = s.tcp else {
            let reason = if s.proto == InetProto::Tcp {
                Unavailable::Unsupported
            } else {
                Unavailable::NotMeasurable
            };
            n.push_metric("rx_bytes_per_second", Metric::unavailable(reason));
            n.push_metric("tx_bytes_per_second", Metric::unavailable(reason));
            return (n, Traffic::default());
        };
        let mut rate = |v: Option<u64>, dir: bool| match v {
            Some(v) => self.rates.metric(
                (s.inode, s.local, s.remote, dir),
                v,
                now,
                CounterWidth::Bits64,
            ),
            None => Metric::unavailable(Unavailable::Unsupported),
        };
        let (rx, tx) = (rate(tcp.bytes_received, false), rate(tcp.bytes_acked, true));
        n.push_metric("rx_bytes_per_second", rx);
        n.push_metric("tx_bytes_per_second", tx);
        if let Some(r) = tcp.total_retrans {
            n.push_metric("retransmits_total", Metric::u64(u64::from(r)));
        }
        if let Some(rtt) = tcp.rtt_us {
            n.push_metric("rtt_ms", Metric::f64(f64::from(rtt) / 1000.0));
        }
        let t = Traffic {
            rx: rx.as_f64(),
            tx: tx.as_f64(),
        };
        (n, t)
    }

    /// The processes that own the sockets, their socket counts and TCP
    /// traffic, and which of them communicate through socket pairs.
    fn attribute(
        &mut self,
        patch: &mut GraphPatch,
        ids: &HashMap<u64, EntityId>,
        traffic: &HashMap<u64, Traffic>,
        peers: &[Peer],
        degraded: &mut Vec<String>,
    ) {
        let (owners, scanned) = self.scan_owners(ids, degraded);
        // Every process whose descriptors were readable gets a measured
        // value, zero when it holds no TCP traffic.
        let zero = Traffic {
            rx: Some(0.0),
            tx: Some(0.0),
        };
        let mut per_proc: HashMap<ProcessIdentity, (Traffic, u64)> =
            scanned.into_iter().map(|p| (p, (zero, 0))).collect();
        for (ino, procs) in &owners {
            let t = traffic.get(ino).copied().unwrap_or_default();
            for p in procs {
                patch.edge(EdgeUpdate::new(
                    EdgeKind::OwnsSocket,
                    p.entity_id(),
                    ids[ino].clone(),
                    Evidence::KernelConfirmed,
                ));
                let e = per_proc.entry(*p).or_default();
                e.0.rx = sum(e.0.rx, t.rx);
                e.0.tx = sum(e.0.tx, t.tx);
                e.1 += 1;
            }
        }
        let m =
            |v: Option<f64>| v.map_or(Metric::unavailable(Unavailable::NotMeasurable), Metric::f64);
        for (p, (t, count)) in per_proc {
            patch.node(
                NodeUpdate::augment(EntityKind::Process, p.entity_id())
                    .metric("sockets_open", Metric::u64(count))
                    .metric("tcp_rx_bytes_per_second", m(t.rx))
                    .metric("tcp_tx_bytes_per_second", m(t.tx)),
            );
        }
        // Process-level communication from socket peers: one edge per
        // pair of processes, whatever protocols they share.
        let mut comm: BTreeMap<(ProcessIdentity, ProcessIdentity), Talk> = BTreeMap::new();
        for (a, b, ev, proto) in peers {
            let (Some(oa), Some(ob)) = (owners.get(a), owners.get(b)) else {
                continue;
            };
            let tx = traffic.get(a).and_then(|t| t.tx).unwrap_or(0.0);
            for pa in oa {
                for pb in ob.iter().filter(|pb| *pb != pa) {
                    let talk = comm.entry((*pa, *pb)).or_insert_with(|| Talk::new(*ev));
                    talk.add(proto, *ev, tx);
                }
            }
        }
        for ((a, b), talk) in comm {
            patch.edge(talk.edge(a, b));
        }
    }
}

/// What two processes exchange through the socket pairs they hold.
#[derive(Debug)]
struct Talk {
    protocols: std::collections::BTreeSet<&'static str>,
    /// The strongest evidence of any pair.
    evidence: Evidence,
    /// Bytes per second sent over TCP; other protocols are not measured.
    tx: Option<f64>,
    sockets: u64,
}

impl Talk {
    fn new(evidence: Evidence) -> Talk {
        Talk {
            protocols: Default::default(),
            evidence,
            tx: None,
            sockets: 0,
        }
    }

    fn add(&mut self, proto: &'static str, evidence: Evidence, tx: f64) {
        self.protocols.insert(proto);
        self.evidence = self.evidence.min(evidence);
        if proto == "tcp" {
            self.tx = Some(self.tx.unwrap_or(0.0) + tx);
        }
        self.sockets += 1;
    }

    fn edge(self, a: ProcessIdentity, b: ProcessIdentity) -> EdgeUpdate {
        let protocols: Vec<&str> = self.protocols.into_iter().collect();
        EdgeUpdate::new(
            EdgeKind::CommunicatesWith,
            a.entity_id(),
            b.entity_id(),
            self.evidence,
        )
        .attr("protocol", protocols.join("+"))
        .metric("sockets", Metric::u64(self.sockets))
        .metric(
            "tx_bytes_per_second",
            self.tx
                .map_or(Metric::unavailable(Unavailable::NotMeasurable), Metric::f64),
        )
    }
}

fn host_counts(inet: &[InetSocket], unix: &[UnixSocket]) -> NodeUpdate {
    let tcp = |state: u8| {
        inet.iter()
            .filter(|s| s.proto == InetProto::Tcp && s.state == state)
            .count() as u64
    };
    NodeUpdate::new(EntityKind::Host, EntityId::host())
        .metric("sockets_tcp_listening", Metric::u64(tcp(10)))
        .metric("sockets_tcp_established", Metric::u64(tcp(1)))
        .metric("sockets_tcp_time_wait", Metric::u64(tcp(6)))
        .metric(
            "sockets_udp",
            Metric::u64(inet.iter().filter(|s| s.proto == InetProto::Udp).count() as u64),
        )
        .metric("sockets_unix", Metric::u64(unix.len() as u64))
}

fn sum(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

fn unix_node(id: &EntityId, u: &UnixSocket) -> NodeUpdate {
    // State 3 is SS_CONNECTED; an unconnected (1) socket with a peer is a
    // connected datagram socket.
    let state = if u.listening {
        "listen"
    } else if u.state == 3 || (u.state == 1 && u.peer.is_some()) {
        "connected"
    } else {
        "unconnected"
    };
    let name = if u.path.is_empty() {
        format!("unix [{}]", u.inode)
    } else {
        format!("unix {}", u.path)
    };
    let mut n = NodeUpdate::new(EntityKind::Socket, id.clone())
        .text("name", &name)
        .attr("protocol", "unix")
        .attr("inode", u.inode)
        .attr("socket_type", net::unix_type_name(u.sock_type))
        .attr("state", state)
        .text("path", &u.path);
    let q = |v: Option<u32>| {
        v.map_or(Metric::unavailable(Unavailable::Unsupported), |v| {
            Metric::u64(u64::from(v))
        })
    };
    n.push_metric("rx_queue_bytes", q(u.rx_queue));
    n.push_metric("tx_queue_bytes", q(u.tx_queue));
    n.push_metric(
        "rx_bytes_per_second",
        Metric::unavailable(Unavailable::NotMeasurable),
    );
    n.push_metric(
        "tx_bytes_per_second",
        Metric::unavailable(Unavailable::NotMeasurable),
    );
    n
}

impl SocketCollector {
    /// Host socket counts from O(1) sources: `/proc/net/sockstat` and a
    /// LISTEN-only diagnostic dump. Unix sockets and established TCP are
    /// left to the network collector's SNMP counters or detail mode.
    fn cheap_counts(&self) -> NodeUpdate {
        let mut n = NodeUpdate::new(EntityKind::Host, EntityId::host());
        let sockstat = self.env.fs.read_string("/proc/net/sockstat", SMALL).ok();
        let field = |proto: &str, key: &str| -> Option<u64> {
            let line = sockstat
                .as_deref()?
                .lines()
                .find(|l| l.starts_with(&format!("{proto}:")))?;
            let mut it = line.split_whitespace();
            while let Some(k) = it.next() {
                if k == key {
                    return it.next()?.parse().ok();
                }
            }
            None
        };
        let opt =
            |v: Option<u64>| v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64);
        n.push_metric("sockets_tcp_time_wait", opt(field("TCP", "tw")));
        n.push_metric("sockets_udp", opt(field("UDP", "inuse")));
        n.push_metric(
            "sockets_tcp_listening",
            Metric::from_result(
                self.env
                    .diag
                    .tcp_listening()
                    .map_err(|e| crate::unavailable_from(&e)),
            ),
        );
        n.push_metric(
            "sockets_tcp_established",
            Metric::unavailable(Unavailable::NotCollected),
        );
        n.push_metric(
            "sockets_unix",
            Metric::unavailable(Unavailable::NotCollected),
        );
        n
    }

    /// Maps socket inode → owning processes, and lists every process whose
    /// descriptor table could be read.
    fn scan_owners(
        &mut self,
        known: &HashMap<u64, EntityId>,
        degraded: &mut Vec<String>,
    ) -> (HashMap<u64, Vec<ProcessIdentity>>, Vec<ProcessIdentity>) {
        let fs = self.env.fs.clone();
        let mut owners: HashMap<u64, Vec<ProcessIdentity>> = HashMap::new();
        let mut scanned = Vec::new();
        let Ok(entries) = fs.read_dir("/proc") else {
            return (owners, scanned);
        };
        let (mut fds, mut denied) = (0usize, 0usize);
        for name in entries
            .iter()
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        {
            let Ok(pid_num) = name.parse::<u32>() else {
                continue;
            };
            let links = match fs.read_dir(&format!("/proc/{name}/fd")) {
                Ok(l) => l,
                Err(KernelError::PermissionDenied) => {
                    denied += 1;
                    continue;
                }
                Err(_) => continue,
            };
            let Ok(st) = fs.pid_stat(pid_num, &mut self.buf) else {
                continue;
            };
            let ident = ProcessIdentity {
                pid: pid_num,
                start_time_ticks: st.starttime,
            };
            scanned.push(ident);
            let mut mine = HashSet::new();
            for fd in links {
                fds += 1;
                if fds > MAX_FDS_PER_PASS {
                    degraded.push("descriptor scan truncated".into());
                    return (owners, scanned);
                }
                if let Ok(link) = fs.read_link(&format!("/proc/{name}/fd/{fd}"))
                    && let pid::FdTarget::Socket(ino) = pid::fd_target(&link)
                    && known.contains_key(&ino)
                    && mine.insert(ino)
                {
                    owners.entry(ino).or_default().push(ident);
                }
            }
        }
        if denied > 0 {
            degraded.push(format!(
                "socket owners unknown for {denied} processes of other users"
            ));
        }
        (owners, scanned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use rtop_linux::sockdiag::{SockDiag, TcpCounters};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct FakeDiag {
        tcp: Mutex<Option<Vec<InetSocket>>>,
        udp: Mutex<Option<Vec<InetSocket>>>,
        unix: Mutex<Option<Vec<UnixSocket>>>,
    }

    impl SockDiag for FakeDiag {
        fn inet(&self, proto: InetProto) -> Result<Vec<InetSocket>, KernelError> {
            let table = if proto == InetProto::Tcp {
                &self.tcp
            } else {
                &self.udp
            };
            table
                .lock()
                .unwrap()
                .clone()
                .ok_or(KernelError::PermissionDenied)
        }
        fn unix(&self) -> Result<Vec<UnixSocket>, KernelError> {
            self.unix
                .lock()
                .unwrap()
                .clone()
                .ok_or(KernelError::PermissionDenied)
        }
        fn backend(&self) -> &'static str {
            "fake"
        }
    }

    fn inet(proto: InetProto, local: &str, remote: &str, state: u8, inode: u64) -> InetSocket {
        InetSocket {
            proto,
            local: local.parse().unwrap(),
            remote: remote.parse().unwrap(),
            state,
            rx_queue: 3,
            tx_queue: 4,
            uid: 1000,
            inode,
            tcp: None,
        }
    }

    fn tcp(local: &str, remote: &str, state: u8, inode: u64, bytes: u64) -> InetSocket {
        InetSocket {
            tcp: Some(TcpCounters {
                bytes_acked: Some(bytes),
                bytes_received: Some(bytes * 2),
                total_retrans: Some(5),
                rtt_us: Some(1500),
            }),
            ..inet(InetProto::Tcp, local, remote, state, inode)
        }
    }

    fn unix(inode: u64, state: u8, peer: Option<u64>) -> UnixSocket {
        UnixSocket {
            inode,
            sock_type: 1,
            state,
            listening: state == 10,
            path: String::new(),
            peer,
            rx_queue: Some(0),
            tx_queue: None,
        }
    }

    /// A process `pid` (started at tick `pid`) holding sockets `inodes`.
    fn process(fs: &MemoryKernelFs, pid: u32, inodes: &[u64]) {
        let rest = vec!["0"; 49].join(" ");
        let stat = format!("{pid} (p{pid}) S {rest}").replacen(
            " 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0",
            &format!(" 1 1 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 {pid}"),
            1,
        );
        fs.file(&format!("/proc/{pid}/stat"), stat);
        fs.dir(&format!("/proc/{pid}/fd"));
        for (fd, ino) in inodes.iter().enumerate() {
            fs.link(&format!("/proc/{pid}/fd/{fd}"), &format!("socket:[{ino}]"));
        }
    }

    fn collector(fs: MemoryKernelFs, diag: Arc<FakeDiag>, subscribed: bool) -> SocketCollector {
        let subs = if subscribed {
            Subscriptions::all()
        } else {
            Arc::default()
        };
        let mut env = Env::simulated(Arc::new(fs), subs);
        env.diag = diag;
        SocketCollector::new(env)
    }

    fn sample(
        c: &mut SocketCollector,
        secs: u64,
    ) -> Result<(SystemGraph, Option<String>), CollectorError> {
        let s = c.sample(&SampleContext {
            now: Timestamp::from_millis(secs * 1000),
            sequence: secs,
        })?;
        // The process collector creates the processes sockets augment.
        let mut g = SystemGraph::default();
        let mut procs = rtop_core::GraphPatch::new(CollectorId("processes"), secs, Timestamp::ZERO);
        for pid in [100, 200, 300] {
            let id = ProcessIdentity {
                pid,
                start_time_ticks: u64::from(pid),
            };
            procs.node(NodeUpdate::new(EntityKind::Process, id.entity_id()));
        }
        g.apply(procs);
        g.apply(s.patch);
        Ok((g, s.degraded))
    }

    fn from<'a>(g: &'a SystemGraph, s: &'a EntityId) -> impl Iterator<Item = &'a rtop_core::Edge> {
        g.edges().filter(move |e| &e.key.source == s)
    }

    fn sock(g: &SystemGraph, inode: u64) -> &rtop_core::Node {
        g.node(&socket_id("0", inode)).unwrap()
    }

    #[test]
    fn unsubscribed_only_host_counts_are_collected() {
        let fs = MemoryKernelFs::new();
        fs.file(
            "/proc/net/sockstat",
            "sockets: used 9\nTCP: inuse 3 orphan 0 tw 7 alloc 4 mem 1\nUDP: inuse 2 mem 0\n",
        );
        let diag = Arc::new(FakeDiag::default());
        *diag.tcp.lock().unwrap() =
            Some(vec![inet(InetProto::Tcp, "0.0.0.0:22", "0.0.0.0:0", 10, 1)]);
        let (g, _) = sample(&mut collector(fs, diag, false), 1).unwrap();
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(
            (h.f64("sockets_tcp_time_wait"), h.f64("sockets_udp")),
            (Some(7.0), Some(2.0))
        );
        assert_eq!(h.f64("sockets_tcp_listening"), Some(1.0));
        assert_eq!(
            h.metric("sockets_unix").copied(),
            Some(Metric::unavailable(Unavailable::NotCollected))
        );
        assert_eq!(g.nodes_of(EntityKind::Socket).count(), 0);
        // Without sockstat the counts it holds are unsupported.
        let (g, _) = sample(
            &mut collector(MemoryKernelFs::new(), Arc::default(), false),
            1,
        )
        .unwrap();
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(
            h.metric("sockets_udp").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
        // A sockstat line without the wanted key leaves just that count out.
        let fs = MemoryKernelFs::new();
        fs.file(
            "/proc/net/sockstat",
            "TCP: inuse 3 orphan 0\nUDP: inuse 2\n",
        );
        let (g, _) = sample(&mut collector(fs, Arc::default(), false), 1).unwrap();
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(
            (
                h.metric("sockets_tcp_time_wait").copied(),
                h.f64("sockets_udp")
            ),
            (
                Some(Metric::unavailable(Unavailable::Unsupported)),
                Some(2.0)
            )
        );
    }

    #[test]
    fn a_failed_dump_degrades_and_no_dump_at_all_is_unsupported() {
        let e = sample(
            &mut collector(MemoryKernelFs::new(), Arc::default(), true),
            1,
        )
        .unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        let diag = Arc::new(FakeDiag::default());
        *diag.unix.lock().unwrap() = Some(vec![unix(7, 1, None)]);
        let (_, degraded) = sample(&mut collector(MemoryKernelFs::new(), diag, true), 1).unwrap();
        assert_eq!(
            degraded.as_deref(),
            Some("tcp sockets: permission denied; udp sockets: permission denied")
        );
        // Tables that are readable and empty are an idle host, not a failure.
        let diag = Arc::new(FakeDiag::default());
        *diag.tcp.lock().unwrap() = Some(Vec::new());
        *diag.udp.lock().unwrap() = Some(Vec::new());
        *diag.unix.lock().unwrap() = Some(Vec::new());
        let (g, degraded) = sample(&mut collector(MemoryKernelFs::new(), diag, true), 1).unwrap();
        assert_eq!(degraded, None);
        assert_eq!(
            g.node(&EntityId::host()).unwrap().f64("sockets_unix"),
            Some(0.0)
        );
    }

    #[test]
    fn the_descriptor_scan_is_bounded_and_says_so() {
        let fs = MemoryKernelFs::new();
        process(&fs, 100, &[1]);
        for fd in 1..=MAX_FDS_PER_PASS {
            fs.link(&format!("/proc/100/fd/{fd}"), "socket:[1]");
        }
        let diag = Arc::new(FakeDiag::default());
        *diag.tcp.lock().unwrap() =
            Some(vec![inet(InetProto::Tcp, "0.0.0.0:22", "0.0.0.0:0", 10, 1)]);
        *diag.udp.lock().unwrap() = Some(Vec::new());
        *diag.unix.lock().unwrap() = Some(Vec::new());
        let (_, degraded) = sample(&mut collector(fs, diag, true), 1).unwrap();
        assert_eq!(degraded.as_deref(), Some("descriptor scan truncated"));
    }

    #[test]
    fn remote_hosts_are_bounded_but_known_ones_keep_counting() {
        let diag = Arc::new(FakeDiag::default());
        let mut table: Vec<InetSocket> = (0..MAX_REMOTES as u64 + 5)
            .map(|n| {
                let remote = format!("[2001:db8::{n:x}]:443");
                inet(InetProto::Tcp, "192.0.2.1:40000", &remote, 1, n + 1)
            })
            .collect();
        // A second connection to the first host, after the table is full.
        table.push(inet(
            InetProto::Tcp,
            "192.0.2.1:40001",
            "[2001:db8::0]:443",
            1,
            MAX_REMOTES as u64 + 10,
        ));
        *diag.tcp.lock().unwrap() = Some(table);
        *diag.udp.lock().unwrap() = Some(Vec::new());
        *diag.unix.lock().unwrap() = Some(Vec::new());
        let (g, _) = sample(&mut collector(MemoryKernelFs::new(), diag, true), 1).unwrap();
        assert_eq!(g.nodes_of(EntityKind::RemoteEndpoint).count(), MAX_REMOTES);
        let first = g
            .node(&EntityId::new(EntityKind::RemoteEndpoint, "2001:db8::"))
            .unwrap();
        assert_eq!(first.f64("connections"), Some(2.0));
    }

    #[test]
    fn sockets_endpoints_peers_and_owners_join_the_graph() {
        let fs = MemoryKernelFs::new();
        // 777 is a socket no table lists: it is nobody's.
        process(&fs, 100, &[1, 2, 20, 777]);
        process(&fs, 200, &[3, 21]);
        process(&fs, 300, &[]);
        fs.dir("/proc/400/fd");
        fs.fail("/proc/400/fd", KernelError::PermissionDenied);
        let diag = Arc::new(FakeDiag::default());
        let tables = |bytes: u64| {
            vec![
                // 1 and 3 are the two ends of one local connection.
                tcp("10.0.0.5:5000", "10.0.0.5:80", 1, 1, bytes),
                tcp("10.0.0.5:80", "10.0.0.5:5000", 1, 3, bytes),
                // 2 talks to a remote host; 4 and 5 to loopback and to us.
                tcp("10.0.0.5:6000", "192.0.2.9:443", 1, 2, bytes),
                tcp("127.0.0.1:7000", "127.0.0.1:8000", 1, 4, bytes),
                inet(InetProto::Tcp, "10.0.0.5:22", "0.0.0.0:0", 10, 5),
                // A connection attempt for which the kernel gave only some counters.
                InetSocket {
                    tcp: Some(TcpCounters {
                        bytes_acked: Some(bytes),
                        bytes_received: Some(bytes),
                        total_retrans: None,
                        rtt_us: None,
                    }),
                    ..inet(InetProto::Tcp, "10.0.0.5:7777", "192.0.2.77:9", 2, 6)
                },
                // TIME_WAIT: no inode, no node.
                inet(InetProto::Tcp, "10.0.0.5:9", "192.0.2.9:1", 6, 0),
            ]
        };
        *diag.tcp.lock().unwrap() = Some(tables(1000));
        *diag.udp.lock().unwrap() = Some(vec![
            inet(InetProto::Udp, "10.0.0.5:53", "0.0.0.0:0", 7, 10),
            inet(InetProto::Udp, "10.0.0.5:54", "192.0.2.1:53", 1, 11),
        ]);
        *diag.unix.lock().unwrap() = Some(vec![
            unix(20, 3, Some(21)),
            unix(21, 1, Some(20)),
            UnixSocket {
                path: "/run/x.sock".into(),
                ..unix(22, 10, None)
            },
            UnixSocket {
                sock_type: 2,
                ..unix(23, 1, None)
            },
            // Mid-connect, and its peer is not in the table.
            unix(24, 2, Some(9999)),
        ]);
        let mut c = collector(fs, diag.clone(), true);
        let (g, degraded) = sample(&mut c, 1).unwrap();
        assert_eq!(
            degraded.as_deref(),
            Some("socket owners unknown for 1 processes of other users")
        );
        let s1 = sock(&g, 1);
        assert_eq!(s1.text("name"), Some("tcp 10.0.0.5:5000 → 10.0.0.5:80"));
        assert_eq!(
            (s1.text("state"), s1.f64("rx_queue_bytes")),
            (Some("established"), Some(3.0))
        );
        assert_eq!(
            (s1.f64("retransmits_total"), s1.f64("rtt_ms")),
            (Some(5.0), Some(1.5))
        );
        assert_eq!(
            s1.metric("rx_bytes_per_second").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        assert_eq!(
            sock(&g, 5).text("name"),
            Some("tcp 10.0.0.5:22 (listening)")
        );
        assert_eq!(
            sock(&g, 5).metric("rx_bytes_per_second").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
        assert_eq!(
            (sock(&g, 10).text("state"), sock(&g, 11).text("state")),
            (Some("unconnected"), Some("connected"))
        );
        assert_eq!(
            sock(&g, 11).metric("rx_bytes_per_second").copied(),
            Some(Metric::unavailable(Unavailable::NotMeasurable))
        );
        assert!(g.node(&socket_id("0", 0)).is_none());
        let states: Vec<_> = [20, 21, 22, 23]
            .iter()
            .map(|i| sock(&g, *i).text("state"))
            .collect();
        assert_eq!(
            states,
            [
                Some("connected"),
                Some("connected"),
                Some("listen"),
                Some("unconnected")
            ]
        );
        assert_eq!(sock(&g, 24).text("state"), Some("unconnected"));
        assert_eq!(
            g.edges_of(EdgeKind::ConnectedTo)
                .filter(|e| e.key.source == socket_id("0", 24))
                .count(),
            0
        );
        let partial = sock(&g, 6);
        assert_eq!(
            (
                partial.metric("retransmits_total"),
                partial.metric("rtt_ms")
            ),
            (None, None)
        );
        assert_eq!(sock(&g, 22).text("name"), Some("unix /run/x.sock"));
        assert_eq!(sock(&g, 20).text("name"), Some("unix [20]"));
        // Only the remote host is an endpoint.
        let remotes: Vec<_> = g
            .nodes_of(EntityKind::RemoteEndpoint)
            .map(|n| n.text("address").unwrap().to_owned())
            .collect();
        assert_eq!(remotes, ["192.0.2.9"]);
        let connected = |a: u64, b: &EntityId| {
            from(&g, &socket_id("0", a))
                .any(|e| e.key.kind == EdgeKind::ConnectedTo && &e.key.target == b)
        };
        assert!(connected(1, &socket_id("0", 3)) && connected(3, &socket_id("0", 1)));
        assert!(connected(20, &socket_id("0", 21)));
        assert!(connected(
            2,
            &EntityId::new(EntityKind::RemoteEndpoint, "192.0.2.9")
        ));
        // Owners, per-process totals (zero for a process without traffic).
        let p = |pid: u32| {
            ProcessIdentity {
                pid,
                start_time_ticks: u64::from(pid),
            }
            .entity_id()
        };
        assert!(
            from(&g, &p(100))
                .any(|e| e.key.kind == EdgeKind::OwnsSocket && e.key.target == socket_id("0", 2))
        );
        assert_eq!(g.node(&p(100)).unwrap().f64("sockets_open"), Some(3.0));
        assert_eq!(
            g.node(&p(300)).unwrap().f64("tcp_rx_bytes_per_second"),
            Some(0.0)
        );
        // Rates and their sums from the second sample on.
        *diag.tcp.lock().unwrap() = Some(tables(3000));
        let (g, _) = sample(&mut c, 3).unwrap();
        assert_eq!(
            (
                sock(&g, 2).f64("tx_bytes_per_second"),
                sock(&g, 2).f64("rx_bytes_per_second")
            ),
            (Some(1000.0), Some(2000.0))
        );
        let r = g
            .node(&EntityId::new(EntityKind::RemoteEndpoint, "192.0.2.9"))
            .unwrap();
        assert_eq!(
            (r.f64("connections"), r.f64("tx_bytes_per_second")),
            (Some(1.0), Some(1000.0))
        );
        assert_eq!(
            g.node(&p(100)).unwrap().f64("tcp_tx_bytes_per_second"),
            Some(2000.0)
        );
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(
            (
                h.f64("sockets_tcp_established"),
                h.f64("sockets_tcp_listening"),
                h.f64("sockets_unix")
            ),
            (Some(4.0), Some(1.0), Some(5.0))
        );
    }

    #[test]
    fn processes_talking_over_tcp_and_unix_keep_both_in_one_edge() {
        let fs = MemoryKernelFs::new();
        process(&fs, 100, &[1, 20]);
        process(&fs, 200, &[3, 21]);
        let diag = Arc::new(FakeDiag::default());
        let tables = |bytes: u64| {
            vec![
                tcp("10.0.0.5:5000", "10.0.0.5:80", 1, 1, bytes),
                tcp("10.0.0.5:80", "10.0.0.5:5000", 1, 3, bytes),
            ]
        };
        *diag.tcp.lock().unwrap() = Some(tables(1000));
        *diag.udp.lock().unwrap() = Some(Vec::new());
        *diag.unix.lock().unwrap() = Some(vec![unix(20, 3, Some(21)), unix(21, 3, Some(20))]);
        let mut c = collector(fs, diag.clone(), true);
        sample(&mut c, 1).unwrap();
        *diag.tcp.lock().unwrap() = Some(tables(3000));
        let (g, _) = sample(&mut c, 3).unwrap();
        let p = |pid: u32| {
            ProcessIdentity {
                pid,
                start_time_ticks: u64::from(pid),
            }
            .entity_id()
        };
        let comm: Vec<_> = g
            .edges_of(EdgeKind::CommunicatesWith)
            .filter(|e| e.key.source == p(100) && e.key.target == p(200))
            .collect();
        assert_eq!(comm.len(), 1);
        let e = comm[0];
        assert_eq!(
            e.attr("protocol"),
            Some(&rtop_core::Attr::Text("tcp+unix".into()))
        );
        assert_eq!(e.evidence, Evidence::SocketPeerConfirmed);
        assert_eq!(e.metric("sockets").and_then(Metric::as_f64), Some(2.0));
        // The TCP traffic survives the Unix socket's unknown traffic.
        assert_eq!(
            e.metric("tx_bytes_per_second").and_then(Metric::as_f64),
            Some(1000.0)
        );
    }
}
