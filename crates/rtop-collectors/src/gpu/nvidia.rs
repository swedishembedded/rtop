// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! NVIDIA devices as graph nodes, from NVML or the driver's procfs.

use rtop_core::{EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_linux::nvml::{NvidiaDevice, NvidiaSystem, clock_event_reasons};

use super::gpu_id;

/// `Device Minor` of a `/proc/driver/nvidia/gpus/*/information` file.
pub(super) fn procfs_minor(info: &str) -> Option<u32> {
    info.lines()
        .find_map(|l| {
            l.split_once(':')
                .filter(|(k, _)| k.trim() == "Device Minor")
        })
        .and_then(|(_, v)| v.trim().parse().ok())
}

/// An NVIDIA GPU known only from `/proc/driver/nvidia/gpus/*/information`:
/// identity, but no telemetry.
pub(super) fn nvidia_procfs_node(pci: &str, info: &str) -> NodeUpdate {
    let mut n = NodeUpdate::new(EntityKind::Gpu, gpu_id(pci))
        .attr("vendor", "NVIDIA")
        .attr("class", "gpu")
        .attr("driver", "nvidia")
        .attr("provider", "nvidia-procfs")
        .attr("pci_address", pci.to_owned())
        .metric(
            "gpu_usage_percent",
            Metric::unavailable(Unavailable::Unsupported),
        );
    let mut name = None;
    for line in info.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k.trim() {
            "Model" => name = Some(v.to_owned()),
            "GPU UUID" => n = n.text("uuid", v),
            "Video BIOS" => n = n.text("vbios_version", v),
            "Device Minor" => {
                if let Ok(m) = v.parse::<u32>() {
                    n.push_attr("index", m);
                }
            }
            _ => {}
        }
    }
    n.text("name", name.as_deref().unwrap_or("NVIDIA GPU"))
}

/// One NVML device as a graph node. Values a device does not report are
/// omitted, except the headline ones, which are explicitly unsupported.
pub(super) fn nvidia_node(d: &NvidiaDevice, sys: &NvidiaSystem) -> NodeUpdate {
    let i = &d.info;
    let headline =
        |v: Option<f64>| v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::f64);
    let mut n = NodeUpdate::new(EntityKind::Gpu, gpu_id(&i.pci))
        .text("name", &i.name)
        .attr("vendor", "NVIDIA")
        .attr("class", "gpu")
        .attr("driver", "nvidia")
        .attr("provider", "nvml")
        .attr("pci_address", i.pci.clone())
        .attr("index", i.index)
        .metric("gpu_usage_percent", headline(d.gpu_usage_percent))
        .metric("memory_busy_percent", headline(d.memory_busy_percent))
        .metric(
            "vram_total_bytes",
            d.vram_total_bytes
                .map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64),
        )
        .metric(
            "vram_used_bytes",
            d.vram_used_bytes
                .map_or(Metric::unavailable(Unavailable::Unsupported), Metric::u64),
        )
        .metric("temperature_celsius", headline(d.temperature_celsius))
        .metric("power_w", headline(d.power_w));
    let texts = [
        ("gsp_firmware_version", &i.gsp_firmware_version),
        ("inforom_version", &i.inforom_version),
        ("pci_device_id", &i.pci_device_id),
        ("pci_subsystem_id", &i.pci_subsystem_id),
        ("uuid", &i.uuid),
        ("serial", &i.serial),
        ("vbios_version", &i.vbios_version),
        ("board_part_number", &i.board_part_number),
        ("compute_capability", &i.compute_capability),
        ("driver_version", &sys.driver_version),
        ("cuda_driver_version", &sys.cuda_driver_version),
        ("nvml_version", &sys.nvml_version),
    ];
    for (k, v) in texts {
        if let Some(v) = v {
            n = n.text(k, v);
        }
    }
    if let Some(a) = i.architecture {
        n.push_attr("architecture", a);
    }
    if let Some(b) = i.brand {
        n.push_attr("brand", b);
    }
    if let Some(b) = i.board_id {
        n.push_attr("board_id", format!("0x{b:x}"));
    }
    if let Some(numa) = i.numa_node {
        n.push_attr("numa_node", numa);
    }
    if let Some(p) = d.performance_state {
        n.push_attr("performance_state", format!("P{p}"));
    }
    if let Some(bits) = d.clock_event_reasons {
        let r = clock_event_reasons(bits);
        n.push_attr(
            "clock_event_reasons",
            if r.is_empty() {
                "none".into()
            } else {
                r.join(",")
            },
        );
    }
    let c = &d.config;
    for (k, v) in [
        ("persistence_mode", c.persistence_mode),
        ("mig_mode", c.mig_mode),
        ("ecc_mode", c.ecc_mode),
        ("remapping_pending", d.health.remapping_pending),
        ("remapping_failed", d.health.remapping_failed),
        ("c2c_active", d.health.c2c_active),
    ] {
        if let Some(v) = v {
            n.push_attr(k, v);
        }
    }
    if let Some(m) = c.compute_mode {
        n.push_attr("compute_mode", m);
    }
    let w = |v: Option<u32>| v.map(f64::from);
    let h = &d.health;
    let optional = [
        (
            "vram_reserved_bytes",
            d.vram_reserved_bytes.map(|v| v as f64),
        ),
        ("memory_temperature_celsius", d.memory_temperature_celsius),
        ("power_limit_w", d.power_limit_w),
        ("power_limit_default_w", i.power_limit_default_w),
        ("power_limit_min_w", i.power_limit_min_w),
        ("power_limit_max_w", i.power_limit_max_w),
        ("fan_speed_percent", d.fan_speed_percent),
        ("frequency_mhz", w(d.graphics_clock_mhz)),
        ("frequency_max_mhz", w(i.graphics_clock_max_mhz)),
        ("frequency_boost_mhz", w(i.graphics_clock_boost_mhz)),
        (
            "energy_consumed_wh",
            d.health.energy_mj_total.map(|mj| mj as f64 / 3.6e6),
        ),
        ("sm_clock_mhz", w(d.sm_clock_mhz)),
        ("sm_clock_max_mhz", w(i.sm_clock_max_mhz)),
        ("memory_clock_mhz", w(d.memory_clock_mhz)),
        ("memory_clock_max_mhz", w(i.memory_clock_max_mhz)),
        ("video_clock_mhz", w(d.video_clock_mhz)),
        ("video_clock_max_mhz", w(i.video_clock_max_mhz)),
        ("encoder_usage_percent", d.encoder_usage_percent),
        ("decoder_usage_percent", d.decoder_usage_percent),
        (
            "temperature_slowdown_celsius",
            w(i.temperature_slowdown_celsius),
        ),
        (
            "temperature_shutdown_celsius",
            w(i.temperature_shutdown_celsius),
        ),
        (
            "temperature_max_operating_celsius",
            w(i.temperature_max_operating_celsius),
        ),
        (
            "memory_temperature_max_celsius",
            w(i.memory_temperature_max_celsius),
        ),
    ];
    for (k, v) in optional {
        if let Some(v) = v {
            n.push_metric(k, Metric::f64(v));
        }
    }
    let counts = [
        ("cuda_cores", i.cuda_cores.map(u64::from)),
        (
            "memory_bus_width_bits",
            i.memory_bus_width_bits.map(u64::from),
        ),
        ("pcie_link_generation", d.pcie_generation.map(u64::from)),
        (
            "pcie_link_generation_max",
            i.pcie_generation_max.map(u64::from),
        ),
        ("pcie_link_width", d.pcie_width.map(u64::from)),
        ("pcie_link_width_max", i.pcie_width_max.map(u64::from)),
        ("nvlink_links", i.nvlink_links.map(u64::from)),
        ("nvlink_links_active", c.nvlink_links_active.map(u64::from)),
        ("c2c_links", i.c2c_links.map(u64::from)),
        (
            "c2c_link_bandwidth_bytes_per_second",
            i.c2c_link_bandwidth_bytes_per_second,
        ),
        ("pcie_replays_total", h.pcie_replays_total),
        (
            "ecc_corrected_volatile_total",
            h.ecc_corrected_volatile_total,
        ),
        (
            "ecc_uncorrected_volatile_total",
            h.ecc_uncorrected_volatile_total,
        ),
        (
            "ecc_corrected_aggregate_total",
            h.ecc_corrected_aggregate_total,
        ),
        (
            "ecc_uncorrected_aggregate_total",
            h.ecc_uncorrected_aggregate_total,
        ),
        (
            "remapped_rows_corrected_total",
            h.remapped_rows_corrected_total,
        ),
        (
            "remapped_rows_uncorrected_total",
            h.remapped_rows_uncorrected_total,
        ),
    ];
    for (k, v) in counts {
        if let Some(v) = v {
            n.push_metric(k, Metric::u64(v));
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::Attr;
    use rtop_linux::nvml::{NvidiaConfig, NvidiaHealth, NvidiaStatic};
    use std::sync::Arc;

    const PCI: &str = "0000:65:00.0";

    fn unsupported() -> Option<Metric> {
        Some(Metric::unavailable(Unavailable::Unsupported))
    }

    #[test]
    fn the_minor_number_is_read_from_the_information_file() {
        for (info, minor) in [
            ("Model: \t\t Demo\nDevice Minor: \t 3\n", Some(3)),
            ("Model: Demo\n", None),
            ("Device Minor: \t high\n", None),
            ("Device Minor Extra: 4\nDevice Minor: 5\n", Some(5)),
            ("", None),
        ] {
            assert_eq!(procfs_minor(info), minor, "{info:?}");
        }
    }

    #[test]
    fn a_gpu_known_only_from_procfs_has_identity_and_no_telemetry() {
        let n = node_of(nvidia_procfs_node(
            PCI,
            "Model: \t\t Demo NVIDIA GPU\nIRQ:   \t\t 7\nGPU UUID: \t GPU-0000\n\
             Video BIOS: \t 96.00.00.00.01\nBus Location: \t 0000:65:00.0\nDevice Minor: \t 2\n\
             no separator here\n",
        ));
        assert_eq!(
            [
                n.text("name"),
                n.text("uuid"),
                n.text("vbios_version"),
                n.text("provider"),
                n.text("driver"),
                n.text("vendor"),
                n.text("class"),
                n.text("pci_address")
            ],
            [
                Some("Demo NVIDIA GPU"),
                Some("GPU-0000"),
                Some("96.00.00.00.01"),
                Some("nvidia-procfs"),
                Some("nvidia"),
                Some("NVIDIA"),
                Some("gpu"),
                Some(PCI)
            ]
        );
        assert_eq!(n.attr("index"), Some(&Attr::UInt(2)));
        assert_eq!(n.metric("gpu_usage_percent").copied(), unsupported());
    }

    #[test]
    fn empty_or_malformed_procfs_fields_are_left_out() {
        let n = node_of(nvidia_procfs_node(
            PCI,
            "Model: \nGPU UUID:\nVideo BIOS: \t \nDevice Minor: \t many\n",
        ));
        assert_eq!(n.text("name"), Some("NVIDIA GPU"));
        for key in ["uuid", "vbios_version", "index"] {
            assert!(n.attr(key).is_none(), "{key}");
        }
    }

    fn reporting() -> NvidiaDevice {
        let info = NvidiaStatic {
            index: 1,
            name: "Demo GPU".into(),
            pci: PCI.into(),
            uuid: Some("GPU-1".into()),
            serial: Some("SN-2".into()),
            vbios_version: Some("90.1".into()),
            board_part_number: Some("PN-3".into()),
            architecture: Some("Ampere"),
            compute_capability: Some("8.6".into()),
            cuda_cores: Some(10496),
            memory_bus_width_bits: Some(384),
            graphics_clock_max_mhz: Some(2100),
            sm_clock_max_mhz: Some(2101),
            memory_clock_max_mhz: Some(9751),
            video_clock_max_mhz: Some(1950),
            pcie_generation_max: Some(4),
            pcie_width_max: Some(16),
            temperature_shutdown_celsius: Some(98),
            temperature_slowdown_celsius: Some(95),
            temperature_max_operating_celsius: Some(92),
            memory_temperature_max_celsius: Some(105),
            power_limit_min_w: Some(100.0),
            power_limit_max_w: Some(450.0),
            power_limit_default_w: Some(350.0),
            nvlink_links: Some(12),
            brand: Some("GeForce"),
            numa_node: Some(1),
            gsp_firmware_version: Some("535.1".into()),
            inforom_version: Some("G001".into()),
            board_id: Some(0x4100),
            pci_device_id: Some("0x220410de".into()),
            pci_subsystem_id: Some("0x14c310de".into()),
            graphics_clock_boost_mhz: Some(2200),
            c2c_links: Some(2),
            c2c_link_bandwidth_bytes_per_second: Some(450_000_000_000),
            display_mode: Some(false),
        };
        NvidiaDevice {
            info: Arc::new(info),
            config: NvidiaConfig {
                persistence_mode: Some(true),
                compute_mode: Some("Default"),
                mig_mode: Some(false),
                ecc_mode: Some(true),
                nvlink_links_active: Some(8),
            },
            health: NvidiaHealth {
                pcie_replays_total: Some(11),
                ecc_corrected_volatile_total: Some(12),
                ecc_uncorrected_volatile_total: Some(13),
                ecc_corrected_aggregate_total: Some(14),
                ecc_uncorrected_aggregate_total: Some(15),
                remapped_rows_corrected_total: Some(16),
                remapped_rows_uncorrected_total: Some(17),
                remapping_pending: Some(false),
                remapping_failed: Some(true),
                energy_mj_total: Some(7_200_000),
                c2c_active: Some(true),
            },
            gpu_usage_percent: Some(41.0),
            memory_busy_percent: Some(42.0),
            vram_total_bytes: Some(24 << 30),
            vram_used_bytes: Some(3 << 30),
            vram_reserved_bytes: Some(1 << 20),
            temperature_celsius: Some(61.0),
            memory_temperature_celsius: Some(66.0),
            power_w: Some(210.5),
            power_limit_w: Some(400.0),
            fan_speed_percent: Some(35.0),
            graphics_clock_mhz: Some(1800),
            sm_clock_mhz: Some(1801),
            memory_clock_mhz: Some(9501),
            video_clock_mhz: Some(1500),
            performance_state: Some(2),
            clock_event_reasons: Some(0x4 | 0x40),
            encoder_usage_percent: Some(5.0),
            decoder_usage_percent: Some(6.0),
            pcie_generation: Some(3),
            pcie_width: Some(8),
            ..Default::default()
        }
    }

    #[test]
    fn an_nvml_device_publishes_everything_it_reports() {
        let sys = NvidiaSystem {
            driver_version: Some("535.104".into()),
            cuda_driver_version: Some("12.2".into()),
            nvml_version: Some("12.535.104".into()),
        };
        let n = node_of(nvidia_node(&reporting(), &sys));
        let text = |keys: &[&'static str]| keys.iter().map(|k| n.text(k)).collect::<Vec<_>>();
        assert_eq!(
            text(&[
                "name",
                "provider",
                "gsp_firmware_version",
                "inforom_version",
                "pci_device_id",
                "pci_subsystem_id",
                "uuid",
                "serial",
                "vbios_version",
                "board_part_number",
                "compute_capability",
                "driver_version",
                "cuda_driver_version",
                "nvml_version",
                "architecture",
                "brand",
                "board_id",
                "performance_state",
                "clock_event_reasons",
                "compute_mode",
            ]),
            [
                Some("Demo GPU"),
                Some("nvml"),
                Some("535.1"),
                Some("G001"),
                Some("0x220410de"),
                Some("0x14c310de"),
                Some("GPU-1"),
                Some("SN-2"),
                Some("90.1"),
                Some("PN-3"),
                Some("8.6"),
                Some("535.104"),
                Some("12.2"),
                Some("12.535.104"),
                Some("Ampere"),
                Some("GeForce"),
                Some("0x4100"),
                Some("P2"),
                Some("sw_power_cap,hw_thermal_slowdown"),
                Some("Default"),
            ]
        );
        for (key, value) in [
            ("index", Attr::UInt(1)),
            ("numa_node", Attr::UInt(1)),
            ("persistence_mode", Attr::Bool(true)),
            ("mig_mode", Attr::Bool(false)),
            ("ecc_mode", Attr::Bool(true)),
            ("remapping_pending", Attr::Bool(false)),
            ("remapping_failed", Attr::Bool(true)),
            ("c2c_active", Attr::Bool(true)),
        ] {
            assert_eq!(n.attr(key), Some(&value), "{key}");
        }
        let gib = |n: u64| (n << 30) as f64;
        for (key, value) in [
            ("gpu_usage_percent", 41.0),
            ("memory_busy_percent", 42.0),
            ("vram_total_bytes", gib(24)),
            ("vram_used_bytes", gib(3)),
            ("vram_reserved_bytes", (1u64 << 20) as f64),
            ("temperature_celsius", 61.0),
            ("memory_temperature_celsius", 66.0),
            ("power_w", 210.5),
            ("power_limit_w", 400.0),
            ("power_limit_default_w", 350.0),
            ("power_limit_min_w", 100.0),
            ("power_limit_max_w", 450.0),
            ("fan_speed_percent", 35.0),
            ("frequency_mhz", 1800.0),
            ("frequency_max_mhz", 2100.0),
            ("frequency_boost_mhz", 2200.0),
            ("energy_consumed_wh", 2.0),
            ("sm_clock_mhz", 1801.0),
            ("sm_clock_max_mhz", 2101.0),
            ("memory_clock_mhz", 9501.0),
            ("memory_clock_max_mhz", 9751.0),
            ("video_clock_mhz", 1500.0),
            ("video_clock_max_mhz", 1950.0),
            ("encoder_usage_percent", 5.0),
            ("decoder_usage_percent", 6.0),
            ("temperature_slowdown_celsius", 95.0),
            ("temperature_shutdown_celsius", 98.0),
            ("temperature_max_operating_celsius", 92.0),
            ("memory_temperature_max_celsius", 105.0),
            ("cuda_cores", 10496.0),
            ("memory_bus_width_bits", 384.0),
            ("pcie_link_generation", 3.0),
            ("pcie_link_generation_max", 4.0),
            ("pcie_link_width", 8.0),
            ("pcie_link_width_max", 16.0),
            ("nvlink_links", 12.0),
            ("nvlink_links_active", 8.0),
            ("c2c_links", 2.0),
            ("c2c_link_bandwidth_bytes_per_second", 450e9),
            ("pcie_replays_total", 11.0),
            ("ecc_corrected_volatile_total", 12.0),
            ("ecc_uncorrected_volatile_total", 13.0),
            ("ecc_corrected_aggregate_total", 14.0),
            ("ecc_uncorrected_aggregate_total", 15.0),
            ("remapped_rows_corrected_total", 16.0),
            ("remapped_rows_uncorrected_total", 17.0),
        ] {
            assert_eq!(n.f64(key), Some(value), "{key}");
        }
    }

    #[test]
    fn what_a_device_does_not_report_is_absent_except_the_headline_values() {
        let d = NvidiaDevice {
            info: Arc::new(NvidiaStatic {
                pci: PCI.into(),
                name: "Bare GPU".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let n = node_of(nvidia_node(&d, &NvidiaSystem::default()));
        for key in [
            "gpu_usage_percent",
            "memory_busy_percent",
            "vram_total_bytes",
            "vram_used_bytes",
            "temperature_celsius",
            "power_w",
        ] {
            assert_eq!(n.metric(key).copied(), unsupported(), "{key}");
        }
        for key in [
            "fan_speed_percent",
            "frequency_mhz",
            "power_limit_w",
            "cuda_cores",
            "ecc_corrected_volatile_total",
            "pcie_link_width",
        ] {
            assert!(n.metric(key).is_none(), "{key}");
        }
        for key in [
            "uuid",
            "driver_version",
            "architecture",
            "board_id",
            "numa_node",
            "performance_state",
            "clock_event_reasons",
            "compute_mode",
            "persistence_mode",
            "remapping_failed",
        ] {
            assert!(n.attr(key).is_none(), "{key}");
        }
    }

    #[test]
    fn no_throttle_reason_is_said_so_and_differs_from_not_reporting_any() {
        let quiet = NvidiaDevice {
            clock_event_reasons: Some(0),
            ..reporting()
        };
        let n = node_of(nvidia_node(&quiet, &NvidiaSystem::default()));
        assert_eq!(n.text("clock_event_reasons"), Some("none"));
    }
}
