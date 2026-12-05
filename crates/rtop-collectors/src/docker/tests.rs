// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The collector against a fake Engine API and a simulated kernel.

use super::*;

use rtop_core::{Attr, SystemGraph, Timestamp};
use rtop_linux::MemoryKernelFs;
use serde_json::json;
use std::sync::{Arc, Mutex};

const RUNNING: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const EXITED: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const BROKEN: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const NEVER_RESTARTED: &str = "4444444444444444444444444444444444444444444444444444444444444444";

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
