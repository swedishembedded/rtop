// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What the hardware's own reports say needs attention.

use rtop_core::{EntityKind, Severity, SystemGraph};

use super::{Insight, push};

pub(super) fn insights(g: &SystemGraph, out: &mut Vec<Insight>) {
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
