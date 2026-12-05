// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The engine, image, volume and network inventory against a scripted daemon.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rtop_core::{Attr, EdgeKind, EntityId, EntityKind, Evidence, Metric, SystemGraph, Timestamp};
use rtop_linux::MemoryKernelFs;
use rtop_linux::docker::{DockerError, DockerRead, ReadRequest};
use serde_json::{Value, json};

use super::inventory::{DockerInventoryCollector, engine_id, image_id, network_id, volume_id};
use crate::{Collector, Env, SampleContext};

const IMAGE: &str = "aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11";
const UNUSED: &str = "bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22";
const NET: &str = "cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33";
const BRIDGE: &str = "dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44dd44";

/// Replies by request path; a missing one is refused.
#[derive(Debug, Default)]
struct Scripted(Mutex<HashMap<String, Value>>);

impl Scripted {
    fn set(&self, request: ReadRequest, reply: Value) {
        self.0.lock().unwrap().insert(request.path(), reply);
    }
}

impl DockerRead for Scripted {
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError> {
        let reply = self.0.lock().unwrap().get(&request.path()).cloned();
        reply
            .map(|v| v.to_string().into_bytes())
            .ok_or_else(|| DockerError::PermissionDenied("refused".into()))
    }
}

fn daemon() -> Arc<Scripted> {
    let d = Arc::new(Scripted::default());
    d.set(
        ReadRequest::Version,
        json!({"Version": "27.3.1", "ApiVersion": "1.47", "Os": "linux", "Arch": "amd64"}),
    );
    d.set(
        ReadRequest::Info,
        json!({"Name": "never-published", "ContainersRunning": 3, "ContainersPaused": 0,
               "ContainersStopped": 1, "Images": 2, "Driver": "overlay2", "CgroupDriver": "systemd",
               "SecurityOptions": ["name=seccomp,profile=builtin", "name=rootless"]}),
    );
    d.set(
        ReadRequest::Images,
        json!([
            {"Id": format!("sha256:{IMAGE}"), "RepoTags": ["postgres:17", "postgres:latest"],
             "RepoDigests": ["postgres@sha256:0123"], "Created": 1700000000, "Size": 453000000},
            {"Id": format!("sha256:{UNUSED}"), "RepoTags": [], "Created": 1600000000, "Size": 1000},
            {"Id": "sha256:short", "RepoTags": ["bad:id"]},
        ]),
    );
    d.set(
        ReadRequest::Volumes,
        json!({"Volumes": [
            {"Name": "db-data", "Driver": "local", "Scope": "local",
             "Mountpoint": "/data/docker/volumes/db-data/_data"},
            {"Name": "remote", "Driver": "nfs", "Scope": "local", "Mountpoint": ""},
            {"Name": "../escape", "Driver": "local"},
        ], "Warnings": null}),
    );
    d.set(
        ReadRequest::Networks,
        json!([
            {"Name": "bridge", "Id": BRIDGE, "Driver": "bridge", "Scope": "local", "Internal": false,
             "IPAM": {"Config": [{"Subnet": "172.17.0.0/16", "Gateway": "172.17.0.1"}]},
             "Options": {"com.docker.network.bridge.name": "docker0"}},
            {"Name": "example_default", "Id": NET, "Driver": "bridge", "Scope": "local", "Internal": true,
             "IPAM": {"Config": [{"Subnet": "172.18.0.0/16"}, {"Subnet": "fd00::/64"}]}},
        ]),
    );
    d
}

fn sample(d: Arc<Scripted>) -> (SystemGraph, Option<String>) {
    let fs = Arc::new(MemoryKernelFs::new());
    fs.file(
        "/proc/self/mountinfo",
        "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n23 22 8:2 / /data rw - xfs /dev/sda2 rw\n",
    );
    let env = Env {
        docker: Ok(d),
        ..Env::simulated(fs, Arc::default())
    };
    let s = DockerInventoryCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::from_millis(1000),
            sequence: 1,
        })
        .unwrap();
    let mut g = SystemGraph::default();
    g.apply(s.patch);
    (g, s.degraded)
}

fn edge(g: &SystemGraph, kind: EdgeKind, from: &EntityId) -> Option<(EntityId, Evidence)> {
    g.edges_of(kind)
        .find(|e| &e.key.source == from)
        .map(|e| (e.key.target.clone(), e.evidence))
}

#[test]
fn the_engine_its_images_volumes_and_networks_join_the_graph() {
    let (g, degraded) = sample(daemon());
    assert_eq!(degraded, None);
    let engine = g.node(&engine_id()).unwrap();
    assert_eq!(engine.id.to_string(), "container_engine:docker:local");
    assert_eq!(
        (
            engine.text("version"),
            engine.text("api_version"),
            engine.text("storage_driver")
        ),
        (Some("27.3.1"), Some("1.47"), Some("overlay2"))
    );
    assert_eq!(engine.attr("rootless"), Some(&Attr::Bool(true)));
    assert_eq!(
        (
            engine.f64("containers_running"),
            engine.f64("containers_stopped"),
            engine.f64("images")
        ),
        (Some(3.0), Some(1.0), Some(2.0))
    );
    // The daemon's host name is the host's, not published twice.
    assert_eq!(engine.text("name"), Some("docker"));

    // Images are known by their content id; tags are names, not identity.
    let pg = g.node(&image_id(IMAGE).unwrap()).unwrap();
    assert_eq!(
        (pg.text("name"), pg.text("tags"), pg.text("digest")),
        (
            Some("postgres:17"),
            Some("postgres:17, postgres:latest"),
            Some("postgres@sha256:0123")
        )
    );
    assert_eq!(
        pg.metric("image_size_bytes"),
        Some(&Metric::u64(453_000_000))
    );
    assert_eq!(pg.attr("created"), Some(&Attr::UInt(1_700_000_000)));
    let untagged = g.node(&image_id(UNUSED).unwrap()).unwrap();
    assert_eq!(untagged.text("name"), Some("<none>"));
    assert_eq!(
        g.nodes_of(EntityKind::ContainerImage).count(),
        2,
        "an id that is not sha256 is skipped"
    );

    // Every volume the daemon knows, mounted or not, on the filesystem that holds it.
    let db = volume_id("db-data").unwrap();
    assert_eq!(db.to_string(), "volume:docker:local:db-data");
    let v = g.node(&db).unwrap();
    assert_eq!(
        (v.text("driver"), v.text("mountpoint")),
        (Some("local"), Some("/data/docker/volumes/db-data/_data"))
    );
    assert_eq!(
        v.metric("exclusive_bytes"),
        Some(&Metric::unavailable(rtop_core::Unavailable::NotMeasurable))
    );
    assert_eq!(
        edge(&g, EdgeKind::BackedBy, &db),
        Some((crate::filesystems::mount_id("/data"), Evidence::Inferred))
    );
    assert_eq!(
        edge(&g, EdgeKind::BackedBy, &volume_id("remote").unwrap()),
        None
    );
    assert_eq!(volume_id("../escape"), None);
    assert_eq!(g.nodes_of(EntityKind::Volume).count(), 2);

    // Networks, and the Linux bridge the daemon says carries one.
    let bridge = g.node(&network_id(BRIDGE).unwrap()).unwrap();
    assert_eq!(
        (
            bridge.text("name"),
            bridge.text("driver"),
            bridge.text("subnets"),
            bridge.text("gateways")
        ),
        (
            Some("bridge"),
            Some("bridge"),
            Some("172.17.0.0/16"),
            Some("172.17.0.1")
        )
    );
    assert_eq!(
        edge(&g, EdgeKind::BackedBy, &bridge.id),
        Some((
            crate::network::interface_id("docker0"),
            Evidence::RuntimeReported
        ))
    );
    let app = g.node(&network_id(NET).unwrap()).unwrap();
    assert_eq!(
        (
            app.attr("internal"),
            app.text("subnets"),
            app.text("gateways")
        ),
        (
            Some(&Attr::Bool(true)),
            Some("172.18.0.0/16, fd00::/64"),
            None
        )
    );
}

#[test]
fn a_refused_inventory_keeps_the_rest_and_says_which() {
    let d = daemon();
    d.0.lock().unwrap().remove(&ReadRequest::Images.path());
    let (g, degraded) = sample(d);
    assert_eq!(
        degraded.as_deref(),
        Some("images: docker refused access: refused")
    );
    assert_eq!(g.nodes_of(EntityKind::ContainerImage).count(), 0);
    assert_eq!(g.nodes_of(EntityKind::Volume).count(), 2);
    assert!(g.node(&engine_id()).is_some());
}

#[test]
fn without_an_engine_nothing_is_claimed() {
    let d = daemon();
    d.0.lock().unwrap().remove(&ReadRequest::Version.path());
    let fs = Arc::new(MemoryKernelFs::new());
    let env = Env {
        docker: Ok(d),
        ..Env::simulated(fs, Arc::default())
    };
    let e = DockerInventoryCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::ZERO,
            sequence: 1,
        })
        .unwrap_err();
    assert_eq!(e.reason, rtop_core::Unavailable::PermissionDenied);
}
