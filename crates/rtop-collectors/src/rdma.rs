// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for seeing what an RDMA fabric
// carries and where its links degrade for its clients. If your team needs
// expertise in InfiniBand and RoCE observability then you can procure our
// services by sending an email to info@swedishembedded.com.

//! RDMA devices and their ports, as the kernel's InfiniBand class presents
//! them (`/sys/class/infiniband`, a stable sysfs ABI): every port's state,
//! link layer and rate, the traffic and packets it carries, and the errors
//! its link counted.
//!
//! A device is `observed_on` the PCI function it sits on and `contains` its
//! ports; a RoCE port is `backed_by` the network interface it runs over.
//! Node and port GUIDs identify the machine, so they are never read.

use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate, Scope,
    Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use crate::sysfs::{contains, push_texts, sorted_dir};
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("rdma");
const CLASS: &str = "/sys/class/infiniband";
/// Devices and ports read per sample.
const MAX_DEVICES: usize = 64;
const MAX_PORTS: usize = 16;
/// The data counters count octets divided by four.
const OCTETS_PER_UNIT: u64 = 4;
/// A 32-bit port counter stops at its maximum rather than wrapping.
const SATURATED: u64 = u32::MAX as u64;

/// Counters that only ever grow, as error totals.
const ERRORS: [(&str, &str); 7] = [
    ("rdma_symbol_errors_total", "symbol_error"),
    ("rdma_receive_errors_total", "port_rcv_errors"),
    ("rdma_transmit_discards_total", "port_xmit_discards"),
    ("rdma_link_downed_total", "link_downed"),
    ("rdma_link_recoveries_total", "link_error_recovery"),
    (
        "rdma_link_integrity_errors_total",
        "local_link_integrity_errors",
    ),
    (
        "rdma_buffer_overruns_total",
        "excessive_buffer_overrun_errors",
    ),
];

/// Counters shown as rates: `(key, file, units of the file per unit shown)`.
const RATES: [(&str, &str, u64); 4] = [
    ("rx_bytes_per_second", "port_rcv_data", OCTETS_PER_UNIT),
    ("tx_bytes_per_second", "port_xmit_data", OCTETS_PER_UNIT),
    ("rx_packets_per_second", "port_rcv_packets", 1),
    ("tx_packets_per_second", "port_xmit_packets", 1),
];

pub fn device_id(name: &str) -> EntityId {
    EntityId::new(EntityKind::RdmaDevice, name)
}

pub fn port_id(device: &str, port: &str) -> EntityId {
    EntityId::new(EntityKind::RdmaPort, format_args!("{device}/{port}"))
}

#[derive(Debug)]
pub struct RdmaCollector {
    env: Env,
    rates: RateTracker<(String, &'static str)>,
}

impl RdmaCollector {
    pub fn new(env: Env) -> Self {
        RdmaCollector {
            env,
            rates: RateTracker::default(),
        }
    }
}

/// `4: ACTIVE` → `ACTIVE`: the kernel prefixes an enumeration's value;
/// other text is only trimmed.
fn enumerated(text: &str) -> &str {
    text.split_once(": ").map_or(text, |(_, name)| name).trim()
}

/// `100 Gb/sec (4X EDR)` → 100.
fn gigabits(rate: &str) -> Option<f64> {
    let (value, unit) = rate.trim().split_once(' ')?;
    unit.starts_with("Gb/sec")
        .then(|| value.parse().ok())
        .flatten()
}

impl RdmaCollector {
    fn port(
        &mut self,
        fs: &dyn KernelFs,
        device: &str,
        port: &str,
        ctx: &SampleContext,
    ) -> (NodeUpdate, Option<String>) {
        let dir = format!("{CLASS}/{device}/ports/{port}");
        let attr = |f: &str| fs.read_attr(&format!("{dir}/{f}")).ok();
        let mut n = NodeUpdate::new(EntityKind::RdmaPort, port_id(device, port))
            .authoritative()
            .text("name", &format!("{device} port {port}"));
        let texts = [
            ("state", "state"),
            ("physical_state", "phys_state"),
            ("link_layer", "link_layer"),
            ("rate", "rate"),
        ];
        push_texts(fs, &mut n, &dir, &texts, enumerated);
        if let Some(gbps) = attr("rate").as_deref().and_then(gigabits) {
            n.push_metric("rdma_link_rate_gbps", Metric::f64(gbps));
        }
        let counter = |f: &str| fs.read_u64(&format!("{dir}/counters/{f}")).ok();
        for (key, file) in ERRORS {
            if let Some(v) = counter(file) {
                n.push_metric(key, Metric::u64(v));
            }
        }
        for (key, file, scale) in RATES {
            let Some(v) = counter(file) else { continue };
            let m = if v == SATURATED {
                Metric::unavailable(Unavailable::NotMeasurable)
            } else {
                let key = (format!("{device}/{port}"), key);
                self.rates
                    .metric(key, v.saturating_mul(scale), ctx.now, CounterWidth::Bits64)
            };
            n.push_metric(key, m);
        }
        let netdev = attr("gid_attrs/ndevs/0").filter(|d| !d.trim().is_empty());
        (n, netdev.map(|d| d.trim().to_owned()))
    }
}

impl Collector for RdmaCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(2),
            isolation: Isolation::Fast,
            essential: false,
            nice: 0,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = self.env.fs.clone();
        let fs = fs.as_ref();
        fs.read_dir(CLASS)
            .map_err(|e| CollectorError::from_kernel(CLASS, &e))?;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::RdmaDevice))
            .complete(Scope::Nodes(EntityKind::RdmaPort))
            .complete(Scope::Edges(EdgeKind::Contains))
            .complete(Scope::Edges(EdgeKind::ObservedOn))
            .complete(Scope::Edges(EdgeKind::BackedBy));
        self.rates.begin();
        for device in sorted_dir(fs, CLASS).into_iter().take(MAX_DEVICES) {
            let dir = format!("{CLASS}/{device}");
            let id = device_id(&device);
            let mut n = NodeUpdate::new(EntityKind::RdmaDevice, id.clone())
                .authoritative()
                .text("name", &device);
            let texts = [
                ("node_type", "node_type"),
                ("firmware", "fw_ver"),
                ("model", "hca_type"),
                ("board", "board_id"),
            ];
            push_texts(fs, &mut n, &dir, &texts, enumerated);
            patch.node(n);
            let pci = fs.read_link(&format!("{dir}/device")).ok();
            if let Some(address) = pci.as_deref().and_then(|l| l.rsplit('/').next()) {
                patch.edge(EdgeUpdate::new(
                    EdgeKind::ObservedOn,
                    id.clone(),
                    crate::pci::device_id(address),
                    Evidence::KernelConfirmed,
                ));
            }
            let ports = sorted_dir(fs, &format!("{dir}/ports"));
            for port in ports.iter().take(MAX_PORTS) {
                let (node, netdev) = self.port(fs, &device, port, ctx);
                patch.node(node);
                let port = port_id(&device, port);
                patch.edge(contains(id.clone(), port.clone()));
                if let Some(netdev) = netdev {
                    patch.edge(EdgeUpdate::new(
                        EdgeKind::BackedBy,
                        port,
                        crate::network::interface_id(&netdev),
                        Evidence::KernelConfirmed,
                    ));
                }
            }
        }
        self.rates.sweep();
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Arc;

    fn port_files(fs: &MemoryKernelFs, port: &str, received: u64) {
        for (f, v) in [
            ("state", "4: ACTIVE".to_owned()),
            ("phys_state", "5: LinkUp".to_owned()),
            ("link_layer", "Ethernet".to_owned()),
            ("rate", "100 Gb/sec (4X EDR)".to_owned()),
            ("gid_attrs/ndevs/0", "ens1f0".to_owned()),
            ("counters/port_rcv_data", received.to_string()),
            ("counters/port_xmit_data", SATURATED.to_string()),
            ("counters/port_rcv_packets", "10".to_owned()),
            ("counters/symbol_error", "3".to_owned()),
            ("counters/link_downed", "1".to_owned()),
        ] {
            fs.file(&format!("{port}/{f}"), format!("{v}\n"));
        }
    }

    fn at(c: &mut RdmaCollector, g: &mut SystemGraph, secs: u64) {
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(secs * 1000),
                sequence: secs,
            })
            .unwrap();
        g.apply(s.patch);
    }

    #[test]
    fn devices_contain_ports_that_count_traffic_and_link_errors() {
        let fs = Arc::new(MemoryKernelFs::new());
        let dev = format!("{CLASS}/mlx5_0");
        for (f, v) in [
            ("node_type", "1: CA"),
            ("fw_ver", "28.39.1002"),
            ("hca_type", "MT4123"),
            ("board_id", "MT_0000000222"),
            ("node_guid", "never:read"),
        ] {
            fs.file(&format!("{dev}/{f}"), format!("{v}\n"));
        }
        fs.link(&format!("{dev}/device"), "../../../0000:3b:00.0");
        let port = format!("{dev}/ports/1");
        port_files(&fs, &port, 1000);
        let mut c = RdmaCollector::new(Env::simulated(fs.clone(), Arc::default()));
        let mut g = SystemGraph::default();
        at(&mut c, &mut g, 1);
        port_files(&fs, &port, 1250);
        at(&mut c, &mut g, 2);

        let d = g.node(&device_id("mlx5_0")).unwrap();
        assert_eq!(
            (d.text("node_type"), d.text("firmware"), d.text("model")),
            (Some("CA"), Some("28.39.1002"), Some("MT4123"))
        );
        assert!(
            d.attrs
                .values()
                .all(|a| a.value.as_text() != Some("never:read")),
            "GUIDs identify the machine"
        );
        let p = g.node(&port_id("mlx5_0", "1")).unwrap();
        assert_eq!(
            (
                p.text("state"),
                p.text("physical_state"),
                p.text("link_layer")
            ),
            (Some("ACTIVE"), Some("LinkUp"), Some("Ethernet"))
        );
        assert_eq!(p.f64("rdma_link_rate_gbps"), Some(100.0));
        // 250 units of four octets in one second.
        assert_eq!(p.f64("rx_bytes_per_second"), Some(1000.0));
        assert!(
            p.metric("tx_bytes_per_second")
                .is_some_and(|m| m.value().is_none()),
            "a saturated 32-bit counter measures nothing"
        );
        assert_eq!(
            (
                p.f64("rdma_symbol_errors_total"),
                p.f64("rdma_link_downed_total")
            ),
            (Some(3.0), Some(1.0))
        );
        let edge = |kind| {
            g.edges_of(kind)
                .next()
                .map(|e| (e.key.source.clone(), e.key.target.clone()))
        };
        assert_eq!(
            edge(EdgeKind::ObservedOn),
            Some((device_id("mlx5_0"), crate::pci::device_id("0000:3b:00.0")))
        );
        assert_eq!(
            edge(EdgeKind::Contains),
            Some((device_id("mlx5_0"), port_id("mlx5_0", "1")))
        );
        assert_eq!(
            edge(EdgeKind::BackedBy),
            Some((
                port_id("mlx5_0", "1"),
                crate::network::interface_id("ens1f0")
            ))
        );

        let none = RdmaCollector::new(Env::simulated(
            Arc::new(MemoryKernelFs::new()),
            Arc::default(),
        ))
        .sample(&SampleContext {
            now: Timestamp::ZERO,
            sequence: 1,
        });
        assert!(none.is_err(), "no RDMA devices: the collector says so");
    }
}
