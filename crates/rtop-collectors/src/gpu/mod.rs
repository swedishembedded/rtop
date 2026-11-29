// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! GPUs, NPUs and other accelerators: one `gpu:<pci address>` entity per
//! device, whose `class` attribute says which of those it is.
//!
//! Sources, in order; a device is described by the first that lists it:
//!
//! * NVML (`rtop_linux::nvml`) for NVIDIA identity, limits, utilisation,
//!   memory, thermals, power, clocks, PCIe, error counters and processes,
//!   with the driver's procfs for devices NVML cannot open;
//! * DRM cards and accel devices in sysfs, with the driver-specific
//!   telemetry of `amdgpu`, `i915` (also its PMU) and `intel_vpu`;
//! * the PCI bus, so an accelerator no driver exposes is still listed.
//!
//! DRM and accel `fdinfo` give per-process engine time and memory
//! (`uses_gpu` edges) and their sums per device. That scan walks every
//! process's descriptors, so it runs only when a view asks for clients and a
//! device not covered by NVML exists.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate,
    ProcessIdentity, Scope, Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::nvml::NvidiaSession;
use rtop_linux::parse::pid;

use crate::{
    Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext,
    Subscriptions,
};

#[cfg(test)]
mod accel_tests;
mod drm;
mod fdinfo;
mod intel;
mod npu;
mod nvidia;
mod package;
mod pci;
mod pmu;
#[cfg(test)]
mod tests;

pub use fdinfo::{DrmClient, drm_fdinfo};
use nvidia::{nvidia_node, nvidia_procfs_node, procfs_minor};

pub const ID: CollectorId = CollectorId("gpu");

/// Samples between attempts to open NVML after it failed (the driver may
/// load, or GPU access may be granted, after rtop started).
pub const NVML_RETRY_SAMPLES: u32 = 30;

pub fn gpu_id(pci: &str) -> EntityId {
    EntityId::new(EntityKind::Gpu, pci)
}

#[derive(Debug)]
pub struct GpuCollector {
    env: Env,
    /// Opened on the first sample (NVML initialisation is slow).
    nvml: Option<Result<Box<dyn NvidiaSession>, String>>,
    /// Samples since NVML last failed to open.
    nvml_failed_for: u32,
    rates: RateTracker<(String, String)>,
    names: pci::Names,
    /// Open performance counters per device, opened when first seen.
    pmus: HashMap<String, pmu::Pmu>,
}

impl GpuCollector {
    pub fn new(env: Env) -> Self {
        GpuCollector {
            env,
            nvml: None,
            nvml_failed_for: 0,
            rates: RateTracker::new(),
            names: pci::Names::default(),
            pmus: HashMap::new(),
        }
    }
}

impl Collector for GpuCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(5),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = self.env.fs.clone();
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Gpu))
            .complete(Scope::Edges(EdgeKind::UsesGpu));
        let mut degraded = Vec::new();
        let mut found = 0;
        let mut nvidia_pci = Vec::new();

        self.rates.begin();
        let clients = Subscriptions::get(&self.env.subscriptions.gpu_clients);
        if matches!(self.nvml, Some(Err(_))) {
            self.nvml_failed_for += 1;
            if self.nvml_failed_for >= NVML_RETRY_SAMPLES {
                self.nvml = None;
            }
        }
        let nvml = self.nvml.get_or_insert_with(|| self.env.nvidia.open());
        if nvml.is_ok() {
            self.nvml_failed_for = 0;
        }
        // Why NVML could not report every GPU; explains procfs-only GPUs.
        let mut nvml_problem = None;
        if let Ok(session) = nvml {
            match session.sample(clients) {
                Ok(sample) => {
                    if !sample.problems.is_empty() {
                        nvml_problem = Some(sample.problems.join("; "));
                    }
                    for d in &sample.devices {
                        found += 1;
                        nvidia_pci.push(d.info.pci.clone());
                        if let Some(e) = &d.error {
                            degraded.push(format!("nvml {}: {e}", d.info.pci));
                        }
                        let id = gpu_id(&d.info.pci);
                        let mut n = nvidia_node(d, &sample.system);
                        for (key, kib) in [
                            ("nvlink_tx_bytes_per_second", d.nvlink_tx_kib_total),
                            ("nvlink_rx_bytes_per_second", d.nvlink_rx_kib_total),
                        ] {
                            if let Some(kib) = kib {
                                n.push_metric(
                                    key,
                                    self.rates.scaled(
                                        (d.info.pci.clone(), key.into()),
                                        kib,
                                        ctx.now,
                                        CounterWidth::Bits64,
                                        1024.0,
                                    ),
                                );
                            }
                        }
                        patch.node(n);
                        for p in &d.processes {
                            let Some(ident) = identity_of(fs.as_ref(), p.pid) else {
                                continue;
                            };
                            let o = |v: Option<f64>| {
                                v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::f64)
                            };
                            patch.edge(
                                EdgeUpdate::new(
                                    EdgeKind::UsesGpu,
                                    ident.entity_id(),
                                    id.clone(),
                                    Evidence::KernelConfirmed,
                                )
                                .metric("gpu_usage_percent", o(p.sm_usage_percent))
                                .metric(
                                    "gpu_memory_bytes",
                                    p.used_memory_bytes.map_or(
                                        Metric::unavailable(Unavailable::Unsupported),
                                        Metric::u64,
                                    ),
                                ),
                            );
                        }
                    }
                }
                Err(e) => nvml_problem = Some(e),
            }
        }

        // NVIDIA GPUs NVML did not report (library missing, no access to
        // the device nodes, driver mismatch) stay visible from the driver's
        // procfs, with the reason; nvidia-drm, and so a DRM card, is often
        // not loaded on compute nodes.
        let nvml_error = match &self.nvml {
            Some(Err(e)) => Some(e.clone()),
            _ => nvml_problem.clone(),
        };
        let mut procfs_only = Vec::new();
        let mut denied = Vec::new();
        for pci in fs.read_dir("/proc/driver/nvidia/gpus").unwrap_or_default() {
            if nvidia_pci.contains(&pci) {
                continue;
            }
            let Ok(info) = fs.read_string(
                &format!("/proc/driver/nvidia/gpus/{pci}/information"),
                SMALL,
            ) else {
                continue;
            };
            patch.node(nvidia_procfs_node(&pci, &info));
            if let Some(minor) = procfs_minor(&info)
                && let Err(e) = self.env.nvidia.device_access(minor)
            {
                denied.push(e);
            }
            procfs_only.push(pci.clone());
            nvidia_pci.push(pci);
            found += 1;
        }
        if !procfs_only.is_empty() {
            let total = nvidia_pci.len();
            let reason = if denied.is_empty() {
                nvml_error.unwrap_or_else(|| "NVML did not list every GPU".into())
            } else {
                format!(
                    "this process may open {} of {total} NVIDIA GPUs ({}){}",
                    total - denied.len(),
                    denied.join(", "),
                    crate::cluster::slurm_step(fs.as_ref(), self.env.self_pid).map_or_else(
                        || "; the device cgroup or container does not grant the others".into(),
                        |(job, step)| format!(
                            "; Slurm job {job} step {step} was granted fewer GPUs: \
                             run rtop in a step with --gres=gpu:{total}"
                        ),
                    )
                )
            };
            degraded.push(format!(
                "{reason}; NVIDIA GPU {} known only from /proc/driver/nvidia, without telemetry",
                procfs_only.join(", "),
            ));
        } else if let Some(p) = nvml_problem {
            degraded.push(format!("nvml: {p}"));
        }

        let devices = self.sysfs_devices(ctx, &nvidia_pci);
        if let Some(Err(e)) = &self.nvml
            && devices.values().any(|d| d.vendor_id == "0x10de")
        {
            degraded.push(format!("NVIDIA GPU present but NVML is not available: {e}"));
        }
        found += devices.len();
        let scan = (clients && !devices.is_empty())
            .then(|| fdinfo::scan(fs.as_ref(), &mut self.rates, ctx.now, &nvidia_pci));
        for (pci, mut d) in devices {
            match &scan {
                Some(s) => s.device(&mut d.node, &pci, &d.engines),
                None => fdinfo::not_collected(&mut d.node, &d.engines),
            }
            patch.node(d.node);
        }
        if let Some(s) = &scan {
            s.edges(&mut patch);
        }
        self.rates.sweep();
        if found == 0 {
            return Err(CollectorError::new(
                Unavailable::Unsupported,
                "no supported GPU or accelerator found",
            ));
        }
        let degraded = (!degraded.is_empty()).then(|| degraded.join("; "));
        Ok(Sample { patch, degraded })
    }
}

/// A device found in sysfs, before its clients are added.
struct Found {
    node: NodeUpdate,
    vendor_id: String,
    /// Engine classes it is known to have, with their engine counts.
    engines: Vec<(&'static str, u64)>,
}

impl GpuCollector {
    /// Every DRM card, accel device and PCI accelerator not in `skip`.
    fn sysfs_devices(&mut self, ctx: &SampleContext, skip: &[String]) -> BTreeMap<String, Found> {
        let fs = self.env.fs.clone();
        let fs = fs.as_ref();
        let domains = crate::rapl::domains(fs);
        let numbered = |dir: &str, prefix: &str| {
            let mut v = fs.read_dir(dir).unwrap_or_default();
            v.retain(|c| {
                c.strip_prefix(prefix)
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            });
            v.sort_by_key(|c| (c.len(), c.clone()));
            v
        };
        // (sysfs directory of the PCI function, class interface, its entry)
        let mut candidates = Vec::new();
        for (class_dir, prefix, interface) in [
            ("/sys/class/drm", "card", "drm"),
            ("/sys/class/accel", "accel", "accel"),
        ] {
            for entry in numbered(class_dir, prefix) {
                let dir = format!("{class_dir}/{entry}/device");
                if let Ok(link) = fs.read_link(&dir) {
                    let pci = link.rsplit('/').next().unwrap_or(&entry).to_owned();
                    candidates.push((pci, dir, interface, entry));
                }
            }
        }
        let mut bus = fs.read_dir("/sys/bus/pci/devices").unwrap_or_default();
        bus.sort();
        for pci in bus {
            let dir = format!("/sys/bus/pci/devices/{pci}");
            if fs
                .read_attr(&format!("{dir}/class"))
                .is_ok_and(|c| pci::accelerator_class(&c))
            {
                candidates.push((pci, dir, "pci", String::new()));
            }
        }
        let mut out = BTreeMap::new();
        for (pci, dir, interface, entry) in candidates {
            if skip.contains(&pci) || out.contains_key(&pci) {
                continue;
            }
            let d = pci::Device::read(fs, dir, pci.clone());
            let processing = fs
                .read_attr(&format!("{}/class", d.dir))
                .is_ok_and(|c| c.starts_with("0x12"));
            let class = match (d.driver.as_str(), interface) {
                ("intel_vpu" | "amdxdna", _) => "npu",
                (_, "drm") => "gpu",
                (_, "pci") if !processing => "gpu",
                _ => "accelerator",
            };
            let mut node = pci::node(
                fs,
                &d,
                class,
                interface,
                &mut self.names,
                &mut self.rates,
                ctx.now,
            );
            let mut engines = Vec::new();
            drm::sample(fs, &mut node, &pci, &d.dir, &mut self.rates, ctx.now);
            match d.driver.as_str() {
                "i915" if interface == "drm" => {
                    let i = intel::sample(
                        fs,
                        &mut node,
                        &d,
                        &entry,
                        &domains,
                        &mut self.rates,
                        ctx.now,
                    );
                    engines = i.classes;
                    let source = self.env.pmu.as_ref();
                    self.pmus
                        .entry(pci.clone())
                        .or_insert_with(|| pmu::Pmu::open(fs, source, &pci, d.integrated()))
                        .sample(&mut node, &pci, &mut self.rates, ctx.now);
                }
                "intel_vpu" => {
                    npu::sample(fs, &mut node, &d, &domains, &mut self.rates, ctx.now);
                }
                _ => {}
            }
            if interface == "drm" {
                node.push_attr("card", entry);
            } else if interface == "accel" {
                node.push_attr("accel_device", entry);
            }
            if !node.metrics.iter().any(|(k, _)| *k == "gpu_usage_percent") {
                let reason = if d.driver.is_empty() || d.vendor_id == "0x10de" {
                    Unavailable::Unsupported
                } else {
                    Unavailable::NotMeasurable
                };
                node.push_metric("gpu_usage_percent", Metric::unavailable(reason));
            }
            out.insert(
                pci,
                Found {
                    node,
                    vendor_id: d.vendor_id,
                    engines,
                },
            );
        }
        // Counters of devices that went away.
        self.pmus.retain(|pci, _| out.contains_key(pci));
        out
    }
}

fn identity_of(fs: &dyn KernelFs, p: u32) -> Option<ProcessIdentity> {
    let mut buf = Vec::new();
    fs.read(&format!("/proc/{p}/stat"), &mut buf, SMALL).ok()?;
    pid::stat(&buf).map(|s| ProcessIdentity {
        pid: p,
        start_time_ticks: s.starttime,
    })
}
