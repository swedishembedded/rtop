// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The agent wire format: one bounded JSON line per node report, carrying
//! only [`CARRIED_ATTRS`] and registered metrics.

use std::io::Write;

use rtop_core::{Attr, EntityKind, Metric, SystemGraph, Unavailable};
use serde_json::{Map, Value, json};

/// Longest accepted agent line.
pub const MAX_LINE_BYTES: usize = 4 << 20;
/// Wire format version of agent lines.
pub const PROTOCOL: u64 = 1;
/// Attributes carried from agents (metrics are carried when registered).
pub const CARRIED_ATTRS: &[&str] = &[
    "name",
    "vendor",
    "driver",
    "provider",
    "pci_address",
    "index",
    "uuid",
    "serial",
    "vbios_version",
    "board_part_number",
    "compute_capability",
    "driver_version",
    "cuda_driver_version",
    "nvml_version",
    "gsp_firmware_version",
    "inforom_version",
    "pci_device_id",
    "pci_subsystem_id",
    "architecture",
    "brand",
    "board_id",
    "numa_node",
    "performance_state",
    "clock_event_reasons",
    "persistence_mode",
    "mig_mode",
    "ecc_mode",
    "compute_mode",
    "remapping_pending",
    "remapping_failed",
    "c2c_active",
    "card",
    "accel_device",
    "class",
    "engines",
    "engine_capabilities",
    "scheduler_mode",
    "client_scope",
    "pmu",
    "pci_class",
    "pci_revision",
    "irq",
    "local_cpus",
    "power_state",
    "runtime_status",
    "runtime_control",
    "iommu_group",
    "pcie_link_speed",
    "pcie_link_speed_max",
    "cpu_model",
    "kernel",
    "hostname",
];

/// Entity kinds an agent reports.
const REPORTED: [EntityKind; 2] = [EntityKind::Host, EntityKind::Gpu];

fn attr_json(a: &Attr) -> Value {
    match a {
        Attr::Text(s) => Value::String(s.clone()),
        Attr::Int(v) => json!(v),
        Attr::UInt(v) => json!(v),
        Attr::Bool(v) => json!(v),
    }
}

fn metric_json(m: &Metric) -> Value {
    match m {
        Metric::Valid(rtop_core::Value::U64(v)) => json!(v),
        Metric::Valid(rtop_core::Value::I64(v)) => json!(v),
        Metric::Unavailable(u) => json!({ "na": u.as_str() }),
        m => m.as_f64().map_or(Value::Null, |v| json!(v)),
    }
}

/// One agent line: the host and GPU entities of `g`.
pub fn encode_report(g: &SystemGraph, host: &str) -> String {
    let mut nodes = Vec::new();
    for kind in REPORTED {
        for n in g.nodes_of(kind) {
            let attrs: Map<String, Value> = n
                .attrs
                .iter()
                .filter(|(k, _)| CARRIED_ATTRS.contains(k))
                .map(|(k, a)| ((*k).to_owned(), attr_json(&a.value)))
                .collect();
            let metrics: Map<String, Value> = n
                .metrics
                .iter()
                .map(|(k, e)| ((*k).to_owned(), metric_json(&e.metric)))
                .collect();
            nodes.push(json!({
                "kind": kind.as_str(),
                "key": n.id.key(),
                "attrs": attrs,
                "metrics": metrics,
            }));
        }
    }
    json!({ "v": PROTOCOL, "host": host, "nodes": nodes }).to_string()
}

/// An entity reported by an agent, with keys resolved to the registry.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteNode {
    pub kind: EntityKind,
    pub key: String,
    pub attrs: Vec<(&'static str, Attr)>,
    pub metrics: Vec<(&'static str, Metric)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub host: String,
    pub nodes: Vec<RemoteNode>,
}

fn static_attr(k: &str) -> Option<&'static str> {
    CARRIED_ATTRS.iter().copied().find(|a| *a == k)
}

fn static_metric(k: &str) -> Option<&'static str> {
    crate::metrics::describe(k).map(|s| s.key)
}

/// Parses an agent line; unknown keys are dropped, a different protocol
/// version is an error.
pub fn decode_report(line: &str) -> Result<Report, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("bad agent line: {e}"))?;
    if v["v"].as_u64() != Some(PROTOCOL) {
        return Err(format!(
            "agent speaks protocol {}, this rtop {PROTOCOL}: use the same rtop build",
            v["v"]
        ));
    }
    let host = v["host"].as_str().unwrap_or_default().to_owned();
    let mut nodes = Vec::new();
    for n in v["nodes"].as_array().into_iter().flatten() {
        let Some(kind) = n["kind"].as_str().and_then(EntityKind::parse) else {
            continue;
        };
        if !REPORTED.contains(&kind) {
            continue;
        }
        let key = n["key"].as_str().unwrap_or_default().to_owned();
        let attrs = n["attrs"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| {
                let a = match v {
                    Value::String(s) => Attr::Text(rtop_core::text::sanitize(s).into_owned()),
                    Value::Bool(b) => Attr::Bool(*b),
                    Value::Number(x) => match (x.as_u64(), x.as_i64()) {
                        (Some(u), _) => Attr::UInt(u),
                        (None, Some(i)) => Attr::Int(i),
                        _ => return None,
                    },
                    _ => return None,
                };
                Some((static_attr(k)?, a))
            })
            .collect();
        let metrics = n["metrics"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| {
                let m = match v {
                    Value::Number(x) => match (x.as_u64(), x.as_i64(), x.as_f64()) {
                        (Some(u), _, _) => Metric::u64(u),
                        (None, Some(i), _) => Metric::i64(i),
                        (_, _, Some(f)) => Metric::f64(f),
                        _ => return None,
                    },
                    Value::Object(o) => Metric::unavailable(
                        o.get("na")
                            .and_then(Value::as_str)
                            .and_then(Unavailable::parse)
                            .unwrap_or(Unavailable::InvalidData),
                    ),
                    _ => Metric::unavailable(Unavailable::InvalidData),
                };
                Some((static_metric(k)?, m))
            })
            .collect();
        nodes.push(RemoteNode {
            kind,
            key,
            attrs,
            metrics,
        });
    }
    Ok(Report { host, nodes })
}

/// Writes agent lines for `graph` snapshots until the reader goes away.
pub fn write_report(out: &mut impl Write, g: &SystemGraph, host: &str) -> std::io::Result<()> {
    out.write_all(encode_report(g, host).as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}
