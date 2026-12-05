// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Docker Engine metadata: names, images, lifecycle, mounts and network.
//!
//! Resource accounting comes from cgroups (see [`crate::cgroups`]); this
//! collector adds what only the daemon knows. It talks HTTP/1.0 over the
//! Engine's Unix socket with strict timeouts and response size limits, and
//! never changes permissions on, or escalates access to, that socket: when
//! it is not readable, containers stay visible from cgroups alone.
//!
//! Volumes report the backing filesystem's capacity, never as if it were
//! the volume's own usage: exclusive per-volume usage is not cheaply
//! measurable and is reported as such.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, ContainerIdentity, ContainerRuntime, EdgeKind, EdgeUpdate, EngineScope, EntityId,
    EntityKind, Evidence, GraphPatch, Metric, NodeUpdate, Scope, Timestamp, Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::{disk, net};
use serde_json::Value;

use crate::{
    Collector, CollectorError, Descriptor, Env, Isolation, LARGE, SMALL, Sample, SampleContext,
};

pub const ID: CollectorId = CollectorId("docker");
const MAX_RESPONSE: usize = 32 << 20;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Minimal Docker Engine API client.
pub trait DockerApi: Send + std::fmt::Debug {
    fn get(&self, path: &str) -> Result<Value, CollectorError>;
}

#[derive(Debug)]
pub struct UnixSocketApi {
    socket: String,
}

impl UnixSocketApi {
    pub fn new(socket: impl Into<String>) -> Self {
        UnixSocketApi {
            socket: socket.into(),
        }
    }
}

fn io_err(e: &std::io::Error) -> CollectorError {
    let reason = match e.kind() {
        std::io::ErrorKind::PermissionDenied => Unavailable::PermissionDenied,
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            Unavailable::Unsupported
        }
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => Unavailable::TimedOut,
        _ => Unavailable::Unsupported,
    };
    CollectorError::new(reason, format!("docker socket: {e}"))
}

impl DockerApi for UnixSocketApi {
    fn get(&self, path: &str) -> Result<Value, CollectorError> {
        let mut s = UnixStream::connect(&self.socket).map_err(|e| io_err(&e))?;
        s.set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| io_err(&e))?;
        s.set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| io_err(&e))?;
        // HTTP/1.0: the daemon closes after the body and never chunks it.
        write!(
            s,
            "GET {path} HTTP/1.0\r\nHost: docker\r\nUser-Agent: rtop\r\n\r\n"
        )
        .map_err(|e| io_err(&e))?;
        let mut body = Vec::new();
        s.take(MAX_RESPONSE as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| io_err(&e))?;
        if body.len() > MAX_RESPONSE {
            return Err(CollectorError::new(
                Unavailable::InvalidData,
                "docker response too large",
            ));
        }
        parse_http_json(&body)
    }
}

/// Splits an HTTP/1.x response and decodes its JSON body.
pub fn parse_http_json(resp: &[u8]) -> Result<Value, CollectorError> {
    let bad = |what: &str| CollectorError::new(Unavailable::InvalidData, format!("docker: {what}"));
    let split = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| bad("no header terminator"))?;
    let head = std::str::from_utf8(&resp[..split]).map_err(|_| bad("non-UTF-8 headers"))?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("no status"))?;
    if status != 200 {
        return Err(CollectorError::new(
            if status == 403 {
                Unavailable::PermissionDenied
            } else {
                Unavailable::InvalidData
            },
            format!("docker: HTTP {status}"),
        ));
    }
    serde_json::from_slice(&resp[split + 4..]).map_err(|_| bad("invalid JSON"))
}

#[derive(Debug, Clone)]
struct Inspected {
    pid: Option<u32>,
    health: Option<String>,
    restarts: Option<u64>,
}

#[derive(Debug)]
pub struct DockerCollector {
    env: Env,
    api: Option<Box<dyn DockerApi>>,
    inspected: HashMap<String, Inspected>,
    rates: RateTracker<(String, bool)>,
}

impl DockerCollector {
    pub fn new(env: Env) -> Self {
        let api = env
            .docker_socket
            .clone()
            .map(|s| Box::new(UnixSocketApi::new(s)) as Box<dyn DockerApi>);
        DockerCollector {
            env,
            api,
            inspected: HashMap::new(),
            rates: RateTracker::new(),
        }
    }

    pub fn with_api(env: Env, api: Box<dyn DockerApi>) -> Self {
        DockerCollector {
            env,
            api: Some(api),
            inspected: HashMap::new(),
            rates: RateTracker::new(),
        }
    }
}

/// The graph id of this host's Docker container `full_id`; `None` for
/// anything but a full id.
pub fn container_id(full_id: &str) -> Option<EntityId> {
    ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, full_id)
        .map(|c| c.entity_id())
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

impl Collector for DockerCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(5),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let api = self.api.as_ref().ok_or_else(|| {
            CollectorError::new(Unavailable::Unsupported, "no Docker socket configured")
        })?;
        let list = api.get("/containers/json?all=1")?;
        let containers = list.as_array().ok_or_else(|| {
            CollectorError::new(Unavailable::InvalidData, "container list is not an array")
        })?;
        let host_mounts = host_mounts(self.env.fs.as_ref());
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Container))
            .complete(Scope::Nodes(EntityKind::Volume))
            .complete(Scope::Edges(EdgeKind::Mounts))
            .complete(Scope::Edges(EdgeKind::BackedBy));
        let mut degraded = Vec::new();
        let mut live = Vec::new();
        self.rates.begin();
        for c in containers {
            let Some((full_id, id)) = s(c, "Id").and_then(|i| Some((i, container_id(i)?))) else {
                continue;
            };
            live.push(full_id.to_owned());
            let state = s(c, "State").unwrap_or("unknown");
            // Inspect a running container once; forget one that stopped.
            if state != "running" {
                self.inspected.remove(full_id);
            } else if !self.inspected.contains_key(full_id) {
                match inspect(api.as_ref(), full_id) {
                    Ok(i) => _ = self.inspected.insert(full_id.to_owned(), i),
                    Err(e) => degraded.push(e.detail),
                }
            }
            let name = c
                .get("Names")
                .and_then(|n| n.get(0))
                .and_then(Value::as_str)
                .unwrap_or(full_id)
                .trim_start_matches('/');
            let mut n = NodeUpdate::new(EntityKind::Container, id.clone())
                .text("name", name)
                .text("image", s(c, "Image").unwrap_or(""))
                .attr("state", state)
                .text("status", s(c, "Status").unwrap_or(""))
                .attr("runtime", "docker")
                .attr("container_id", full_id.to_owned());
            if let Some(info) = self.inspected.get(full_id) {
                let traffic = info.pid.and_then(|pid| {
                    self.env
                        .fs
                        .read_string(&format!("/proc/{pid}/net/dev"), SMALL)
                        .ok()
                });
                n = described(n, info, traffic, &mut self.rates, full_id, ctx.now);
            }
            patch.node(n);
            for m in c
                .get("Mounts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                volume(&mut patch, &id, m, &host_mounts);
            }
        }
        self.rates.sweep();
        self.inspected.retain(|k, _| live.contains(k));
        let degraded = (!degraded.is_empty()).then(|| degraded.join("; "));
        Ok(Sample { patch, degraded })
    }
}

/// Mount points of real filesystems, longest first, so the first that holds
/// a path is the one it lives on.
fn host_mounts(fs: &dyn KernelFs) -> Vec<String> {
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

/// What the Engine API says about a running container.
fn inspect(api: &dyn DockerApi, full_id: &str) -> Result<Inspected, CollectorError> {
    let i = api.get(&format!("/containers/{full_id}/json"))?;
    let st = i.get("State");
    Ok(Inspected {
        pid: st
            .and_then(|s| s.get("Pid"))
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0),
        health: st
            .and_then(|s| s.get("Health"))
            .and_then(|h| s_owned(h, "Status")),
        restarts: i.get("RestartCount").and_then(Value::as_u64),
    })
}

/// A container node with what its inspection gave: health, restarts, and
/// the traffic of its own network namespace (`/proc/<init pid>/net/dev`
/// in `traffic`, loopback excluded).
fn described(
    mut n: NodeUpdate,
    info: &Inspected,
    traffic: Option<String>,
    rates: &mut RateTracker<(String, bool)>,
    full_id: &str,
    now: Timestamp,
) -> NodeUpdate {
    if let Some(h) = &info.health {
        n = n.text("health", h);
    }
    if let Some(r) = info.restarts {
        n.push_metric("restarts_total", Metric::u64(r));
    }
    let Some(pid) = info.pid else {
        return n;
    };
    if let Some(dev) = traffic {
        let (rx, tx) = net::net_dev(&dev)
            .iter()
            .filter(|d| d.name != "lo")
            .fold((0u64, 0u64), |a, d| (a.0 + d.rx_bytes, a.1 + d.tx_bytes));
        for (key, v, sent) in [
            ("network_rx_bytes_per_second", rx, false),
            ("network_tx_bytes_per_second", tx, true),
        ] {
            n.push_metric(
                key,
                rates.metric((full_id.to_owned(), sent), v, now, CounterWidth::Bits64),
            );
        }
    }
    n.attr("init_pid", pid)
}

/// A mount of container `id`: the volume (named, or by its source), the
/// mount, and the host filesystem the volume lives on.
fn volume(patch: &mut GraphPatch, id: &EntityId, m: &Value, host_mounts: &[String]) {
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
            Evidence::KernelConfirmed,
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

fn s_owned(v: &Value, k: &str) -> Option<String> {
    s(v, k).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_responses_are_validated() {
        assert_eq!(
            parse_http_json(b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n[1]")
                .unwrap(),
            serde_json::json!([1])
        );
        assert_eq!(
            parse_http_json(b"HTTP/1.0 403 Forbidden\r\n\r\n{}")
                .unwrap_err()
                .reason,
            Unavailable::PermissionDenied
        );
        assert_eq!(
            parse_http_json(b"HTTP/1.0 500 Oops\r\n\r\n{}")
                .unwrap_err()
                .reason,
            Unavailable::InvalidData
        );
        assert!(parse_http_json(b"garbage").is_err());
        assert!(parse_http_json(b"HTTP/1.0 200 OK\r\n\r\n{bad").is_err());
    }

    use rtop_core::{Attr, SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const RUNNING: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const EXITED: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const BROKEN: &str = "3333333333333333333333333333333333333333333333333333333333333333";
    const NEVER_RESTARTED: &str =
        "4444444444444444444444444444444444444444444444444444444444444444";

    /// The Engine API: the container list, and inspections by id.
    #[derive(Debug, Default)]
    struct FakeApi {
        list: Mutex<Value>,
        inspections: Mutex<u32>,
    }

    impl DockerApi for Arc<FakeApi> {
        fn get(&self, path: &str) -> Result<Value, CollectorError> {
            if path.starts_with("/containers/json") {
                return Ok(self.list.lock().unwrap().clone());
            }
            *self.inspections.lock().unwrap() += 1;
            if path.contains(BROKEN) {
                return Err(CollectorError::new(
                    Unavailable::PermissionDenied,
                    "inspect refused",
                ));
            }
            if path.contains(NEVER_RESTARTED) {
                return Ok(json!({"State": {"Pid": 4322}}));
            }
            Ok(json!({"State": {"Pid": 4321, "Health": {"Status": "healthy"}}, "RestartCount": 2}))
        }
    }

    fn container(id: &str, state: &str, mounts: Value) -> Value {
        json!({"Id": id, "Names": ["/web"], "Image": "nginx", "State": state, "Status": "Up", "Mounts": mounts})
    }

    fn sample(c: &mut DockerCollector, secs: u64) -> (SystemGraph, Option<String>) {
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(secs * 1000),
                sequence: secs,
            })
            .unwrap();
        let mut g = SystemGraph::default();
        // Filesystems the volumes may sit on, as the filesystem collector sees them.
        let mut mounts = rtop_core::GraphPatch::new(CollectorId("fs"), secs, Timestamp::ZERO);
        for mp in ["/", "/data"] {
            mounts.node(NodeUpdate::new(
                EntityKind::Mount,
                crate::filesystems::mount_id(mp),
            ));
        }
        g.apply(mounts);
        g.apply(s.patch);
        (g, s.degraded)
    }

    #[test]
    fn containers_volumes_and_their_backing_filesystems_join_the_graph() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/proc/self/mountinfo", "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n23 22 8:2 / /data rw - xfs /dev/sda2 rw\n24 22 0:5 / /proc rw - proc proc rw\n");
        fs.file("/proc/4321/net/dev", "h1\nh2\n    lo: 500 1 0 0 0 0 0 0 500 1 0 0 0 0 0 0\n  eth0: 1000 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0\n");
        let api = Arc::new(FakeApi::default());
        let mounts = json!([
            {"Type": "volume", "Name": "pgdata", "Source": "/data/docker/volumes/pgdata", "Destination": "/var/lib/pg", "RW": false},
            {"Type": "bind", "Name": "", "Source": "/database/x", "Destination": "/x"},
            {"Type": "tmpfs", "Destination": "/tmp"},
            {"Type": "volume", "Name": "scratch", "Source": "", "Destination": "/scratch"}
        ]);
        *api.list.lock().unwrap() = json!([
            container(RUNNING, "running", mounts),
            container(EXITED, "exited", json!([])),
            container(BROKEN, "running", json!([])),
            container(NEVER_RESTARTED, "running", json!([])),
            {"Names": ["/no-id"]}
        ]);
        let env = Env::simulated(fs.clone(), Arc::default());
        let mut c = DockerCollector::with_api(env, Box::new(api.clone()));
        let (g, degraded) = sample(&mut c, 1);
        assert_eq!(degraded.as_deref(), Some("inspect refused"));
        assert_eq!(g.nodes_of(EntityKind::Container).count(), 4);
        // A container that never restarted reports no restart counter.
        let calm = g.node(&container_id(NEVER_RESTARTED).unwrap()).unwrap();
        assert_eq!(
            (calm.metric("restarts_total"), calm.attr("init_pid")),
            (None, Some(&Attr::UInt(4322)))
        );
        let web = g.node(&container_id(RUNNING).unwrap()).unwrap();
        assert_eq!(
            (web.text("name"), web.text("image"), web.text("health")),
            (Some("web"), Some("nginx"), Some("healthy"))
        );
        assert_eq!(
            (web.f64("restarts_total"), web.attr("init_pid")),
            (Some(2.0), Some(&Attr::UInt(4321)))
        );
        assert_eq!(
            web.metric("network_rx_bytes_per_second").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        let exited = g.node(&container_id(EXITED).unwrap()).unwrap();
        assert_eq!(
            (exited.text("health"), exited.attr("init_pid")),
            (None, None)
        );
        // Volumes: named, or by their source; nameless ones are skipped.
        let pg = EntityId::new(EntityKind::Volume, "pgdata");
        assert_eq!(g.node(&pg).unwrap().text("mount_type"), Some("volume"));
        assert!(
            g.node(&EntityId::new(EntityKind::Volume, "/database/x"))
                .is_some()
        );
        assert_eq!(g.nodes_of(EntityKind::Volume).count(), 3);
        // A volume with no host path is not backed by any filesystem.
        let scratch = EntityId::new(EntityKind::Volume, "scratch");
        assert_eq!(g.outgoing(&scratch).count(), 0);
        let edge = |kind, from: &EntityId| {
            g.edges_of(kind)
                .find(|e| &e.key.source == from)
                .map(|e| e.key.target.clone())
        };
        assert_eq!(
            edge(EdgeKind::BackedBy, &pg),
            Some(crate::filesystems::mount_id("/data"))
        );
        // /database is not under /data: it is backed by the root.
        let x = EntityId::new(EntityKind::Volume, "/database/x");
        assert_eq!(
            edge(EdgeKind::BackedBy, &x),
            Some(crate::filesystems::mount_id("/"))
        );
        let ro = g
            .edges_of(EdgeKind::Mounts)
            .find(|e| e.key.target == pg)
            .unwrap();
        assert_eq!(ro.attr("read_write"), Some(&Attr::Bool(false)));
        // Inspection is cached while running; rates from the second sample.
        let inspected = *api.inspections.lock().unwrap();
        fs.file(
            "/proc/4321/net/dev",
            "h1\nh2\n  eth0: 3000 1 0 0 0 0 0 0 2500 1 0 0 0 0 0 0\n",
        );
        let (g, _) = sample(&mut c, 3);
        assert_eq!(
            *api.inspections.lock().unwrap(),
            inspected + 1,
            "only the refused one again"
        );
        let web = g.node(&container_id(RUNNING).unwrap()).unwrap();
        assert_eq!(
            (
                web.f64("network_rx_bytes_per_second"),
                web.f64("network_tx_bytes_per_second")
            ),
            (Some(1000.0), Some(250.0))
        );
    }

    /// Serves one request on a fresh socket with `reply`, then closes.
    fn serve_once(name: &str, reply: impl FnOnce() -> Vec<u8> + Send + 'static) -> String {
        let path = std::env::temp_dir().join(format!("rtop-docker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = [0u8; 256];
            let _ = conn.read(&mut request);
            // The client may stop reading an oversized reply early.
            let _ = conn.write_all(&reply());
        });
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn the_socket_client_decodes_replies_and_refuses_oversized_ones() {
        let ok = serve_once("ok", || b"HTTP/1.0 200 OK\r\n\r\n{\"a\":1}".to_vec());
        assert_eq!(
            UnixSocketApi::new(ok).get("/info").unwrap(),
            json!({"a": 1})
        );
        let huge = serve_once("huge", || {
            let mut reply = b"HTTP/1.0 200 OK\r\n\r\n".to_vec();
            reply.resize(MAX_RESPONSE + 4096, b' ');
            reply
        });
        let e = UnixSocketApi::new(huge).get("/info").unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::InvalidData, "docker response too large")
        );
    }

    #[test]
    fn without_a_socket_or_a_list_the_collector_says_why() {
        let env = Env::simulated(Arc::new(MemoryKernelFs::new()), Arc::default());
        let e = DockerCollector::new(env.clone())
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 1,
            })
            .unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        let api = Arc::new(FakeApi::default());
        *api.list.lock().unwrap() = json!({"message": "not a list"});
        let e = DockerCollector::with_api(env, Box::new(api))
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 1,
            })
            .unwrap_err();
        assert_eq!(e.reason, Unavailable::InvalidData);
    }
}
