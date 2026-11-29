// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Per-process accounting from DRM `fdinfo`.

use std::collections::{BTreeMap, HashMap};

use rtop_core::counter::CounterWidth;
use rtop_core::{EdgeKind, EdgeUpdate, Evidence, Metric, ProcessIdentity, Unavailable};
use rtop_linux::fs::KernelFsExt;

use super::{GpuCollector, gpu_id, identity_of};
use crate::{SMALL, SampleContext};

/// Parsed DRM fdinfo of one client.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DrmClient {
    pub pdev: String,
    pub client_id: u64,
    pub driver: String,
    /// Busy time per engine in nanoseconds.
    pub engines: BTreeMap<String, u64>,
    /// Resident memory per region in bytes.
    pub memory: BTreeMap<String, u64>,
}

/// Parses `/proc/PID/fdinfo/N` for a DRM file (Documentation/gpu/drm-usage-stats.rst).
pub fn drm_fdinfo(text: &str) -> Option<DrmClient> {
    let mut c = DrmClient::default();
    let mut have_id = false;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        if k == "drm-client-id" {
            c.client_id = v.parse().ok()?;
            have_id = true;
        } else if k == "drm-pdev" {
            c.pdev = v.to_owned();
        } else if k == "drm-driver" {
            c.driver = v.to_owned();
        } else if let Some(engine) = k.strip_prefix("drm-engine-") {
            if engine.starts_with("capacity-") {
                continue;
            }
            if let Some(ns) = v.strip_suffix(" ns").and_then(|n| n.trim().parse().ok()) {
                c.engines.insert(engine.to_owned(), ns);
            }
        } else if let Some(region) = k
            .strip_prefix("drm-resident-")
            .or_else(|| k.strip_prefix("drm-memory-"))
        {
            let mut it = v.split_whitespace();
            let n: u64 = it.next().and_then(|n| n.parse().ok())?;
            let mult = match it.next() {
                Some("KiB") => 1024,
                Some("MiB") => 1 << 20,
                Some("GiB") => 1 << 30,
                _ => 1,
            };
            c.memory.insert(region.to_owned(), n.saturating_mul(mult));
        }
    }
    (have_id && !c.pdev.is_empty()).then_some(c)
}

impl GpuCollector {
    pub(super) fn drm_clients(
        &mut self,
        patch: &mut rtop_core::GraphPatch,
        ctx: &SampleContext,
        skip_pci: &[String],
    ) {
        let fs = self.env.fs.clone();
        let Ok(procs) = fs.read_dir("/proc") else {
            return;
        };
        // (pid identity, pdev) -> (per-engine max busy %, memory bytes)
        let mut usage: HashMap<(ProcessIdentity, String), (Option<f64>, u64)> = HashMap::new();
        let mut seen_clients = std::collections::HashSet::new();
        for name in procs
            .iter()
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        {
            let Ok(p) = name.parse::<u32>() else { continue };
            let Ok(fds) = fs.read_dir(&format!("/proc/{name}/fd")) else {
                continue;
            };
            let mut ident = None;
            for fd in fds {
                let Ok(link) = fs.read_link(&format!("/proc/{name}/fd/{fd}")) else {
                    continue;
                };
                if !link.starts_with("/dev/dri/") {
                    continue;
                }
                let Ok(info) = fs.read_string(&format!("/proc/{name}/fdinfo/{fd}"), SMALL) else {
                    continue;
                };
                let Some(c) = drm_fdinfo(&info) else { continue };
                if skip_pci.contains(&c.pdev) || !seen_clients.insert((c.pdev.clone(), c.client_id))
                {
                    continue;
                }
                let Some(id) = ident.or_else(|| identity_of(fs.as_ref(), p)) else {
                    break;
                };
                ident = Some(id);
                let mut busy: Option<f64> = None;
                for (engine, ns) in &c.engines {
                    let key = (format!("{}:{}:{}", p, c.pdev, c.client_id), engine.clone());
                    if let Ok(r) = self.rates.observe(key, *ns, ctx.now, CounterWidth::Bits64) {
                        let pct = (r / 1e7).min(100.0);
                        busy = Some(busy.map_or(pct, |b: f64| b.max(pct)));
                    }
                }
                let e = usage.entry((id, c.pdev.clone())).or_default();
                e.0 = match (e.0, busy) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                e.1 = e.1.saturating_add(c.memory.values().sum());
            }
        }
        for ((p, pdev), (busy, mem)) in usage {
            patch.edge(
                EdgeUpdate::new(
                    EdgeKind::UsesGpu,
                    p.entity_id(),
                    gpu_id(&pdev),
                    Evidence::KernelConfirmed,
                )
                .metric(
                    "gpu_usage_percent",
                    busy.map_or(Metric::unavailable(Unavailable::Pending), Metric::f64),
                )
                .metric("gpu_memory_bytes", Metric::u64(mem)),
            );
        }
    }
}
