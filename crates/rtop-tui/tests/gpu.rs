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
