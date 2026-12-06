// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for catching failing memory
// before it corrupts data for its clients. If your team needs expertise in
// hardware error reporting (RAS) then you can procure our services by
// sending an email to info@swedishembedded.com.

//! Memory errors as the memory controllers count them (EDAC).
//!
//! Each controller `contains` its memory modules; both carry the errors
//! corrected (ECC fixed them; a growing count predicts a failing module)
//! and uncorrected (data was lost) since boot or the last reset. Only what
//! EDAC exposes is read: counters are never reset.

use std::time::Duration;

use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate, Scope,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use crate::sensors::sorted_dir;
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("edac");
const MC: &str = "/sys/devices/system/edac/mc";
const MIB: u64 = 1 << 20;

#[derive(Debug)]
pub struct EdacCollector {
    env: Env,
}

impl EdacCollector {
    pub fn new(env: Env) -> Self {
        EdacCollector { env }
    }
}

/// Error counts and size of the EDAC object at `dir`, whose counter files
/// are `<prefix>ce_count`, `<prefix>ue_count`.
fn counts(fs: &dyn KernelFs, n: &mut NodeUpdate, dir: &str, prefix: &str, size_mb: Option<&str>) {
    for (key, file) in [
        ("memory_corrected_errors_total", "ce_count"),
        ("memory_uncorrected_errors_total", "ue_count"),
    ] {
        if let Ok(v) = fs.read_u64(&format!("{dir}/{prefix}{file}")) {
            n.push_metric(key, Metric::u64(v));
        }
    }
    if let Some(size) = size_mb.and_then(|f| fs.read_u64(&format!("{dir}/{f}")).ok()) {
        n.push_metric("memory_size_bytes", Metric::u64(size * MIB));
    }
}

impl Collector for EdacCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(30),
            timeout: Duration::from_secs(5),
            isolation: Isolation::Expensive,
            essential: false,
            nice: 10,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = self.env.fs.as_ref();
        fs.read_dir(MC)
            .map_err(|e| CollectorError::from_kernel(MC, &e))?;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::MemoryController))
            .complete(Scope::Nodes(EntityKind::MemoryModule))
            .complete(Scope::Edges(EdgeKind::Contains));
        for mc in sorted_dir(fs, MC)
            .into_iter()
            .filter(|m| m.starts_with("mc"))
        {
            let dir = format!("{MC}/{mc}");
            let id = EntityId::new(EntityKind::MemoryController, &mc);
            let name = fs
                .read_attr(&format!("{dir}/mc_name"))
                .unwrap_or_else(|_| mc.clone());
            let mut n = NodeUpdate::new(EntityKind::MemoryController, id.clone())
                .authoritative()
                .text("name", &name);
            counts(fs, &mut n, &dir, "", Some("size_mb"));
            patch.node(n);
            for dimm in sorted_dir(fs, &dir)
                .into_iter()
                .filter(|d| d.starts_with("dimm") || d.starts_with("rank"))
            {
                let ddir = format!("{dir}/{dimm}");
                let attr = |f: &str| fs.read_attr(&format!("{ddir}/{f}")).ok();
                let module = EntityId::new(EntityKind::MemoryModule, format_args!("{mc}/{dimm}"));
                let label = attr("dimm_label").unwrap_or_else(|| format!("{mc} {dimm}"));
                let mut m = NodeUpdate::new(EntityKind::MemoryModule, module.clone())
                    .authoritative()
                    .text("name", &label);
                for (key, file) in [
                    ("location", "dimm_location"),
                    ("memory_type", "dimm_mem_type"),
                    ("ecc", "dimm_edac_mode"),
                ] {
                    if let Some(v) = attr(file) {
                        m.push_text(key, v.trim());
                    }
                }
                counts(fs, &mut m, &ddir, "dimm_", Some("size"));
                patch.node(m);
                patch.edge(EdgeUpdate::new(
                    EdgeKind::Contains,
                    id.clone(),
                    module,
                    Evidence::KernelConfirmed,
                ));
            }
        }
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Arc;

    #[test]
    fn controllers_contain_their_modules_and_count_their_errors() {
        let fs = MemoryKernelFs::new();
        let mc = format!("{MC}/mc0");
        for (f, v) in [
            ("mc_name", "Demo MC#0"),
            ("ce_count", "5"),
            ("ue_count", "0"),
            ("size_mb", "16384"),
        ] {
            fs.file(&format!("{mc}/{f}"), format!("{v}\n"));
        }
        for (f, v) in [
            ("dimm_label", "MC#0_DIMM#0"),
            ("dimm_location", "channel 0 slot 0 "),
            ("dimm_mem_type", "DDR5"),
            ("dimm_edac_mode", "SECDED"),
            ("size", "8192"),
            ("dimm_ce_count", "5"),
            ("dimm_ue_count", "0"),
        ] {
            fs.file(&format!("{mc}/dimm0/{f}"), format!("{v}\n"));
        }
        fs.dir(&format!("{mc}/power"));
        let mut c = EdacCollector::new(Env::simulated(Arc::new(fs), Arc::default()));
        let s = c
            .sample(&SampleContext {
                now: Timestamp::ZERO,
                sequence: 1,
            })
            .unwrap();
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        let ctl = g
            .node(&EntityId::new(EntityKind::MemoryController, "mc0"))
            .unwrap();
        assert_eq!(
            (
                ctl.text("name"),
                ctl.f64("memory_corrected_errors_total"),
                ctl.f64("memory_size_bytes")
            ),
            (Some("Demo MC#0"), Some(5.0), Some(16384.0 * MIB as f64))
        );
        let dimm = g
            .node(&EntityId::new(EntityKind::MemoryModule, "mc0/dimm0"))
            .unwrap();
        assert_eq!(
            (
                dimm.text("name"),
                dimm.text("location"),
                dimm.text("ecc"),
                dimm.f64("memory_uncorrected_errors_total")
            ),
            (
                Some("MC#0_DIMM#0"),
                Some("channel 0 slot 0"),
                Some("SECDED"),
                Some(0.0)
            )
        );
        assert_eq!(g.edges_of(EdgeKind::Contains).count(), 1);
        let none = EdacCollector::new(Env::simulated(
            Arc::new(MemoryKernelFs::new()),
            Arc::default(),
        ))
        .sample(&SampleContext {
            now: Timestamp::ZERO,
            sequence: 1,
        });
        assert!(none.is_err(), "no EDAC: the collector says so");
    }
}
