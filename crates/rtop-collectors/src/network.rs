// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Network interfaces (`/proc/net/dev`) and protocol counters
//! (`/proc/net/snmp`).

use std::collections::HashMap;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, EntityId, EntityKind, Metric, NodeUpdate, Scope, Timestamp, Unavailable,
};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::net::{self, NetDev};

use crate::totals::PairTotal;
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("network");

/// What an interface is, decided when it first appears.
#[derive(Debug, Clone, Copy)]
struct Nic {
    physical: bool,
    /// A fabric NIC with hardware telemetry.
    fabric: bool,
}

/// Fabric counters: metric key and telemetry file. Their host totals are
/// published under the same keys.
const FABRIC_COUNTERS: [(&str, &str); 2] = [
    ("fabric_rx_bytes_per_second", "hni_sts_rx_ok_octets"),
    ("fabric_tx_bytes_per_second", "hni_sts_tx_ok_octets"),
];

/// Per-interface traffic rates, in the order of the counters of
/// `/proc/net/dev`: receive then transmit of bytes, packets, errors, drops.
const TRAFFIC_RATES: [&str; 8] = [
    "rx_bytes_per_second",
    "tx_bytes_per_second",
    "rx_packets_per_second",
    "tx_packets_per_second",
    "rx_errors_per_second",
    "tx_errors_per_second",
    "rx_dropped_per_second",
    "tx_dropped_per_second",
];

/// Protocol counters of `/proc/net/snmp` published as host rates.
const SNMP_RATES: [(&str, &str, &str); 7] = [
    ("Tcp", "RetransSegs", "tcp_retransmits_per_second"),
    ("Tcp", "ActiveOpens", "tcp_active_opens_per_second"),
    ("Tcp", "PassiveOpens", "tcp_passive_opens_per_second"),
    ("Tcp", "InErrs", "tcp_in_errors_per_second"),
    ("Tcp", "AttemptFails", "tcp_attempt_fails_per_second"),
    ("Udp", "InErrors", "udp_in_errors_per_second"),
    ("Udp", "RcvbufErrors", "udp_rcvbuf_errors_per_second"),
];

#[derive(Debug)]
pub struct NetworkCollector {
    env: Env,
    rates: RateTracker<(String, &'static str)>,
    nics: HashMap<String, Nic>,
}

impl NetworkCollector {
    pub fn new(env: Env) -> Self {
        NetworkCollector {
            env,
            rates: RateTracker::new(),
            nics: HashMap::new(),
        }
    }

    fn nic(&mut self, name: &str) -> Nic {
        let fs = self.env.fs.as_ref();
        *self.nics.entry(name.to_owned()).or_insert_with(|| {
            let sys = format!("/sys/class/net/{name}");
            let physical = fs.read_link(&format!("{sys}/device")).is_ok();
            Nic {
                physical,
                fabric: physical
                    && fs
                        .read_attr(&format!("{sys}/device/telemetry/{}", FABRIC_COUNTERS[0].1))
                        .is_ok(),
            }
        })
    }

    fn rate(&mut self, name: &str, key: &'static str, v: u64, now: Timestamp) -> Metric {
        self.rates
            .metric((name.to_owned(), key), v, now, CounterWidth::Bits64)
    }

    /// Interface node with its link properties and, for fabric NICs, the
    /// hardware counters (their rates are added to `fabric_total`).
    fn describe(
        &mut self,
        name: &str,
        now: Timestamp,
        fabric_total: &mut [Option<f64>; 2],
    ) -> NodeUpdate {
        let fs = self.env.fs.clone();
        let sys = format!("/sys/class/net/{name}");
        let nic = self.nic(name);
        let mut n = NodeUpdate::new(EntityKind::Interface, interface_id(name))
            .text("name", name)
            .attr("physical", nic.physical);
        if let Ok(s) = fs.read_attr(&format!("{sys}/operstate")) {
            n = n.attr("operstate", s);
        }
        if let Ok(speed) = fs.read_i64(&format!("{sys}/speed")) {
            // -1 = unknown (down links, virtual devices).
            n.push_metric(
                "link_speed_mbps",
                if speed > 0 {
                    Metric::i64(speed)
                } else {
                    Metric::unavailable(Unavailable::NotMeasurable)
                },
            );
        }
        if let Ok(mtu) = fs.read_u64(&format!("{sys}/mtu")) {
            n.push_metric("mtu", Metric::u64(mtu));
        }
        if nic.fabric {
            n = self.fabric(n.attr("fabric", "cxi"), name, now, fabric_total);
        }
        if fs.read_dir(&format!("{sys}/wireless")).is_ok() {
            n = n.attr("wireless", true);
        }
        n
    }

    /// HPE Slingshot (CXI) NICs count all traffic, including the
    /// kernel-bypass RDMA the netdev counters never see.
    fn fabric(
        &mut self,
        mut n: NodeUpdate,
        name: &str,
        now: Timestamp,
        fabric_total: &mut [Option<f64>; 2],
    ) -> NodeUpdate {
        let fs = self.env.fs.clone();
        let sys = format!("/sys/class/net/{name}/device");
        for (k, f) in [("fabric_link", "link"), ("fabric_speed", "speed")] {
            if let Ok(v) = fs.read_attr(&format!("{sys}/port/{f}")) {
                n = n.text(k, &v);
            }
        }
        for (slot, (k, f)) in FABRIC_COUNTERS.into_iter().enumerate() {
            let counter = fs
                .read_attr(&format!("{sys}/telemetry/{f}"))
                .ok()
                .and_then(|t| cxi_counter(&t));
            if let Some(v) = counter {
                let m = self.rate(name, k, v, now);
                if let Some(r) = m.as_f64() {
                    *fabric_total[slot].get_or_insert(0.0) += r;
                }
                n.push_metric(k, m);
            }
        }
        n
    }

    /// Traffic counters of one interface as rates, and as totals.
    fn traffic(&mut self, d: &NetDev, now: Timestamp, n: &mut NodeUpdate, total: &mut PairTotal) {
        let counters = [
            d.rx_bytes,
            d.tx_bytes,
            d.rx_packets,
            d.tx_packets,
            d.rx_errors,
            d.tx_errors,
            d.rx_dropped,
            d.tx_dropped,
        ];
        let rates = std::array::from_fn::<_, 8, _>(|i| {
            self.rate(&d.name, TRAFFIC_RATES[i], counters[i], now)
        });
        if d.name != "lo" {
            total.add(&rates[0], &rates[1]);
        }
        for (k, m) in TRAFFIC_RATES.into_iter().zip(rates) {
            n.push_metric(k, m);
        }
        n.push_metric("rx_bytes_total", Metric::u64(d.rx_bytes));
        n.push_metric("tx_bytes_total", Metric::u64(d.tx_bytes));
    }

    /// Host node: traffic and fabric totals, then the protocol counters.
    fn host(
        &mut self,
        now: Timestamp,
        total: &PairTotal,
        fabric_total: [Option<f64>; 2],
    ) -> NodeUpdate {
        let mut h = NodeUpdate::new(EntityKind::Host, EntityId::host());
        for ((k, _), v) in FABRIC_COUNTERS.into_iter().zip(fabric_total) {
            if let Some(v) = v {
                h.push_metric(k, Metric::f64(v));
            }
        }
        let [rx, tx] = total.metrics();
        h.push_metric("network_rx_bytes_per_second", rx);
        h.push_metric("network_tx_bytes_per_second", tx);
        if let Ok(snmp) = self.env.fs.read_string("/proc/net/snmp", SMALL) {
            for (proto, field, v) in net::snmp(&snmp) {
                if (proto.as_str(), field.as_str()) == ("Tcp", "CurrEstab") {
                    h.push_metric("tcp_established", Metric::i64(v));
                } else if let Some((_, _, key)) = SNMP_RATES
                    .iter()
                    .find(|(p, f, _)| (*p, *f) == (proto.as_str(), field.as_str()))
                {
                    let m = self.rate("", key, u64::try_from(v).unwrap_or(0), now);
                    h.push_metric(key, m);
                }
            }
        }
        h
    }
}

/// A CXI telemetry counter: `<value>@<seconds>.<nanoseconds>`.
pub fn cxi_counter(text: &str) -> Option<u64> {
    text.trim().split('@').next()?.parse().ok()
}

pub fn interface_id(name: &str) -> EntityId {
    EntityId::new(EntityKind::Interface, name)
}

impl Collector for NetworkCollector {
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
        let text = self.env.read_required("/proc/net/dev")?;
        let now = ctx.now;
        let mut patch = ctx.patch(ID).complete(Scope::Nodes(EntityKind::Interface));
        let mut total = PairTotal::default();
        // Fabric totals over every fabric NIC; `None` without one.
        let mut fabric_total = [None; 2];
        self.rates.begin();
        let devs = net::net_dev(&text);
        for d in &devs {
            let mut n = self.describe(&d.name, now, &mut fabric_total);
            self.traffic(d, now, &mut n, &mut total);
            patch.node(n);
        }
        self.nics.retain(|k, _| devs.iter().any(|d| &d.name == k));
        let host = self.host(now, &total, fabric_total);
        self.rates.sweep();
        patch.node(host);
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
    use rtop_linux::{KernelFs, MemoryKernelFs};
    use std::sync::Arc;

    /// One interface of `/proc/net/dev`; counters not named are zero.
    #[derive(Default, Clone)]
    struct If {
        name: &'static str,
        rx_bytes: u64,
        rx_packets: u64,
        rx_errors: u64,
        rx_dropped: u64,
        tx_bytes: u64,
        tx_packets: u64,
        tx_errors: u64,
        tx_dropped: u64,
    }

    fn iface(name: &'static str) -> If {
        If {
            name,
            ..If::default()
        }
    }

    fn net_dev(ifs: &[If]) -> String {
        let mut t = String::from("Inter-|   Receive\n face |bytes packets\n");
        for i in ifs {
            t += &format!(
                "{:>6}: {} {} {} {} 0 0 0 0 {} {} {} {} 0 0 0 0\n",
                i.name,
                i.rx_bytes,
                i.rx_packets,
                i.rx_errors,
                i.rx_dropped,
                i.tx_bytes,
                i.tx_packets,
                i.tx_errors,
                i.tx_dropped
            );
        }
        t
    }

    fn snmp(tcp: &[(&str, i64)], udp: &[(&str, i64)]) -> String {
        let proto = |p: &str, f: &[(&str, i64)]| {
            let names: Vec<_> = f.iter().map(|(n, _)| *n).collect();
            let vals: Vec<_> = f.iter().map(|(_, v)| v.to_string()).collect();
            format!("{p}: {}\n{p}: {}\n", names.join(" "), vals.join(" "))
        };
        proto("Tcp", tcp) + &proto("Udp", udp)
    }

    struct Rig {
        fs: Arc<MemoryKernelFs>,
        c: NetworkCollector,
    }

    impl Rig {
        fn new() -> Self {
            let fs = Arc::new(MemoryKernelFs::new());
            let dynfs: Arc<dyn KernelFs> = fs.clone();
            Rig {
                c: NetworkCollector::new(Env::simulated(dynfs, Arc::default())),
                fs,
            }
        }

        fn devs(&self, ifs: &[If]) {
            self.fs.file("/proc/net/dev", net_dev(ifs));
        }

        fn sample(&mut self, secs: u64) -> SystemGraph {
            let s = self
                .c
                .sample(&SampleContext {
                    now: Timestamp::from_millis(secs * 1000),
                    sequence: secs,
                })
                .unwrap();
            assert_eq!(s.degraded, None);
            let mut g = SystemGraph::default();
            g.apply(s.patch);
            g
        }
    }

    fn nic<'a>(g: &'a SystemGraph, name: &str) -> &'a rtop_core::Node {
        g.node(&interface_id(name)).unwrap()
    }

    fn host(g: &SystemGraph) -> &rtop_core::Node {
        g.node(&EntityId::host()).unwrap()
    }

    fn pending() -> Option<Metric> {
        Some(Metric::unavailable(Unavailable::Pending))
    }

    const RATE_KEYS: [&str; 8] = [
        "rx_bytes_per_second",
        "tx_bytes_per_second",
        "rx_packets_per_second",
        "tx_packets_per_second",
        "rx_errors_per_second",
        "tx_errors_per_second",
        "rx_dropped_per_second",
        "tx_dropped_per_second",
    ];

    #[test]
    fn without_net_dev_the_collector_is_unsupported() {
        let mut rig = Rig::new();
        let e = rig
            .c
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 0,
            })
            .unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
    }

    #[test]
    fn the_first_sample_has_totals_but_no_rates() {
        let mut rig = Rig::new();
        rig.devs(&[If {
            rx_bytes: 700,
            tx_bytes: 800,
            ..iface("eth0")
        }]);
        let g = rig.sample(1);
        let n = nic(&g, "eth0");
        assert_eq!(n.text("name"), Some("eth0"));
        for k in RATE_KEYS {
            assert_eq!(n.metric(k), pending().as_ref(), "{k}");
        }
        assert_eq!(n.metric("rx_bytes_total"), Some(&Metric::u64(700)));
        assert_eq!(n.metric("tx_bytes_total"), Some(&Metric::u64(800)));
        let h = host(&g);
        for k in ["network_rx_bytes_per_second", "network_tx_bytes_per_second"] {
            assert_eq!(h.metric(k), pending().as_ref(), "{k}");
        }
        // No fabric NIC: no fabric totals at all; no snmp: no protocol metrics.
        assert!(h.metric("fabric_rx_bytes_per_second").is_none());
        assert!(h.metric("tcp_established").is_none());
        assert!(h.metric("tcp_retransmits_per_second").is_none());
    }

    #[test]
    fn rates_are_per_elapsed_second_and_loopback_is_not_in_the_host_total() {
        let mut rig = Rig::new();
        rig.devs(&[iface("lo"), iface("eth0"), iface("wlan0")]);
        rig.sample(1);
        let step = |name| If {
            rx_bytes: 4000,
            tx_bytes: 2000,
            rx_packets: 40,
            tx_packets: 20,
            rx_errors: 4,
            tx_errors: 2,
            rx_dropped: 8,
            tx_dropped: 6,
            ..iface(name)
        };
        rig.devs(&[step("lo"), step("eth0"), step("wlan0")]);
        let g = rig.sample(3);
        let n = nic(&g, "eth0");
        let f = |k| n.f64(k).unwrap();
        assert_eq!(f("rx_bytes_per_second"), 2000.0);
        assert_eq!(f("tx_bytes_per_second"), 1000.0);
        assert_eq!(f("rx_packets_per_second"), 20.0);
        assert_eq!(f("tx_packets_per_second"), 10.0);
        assert_eq!(f("rx_errors_per_second"), 2.0);
        assert_eq!(f("tx_errors_per_second"), 1.0);
        assert_eq!(f("rx_dropped_per_second"), 4.0);
        assert_eq!(f("tx_dropped_per_second"), 3.0);
        assert_eq!(nic(&g, "lo").f64("rx_bytes_per_second"), Some(2000.0));
        let h = host(&g);
        assert_eq!(h.f64("network_rx_bytes_per_second"), Some(4000.0));
        assert_eq!(h.f64("network_tx_bytes_per_second"), Some(2000.0));
    }

    #[test]
    fn a_counter_reset_is_explained_and_adds_nothing_to_the_total() {
        let mut rig = Rig::new();
        rig.devs(&[If {
            rx_bytes: 900,
            tx_bytes: 100,
            ..iface("eth0")
        }]);
        rig.sample(1);
        rig.devs(&[If {
            rx_bytes: 10,
            tx_bytes: 200,
            ..iface("eth0")
        }]);
        let g = rig.sample(2);
        let n = nic(&g, "eth0");
        assert_eq!(
            n.metric("rx_bytes_per_second"),
            Some(&Metric::unavailable(Unavailable::CounterReset))
        );
        assert_eq!(n.f64("tx_bytes_per_second"), Some(100.0));
        assert_eq!(
            host(&g).metric("network_rx_bytes_per_second"),
            pending().as_ref()
        );
    }

    #[test]
    fn a_new_interface_joins_the_total_with_its_second_sample() {
        let mut rig = Rig::new();
        rig.devs(&[iface("eth0")]);
        rig.sample(1);
        let moved = |name, n| If {
            rx_bytes: n,
            tx_bytes: n,
            ..iface(name)
        };
        rig.devs(&[moved("eth0", 50), moved("eth1", 5000)]);
        let g = rig.sample(2);
        assert_eq!(host(&g).f64("network_rx_bytes_per_second"), Some(50.0));
        assert_eq!(
            nic(&g, "eth1").metric("rx_bytes_per_second"),
            pending().as_ref()
        );
        // It disappears and returns: a first observation again.
        rig.devs(&[moved("eth0", 60)]);
        let g = rig.sample(3);
        assert!(g.node(&interface_id("eth1")).is_none());
        rig.devs(&[moved("eth0", 70), moved("eth1", 9000)]);
        let g = rig.sample(4);
        assert_eq!(
            nic(&g, "eth1").metric("rx_bytes_per_second"),
            pending().as_ref()
        );
    }

    #[test]
    fn link_attributes_come_from_sysfs_and_unreadable_ones_are_omitted() {
        let mut rig = Rig::new();
        rig.devs(&[iface("eth0"), iface("wlan0"), iface("br0"), iface("veth1")]);
        rig.fs
            .link("/sys/class/net/eth0/device", "../../../0000:00:1f.6");
        rig.fs.file("/sys/class/net/eth0/operstate", "up\n");
        rig.fs.file("/sys/class/net/eth0/speed", "1000\n");
        rig.fs.file("/sys/class/net/eth0/mtu", "1500\n");
        rig.fs.dir("/sys/class/net/wlan0/wireless");
        // -1: unknown speed of a link that is down.
        rig.fs.file("/sys/class/net/br0/speed", "-1\n");
        rig.fs.file("/sys/class/net/br0/mtu", "jumbo\n");
        rig.fs.file("/sys/class/net/veth1/speed", "0\n");
        let g = rig.sample(1);
        let e = nic(&g, "eth0");
        assert_eq!(e.attr("physical"), Some(&true.into()));
        assert_eq!(e.text("operstate"), Some("up"));
        assert_eq!(e.metric("link_speed_mbps"), Some(&Metric::i64(1000)));
        assert_eq!(e.metric("mtu"), Some(&Metric::u64(1500)));
        assert!(e.attr("wireless").is_none() && e.attr("fabric").is_none());
        let w = nic(&g, "wlan0");
        assert_eq!(w.attr("physical"), Some(&false.into()));
        assert_eq!(w.attr("wireless"), Some(&true.into()));
        assert!(w.attr("operstate").is_none());
        assert!(w.metric("link_speed_mbps").is_none() && w.metric("mtu").is_none());
        let unknown = Some(Metric::unavailable(Unavailable::NotMeasurable));
        assert_eq!(nic(&g, "br0").metric("link_speed_mbps"), unknown.as_ref());
        assert!(nic(&g, "br0").metric("mtu").is_none());
        assert_eq!(nic(&g, "veth1").metric("link_speed_mbps"), unknown.as_ref());
    }

    #[test]
    fn whether_an_interface_is_physical_is_decided_once_while_it_exists() {
        let mut rig = Rig::new();
        rig.devs(&[iface("eth0")]);
        rig.fs.link("/sys/class/net/eth0/device", "../x");
        assert_eq!(
            nic(&rig.sample(1), "eth0").attr("physical"),
            Some(&true.into())
        );
        rig.fs.remove("/sys/class/net/eth0/device");
        assert_eq!(
            nic(&rig.sample(2), "eth0").attr("physical"),
            Some(&true.into())
        );
        // Gone and back: decided afresh.
        rig.devs(&[]);
        rig.sample(3);
        rig.devs(&[iface("eth0")]);
        assert_eq!(
            nic(&rig.sample(4), "eth0").attr("physical"),
            Some(&false.into())
        );
    }

    fn cxi(rig: &Rig, name: &str, rx: u64, tx: u64) {
        let tele = format!("/sys/class/net/{name}/device/telemetry");
        rig.fs.file(
            &format!("{tele}/hni_sts_rx_ok_octets"),
            format!("{rx}@1.5\n"),
        );
        rig.fs.file(
            &format!("{tele}/hni_sts_tx_ok_octets"),
            format!("{tx}@1.5\n"),
        );
    }

    #[test]
    fn fabric_nics_publish_hardware_rates_and_host_totals() {
        let mut rig = Rig::new();
        rig.devs(&[iface("cxi0"), iface("cxi1"), iface("eth0")]);
        for n in ["cxi0", "cxi1"] {
            rig.fs
                .link(&format!("/sys/class/net/{n}/device"), "../../0000:41:00.0");
        }
        rig.fs.file("/sys/class/net/cxi0/device/port/link", "up\n");
        rig.fs
            .file("/sys/class/net/cxi0/device/port/speed", "200G\n");
        cxi(&rig, "cxi0", 1000, 0);
        cxi(&rig, "cxi1", 0, 500);
        // Not a physical device: its telemetry files are not looked at.
        cxi(&rig, "eth0", 0, 0);
        let g = rig.sample(1);
        let c = nic(&g, "cxi0");
        assert_eq!(c.text("fabric"), Some("cxi"));
        assert_eq!(c.text("fabric_link"), Some("up"));
        assert_eq!(c.text("fabric_speed"), Some("200G"));
        assert_eq!(c.metric("fabric_rx_bytes_per_second"), pending().as_ref());
        assert!(nic(&g, "cxi1").text("fabric_link").is_none());
        assert!(nic(&g, "eth0").attr("fabric").is_none());
        assert!(
            host(&g).metric("fabric_rx_bytes_per_second").is_none(),
            "a total exists only once some fabric NIC has a rate"
        );
        cxi(&rig, "cxi0", 5000, 100);
        cxi(&rig, "cxi1", 2000, 1500);
        let g = rig.sample(3);
        assert_eq!(
            nic(&g, "cxi0").f64("fabric_rx_bytes_per_second"),
            Some(2000.0)
        );
        assert_eq!(
            nic(&g, "cxi0").f64("fabric_tx_bytes_per_second"),
            Some(50.0)
        );
        let h = host(&g);
        assert_eq!(h.f64("fabric_rx_bytes_per_second"), Some(3000.0));
        assert_eq!(h.f64("fabric_tx_bytes_per_second"), Some(550.0));
        assert!(
            nic(&g, "eth0")
                .metric("fabric_rx_bytes_per_second")
                .is_none()
        );
    }

    #[test]
    fn an_unparseable_fabric_counter_publishes_no_metric() {
        let mut rig = Rig::new();
        rig.devs(&[iface("cxi0")]);
        rig.fs.link("/sys/class/net/cxi0/device", "../x");
        cxi(&rig, "cxi0", 1, 1);
        rig.fs.file(
            "/sys/class/net/cxi0/device/telemetry/hni_sts_tx_ok_octets",
            "n/a\n",
        );
        let g = rig.sample(1);
        let c = nic(&g, "cxi0");
        assert_eq!(c.metric("fabric_rx_bytes_per_second"), pending().as_ref());
        assert!(c.metric("fabric_tx_bytes_per_second").is_none());
    }

    #[test]
    fn protocol_counters_become_host_rates() {
        let mut rig = Rig::new();
        rig.devs(&[iface("eth0")]);
        let counters = |n: i64| {
            snmp(
                &[
                    ("RetransSegs", n),
                    ("ActiveOpens", 2 * n),
                    ("PassiveOpens", 3 * n),
                    ("InErrs", 4 * n),
                    ("AttemptFails", 5 * n),
                    ("CurrEstab", 7 + n),
                    ("InSegs", 999 * n),
                ],
                &[
                    ("InErrors", 6 * n),
                    ("RcvbufErrors", 8 * n),
                    ("InDatagrams", n),
                ],
            )
        };
        rig.fs.file("/proc/net/snmp", counters(0));
        let g = rig.sample(1);
        let h = host(&g);
        assert_eq!(h.metric("tcp_established"), Some(&Metric::i64(7)));
        assert_eq!(h.metric("tcp_retransmits_per_second"), pending().as_ref());
        rig.fs.file("/proc/net/snmp", counters(10));
        let g = rig.sample(3);
        let h = host(&g);
        for (k, v) in [
            ("tcp_retransmits_per_second", 5.0),
            ("tcp_active_opens_per_second", 10.0),
            ("tcp_passive_opens_per_second", 15.0),
            ("tcp_in_errors_per_second", 20.0),
            ("tcp_attempt_fails_per_second", 25.0),
            ("udp_in_errors_per_second", 30.0),
            ("udp_rcvbuf_errors_per_second", 40.0),
        ] {
            assert_eq!(h.f64(k), Some(v), "{k}");
        }
        assert_eq!(h.metric("tcp_established"), Some(&Metric::i64(17)));
        assert!(h.metric("tcp_in_segs_per_second").is_none());
    }

    #[test]
    fn protocol_counters_reset_and_vanish_like_any_counter() {
        let mut rig = Rig::new();
        rig.devs(&[iface("eth0")]);
        let retrans = |v| snmp(&[("RetransSegs", v)], &[]);
        rig.fs.file("/proc/net/snmp", retrans(100));
        rig.sample(1);
        rig.fs.file("/proc/net/snmp", retrans(5));
        let g = rig.sample(2);
        assert_eq!(
            host(&g).metric("tcp_retransmits_per_second"),
            Some(&Metric::unavailable(Unavailable::CounterReset))
        );
        // A negative value reads as zero, a lost file as no metric, and the
        // baseline does not survive the gap.
        rig.fs.file("/proc/net/snmp", retrans(-3));
        let g = rig.sample(3);
        assert_eq!(
            host(&g).metric("tcp_retransmits_per_second"),
            Some(&Metric::unavailable(Unavailable::CounterReset))
        );
        rig.fs.remove("/proc/net/snmp");
        let g = rig.sample(4);
        assert!(host(&g).metric("tcp_retransmits_per_second").is_none());
        rig.fs.file("/proc/net/snmp", retrans(8));
        let g = rig.sample(5);
        assert_eq!(
            host(&g).metric("tcp_retransmits_per_second"),
            pending().as_ref()
        );
    }

    #[test]
    fn malformed_interface_lines_are_skipped() {
        let mut rig = Rig::new();
        rig.fs.file(
            "/proc/net/dev",
            "hdr\nbroken: 1 2 3\nno colon here\n  eth0: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16\n",
        );
        let g = rig.sample(1);
        assert_eq!(g.nodes_of(EntityKind::Interface).count(), 1);
        assert_eq!(
            nic(&g, "eth0").metric("rx_bytes_total"),
            Some(&Metric::u64(1))
        );
        assert_eq!(
            nic(&g, "eth0").metric("tx_bytes_total"),
            Some(&Metric::u64(9))
        );
    }
}

#[cfg(test)]
mod fabric_tests {
    #[test]
    fn cxi_counters_parse_value_before_timestamp() {
        assert_eq!(
            super::cxi_counter("1576540091879@1795739423.667124381\n"),
            Some(1_576_540_091_879)
        );
        assert_eq!(super::cxi_counter("garbage"), None);
    }
}
