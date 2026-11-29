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
