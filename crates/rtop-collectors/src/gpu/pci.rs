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
    let mut n = identity(fs, d, class, provider, names);
    attributes(fs, d, &mut n);
    runtime_power(fs, d, &mut n, rates, now);
    pcie_errors(fs, d, &mut n);
    // Reading link state accesses configuration space, which resumes a
    // suspended device.
    if read(fs, d, "power/runtime_status").as_deref() != Some("suspended") {
        pcie_link(fs, d, &mut n);
    }
    n
}

/// An attribute file of the device, trimmed.
fn read(fs: &dyn KernelFs, d: &Device, file: &str) -> Option<String> {
    fs.read_attr(&format!("{}/{file}", d.dir)).ok()
}

/// Name, vendor, class, driver and its version, and the PCI ids.
fn identity(
    fs: &dyn KernelFs,
    d: &Device,
    class: &'static str,
    provider: &'static str,
    names: &mut Names,
) -> NodeUpdate {
    let vendor = d.vendor();
    let name = read(fs, d, "product_name")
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
    if let (Some(v), Some(s)) = (
        read(fs, d, "subsystem_vendor"),
        read(fs, d, "subsystem_device"),
    ) {
        n.push_attr("pci_subsystem_id", format!("{}:{}", id(&v), id(&s)));
    }
    n
}

/// PCI class and revision, interrupt, locality, power state and IOMMU group.
fn attributes(fs: &dyn KernelFs, d: &Device, n: &mut NodeUpdate) {
    for (key, file) in [
        ("pci_class", "class"),
        ("pci_revision", "revision"),
        ("irq", "irq"),
        ("local_cpus", "local_cpulist"),
        ("power_state", "power_state"),
        ("runtime_status", "power/runtime_status"),
        ("runtime_control", "power/control"),
    ] {
        if let Some(v) = read(fs, d, file) {
            n.push_text(key, &v);
        }
    }
    if let Some(numa) = read(fs, d, "numa_node").filter(|v| !v.starts_with('-')) {
        n.push_text("numa_node", &numa);
    }
    if let Ok(group) = fs.read_link(&format!("{}/iommu_group", d.dir)) {
        n.push_text("iommu_group", group.rsplit('/').next().unwrap_or_default());
    }
}

/// Time awake and suspended under runtime power management.
fn runtime_power(
    fs: &dyn KernelFs,
    d: &Device,
    n: &mut NodeUpdate,
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) {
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
}

/// Advanced Error Reporting counts, kept by the kernel since boot.
fn pcie_errors(fs: &dyn KernelFs, d: &Device, n: &mut NodeUpdate) {
    for (key, file) in [
        ("pcie_correctable_errors_total", "aer_dev_correctable"),
        ("pcie_nonfatal_errors_total", "aer_dev_nonfatal"),
        ("pcie_fatal_errors_total", "aer_dev_fatal"),
    ] {
        let total = read(fs, d, file).and_then(|text| {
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
}

/// Link speed and width, current and maximum.
fn pcie_link(fs: &dyn KernelFs, d: &Device, n: &mut NodeUpdate) {
    for (key, file) in [
        ("pcie_link_speed", "current_link_speed"),
        ("pcie_link_speed_max", "max_link_speed"),
    ] {
        if let Some(v) = read(fs, d, file).filter(|v| !v.starts_with("Unknown")) {
            n.push_text(key, &v);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::node_of;
    use rtop_core::{Attr, Unavailable};
    use rtop_linux::MemoryKernelFs;

    const DIR: &str = "/sys/bus/pci/devices/0000:03:00.0";

    fn device(vendor: &str, id: &str, driver: &str, pci: &str) -> Device {
        Device {
            pci: pci.into(),
            dir: DIR.into(),
            vendor_id: vendor.into(),
            device_id: id.into(),
            driver: driver.into(),
        }
    }

    fn describe(fs: &MemoryKernelFs, d: &Device, class: &'static str) -> rtop_core::Node {
        node_of(node(
            fs,
            d,
            class,
            "pci",
            &mut Names::default(),
            &mut RateTracker::new(),
            Timestamp::from_millis(1000),
        ))
    }

    fn file(fs: &MemoryKernelFs, f: &str, v: &str) {
        fs.file(&format!("{DIR}/{f}"), format!("{v}\n"));
    }

    #[test]
    fn display_and_processing_classes_are_accelerators() {
        for (class, yes) in [
            ("0x030000", true),
            ("0x038000", true),
            ("0x120000", true),
            ("0x020000", false),
            ("0x010802", false),
            ("", false),
        ] {
            assert_eq!(accelerator_class(class), yes, "{class:?}");
        }
    }

    #[test]
    fn vendors_are_named_by_their_pci_id() {
        for (id, name) in [
            ("0x1002", "AMD"),
            ("0x1022", "AMD"),
            ("0x8086", "Intel"),
            ("0x10de", "NVIDIA"),
            ("0x13b5", "ARM"),
            ("0x5143", "Qualcomm"),
            ("0x17cb", "Qualcomm"),
            ("0x14e4", "Broadcom"),
            ("0x1da3", "Habana"),
            ("0x1e60", "Hailo"),
            ("0x1ac1", "Google Coral"),
            ("0x1a03", "ASPEED"),
            ("0x102b", "Matrox"),
            ("0x1234", "QEMU"),
            ("0x1af4", "Virtio"),
            ("0xffff", "Unknown"),
            ("", "Unknown"),
        ] {
            assert_eq!(
                device(id, "0x0001", "", "0000:03:00.0").vendor(),
                name,
                "{id}"
            );
        }
    }

    #[test]
    fn only_intel_functions_on_the_root_bus_are_part_of_the_package() {
        for (vendor, pci, integrated) in [
            ("0x8086", "0000:00:02.0", true),
            ("0x8086", "0000:03:00.0", false),
            ("0x8086", "0001:00:02.0", false),
            ("0x1002", "0000:00:02.0", false),
        ] {
            assert_eq!(
                device(vendor, "0x0001", "", pci).integrated(),
                integrated,
                "{vendor} {pci}"
            );
        }
    }

    const IDS: &str = "# a comment\n\
        1234  Other Vendor\n\
        \t8086  Not the device you want\n\
        8086  Intel Corporation\n\
        # a comment inside the vendor\n\
        \t7d5  Short id\n\
        \t7d55  Meteor Lake-P [Intel Arc Graphics]\n\
        \t\t8086 1234  A subsystem of it\n\
        \n\
        \t7d56  After a blank line\n\
        9999  Next Vendor\n\
        \t7d57  Belongs to the next vendor\n";

    #[test]
    fn a_device_is_found_under_its_vendor_only() {
        for (vendor, device, name) in [
            ("8086", "7d55", Some("Meteor Lake-P [Intel Arc Graphics]")),
            ("8086", "7d5", Some("Short id")),
            ("8086", "7d56", Some("After a blank line")),
            ("8086", "7d57", None),
            ("8086", "1234", None),
            ("9999", "7d57", Some("Belongs to the next vendor")),
            ("1234", "8086", Some("Not the device you want")),
            ("4321", "7d55", None),
        ] {
            assert_eq!(pci_ids_name(IDS, vendor, device), name, "{vendor}:{device}");
        }
        assert_eq!(pci_ids_name("", "8086", "7d55"), None);
    }

    fn with_ids(ids: &str) -> MemoryKernelFs {
        let fs = MemoryKernelFs::new();
        fs.file("/usr/share/misc/pci.ids", ids);
        fs
    }

    #[test]
    fn product_names_are_the_marketing_name_with_the_vendor_in_front() {
        for (vendor, id, ids, expected) in [
            // The bracket already starts with the vendor.
            (
                "0x10de",
                "0x2204",
                "10de  NVIDIA Corporation\n\t2204  GA102 [NVIDIA GeForce RTX 3090]\n",
                "NVIDIA GeForce RTX 3090",
            ),
            // The bracket lacks it.
            (
                "0x8086",
                "0x7d55",
                "8086  Intel Corporation\n\t7d55  Meteor Lake-P [Arc Graphics]\n",
                "Intel Arc Graphics",
            ),
            // A vendor we have no name for: the bracket alone.
            (
                "0xabcd",
                "0x0001",
                "abcd  Somebody\n\t0001  Chip [Product X]\n",
                "Product X",
            ),
            // No bracket: the whole entry.
            (
                "0x8086",
                "0x7d1d",
                "8086  Intel Corporation\n\t7d1d  Meteor Lake NPU\n",
                "Meteor Lake NPU",
            ),
        ] {
            let d = device(vendor, id, "", "0000:03:00.0");
            let n = describe(&with_ids(ids), &d, "gpu");
            assert_eq!(n.text("name"), Some(expected), "{vendor}:{id}");
        }
    }

    #[test]
    fn the_second_database_location_is_tried_and_a_missing_one_falls_back_to_a_generic_name() {
        let fs = MemoryKernelFs::new();
        fs.file(
            "/usr/share/hwdata/pci.ids",
            "8086  Intel Corporation\n\t7d1d  Meteor Lake NPU\n",
        );
        let d = device("0x8086", "0x7d1d", "", "0000:03:00.0");
        assert_eq!(
            describe(&fs, &d, "npu").text("name"),
            Some("Meteor Lake NPU")
        );
        let d = device("0x8086", "0x9999", "", "0000:03:00.0");
        for (class, name) in [
            ("gpu", "Intel GPU 0x9999"),
            ("npu", "Intel NPU 0x9999"),
            ("accelerator", "Intel accelerator 0x9999"),
        ] {
            assert_eq!(describe(&fs, &d, class).text("name"), Some(name));
        }
        assert_eq!(
            describe(&MemoryKernelFs::new(), &d, "gpu").text("name"),
            Some("Intel GPU 0x9999")
        );
    }

    #[test]
    fn the_name_the_device_reports_wins_over_the_database() {
        let fs = with_ids("8086  Intel Corporation\n\t7d55  Database name\n");
        file(&fs, "product_name", "Board's own name");
        let d = device("0x8086", "0x7d55", "", "0000:03:00.0");
        assert_eq!(
            describe(&fs, &d, "gpu").text("name"),
            Some("Board's own name")
        );
    }

    #[test]
    fn identity_comes_from_the_function_its_driver_and_the_kernel() {
        let fs = MemoryKernelFs::new();
        for (f, v) in [
            ("class", "0x030000"),
            ("revision", "0x08"),
            ("irq", "142"),
            ("local_cpulist", "0-7"),
            ("power_state", "D0"),
            ("power/runtime_status", "active"),
            ("power/control", "auto"),
            ("subsystem_vendor", "0x1043"),
            ("subsystem_device", "0x8877"),
            ("numa_node", "1"),
        ] {
            file(&fs, f, v);
        }
        fs.file("/sys/module/amdgpu/version", "6.7.0\n");
        fs.file("/proc/sys/kernel/osrelease", "6.99.0-demo\n");
        let d = device("0x1002", "0x73bf", "amdgpu", "0000:03:00.0");
        let n = describe(&fs, &d, "gpu");
        assert_eq!(
            [
                "vendor",
                "class",
                "driver",
                "provider",
                "pci_address",
                "driver_version",
                "pci_device_id",
                "pci_subsystem_id",
                "pci_class",
                "pci_revision",
                "irq",
                "local_cpus",
                "power_state",
                "runtime_status",
                "runtime_control",
                "numa_node",
            ]
            .map(|k| n.text(k)),
            [
                Some("AMD"),
                Some("gpu"),
                Some("amdgpu"),
                Some("pci"),
                Some("0000:03:00.0"),
                Some("6.7.0"),
                Some("1002:73bf"),
                Some("1043:8877"),
                Some("0x030000"),
                Some("0x08"),
                Some("142"),
                Some("0-7"),
                Some("D0"),
                Some("active"),
                Some("auto"),
                Some("1"),
            ]
        );
    }

    #[test]
    fn an_in_tree_driver_has_the_kernels_version_and_no_driver_has_none() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/sys/kernel/osrelease", "6.99.0-demo\n");
        let n = describe(&fs, &device("0x8086", "0x1", "i915", "0000:00:02.0"), "gpu");
        assert_eq!(n.text("driver_version"), Some("kernel 6.99.0-demo"));
        let n = describe(&fs, &device("0x8086", "0x1", "", "0000:00:02.0"), "gpu");
        assert_eq!(n.text("driver"), Some("none"));
        assert!(n.attr("driver_version").is_none());
        // Neither a module version nor a kernel release to fall back on.
        let n = describe(
            &MemoryKernelFs::new(),
            &device("0x8086", "0x1", "i915", "0000:00:02.0"),
            "gpu",
        );
        assert!(n.attr("driver_version").is_none());
    }

    #[test]
    fn optional_attributes_are_left_out_when_absent_or_meaningless() {
        let fs = MemoryKernelFs::new();
        file(&fs, "numa_node", "-1");
        file(&fs, "subsystem_vendor", "0x1043");
        let n = describe(&fs, &device("0x1002", "0x73bf", "", "0000:03:00.0"), "gpu");
        for key in ["numa_node", "pci_subsystem_id", "irq", "iommu_group"] {
            assert!(n.attr(key).is_none(), "{key}");
        }
        // A subsystem device without its vendor says nothing either.
        let fs = MemoryKernelFs::new();
        file(&fs, "subsystem_device", "0x8877");
        let n = describe(&fs, &device("0x1002", "0x73bf", "", "0000:03:00.0"), "gpu");
        assert!(n.attr("pci_subsystem_id").is_none());
    }

    #[test]
    fn runtime_power_management_is_published_as_seconds_and_share_of_time() {
        let fs = MemoryKernelFs::new();
        file(&fs, "power/runtime_active_time", "10000");
        file(&fs, "power/runtime_suspended_time", "250000");
        let d = device("0x8086", "0x7d55", "i915", "0000:00:02.0");
        let mut rates = RateTracker::new();
        let at = |s: u64| Timestamp::from_millis(s * 1000);
        let first = node(
            &fs,
            &d,
            "gpu",
            "pci",
            &mut Names::default(),
            &mut rates,
            at(1),
        );
        let first = node_of(first);
        assert_eq!(
            [
                first.f64("runtime_active_seconds"),
                first.f64("runtime_suspended_seconds")
            ],
            [Some(10.0), Some(250.0)]
        );
        assert_eq!(
            first.metric("runtime_active_percent").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        // Awake 500 ms of the following second.
        file(&fs, "power/runtime_active_time", "10500");
        let n = node_of(node(
            &fs,
            &d,
            "gpu",
            "pci",
            &mut Names::default(),
            &mut rates,
            at(2),
        ));
        assert_eq!(n.f64("runtime_active_percent"), Some(50.0));
        assert_eq!(n.f64("runtime_active_seconds"), Some(10.5));
        // Neither file: nothing is published.
        let n = describe(&MemoryKernelFs::new(), &d, "gpu");
        for key in [
            "runtime_active_seconds",
            "runtime_active_percent",
            "runtime_suspended_seconds",
        ] {
            assert!(n.metric(key).is_none(), "{key}");
        }
    }

    #[test]
    fn the_iommu_group_and_pcie_error_totals_are_read() {
        let fs = MemoryKernelFs::new();
        fs.link(
            &format!("{DIR}/iommu_group"),
            "../../../kernel/iommu_groups/14",
        );
        file(&fs, "aer_dev_correctable", "RxErr 1\nTOTAL_ERR_COR 7\n");
        file(
            &fs,
            "aer_dev_nonfatal",
            "RxErr 0\nTOTAL_ERR_NONFATAL many\n",
        );
        file(&fs, "aer_dev_fatal", "no totals here\n");
        let n = describe(&fs, &device("0x1002", "0x73bf", "", "0000:03:00.0"), "gpu");
        assert_eq!(n.text("iommu_group"), Some("14"));
        assert_eq!(n.f64("pcie_correctable_errors_total"), Some(7.0));
        assert!(n.metric("pcie_nonfatal_errors_total").is_none());
        assert!(n.metric("pcie_fatal_errors_total").is_none());
    }

    #[test]
    fn link_speed_and_width_are_published_for_a_real_link_of_an_awake_device() {
        let fs = MemoryKernelFs::new();
        file(&fs, "current_link_speed", "16.0 GT/s PCIe");
        file(&fs, "max_link_speed", "Unknown speed");
        file(&fs, "current_link_width", "16");
        file(&fs, "max_link_width", "255");
        let d = device("0x1002", "0x73bf", "", "0000:03:00.0");
        let n = describe(&fs, &d, "gpu");
        assert_eq!(n.text("pcie_link_speed"), Some("16.0 GT/s PCIe"));
        assert!(
            n.attr("pcie_link_speed_max").is_none(),
            "an unknown speed is no speed"
        );
        assert_eq!(n.f64("pcie_link_width"), Some(16.0));
        assert!(n.metric("pcie_link_width_max").is_none(), "255 is no link");
        // Bounds of what counts as a link: 1 to 254 lanes.
        for (width, published) in [
            ("0", false),
            ("1", true),
            ("254", true),
            ("255", false),
            ("wide", false),
        ] {
            file(&fs, "current_link_width", width);
            let n = describe(&fs, &d, "gpu");
            assert_eq!(n.metric("pcie_link_width").is_some(), published, "{width}");
        }
        file(&fs, "power/runtime_status", "suspended");
        let n = describe(&fs, &d, "gpu");
        assert!(n.attr("pcie_link_speed").is_none() && n.metric("pcie_link_width").is_none());
        assert_eq!(n.text("runtime_status"), Some("suspended"));
    }

    #[test]
    fn text_read_from_sysfs_is_sanitised() {
        let fs = MemoryKernelFs::new();
        file(&fs, "product_name", "Evil\x1b[31m Card");
        let n = describe(&fs, &device("0x1002", "0x73bf", "", "0000:03:00.0"), "gpu");
        assert_eq!(
            n.attr("name"),
            Some(&Attr::Text("Evil\\x1b[31m Card".into()))
        );
    }
}
