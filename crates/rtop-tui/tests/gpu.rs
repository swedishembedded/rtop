// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for making accelerator
// bottlenecks visible at a glance for its clients. If your team needs
// expertise in GPU observability tooling then you can procure our services
// by sending an email to info@swedishembedded.com.

//! The GPU view and the detail of one accelerator: its sections, the
//! history graphs beside them, scrolling and the collector's own warnings.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::layout::Rect;
use rtop_app::{Hit, Panel};
use rtop_core::{
    CollectorState, CollectorStatus, EntityId, EntityKind, Metric, NodeUpdate, Unavailable,
};
use rtop_tui::theme;
use rtop_tui::views::{Ctx, gpu};

fn gid(k: &str) -> EntityId {
    EntityId::new(EntityKind::Gpu, k)
}

fn gpu_node(k: &str) -> NodeUpdate {
    NodeUpdate::new(EntityKind::Gpu, gid(k)).text("name", "Invented Accelerator")
}

fn m(n: NodeUpdate, items: &[(&'static str, f64)]) -> NodeUpdate {
    items
        .iter()
        .fold(n, |n, (k, v)| n.metric(k, Metric::f64(*v)))
}

fn t(n: NodeUpdate, items: &[(&'static str, &str)]) -> NodeUpdate {
    items.iter().fold(n, |n, (k, v)| n.text(k, v))
}

/// A device that reports something for every section.
fn rich() -> NodeUpdate {
    let n = m(
        gpu_node("g0"),
        &[
            ("gpu_usage_percent", 63.0),
            ("memory_busy_percent", 21.0),
            ("encoder_usage_percent", 5.0),
            ("decoder_usage_percent", 6.0),
            ("tensor_usage_percent", 7.0),
            ("gt0_awake_percent", 80.0),
            ("gt1_awake_percent", 10.0),
            ("runtime_active_percent", 90.0),
            ("busy_time_seconds", 3700.0),
            ("client_processes", 3.0),
            ("vram_used_bytes", 2.0 * 1073741824.0),
            ("vram_total_bytes", 8.0 * 1073741824.0),
            ("vram_reserved_bytes", 1073741824.0),
            ("gtt_used_bytes", 1048576.0),
            ("gtt_total_bytes", 4.0 * 1073741824.0),
            ("memory_bus_width_bits", 256.0),
            ("memory_clock_mhz", 7000.0),
            ("memory_clock_max_mhz", 8000.0),
            ("memory_temperature_celsius", 60.0),
            ("memory_temperature_max_celsius", 95.0),
            ("memory_used_bytes", 1048576.0),
            ("shared_memory_total_bytes", 2147483648.0),
            ("client_memory_total_bytes", 4194304.0),
            ("client_memory_resident_bytes", 2097152.0),
            ("power_w", 75.0),
            ("power_limit_w", 100.0),
            ("power_limit_default_w", 110.0),
            ("power_limit_min_w", 50.0),
            ("power_limit_max_w", 150.0),
            ("energy_consumed_wh", 1234.0),
            ("package_power_w", 20.0),
            ("voltage_v", 0.85),
            ("temperature_celsius", 70.0),
            ("temperature_slowdown_celsius", 90.0),
            ("temperature_max_operating_celsius", 95.0),
            ("temperature_shutdown_celsius", 100.0),
            ("fan_speed_percent", 40.0),
            ("fan_speed_rpm", 1500.0),
            ("package_temperature_celsius", 55.0),
            ("package_temperature_max_celsius", 100.0),
            ("frequency_mhz", 1500.0),
            ("frequency_max_mhz", 2000.0),
            ("frequency_requested_mhz", 1600.0),
            ("sm_clock_mhz", 1400.0),
            ("sm_clock_max_mhz", 2100.0),
            ("gt0_frequency_mhz", 1100.0),
            ("gt0_rp0_frequency_mhz", 1300.0),
            ("gt1_min_frequency_mhz", 300.0),
            ("rcs_busy_percent", 50.0),
            ("rcs_semaphore_percent", 2.0),
            ("rcs_wait_percent", 3.0),
            ("memory_busy_percent", 21.0),
            ("interrupts_per_second", 1200.0),
            ("runtime_active_seconds", 5.0),
            ("pcie_link_generation", 4.0),
            ("pcie_link_generation_max", 5.0),
            ("pcie_replays_total", 1.0),
            ("nvlink_links_active", 2.0),
            ("nvlink_links", 4.0),
            ("ecc_corrected_volatile_total", 0.0),
            ("cuda_cores", 5120.0),
            ("unknown_extra_metric", 3.0),
        ],
    );
    t(
        n,
        &[
            ("vendor", "Invented Corp"),
            ("client_scope", "this machine"),
            ("performance_state", "P2"),
            ("clock_event_reasons", "sw_power_cap,hw_slowdown"),
            ("pmu", "perf"),
            ("power_state", "D0"),
            ("pcie_link_speed", "16 GT/s"),
            ("ecc_mode", "enabled"),
            ("persistence_mode", "on"),
            ("driver", "inventeddrv"),
            ("driver_version", "1.2.3"),
            ("provider", "invented"),
            ("architecture", "Ada"),
            ("odd_attribute", "kept"),
        ],
    )
    .attr("index", 0u64)
    .attr("remapping_pending", true)
    .attr("remapping_failed", false)
}

fn view(n: NodeUpdate) -> World {
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0), n]);
    let mut w = world_of(b.g);
    w.keys("7");
    w
}

/// Runs of blanks as one, so rows of side-by-side sections read as text.
fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_detail_lists_every_section_the_device_has_data_for() {
    let w = view(rich());
    let shot = w.draw(300, 100);
    let flat = norm(&shot.text());
    for want in [
        "Load",
        "busy 63.0%",
        "memory bus 21.0%",
        "encoder 5.0%",
        "tensor 7.0%",
        "gt0 awake 80.0%",
        "powered 90.0%",
        "busy time 1h01m",
        "clients 3",
        "seen this machine",
        "P-state P2",
        "limited by sw power cap, hw slowdown",
        "Memory",
        "used 2.00 GiB / 8.00 GiB",
        "reserved 1.00 GiB",
        "free 5.00 GiB",
        "GTT used 1.00 MiB / 4.00 GiB",
        "bus width 256-bit",
        "clock 7.00 GHz / 8.00 GHz",
        "temperature 60°C / 95°C",
        "in use 1.00 MiB",
        "system shared 2.00 GiB",
        "clients total 4.00 MiB",
        "resident 2.00 MiB",
        "Power",
        "draw 75.0 W / 100.0 W",
        "default limit 110.0 W",
        "limit range 50 – 150 W",
        "energy 1.23 kWh since driver load",
        "package power 20.0 W",
        "voltage 0.85",
        "Thermal",
        "GPU 70°C / 90°C",
        "max operating 95°C",
        "slowdown 90°C",
        "shutdown 100°C",
        "fan 40.0%",
        "fan speed 1500",
        "package 55°C / 100°C",
        "Clocks",
        "current 1.50 GHz / 2.00 GHz",
        "requested 1.60 GHz",
        "SM 1.40 GHz / 2.10 GHz",
        "GT 0",
        "actual 1.10 GHz",
        "RP0 1.30 GHz",
        "GT 1",
        "min 300 MHz",
        "Engine counters",
        "rcs busy 50.0%",
        "rcs sema 2.0%",
        "rcs wait 3.0%",
        "interrupts 1200/s",
        "counters perf",
        "Power management",
        "state D0",
        "active 00:05",
        "Links",
        "PCIe gen 4 / 5",
        "link speed 16 GT/s",
        "PCIe replays 1",
        "NVLinks up 2 / 4",
        "Errors",
        "ECC enabled",
        "corrected 0",
        "remap pending on",
        "remap failed off",
        "Configuration",
        "persistence on",
        "Identity",
        "index 0",
        "architecture Ada",
        "CUDA cores 5120",
        "Driver and firmware",
        "driver inventeddrv",
        "version 1.2.3",
        "source invented",
        "Other",
        "odd_attribute kept",
        "unknown_extra_metric",
    ] {
        assert!(flat.contains(want), "{want:?}\n{}", shot.text());
    }
    // What a section showed is not repeated under Other, and identity attributes are not listed.
    assert!(!shot.has("vendor"));
    assert!(!shot.has("Invented Corp"));
    assert_eq!(shot.text().matches("inventeddrv").count(), 1);
    assert_eq!(shot.text().matches("memory_busy_percent").count(), 0);
    assert!(
        shot.has("╭ Invented Accelerator · gpu:g0 ") || shot.has(" · g0 "),
        "{}",
        shot.line(5)
    );
    // Sections that have nothing to show are not drawn.
    let sparse = view(m(gpu_node("g1"), &[("gpu_usage_percent", 10.0)])).draw(300, 100);
    assert!(sparse.has("Load") && norm(&sparse.text()).contains("busy 10.0%"));
    for gone in [
        "Thermal",
        "Clocks",
        "Links",
        "Errors",
        "Identity",
        "Configuration",
        "Other",
    ] {
        assert!(!sparse.has(gone), "{gone}");
    }
}

fn text_after(shot: &Shot, label: &str) -> String {
    let (x, y) = shot.at(label);
    shot.line(y).chars().skip(usize::from(x)).collect()
}

#[test]
fn the_clock_limit_reason_is_calm_when_nothing_limits_and_a_warning_otherwise() {
    for (reasons, shown, warn) in [
        ("none", "none", false),
        ("gpu_idle", "gpu idle", false),
        ("sw_thermal_slowdown", "sw thermal slowdown", true),
        ("gpu_idle,sw_power_cap", "gpu idle, sw power cap", true),
    ] {
        let shot = view(t(gpu_node("g0"), &[("clock_event_reasons", reasons)])).draw(200, 60);
        let line = text_after(&shot, "limited by");
        assert!(line.contains(&format!("limited by {shown}")), "{line}");
        let (x, y) = shot.at(shown);
        assert_eq!(
            shot.fg(x, y),
            if warn { theme::WARN } else { theme::DIM },
            "{reasons}"
        );
    }
}

#[test]
fn energy_is_watt_hours_below_a_thousand_and_kilowatt_hours_from_it() {
    for (wh, want) in [
        (999.94, "999.9 Wh since driver load"),
        (1000.0, "1.00 kWh since driver load"),
    ] {
        let shot = view(m(gpu_node("g0"), &[("energy_consumed_wh", wh)])).draw(200, 60);
        assert!(
            norm(&shot.text()).contains(&format!("energy {want}")),
            "{wh}\n{}",
            shot.text()
        );
    }
}

#[test]
fn memory_rows_follow_what_the_device_reports() {
    let gib = 1073741824.0;
    // Only a total: shown on its own, and nothing is called free.
    let shot = view(m(gpu_node("g0"), &[("vram_total_bytes", 8.0 * gib)])).draw(200, 60);
    let flat = norm(&shot.text());
    assert!(flat.contains("total 8.00 GiB"), "{flat}");
    assert!(!flat.contains("free"));
    // Used and total: the ratio as a gauge, free after what is reserved.
    let shot = view(m(
        gpu_node("g0"),
        &[
            ("vram_total_bytes", 8.0 * gib),
            ("vram_used_bytes", 2.0 * gib),
            ("vram_reserved_bytes", 7.0 * gib),
        ],
    ))
    .draw(200, 60);
    let flat = norm(&shot.text());
    assert!(flat.contains("free 0 B"), "never negative: {flat}");
    assert!(
        !flat.contains("total 8.00 GiB"),
        "the total is part of the used row"
    );
    let line = text_after(&shot, "used");
    assert!(line.contains("2.00 GiB / 8.00 GiB  ██▌·······"), "{line}");
    // The used amount known only as an attribute still hides the lone total.
    let shot =
        view(m(gpu_node("g0"), &[("vram_total_bytes", 8.0 * gib)]).attr("vram_used_bytes", 5u64))
            .draw(200, 60);
    assert!(!norm(&shot.text()).contains("total 8.00 GiB"));
    // A current value that is not measured has no gauge; a zero maximum has an empty one.
    let shot = view(
        m(gpu_node("g0"), &[("vram_total_bytes", 8.0 * gib)]).metric(
            "vram_used_bytes",
            unavailable(Unavailable::PermissionDenied),
        ),
    )
    .draw(200, 60);
    let line = text_after(&shot, "used");
    assert!(line.contains("N/A (perm) / 8.00 GiB"), "{line}");
    assert!(
        !line.contains("GiB  █") && !line.contains("GiB  ·"),
        "no gauge: {line}"
    );
    let shot = view(m(
        gpu_node("g0"),
        &[("vram_total_bytes", 0.0), ("vram_used_bytes", 1.0)],
    ))
    .draw(200, 60);
    assert!(text_after(&shot, "used").contains("1 B / 0 B  ··········"));
}

#[test]
fn counters_named_after_memory_are_not_an_engine_and_other_usage_gets_its_own_row() {
    let shot = view(m(
        gpu_node("g0"),
        &[
            ("memory_busy_percent", 30.0),
            ("rcs_busy_percent", 40.0),
            ("video_enhance_usage_percent", 12.0),
        ],
    ))
    .draw(200, 60);
    let flat = norm(&shot.text());
    assert!(flat.contains("memory bus 30.0%"));
    assert!(!flat.contains("memory busy"));
    assert!(flat.contains("rcs busy 40.0%"));
    assert!(flat.contains("video enhance 12.0%"));
}

#[test]
fn what_no_section_shows_is_listed_under_other_except_the_identity() {
    let shot = view(
        m(
            gpu_node("g0"),
            &[("gpu_usage_percent", 1.0), ("zz_unlisted_metric", 4.0)],
        )
        .text("vendor", "Invented Corp")
        .text("zz_unlisted_attr", "x")
        .attr("gpu_usage_percent_note", true),
    )
    .draw(200, 60);
    let flat = norm(&shot.text());
    for want in [
        "Other",
        "zz_unlisted_attr x",
        "zz_unlisted_metric 4",
        "gpu_usage_percent_note true",
    ] {
        assert!(flat.contains(want), "{want}\n{flat}");
    }
    assert!(!flat.contains("Invented Corp") && !flat.contains("vendor"));
    assert!(!flat.contains("busy 1.0% busy"), "{flat}");
    assert_eq!(
        flat.matches("gpu_usage_percent ").count(),
        0,
        "shown metrics are not repeated"
    );
}

fn status(w: &mut World, state: CollectorState, detail: Option<&str>) {
    let mut st = CollectorStatus::pending(std::time::Duration::from_secs(1));
    st.state = state;
    st.detail = detail.map(str::to_owned);
    w.g.set_collector_status(rtop_collectors::gpu::ID, st);
}

#[test]
fn the_collectors_own_explanation_is_shown_above_the_detail_or_in_place_of_it() {
    // Degraded, with a device: a warning line above the sections.
    let mut w = view(m(gpu_node("g0"), &[("gpu_usage_percent", 5.0)]));
    status(
        &mut w,
        CollectorState::Degraded,
        Some("NVML \u{1b}[0m missing for 1 device"),
    );
    let shot = w.draw(160, 40);
    assert!(shot.has("⚠ NVML"), "{}", shot.text());
    assert!(!shot.has('\u{1b}'.to_string().as_str()));
    assert_eq!(shot.fg_of("⚠"), theme::WARN);
    let (_, wy) = shot.at("⚠");
    let (_, by) = shot.at("Load");
    assert!(wy < by);
    // Healthy: nothing extra; Unavailable counts as a problem too; no detail, no warning.
    status(&mut w, CollectorState::Available, Some("fine"));
    assert!(!w.draw(160, 40).has("⚠"));
    status(&mut w, CollectorState::Unavailable, Some("no driver"));
    assert!(w.draw(160, 40).has("⚠ no driver"));
    status(&mut w, CollectorState::Degraded, None);
    assert!(!w.draw(160, 40).has("⚠"));

    // No device at all: the explanation, else the plain statement.
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0)]);
    let mut empty = world_of(b.g);
    empty.keys("7");
    let shot = empty.draw(160, 40);
    assert!(shot.has("╭ GPU detail "), "{}", shot.text());
    assert!(shot.has("No supported GPU or accelerator found"));
    assert_eq!(
        shot.fg_of("No supported GPU or accelerator found"),
        theme::FAINT
    );
    status(
        &mut empty,
        CollectorState::Unavailable,
        Some("no accelerators: permission denied"),
    );
    let shot = empty.draw(160, 40);
    assert!(shot.has("⚠ no accelerators: permission denied"));
    assert!(!shot.has("No supported GPU or accelerator found\n"));
}

fn with_history(n: NodeUpdate) -> World {
    let mut w = view(n);
    let id = gid("g0");
    let up: Vec<Option<f64>> = [10.0, 60.0, 30.0, 90.0, 55.0]
        .iter()
        .map(|v| Some(*v))
        .collect();
    w.history(&id, "gpu_usage_percent", &up);
    w.history(
        &id,
        "vram_used_bytes",
        &[Some(1e9), Some(2e9), None, Some(4e9)],
    );
    w.history(&id, "power_w", &[Some(10.0), Some(80.0)]);
    w.history(&id, "memory_used_bytes", &[Some(5.0), Some(500.0)]);
    w.history(&id, "frequency_mhz", &[Some(500.0), Some(1500.0)]);
    w
}

#[test]
fn a_history_pane_with_graphs_sits_beside_the_sections_when_there_is_room() {
    let n = m(
        gpu_node("g0"),
        &[
            ("gpu_usage_percent", 55.0),
            ("vram_total_bytes", 8e9),
            ("vram_used_bytes", 4e9),
            ("power_w", 80.0),
            ("power_limit_w", 100.0),
            ("memory_used_bytes", 500.0),
            ("frequency_mhz", 1500.0),
            ("frequency_max_mhz", 2000.0),
        ],
    );
    let w = with_history(n.clone());
    let shot = w.draw(160, 100);
    assert!(shot.has("╭ History "), "{}", shot.text());
    for label in ["utilisation 55.0%", "memory used 3.73 GiB"] {
        assert!(shot.has(label), "{label}\n{}", shot.text());
    }
    // A device with more sections has a taller pane and more graphs in it.
    let tall = with_history(rich()).draw(300, 100);
    for label in [
        "utilisation 63.0%",
        "memory used 2.00 GiB",
        "memory in use 1.00 MiB",
        "power 75.0 W",
        "clock 1.50 GHz",
    ] {
        assert!(tall.has(label), "{label}\n{}", tall.text());
    }
    // The newest utilisation sample (55 %) is drawn at the right edge of the pane in the green lane.
    let (hx, hy) = shot.at("╭ History ");
    let pane = shot.hits.panel_rects().count();
    assert!(pane >= 1);
    let (ux, uy) = shot.at("utilisation");
    assert!(ux > hx - 1 && uy > hy);
    // Without enough history there is no pane, the sections take the width.
    assert!(
        !view(n.clone()).draw(160, 60).has("History"),
        "one sample is no history"
    );
    let wide = with_history(n.clone()).draw(120, 60);
    assert!(wide.has("╭ History "));
    // The graph column needs 24 cells beside the sections' 24: below 48 there is no pane.
    assert!(!with_history(n.clone()).draw(47, 60).has("History"));
    assert!(with_history(n.clone()).draw(48, 60).has("History"));
    // Sections too wide to fit beside the pane scroll; the pane, frame included, keeps its 24 cells.
    for width in [48, 60, 100] {
        let shot = with_history(rich()).draw(width, 60);
        let (hx, hy) = shot.at("╭ History");
        let top: Vec<char> = shot.line(hy).chars().collect();
        let right = (usize::from(hx)..top.len())
            .find(|&x| top[x] == '╮')
            .unwrap();
        assert!(
            right + 1 - usize::from(hx) >= 24,
            "{width} columns:\n{}",
            shot.text()
        );
    }
    // The border between sections and history is draggable.
    assert!(
        wide.hits
            .splitters()
            .any(|s| s.id == rtop_app::SplitId("gpu.history"))
    );
    // A short pane draws as many graphs as fit and stops.
    let short = with_history(n).draw(160, 22);
    assert!(short.has("╭ History "));
    assert!(
        short.has("utilisation") && !short.has("clock 1.50 GHz"),
        "{}",
        short.text()
    );
}

#[test]
fn detail_taller_than_its_pane_scrolls_and_says_so() {
    let mut w = view(rich());
    let shot = w.draw(60, 26);
    let title = shot
        .lines()
        .into_iter()
        .find(|l| l.contains("Invented Accelerator ·"))
        .unwrap();
    assert!(title.contains("J/K scroll 0/"), "{title}");
    let max: usize = title
        .split("J/K scroll 0/")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(max > 0);
    let before = norm(&shot.text());
    w.keys("J");
    let after = w.draw(60, 26);
    assert!(after.has("J/K scroll 1/"), "{}", after.text());
    assert_ne!(norm(&after.text()), before);
    w.keys(&"J".repeat(200));
    assert!(w.draw(60, 26).has(&format!("J/K scroll {max}/{max}")));
    // Everything shown: no hint, and scrolling goes nowhere.
    let big = view(rich());
    assert!(!big.draw(300, 100).has("J/K scroll"));
    // The pane takes the wheel.
    let hit = shot.hits.at(5, 12);
    assert_eq!(hit, Some(&Hit::Detail), "{}", shot.text());
}

#[test]
fn a_detail_pane_without_room_draws_only_its_frame() {
    let w = view(rich());
    let g = &w.g;
    let n = g.node(&gid("g0")).unwrap();
    for area in [
        Rect::new(0, 0, 2, 8),
        Rect::new(0, 0, 40, 2),
        Rect::new(0, 0, 40, 1),
    ] {
        let shot = draw_with(40, 10, |f, hits| {
            gpu::panel(f, area, &Ctx::new(&w.s, g), n, hits);
        });
        let inner: String = (1..9).map(|y| shot.line(y)).collect::<String>();
        assert!(
            !inner.contains("busy") && !inner.contains("Load"),
            "{area:?}"
        );
        assert!(shot.hits.at(0, 0).is_some() || area.width <= 2, "{area:?}");
    }
    // The height the detail wants is what its sections need plus the frame.
    let c = Ctx::new(&w.s, g);
    let tall = gpu::panel_height(&c, n, 300);
    let narrow = gpu::panel_height(&c, n, 60);
    assert!(tall >= 6 && narrow > tall, "{tall} {narrow}");
}

#[test]
fn the_gpu_view_gives_the_table_the_rows_it_needs_and_the_detail_most_of_the_rest() {
    let mut b = Build::new();
    let gpus: Vec<NodeUpdate> = (0u32..3)
        .map(|i| {
            m(
                gpu_node(&format!("g{i}")),
                &[("gpu_usage_percent", f64::from(i) * 10.0)],
            )
            .attr("index", u64::from(i))
        })
        .collect();
    b.nodes([vec![host(), process(1, "init", 1.0)], gpus].concat());
    let mut w = world_of(b.g);
    w.keys("7");
    let shot = w.draw(120, 60);
    let table = shot.hits.panel_rect(Panel::Gpus).unwrap();
    let clients = shot.hits.panel_rect(Panel::GpuClients).unwrap();
    assert_eq!(table.height, 6, "three devices and the frame and header");
    assert!(clients.height >= 4);
    assert_eq!(
        table.y + table.height + (clients.y - table.y - table.height),
        clients.y
    );
    // On a short terminal the table is at most a third of the view.
    let short = w.draw(120, 20);
    assert!(short.hits.panel_rect(Panel::Gpus).unwrap().height <= 6);
    // Only an accelerator can be detailed: a cursor on nothing falls back to the first one.
    assert!(
        shot.has("#2 Invented Accelerator · g2 "),
        "the busiest is listed and detailed first"
    );
    w.keys("jjj");
    assert!(w.draw(120, 60).has("#0 Invented Accelerator · g0 "));
}

/// The detail pane, and the titles of its sections (the underlined text) relative to it.
fn placement(shot: &Shot) -> (u16, u16, Vec<(String, u16, u16)>) {
    let pane = shot
        .hits
        .iter()
        .find(|(_, h)| *h == Hit::Detail)
        .map(|(r, _)| *r)
        .expect("a detail pane");
    let mut found = Vec::new();
    for y in pane.y + 1..pane.y + pane.height - 1 {
        let mut x = pane.x + 1;
        while x < pane.x + pane.width - 1 {
            if shot
                .modifier(x, y)
                .contains(ratatui::style::Modifier::UNDERLINED)
            {
                let start = x;
                let mut title = String::new();
                while x < pane.x + pane.width - 1
                    && shot
                        .modifier(x, y)
                        .contains(ratatui::style::Modifier::UNDERLINED)
                {
                    title.push_str(shot.buf[(x, y)].symbol());
                    x += 1;
                }
                found.push((title.trim_end().to_owned(), start - pane.x, y - pane.y));
            } else {
                x += 1;
            }
        }
    }
    (pane.width, pane.height, found)
}

#[test]
fn sections_flow_into_as_many_columns_as_the_width_allows() {
    type Row = (u16, u16, u16, u16, &'static [(&'static str, u16, u16)]);
    let expected: [Row; 5] = [
        (
            60,
            100,
            36,
            56,
            &[
                ("Load", 1, 1),
                ("Memory", 1, 16),
                ("Power", 1, 29),
                ("Thermal", 1, 37),
                ("Clocks", 1, 46),
                ("GT 0", 1, 51),
            ],
        ),
        (
            100,
            100,
            76,
            56,
            &[
                ("Load", 1, 1),
                ("Memory", 1, 16),
                ("Power", 1, 29),
                ("Thermal", 1, 37),
                ("Clocks", 1, 46),
                ("GT 0", 1, 51),
                ("Power management", 49, 1),
                ("Links", 49, 5),
                ("Errors", 49, 11),
                ("Configuration", 49, 17),
                ("Identity", 49, 20),
                ("Driver and firmware", 49, 25),
                ("Other", 49, 30),
            ],
        ),
        (
            140,
            100,
            79,
            51,
            &[
                ("Load", 1, 1),
                ("Memory", 1, 16),
                ("Power", 1, 29),
                ("Thermal", 1, 37),
                ("Clocks", 1, 46),
                ("GT 0", 49, 1),
                ("GT 1", 49, 5),
                ("Engine counters", 49, 8),
                ("Power management", 49, 15),
                ("Links", 49, 19),
                ("Errors", 49, 25),
                ("Configuration", 49, 31),
                ("Identity", 49, 34),
                ("Driver and firmware", 49, 39),
                ("Other", 49, 44),
            ],
        ),
        (
            200,
            100,
            117,
            37,
            &[
                ("Load", 1, 1),
                ("Memory", 1, 16),
                ("Power", 1, 29),
                ("Thermal", 49, 1),
                ("Clocks", 49, 10),
                ("GT 0", 49, 15),
                ("GT 1", 49, 19),
                ("Engine counters", 49, 22),
                ("Power management", 49, 29),
                ("Links", 90, 1),
                ("Errors", 90, 7),
                ("Configuration", 90, 13),
                ("Identity", 90, 16),
                ("Driver and firmware", 90, 21),
                ("Other", 90, 26),
            ],
        ),
        (
            300,
            100,
            216,
            20,
            &[
                ("Load", 1, 1),
                ("Memory", 40, 1),
                ("Power", 88, 1),
                ("Thermal", 88, 9),
                ("Clocks", 133, 1),
                ("GT 0", 133, 6),
                ("GT 1", 133, 10),
                ("Engine counters", 133, 13),
                ("Power management", 165, 1),
                ("Links", 165, 5),
                ("Errors", 165, 11),
                ("Configuration", 165, 17),
                ("Identity", 189, 1),
                ("Driver and firmware", 189, 6),
                ("Other", 189, 11),
            ],
        ),
    ];
    for (w, h, pw, ph, want) in expected {
        let shot = with_history(rich()).draw(w, h);
        let (got_w, got_h, mut got) = placement(&shot);
        got.sort_by_key(|(t, x, y)| (*x, *y, t.clone()));
        let got: Vec<(&str, u16, u16)> = got.iter().map(|(t, x, y)| (t.as_str(), *x, *y)).collect();
        assert_eq!((got_w, got_h), (pw, ph), "pane at {w}x{h}");
        assert_eq!(got, want, "sections at {w}x{h}");
    }
}

#[test]
fn the_history_pane_draws_labelled_graphs_on_their_own_scales() {
    let w = with_history(rich());
    let shot = w.draw(100, 60);
    let hx = shot.at("╭ History").0;
    let pane: Vec<String> = (5..31)
        .map(|y| shot.line(y).chars().skip(usize::from(hx)).collect())
        .collect();
    assert_eq!(pane[0], "╭ History ─────────────╮");
    assert_eq!(pane[1], "│utilisation 63.0%     │");
    assert_eq!(pane[5], "│memory used 2.00 GiB  │");
    assert_eq!(pane[9], "│memory in use 1.00 MiB│");
    assert_eq!(pane[13], "│buffers 2.00 MiB      │");
    assert_eq!(pane[17], "│power 75.0 W          │");
    assert_eq!(pane[21], "│package power 20.0 W  │");
    assert_eq!(pane[25], "│clock 1.50 GHz        │");
    // Utilisation and memory on their fixed 0-100 scales (63 percent, then 10, 60, 30, 90 and 55),
    // the others on the largest value they have seen.
    assert_eq!(
        pane,
        [
            "╭ History ─────────────╮",
            "│utilisation 63.0%     │",
            "│                    ▆ │",
            "│                ▇ ▆ █▅│",
            "│                █▂█▇██│",
            "│memory used 2.00 GiB  │",
            "│                      │",
            "│                     ▃│",
            "│                 ▆▃▆ █│",
            "│memory in use 1.00 MiB│",
            "│                   █  │",
            "│                   █  │",
            "│                   █  │",
            "│buffers 2.00 MiB      │",
            "│                     █│",
            "│                     █│",
            "│                     █│",
            "│power 75.0 W          │",
            "│                   ▂ ▃│",
            "│                   █ █│",
            "│                   █▂█│",
            "│package power 20.0 W  │",
            "│                     █│",
            "│                     █│",
            "│                     █│",
            "│clock 1.50 GHz        │"
        ]
    );
}

#[test]
fn the_view_shares_its_height_between_table_detail_and_processes() {
    let ten = |rows: u16| {
        let mut b = Build::new();
        let gpus: Vec<NodeUpdate> = (0u32..10)
            .map(|i| {
                m(
                    gpu_node(&format!("g{i}")),
                    &[("gpu_usage_percent", f64::from(i))],
                )
                .attr("index", u64::from(i))
            })
            .collect();
        b.nodes([vec![host(), process(1, "init", 1.0)], gpus].concat());
        let mut w = world_of(b.g);
        w.keys("7");
        w.draw(120, rows)
    };
    // Ten devices and the frame: 13 rows when the terminal is tall, a third of it when short.
    assert_eq!(ten(80).hits.panel_rect(Panel::Gpus).unwrap().height, 13);
    assert_eq!(ten(40).hits.panel_rect(Panel::Gpus).unwrap().height, 12);
    assert_eq!(ten(20).hits.panel_rect(Panel::Gpus).unwrap().height, 6);
    assert_eq!(ten(16).hits.panel_rect(Panel::Gpus).unwrap().height, 4);
    // The detail takes what it needs, at most three fifths of what the table leaves.
    let shot = view(rich()).draw(100, 30);
    let detail = shot.hits.iter().find(|(_, h)| *h == Hit::Detail).unwrap().0;
    assert_eq!(detail.height, 14);
    let shot = view(rich()).draw(100, 12);
    let detail = shot.hits.iter().find(|(_, h)| *h == Hit::Detail).unwrap().0;
    assert_eq!(detail.height, 3);
    // And it leaves the processes four rows at least.
    let shot = view(rich()).draw(100, 40);
    assert!(shot.hits.panel_rect(Panel::GpuClients).unwrap().height >= 4);
}

#[test]
fn the_empty_message_belongs_to_the_detail_pane_only_when_there_is_no_device() {
    let mut w = view(m(gpu_node("g0"), &[("gpu_usage_percent", 5.0)]));
    status(&mut w, CollectorState::Available, None);
    assert!(!w.draw(160, 40).has("No supported GPU or accelerator found"));
    // Without a device the detail pane carries it too, under its own title.
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0)]);
    let mut empty = world_of(b.g);
    empty.keys("7");
    let shot = empty.draw(160, 40);
    let (_, ty) = shot.at("╭ GPU detail");
    assert!(
        shot.line(ty + 1)
            .contains("No supported GPU or accelerator found"),
        "{}",
        shot.text()
    );
    assert_eq!(
        shot.text()
            .matches("No supported GPU or accelerator found")
            .count(),
        2
    );
}

#[test]
fn a_long_explanation_wraps_in_full_and_pushes_the_sections_down() {
    let long = "NVML could not be initialised because the driver library is older than the kernel module and several \
                devices answered with errors that rtop reports verbatim so that the cause can be found: end-of-explanation";
    let mut w = view(rich());
    status(&mut w, CollectorState::Degraded, Some(long));
    let shot = w.draw(100, 120);
    assert!(
        norm(&shot.text()).contains("end-of-explanation"),
        "{}",
        shot.text()
    );
    let (_, wy) = shot.at("⚠ NVML");
    let (_, ey) = shot.at("end-of-explanation");
    let (_, ly) = shot.at("Load");
    assert!(ey > wy, "the warning wraps onto several rows");
    assert!(ly > ey, "and the sections start below it");
    // Words wrap whole: five words of 50 cells take five rows of 98, not three.
    let words: Vec<String> = (0..5).map(|i| format!("{i}{}", "w".repeat(49))).collect();
    status(&mut w, CollectorState::Degraded, Some(&words.join(" ")));
    let shot = w.draw(100, 120);
    assert!(shot.has(&words[4]), "{}", shot.text());
    let mut w = view(rich());
    status(&mut w, CollectorState::Degraded, Some(long));
    let shot = w.draw(100, 120);
    // The detail is as tall as the sections and the wrapped warning need.
    let tall = shot
        .hits
        .iter()
        .find(|(_, h)| *h == Hit::Detail)
        .unwrap()
        .0
        .height;
    let mut plain = view(rich());
    status(&mut plain, CollectorState::Available, None);
    let base = plain
        .draw(100, 120)
        .hits
        .iter()
        .find(|(_, h)| *h == Hit::Detail)
        .unwrap()
        .0
        .height;
    assert_eq!(tall, base + (ey - wy + 1));
}

#[test]
fn nothing_of_the_detail_spills_below_its_pane_and_the_scroll_range_counts_the_warning() {
    let mut w = view(rich());
    status(
        &mut w,
        CollectorState::Degraded,
        Some("one line of warning"),
    );
    let shot = w.draw(100, 40);
    let detail = shot.hits.iter().find(|(_, h)| *h == Hit::Detail).unwrap().0;
    let below: String = (detail.y + detail.height..shot.height - 1)
        .map(|y| shot.line(y))
        .collect();
    for word in ["busy", "Load", "Memory", "free", "draw"] {
        assert!(!below.contains(word), "{word} spilled below the pane");
    }
    // The warning takes a row of the pane: one more row to scroll than without it.
    let scroll = |shot: &Shot| -> usize {
        let l = shot
            .lines()
            .into_iter()
            .find(|l| l.contains("J/K scroll"))
            .unwrap();
        l.split("J/K scroll 0/")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let with = scroll(&shot);
    status(&mut w, CollectorState::Available, None);
    assert_eq!(with, scroll(&w.draw(100, 40)) + 1);
}

#[test]
fn a_narrow_detail_clips_a_section_at_the_frame_not_one_cell_before_it() {
    let shot = view(rich()).draw(30, 60);
    let detail = shot.hits.iter().find(|(_, h)| *h == Hit::Detail).unwrap().0;
    let last = detail.x + detail.width - 2;
    let touching =
        (detail.y + 1..detail.y + detail.height - 1).any(|y| shot.buf[(last, y)].symbol() != " ");
    assert!(
        touching,
        "a row reaches the last cell inside the frame:\n{}",
        shot.text()
    );
}

#[test]
fn an_accelerator_with_no_memory_total_has_no_memory_graph() {
    let w = with_history(m(
        gpu_node("g0"),
        &[
            ("gpu_usage_percent", 5.0),
            ("vram_total_bytes", 0.0),
            ("vram_used_bytes", 0.0),
        ],
    ));
    let shot = w.draw(160, 60);
    assert!(
        shot.has("utilisation") && !shot.has("memory used"),
        "{}",
        shot.text()
    );
}

#[test]
fn sections_pack_into_the_fewest_rows_that_fit_at_every_width() {
    // (width of the terminal, height of the detail pane, section titles by their first three
    // letters at column@row of the pane, in column order)
    let expected: [(u16, u16, &str); 31] = [
        (
            30,
            56,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @1,51",
        ),
        (
            40,
            56,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @1,51",
        ),
        (
            50,
            56,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @1,51",
        ),
        (
            60,
            56,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @1,51",
        ),
        (
            70,
            56,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @1,51",
        ),
        (
            80,
            51,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @49,1 GT @49,5 Eng@49,8 Pow@49,15 Lin@49,19 Err@49,25 Con@49,31 Ide@49,34 Dri@49,39 Oth@49,44",
        ),
        (
            90,
            51,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @49,1 GT @49,5 Eng@49,8 Pow@49,15 Lin@49,19 Err@49,25 Con@49,31 Ide@49,34 Dri@49,39 Oth@49,44",
        ),
        (
            100,
            51,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@1,46 GT @49,1 GT @49,5 Eng@49,8 Pow@49,15 Lin@49,19 Err@49,25 Con@49,31 Ide@49,34 Dri@49,39 Oth@49,44",
        ),
        (
            110,
            46,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@1,37 Clo@49,1 GT @49,6 GT @49,10 Eng@49,13 Pow@49,20 Lin@49,24 Err@49,30 Con@49,36 Ide@49,39 Dri@81,1 Oth@81,6",
        ),
        (
            120,
            37,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@49,1 Clo@49,10 GT @49,15 GT @49,19 Eng@49,22 Pow@49,29 Lin@90,1 Err@90,7 Con@90,13 Ide@90,16 Dri@90,21 Oth@90,26",
        ),
        (
            130,
            37,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@49,1 Clo@49,10 GT @49,15 GT @49,19 Eng@49,22 Pow@49,29 Lin@90,1 Err@90,7 Con@90,13 Ide@90,16 Dri@90,21 Oth@90,26",
        ),
        (
            140,
            37,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@49,1 Clo@49,10 GT @49,15 GT @49,19 Eng@49,22 Pow@49,29 Lin@90,1 Err@90,7 Con@90,13 Ide@90,16 Dri@90,21 Oth@90,26",
        ),
        (
            150,
            37,
            "Loa@1,1 Mem@1,16 Pow@1,29 The@49,1 Clo@49,10 GT @49,15 GT @49,19 Eng@49,22 Pow@49,29 Lin@90,1 Err@90,7 Con@90,13 Ide@90,16 Dri@90,21 Oth@90,26",
        ),
        (
            160,
            29,
            "Loa@1,1 Mem@1,16 Pow@49,1 The@49,9 Clo@49,18 GT @49,23 GT @94,1 Eng@94,4 Pow@94,11 Lin@94,15 Err@94,21 Con@125,1 Ide@125,4 Dri@125,9 Oth@125,14",
        ),
        (
            170,
            29,
            "Loa@1,1 Mem@1,16 Pow@49,1 The@49,9 Clo@49,18 GT @49,23 GT @94,1 Eng@94,4 Pow@94,11 Lin@94,15 Err@94,21 Con@125,1 Ide@125,4 Dri@125,9 Oth@125,14",
        ),
        (
            180,
            29,
            "Loa@1,1 Mem@1,16 Pow@49,1 The@49,9 Clo@49,18 GT @49,23 GT @94,1 Eng@94,4 Pow@94,11 Lin@94,15 Err@94,21 Con@125,1 Ide@125,4 Dri@125,9 Oth@125,14",
        ),
        (
            190,
            24,
            "Loa@1,1 Mem@40,1 Pow@40,14 The@88,1 Clo@88,10 GT @88,15 GT @88,19 Eng@129,1 Pow@129,8 Lin@129,12 Err@129,18 Con@160,1 Ide@160,4 Dri@160,9 Oth@160,14",
        ),
        (
            200,
            24,
            "Loa@1,1 Mem@40,1 Pow@40,14 The@88,1 Clo@88,10 GT @88,15 GT @88,19 Eng@129,1 Pow@129,8 Lin@129,12 Err@129,18 Con@160,1 Ide@160,4 Dri@160,9 Oth@160,14",
        ),
        (
            210,
            22,
            "Loa@1,1 Mem@40,1 Pow@40,14 The@88,1 Clo@88,10 GT @88,15 GT @88,19 Eng@129,1 Pow@129,8 Lin@129,12 Err@160,1 Con@160,7 Ide@160,10 Dri@160,15 Oth@184,1",
        ),
        (
            220,
            20,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@88,9 Clo@133,1 GT @133,6 GT @133,10 Eng@133,13 Pow@165,1 Lin@165,5 Err@165,11 Con@165,17 Ide@189,1 Dri@189,6 Oth@189,11",
        ),
        (
            230,
            20,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@88,9 Clo@133,1 GT @133,6 GT @133,10 Eng@133,13 Pow@165,1 Lin@165,5 Err@165,11 Con@165,17 Ide@189,1 Dri@189,6 Oth@189,11",
        ),
        (
            240,
            20,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@88,9 Clo@133,1 GT @133,6 GT @133,10 Eng@133,13 Pow@165,1 Lin@165,5 Err@165,11 Con@165,17 Ide@189,1 Dri@189,6 Oth@189,11",
        ),
        (
            250,
            18,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@88,9 Clo@133,1 GT @133,6 GT @133,10 Eng@165,1 Pow@165,8 Lin@165,12 Err@196,1 Con@196,7 Ide@196,10 Dri@220,1 Oth@220,6",
        ),
        (
            260,
            18,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@88,9 Clo@133,1 GT @133,6 GT @133,10 Eng@165,1 Pow@165,8 Lin@165,12 Err@196,1 Con@196,7 Ide@196,10 Dri@220,1 Oth@220,6",
        ),
        (
            270,
            18,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@88,9 Clo@133,1 GT @133,6 GT @133,10 Eng@165,1 Pow@165,8 Lin@165,12 Err@196,1 Con@196,7 Ide@196,10 Dri@220,1 Oth@220,6",
        ),
        (
            280,
            16,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@133,1 Clo@133,10 GT @174,1 GT @174,5 Eng@174,8 Pow@205,1 Lin@205,5 Err@228,1 Con@228,7 Ide@228,10 Dri@252,1 Oth@252,6",
        ),
        (
            290,
            16,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@133,1 Clo@133,10 GT @174,1 GT @174,5 Eng@174,8 Pow@205,1 Lin@205,5 Err@228,1 Con@228,7 Ide@228,10 Dri@252,1 Oth@252,6",
        ),
        (
            300,
            16,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@133,1 Clo@133,10 GT @174,1 GT @174,5 Eng@174,8 Pow@205,1 Lin@205,5 Err@228,1 Con@228,7 Ide@228,10 Dri@252,1 Oth@252,6",
        ),
        (
            310,
            16,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@133,1 Clo@133,10 GT @174,1 GT @174,5 Eng@174,8 Pow@205,1 Lin@205,5 Err@228,1 Con@228,7 Ide@228,10 Dri@252,1 Oth@252,6",
        ),
        (
            320,
            16,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@133,1 Clo@133,10 GT @174,1 GT @174,5 Eng@174,8 Pow@205,1 Lin@205,5 Err@228,1 Con@228,7 Ide@228,10 Dri@252,1 Oth@252,6",
        ),
        (
            330,
            16,
            "Loa@1,1 Mem@40,1 Pow@88,1 The@133,1 Clo@133,10 GT @174,1 GT @174,5 Eng@174,8 Pow@205,1 Lin@205,5 Err@228,1 Con@228,7 Ide@228,10 Dri@252,1 Oth@252,6",
        ),
    ];
    for (w, pane_h, want) in expected {
        let shot = view(rich()).draw(w, 100);
        let (_, got_h, mut got) = placement(&shot);
        got.sort_by_key(|(t, x, y)| (*x, *y, t.clone()));
        let got: Vec<String> = got
            .iter()
            .map(|(t, x, y)| format!("{}@{x},{y}", &t[..t.len().min(3)]))
            .collect();
        assert_eq!(
            (got_h, got.join(" ")),
            (pane_h, want.to_owned()),
            "width {w}"
        );
    }
}

#[test]
fn a_short_history_pane_gives_each_graph_a_label_and_one_row_and_stops_when_it_runs_out() {
    let cases: [(u16, &[&str]); 4] = [
        (
            18,
            &[
                "╭ History ────────────────────────────────╮",
                "│utilisation 63.0%                        │",
                "│                                   ▅▁▅▂▇▄│",
                "│memory used 2.00 GiB                     │",
                "│                                    ▂▁▂ ▄│",
                "│                                         │",
            ],
        ),
        (
            21,
            &[
                "╭ History ────────────────────────────────╮",
                "│utilisation 63.0%                        │",
                "│                                   ▅▁▅▂▇▄│",
                "│memory used 2.00 GiB                     │",
                "│                                    ▂▁▂ ▄│",
                "│memory in use 1.00 MiB                   │",
                "│                                      █  │",
                "│                                         │",
            ],
        ),
        (
            24,
            &[
                "╭ History ────────────────────────────────╮",
                "│utilisation 63.0%                        │",
                "│                                   ▅▁▅▂▇▄│",
                "│memory used 2.00 GiB                     │",
                "│                                    ▂▁▂ ▄│",
                "│memory in use 1.00 MiB                   │",
                "│                                      █  │",
                "│buffers 2.00 MiB                         │",
                "│                                        █│",
            ],
        ),
        (
            27,
            &[
                "╭ History ────────────────────────────────╮",
                "│utilisation 63.0%                        │",
                "│                                   ▅▁▅▂▇▄│",
                "│memory used 2.00 GiB                     │",
                "│                                    ▂▁▂ ▄│",
                "│memory in use 1.00 MiB                   │",
                "│                                      █  │",
                "│buffers 2.00 MiB                         │",
                "│                                        █│",
                "│power 75.0 W                             │",
                "│                                      ▆▁▆│",
            ],
        ),
    ];
    for (rows, want) in cases {
        let shot = with_history(rich()).draw(160, rows);
        let (hx, hy) = shot.at("╭ History");
        let pane: Vec<String> = (hy..shot.height)
            .map(|y| {
                shot.line(y)
                    .chars()
                    .skip(usize::from(hx))
                    .collect::<String>()
            })
            .take_while(|l| !l.starts_with('╰'))
            .collect();
        assert_eq!(pane, want, "{rows} rows");
    }
}

#[test]
fn a_device_with_a_zero_memory_total_has_no_memory_graph_and_its_frame_stays_whole() {
    let shot = with_history(rich().metric("vram_total_bytes", Metric::f64(0.0))).draw(200, 100);
    assert!(
        shot.has("utilisation") && shot.has("memory in use"),
        "{}",
        shot.text()
    );
    assert!(!shot.has("memory used"), "{}", shot.text());
    // The pane's bottom border is not drawn over by what scrolls under it.
    let mut w = view(rich());
    status(
        &mut w,
        CollectorState::Degraded,
        Some("one line of warning"),
    );
    let shot = w.draw(100, 40);
    let detail = shot.hits.iter().find(|(_, h)| *h == Hit::Detail).unwrap().0;
    let edge: String = shot
        .line(detail.y + detail.height - 1)
        .chars()
        .skip(usize::from(detail.x))
        .take(usize::from(detail.width))
        .collect();
    assert!(edge.starts_with('╰') && edge.ends_with('╯'), "{edge}");
    assert!(
        edge.chars().all(|c| "╰─╯".contains(c)) || edge.contains("J/K"),
        "{edge}"
    );
}
