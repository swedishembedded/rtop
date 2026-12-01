// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Block devices from `/proc/diskstats` (all counters in 512-byte sectors).
//!
//! Latency and utilisation are block-layer accounting, not
//! application-observed latency; on devices that serve requests in parallel
//! (NVMe) 100% utilisation does not mean saturation.

use std::collections::HashMap;
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker, counter_delta};
use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate, Scope,
    Timestamp, Unavailable,
};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::disk::{self, DiskStat};

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("storage");

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum C {
    ReadSectors,
    WriteSectors,
    Reads,
    Writes,
    Discards,
    IoMs,
    WeightedMs,
}

#[derive(Debug)]
pub struct StorageCollector {
    env: Env,
    rates: RateTracker<(String, C)>,
    prev: HashMap<String, (DiskStat, Timestamp)>,
    devices: HashMap<String, (DeviceInfo, u32)>,
}

impl StorageCollector {
    pub fn new(env: Env) -> Self {
        StorageCollector {
            env,
            rates: RateTracker::new(),
            prev: HashMap::new(),
            devices: HashMap::new(),
        }
    }
}

const DEVICE_REFRESH: u32 = 30;

#[derive(Debug, Clone, Default)]
struct DeviceInfo {
    size_bytes: Option<u64>,
    rotational: Option<bool>,
    model: Option<String>,
    partition: bool,
    /// Parent disk of a partition, when sysfs names it.
    parent: Option<String>,
}

fn device_info(fs: &dyn rtop_linux::KernelFs, name: &str) -> DeviceInfo {
    let sys = format!("/sys/class/block/{name}");
    let mut info = DeviceInfo {
        size_bytes: fs
            .read_u64(&format!("{sys}/size"))
            .ok()
            .map(|s| s.saturating_mul(512)),
        ..Default::default()
    };
    if fs.read_attr(&format!("{sys}/partition")).is_ok() {
        info.partition = true;
        // .../block/<parent>/<partition>
        info.parent = fs.read_link(&sys).ok().and_then(|l| {
            let mut parts = l.rsplit('/');
            parts.next();
            parts.next().map(str::to_owned)
        });
    } else {
        info.rotational = fs
            .read_u64(&format!("/sys/block/{name}/queue/rotational"))
            .ok()
            .map(|r| r == 1);
        info.model = ["device/model", "device/name"].iter().find_map(|f| {
            fs.read_attr(&format!("/sys/block/{name}/{f}"))
                .ok()
                .map(|m| m.trim().to_owned())
        });
    }
    info
}

pub fn block_device_id(name: &str) -> EntityId {
    EntityId::new(EntityKind::BlockDevice, name)
}

impl Collector for StorageCollector {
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
        let fs = &self.env.fs;
        let text = fs
            .read_string("/proc/diskstats", SMALL)
            .map_err(|e| CollectorError::from_kernel("/proc/diskstats", &e))?;
        let now = ctx.now;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::BlockDevice))
            .complete(Scope::Edges(EdgeKind::Contains));
        let (mut total_r, mut total_w, mut have_total) = (0.0, 0.0, false);
        self.rates.begin();
        let mut seen = Vec::new();
        for d in disk::diskstats(&text) {
            // ram disks and unused loop devices are noise.
            if d.name.starts_with("ram")
                || (d.name.starts_with("loop") && d.reads == 0 && d.writes == 0)
            {
                continue;
            }
            // Static device attributes are cached and re-read only for new
            // devices and every DEVICE_REFRESH passes.
            let info = match self.devices.get(&d.name) {
                Some((info, age)) if *age < DEVICE_REFRESH => info.clone(),
                _ => device_info(fs.as_ref(), &d.name),
            };
            let age = self
                .devices
                .get(&d.name)
                .map_or(0, |(_, a)| if *a < DEVICE_REFRESH { a + 1 } else { 0 });
            self.devices.insert(d.name.clone(), (info.clone(), age));
            let id = block_device_id(&d.name);
            let mut n = NodeUpdate::new(EntityKind::BlockDevice, id.clone())
                .text("name", &d.name)
                .attr("major", d.major)
                .attr("minor", d.minor)
                .attr("partition", info.partition);
            if let Some(b) = info.size_bytes {
                n.push_metric("size_bytes", Metric::u64(b));
            }
            if let Some(r) = info.rotational {
                n = n.attr("rotational", r);
            }
            if let Some(m) = &info.model {
                n = n.text("model", m);
            }
            if let Some(parent) = &info.parent {
                patch.edge(EdgeUpdate::new(
                    EdgeKind::Contains,
                    block_device_id(parent),
                    id.clone(),
                    Evidence::KernelConfirmed,
                ));
            }
            let is_partition = info.partition;
            let key = d.name.clone();
            let mut rate = |c: C, v: u64, scale: f64| {
                self.rates
                    .scaled((key.clone(), c), v, now, CounterWidth::Bits64, scale)
            };
            let rb = rate(C::ReadSectors, d.sectors_read, 512.0);
            let wb = rate(C::WriteSectors, d.sectors_written, 512.0);
            let ri = rate(C::Reads, d.reads, 1.0);
            let wi = rate(C::Writes, d.writes, 1.0);
            let util = rate(C::IoMs, d.io_ms, 0.1); // ms per s -> percent
            let depth = rate(C::WeightedMs, d.weighted_io_ms, 0.001);
            let disc = d
                .discards
                .map_or(Metric::unavailable(Unavailable::Unsupported), |v| {
                    rate(C::Discards, v, 1.0)
                });
            if !is_partition
                && !d.name.starts_with("loop")
                && !d.name.starts_with("dm-")
                && !d.name.starts_with("md")
                && let (Some(r), Some(w)) = (rb.as_f64(), wb.as_f64())
            {
                total_r += r;
                total_w += w;
                have_total = true;
            }
            n.push_metric("read_bytes_per_second", rb);
            n.push_metric("write_bytes_per_second", wb);
            n.push_metric("read_iops", ri);
            n.push_metric("write_iops", wi);
            n.push_metric("discard_iops", disc);
            n.push_metric(
                "utilization_percent",
                Metric::from_result(
                    util.as_f64()
                        .map(|u| u.min(100.0))
                        .ok_or(Unavailable::Pending),
                ),
            );
            n.push_metric("queue_depth", depth);
            n.push_metric("in_flight", Metric::u64(d.in_flight));
            // Average completion time: delta time / delta completed requests.
            let (rl, wl) = match self.prev.get(&d.name) {
                Some((p, _)) => {
                    let lat = |ms0, ms1, n0, n1| match (
                        counter_delta(ms0, ms1, CounterWidth::Bits64),
                        counter_delta(n0, n1, CounterWidth::Bits64),
                    ) {
                        (Ok(_), Ok(0)) => Metric::f64(0.0),
                        (Ok(ms), Ok(n)) => Metric::f64(ms as f64 / n as f64),
                        _ => Metric::unavailable(Unavailable::CounterReset),
                    };
                    (
                        lat(p.read_ms, d.read_ms, p.reads, d.reads),
                        lat(p.write_ms, d.write_ms, p.writes, d.writes),
                    )
                }
                None => (
                    Metric::unavailable(Unavailable::Pending),
                    Metric::unavailable(Unavailable::Pending),
                ),
            };
            n.push_metric("read_latency_ms", rl);
            n.push_metric("write_latency_ms", wl);
            seen.push(d.name.clone());
            self.prev.insert(d.name.clone(), (d, now));
            patch.node(n);
        }
        self.rates.sweep();
        self.prev.retain(|k, _| seen.contains(k));
        self.devices.retain(|k, _| seen.contains(k));
        let host_metric = |v: f64| {
            if have_total {
                Metric::f64(v)
            } else {
                Metric::unavailable(Unavailable::Pending)
            }
        };
        patch.node(
            NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric("disk_read_bytes_per_second", host_metric(total_r))
                .metric("disk_write_bytes_per_second", host_metric(total_w)),
        );
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::SystemGraph;
    use rtop_linux::{KernelError, KernelFs, MemoryKernelFs};
    use std::sync::Arc;

    /// One `/proc/diskstats` row; counters not named are zero.
    #[derive(Default, Clone)]
    struct Row {
        name: &'static str,
        reads: u64,
        sectors_read: u64,
        read_ms: u64,
        writes: u64,
        sectors_written: u64,
        write_ms: u64,
        in_flight: u64,
        io_ms: u64,
        weighted_ms: u64,
        discards: Option<u64>,
    }

    fn row(name: &'static str) -> Row {
        Row {
            name,
            ..Row::default()
        }
    }

    fn diskstats(rows: &[Row]) -> String {
        rows.iter()
            .enumerate()
            .map(|(i, r)| {
                let mut l = format!(
                    "{} {} {} {} 0 {} {} {} 0 {} {} {} {} {}",
                    8 + i,
                    i * 16,
                    r.name,
                    r.reads,
                    r.sectors_read,
                    r.read_ms,
                    r.writes,
                    r.sectors_written,
                    r.write_ms,
                    r.in_flight,
                    r.io_ms,
                    r.weighted_ms
                );
                if let Some(d) = r.discards {
                    l += &format!(" {d} 0 0 0");
                }
                l + "\n"
            })
            .collect()
    }

    struct Rig {
        fs: Arc<MemoryKernelFs>,
        c: StorageCollector,
    }

    impl Rig {
        fn new() -> Self {
            let fs = Arc::new(MemoryKernelFs::new());
            let dynfs: Arc<dyn KernelFs> = fs.clone();
            Rig {
                c: StorageCollector::new(Env::simulated(dynfs, Arc::default())),
                fs,
            }
        }

        fn stats(&self, rows: &[Row]) {
            self.fs.file("/proc/diskstats", diskstats(rows));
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

    fn dev<'a>(g: &'a SystemGraph, name: &str) -> &'a rtop_core::Node {
        g.node(&block_device_id(name)).unwrap()
    }

    fn pending() -> Option<Metric> {
        Some(Metric::unavailable(Unavailable::Pending))
    }

    #[test]
    fn without_diskstats_the_collector_is_unsupported_or_denied() {
        let mut rig = Rig::new();
        let e = rig
            .c
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 0,
            })
            .unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        rig.fs
            .fail("/proc/diskstats", KernelError::PermissionDenied);
        let e = rig
            .c
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 0,
            })
            .unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
    }

    #[test]
    fn the_first_sample_has_counters_but_no_rates() {
        let mut rig = Rig::new();
        rig.stats(&[Row {
            reads: 5,
            in_flight: 3,
            ..row("sda")
        }]);
        rig.fs.file("/sys/class/block/sda/size", "2048\n");
        let g = rig.sample(1);
        let d = dev(&g, "sda");
        assert_eq!(d.text("name"), Some("sda"));
        assert_eq!(d.metric("size_bytes"), Some(&Metric::u64(2048 * 512)));
        assert_eq!(d.metric("in_flight"), Some(&Metric::u64(3)));
        for k in [
            "read_bytes_per_second",
            "write_bytes_per_second",
            "read_iops",
            "write_iops",
            "utilization_percent",
            "queue_depth",
            "read_latency_ms",
            "write_latency_ms",
        ] {
            assert_eq!(d.metric(k), pending().as_ref(), "{k}");
        }
        assert_eq!(
            d.metric("discard_iops"),
            Some(&Metric::unavailable(Unavailable::Unsupported))
        );
        let h = g.node(&EntityId::host()).unwrap();
        for k in ["disk_read_bytes_per_second", "disk_write_bytes_per_second"] {
            assert_eq!(h.metric(k), pending().as_ref(), "{k}");
        }
    }

    #[test]
    fn rates_latencies_and_host_totals_follow_the_counter_deltas() {
        let mut rig = Rig::new();
        let before = Row {
            discards: Some(10),
            ..row("sda")
        };
        rig.stats(&[before.clone(), row("sdb")]);
        rig.sample(1);
        rig.stats(&[
            Row {
                reads: 100,
                sectors_read: 2000,
                read_ms: 300,
                writes: 50,
                sectors_written: 1000,
                write_ms: 100,
                io_ms: 500,
                weighted_ms: 3000,
                discards: Some(14),
                ..before
            },
            Row {
                sectors_read: 200,
                ..row("sdb")
            },
        ]);
        let g = rig.sample(3);
        let d = dev(&g, "sda");
        let f = |k| d.f64(k).unwrap();
        // Rates are per elapsed second (2 s between the samples).
        assert_eq!(f("read_bytes_per_second"), 2000.0 * 512.0 / 2.0);
        assert_eq!(f("write_bytes_per_second"), 1000.0 * 512.0 / 2.0);
        assert_eq!(f("read_iops"), 50.0);
        assert_eq!(f("write_iops"), 25.0);
        assert_eq!(f("discard_iops"), 2.0);
        assert_eq!(f("utilization_percent"), 25.0);
        assert_eq!(f("queue_depth"), 1.5);
        assert_eq!(f("read_latency_ms"), 3.0);
        assert_eq!(f("write_latency_ms"), 2.0);
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(
            h.f64("disk_read_bytes_per_second"),
            Some((2000.0 + 200.0) * 512.0 / 2.0)
        );
        assert_eq!(
            h.f64("disk_write_bytes_per_second"),
            Some(1000.0 * 512.0 / 2.0)
        );
    }

    #[test]
    fn utilization_is_capped_and_idle_latency_is_zero() {
        let mut rig = Rig::new();
        rig.stats(&[row("sda")]);
        rig.sample(1);
        rig.stats(&[Row {
            io_ms: 5000,
            ..row("sda")
        }]);
        let g = rig.sample(2);
        let d = dev(&g, "sda");
        assert_eq!(d.f64("utilization_percent"), Some(100.0));
        // Time passed with no completed requests: zero, not a division.
        assert_eq!(d.f64("read_latency_ms"), Some(0.0));
        assert_eq!(d.f64("write_latency_ms"), Some(0.0));
    }

    #[test]
    fn a_counter_reset_is_explained_not_published_as_a_rate() {
        let mut rig = Rig::new();
        rig.stats(&[Row {
            reads: 100,
            sectors_read: 900,
            read_ms: 50,
            writes: 10,
            ..row("sda")
        }]);
        rig.sample(1);
        rig.stats(&[Row {
            reads: 5,
            sectors_read: 10,
            read_ms: 1,
            writes: 20,
            write_ms: 4,
            ..row("sda")
        }]);
        let g = rig.sample(2);
        let d = dev(&g, "sda");
        let reset = Some(Metric::unavailable(Unavailable::CounterReset));
        assert_eq!(d.metric("read_bytes_per_second"), reset.as_ref());
        assert_eq!(d.metric("read_iops"), reset.as_ref());
        assert_eq!(d.metric("read_latency_ms"), reset.as_ref());
        // Counters that kept growing are unaffected.
        assert_eq!(d.f64("write_iops"), Some(10.0));
        assert_eq!(d.f64("write_latency_ms"), Some(0.4));
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(
            h.metric("disk_read_bytes_per_second"),
            pending().as_ref(),
            "a disk without both rates adds nothing and the host stays unknown"
        );
    }

    #[test]
    fn noise_devices_are_skipped_and_only_whole_disks_are_summed() {
        let mut rig = Rig::new();
        let rows = |n: u64| {
            [
                "ram0", "loop0", "loop1", "sda", "sda1", "dm-0", "md0", "nvme0n1",
            ]
            .map(|name| Row {
                reads: u64::from(name == "loop1"),
                sectors_read: n,
                ..row(name)
            })
        };
        rig.fs.file("/sys/class/block/sda1/partition", "1\n");
        rig.fs.link(
            "/sys/class/block/sda1",
            "../../devices/virtual/block/sda/sda1",
        );
        rig.stats(&rows(0));
        let g = rig.sample(1);
        let names: Vec<_> = g
            .nodes_of(EntityKind::BlockDevice)
            .map(|n| n.label().to_owned())
            .collect();
        assert!(!names.iter().any(|n| n == "ram0" || n == "loop0"));
        assert_eq!(names.len(), 6, "{names:?}");
        rig.stats(&rows(1000));
        let g = rig.sample(2);
        let h = g.node(&EntityId::host()).unwrap();
        // sda and nvme0n1 only: not the partition, loop, dm, md devices.
        assert_eq!(
            h.f64("disk_read_bytes_per_second"),
            Some(2.0 * 1000.0 * 512.0)
        );
        assert_eq!(h.f64("disk_write_bytes_per_second"), Some(0.0));
        assert_eq!(
            dev(&g, "dm-0").f64("read_bytes_per_second"),
            Some(1000.0 * 512.0)
        );
    }

    #[test]
    fn a_new_disk_adds_to_the_total_only_once_it_has_a_rate() {
        let mut rig = Rig::new();
        rig.stats(&[row("sda")]);
        rig.sample(1);
        rig.stats(&[
            Row {
                sectors_read: 100,
                ..row("sda")
            },
            Row {
                sectors_read: 900,
                ..row("sdb")
            },
        ]);
        let g = rig.sample(2);
        assert_eq!(
            g.node(&EntityId::host())
                .unwrap()
                .f64("disk_read_bytes_per_second"),
            Some(100.0 * 512.0)
        );
        assert_eq!(
            dev(&g, "sdb").metric("read_bytes_per_second"),
            pending().as_ref()
        );
    }

    #[test]
    fn a_disk_that_disappears_loses_its_baseline() {
        let mut rig = Rig::new();
        rig.fs.file("/sys/class/block/sda/size", "1\n");
        rig.stats(&[row("sda")]);
        rig.sample(1);
        rig.stats(&[row("sdb")]);
        let g = rig.sample(2);
        assert!(g.node(&block_device_id("sda")).is_none());
        // Back again: a first observation, with its static data re-read.
        rig.fs.file("/sys/class/block/sda/size", "2\n");
        rig.stats(&[row("sda")]);
        let g = rig.sample(3);
        let d = dev(&g, "sda");
        assert_eq!(d.metric("read_iops"), pending().as_ref());
        assert_eq!(d.metric("read_latency_ms"), pending().as_ref());
        assert_eq!(d.metric("size_bytes"), Some(&Metric::u64(2 * 512)));
    }

    #[test]
    fn static_attributes_come_from_sysfs() {
        let mut rig = Rig::new();
        rig.stats(&[row("sda"), row("sdb"), row("sda1"), row("sdc")]);
        rig.fs.file("/sys/class/block/sda/size", "10\n");
        rig.fs.file("/sys/block/sda/queue/rotational", "1\n");
        rig.fs.file("/sys/block/sda/device/model", "  Model A \n");
        rig.fs.file("/sys/block/sdb/queue/rotational", "0\n");
        rig.fs.file("/sys/block/sdb/device/name", "named\n");
        rig.fs.file("/sys/class/block/sda1/partition", "1\n");
        rig.fs.file("/sys/class/block/sda1/size", "4\n");
        rig.fs.link(
            "/sys/class/block/sda1",
            "../../devices/pci0000:00/block/sda/sda1",
        );
        rig.fs.file("/sys/block/sda1/queue/rotational", "1\n");
        // A malformed size is simply unknown.
        rig.fs.file("/sys/class/block/sdc/size", "huge\n");
        let g = rig.sample(1);
        let a = dev(&g, "sda");
        assert_eq!(a.attr("partition"), Some(&false.into()));
        assert_eq!(a.attr("rotational"), Some(&true.into()));
        assert_eq!(a.text("model"), Some("Model A"));
        assert_eq!(a.attr("major"), Some(&8u32.into()));
        assert_eq!(a.attr("minor"), Some(&0u32.into()));
        let b = dev(&g, "sdb");
        assert_eq!(b.attr("rotational"), Some(&false.into()));
        assert_eq!(b.text("model"), Some("named"));
        assert!(b.metric("size_bytes").is_none());
        let p = dev(&g, "sda1");
        assert_eq!(p.attr("partition"), Some(&true.into()));
        assert!(p.attr("rotational").is_none() && p.attr("model").is_none());
        assert_eq!(p.metric("size_bytes"), Some(&Metric::u64(4 * 512)));
        let c = dev(&g, "sdc");
        assert!(c.metric("size_bytes").is_none());
        assert!(c.attr("rotational").is_none() && c.attr("model").is_none());
        let contains: Vec<_> = g.edges_of(EdgeKind::Contains).collect();
        assert_eq!(contains.len(), 1);
        assert_eq!(contains[0].key.source, block_device_id("sda"));
        assert_eq!(contains[0].key.target, block_device_id("sda1"));
    }

    #[test]
    fn static_attributes_are_cached_for_thirty_passes() {
        let mut rig = Rig::new();
        rig.stats(&[row("sda")]);
        rig.fs.file("/sys/class/block/sda/size", "1\n");
        rig.sample(1);
        rig.fs.file("/sys/class/block/sda/size", "2\n");
        for pass in 2..=31 {
            let g = rig.sample(pass);
            assert_eq!(
                dev(&g, "sda").metric("size_bytes"),
                Some(&Metric::u64(512)),
                "pass {pass}"
            );
        }
        let g = rig.sample(32);
        assert_eq!(
            dev(&g, "sda").metric("size_bytes"),
            Some(&Metric::u64(1024))
        );
    }

    #[test]
    fn malformed_lines_are_skipped_and_without_disks_the_host_is_pending() {
        let mut rig = Rig::new();
        rig.fs.file(
            "/proc/diskstats",
            "garbage\n8 0 sda 1 2 3\nx 0 sdz 1 0 1 1 1 0 1 1 1 1 1 1\n",
        );
        let g = rig.sample(1);
        assert_eq!(g.nodes_of(EntityKind::BlockDevice).count(), 0);
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(h.metric("disk_write_bytes_per_second"), pending().as_ref());
    }

    #[test]
    fn utilization_is_pending_after_its_counter_resets() {
        let mut rig = Rig::new();
        rig.stats(&[Row {
            io_ms: 900,
            weighted_ms: 900,
            ..row("sda")
        }]);
        rig.sample(1);
        rig.stats(&[row("sda")]);
        let g = rig.sample(2);
        let d = dev(&g, "sda");
        assert_eq!(d.metric("utilization_percent"), pending().as_ref());
        assert_eq!(
            d.metric("queue_depth"),
            Some(&Metric::unavailable(Unavailable::CounterReset))
        );
    }
}
