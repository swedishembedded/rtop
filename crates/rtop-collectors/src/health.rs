// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Disk health (NVMe SMART / Health log, ATA SMART) attached to block
//! devices.
//!
//! Polled once a minute: the read-only commands involved can wake a drive
//! from a low-power state. Each device gets a verdict (`ok`, `warning`,
//! `failing`) derived only from the drive's own reported state, plus the
//! underlying counters. Without access to the device nodes (usually root)
//! health is reported as unavailable, never as healthy.

use std::time::Duration;

use rtop_core::{CollectorId, EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_linux::KernelError;
use rtop_linux::disk_health::{AtaSmart, NvmeSmart};
use rtop_linux::fs::KernelFsExt;

use crate::storage::block_device_id;
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("disk_health");

#[derive(Debug)]
pub struct HealthCollector {
    env: Env,
}

impl HealthCollector {
    pub fn new(env: Env) -> Self {
        HealthCollector { env }
    }
}

/// Critical warning bits that mark an NVMe drive failing, besides spare
/// capacity (bit 0), and what each means.
const NVME_FAILING: [(u8, &str); 4] = [
    (0b100, "reliability degraded"),
    (0b1000, "media is read-only"),
    (0b10000, "volatile backup failed"),
    (0b100000, "persistent memory region unreliable"),
];

/// Verdict and reason from an NVMe health log.
pub fn nvme_verdict(s: &NvmeSmart) -> (&'static str, String) {
    let w = s.critical_warning;
    let low_spare = w & 1 != 0 || s.available_spare_percent < s.available_spare_threshold_percent;
    let why: Vec<&str> = low_spare
        .then_some("spare capacity below threshold")
        .into_iter()
        .chain(
            NVME_FAILING
                .iter()
                .filter(|(bit, _)| w & bit != 0)
                .map(|(_, reason)| *reason),
        )
        .collect();
    if !why.is_empty() {
        return ("failing", why.join(", "));
    }
    if w & 0b10 != 0 {
        return ("warning", "temperature outside its limits".into());
    }
    if s.percentage_used >= 100 {
        return (
            "warning",
            format!("rated endurance used ({}%)", s.percentage_used),
        );
    }
    if s.media_errors > 0 {
        return (
            "warning",
            format!("{} media/data integrity errors", s.media_errors),
        );
    }
    ("ok", String::new())
}

/// Verdict and reason from ATA SMART data.
pub fn ata_verdict(s: &AtaSmart) -> (&'static str, String) {
    if s.healthy == Some(false) {
        return ("failing", "drive reports a SMART threshold exceeded".into());
    }
    let mut why = Vec::new();
    for (id, what) in [
        (5u8, "reallocated sectors"),
        (197, "pending sectors"),
        (198, "uncorrectable sectors"),
    ] {
        if let Some(n) = s.raw(id).filter(|n| *n > 0) {
            why.push(format!("{n} {what}"));
        }
    }
    if why.is_empty() {
        ("ok", String::new())
    } else {
        ("warning", why.join(", "))
    }
}

fn opt(v: Option<u64>) -> Metric {
    v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64)
}

impl Collector for HealthCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(60),
            timeout: Duration::from_secs(15),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = self.env.fs.clone();
        let mut patch = ctx
            .patch(ID)
            .complete(rtop_core::Scope::Nodes(EntityKind::BlockDevice));
        let (mut ok, mut first_err) = (0usize, None);
        // NVMe controllers and the namespaces (block devices) they serve.
        let mut ctrls = fs.read_dir("/sys/class/nvme").unwrap_or_default();
        ctrls.sort();
        for ctrl in ctrls {
            let namespaces: Vec<String> = fs
                .read_dir(&format!("/sys/class/nvme/{ctrl}"))
                .unwrap_or_default()
                .into_iter()
                // `<controller>n<id>`; not path devices (`<controller>c<path>n<id>`).
                .filter(|n| {
                    n.strip_prefix(ctrl.as_str())
                        .is_some_and(|id| id.starts_with('n'))
                })
                .collect();
            let result = self.env.disk_health.nvme(&ctrl);
            let firmware = fs
                .read_attr(&format!("/sys/class/nvme/{ctrl}/firmware_rev"))
                .ok();
            for ns in namespaces {
                let mut n = NodeUpdate::augment(EntityKind::BlockDevice, block_device_id(&ns))
                    .attr("health_source", "nvme");
                if let Some(f) = &firmware {
                    n = n.text("firmware", f.trim());
                }
                match &result {
                    Ok(s) => {
                        let (verdict, why) = nvme_verdict(s);
                        n = n
                            .attr("health", verdict)
                            .text("health_detail", &why)
                            .attr("critical_warning", u64::from(s.critical_warning));
                        let big = |v: u128| u64::try_from(v).unwrap_or(u64::MAX);
                        n.push_metric("wear_percent", Metric::u64(u64::from(s.percentage_used)));
                        n.push_metric(
                            "available_spare_percent",
                            Metric::u64(u64::from(s.available_spare_percent)),
                        );
                        n.push_metric(
                            "temperature_celsius",
                            if s.temperature_kelvin > 0 {
                                Metric::f64(f64::from(s.temperature_kelvin) - 273.15)
                            } else {
                                Metric::unavailable(Unavailable::Unsupported)
                            },
                        );
                        n.push_metric("media_errors_total", Metric::u64(big(s.media_errors)));
                        n.push_metric(
                            "unsafe_shutdowns_total",
                            Metric::u64(big(s.unsafe_shutdowns)),
                        );
                        n.push_metric("power_on_hours", Metric::u64(big(s.power_on_hours)));
                        n.push_metric("power_cycles_total", Metric::u64(big(s.power_cycles)));
                        n.push_metric(
                            "data_read_bytes_total",
                            Metric::u64(big(s.data_units_read.saturating_mul(512_000))),
                        );
                        n.push_metric(
                            "data_written_bytes_total",
                            Metric::u64(big(s.data_units_written.saturating_mul(512_000))),
                        );
                    }
                    Err(e) => {
                        n = n.attr("health", "unknown");
                        n.push_metric(
                            "wear_percent",
                            Metric::unavailable(crate::unavailable_from(e)),
                        );
                    }
                }
                patch.node(n);
            }
            match result {
                Ok(_) => ok += 1,
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        // SATA/SAS disks behind libata.
        let mut disks = fs.read_dir("/sys/block").unwrap_or_default();
        disks.sort();
        for d in disks.into_iter().filter(|d| d.starts_with("sd")) {
            if fs
                .read_attr(&format!("/sys/block/{d}/device/vendor"))
                .map(|v| v.trim() == "ATA")
                .unwrap_or(false)
            {
                let mut n = NodeUpdate::augment(EntityKind::BlockDevice, block_device_id(&d))
                    .attr("health_source", "ata");
                match self.env.disk_health.ata(&d) {
                    Ok(s) => {
                        ok += 1;
                        let (verdict, why) = ata_verdict(&s);
                        n = n.attr("health", verdict).text("health_detail", &why);
                        n.push_metric("reallocated_sectors_total", opt(s.raw(5)));
                        n.push_metric("pending_sectors", opt(s.raw(197)));
                        n.push_metric("uncorrectable_sectors_total", opt(s.raw(198)));
                        n.push_metric("power_on_hours", opt(s.raw(9).map(|v| v & 0xffff_ffff)));
                        n.push_metric("power_cycles_total", opt(s.raw(12)));
                        n.push_metric(
                            "temperature_celsius",
                            s.raw(194)
                                .map_or(Metric::unavailable(Unavailable::Unsupported), |t| {
                                    Metric::f64((t & 0xff) as f64)
                                }),
                        );
                    }
                    Err(e) => {
                        n = n.attr("health", "unknown");
                        n.push_metric(
                            "reallocated_sectors_total",
                            Metric::unavailable(crate::unavailable_from(&e)),
                        );
                        first_err.get_or_insert(e);
                    }
                }
                patch.node(n);
            }
        }
        if ok == 0 {
            return Err(match first_err {
                Some(KernelError::PermissionDenied) => CollectorError::new(
                    Unavailable::PermissionDenied,
                    "reading drive health needs access to /dev/nvme* and /dev/sd* (usually root)",
                ),
                Some(e) => CollectorError::from_kernel("disk health", &e),
                None => CollectorError::new(Unavailable::Unsupported, "no NVMe or ATA disks found"),
            });
        }
        let degraded = first_err.map(|e| format!("some drives unreadable: {e}"));
        Ok(Sample { patch, degraded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::{na, try_sample};
    use rtop_core::{
        Attr, CollectorId, EntityId, GraphPatch, Node, NodeUpdate, SystemGraph, Timestamp,
    };
    use rtop_linux::MemoryKernelFs;
    use rtop_linux::disk_health::{AtaAttribute, DiskHealthSource};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn healthy_nvme() -> NvmeSmart {
        NvmeSmart {
            available_spare_percent: 100,
            available_spare_threshold_percent: 10,
            temperature_kelvin: 310,
            ..Default::default()
        }
    }

    #[test]
    fn nvme_verdicts_follow_the_drives_own_state() {
        let spare = "spare capacity below threshold";
        let all = format!(
            "{spare}, reliability degraded, media is read-only, volatile backup failed, \
             persistent memory region unreliable"
        );
        for (smart, expected) in [
            (healthy_nvme(), ("ok", String::new())),
            // Each critical warning bit alone.
            (
                NvmeSmart {
                    critical_warning: 0b1,
                    ..healthy_nvme()
                },
                ("failing", spare.into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b100,
                    ..healthy_nvme()
                },
                ("failing", "reliability degraded".into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b1000,
                    ..healthy_nvme()
                },
                ("failing", "media is read-only".into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b10000,
                    ..healthy_nvme()
                },
                ("failing", "volatile backup failed".into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b100000,
                    ..healthy_nvme()
                },
                ("failing", "persistent memory region unreliable".into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b111101,
                    ..healthy_nvme()
                },
                ("failing", all.clone()),
            ),
            // Spare below its threshold is failing even without the bit,
            // and is named once when both say so; at the threshold is fine.
            (
                NvmeSmart {
                    available_spare_percent: 9,
                    ..healthy_nvme()
                },
                ("failing", spare.into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b1,
                    available_spare_percent: 9,
                    ..healthy_nvme()
                },
                ("failing", spare.into()),
            ),
            (
                NvmeSmart {
                    available_spare_percent: 10,
                    ..healthy_nvme()
                },
                ("ok", String::new()),
            ),
            // A spare exactly at its threshold is not what failed.
            (
                NvmeSmart {
                    critical_warning: 0b100,
                    available_spare_percent: 10,
                    ..healthy_nvme()
                },
                ("failing", "reliability degraded".into()),
            ),
            // Warnings, in order of precedence.
            (
                NvmeSmart {
                    critical_warning: 0b10,
                    percentage_used: 120,
                    media_errors: 3,
                    ..healthy_nvme()
                },
                ("warning", "temperature outside its limits".into()),
            ),
            (
                NvmeSmart {
                    percentage_used: 100,
                    media_errors: 3,
                    ..healthy_nvme()
                },
                ("warning", "rated endurance used (100%)".into()),
            ),
            (
                NvmeSmart {
                    percentage_used: 99,
                    ..healthy_nvme()
                },
                ("ok", String::new()),
            ),
            (
                NvmeSmart {
                    media_errors: 3,
                    ..healthy_nvme()
                },
                ("warning", "3 media/data integrity errors".into()),
            ),
            (
                NvmeSmart {
                    critical_warning: 0b10 | 0b1000,
                    ..healthy_nvme()
                },
                ("failing", "media is read-only".into()),
            ),
        ] {
            assert_eq!(nvme_verdict(&smart), expected, "{smart:?}");
        }
    }

    fn attr(id: u8, raw: u64) -> AtaAttribute {
        AtaAttribute {
            id,
            value: 100,
            worst: 100,
            raw,
        }
    }

    #[test]
    fn ata_verdicts_follow_the_drives_own_state() {
        let smart = |attributes: Vec<AtaAttribute>, healthy| AtaSmart {
            attributes,
            healthy,
        };
        for (s, expected) in [
            (
                smart(vec![attr(5, 0), attr(197, 0), attr(9, 5000)], Some(true)),
                ("ok", String::new()),
            ),
            (smart(vec![], None), ("ok", String::new())),
            (
                smart(vec![attr(5, 8)], Some(true)),
                ("warning", "8 reallocated sectors".into()),
            ),
            (
                smart(vec![attr(198, 1), attr(5, 2), attr(197, 3)], None),
                (
                    "warning",
                    "2 reallocated sectors, 3 pending sectors, 1 uncorrectable sectors".into(),
                ),
            ),
            (
                smart(vec![attr(5, 8)], Some(false)),
                ("failing", "drive reports a SMART threshold exceeded".into()),
            ),
        ] {
            assert_eq!(ata_verdict(&s), expected, "{s:?}");
        }
    }

    /// Drives that answer with canned results, or refuse.
    #[derive(Debug, Default)]
    struct FakeDrives {
        nvme: HashMap<String, Result<NvmeSmart, KernelError>>,
        ata: HashMap<String, Result<AtaSmart, KernelError>>,
    }

    impl DiskHealthSource for FakeDrives {
        fn nvme(&self, controller: &str) -> Result<NvmeSmart, KernelError> {
            self.nvme
                .get(controller)
                .cloned()
                .unwrap_or(Err(KernelError::NotFound))
        }

        fn ata(&self, device: &str) -> Result<AtaSmart, KernelError> {
            self.ata
                .get(device)
                .cloned()
                .unwrap_or(Err(KernelError::NotFound))
        }
    }

    fn collector(fs: MemoryKernelFs, drives: FakeDrives) -> HealthCollector {
        let mut env = Env::simulated(Arc::new(fs), Arc::default());
        env.disk_health = Arc::new(drives);
        HealthCollector::new(env)
    }

    /// One sample over a graph in which the storage collector has already
    /// created the block devices this one only augments.
    fn sampled(c: &mut HealthCollector) -> (SystemGraph, Option<String>) {
        let mut g = SystemGraph::default();
        let mut base = GraphPatch::new(CollectorId("storage"), 1, Timestamp::from_millis(500));
        for name in ["nvme0n1", "nvme0n2", "nvme1n1", "sda", "sdb", "sdc", "vda"] {
            base.node(NodeUpdate::new(
                EntityKind::BlockDevice,
                block_device_id(name),
            ));
        }
        g.apply(base);
        let s = try_sample(c, 1).expect("the sample succeeds");
        g.apply(s.patch);
        (g, s.degraded)
    }

    /// The disks this collector described.
    fn described(g: &SystemGraph) -> usize {
        g.nodes_of(EntityKind::BlockDevice)
            .filter(|d| d.text("health_source").is_some())
            .count()
    }

    fn disk<'g>(g: &'g SystemGraph, name: &str) -> &'g Node {
        g.node(&EntityId::new(EntityKind::BlockDevice, name))
            .unwrap_or_else(|| panic!("disk {name}"))
    }

    /// A controller directory as sysfs lists it: namespaces next to its
    /// attributes and child devices.
    fn nvme_controller(fs: &MemoryKernelFs, ctrl: &str, namespaces: &[&str]) {
        let base = format!("/sys/class/nvme/{ctrl}");
        for entry in ["device", "power", "subsystem", "hwmon1", "transport"] {
            fs.dir(&format!("{base}/{entry}"));
        }
        for ns in namespaces {
            fs.dir(&format!("{base}/{ns}"));
        }
    }

    fn ata_disk(fs: &MemoryKernelFs, name: &str, vendor: &str) {
        fs.file(&format!("/sys/block/{name}/device/vendor"), vendor);
    }

    #[test]
    fn an_nvme_controller_describes_each_of_its_namespaces() {
        let fs = MemoryKernelFs::new();
        nvme_controller(&fs, "nvme0", &["nvme0n1", "nvme0n2"]);
        fs.file("/sys/class/nvme/nvme0/firmware_rev", "1B2QEXM7\n");
        let mut drives = FakeDrives::default();
        drives.nvme.insert(
            "nvme0".into(),
            Ok(NvmeSmart {
                critical_warning: 0b10,
                temperature_kelvin: 310,
                percentage_used: 7,
                data_units_read: 2,
                data_units_written: 3,
                power_cycles: 11,
                power_on_hours: 1234,
                unsafe_shutdowns: 5,
                media_errors: u128::from(u64::MAX) + 10,
                ..healthy_nvme()
            }),
        );
        let (g, note) = sampled(&mut collector(fs, drives));
        assert_eq!(note, None);
        assert_eq!(described(&g), 2);
        for ns in ["nvme0n1", "nvme0n2"] {
            let d = disk(&g, ns);
            assert_eq!(
                [d.text("health_source"), d.text("firmware")],
                [Some("nvme"), Some("1B2QEXM7")]
            );
            assert_eq!(d.text("health"), Some("warning"));
            assert_eq!(
                d.text("health_detail"),
                Some("temperature outside its limits")
            );
            assert_eq!(d.attr("critical_warning"), Some(&Attr::UInt(2)));
            assert_eq!(
                [
                    "wear_percent",
                    "available_spare_percent",
                    "unsafe_shutdowns_total",
                    "power_on_hours",
                    "power_cycles_total",
                    "data_read_bytes_total",
                    "data_written_bytes_total",
                ]
                .map(|k| d.f64(k)),
                [
                    Some(7.0),
                    Some(100.0),
                    Some(5.0),
                    Some(1234.0),
                    Some(11.0),
                    Some(1_024_000.0),
                    Some(1_536_000.0)
                ]
            );
            let kelvin = d.f64("temperature_celsius").unwrap();
            assert!((kelvin - 36.85).abs() < 1e-9, "{kelvin}");
            assert_eq!(
                d.f64("media_errors_total"),
                Some(u64::MAX as f64),
                "a counter wider than 64 bits saturates"
            );
        }
    }

    #[test]
    fn only_the_namespaces_of_a_controller_are_described() {
        let fs = MemoryKernelFs::new();
        // The controller directory also holds a hardware monitor and
        // transport attributes, some of whose names contain an "n".
        // With native multipath it also holds path devices (nvme0c0n1),
        // which are not the block devices users see.
        nvme_controller(&fs, "nvme0", &["nvme0n1", "nvme0c0n1"]);
        nvme_controller(&fs, "nvme1", &[]);
        let mut drives = FakeDrives::default();
        drives.nvme.insert("nvme0".into(), Ok(healthy_nvme()));
        drives.nvme.insert("nvme1".into(), Ok(healthy_nvme()));
        let s = try_sample(&mut collector(fs, drives), 1).unwrap();
        let described: Vec<_> = s.patch.nodes.iter().map(|n| n.id.to_string()).collect();
        assert_eq!(described, ["block_device:nvme0n1"]);
    }

    #[test]
    fn an_nvme_drive_without_a_temperature_or_firmware_says_so() {
        let fs = MemoryKernelFs::new();
        nvme_controller(&fs, "nvme0", &["nvme0n1"]);
        let mut drives = FakeDrives::default();
        drives.nvme.insert(
            "nvme0".into(),
            Ok(NvmeSmart {
                temperature_kelvin: 0,
                ..healthy_nvme()
            }),
        );
        let (g, _) = sampled(&mut collector(fs, drives));
        let d = disk(&g, "nvme0n1");
        assert_eq!(
            d.metric("temperature_celsius").copied(),
            na(Unavailable::Unsupported)
        );
        assert_eq!(d.text("firmware"), None);
        assert_eq!(d.text("health"), Some("ok"));
    }

    #[test]
    fn sata_disks_behind_libata_are_read_and_others_are_left_alone() {
        let fs = MemoryKernelFs::new();
        ata_disk(&fs, "sda", "ATA     \n");
        ata_disk(&fs, "sdb", "SEAGATE \n");
        fs.dir("/sys/block/sdc/device");
        // Not named like a SCSI disk, whatever the vendor says.
        ata_disk(&fs, "vda", "ATA     \n");
        let mut drives = FakeDrives::default();
        drives.ata.insert(
            "sda".into(),
            Ok(AtaSmart {
                attributes: vec![
                    attr(5, 4),
                    attr(9, (1 << 40) | 1234),
                    attr(12, 99),
                    attr(194, 0x0001_0000_0020),
                    attr(197, 0),
                ],
                healthy: Some(true),
            }),
        );
        for other in ["sdb", "sdc", "vda"] {
            drives.ata.insert(other.into(), Ok(AtaSmart::default()));
        }
        let (g, note) = sampled(&mut collector(fs, drives));
        assert_eq!(note, None);
        assert_eq!(described(&g), 1);
        let d = disk(&g, "sda");
        assert_eq!(
            [
                d.text("health_source"),
                d.text("health"),
                d.text("health_detail")
            ],
            [Some("ata"), Some("warning"), Some("4 reallocated sectors")]
        );
        assert_eq!(
            [
                "reallocated_sectors_total",
                "pending_sectors",
                "power_on_hours",
                "power_cycles_total",
                "temperature_celsius"
            ]
            .map(|k| d.f64(k)),
            [Some(4.0), Some(0.0), Some(1234.0), Some(99.0), Some(32.0)]
        );
        assert_eq!(
            d.metric("uncorrectable_sectors_total").copied(),
            na(Unavailable::Unsupported)
        );
    }

    #[test]
    fn a_sata_disk_without_a_temperature_attribute_says_unsupported() {
        let fs = MemoryKernelFs::new();
        ata_disk(&fs, "sda", "ATA     \n");
        let mut drives = FakeDrives::default();
        drives.ata.insert("sda".into(), Ok(AtaSmart::default()));
        let (g, _) = sampled(&mut collector(fs, drives));
        assert_eq!(
            disk(&g, "sda").metric("temperature_celsius").copied(),
            na(Unavailable::Unsupported)
        );
        assert_eq!(disk(&g, "sda").text("health"), Some("ok"));
    }

    #[test]
    fn one_unreadable_drive_degrades_the_sample_without_hiding_the_others() {
        let fs = MemoryKernelFs::new();
        nvme_controller(&fs, "nvme0", &["nvme0n1"]);
        ata_disk(&fs, "sda", "ATA     \n");
        let mut drives = FakeDrives::default();
        drives.nvme.insert("nvme0".into(), Ok(healthy_nvme()));
        drives
            .ata
            .insert("sda".into(), Err(KernelError::PermissionDenied));
        let (g, note) = sampled(&mut collector(fs, drives));
        assert_eq!(
            note.as_deref(),
            Some("some drives unreadable: permission denied")
        );
        assert_eq!(disk(&g, "nvme0n1").text("health"), Some("ok"));
        let sda = disk(&g, "sda");
        assert_eq!(sda.text("health"), Some("unknown"));
        assert_eq!(
            sda.metric("reallocated_sectors_total").copied(),
            na(Unavailable::PermissionDenied)
        );
    }

    #[test]
    fn an_unreadable_nvme_controller_marks_its_namespaces_unknown() {
        let fs = MemoryKernelFs::new();
        nvme_controller(&fs, "nvme0", &["nvme0n1"]);
        nvme_controller(&fs, "nvme1", &["nvme1n1"]);
        ata_disk(&fs, "sda", "ATA     \n");
        let mut drives = FakeDrives::default();
        drives
            .nvme
            .insert("nvme0".into(), Err(KernelError::PermissionDenied));
        drives.nvme.insert("nvme1".into(), Ok(healthy_nvme()));
        drives.ata.insert("sda".into(), Ok(AtaSmart::default()));
        let (g, note) = sampled(&mut collector(fs, drives));
        let d = disk(&g, "nvme0n1");
        assert_eq!(d.text("health"), Some("unknown"));
        assert_eq!(
            d.metric("wear_percent").copied(),
            na(Unavailable::PermissionDenied)
        );
        assert!(d.metric("media_errors_total").is_none());
        assert_eq!(disk(&g, "nvme1n1").text("health"), Some("ok"));
        assert_eq!(
            note.as_deref(),
            Some("some drives unreadable: permission denied")
        );
    }

    #[test]
    fn without_a_readable_drive_the_collector_says_why() {
        let fs = MemoryKernelFs::new();
        let e = try_sample(&mut collector(fs, FakeDrives::default()), 1).unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::Unsupported, "no NVMe or ATA disks found")
        );
        let fs = MemoryKernelFs::new();
        nvme_controller(&fs, "nvme0", &["nvme0n1"]);
        ata_disk(&fs, "sda", "ATA     \n");
        let mut drives = FakeDrives::default();
        drives
            .nvme
            .insert("nvme0".into(), Err(KernelError::PermissionDenied));
        drives
            .ata
            .insert("sda".into(), Err(KernelError::PermissionDenied));
        let e = try_sample(&mut collector(fs, drives), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
        assert!(e.detail.contains("usually root"), "{}", e.detail);
        let fs = MemoryKernelFs::new();
        ata_disk(&fs, "sda", "ATA     \n");
        let mut drives = FakeDrives::default();
        drives
            .ata
            .insert("sda".into(), Err(KernelError::Unsupported));
        let e = try_sample(&mut collector(fs, drives), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        assert_eq!(e.detail, "disk health: unsupported");
    }
}
