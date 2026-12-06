// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The collector against a fake Engine API and a simulated kernel.

use super::*;

use rtop_core::{Attr, EventCategory, Severity, SystemGraph, Timestamp};
use rtop_linux::MemoryKernelFs;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const RUNNING: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const EXITED: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const BROKEN: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const NEVER_RESTARTED: &str = "4444444444444444444444444444444444444444444444444444444444444444";
/// rtop's own network namespace.
const HOST_NET: &str = "4026531840";
const NET_ID: &str = "cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33";

/// The Engine API: the container list, and inspections by id.
#[derive(Debug, Default)]
struct FakeApi {
    list: Mutex<Value>,
    inspect: Mutex<HashMap<String, Value>>,
    inspections: Mutex<u32>,
    /// Events by the `since` of the request that gets them, and the windows asked for.
    events: Mutex<HashMap<i64, Vec<Value>>>,
    windows: Mutex<Vec<(i64, i64)>>,
}

impl FakeApi {
    fn running(&self, ids: &[&str]) {
        let list = ids.iter().map(|id| container(id, "running", json!([])));
        *self.list.lock().unwrap() = Value::Array(list.collect());
    }

    fn answer(&self, id: &str, pid: u32, health: Option<&str>, restarts: u64) {
        let mut state = json!({"Pid": pid});
        if let Some(h) = health {
            state["Health"] = json!({"Status": h});
        }
        let reply = json!({"State": state, "RestartCount": restarts});
        self.inspect.lock().unwrap().insert(id.to_owned(), reply);
    }
}

impl DockerRead for FakeApi {
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError> {
        let reply = match request {
            ReadRequest::Containers => self.list.lock().unwrap().clone(),
            ReadRequest::InspectContainer(id) => {
                *self.inspections.lock().unwrap() += 1;
                let found = self.inspect.lock().unwrap().get(id.as_str()).cloned();
                found.ok_or_else(|| DockerError::PermissionDenied("inspect refused".into()))?
            }
            ReadRequest::Events { since, until } => {
                self.windows.lock().unwrap().push((*since, *until));
                let found = self.events.lock().unwrap().get(since).cloned();
                let lines: Vec<String> = found
                    .unwrap_or_default()
                    .iter()
                    .map(Value::to_string)
                    .collect();
                return Ok(lines.join("\n").into_bytes());
            }
            other => panic!("unexpected {other:?}"),
        };
        Ok(reply.to_string().into_bytes())
    }
}

fn container(id: &str, state: &str, mounts: Value) -> Value {
    json!({"Id": id, "Names": ["/web"], "Image": "nginx", "State": state, "Status": "Up", "Mounts": mounts})
}

fn stat_line(pid: u32, start: u64) -> String {
    format!(
        "{pid} (init) S 1 {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start} 1000 10 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n"
    )
}

/// A container's init process: its start time, the container's cgroup, its
/// network namespace and that namespace's traffic.
fn init(fs: &MemoryKernelFs, pid: u32, start: u64, id: &str, netns: &str, rx: u64, tx: u64) {
    fs.file(&format!("/proc/{pid}/stat"), stat_line(pid, start));
    fs.file(
        &format!("/proc/{pid}/cgroup"),
        format!("0::/system.slice/docker-{id}.scope\n"),
    );
    fs.link(&format!("/proc/{pid}/ns/net"), &format!("net:[{netns}]"));
    fs.file(
        &format!("/proc/{pid}/net/dev"),
        format!("h1\nh2\n    lo: 500 1 0 0 0 0 0 0 500 1 0 0 0 0 0 0\n  eth0: {rx} 1 0 0 0 0 0 0 {tx} 1 0 0 0 0 0 0\n"),
    );
}

fn machine() -> (Arc<MemoryKernelFs>, Arc<FakeApi>, DockerCollector) {
    let fs = Arc::new(MemoryKernelFs::new());
    fs.link("/proc/self/ns/net", &format!("net:[{HOST_NET}]"));
    let api = Arc::new(FakeApi::default());
    let env = Env {
        docker: Ok(api.clone()),
        ..Env::simulated(fs.clone(), Arc::default())
    };
    (fs, api, DockerCollector::new(env))
}

fn patch(c: &mut DockerCollector, secs: u64) -> Sample {
    c.sample(&SampleContext {
        now: Timestamp::from_millis(secs * 1000),
        sequence: secs,
    })
    .unwrap()
}

fn sample(c: &mut DockerCollector, secs: u64) -> (SystemGraph, Option<String>) {
    let s = patch(c, secs);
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

/// Samples into one graph that lives across samples, as rtop's does.
fn into(g: &mut SystemGraph, c: &mut DockerCollector, secs: u64) -> Option<String> {
    let s = patch(c, secs);
    g.apply(s.patch);
    s.degraded
}

fn node<'g>(g: &'g SystemGraph, id: &str) -> &'g rtop_core::Node {
    g.node(&container_id(id).unwrap()).unwrap()
}

fn rates(n: &rtop_core::Node) -> (Option<Metric>, Option<Metric>) {
    (
        n.metric("network_rx_bytes_per_second").copied(),
        n.metric("network_tx_bytes_per_second").copied(),
    )
}

#[test]
fn containers_volumes_and_their_backing_filesystems_join_the_graph() {
    let (fs, api, mut c) = machine();
    fs.file("/proc/self/mountinfo", "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n23 22 8:2 / /data rw - xfs /dev/sda2 rw\n24 22 0:5 / /proc rw - proc proc rw\n");
    init(&fs, 4321, 10, RUNNING, "4026532001", 1000, 2000);
    init(&fs, 4322, 11, NEVER_RESTARTED, "4026532002", 0, 0);
    api.answer(RUNNING, 4321, Some("healthy"), 2);
    api.inspect
        .lock()
        .unwrap()
        .insert(NEVER_RESTARTED.into(), json!({"State": {"Pid": 4322}}));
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
        {"Names": ["/no-id"]},
        {"Id": "abc", "Names": ["/short-id"]}
    ]);
    let (g, degraded) = sample(&mut c, 1);
    assert_eq!(
        degraded.as_deref(),
        Some("docker refused access: inspect refused")
    );
    // Neither a missing nor a partial id names a container.
    assert_eq!(g.nodes_of(EntityKind::Container).count(), 4);
    // A container that never restarted reports no restart counter.
    let calm = node(&g, NEVER_RESTARTED);
    assert_eq!(
        (calm.metric("restarts_total"), calm.attr("init_pid")),
        (None, Some(&Attr::UInt(4322)))
    );
    let web = node(&g, RUNNING);
    assert_eq!(
        (web.text("name"), web.text("image"), web.text("health")),
        (Some("web"), Some("nginx"), Some("healthy"))
    );
    assert_eq!(
        (web.f64("restarts_total"), web.attr("init_pid")),
        (Some(2.0), Some(&Attr::UInt(4321)))
    );
    assert_eq!(
        rates(web).0,
        Some(Metric::unavailable(Unavailable::Pending))
    );
    let exited = node(&g, EXITED);
    assert_eq!(
        (exited.text("health"), exited.attr("init_pid")),
        (None, None)
    );
    // Every mount is an entity of the container, with its own options.
    let web_id = container_id(RUNNING).unwrap();
    let at = |dest: &str| mounts::mount_id(&web_id, dest);
    let mut contained: Vec<EntityId> = g
        .edges_of(EdgeKind::Contains)
        .filter(|e| e.key.source == web_id)
        .map(|e| e.key.target.clone())
        .collect();
    contained.sort();
    let mut want = ["/var/lib/pg", "/x", "/tmp", "/scratch"].map(at);
    want.sort();
    assert_eq!(contained, want);
    let pg = g.node(&at("/var/lib/pg")).unwrap();
    assert_eq!(
        (pg.text("mount_type"), pg.attr("read_write")),
        (Some("volume"), Some(&Attr::Bool(false)))
    );
    let backed = |dest: &str| {
        g.edges_of(EdgeKind::BackedBy)
            .find(|e| e.key.source == at(dest))
            .map(|e| (e.key.target.clone(), e.evidence))
    };
    // A named volume backs its mount: the daemon says so, the kernel was not asked.
    let pgdata = inventory::volume_id("pgdata").unwrap();
    assert_eq!(
        backed("/var/lib/pg"),
        Some((pgdata, Evidence::RuntimeReported))
    );
    assert_eq!(
        backed("/scratch").map(|b| b.0),
        inventory::volume_id("scratch")
    );
    // A bind mount lives on the host filesystem holding its source: /database is
    // not under /data, so it is the root.
    assert_eq!(
        backed("/x"),
        Some((crate::filesystems::mount_id("/"), Evidence::Inferred))
    );
    assert_eq!(backed("/tmp"), None);
    // Volumes themselves are the engine inventory's.
    assert_eq!(g.nodes_of(EntityKind::Volume).count(), 0);
    // Inspection is kept while the container runs; rates from the second sample.
    let inspected = *api.inspections.lock().unwrap();
    init(&fs, 4321, 10, RUNNING, "4026532001", 3000, 2500);
    let (g, _) = sample(&mut c, 3);
    assert_eq!(
        *api.inspections.lock().unwrap(),
        inspected + 1,
        "only the refused one again"
    );
    assert_eq!(
        rates(node(&g, RUNNING)),
        (Some(Metric::f64(1000.0)), Some(Metric::f64(250.0)))
    );
}

#[test]
fn a_stopped_container_keeps_no_health_or_init_process() {
    let (fs, api, mut c) = machine();
    init(&fs, 100, 5, RUNNING, "4026532001", 0, 0);
    api.answer(RUNNING, 100, Some("healthy"), 1);
    api.running(&[RUNNING]);
    let mut g = SystemGraph::default();
    into(&mut g, &mut c, 1);
    assert_eq!(node(&g, RUNNING).text("health"), Some("healthy"));
    *api.list.lock().unwrap() = json!([container(RUNNING, "exited", json!([]))]);
    into(&mut g, &mut c, 3);
    let n = node(&g, RUNNING);
    assert_eq!(n.text("state"), Some("exited"));
    assert_eq!(
        (
            n.text("health"),
            n.attr("init_pid"),
            n.metric("restarts_total")
        ),
        (None, None, None)
    );
    assert_eq!(rates(n), (None, None));
}

#[test]
fn a_restart_nobody_saw_stop_is_noticed_by_its_init_process() {
    let (fs, api, mut c) = machine();
    init(&fs, 100, 5, RUNNING, "4026532001", 0, 0);
    api.answer(RUNNING, 100, Some("healthy"), 1);
    api.running(&[RUNNING]);
    let mut g = SystemGraph::default();
    into(&mut g, &mut c, 1);
    // Restarted between samples: the old init process is gone, a new one runs.
    fs.remove("/proc/100");
    init(&fs, 200, 900, RUNNING, "4026532009", 0, 0);
    api.answer(RUNNING, 200, Some("starting"), 2);
    into(&mut g, &mut c, 3);
    let n = node(&g, RUNNING);
    assert_eq!(
        (
            n.attr("init_pid"),
            n.text("health"),
            n.f64("restarts_total")
        ),
        (Some(&Attr::UInt(200)), Some("starting"), Some(2.0))
    );
    // Restarted again, and its new init process got the old PID back.
    fs.remove("/proc/200");
    init(&fs, 100, 1800, RUNNING, "4026532010", 0, 0);
    api.answer(RUNNING, 100, Some("starting"), 3);
    into(&mut g, &mut c, 5);
    assert_eq!(node(&g, RUNNING).f64("restarts_total"), Some(3.0));
}

#[test]
fn a_running_containers_inspection_is_refreshed() {
    let (fs, api, mut c) = machine();
    init(&fs, 100, 5, RUNNING, "4026532001", 0, 0);
    api.answer(RUNNING, 100, Some("starting"), 0);
    api.running(&[RUNNING]);
    let mut g = SystemGraph::default();
    into(&mut g, &mut c, 1);
    api.answer(RUNNING, 100, Some("healthy"), 0);
    into(&mut g, &mut c, 3);
    assert_eq!(node(&g, RUNNING).text("health"), Some("starting"));
    into(&mut g, &mut c, 1 + REINSPECT.as_secs());
    assert_eq!(node(&g, RUNNING).text("health"), Some("healthy"));
}

#[test]
fn an_init_process_outside_the_containers_cgroup_is_not_trusted() {
    let (fs, api, mut c) = machine();
    init(&fs, 100, 5, RUNNING, "4026532001", 0, 0);
    // The daemon names a PID that, by now, is some other process.
    fs.file("/proc/100/cgroup", "0::/user.slice/session-1.scope\n");
    api.answer(RUNNING, 100, Some("healthy"), 0);
    api.running(&[RUNNING]);
    let (g, degraded) = sample(&mut c, 1);
    let n = node(&g, RUNNING);
    assert_eq!(
        (n.attr("init_pid"), n.text("health")),
        (None, Some("healthy"))
    );
    let unknown = Some(Metric::unavailable(Unavailable::NotMeasurable));
    assert_eq!(rates(n), (unknown, unknown));
    assert_eq!(
        degraded.as_deref(),
        Some("init process of 111111111111 is not in the container")
    );
}

#[test]
fn shared_and_host_network_namespaces_carry_their_own_traffic() {
    let (fs, api, mut c) = machine();
    const A: &str = RUNNING;
    const B: &str = NEVER_RESTARTED;
    const HOSTNET: &str = EXITED;
    const SOLO: &str = BROKEN;
    // A and B share a namespace (B joined A's network), HOSTNET uses rtop's own.
    for (id, pid, ns) in [
        (A, 10, "4026532100"),
        (B, 11, "4026532100"),
        (HOSTNET, 12, HOST_NET),
        (SOLO, 13, "4026532200"),
    ] {
        init(&fs, pid, 7, id, ns, 1000, 1000);
        api.answer(id, pid, None, 0);
    }
    api.running(&[A, B, HOSTNET, SOLO]);
    let mut g = SystemGraph::default();
    into(&mut g, &mut c, 1);
    for (pid, ns) in [
        (10, "4026532100"),
        (11, "4026532100"),
        (12, HOST_NET),
        (13, "4026532200"),
    ] {
        let id = [A, B, HOSTNET, SOLO][pid as usize - 10];
        init(&fs, pid, 7, id, ns, 3000, 1500);
    }
    into(&mut g, &mut c, 3);
    let shared = EntityId::new(EntityKind::NetNamespace, "4026532100");
    let solo = EntityId::new(EntityKind::NetNamespace, "4026532200");
    let host = EntityId::new(EntityKind::NetNamespace, HOST_NET);
    let member = |c: &str| {
        let from = container_id(c).unwrap();
        g.edges_of(EdgeKind::MemberOf)
            .find(|e| e.key.source == from)
            .map(|e| (e.key.target.clone(), e.evidence))
    };
    assert_eq!(member(A), Some((shared.clone(), Evidence::KernelConfirmed)));
    assert_eq!(member(B), Some((shared.clone(), Evidence::KernelConfirmed)));
    assert_eq!(member(HOSTNET).map(|m| m.0), Some(host.clone()));
    // The namespace's traffic is the namespace's, counted once.
    let measured = (Some(Metric::f64(1000.0)), Some(Metric::f64(250.0)));
    assert_eq!(rates(g.node(&shared).unwrap()), measured);
    assert_eq!(rates(g.node(&solo).unwrap()), measured);
    // A container alone in its namespace has that traffic; a shared one, or the
    // host's, is no single container's.
    assert_eq!(rates(node(&g, SOLO)), measured);
    let unknown = Some(Metric::unavailable(Unavailable::NotMeasurable));
    for c in [A, B, HOSTNET] {
        assert_eq!(rates(node(&g, c)), (unknown, unknown), "{c}");
    }
    // The host's own traffic is the network collector's: no rates here.
    assert_eq!(rates(g.node(&host).unwrap()), (None, None));
    assert_eq!(
        g.node(&shared).unwrap().attr("containers"),
        Some(&Attr::UInt(2))
    );
}

#[test]
fn inspections_per_sample_are_bounded_and_the_rest_follow() {
    let (fs, api, mut c) = machine();
    let ids: Vec<String> = (0..20).map(|i| format!("{i:064x}")).collect();
    for (i, id) in ids.iter().enumerate() {
        let pid = 1000 + i as u32;
        init(&fs, pid, 5, id, "4026532001", 0, 0);
        api.answer(id, pid, Some("healthy"), 0);
    }
    api.running(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    let mut g = SystemGraph::default();
    let healthy = |g: &SystemGraph| {
        g.nodes_of(EntityKind::Container)
            .filter(|n| n.text("health").is_some())
            .count()
    };
    let deferred = into(&mut g, &mut c, 1);
    assert_eq!(healthy(&g), MAX_INSPECTIONS);
    assert_eq!(
        deferred,
        Some(format!(
            "{} container inspections deferred",
            20 - MAX_INSPECTIONS
        ))
    );
    // Every container is listed meanwhile, inspected or not.
    assert_eq!(g.nodes_of(EntityKind::Container).count(), 20);
    let mut secs = 1;
    while healthy(&g) < 20 {
        secs += 2;
        into(&mut g, &mut c, secs);
        assert!(secs < 20, "inspections never finish");
    }
    assert_eq!(*api.inspections.lock().unwrap(), 20);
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
    let env = Env {
        docker: Ok(api),
        ..env
    };
    let e = DockerCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::ZERO,
            sequence: 1,
        })
        .unwrap_err();
    assert_eq!(e.reason, Unavailable::InvalidData);
}

#[test]
fn one_volume_mounted_twice_is_two_mounts() {
    let (_, api, mut c) = machine();
    let mounts = json!([
        {"Type": "volume", "Name": "db", "Destination": "/data", "RW": true},
        {"Type": "volume", "Name": "db", "Destination": "/backup", "RW": false},
    ]);
    *api.list.lock().unwrap() = json!([container(EXITED, "exited", mounts)]);
    let (g, _) = sample(&mut c, 1);
    let id = container_id(EXITED).unwrap();
    let db = inventory::volume_id("db").unwrap();
    let backing: Vec<(String, bool)> = ["/data", "/backup"]
        .iter()
        .map(|d| {
            let m = g.node(&mounts::mount_id(&id, d)).unwrap();
            let on_db = g
                .edges_of(EdgeKind::BackedBy)
                .any(|e| e.key.source == m.id && e.key.target == db);
            (m.text("destination").unwrap().to_owned(), on_db)
        })
        .collect();
    assert_eq!(
        backing,
        [("/data".to_owned(), true), ("/backup".to_owned(), true)]
    );
    let ro = g.node(&mounts::mount_id(&id, "/backup")).unwrap();
    assert_eq!(ro.attr("read_write"), Some(&Attr::Bool(false)));
}

#[test]
fn compose_projects_images_networks_and_ports_come_from_the_list() {
    let (_, api, mut c) = machine();
    let image = "aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11";
    let net = "cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33cc33";
    let composed = |id: &str, service: &str, ip: &str| {
        let mut c = container(id, "exited", json!([]));
        c["Labels"] = json!({"com.docker.compose.project": "shop", "com.docker.compose.service": service,
                             "com.docker.compose.project.working_dir": "/never/trusted"});
        c["ImageID"] = json!(format!("sha256:{image}"));
        c["NetworkSettings"] =
            json!({"Networks": {"shop_default": {"NetworkID": net, "IPAddress": ip}}});
        c["Ports"] = json!([{"IP": "0.0.0.0", "PrivatePort": 80, "PublicPort": 8080, "Type": "tcp"},
                            {"PrivatePort": 9000, "Type": "udp"}]);
        c
    };
    *api.list.lock().unwrap() = json!([
        composed(RUNNING, "web", "172.18.0.2"),
        composed(NEVER_RESTARTED, "web", "172.18.0.3"),
        composed(BROKEN, "db", "172.18.0.4"),
        container(EXITED, "exited", json!([])),
    ]);
    let (g, _) = sample(&mut c, 1);
    let contains = |from: &EntityId| {
        let mut to: Vec<EntityId> = g
            .edges_of(EdgeKind::Contains)
            .filter(|e| &e.key.source == from && e.evidence == Evidence::RuntimeReported)
            .map(|e| e.key.target.clone())
            .collect();
        to.sort();
        to
    };
    let project = compose::project_id("shop").unwrap();
    let web = compose::service_id("shop", "web").unwrap();
    let db = compose::service_id("shop", "db").unwrap();
    assert_eq!(project.to_string(), "compose_project:docker:local:shop");
    assert_eq!(g.node(&project).unwrap().text("name"), Some("shop"));
    let service = g.node(&web).unwrap();
    assert_eq!(
        (service.text("name"), service.text("project")),
        (Some("web"), Some("shop"))
    );
    let mut services = vec![db.clone(), web.clone()];
    services.sort();
    assert_eq!(contains(&project), services);
    let mut replicas = vec![
        container_id(RUNNING).unwrap(),
        container_id(NEVER_RESTARTED).unwrap(),
    ];
    replicas.sort();
    assert_eq!(contains(&web), replicas);
    assert_eq!(contains(&db), vec![container_id(BROKEN).unwrap()]);
    // A container outside Compose belongs to no project.
    let plain = container_id(EXITED).unwrap();
    assert!(
        !g.edges_of(EdgeKind::Contains)
            .any(|e| e.key.target == plain)
    );

    let from = container_id(RUNNING).unwrap();
    let edge = |kind| {
        g.edges_of(kind)
            .find(|e| e.key.source == from && e.key.target.kind() != Some(EntityKind::NetNamespace))
            .cloned()
            .unwrap()
    };
    let of = edge(EdgeKind::InstanceOf);
    assert_eq!(
        (of.key.target, of.evidence),
        (
            inventory::image_id(image).unwrap(),
            Evidence::RuntimeReported
        )
    );
    let member = edge(EdgeKind::MemberOf);
    assert_eq!(member.key.target, inventory::network_id(net).unwrap());
    assert_eq!(
        member.attr("ip_address").and_then(Attr::as_text),
        Some("172.18.0.2")
    );
    assert_eq!(
        node(&g, RUNNING).text("ports"),
        Some("0.0.0.0:8080->80/tcp, 9000/udp")
    );
    // Label values that are paths are never taken up.
    assert!(g.nodes().all(|n| {
        n.attrs
            .values()
            .all(|a| a.value.as_text() != Some("/never/trusted"))
    }));
    // Neither are names that are not Compose names.
    assert_eq!(compose::project_id("../etc"), None);
    assert_eq!(compose::service_id("shop", "a b"), None);
}

#[test]
fn a_container_without_ports_has_no_ports() {
    let (_, api, mut c) = machine();
    *api.list.lock().unwrap() = json!([container(EXITED, "exited", json!([]))]);
    let (g, _) = sample(&mut c, 1);
    assert_eq!(node(&g, EXITED).text("ports"), None);
}

fn event(kind: &str, action: &str, id: &str, attrs: Value, nano: u64) -> Value {
    json!({"Type": kind, "Action": action, "Actor": {"ID": id, "Attributes": attrs},
           "scope": "local", "time": nano / 1_000_000_000, "timeNano": nano})
}

#[test]
fn lifecycle_events_join_the_event_log_once_and_refresh_what_they_concern() {
    let (fs, api, mut c) = machine();
    init(&fs, 100, 5, RUNNING, "4026532001", 0, 0);
    api.answer(RUNNING, 100, Some("healthy"), 0);
    api.running(&[RUNNING]);
    let wall = Arc::new(Mutex::new(1_000i64));
    let w = wall.clone();
    c.wall = Box::new(move || *w.lock().unwrap());
    let mut g = SystemGraph::default();
    // The first sample starts the log now: nothing from before rtop started.
    into(&mut g, &mut c, 1);
    assert_eq!(api.windows.lock().unwrap().as_slice(), &[]);
    let t = 1_002_000_000_000u64;
    api.events.lock().unwrap().insert(
        1_000,
        vec![
            event(
                "container",
                "die",
                RUNNING,
                json!({"name": "web", "exitCode": "137"}),
                t,
            ),
            event("container", "oom", RUNNING, json!({"name": "web"}), t + 1),
            event(
                "container",
                "health_status: unhealthy",
                RUNNING,
                json!({"name": "web"}),
                t + 2,
            ),
            event(
                "container",
                "exec_start: sh",
                RUNNING,
                json!({"name": "web"}),
                t + 3,
            ),
            event(
                "image",
                "pull",
                "postgres:17",
                json!({"name": "postgres:17"}),
                t + 4,
            ),
            event(
                "network",
                "connect",
                NET_ID,
                json!({"name": "shop_default", "container": RUNNING}),
                t + 5,
            ),
        ],
    );
    // The same window answered again: events already logged are not repeated.
    let again = api.events.lock().unwrap()[&1_000].clone();
    api.events.lock().unwrap().insert(1_003, again);
    *wall.lock().unwrap() = 1_003;
    let inspected = *api.inspections.lock().unwrap();
    into(&mut g, &mut c, 3);
    assert_eq!(api.windows.lock().unwrap().as_slice(), &[(1_000, 1_003)]);
    let logged: Vec<(Severity, &str)> = g
        .events()
        .filter(|e| e.category == EventCategory::Workload)
        .map(|e| (e.severity, e.message.as_str()))
        .collect();
    assert_eq!(
        logged,
        [
            (Severity::Warning, "container web exited with code 137"),
            (Severity::Critical, "container web ran out of memory"),
            (Severity::Warning, "container web is unhealthy"),
            (Severity::Info, "image postgres:17 pulled"),
            (Severity::Info, "network shop_default: web connected"),
        ]
    );
    let first = g
        .events()
        .find(|e| e.category == EventCategory::Workload)
        .unwrap();
    assert_eq!(first.subjects, [container_id(RUNNING).unwrap()]);
    assert_eq!(first.wall_time, Some(1_002.0));
    // An event is a hint: the container it concerns is inspected again at once.
    assert_eq!(*api.inspections.lock().unwrap(), inspected + 1);
    *wall.lock().unwrap() = 1_005;
    into(&mut g, &mut c, 5);
    assert_eq!(
        g.events()
            .filter(|e| e.category == EventCategory::Workload)
            .count(),
        5
    );
}

#[test]
fn more_events_than_a_sample_holds_are_counted_not_lost_silently() {
    let (_, api, mut c) = machine();
    api.running(&[]);
    c.wall = Box::new(|| 1_000);
    into(&mut SystemGraph::default(), &mut c, 1);
    let many = (0..MAX_EVENTS as u64 + 7)
        .map(|i| {
            event(
                "container",
                "start",
                RUNNING,
                json!({"name": "web"}),
                1_000_000_000_000 + i,
            )
        })
        .collect();
    api.events.lock().unwrap().insert(1_000, many);
    c.wall = Box::new(|| 1_002);
    let mut g = SystemGraph::default();
    let degraded = into(&mut g, &mut c, 3);
    assert_eq!(g.events().count(), MAX_EVENTS);
    assert_eq!(
        degraded,
        Some("7 Docker events beyond 256 in one sample were not logged".into())
    );
}

#[test]
fn a_containers_connections_are_those_of_its_network_namespace() {
    let (fs, api, mut c) = machine();
    init(&fs, 100, 5, RUNNING, "4026532300", 0, 0);
    api.answer(RUNNING, 100, None, 0);
    api.running(&[RUNNING]);
    // 172.18.0.2:5432 ← 172.18.0.3:40000, established; and a listener.
    fs.file(
        "/proc/100/net/tcp",
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 020012AC:1538 030012AC:9C40 01 00000000:00000000 00:00000000 00000000   999        0 7001 1\n   1: 00000000:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 7002 1\n",
    );
    let (g, _) = sample(&mut c, 1);
    let ns = EntityId::new(EntityKind::NetNamespace, "4026532300");
    let mut sockets: Vec<(String, String)> = g
        .edges_of(EdgeKind::Contains)
        .filter(|e| e.key.source == ns)
        .filter_map(|e| g.node(&e.key.target))
        .map(|s| {
            (
                s.text("state").unwrap_or("").to_owned(),
                s.text("name").unwrap_or("").to_owned(),
            )
        })
        .collect();
    sockets.sort();
    assert_eq!(
        sockets,
        [
            (
                "established".to_owned(),
                "tcp 172.18.0.2:5432 → 172.18.0.3:40000".to_owned()
            ),
            (
                "listen".to_owned(),
                "tcp 0.0.0.0:5432 (listening)".to_owned()
            ),
        ]
    );
    let socket = crate::sockets::socket_id("4026532300", 7001);
    assert_eq!(
        g.node(&socket).unwrap().text("remote_address"),
        Some("172.18.0.3:40000")
    );
}

#[test]
fn processes_in_two_containers_are_seen_talking_to_each_other() {
    let (fs, api, mut c) = machine();
    const CLIENT: &str = RUNNING;
    const SERVER: &str = NEVER_RESTARTED;
    init(&fs, 100, 5, CLIENT, "4026532401", 0, 0);
    init(&fs, 200, 6, SERVER, "4026532402", 0, 0);
    api.answer(CLIENT, 100, None, 0);
    api.answer(SERVER, 200, None, 0);
    api.running(&[CLIENT, SERVER]);
    let head = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
    // 172.18.0.4:40000 → 172.18.0.2:5432, seen from both ends.
    fs.file("/proc/100/net/tcp", format!("{head}   0: 040012AC:9C40 020012AC:1538 01 00000000:00000000 00:00000000 00000000  1000        0 9001 1\n"));
    fs.file("/proc/200/net/tcp", format!("{head}   0: 020012AC:1538 040012AC:9C40 01 00000000:00000000 00:00000000 00000000   999        0 9002 1\n"));
    fs.link("/proc/100/fd/3", "socket:[9001]");
    fs.link("/proc/200/fd/7", "socket:[9002]");
    let (g, _) = sample(&mut c, 1);
    let (client_sock, server_sock) = (
        crate::sockets::socket_id("4026532401", 9001),
        crate::sockets::socket_id("4026532402", 9002),
    );
    let (client, server) = (
        rtop_core::ProcessIdentity {
            pid: 100,
            start_time_ticks: 5,
        }
        .entity_id(),
        rtop_core::ProcessIdentity {
            pid: 200,
            start_time_ticks: 6,
        }
        .entity_id(),
    );
    let has = |kind, from: &EntityId, to: &EntityId| {
        g.edges_of(kind)
            .any(|e| &e.key.source == from && &e.key.target == to)
    };
    assert!(has(EdgeKind::OwnsSocket, &client, &client_sock));
    assert!(has(EdgeKind::OwnsSocket, &server, &server_sock));
    assert!(has(EdgeKind::ConnectedTo, &client_sock, &server_sock));
    let talk = g
        .edges_of(EdgeKind::CommunicatesWith)
        .find(|e| e.key.source == client && e.key.target == server)
        .expect("the client talks to the server");
    assert_eq!(
        (talk.evidence, talk.attr("protocol").and_then(Attr::as_text)),
        (Evidence::EndpointMatched, Some("tcp"))
    );
    assert!(has(EdgeKind::CommunicatesWith, &server, &client));
}

#[test]
fn a_named_compose_project_is_listed_even_while_it_is_down() {
    let fs = Arc::new(MemoryKernelFs::new());
    let api = Arc::new(FakeApi::default());
    let env = Env {
        docker: Ok(api.clone()),
        compose_projects: vec!["shop".into(), "../etc".into()],
        ..Env::simulated(fs, Arc::default())
    };
    let mut c = DockerCollector::new(env);
    *api.list.lock().unwrap() = json!([]);
    let (g, _) = sample(&mut c, 1);
    let shop = g.node(&compose::project_id("shop").unwrap()).unwrap();
    assert_eq!(
        (shop.text("name"), shop.text("compose_file")),
        (Some("shop"), Some("named"))
    );
    assert_eq!(g.nodes_of(EntityKind::ComposeProject).count(), 1);
}
