// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! History graphs of one accelerator.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use rtop_core::Node;

use super::super::Ctx;
use crate::fmt::{self, Fmt};
use crate::theme;
use crate::widgets::{self, Fill};

/// Labelled history graphs stacked in `area`.
pub(super) fn draw_graphs(
    f: &mut Frame,
    area: Rect,
    graphs: Vec<(String, Vec<Option<f64>>, f64, Fill)>,
) {
    let each = (area.height / graphs.len().max(1) as u16).max(2);
    for (i, (label, series, max, fill)) in graphs.into_iter().enumerate() {
        let y = area.y + i as u16 * each;
        if y + 1 >= area.y + area.height {
            break;
        }
        f.render_widget(
            Paragraph::new(Span::styled(label, theme::dim())),
            Rect {
                y,
                height: 1,
                ..area
            },
        );
        let max = if max > 0.0 {
            max
        } else {
            series.iter().flatten().fold(1.0f64, |a, b| a.max(*b))
        };
        let h = each.saturating_sub(1).min(area.y + area.height - y - 1);
        widgets::graph(
            f.buffer_mut(),
            Rect {
                y: y + 1,
                height: h,
                ..area
            },
            &series,
            max,
            fill,
        );
    }
}

/// `(label, series, full scale, fill)` of one graph; a scale of 0 follows
/// the series.
pub(super) type Graph = (String, Vec<Option<f64>>, f64, Fill);

/// The history of whatever `n` measures, most important first.
pub(super) fn graphs(c: &Ctx<'_>, n: &Node) -> Vec<Graph> {
    let now = |k: &str, f: Fmt| n.f64(k).map_or_else(String::new, |v| fmt::value(v, f));
    let mut g = vec![(
        format!("utilisation {}", now("gpu_usage_percent", Fmt::Percent)),
        c.series(&n.id, "gpu_usage_percent"),
        100.0,
        Fill::Lanes,
    )];
    if let Some(total) = n.f64("vram_total_bytes").filter(|t| *t > 0.0) {
        let used = c
            .series(&n.id, "vram_used_bytes")
            .into_iter()
            .map(|v| v.map(|v| 100.0 * v / total))
            .collect();
        g.push((
            format!("memory used {}", now("vram_used_bytes", Fmt::Bytes)),
            used,
            100.0,
            Fill::Lanes,
        ));
    }
    let max_power = n
        .f64("power_limit_w")
        .or_else(|| n.f64("power_limit_max_w"))
        .unwrap_or(0.0);
    // (label, metric, format, full scale)
    let more = [
        ("memory in use", "memory_used_bytes", Fmt::Bytes, 0.0),
        ("buffers", "client_memory_resident_bytes", Fmt::Bytes, 0.0),
        ("power", "power_w", Fmt::Watts, max_power),
        ("package power", "package_power_w", Fmt::Watts, 0.0),
        (
            "clock",
            "frequency_mhz",
            Fmt::Mhz,
            n.f64("frequency_max_mhz").unwrap_or(0.0),
        ),
        ("render", "render_usage_percent", Fmt::Percent, 100.0),
        ("compute", "compute_usage_percent", Fmt::Percent, 100.0),
        ("video", "video_usage_percent", Fmt::Percent, 100.0),
        (
            "video enhance",
            "video_enhance_usage_percent",
            Fmt::Percent,
            100.0,
        ),
        ("copy", "copy_usage_percent", Fmt::Percent, 100.0),
        ("gfx", "gfx_usage_percent", Fmt::Percent, 100.0),
    ];
    for (label, key, format, max) in more {
        if n.f64(key).is_none() {
            continue;
        }
        g.push((
            format!("{label} {}", now(key, format)),
            c.series(&n.id, key),
            max,
            Fill::Solid(theme::MAGENTA),
        ));
    }
    g
}
