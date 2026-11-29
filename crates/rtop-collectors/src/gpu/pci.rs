// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What every PCI accelerator says about itself, whatever class interface
//! (DRM, accel, none) it is found through.

use std::collections::HashMap;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{EntityKind, Metric, NodeUpdate, Timestamp};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use super::gpu_id;

/// PCI ID databases, in the order distributions install them.
const PCI_IDS: [&str; 2] = ["/usr/share/misc/pci.ids", "/usr/share/hwdata/pci.ids"];
const PCI_IDS_LIMIT: usize = 8 << 20;

fn vendor_name(id: &str) -> &'static str {
    match id {
        "0x1002" | "0x1022" => "AMD",
        "0x8086" => "Intel",
        "0x10de" => "NVIDIA",
        "0x13b5" => "ARM",
        "0x5143" | "0x17cb" => "Qualcomm",
        "0x14e4" => "Broadcom",
        "0x1da3" => "Habana",
        "0x1e60" => "Hailo",
        "0x1ac1" => "Google Coral",
        "0x1a03" => "ASPEED",
        "0x102b" => "Matrox",
        "0x1234" => "QEMU",
        "0x1af4" => "Virtio",
        _ => "Unknown",
    }
}

/// A PCI function and the sysfs directory describing it.
#[derive(Debug)]
pub struct Device {
    pub pci: String,
    pub dir: String,
    pub vendor_id: String,
    pub device_id: String,
    /// Empty when no driver is bound.
    pub driver: String,
}

/// Whether the PCI class is a display controller or processing accelerator.
pub fn accelerator_class(class: &str) -> bool {
    class.starts_with("0x03") || class.starts_with("0x12")
}

impl Device {
    pub fn read(fs: &dyn KernelFs, dir: String, pci: String) -> Self {
        let attr = |f: &str| fs.read_attr(&format!("{dir}/{f}")).unwrap_or_default();
        let driver = fs
            .read_link(&format!("{dir}/driver"))
            .ok()
            .and_then(|l| l.rsplit('/').next().map(str::to_owned))
            .unwrap_or_default();
        Device {
            vendor_id: attr("vendor"),
            device_id: attr("device"),
            driver,
            pci,
            dir,
        }
    }

    pub fn vendor(&self) -> &'static str {
        vendor_name(&self.vendor_id)
    }

    /// Part of the processor package (on the root bus): it shares the
    /// package's power budget, sensors and system memory.
    pub fn integrated(&self) -> bool {
        self.vendor_id == "0x8086" && self.pci.starts_with("0000:00:")
    }
}

/// Product names from the PCI ID database, looked up once per device.
#[derive(Debug, Default)]
pub struct Names(HashMap<(String, String), Option<String>>);

impl Names {
    fn product(&mut self, fs: &dyn KernelFs, d: &Device) -> Option<String> {
        self.0
            .entry((d.vendor_id.clone(), d.device_id.clone()))
            .or_insert_with(|| {
                let text = PCI_IDS
                    .iter()
                    .find_map(|p| fs.read_string(p, PCI_IDS_LIMIT).ok())?;
                let name = pci_ids_name(
                    &text,
                    d.vendor_id.trim_start_matches("0x"),
                    d.device_id.trim_start_matches("0x"),
                )?;
                // "Codename [Marketing name]": the bracket is what is sold.
                let sold = name
                    .split_once('[')
                    .and_then(|(_, r)| r.rsplit_once(']'))
                    .map(|(s, _)| s);
                Some(match sold {
                    Some(s) if s.starts_with(d.vendor()) || d.vendor() == "Unknown" => s.to_owned(),
                    Some(s) => format!("{} {s}", d.vendor()),
                    None => name.to_owned(),
                })
            })
            .clone()
    }
}

/// The device line of `vendor:device` in a `pci.ids` database.
pub fn pci_ids_name<'a>(text: &'a str, vendor: &str, device: &str) -> Option<&'a str> {
    let mut lines = text.lines();
    lines.find(|l| l.split_whitespace().next() == Some(vendor) && !l.starts_with('\t'))?;
    lines
        .take_while(|l| l.starts_with('\t') || l.starts_with('#') || l.is_empty())
        .find_map(|l| {
            let l = l.strip_prefix('\t').filter(|l| !l.starts_with('\t'))?;
            l.strip_prefix(device)?.strip_prefix("  ")
        })
}

/// A node with the identity, bus and power-management state of `d`.
/// `class` is `gpu`, `npu` or `accelerator`.
pub fn node(
    fs: &dyn KernelFs,
    d: &Device,
    class: &'static str,
    provider: &'static str,
    names: &mut Names,
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) -> NodeUpdate {
    let vendor = d.vendor();
    let attr = |f: &str| fs.read_attr(&format!("{}/{f}", d.dir)).ok();
    let name = attr("product_name")
        .or_else(|| names.product(fs, d))
        .unwrap_or_else(|| {
            let what = match class {
                "gpu" => "GPU",
                "npu" => "NPU",
                other => other,
            };
            format!("{vendor} {what} {}", d.device_id)
        });
    let driver = if d.driver.is_empty() {
        "none"
    } else {
        &d.driver
    };
    let mut n = NodeUpdate::new(EntityKind::Gpu, gpu_id(&d.pci))
        .text("name", &name)
        .attr("vendor", vendor)
        .attr("class", class)
        .text("driver", driver)
        .attr("provider", provider)
        .attr("pci_address", d.pci.clone());
    if !d.driver.is_empty() {
        // In-tree drivers carry no version of their own: they are the kernel's.
        let own = fs
            .read_attr(&format!("/sys/module/{}/version", d.driver))
            .ok();
        let kernel = || fs.read_attr("/proc/sys/kernel/osrelease").ok();
        if let Some(v) = own.or_else(|| kernel().map(|k| format!("kernel {k}"))) {
            n = n.text("driver_version", &v);
        }
    }
    let id = |v: &str| v.trim_start_matches("0x").to_owned();
    n.push_attr(
        "pci_device_id",
        format!("{}:{}", id(&d.vendor_id), id(&d.device_id)),
    );
    if let (Some(v), Some(s)) = (attr("subsystem_vendor"), attr("subsystem_device")) {
        n.push_attr("pci_subsystem_id", format!("{}:{}", id(&v), id(&s)));
    }
    for (key, file) in [
        ("pci_class", "class"),
        ("pci_revision", "revision"),
        ("irq", "irq"),
        ("local_cpus", "local_cpulist"),
        ("power_state", "power_state"),
        ("runtime_status", "power/runtime_status"),
        ("runtime_control", "power/control"),
    ] {
        if let Some(v) = attr(file) {
            n = n.text(key, &v);
        }
    }
    if let Some(numa) = attr("numa_node").filter(|v| !v.starts_with('-')) {
        n = n.text("numa_node", &numa);
    }
    let seconds = |f: &str| {
        fs.read_u64(&format!("{}/power/{f}", d.dir))
            .ok()
            .map(|ms| (ms, Metric::f64(ms as f64 / 1000.0)))
    };
    if let Some((ms, total)) = seconds("runtime_active_time") {
        n.push_metric("runtime_active_seconds", total);
        // Milliseconds awake per second, as a percentage.
        let key = (d.pci.clone(), "runtime_active".into());
        n.push_metric(
            "runtime_active_percent",
            rates.scaled(key, ms, now, CounterWidth::Bits64, 0.1),
        );
    }
    if let Some((_, total)) = seconds("runtime_suspended_time") {
        n.push_metric("runtime_suspended_seconds", total);
    }
    if let Ok(group) = fs.read_link(&format!("{}/iommu_group", d.dir)) {
        n = n.text("iommu_group", group.rsplit('/').next().unwrap_or_default());
    }
    // Advanced Error Reporting counts, kept by the kernel since boot.
    for (key, file) in [
        ("pcie_correctable_errors_total", "aer_dev_correctable"),
        ("pcie_nonfatal_errors_total", "aer_dev_nonfatal"),
        ("pcie_fatal_errors_total", "aer_dev_fatal"),
    ] {
        let total = attr(file).and_then(|text| {
            text.lines()
                .find(|l| l.starts_with("TOTAL_"))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        });
        if let Some(v) = total {
            n.push_metric(key, Metric::u64(v));
        }
    }
    // Reading link state accesses configuration space, which resumes a
    // suspended device.
    if attr("power/runtime_status").as_deref() != Some("suspended") {
        for (key, file) in [
            ("pcie_link_speed", "current_link_speed"),
            ("pcie_link_speed_max", "max_link_speed"),
        ] {
            if let Some(v) = attr(file).filter(|v| !v.starts_with("Unknown")) {
                n = n.text(key, &v);
            }
        }
        for (key, file) in [
            ("pcie_link_width", "current_link_width"),
            ("pcie_link_width_max", "max_link_width"),
        ] {
            // 0 and 255 mean there is no link to speak of (integrated).
            let width = fs.read_u64(&format!("{}/{file}", d.dir)).ok();
            if let Some(w) = width.filter(|w| (1..255).contains(w)) {
                n.push_metric(key, Metric::u64(w));
            }
        }
    }
    n
}
