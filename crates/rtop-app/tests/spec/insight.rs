// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for turning raw system counters
// into explanations an operator can act on for its clients. If your team
// needs expertise in observability and performance diagnosis then you can
// procure our services by sending an email to info@swedishembedded.com.

//! The insight rules: which measurements raise which explanation, exactly at
//! their thresholds.

use crate::support;

use std::time::Duration;

use crate::support::node;
use rtop_app::insight::{Insight, insights};
use rtop_core::{
    CollectorId, CollectorState, CollectorStatus, EdgeKind, EdgeUpdate, EntityId, EntityKind,
    Evidence, GraphPatch, Metric, NodeUpdate, Severity, SystemGraph, Timestamp,
};

fn graph(host: &[(&'static str, f64)], others: Vec<NodeUpdate>) -> SystemGraph {
    let mut g = SystemGraph::default();
    let mut h = NodeUpdate::new(EntityKind::Host, EntityId::host());
    for (k, v) in host {
        h.push_metric(k, Metric::f64(*v));
    }
    let mut p = GraphPatch::new(CollectorId("t"), 1, Timestamp(1));
    p.node(h);
    p.nodes.extend(others);
    g.apply(p);
    g
}

fn host_texts(host: &[(&'static str, f64)]) -> Vec<(Severity, String)> {
    texts(&insights(&graph(host, vec![])))
}

fn texts(i: &[Insight]) -> Vec<(Severity, String)> {
    i.iter().map(|i| (i.severity, i.text.clone())).collect()
}

type Host = Vec<(&'static str, f64)>;

fn swap(used: f64, total: f64) -> Vec<(&'static str, f64)> {
    vec![("swap_used_bytes", used), ("swap_total_bytes", total)]
}

fn with(
    mut base: Vec<(&'static str, f64)>,
    extra: &[(&'static str, f64)],
) -> Vec<(&'static str, f64)> {
    base.extend_from_slice(extra);
    base
}

#[test]
fn nothing_is_said_without_a_host_or_without_evidence() {
    assert!(insights(&SystemGraph::default()).is_empty());
    assert!(host_texts(&[]).is_empty());
    // Without a host node even a blocked collector stays unreported.
    let mut g = SystemGraph::default();
    g.set_collector_status(CollectorId("x"), blocked());
    assert!(insights(&g).is_empty());
}

#[test]
fn swap_is_judged_only_above_eighty_percent_of_a_nonzero_total() {
    for (used, total, said) in [
        (80.0, 100.0, false),
        (81.0, 100.0, true),
        (99.0, 0.0, false),
        (0.0, 0.0, false),
    ] {
        let got = host_texts(&swap(used, total));
        assert_eq!(!got.is_empty(), said, "{used}/{total}: {got:?}");
    }
    // Either figure missing: no verdict.
    assert!(host_texts(&[("swap_used_bytes", 99.0)]).is_empty());
    assert!(host_texts(&[("swap_total_bytes", 100.0)]).is_empty());
}

#[test]
fn swap_pressure_needs_paging_or_memory_stalls() {
    let case = |sin: Option<f64>, psi: Option<f64>| {
        let mut m = swap(90.0, 100.0);
        if let Some(v) = sin {
            m.push(("swap_in_pages_per_second", v));
        }
        if let Some(v) = psi {
            m.push(("psi_memory_some_avg10", v));
        }
        host_texts(&m)
    };
    assert_eq!(
        case(Some(51.0), Some(0.0)),
        [(
            Severity::Critical,
            "Swap 90% occupied and actively paging: 51 pages/s in, memory PSI 0.0% — active memory contention".to_string()
        )]
    );
    assert_eq!(case(Some(0.0), Some(5.1))[0].0, Severity::Critical);
    // Exactly at the thresholds is still parked pages.
    assert_eq!(
        case(Some(50.0), Some(5.0)),
        [(
            Severity::Info,
            "Swap 90% occupied but only 50 pages/s swapped in, memory PSI 5.0% — inactive pages parked in swap, not current pressure".to_string()
        )]
    );
    // Without the PSI figure the rate alone is reported.
    assert_eq!(
        case(Some(1.0), None),
        [(
            Severity::Info,
            "Swap 90% occupied but only 1 pages/s swapped in — inactive pages parked in swap, not current pressure".to_string()
        )]
    );
    // A high PSI with no paging rate cannot be judged either.
    for got in [case(None, Some(50.0)), case(None, None)] {
        assert_eq!(
            got,
            [(
                Severity::Warning,
                "Swap 90% occupied; paging rate unknown, so pressure cannot be judged".to_string()
            )]
        );
    }
}

#[test]
fn memory_stall_cpu_wait_and_storage_bottleneck_thresholds() {
    // (metrics, expected text) — one more than the threshold raises the rule.
    let cpu = ("cpu_usage_percent", 40.0);
    let hit: Vec<(Host, Severity, &str)> = vec![
        (
            vec![("psi_memory_full_avg10", 1.5)],
            Severity::Critical,
            "All runnable tasks stalled on memory 1.5% of the time (PSI full)",
        ),
        (
            vec![("psi_cpu_some_avg10", 21.0), cpu],
            Severity::Warning,
            "CPU contention: tasks waited for a CPU 21% of the time (CPU busy 40%)",
        ),
        (
            vec![("psi_io_some_avg10", 11.0), cpu],
            Severity::Warning,
            "Storage bottleneck likely: I/O PSI 11% while CPU is only 40% busy",
        ),
    ];
    for (m, severity, text) in hit {
        assert_eq!(host_texts(&m), [(severity, text.to_string())], "{m:?}");
    }
    let miss: Vec<Host> = vec![
        vec![("psi_memory_full_avg10", 1.0)],
        vec![("psi_cpu_some_avg10", 20.0), cpu],
        vec![("psi_cpu_some_avg10", 90.0)], // CPU usage unknown
        vec![("cpu_usage_percent", 90.0)],
        vec![("psi_io_some_avg10", 10.0), cpu],
        vec![("psi_io_some_avg10", 11.0), ("cpu_usage_percent", 50.0)],
        vec![("psi_io_some_avg10", 11.0)], // CPU usage unknown
    ];
    for m in miss {
        assert!(host_texts(&m).is_empty(), "{m:?}");
    }
    // Storage waits with an idle-enough CPU, just below the 50% line.
    assert_eq!(
        host_texts(&[("psi_io_some_avg10", 11.0), ("cpu_usage_percent", 49.0)]).len(),
        1
    );
}

#[test]
fn tasks_in_uninterruptible_wait_are_counted_and_the_first_is_the_subject() {
    let d = |pid: u32, name: &str| support::process(pid, name).text("state_code", "D");
    let g = graph(&[], vec![d(4, "d4"), d(1, "d1"), d(3, "d3"), d(2, "d2")]);
    let got = insights(&g);
    assert_eq!(
        texts(&got),
        [(
            Severity::Warning,
            "4 process(es) in uninterruptible kernel wait (D): d1, d2, d3".to_string()
        )]
    );
    assert_eq!(got[0].subject, Some(support::pid_id(1)));
    // Other states say nothing.
    let g = graph(&[], vec![support::process(1, "s").text("state_code", "S")]);
    assert!(insights(&g).is_empty());
    let g = graph(&[], vec![support::process(1, "none")]);
    assert!(insights(&g).is_empty());
}

#[test]
fn quota_throttling_is_reported_for_containers_and_services_above_five_percent() {
    let th = |kind, key: &str, v: f64| {
        node(kind, key, key).metric("cpu_throttled_percent", Metric::f64(v))
    };
    let g = graph(
        &[],
        vec![
            th(EntityKind::Container, "web", 5.1),
            th(EntityKind::Service, "db", 80.0),
            th(EntityKind::Container, "idle", 5.0),
            node(EntityKind::Container, "quiet", "quiet"),
        ],
    );
    let got = insights(&g);
    assert_eq!(
        texts(&got),
        [
            (
                Severity::Warning,
                "web is CPU-throttled 5% of the time by its quota".to_string()
            ),
            (
                Severity::Warning,
                "db is CPU-throttled 80% of the time by its quota".to_string()
            ),
        ]
    );
    assert_eq!(
        got[0].subject,
        Some(EntityId::new(EntityKind::Container, "web"))
    );
    assert_eq!(
        got[1].subject,
        Some(EntityId::new(EntityKind::Service, "db"))
    );
}

#[test]
fn sensors_warn_within_five_degrees_of_their_limit() {
    let sensor =
        |key: &str, unit: Option<&str>, v: f64, critical: Option<f64>, max: Option<f64>| {
            let mut n = node(EntityKind::Sensor, key, key).metric("value", Metric::f64(v));
            if let Some(u) = unit {
                n = n.text("unit", u);
            }
            if let Some(c) = critical {
                n = n.metric("critical", Metric::f64(c));
            }
            if let Some(m) = max {
                n = n.metric("max", Metric::f64(m));
            }
            n
        };
    let said = |n: NodeUpdate| insights(&graph(&[], vec![n]));
    let c = Some("celsius");
    let got = said(sensor("cpu0", c, 95.0, Some(100.0), None));
    assert_eq!(
        texts(&got),
        [(
            Severity::Critical,
            "cpu0 at 95°C, within 5°C of its 100°C limit".to_string()
        )]
    );
    assert_eq!(
        got[0].subject,
        Some(EntityId::new(EntityKind::Sensor, "cpu0"))
    );
    // `max` stands in for a missing critical limit.
    assert_eq!(said(sensor("m", c, 96.0, None, Some(100.0))).len(), 1);
    // A critical limit wins over `max`.
    assert!(said(sensor("w", c, 60.0, Some(100.0), Some(62.0))).is_empty());
    for n in [
        sensor("below", c, 94.9, Some(100.0), None),
        sensor("fan", Some("rpm"), 99.0, Some(100.0), None),
        sensor("nounit", None, 99.0, Some(100.0), None),
        sensor("nolimit", c, 99.0, None, None),
        sensor("zero", c, 0.0, Some(0.0), None),
        sensor("negative", c, -3.0, Some(-5.0), None),
    ] {
        let id = n.id.to_string();
        assert!(said(n).is_empty(), "{id}");
    }
    // No value, no verdict.
    let no_value = node(EntityKind::Sensor, "nv", "nv")
        .text("unit", "celsius")
        .metric("critical", Metric::f64(1.0));
    assert!(said(no_value).is_empty());
}

#[test]
fn failing_and_warning_drives_are_named_with_their_detail() {
    let drive = |key: &str, health: Option<&str>, detail: Option<&str>| {
        let mut n = node(EntityKind::BlockDevice, key, key);
        if let Some(h) = health {
            n = n.text("health", h);
        }
        if let Some(d) = detail {
            n = n.text("health_detail", d);
        }
        n
    };
    let got = insights(&graph(
        &[],
        vec![
            drive("sda", Some("failing"), Some("reallocated sectors")),
            drive("sdb", Some("warning"), Some("wear 90%")),
            drive("sdc", Some("failing"), None),
            drive("sdd", Some("warning"), None),
            drive("sde", Some("ok"), Some("fine")),
            drive("sdf", None, None),
        ],
    ));
    assert_eq!(
        texts(&got),
        [
            (
                Severity::Critical,
                "Drive sda reports failure: reallocated sectors".to_string()
            ),
            (
                Severity::Critical,
                "Drive sdc reports failure: ".to_string()
            ),
            (Severity::Warning, "Drive sdb: wear 90%".to_string()),
            (Severity::Warning, "Drive sdd: ".to_string()),
        ]
    );
    assert_eq!(
        got[0].subject,
        Some(EntityId::new(EntityKind::BlockDevice, "sda"))
    );
}

#[test]
fn retransmits_full_mounts_and_security_events_have_their_own_thresholds() {
    assert_eq!(
        host_texts(&[("tcp_retransmits_per_second", 51.0)]),
        [(
            Severity::Warning,
            "51 TCP retransmissions/s: delivery problems or congestion".to_string()
        )]
    );
    assert!(host_texts(&[("tcp_retransmits_per_second", 50.0)]).is_empty());
    assert_eq!(
        host_texts(&[("security_events_per_minute", 3.0)]),
        [(
            Severity::Info,
            "3 security-related kernel events in the last minute (view 8)".to_string()
        )]
    );
    assert!(host_texts(&[("security_events_per_minute", 0.0)]).is_empty());

    let mount = |key: &str, used: f64| {
        node(EntityKind::Mount, key, key).metric("used_percent", Metric::f64(used))
    };
    let got = insights(&graph(
        &[],
        vec![
            mount("/data", 90.0),
            mount("/", 89.9),
            node(EntityKind::Mount, "/x", "/x"),
        ],
    ));
    assert_eq!(
        texts(&got),
        [(Severity::Warning, "/data is 90% full".to_string())]
    );
    assert_eq!(
        got[0].subject,
        Some(EntityId::new(EntityKind::Mount, "/data"))
    );
}

fn blocked() -> CollectorStatus {
    let mut s = CollectorStatus::pending(Duration::from_secs(1));
    s.state = CollectorState::Blocked;
    s
}

#[test]
fn only_blocked_collectors_are_called_stale() {
    let mut g = graph(&[], vec![]);
    for state in [
        CollectorState::Pending,
        CollectorState::Available,
        CollectorState::Degraded,
        CollectorState::Stale,
        CollectorState::Unavailable,
        CollectorState::Disabled,
    ] {
        let mut st = blocked();
        st.state = state;
        g.set_collector_status(CollectorId("quiet"), st);
    }
    assert!(insights(&g).is_empty());
    g.set_collector_status(CollectorId("gpu"), blocked());
    assert_eq!(
        texts(&insights(&g)),
        [(
            Severity::Warning,
            "Telemetry source 'gpu' is not answering; its data is stale".to_string()
        )]
    );
}

#[test]
fn the_most_severe_comes_first_and_equals_keep_the_order_of_the_rules() {
    let mut g = graph(
        &with(
            swap(99.0, 100.0),
            &[
                ("swap_in_pages_per_second", 0.0),
                ("psi_memory_some_avg10", 0.0),
                ("tcp_retransmits_per_second", 99.0),
                ("psi_memory_full_avg10", 3.0),
            ],
        ),
        vec![],
    );
    g.set_collector_status(CollectorId("slow"), blocked());
    let got = insights(&g);
    let severities: Vec<Severity> = got.iter().map(|i| i.severity).collect();
    assert_eq!(
        severities,
        [
            Severity::Critical,
            Severity::Warning,
            Severity::Warning,
            Severity::Info
        ]
    );
    assert!(got[0].text.starts_with("All runnable tasks stalled"));
    assert!(got[1].text.contains("TCP retransmissions"));
    assert!(got[2].text.contains("Telemetry source"));
    assert!(got[3].text.starts_with("Swap 99%"));
}

#[test]
fn workloads_report_what_needs_attention_with_their_evidence() {
    let c = |key: &str| node(EntityKind::Container, key, key).attr("state", "running");
    let mut g = graph(
        &[],
        vec![
            c("sick").text("health", "unhealthy"),
            c("full")
                .metric("memory_current_bytes", Metric::u64(950 << 20))
                .metric("memory_limit_bytes", Metric::u64(1000 << 20)),
            c("roomy")
                .metric("memory_current_bytes", Metric::u64(100 << 20))
                .metric("memory_limit_bytes", Metric::u64(1000 << 20)),
            c("killed").metric("oom_kills_total", Metric::u64(2)),
            c("flaky").metric("restarts_total", Metric::u64(4)),
            c("calm").metric("restarts_total", Metric::u64(2)),
            node(EntityKind::ContainerImage, "docker:local:old", "app:0.9")
                .metric("image_size_bytes", Metric::u64(300 << 20)),
            node(EntityKind::ContainerImage, "docker:local:used", "app:1.0"),
            node(EntityKind::Volume, "docker:local:orphan", "orphan"),
            node(EntityKind::Volume, "docker:local:data", "data"),
            node(EntityKind::ContainerMount, "m", "/data"),
            node(EntityKind::Mount, "/srv", "/srv").metric("used_percent", Metric::f64(96.0)),
        ],
    );
    let id = |kind, key: &str| EntityId::new(kind, key);
    let mut p = GraphPatch::new(CollectorId("t"), 2, Timestamp(2));
    for (kind, from, to) in [
        (
            EdgeKind::InstanceOf,
            id(EntityKind::Container, "calm"),
            id(EntityKind::ContainerImage, "docker:local:used"),
        ),
        (
            EdgeKind::BackedBy,
            id(EntityKind::ContainerMount, "m"),
            id(EntityKind::Volume, "docker:local:data"),
        ),
        (
            EdgeKind::BackedBy,
            id(EntityKind::Volume, "docker:local:data"),
            id(EntityKind::Mount, "/srv"),
        ),
    ] {
        p.edge(EdgeUpdate::new(kind, from, to, Evidence::RuntimeReported));
    }
    g.apply(p);
    let got = insights(&g);
    let said: Vec<(Severity, String)> = texts(&got);
    for want in [
        (
            Severity::Critical,
            "container sick reports itself unhealthy".to_string(),
        ),
        (
            Severity::Warning,
            "container full uses 95% of its 1000 MiB memory limit".to_string(),
        ),
        (
            Severity::Critical,
            "container killed had 2 out-of-memory kills".to_string(),
        ),
        (
            Severity::Warning,
            "container flaky has restarted 4 times".to_string(),
        ),
        (
            Severity::Warning,
            "volume data lives on /srv, which is 96% full".to_string(),
        ),
        (
            Severity::Info,
            "1 image no container uses (300 MiB as reported): app:0.9".to_string(),
        ),
        (
            Severity::Info,
            "1 volume no container mounts: orphan".to_string(),
        ),
    ] {
        assert!(said.contains(&want), "{want:?} not in {said:#?}");
    }
    for quiet in ["roomy", "calm"] {
        assert!(
            !said.iter().any(|(_, t)| t.contains(quiet)),
            "{quiet}: {said:#?}"
        );
    }
    let sick = got.iter().find(|i| i.text.contains("sick")).unwrap();
    assert_eq!(sick.subject, Some(id(EntityKind::Container, "sick")));
}

#[test]
fn a_pci_link_with_fewer_lanes_than_it_could_have_is_named() {
    let pci = |key: &str, width: f64, max: f64| {
        node(EntityKind::PciDevice, key, key)
            .text("kind", "display controller")
            .metric("link_width", Metric::f64(width))
            .metric("max_link_width", Metric::f64(max))
            // A slower link at idle is power saving, not worth a word.
            .metric("link_speed_gts", Metric::f64(2.5))
            .metric("max_link_speed_gts", Metric::f64(16.0))
    };
    let g = graph(
        &[],
        vec![
            pci("0000:03:00.0", 8.0, 16.0),
            pci("0000:01:00.0", 16.0, 16.0),
        ],
    );
    let got = insights(&g);
    assert_eq!(
        texts(&got),
        [(
            Severity::Info,
            "display controller 0000:03:00.0 links with 8 of its 16 PCIe lanes, half its bandwidth"
                .to_string()
        )]
    );
    assert_eq!(
        got[0].subject,
        Some(EntityId::new(EntityKind::PciDevice, "0000:03:00.0"))
    );
}

#[test]
fn a_cooling_device_that_throttles_is_named_with_what_it_throttles() {
    let cd = |key: &str, name: &str, v: f64| {
        node(EntityKind::Sensor, key, name)
            .attr("sensor_kind", "cooling")
            .metric("value", Metric::f64(v))
            .metric("max_cooling_state", Metric::f64(3.0))
    };
    let mut g = graph(
        &[],
        vec![
            cd(
                "thermal/cooling_device0",
                "PCIe_Port_Link_Speed_0000:00:06.0",
                3.0,
            ),
            cd("thermal/cooling_device3", "Processor", 0.0),
        ],
    );
    let mut p = GraphPatch::new(CollectorId("t"), 2, Timestamp(2));
    p.edge(EdgeUpdate::new(
        EdgeKind::ObservedOn,
        EntityId::new(EntityKind::Sensor, "thermal/cooling_device0"),
        EntityId::new(EntityKind::PciDevice, "0000:00:06.0"),
        Evidence::KernelConfirmed,
    ));
    g.apply(p);
    assert_eq!(
        texts(&insights(&g)),
        [(
            Severity::Info,
            "PCI function 0000:00:06.0 is thermally throttled: its cooling device is at 3 of 3"
                .to_string()
        )]
    );
}

#[test]
fn memory_errors_are_named_by_the_module_that_had_them() {
    let m = |key: &str, ce: u64, ue: u64| {
        node(EntityKind::MemoryModule, key, key)
            .metric("memory_corrected_errors_total", Metric::u64(ce))
            .metric("memory_uncorrected_errors_total", Metric::u64(ue))
    };
    let g = graph(
        &[],
        vec![m("DIMM_A", 0, 2), m("DIMM_B", 7, 0), m("DIMM_C", 0, 0)],
    );
    assert_eq!(
        texts(&insights(&g)),
        [
            (Severity::Critical, "memory module DIMM_A lost data: 2 errors ECC could not correct".to_string()),
            (Severity::Warning, "memory module DIMM_B had 7 corrected errors; a growing count predicts a failing module".to_string()),
        ]
    );
}

#[test]
fn an_rdma_port_that_is_not_active_or_lost_its_link_is_named() {
    let port = |key: &str, state: &str, downed: u64| {
        node(EntityKind::RdmaPort, key, &format!("{key} port 1"))
            .text("state", state)
            .text("physical_state", "LinkUp")
            .text("link_layer", "InfiniBand")
            .metric("rdma_link_downed_total", Metric::u64(downed))
    };
    let g = graph(
        &[],
        vec![
            port("mlx5_0/1", "INIT", 0),
            port("mlx5_1/1", "ACTIVE", 2),
            port("mlx5_2/1", "ACTIVE", 0),
        ],
    );
    assert_eq!(
        texts(&insights(&g)),
        [
            (
                Severity::Warning,
                "RDMA port mlx5_0/1 port 1 has its link up but is INIT, not active (on InfiniBand: no subnet manager has configured it)".to_string()
            ),
            (
                Severity::Warning,
                "RDMA port mlx5_1/1 port 1 lost its link 2 times after errors it could not recover from".to_string()
            ),
        ]
    );
}

#[test]
fn hardware_errors_lead_to_the_hardware_the_latest_names() {
    let mut g = graph(&[("hardware_errors_total", 2.0)], vec![]);
    let pci = EntityId::new(EntityKind::PciDevice, "0000:05:00.0");
    let mut p = GraphPatch::new(CollectorId("t"), 2, Timestamp(2));
    for (text, subject) in [
        ("Hardware error: mce: Machine check events logged", None),
        (
            "Hardware error: pcieport 0000:00:1c.0: AER: Corrected error received: 0000:05:00.0",
            Some(pci.clone()),
        ),
    ] {
        let mut e = rtop_core::TelemetryEvent::new(
            Timestamp(2),
            Severity::Critical,
            rtop_core::EventCategory::Hardware,
            CollectorId("security"),
            text,
        );
        e.subjects.extend(subject);
        p.events.push(e);
    }
    g.apply(p);
    let found = insights(&g);
    assert_eq!(
        texts(&found),
        [(
            Severity::Critical,
            "the kernel reported 2 hardware errors; the latest concerns PCI function 0000:05:00.0"
                .to_string()
        )]
    );
    assert_eq!(found[0].subject, Some(pci));
}

#[test]
fn corrected_hardware_errors_only_warn() {
    let mut g = graph(&[("hardware_errors_total", 1.0)], vec![]);
    let mut p = GraphPatch::new(CollectorId("t"), 2, Timestamp(2));
    p.events.push(rtop_core::TelemetryEvent::new(
        Timestamp(2),
        Severity::Warning,
        rtop_core::EventCategory::Hardware,
        CollectorId("security"),
        "Hardware error: EDAC MC1: 1 CE memory read error",
    ));
    g.apply(p);
    assert_eq!(
        texts(&insights(&g)),
        [(
            Severity::Warning,
            "the kernel reported 1 hardware error, corrected".to_string()
        )]
    );
}
