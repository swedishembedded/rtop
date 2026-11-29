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

/// Every section GPU `n` has data for, then everything else.
pub(super) fn sections(g: &SystemGraph, n: &Node) -> Vec<Section> {
    let mut d = Detail {
        g,
        n,
        shown: HashSet::new(),
        sections: Vec::new(),
        rows: Vec::new(),
    };
    d.percent("busy", "gpu_usage_percent");
    d.percent("memory bus", "memory_busy_percent");
    d.percent("encoder", "encoder_usage_percent");
    d.percent("decoder", "decoder_usage_percent");
    for (key, name) in d.suffixed("_usage_percent") {
        if !d.shown.contains(key) {
            d.percent(&name.replace('_', " "), key);
        }
    }
    d.percent("gt0 awake", "gt0_awake_percent");
    d.percent("gt1 awake", "gt1_awake_percent");
    d.percent("powered", "runtime_active_percent");
    d.metric("busy time", "busy_time_seconds");
    d.metric("clients", "client_processes");
    d.text("seen", "client_scope");
    d.text("P-state", "performance_state");
    if let Some(r) = n.text("clock_event_reasons") {
        d.shown.insert("clock_event_reasons");
        let r = r.replace(',', ", ").replace('_', " ");
        let st = if r == "none" || r == "gpu idle" {
            theme::dim()
        } else {
            Style::default().fg(theme::WARN)
        };
        d.row("limited by", vec![Span::styled(r, st)]);
    }
    d.section("Load");

    d.of("used", "vram_used_bytes", "vram_total_bytes", true);
    if !d.has("vram_used_bytes") {
        d.metric("total", "vram_total_bytes");
    }
    d.metric("reserved", "vram_reserved_bytes");
    if let (Some(t), Some(u)) = (n.f64("vram_total_bytes"), n.f64("vram_used_bytes")) {
        let free = t - u - n.f64("vram_reserved_bytes").unwrap_or(0.0);
        d.row("free", vec![Span::raw(format_bytes(free.max(0.0)))]);
    }
    d.of("GTT used", "gtt_used_bytes", "gtt_total_bytes", true);
    if let Some(b) = n.f64("memory_bus_width_bits") {
        d.shown.insert("memory_bus_width_bits");
        d.row("bus width", vec![Span::raw(format!("{b:.0}-bit"))]);
    }
    d.of("clock", "memory_clock_mhz", "memory_clock_max_mhz", false);
    d.of(
        "temperature",
        "memory_temperature_celsius",
        "memory_temperature_max_celsius",
        true,
    );
    d.metric("in use", "memory_used_bytes");
    d.metric("system shared", "shared_memory_total_bytes");
    d.metric("clients total", "client_memory_total_bytes");
    d.metric("resident", "client_memory_resident_bytes");
    d.metric("shared", "client_memory_shared_bytes");
    d.metric("active", "client_memory_active_bytes");
    d.metric("purgeable", "client_memory_purgeable_bytes");
    d.section("Memory");

    d.of("draw", "power_w", "power_limit_w", true);
    d.metric("default limit", "power_limit_default_w");
    if let (Some(lo), Some(hi)) = (n.f64("power_limit_min_w"), n.f64("power_limit_max_w")) {
        d.shown.extend(["power_limit_min_w", "power_limit_max_w"]);
        d.row(
            "limit range",
            vec![Span::raw(format!("{lo:.0} – {hi:.0} W"))],
        );
    }
    if let Some(wh) = n.f64("energy_consumed_wh") {
        d.shown.insert("energy_consumed_wh");
        let e = if wh >= 1000.0 {
            format!("{:.2} kWh", wh / 1000.0)
        } else {
            format!("{wh:.1} Wh")
        };
        d.row(
            "energy",
            vec![
                Span::raw(e),
                Span::styled(" since driver load", theme::faint()),
            ],
        );
    }
    d.metric("package power", "package_power_w");
    d.metric("voltage", "voltage_v");
    d.section("Power");

    let limit = if d.has("temperature_slowdown_celsius") {
        "temperature_slowdown_celsius"
    } else {
        "temperature_max_operating_celsius"
    };
    d.of("GPU", "temperature_celsius", limit, true);
    d.metric("max operating", "temperature_max_operating_celsius");
    d.metric("slowdown", "temperature_slowdown_celsius");
    d.metric("shutdown", "temperature_shutdown_celsius");
    d.percent("fan", "fan_speed_percent");
    d.metric("fan speed", "fan_speed_rpm");
    d.of(
        "package",
        "package_temperature_celsius",
        "package_temperature_max_celsius",
        true,
    );
    d.section("Thermal");

    d.of("current", "frequency_mhz", "frequency_max_mhz", false);
    d.metric("requested", "frequency_requested_mhz");
    d.metric("min", "frequency_min_mhz");
    d.metric("boost max", "frequency_boost_mhz");
    d.of("SM", "sm_clock_mhz", "sm_clock_max_mhz", false);
    d.of("video", "video_clock_mhz", "video_clock_max_mhz", false);
    d.section("Clocks");

    for (gt, title) in [("gt0", "GT 0"), ("gt1", "GT 1")] {
        for (label, suffix) in GT_CLOCKS {
            d.suffix_of(label, gt, suffix);
        }
        d.section(title);
    }

    // PMU counters, one row per engine.
    for (key, engine) in d.suffixed("_busy_percent") {
        if engine == "memory" {
            continue;
        }
        d.percent(&format!("{engine} busy"), key);
        d.suffix_of(&format!("{engine} sema"), &engine, "semaphore_percent");
        d.suffix_of(&format!("{engine} wait"), &engine, "wait_percent");
    }
    d.metric("interrupts", "interrupts_per_second");
    d.text("counters", "pmu");
    d.section("Engine counters");

    d.text("state", "power_state");
    d.text("runtime", "runtime_status");
    d.text("control", "runtime_control");
    d.metric("active", "runtime_active_seconds");
    d.metric("suspended", "runtime_suspended_seconds");
    d.section("Power management");

    d.of(
        "PCIe gen",
        "pcie_link_generation",
        "pcie_link_generation_max",
        false,
    );
    d.of(
        "PCIe width",
        "pcie_link_width",
        "pcie_link_width_max",
        false,
    );
    d.text("link speed", "pcie_link_speed");
    d.text("link max", "pcie_link_speed_max");
    d.metric("PCIe replays", "pcie_replays_total");
    d.metric("AER corrected", "pcie_correctable_errors_total");
    d.metric("AER non-fatal", "pcie_nonfatal_errors_total");
    d.metric("AER fatal", "pcie_fatal_errors_total");
    d.text("IOMMU group", "iommu_group");
    d.of("NVLinks up", "nvlink_links_active", "nvlink_links", false);
    d.metric("NVLink tx", "nvlink_tx_bytes_per_second");
    d.metric("NVLink rx", "nvlink_rx_bytes_per_second");
    d.metric("C2C links", "c2c_links");
    d.metric("C2C per link", "c2c_link_bandwidth_bytes_per_second");
    d.text("C2C active", "c2c_active");
    d.section("Links");

    d.text("ECC", "ecc_mode");
    d.metric("corrected", "ecc_corrected_volatile_total");
    d.metric("uncorrected", "ecc_uncorrected_volatile_total");
    d.metric("lifetime corr", "ecc_corrected_aggregate_total");
    d.metric("lifetime unc", "ecc_uncorrected_aggregate_total");
    d.metric("rows remap c", "remapped_rows_corrected_total");
    d.metric("rows remap u", "remapped_rows_uncorrected_total");
    d.text("remap pending", "remapping_pending");
    d.text("remap failed", "remapping_failed");
    d.section("Errors");

    d.text("persistence", "persistence_mode");
    d.text("compute mode", "compute_mode");
    d.text("MIG", "mig_mode");
    d.text("scheduler", "scheduler_mode");
    d.section("Configuration");

    d.text("node", "node");
    d.text("class", "class");
    d.text("index", "index");
    d.text("brand", "brand");
    d.text("architecture", "architecture");
    d.text("compute cap", "compute_capability");
    d.metric("CUDA cores", "cuda_cores");
    d.text("PCI address", "pci_address");
    d.text("PCI device", "pci_device_id");
    d.text("PCI subsys", "pci_subsystem_id");
    d.text("NUMA node", "numa_node");
    d.text("card", "card");
    d.text("accel", "accel_device");
    d.text("PCI class", "pci_class");
    d.text("PCI revision", "pci_revision");
    d.text("IRQ", "irq");
    d.text("local CPUs", "local_cpus");
    d.text("board id", "board_id");
    d.text("part", "board_part_number");
    d.text("serial", "serial");
    d.text("UUID", "uuid");
    d.section("Identity");

    d.text("engines", "engines");
    d.text("capabilities", "engine_capabilities");
    d.section("Engines");

    d.text("driver", "driver");
    d.text("version", "driver_version");
    d.text("CUDA", "cuda_driver_version");
    d.text("NVML", "nvml_version");
    d.text("GSP firmware", "gsp_firmware_version");
    d.text("VBIOS", "vbios_version");
    d.text("InfoROM", "inforom_version");
    d.text("source", "provider");
    d.section("Driver and firmware");

    d.other();
    d.sections
}
