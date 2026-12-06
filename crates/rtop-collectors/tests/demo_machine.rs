// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Every collector against the simulated demo machine: the graph it builds
//! must contain the expected entities, relationships and correct rates.

use rtop_collectors::demo::DemoMachine;
use rtop_collectors::{SampleContext, Subscriptions, metrics};
use rtop_core::{
    EdgeKind, EntityId, EntityKind, Evidence, Metric, SystemGraph, Timestamp, Unavailable,
};

fn run(m: &DemoMachine, passes: u32) -> SystemGraph {
    let env = m.env(Subscriptions::all());
    let mut cs = m.collectors(&env);
    let mut g = SystemGraph::default();
    for pass in 1..=passes {
        let ctx = SampleContext {
            now: Timestamp::from_millis(u64::from(pass) * 1000),
            sequence: u64::from(pass),
        };
        for c in &mut cs {
            if let Ok(s) = c.sample(&ctx) {
                g.apply(s.patch);
            }
        }
        m.advance(1.0);
    }
    g
}

#[test]
fn nvidia_gpu_reports_full_detail_and_its_processes() {
    let m = DemoMachine::new();
    let g = run(&m, 2);
    let gpu = g
        .node(&EntityId::new(EntityKind::Gpu, "0000:01:00.0"))
        .expect("demo NVIDIA GPU");
    assert_eq!(gpu.text("provider"), Some("nvml"));
    for attr in [
        "uuid",
        "architecture",
        "compute_capability",
        "vbios_version",
        "driver_version",
        "cuda_driver_version",
        "performance_state",
        "clock_event_reasons",
        "compute_mode",
    ] {
        assert!(gpu.attr(attr).is_some(), "missing attribute {attr}");
    }
    for key in [
        "gpu_usage_percent",
        "vram_used_bytes",
        "vram_total_bytes",
        "temperature_celsius",
        "temperature_slowdown_celsius",
        "power_w",
        "power_limit_w",
        "frequency_mhz",
        "frequency_max_mhz",
        "memory_clock_mhz",
        "pcie_link_generation",
        "pcie_link_width_max",
        "fan_speed_percent",
        "encoder_usage_percent",
    ] {
        assert!(gpu.f64(key).is_some(), "missing metric {key}");
    }
    assert!(gpu.f64("vram_used_bytes") < gpu.f64("vram_total_bytes"));
    // The inference server runs on it, with memory and SM utilisation.
    let api = m.identity(1420).unwrap().entity_id();
    let e = g
        .edges_of(EdgeKind::UsesGpu)
        .find(|e| e.key.source == api)
        .expect("api-server uses the NVIDIA GPU");
    assert_eq!(e.key.target, gpu.id);
    assert!(
        e.metric("gpu_memory_bytes")
            .and_then(|m| m.as_f64())
            .unwrap()
            > 0.0
    );
    assert!(
        e.metric("gpu_usage_percent")
            .and_then(|m| m.as_f64())
            .is_some()
    );
}

#[test]
fn first_pass_rates_are_pending_not_zero() {
    let g = run(&DemoMachine::new(), 1);
    let host = g.node(&EntityId::host()).unwrap();
    assert_eq!(
        host.metric("cpu_usage_percent"),
        Some(&Metric::Unavailable(Unavailable::Pending))
    );
    assert!(host.f64("memory_total_bytes").unwrap() > 0.0);
}

#[test]
fn demo_graph_has_connected_workloads() {
    let m = DemoMachine::new();
    let g = run(&m, 3);
    let host = g.node(&EntityId::host()).unwrap();
    let cpu = host.f64("cpu_usage_percent").unwrap();
    assert!((1.0..100.0).contains(&cpu), "cpu {cpu}");
    assert_eq!(host.f64("logical_cpus"), Some(16.0));
    assert_eq!(host.text("hostname"), Some("demo-host"));

    // The compiler runs at ~360% in per-CPU convention.
    let rustc = g.node(&m.identity(2311).unwrap().entity_id()).unwrap();
    let rc = rustc.f64("cpu_usage_percent").unwrap();
    assert!((200.0..500.0).contains(&rc), "rustc {rc}");
    assert_eq!(rustc.text("user"), Some("demo"));

    // Containers from cgroups, named by the Docker API, with their mounts,
    // and the engine's images, volumes and networks.
    let containers: Vec<_> = g.nodes_of(EntityKind::Container).collect();
    assert_eq!(containers.len(), 3);
    assert!(
        containers
            .iter()
            .any(|c| c.text("name") == Some("postgres-db"))
    );
    assert!(g.nodes_of(EntityKind::ContainerMount).count() >= 3);
    assert_eq!(g.nodes_of(EntityKind::ContainerEngine).count(), 1);
    for kind in [
        EntityKind::ContainerImage,
        EntityKind::Volume,
        EntityKind::ContainerNetwork,
    ] {
        assert!(g.nodes_of(kind).count() >= 2, "{kind}");
    }
    assert!(g.edges_of(EdgeKind::AccountedTo).count() >= 3);

    // Kernel-confirmed Unix peers and endpoint-matched TCP pairs become
    // process-to-process communication.
    let comm: Vec<_> = g.edges_of(EdgeKind::CommunicatesWith).collect();
    let api = m.identity(1420).unwrap().entity_id();
    let pg = m.identity(1263).unwrap().entity_id();
    let e = comm
        .iter()
        .find(|e| e.key.source == api && e.key.target == pg)
        .expect("api -> postgres");
    assert_eq!(e.evidence, Evidence::EndpointMatched);
    assert!(
        e.metric("tx_bytes_per_second")
            .and_then(Metric::as_f64)
            .unwrap()
            > 1000.0
    );
    assert!(
        comm.iter()
            .any(|e| e.evidence == Evidence::SocketPeerConfirmed)
    );

    // A listening socket inherited from the master by two workers has three owners.
    let listener = g
        .nodes_of(EntityKind::Socket)
        .find(|s| s.attr("inode").and_then(|a| a.as_u64()) == Some(9002))
        .unwrap();
    assert_eq!(
        g.incoming(&listener.id)
            .filter(|e| e.key.kind == EdgeKind::OwnsSocket)
            .count(),
        3
    );

    // GPUs, sensors, battery, security events.
    // Four local accelerators (one an NPU) and four on each of the demo job's two GPU nodes.
    assert_eq!(g.nodes_of(EntityKind::Gpu).count(), 4 + 8);
    assert_eq!(g.nodes_of(EntityKind::ClusterNode).count(), 3);
    let hsn0 = g
        .node(&EntityId::new(EntityKind::Interface, "hsn0"))
        .unwrap();
    assert!(hsn0.f64("fabric_rx_bytes_per_second").unwrap() > 1e9);
    assert!(g.edges_of(EdgeKind::UsesGpu).count() >= 2);
    assert!(g.nodes_of(EntityKind::Sensor).count() >= 5);
    let bat = g.nodes_of(EntityKind::Battery).next().unwrap();
    assert!(bat.f64("time_remaining_seconds").unwrap() > 0.0);
    assert!(g.events().any(|e| e.message.contains("AppArmor")));
    // Disk health: the NVMe drive is healthy, the SATA disk has
    // reallocated sectors.
    let nvme = g
        .node(&EntityId::new(EntityKind::BlockDevice, "nvme0n1"))
        .unwrap();
    assert_eq!(nvme.text("health"), Some("ok"));
    assert_eq!(nvme.f64("wear_percent"), Some(3.0));
    let sda = g
        .node(&EntityId::new(EntityKind::BlockDevice, "sda"))
        .unwrap();
    assert_eq!(sda.text("health"), Some("warning"));
    assert_eq!(sda.f64("reallocated_sectors_total"), Some(8.0));
    // Firewall: counted rules have rates, the uninstrumented one is N/A.
    let rules: Vec<_> = g.nodes_of(EntityKind::FirewallRule).collect();
    assert_eq!(rules.len(), 6);
    let deny = rules
        .iter()
        .find(|r| r.text("name") == Some("default deny"))
        .unwrap();
    assert!(deny.f64("packets_per_second").unwrap() > 0.0);
    let output = rules
        .iter()
        .find(|r| r.text("chain") == Some("output"))
        .unwrap();
    assert_eq!(
        output.metric("packets_per_second"),
        Some(&Metric::Unavailable(Unavailable::NotMeasurable))
    );
    assert!(
        g.node(&EntityId::host())
            .unwrap()
            .f64("firewall_drop_packets_per_second")
            .unwrap()
            > 0.0
    );
    // Remote NFS mount that fails is unavailable, not zero.
    let nfs = g
        .node(&EntityId::new(EntityKind::Mount, "/srv/backup"))
        .unwrap();
    assert!(matches!(
        nfs.metric("capacity_bytes"),
        Some(Metric::Unavailable(_))
    ));
}

#[test]
fn exited_process_and_its_relationships_disappear() {
    let m = DemoMachine::new();
    let env = m.env(Subscriptions::all());
    let mut cs = m.collectors(&env);
    let mut g = SystemGraph::default();
    let mut pass = |g: &mut SystemGraph, n: u64| {
        for c in &mut cs {
            if let Ok(s) = c.sample(&SampleContext {
                now: Timestamp::from_millis(n * 1000),
                sequence: n,
            }) {
                g.apply(s.patch);
            }
        }
    };
    pass(&mut g, 1);
    let api = m.identity(1420).unwrap().entity_id();
    assert!(g.outgoing(&api).count() > 0);
    m.kill(1420);
    m.advance(1.0);
    pass(&mut g, 2);
    assert!(g.node(&api).is_none());
    assert_eq!(g.outgoing(&api).count() + g.incoming(&api).count(), 0);
}

#[test]
fn the_browsers_gpu_clients_exist_only_while_the_browser_runs() {
    let m = DemoMachine::new();
    let env = m.env(Subscriptions::all());
    let mut cs = m.collectors(&env);
    let browser = m.identity(3021).unwrap().entity_id();
    let mut g = SystemGraph::default();
    for (pass, running) in [(1u64, true), (2, false)] {
        if !running {
            m.kill(3021);
            m.advance(1.0);
        }
        for c in &mut cs {
            if let Ok(s) = c.sample(&SampleContext {
                now: Timestamp::from_millis(pass * 1000),
                sequence: pass,
            }) {
                g.apply(s.patch);
            }
        }
        let clients = g
            .edges_of(EdgeKind::UsesGpu)
            .filter(|e| e.key.source == browser)
            .count();
        assert_eq!(clients > 0, running, "pass {pass}");
    }
}

#[test]
fn every_emitted_metric_is_registered() {
    let g = run(&DemoMachine::new(), 2);
    let mut missing = std::collections::BTreeSet::new();
    for n in g.nodes() {
        for k in n.metrics.keys() {
            if metrics::describe(k).is_none() {
                missing.insert(*k);
            }
        }
    }
    for e in g.edges() {
        for k in e.metrics.keys() {
            if metrics::describe(k).is_none() {
                missing.insert(*k);
            }
        }
    }
    assert!(missing.is_empty(), "unregistered metrics: {missing:?}");
}

#[test]
fn live_system_collectors_do_not_fail_hard() {
    let env = rtop_collectors::Env::live(Subscriptions::all());
    let mut g = SystemGraph::default();
    for c in &mut rtop_collectors::all(&env) {
        let id = c.descriptor().id;
        match c.sample(&SampleContext {
            now: Timestamp::from_millis(1),
            sequence: 1,
        }) {
            Ok(s) => {
                g.apply(s.patch);
            }
            Err(e) => eprintln!("{id}: {:?} {}", e.reason, e.detail),
        }
    }
    assert!(g.node(&EntityId::host()).is_some());
    assert!(g.nodes_of(EntityKind::Process).count() > 1);
}

#[test]
fn the_demo_engine_acts_on_its_containers_as_an_engine_does() {
    use rtop_linux::docker::{Change, ContainerId, ControlRequest, DockerControl, DockerError};
    const API: &str = "1f2e3d4c5b6a7980a1b2c3d4e5f60718293a4b5c6d7e8f9012a3b4c5d6e7f809";
    let m = DemoMachine::new();
    let env = m.env(Subscriptions::all());
    let mut cs = m.collectors(&env);
    let mut g = SystemGraph::default();
    let mut n = 0u64;
    let mut pass = |g: &mut SystemGraph| {
        // Two passes: the Docker events of a window arrive with the next one.
        for _ in 0..2 {
            n += 1;
            m.advance(1.0);
            for c in &mut cs {
                if let Ok(s) = c.sample(&SampleContext {
                    now: Timestamp::from_millis(n * 1000),
                    sequence: n,
                }) {
                    g.apply(s.patch);
                }
            }
        }
    };
    pass(&mut g);
    let engine = m.docker();
    let id = || ContainerId::new(API).unwrap();
    let container = rtop_collectors::docker::container_id(API).unwrap();
    let api_process = m.identity(1420).unwrap().entity_id();
    let contains = |g: &SystemGraph| {
        g.edges_of(EdgeKind::Contains)
            .any(|e| e.key.source == container && e.key.target == api_process)
    };
    assert!(contains(&g));
    // A running container is not removed.
    assert!(matches!(
        engine.control(&ControlRequest::Remove(id())),
        Err(DockerError::Status { code: 409, .. })
    ));
    // Stopped: exited, its process and its cgroup gone, the event logged.
    assert_eq!(
        engine.control(&ControlRequest::Stop(id())),
        Ok(Change::Done)
    );
    assert_eq!(
        engine.control(&ControlRequest::Stop(id())),
        Ok(Change::Unchanged)
    );
    pass(&mut g);
    let c = g.node(&container).unwrap();
    assert_eq!(
        (c.text("state"), c.attr("init_pid")),
        (Some("exited"), None)
    );
    assert!(g.node(&api_process).is_none() && !contains(&g));
    assert!(
        c.metric("cpu_usage_percent").is_none(),
        "no cgroup, no accounting"
    );
    assert!(
        g.events().any(|e| e.message == "container api exited"),
        "{:?}",
        g.events().map(|e| &e.message).collect::<Vec<_>>()
    );
    // Started again: running, with its process.
    assert_eq!(
        engine.control(&ControlRequest::Start(id())),
        Ok(Change::Done)
    );
    pass(&mut g);
    assert_eq!(g.node(&container).unwrap().text("state"), Some("running"));
    assert!(contains(&g));
    // Stopped and removed: gone from the engine.
    engine.control(&ControlRequest::Kill(id())).unwrap();
    engine.control(&ControlRequest::Remove(id())).unwrap();
    pass(&mut g);
    assert!(g.node(&container).is_none());
    assert!(
        g.events()
            .any(|e| e.message == "container api exited with code 137")
    );
}

#[test]
fn the_demo_engine_removes_only_what_no_container_uses() {
    use rtop_linux::docker::{
        Change, ControlRequest, DockerControl, DockerError, ImageId, VolumeName,
    };
    let m = DemoMachine::new();
    let engine = m.docker();
    let used =
        ImageId::new("5e1c0f3a9b8d7c6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e").unwrap();
    let old =
        ImageId::new("9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e9d8c7b6a5f4e3d2c1b0a9f8e").unwrap();
    let conflict =
        |r: Result<Change, DockerError>| matches!(r, Err(DockerError::Status { code: 409, .. }));
    assert!(conflict(engine.control(&ControlRequest::RemoveImage(used))));
    assert!(conflict(engine.control(&ControlRequest::RemoveVolume(
        VolumeName::new("db-data").unwrap()
    ))));
    assert_eq!(
        engine.control(&ControlRequest::RemoveImage(old.clone())),
        Ok(Change::Done)
    );
    assert_eq!(
        engine.control(&ControlRequest::RemoveVolume(
            VolumeName::new("old-cache").unwrap()
        )),
        Ok(Change::Done)
    );
    let g = run(&m, 2);
    assert_eq!(g.nodes_of(EntityKind::ContainerImage).count(), 3);
    assert_eq!(g.nodes_of(EntityKind::Volume).count(), 2);
    assert!(matches!(
        engine.control(&ControlRequest::RemoveImage(old)),
        Err(DockerError::Status { code: 404, .. })
    ));
}
