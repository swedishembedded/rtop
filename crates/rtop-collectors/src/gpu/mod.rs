// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! GPUs and accelerators.
//!
//! Three providers feed one `gpu:<pci address>` entity per device:
//!
//! * DRM sysfs for identity and the driver-specific attributes AMD and Intel
//!   expose (busy percentages, VRAM, frequencies, hwmon power/temperature);
//! * DRM fdinfo for per-process engine time and memory (`uses_gpu` edges),
//!   deduplicated by `drm-client-id` because several descriptors may refer to
//!   one client;
//! * NVML (`rtop_linux::nvml`) for NVIDIA identity, limits, utilisation,
//!   memory, thermals, power, clocks, PCIe, error counters and processes.
//!
//! The DRM client scan walks every process's descriptors, so it runs only
//! when the GPU view asks for clients and a DRM device not covered by NVML
//! exists; NVIDIA processes come from the driver instead.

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

mod fdinfo;
mod nvidia;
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

fn vendor_name(v: &str) -> &'static str {
    match v {
        "0x1002" => "AMD",
        "0x8086" => "Intel",
        "0x10de" => "NVIDIA",
        "0x13b5" => "ARM",
        "0x5143" => "Qualcomm",
        _ => "Unknown",
    }
}

#[derive(Debug)]
pub struct GpuCollector {
    env: Env,
    /// Opened on the first sample (NVML initialisation is slow).
    nvml: Option<Result<Box<dyn NvidiaSession>, String>>,
    /// Samples since NVML last failed to open.
    nvml_failed_for: u32,
    rates: RateTracker<(String, String)>,
}

impl GpuCollector {
    pub fn new(env: Env) -> Self {
        GpuCollector {
            env,
            nvml: None,
            nvml_failed_for: 0,
            rates: RateTracker::new(),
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

        let mut cards = fs.read_dir("/sys/class/drm").unwrap_or_default();
        cards.retain(|c| {
            c.strip_prefix("card")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        cards.sort();
        let mut drm_only = false;
        for card in cards {
            let dev = format!("/sys/class/drm/{card}/device");
            let Ok(link) = fs.read_link(&dev) else {
                continue;
            };
            let pci = link.rsplit('/').next().unwrap_or(&card).to_owned();
            if nvidia_pci.contains(&pci) {
                continue;
            }
            drm_only = true;
            let vendor_id = fs.read_attr(&format!("{dev}/vendor")).unwrap_or_default();
            let vendor = vendor_name(&vendor_id);
            let driver = fs
                .read_link(&format!("{dev}/driver"))
                .ok()
                .and_then(|l| l.rsplit('/').next().map(str::to_owned))
                .unwrap_or_default();
            let device_id = fs.read_attr(&format!("{dev}/device")).unwrap_or_default();
            let name = fs
                .read_attr(&format!("{dev}/product_name"))
                .unwrap_or_else(|_| format!("{vendor} GPU {device_id}"));
            let mut n = NodeUpdate::new(EntityKind::Gpu, gpu_id(&pci))
                .text("name", &name)
                .attr("vendor", vendor)
                .text("driver", &driver)
                .attr("provider", "drm")
                .attr("card", card.clone())
                .attr("pci_address", pci.clone());
            let pct = |f: &str| {
                fs.read_u64(&format!("{dev}/{f}"))
                    .map(|v| Metric::f64(v as f64))
            };
            n.push_metric(
                "gpu_usage_percent",
                pct("gpu_busy_percent").unwrap_or(Metric::unavailable(if vendor == "NVIDIA" {
                    Unavailable::Unsupported
                } else {
                    Unavailable::NotMeasurable
                })),
            );
            if let Ok(m) = pct("mem_busy_percent") {
                n.push_metric("memory_busy_percent", m);
            }
            for (key, f) in [
                ("vram_total_bytes", "mem_info_vram_total"),
                ("vram_used_bytes", "mem_info_vram_used"),
                ("gtt_total_bytes", "mem_info_gtt_total"),
                ("gtt_used_bytes", "mem_info_gtt_used"),
            ] {
                if let Ok(v) = fs.read_u64(&format!("{dev}/{f}")) {
                    n.push_metric(key, Metric::u64(v));
                }
            }
            for (key, f) in [
                ("frequency_mhz", "gt_act_freq_mhz"),
                ("frequency_max_mhz", "gt_max_freq_mhz"),
            ] {
                if let Ok(v) = fs.read_u64(&format!("/sys/class/drm/{card}/{f}")) {
                    n.push_metric(key, Metric::f64(v as f64));
                }
            }
            for hw in fs.read_dir(&format!("{dev}/hwmon")).unwrap_or_default() {
                let base = format!("{dev}/hwmon/{hw}");
                if let Ok(t) = fs.read_i64(&format!("{base}/temp1_input")) {
                    n.push_metric("temperature_celsius", Metric::f64(t as f64 / 1000.0));
                }
                if let Ok(p) = fs
                    .read_u64(&format!("{base}/power1_average"))
                    .or_else(|_| fs.read_u64(&format!("{base}/power1_input")))
                {
                    n.push_metric("power_w", Metric::f64(p as f64 * 1e-6));
                } else if let Ok(e) = fs.read_u64(&format!("{base}/energy1_input")) {
                    n.push_metric(
                        "power_w",
                        self.rates.scaled(
                            (pci.clone(), "energy".into()),
                            e,
                            ctx.now,
                            CounterWidth::Bits64,
                            1e-6,
                        ),
                    );
                }
            }
            if vendor == "NVIDIA"
                && let Some(Err(e)) = &self.nvml
            {
                degraded.push(format!("NVIDIA GPU present but NVML is not available: {e}"));
            }
            patch.node(n);
            found += 1;
        }

        if clients && drm_only {
            self.drm_clients(&mut patch, ctx, &nvidia_pci);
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

fn identity_of(fs: &dyn KernelFs, p: u32) -> Option<ProcessIdentity> {
    let mut buf = Vec::new();
    fs.read(&format!("/proc/{p}/stat"), &mut buf, SMALL).ok()?;
    pid::stat(&buf).map(|s| ProcessIdentity {
        pid: p,
        start_time_ticks: s.starttime,
    })
}
