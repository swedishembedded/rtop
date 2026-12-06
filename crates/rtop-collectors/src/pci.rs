// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for seeing how hardware is wired
// and whether its links run as they should for its clients. If your team
// needs expertise in PCI Express topology and error reporting then you can
// procure our services by sending an email to info@swedishembedded.com.

//! Every PCI function: what it is, which bridge it hangs off, how fast its
//! link runs against what it could, and the errors its link reported.
//!
//! The topology comes from sysfs paths (a function's directory lies under
//! its upstream bridge's), so a bridge `contains` what hangs off it. A
//! function with an accelerator on it is what that accelerator is
//! `observed_on`. Only what sysfs offers is read: nothing is enabled, and
//! configuration space is never touched.

use std::time::Duration;

use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate, Scope,
    Unavailable,
};
use rtop_linux::fs::KernelFsExt;

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("pci");
const DEVICES: &str = "/sys/bus/pci/devices";
/// Functions read per sample; a machine with more is reported as truncated.
const MAX_DEVICES: usize = 1024;

pub fn device_id(address: &str) -> EntityId {
    EntityId::new(EntityKind::PciDevice, address)
}

/// `dddd:bb:dd.f`.
fn is_address(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[4] == b':'
        && b[7] == b':'
        && b[10] == b'.'
        && s.chars()
            .filter(|c| !":.".contains(*c))
            .all(|c| c.is_ascii_hexdigit())
}

/// What a PCI class code's first byte says the function is.
fn class_name(class: &str) -> &'static str {
    match class.get(..4).unwrap_or_default() {
        "0x01" => "storage controller",
        "0x02" => "network controller",
        "0x03" => "display controller",
        "0x04" => "multimedia controller",
        "0x05" => "memory controller",
        "0x06" => "bridge",
        "0x07" => "communication controller",
        "0x08" => "system peripheral",
        "0x0c" => "serial bus controller",
        "0x0d" => "wireless controller",
        "0x10" => "encryption controller",
        "0x11" => "signal processing controller",
        "0x12" => "processing accelerator",
        _ => "other",
    }
}

/// A lane count; 255 is what sysfs reports for a function without one.
fn lanes(text: &str) -> Option<f64> {
    text.parse::<u8>().ok().filter(|w| *w != 255).map(f64::from)
}

/// `8.0 GT/s PCIe` → 8.0; `Unknown` (no link, or virtual) → none.
fn speed(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

#[derive(Debug)]
pub struct PciCollector {
    env: Env,
}

impl PciCollector {
    pub fn new(env: Env) -> Self {
        PciCollector { env }
    }
}

impl Collector for PciCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(15),
            timeout: Duration::from_secs(5),
            isolation: Isolation::Expensive,
            essential: false,
            nice: 10,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = self.env.fs.as_ref();
        let mut names = fs
            .read_dir(DEVICES)
            .map_err(|e| CollectorError::from_kernel(DEVICES, &e))?;
        names.retain(|n| is_address(n));
        names.sort();
        let truncated = names.len() > MAX_DEVICES;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::PciDevice))
            .complete(Scope::Edges(EdgeKind::Contains))
            .complete(Scope::Edges(EdgeKind::ObservedOn));
        for address in names.iter().take(MAX_DEVICES) {
            let dir = format!("{DEVICES}/{address}");
            let attr = |f: &str| fs.read_attr(&format!("{dir}/{f}")).ok();
            let id = device_id(address);
            let class = attr("class").unwrap_or_default();
            let mut n = NodeUpdate::new(EntityKind::PciDevice, id.clone())
                .authoritative()
                .text("name", address)
                .text("class", &class)
                .text("kind", class_name(&class));
            for (key, file) in [
                ("vendor_id", "vendor"),
                ("device_id", "device"),
                ("numa_node", "numa_node"),
            ] {
                if let Some(v) = attr(file) {
                    n.push_text(key, &v);
                }
            }
            let link = |f: &str| fs.read_link(&format!("{dir}/{f}")).ok();
            let last = |l: String| l.rsplit('/').next().unwrap_or_default().to_owned();
            if let Some(driver) = link("driver").map(last) {
                n.push_text("driver", &driver);
            }
            if let Some(group) = link("iommu_group").map(last) {
                n.push_text("iommu_group", &group);
            }
            link_metrics(&mut n, &attr);
            aer(&mut n, fs, &dir);
            patch.node(n);
            // The bridge it hangs off: the address before its own in its sysfs path.
            if let Ok(path) = fs.read_link(&dir) {
                let parent = path.rsplit('/').nth(1).filter(|p| is_address(p));
                if let Some(parent) = parent {
                    let up = device_id(parent);
                    patch.edge(EdgeUpdate::new(
                        EdgeKind::Contains,
                        up,
                        id.clone(),
                        Evidence::KernelConfirmed,
                    ));
                }
            }
            if crate::gpu::pci::accelerator_class(&class) {
                let gpu = crate::gpu::gpu_id(address);
                patch.edge(EdgeUpdate::new(
                    EdgeKind::ObservedOn,
                    gpu,
                    id,
                    Evidence::KernelConfirmed,
                ));
            }
        }
        let degraded = truncated.then(|| {
            format!(
                "{} PCI functions; the first {MAX_DEVICES} are shown",
                names.len()
            )
        });
        Ok(Sample { patch, degraded })
    }
}

/// Link speed (GT/s) and width, now and at most; a function without a link
/// reports them unavailable rather than zero.
fn link_metrics(n: &mut NodeUpdate, attr: &dyn Fn(&str) -> Option<String>) {
    for (key, file, parse) in [
        (
            "link_speed_gts",
            "current_link_speed",
            speed as fn(&str) -> Option<f64>,
        ),
        ("max_link_speed_gts", "max_link_speed", speed),
        ("link_width", "current_link_width", lanes),
        ("max_link_width", "max_link_width", lanes),
    ] {
        let Some(text) = attr(file) else { continue };
        let m = parse(&text)
            .filter(|v| *v > 0.0)
            .map_or(Metric::unavailable(Unavailable::NotMeasurable), Metric::f64);
        n.push_metric(key, m);
    }
}

/// Errors the link reported since boot (AER), by severity.
fn aer(n: &mut NodeUpdate, fs: &dyn rtop_linux::KernelFs, dir: &str) {
    for (key, file) in [
        ("pcie_correctable_errors_total", "aer_dev_correctable"),
        ("pcie_nonfatal_errors_total", "aer_dev_nonfatal"),
        ("pcie_fatal_errors_total", "aer_dev_fatal"),
    ] {
        let Ok(text) = fs.read_string(&format!("{dir}/{file}"), crate::SMALL) else {
            continue;
        };
        let total = text
            .lines()
            .find_map(|l| {
                l.strip_prefix("TOTAL_ERR_")
                    .and_then(|r| r.split_whitespace().nth(1))
            })
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(t) = total {
            n.push_metric(key, Metric::u64(t));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{Attr, SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Arc;

    fn device(
        fs: &MemoryKernelFs,
        path: &str,
        class: &str,
        link: Option<(&str, &str, &str, &str)>,
    ) {
        let address = path.rsplit('/').next().unwrap();
        let dir = format!("{DEVICES}/{address}");
        fs.link(&dir, &format!("../../../devices/{path}"));
        fs.file(&format!("{dir}/class"), format!("{class}\n"));
        fs.file(&format!("{dir}/vendor"), "0x8086\n");
        if let Some((cur, max, w, mw)) = link {
            fs.file(&format!("{dir}/current_link_speed"), format!("{cur}\n"));
            fs.file(&format!("{dir}/max_link_speed"), format!("{max}\n"));
            fs.file(&format!("{dir}/current_link_width"), format!("{w}\n"));
            fs.file(&format!("{dir}/max_link_width"), format!("{mw}\n"));
        }
    }

    #[test]
    fn functions_hang_off_their_bridges_with_their_links_and_errors() {
        let fs = MemoryKernelFs::new();
        device(
            &fs,
            "pci0000:00/0000:00:01.0",
            "0x060400",
            Some(("16.0 GT/s PCIe", "16.0 GT/s PCIe", "16", "16")),
        );
        device(
            &fs,
            "pci0000:00/0000:00:01.0/0000:01:00.0",
            "0x030000",
            Some(("2.5 GT/s PCIe", "16.0 GT/s PCIe", "8", "16")),
        );
        device(
            &fs,
            "pci0000:00/0000:00:1f.0",
            "0x060100",
            Some(("Unknown", "Unknown", "0", "0")),
        );
        let gpu = format!("{DEVICES}/0000:01:00.0");
        fs.link(&format!("{gpu}/driver"), "../../../bus/pci/drivers/amdgpu");
        fs.link(
            &format!("{gpu}/iommu_group"),
            "../../../kernel/iommu_groups/14",
        );
        fs.file(
            &format!("{gpu}/aer_dev_correctable"),
            "RxErr 3\nBadTLP 1\nTOTAL_ERR_COR 4\n",
        );
        fs.file(&format!("{gpu}/aer_dev_fatal"), "TOTAL_ERR_FATAL 0\n");
        fs.dir(&format!("{DEVICES}/not-a-device"));
        let mut c = PciCollector::new(Env::simulated(Arc::new(fs), Arc::default()));
        let s = c
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 1,
            })
            .unwrap();
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        assert_eq!(g.nodes_of(EntityKind::PciDevice).count(), 3);
        let n = g.node(&device_id("0000:01:00.0")).unwrap();
        assert_eq!(
            (
                n.text("kind"),
                n.text("driver"),
                n.text("iommu_group"),
                n.text("vendor_id")
            ),
            (
                Some("display controller"),
                Some("amdgpu"),
                Some("14"),
                Some("0x8086")
            )
        );
        assert_eq!(
            (
                n.f64("link_speed_gts"),
                n.f64("max_link_speed_gts"),
                n.f64("link_width"),
                n.f64("max_link_width")
            ),
            (Some(2.5), Some(16.0), Some(8.0), Some(16.0))
        );
        assert_eq!(
            (
                n.f64("pcie_correctable_errors_total"),
                n.f64("pcie_fatal_errors_total"),
                n.metric("pcie_nonfatal_errors_total")
            ),
            (Some(4.0), Some(0.0), None)
        );
        // A function without a link says so, not zero.
        let lpc = g.node(&device_id("0000:00:1f.0")).unwrap();
        assert_eq!(
            lpc.metric("link_width"),
            Some(&Metric::unavailable(Unavailable::NotMeasurable))
        );
        assert_eq!(lpc.attr("driver"), None::<&Attr>);
        // The GPU hangs off its root port; the accelerator on it is observed there.
        let up: Vec<_> = g
            .edges_of(EdgeKind::Contains)
            .map(|e| (e.key.source.key().to_owned(), e.key.target.key().to_owned()))
            .collect();
        assert_eq!(up, [("0000:00:01.0".to_owned(), "0000:01:00.0".to_owned())]);
        let on = g.edges_of(EdgeKind::ObservedOn).next().unwrap();
        assert_eq!(
            (on.key.source.clone(), on.key.target.clone()),
            (
                crate::gpu::gpu_id("0000:01:00.0"),
                device_id("0000:01:00.0")
            )
        );
    }
}
