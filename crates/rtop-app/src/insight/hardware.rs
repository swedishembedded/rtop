// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What the hardware's own reports say needs attention.

use rtop_core::{EntityId, EntityKind, EventCategory, Severity, SystemGraph};

use super::{Insight, push};

pub(super) fn insights(g: &SystemGraph, out: &mut Vec<Insight>) {
    memory_modules(g, out);
    cooling(g, out);
    pci_lanes(g, out);
    hardware_errors(g, out);
    rdma(g, out);
}

/// Modules that lost data, or whose corrected errors predict a failure.
fn memory_modules(g: &SystemGraph, out: &mut Vec<Insight>) {
    for m in g.nodes_of(EntityKind::MemoryModule) {
        let at = |k| m.f64(k).filter(|v| *v > 0.0);
        if let Some(n) = at("memory_uncorrected_errors_total") {
            let text = format!(
                "memory module {} lost data: {n:.0} errors ECC could not correct",
                m.label()
            );
            push(out, Severity::Critical, text, Some(m.id.clone()));
        } else if let Some(n) = at("memory_corrected_errors_total") {
            let text = format!(
                "memory module {} had {n:.0} corrected errors; a growing count predicts a failing module",
                m.label()
            );
            push(out, Severity::Warning, text, Some(m.id.clone()));
        }
    }
}

/// A cooling device above 0 is throttling what it cools, named by what it
/// is observed on when the kernel says (a PCIe link), else by its type.
fn cooling(g: &SystemGraph, out: &mut Vec<Insight>) {
    for c in g
        .nodes_of(EntityKind::Sensor)
        .filter(|s| s.text("sensor_kind") == Some("cooling"))
    {
        let (Some(v), Some(max)) = (c.f64("value"), c.f64("max_cooling_state")) else {
            continue;
        };
        if v <= 0.0 {
            continue;
        }
        let what = g
            .outgoing(&c.id)
            .find(|e| e.key.kind == rtop_core::EdgeKind::ObservedOn)
            .map(|e| format!("PCI function {}", e.key.target.key()));
        let text = match what {
            Some(w) => {
                format!("{w} is thermally throttled: its cooling device is at {v:.0} of {max:.0}")
            }
            None => format!(
                "{} throttles at {v:.0} of {max:.0} to stay within its thermal limits",
                c.label()
            ),
        };
        push(out, Severity::Info, text, Some(c.id.clone()));
    }
}

/// Lanes do not change with load, unlike link speed (which drops at idle
/// to save power): a link with fewer lanes than both ends support is a
/// slot or riser limit, or a link that trained down.
fn pci_lanes(g: &SystemGraph, out: &mut Vec<Insight>) {
    for d in g.nodes_of(EntityKind::PciDevice) {
        if let (Some(w), Some(max)) = (d.f64("link_width"), d.f64("max_link_width"))
            && w > 0.0
            && w < max
        {
            let share = match w / max {
                f if (f - 0.5).abs() < 1e-9 => "half".to_owned(),
                f => format!("{:.0}% of", f * 100.0),
            };
            let text = format!(
                "{} {} links with {w:.0} of its {max:.0} PCIe lanes, {share} its bandwidth",
                d.text("kind").unwrap_or("PCI function"),
                d.label()
            );
            push(out, Severity::Info, text, Some(d.id.clone()));
        }
    }
}

/// Hardware errors the kernel reported, leading to what the latest names.
fn hardware_errors(g: &SystemGraph, out: &mut Vec<Insight>) {
    let Some(n) = g
        .node(&EntityId::host())
        .and_then(|h| h.f64("hardware_errors_total"))
        .filter(|n| *n > 0.0)
    else {
        return;
    };
    let reports = || g.events().filter(|e| e.category == EventCategory::Hardware);
    let latest = reports()
        .filter_map(|e| e.subjects.first())
        .next_back()
        .cloned();
    // Critical once any report may have lost data; corrected ones warn.
    let lost = reports().any(|e| e.severity == Severity::Critical);
    let errors = match (n == 1.0, lost) {
        (true, true) => "error",
        (false, true) => "errors",
        (true, false) => "error, corrected",
        (false, false) => "errors, all corrected",
    };
    let text = match &latest {
        Some(id) => format!(
            "the kernel reported {n:.0} hardware {errors}; the latest concerns {}",
            hardware_name(id)
        ),
        None => format!("the kernel reported {n:.0} hardware {errors}"),
    };
    let severity = if lost {
        Severity::Critical
    } else {
        Severity::Warning
    };
    push(out, severity, text, latest);
}

/// How a piece of hardware a report names is called.
fn hardware_name(id: &EntityId) -> String {
    let what = match id.kind() {
        Some(EntityKind::PciDevice) => "PCI function",
        Some(EntityKind::MemoryController) => "memory controller",
        Some(EntityKind::LogicalCpu) => "CPU",
        _ => return id.to_string(),
    };
    format!("{what} {}", id.key())
}

/// RDMA ports whose link is up but which do not carry traffic, or whose
/// link went down after errors.
fn rdma(g: &SystemGraph, out: &mut Vec<Insight>) {
    for p in g.nodes_of(EntityKind::RdmaPort) {
        let state = p.text("state").unwrap_or("ACTIVE");
        if state != "ACTIVE" && p.text("physical_state") == Some("LinkUp") {
            let text = format!(
                "RDMA port {} has its link up but is {state}, not active (on InfiniBand: no subnet manager has configured it)",
                p.label()
            );
            push(out, Severity::Warning, text, Some(p.id.clone()));
        }
        if let Some(n) = p.f64("rdma_link_downed_total").filter(|n| *n > 0.0) {
            let text = format!(
                "RDMA port {} lost its link {n:.0} times after errors it could not recover from",
                p.label()
            );
            push(out, Severity::Warning, text, Some(p.id.clone()));
        }
    }
}
