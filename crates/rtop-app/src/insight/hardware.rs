// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What the hardware's own reports say needs attention.

use rtop_core::{EntityKind, Severity, SystemGraph};

use super::{Insight, push};

pub(super) fn insights(g: &SystemGraph, out: &mut Vec<Insight>) {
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
    // A cooling device above 0 is throttling what it cools, named by what it
    // is observed on when the kernel says (a PCIe link), else by its type.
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

    // Lanes do not change with load, unlike link speed (which drops at idle
    // to save power): a link with fewer lanes than both ends support is a
    // slot or riser limit, or a link that trained down.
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
