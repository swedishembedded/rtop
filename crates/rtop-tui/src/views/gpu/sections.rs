// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The detail of one accelerator as titled sections of `label value` rows; a
//! final "Other" section lists whatever no section shows.

use std::collections::HashSet;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use rtop_core::units::format_bytes;
use rtop_core::{Attr, Node, SystemGraph};

use super::super::inspect::{attr_text, fmt_for};
use crate::fmt::{self, Fmt};
use crate::theme;
use crate::widgets::{self, Fill};

/// Width of the gauge bars.
const BAR_W: usize = 10;

/// Label and metric suffix of the clocks of a GT.
const GT_CLOCKS: [(&str, &str); 12] = [
    ("actual", "frequency_mhz"),
    ("requested", "requested_frequency_mhz"),
    ("punit", "punit_frequency_mhz"),
    ("min", "min_frequency_mhz"),
    ("max", "max_frequency_mhz"),
    ("boost", "boost_frequency_mhz"),
    ("RP0", "rp0_frequency_mhz"),
    ("RP1", "rp1_frequency_mhz"),
    ("RPn", "rpn_frequency_mhz"),
    ("mean actual", "average_frequency_mhz"),
    ("mean requested", "average_requested_frequency_mhz"),
    ("held awake", "software_awake_percent"),
];

/// A titled block of `label value` rows.
pub(super) struct Section {
    title: &'static str,
    rows: Vec<(String, Vec<Span<'static>>)>,
}

impl Section {
    fn label_w(&self) -> usize {
        self.rows
            .iter()
            .map(|(l, _)| l.chars().count())
            .max()
            .unwrap_or(0)
    }

    pub fn width(&self) -> u16 {
        let lw = self.label_w();
        let row = self
            .rows
            .iter()
            .map(|(_, v)| lw + 1 + v.iter().map(Span::width).sum::<usize>())
            .max()
            .unwrap_or(0);
        row.max(self.title.chars().count()) as u16
    }

    pub fn height(&self) -> u16 {
        self.rows.len() as u16 + 1
    }

    pub fn lines(&self) -> Vec<Line<'static>> {
        let lw = self.label_w();
        let mut out = vec![Line::from(Span::styled(
            self.title,
            theme::title().add_modifier(Modifier::UNDERLINED),
        ))];
        for (l, v) in &self.rows {
            let mut spans = vec![Span::styled(format!("{l:<lw$} "), theme::dim())];
            spans.extend(v.iter().cloned());
            out.push(Line::from(spans));
        }
        out
    }
}

/// Builds sections from a node, remembering which keys they showed.
struct Detail<'a> {
    g: &'a SystemGraph,
    n: &'a Node,
    shown: HashSet<&'static str>,
    sections: Vec<Section>,
    rows: Vec<(String, Vec<Span<'static>>)>,
}

impl<'a> Detail<'a> {
    fn section(&mut self, title: &'static str) {
        let rows = std::mem::take(&mut self.rows);
        if !rows.is_empty() {
            self.sections.push(Section { title, rows });
        }
    }

    fn row(&mut self, label: &str, value: Vec<Span<'static>>) {
        self.rows.push((label.to_owned(), value));
    }

    fn has(&self, key: &str) -> bool {
        self.n.metric(key).is_some() || self.n.attr(key).is_some()
    }

    /// A metric formatted by its unit, with availability markers.
    fn metric(&mut self, label: &str, key: &'static str) {
        if self.n.metric(key).is_none() {
            return;
        }
        self.shown.insert(key);
        let (v, st) = fmt::metric(self.g, self.n, key, fmt_for(key));
        self.row(label, vec![Span::styled(v, st)]);
    }

    /// A percentage with a short bar coloured by its level.
    fn percent(&mut self, label: &str, key: &'static str) {
        if self.n.metric(key).is_none() {
            return;
        }
        self.shown.insert(key);
        let (v, st) = fmt::metric(self.g, self.n, key, Fmt::Percent);
        let p = self.n.f64(key);
        let mut spans = vec![Span::styled(format!("{v:>6} "), st)];
        spans.extend(gauge(p));
        self.row(label, spans);
    }

    /// `cur / max unit` with a bar of their ratio when both are known.
    fn of(&mut self, label: &str, cur: &'static str, max: &'static str, bar: bool) {
        if self.n.metric(cur).is_none() {
            return;
        }
        self.shown.insert(cur);
        let f = fmt_for(cur);
        let (v, st) = fmt::metric(self.g, self.n, cur, f);
        let mut spans = vec![Span::styled(v, st)];
        if let Some(m) = self.n.f64(max) {
            self.shown.insert(max);
            spans.push(Span::styled(" / ", theme::faint()));
            spans.push(Span::raw(fmt::value(m, f)));
            if bar && let Some(c) = self.n.f64(cur) {
                spans.push(Span::raw("  "));
                spans.extend(gauge((m > 0.0).then(|| 100.0 * c / m)));
            }
        }
        self.row(label, spans);
    }

    fn text(&mut self, label: &str, key: &'static str) {
        let Some(a) = self.n.attr(key) else { return };
        self.shown.insert(key);
        let v = match a {
            Attr::Bool(b) => if *b { "on" } else { "off" }.to_owned(),
            a => attr_text(a),
        };
        self.row(label, vec![Span::raw(v)]);
    }

    /// Every metric ending in `suffix`, with the name before it.
    fn suffixed(&self, suffix: &str) -> Vec<(&'static str, String)> {
        self.n
            .metrics
            .keys()
            .filter_map(|k| Some((*k, k.strip_suffix(suffix)?.to_owned())))
            .collect()
    }

    /// The metric `<prefix>_<suffix>`, if the node has it.
    fn suffix_of(&mut self, label: &str, prefix: &str, suffix: &str) {
        let wanted = format!("{prefix}_{suffix}");
        let key = self.n.metrics.keys().find(|k| **k == wanted).copied();
        if let Some(key) = key {
            self.metric(label, key);
        }
    }

    /// Everything no section showed.
    fn other(&mut self) {
        const IDENTITY: [&str; 2] = ["name", "vendor"];
        let n = self.n;
        for (k, a) in n.attrs.iter() {
            if !self.shown.contains(*k) && !IDENTITY.contains(k) {
                self.rows
                    .push(((*k).to_owned(), vec![Span::raw(attr_text(&a.value))]));
            }
        }
        for (k, e) in &n.metrics {
            if !self.shown.contains(*k) {
                let (v, st) = fmt::entry(self.g, Some(e), fmt_for(k));
                self.rows.push(((*k).to_owned(), vec![Span::styled(v, st)]));
            }
        }
        self.section("Other");
    }
}

/// A `BAR_W` bar filled to `pct`, in one colour chosen by its level.
fn gauge(pct: Option<f64>) -> Vec<Span<'static>> {
    let color = pct.map_or(theme::FAINT, theme::level);
    widgets::bar(pct, BAR_W, Fill::Solid(color))
}

/// One row of a section: how a key (or a few) is shown.
enum Row {
    Metric(&'static str, &'static str),
    Percent(&'static str, &'static str),
    Text(&'static str, &'static str),
    /// `cur / max` and whether to draw their ratio.
    Of(&'static str, &'static str, &'static str, bool),
    /// Rows that need more than one key or a computed label.
    With(fn(&mut Detail<'_>)),
}

use Row::{Metric, Of, Percent, Text, With};

/// The sections, in order, and their rows. Rows whose keys the node does
/// not have are left out, and so are sections left without rows.
const LAYOUT: &[(&str, &[Row])] = &[
    (
        "Load",
        &[
            Percent("busy", "gpu_usage_percent"),
            Percent("memory bus", "memory_busy_percent"),
            Percent("encoder", "encoder_usage_percent"),
            Percent("decoder", "decoder_usage_percent"),
            With(|d| d.other_usage()),
            Percent("gt0 awake", "gt0_awake_percent"),
            Percent("gt1 awake", "gt1_awake_percent"),
            Percent("powered", "runtime_active_percent"),
            Metric("busy time", "busy_time_seconds"),
            Metric("clients", "client_processes"),
            Text("seen", "client_scope"),
            Text("P-state", "performance_state"),
            With(|d| d.limited_by()),
        ],
    ),
    (
        "Memory",
        &[
            Of("used", "vram_used_bytes", "vram_total_bytes", true),
            With(|d| d.vram_total()),
            Metric("reserved", "vram_reserved_bytes"),
            With(|d| d.vram_free()),
            Of("GTT used", "gtt_used_bytes", "gtt_total_bytes", true),
            With(|d| d.bus_width()),
            Of("clock", "memory_clock_mhz", "memory_clock_max_mhz", false),
            Of(
                "temperature",
                "memory_temperature_celsius",
                "memory_temperature_max_celsius",
                true,
            ),
            Metric("in use", "memory_used_bytes"),
            Metric("system shared", "shared_memory_total_bytes"),
            Metric("clients total", "client_memory_total_bytes"),
            Metric("resident", "client_memory_resident_bytes"),
            Metric("shared", "client_memory_shared_bytes"),
            Metric("active", "client_memory_active_bytes"),
            Metric("purgeable", "client_memory_purgeable_bytes"),
        ],
    ),
    (
        "Power",
        &[
            Of("draw", "power_w", "power_limit_w", true),
            Metric("default limit", "power_limit_default_w"),
            With(|d| d.power_range()),
            With(|d| d.energy()),
            Metric("package power", "package_power_w"),
            Metric("voltage", "voltage_v"),
        ],
    ),
    (
        "Thermal",
        &[
            With(|d| d.temperature()),
            Metric("max operating", "temperature_max_operating_celsius"),
            Metric("slowdown", "temperature_slowdown_celsius"),
            Metric("shutdown", "temperature_shutdown_celsius"),
            Percent("fan", "fan_speed_percent"),
            Metric("fan speed", "fan_speed_rpm"),
            Of(
                "package",
                "package_temperature_celsius",
                "package_temperature_max_celsius",
                true,
            ),
        ],
    ),
    (
        "Clocks",
        &[
            Of("current", "frequency_mhz", "frequency_max_mhz", false),
            Metric("requested", "frequency_requested_mhz"),
            Metric("min", "frequency_min_mhz"),
            Metric("boost max", "frequency_boost_mhz"),
            Of("SM", "sm_clock_mhz", "sm_clock_max_mhz", false),
            Of("video", "video_clock_mhz", "video_clock_max_mhz", false),
        ],
    ),
    ("GT 0", &[With(|d| d.gt_clocks("gt0"))]),
    ("GT 1", &[With(|d| d.gt_clocks("gt1"))]),
    (
        "Engine counters",
        &[
            With(|d| d.engines()),
            Metric("interrupts", "interrupts_per_second"),
            Text("counters", "pmu"),
        ],
    ),
    (
        "Power management",
        &[
            Text("state", "power_state"),
            Text("runtime", "runtime_status"),
            Text("control", "runtime_control"),
            Metric("active", "runtime_active_seconds"),
            Metric("suspended", "runtime_suspended_seconds"),
        ],
    ),
    (
        "Links",
        &[
            Of(
                "PCIe gen",
                "pcie_link_generation",
                "pcie_link_generation_max",
                false,
            ),
            Of(
                "PCIe width",
                "pcie_link_width",
                "pcie_link_width_max",
                false,
            ),
            Text("link speed", "pcie_link_speed"),
            Text("link max", "pcie_link_speed_max"),
            Metric("PCIe replays", "pcie_replays_total"),
            Metric("AER corrected", "pcie_correctable_errors_total"),
            Metric("AER non-fatal", "pcie_nonfatal_errors_total"),
            Metric("AER fatal", "pcie_fatal_errors_total"),
            Text("IOMMU group", "iommu_group"),
            Of("NVLinks up", "nvlink_links_active", "nvlink_links", false),
            Metric("NVLink tx", "nvlink_tx_bytes_per_second"),
            Metric("NVLink rx", "nvlink_rx_bytes_per_second"),
            Metric("C2C links", "c2c_links"),
            Metric("C2C per link", "c2c_link_bandwidth_bytes_per_second"),
            Text("C2C active", "c2c_active"),
        ],
    ),
    (
        "Errors",
        &[
            Text("ECC", "ecc_mode"),
            Metric("corrected", "ecc_corrected_volatile_total"),
            Metric("uncorrected", "ecc_uncorrected_volatile_total"),
            Metric("lifetime corr", "ecc_corrected_aggregate_total"),
            Metric("lifetime unc", "ecc_uncorrected_aggregate_total"),
            Metric("rows remap c", "remapped_rows_corrected_total"),
            Metric("rows remap u", "remapped_rows_uncorrected_total"),
            Text("remap pending", "remapping_pending"),
            Text("remap failed", "remapping_failed"),
        ],
    ),
    (
        "Configuration",
        &[
            Text("persistence", "persistence_mode"),
            Text("compute mode", "compute_mode"),
            Text("MIG", "mig_mode"),
            Text("scheduler", "scheduler_mode"),
        ],
    ),
    (
        "Identity",
        &[
            Text("node", "node"),
            Text("class", "class"),
            Text("index", "index"),
            Text("brand", "brand"),
            Text("architecture", "architecture"),
            Text("compute cap", "compute_capability"),
            Metric("CUDA cores", "cuda_cores"),
            Text("PCI address", "pci_address"),
            Text("PCI device", "pci_device_id"),
            Text("PCI subsys", "pci_subsystem_id"),
            Text("NUMA node", "numa_node"),
            Text("card", "card"),
            Text("accel", "accel_device"),
            Text("PCI class", "pci_class"),
            Text("PCI revision", "pci_revision"),
            Text("IRQ", "irq"),
            Text("local CPUs", "local_cpus"),
            Text("board id", "board_id"),
            Text("part", "board_part_number"),
            Text("serial", "serial"),
            Text("UUID", "uuid"),
        ],
    ),
    (
        "Engines",
        &[
            Text("engines", "engines"),
            Text("capabilities", "engine_capabilities"),
        ],
    ),
    (
        "Driver and firmware",
        &[
            Text("driver", "driver"),
            Text("version", "driver_version"),
            Text("CUDA", "cuda_driver_version"),
            Text("NVML", "nvml_version"),
            Text("GSP firmware", "gsp_firmware_version"),
            Text("VBIOS", "vbios_version"),
            Text("InfoROM", "inforom_version"),
            Text("source", "provider"),
        ],
    ),
];

impl Detail<'_> {
    fn add(&mut self, row: &Row) {
        match *row {
            Metric(label, key) => self.metric(label, key),
            Percent(label, key) => self.percent(label, key),
            Text(label, key) => self.text(label, key),
            Of(label, cur, max, bar) => self.of(label, cur, max, bar),
            With(rows) => rows(self),
        }
    }

    /// Engines' utilisation beyond the ones named in the layout.
    fn other_usage(&mut self) {
        for (key, name) in self.suffixed("_usage_percent") {
            if !self.shown.contains(key) {
                self.percent(&name.replace('_', " "), key);
            }
        }
    }

    fn limited_by(&mut self) {
        let Some(r) = self.n.text("clock_event_reasons") else {
            return;
        };
        self.shown.insert("clock_event_reasons");
        let r = r.replace(',', ", ").replace('_', " ");
        let st = if r == "none" || r == "gpu idle" {
            theme::dim()
        } else {
            Style::default().fg(theme::WARN)
        };
        self.row("limited by", vec![Span::styled(r, st)]);
    }

    /// The total on its own when the used amount is unknown.
    fn vram_total(&mut self) {
        if !self.has("vram_used_bytes") {
            self.metric("total", "vram_total_bytes");
        }
    }

    fn vram_free(&mut self) {
        let n = self.n;
        if let (Some(t), Some(u)) = (n.f64("vram_total_bytes"), n.f64("vram_used_bytes")) {
            let free = t - u - n.f64("vram_reserved_bytes").unwrap_or(0.0);
            self.row("free", vec![Span::raw(format_bytes(free.max(0.0)))]);
        }
    }

    fn bus_width(&mut self) {
        if let Some(b) = self.n.f64("memory_bus_width_bits") {
            self.shown.insert("memory_bus_width_bits");
            self.row("bus width", vec![Span::raw(format!("{b:.0}-bit"))]);
        }
    }

    fn power_range(&mut self) {
        let n = self.n;
        if let (Some(lo), Some(hi)) = (n.f64("power_limit_min_w"), n.f64("power_limit_max_w")) {
            self.shown
                .extend(["power_limit_min_w", "power_limit_max_w"]);
            self.row(
                "limit range",
                vec![Span::raw(format!("{lo:.0} – {hi:.0} W"))],
            );
        }
    }

    fn energy(&mut self) {
        let Some(wh) = self.n.f64("energy_consumed_wh") else {
            return;
        };
        self.shown.insert("energy_consumed_wh");
        let e = if wh >= 1000.0 {
            format!("{:.2} kWh", wh / 1000.0)
        } else {
            format!("{wh:.1} Wh")
        };
        self.row(
            "energy",
            vec![
                Span::raw(e),
                Span::styled(" since driver load", theme::faint()),
            ],
        );
    }

    /// The GPU temperature against the first limit at which it slows down.
    fn temperature(&mut self) {
        let limit = if self.has("temperature_slowdown_celsius") {
            "temperature_slowdown_celsius"
        } else {
            "temperature_max_operating_celsius"
        };
        self.of("GPU", "temperature_celsius", limit, true);
    }

    fn gt_clocks(&mut self, gt: &str) {
        for (label, suffix) in GT_CLOCKS {
            self.suffix_of(label, gt, suffix);
        }
    }

    /// PMU counters, one row per engine.
    fn engines(&mut self) {
        for (key, engine) in self.suffixed("_busy_percent") {
            if engine == "memory" {
                continue;
            }
            self.percent(&format!("{engine} busy"), key);
            self.suffix_of(&format!("{engine} sema"), &engine, "semaphore_percent");
            self.suffix_of(&format!("{engine} wait"), &engine, "wait_percent");
        }
    }
}

/// Every section GPU `n` has data for, then everything else.
pub(super) fn sections(g: &SystemGraph, n: &Node) -> Vec<Section> {
    let mut d = Detail {
        g,
        n,
        shown: HashSet::new(),
        sections: Vec::new(),
        rows: Vec::new(),
    };
    for (title, rows) in LAYOUT {
        for row in *rows {
            d.add(row);
        }
        d.section(title);
    }
    d.other();
    d.sections
}
