// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for system overviews that show
// where a machine is under strain for its clients. If your team needs
// expertise in operations dashboards then you can procure our services by
// sending an email to info@swedishembedded.com.

//! The overview: a card per subsystem with its headline, graph and detail
//! line, the insights beside or above the process table, the compact form
//! of small terminals and the reduced screen of emergency mode.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::layout::Rect;
use rtop_app::{Hit, View};
use rtop_core::{EntityId, EntityKind, Metric};
use rtop_tui::theme;

fn card(shot: &Shot, view: View) -> Rect {
    shot.hits
        .iter()
        .find(|(r, h)| *h == Hit::Tab(view) && r.height > 1)
        .map(|(r, _)| *r)
        .unwrap_or_else(|| panic!("no {view:?} card:\n{}", shot.text()))
}

#[test]
fn every_card_names_its_subsystem_and_summarises_it() {
    let shot = machine(&[]).draw(200, 50);
    for title in [
        " 2  CPU ",
        " 3  Memory ",
        " 4  Storage ",
        " 5  Network ",
        " 7  GPU ",
        " 6  Containers ",
        " 9  Sensors & power ",
        " 8  Security ",
    ] {
        assert!(shot.has(&format!("╭{title}")), "{title}\n{}", shot.text());
    }
    for want in [
        "40.0%",
        "load 1.50 · cpus 4 · wait 12.0%",
        "62.5%",
        "avail 2.79 GiB · of 7.45 GiB",
        "swap 40.0% · in 10.0/s · psi 1.0%",
        "977 KiB/s r · 1.91 MiB/s w",
        "busiest sda 80.0% · / 70% full",
        "↓ 2.86 MiB/s  ↑ 3.81 MiB/s",
        "tcp 12 · listen 3 · retrans 5.0/s",
        "55.0%",
        "Demo Card",
        "1.00 GiB",
        "2 running",
        "top web · cpu 12.0% · mem 256 MiB",
        "71°C",
        "cpu 33.0 W · battery 80% Charging",
        "4 events/min",
        "conntrack 100 · drops 0.0/s",
    ] {
        assert!(shot.has(want), "{want}\n{}", shot.text());
    }
    // A remote node's accelerator belongs to the Nodes view, not this machine's card.
    assert!(!shot.has("Remote Card"));
    // The card is one click target; the badge on its title is drawn as a key.
    let cpu = card(&shot, View::Cpu);
    assert_eq!(
        shot.hits.at(cpu.x + 3, cpu.y + 2),
        Some(&Hit::Tab(View::Cpu))
    );
    let (x, y) = shot.at("╭ 2 ");
    assert_eq!(shot.bg(x + 2, y), theme::DIM);
}

#[test]
fn headline_colours_follow_the_level_of_what_they_show() {
    let shot = machine(&[("cpu_usage_percent", 85.0)]).draw(200, 50);
    assert_eq!(shot.fg_of("85.0%"), theme::BAD);
    assert_eq!(shot.fg_of("62.5%"), theme::WARN);
    let gpu = card(&shot, View::Gpu);
    assert_eq!(
        shot.fg(gpu.x + 1, gpu.y + 1),
        theme::MAGENTA,
        "the headline"
    );
    assert_eq!(
        shot.fg_of("55.0% 1.00"),
        theme::WARN,
        "the accelerator's own line"
    );
    assert_eq!(shot.fg_of("2 running"), theme::ACCENT);
    assert_eq!(shot.fg_of("71°C"), theme::WARN);
    assert_eq!(shot.fg_of("4 events/min"), theme::WARN);
    assert_eq!(shot.fg_of("977 KiB/s r"), theme::CYAN);
    assert_eq!(shot.fg_of("↓ 2.86"), theme::GOOD);
    // Details carry their own colours: the swap share and the mount fullness.
    assert_eq!(shot.fg_of("40.0% · in"), theme::GOOD);
    assert_eq!(shot.fg_of("70% full"), theme::WARN);
    let (x, y) = shot.at("wait ");
    assert_eq!(shot.fg(x + 5, y), theme::GOOD);
    let shot = machine(&[("psi_cpu_some_avg10", 20.0)]).draw(200, 50);
    let (x, y) = shot.at("wait ");
    assert_eq!(
        shot.fg(x + 5, y),
        theme::WARN,
        "waiting counts three times as much as busy"
    );
    // No security events is calm.
    let shot = machine(&[("security_events_per_minute", 0.0)]).draw(200, 50);
    assert_eq!(shot.fg_of("0 events/min"), theme::GOOD);
    let hot = machine(&[("temperature_max_celsius", 95.0)]).draw(200, 50);
    assert_eq!(hot.fg_of("95°C"), theme::BAD);
}

#[test]
fn a_battery_whose_charge_is_unknown_says_so_without_a_percent_sign() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        process(1, "init", 1.0),
        nu(EntityKind::Battery, "BAT0").text("status", "Discharging"),
    ]);
    let shot = world_of(b.g).draw(200, 50);
    assert!(shot.has("battery N/A Discharging"), "{}", shot.text());
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        process(1, "init", 1.0),
        nu(EntityKind::Battery, "BAT0")
            .metric("capacity_percent", Metric::f64(80.6))
            .text("status", "Charging"),
    ]);
    assert!(world_of(b.g).draw(200, 50).has("battery 81% Charging"));
}

#[test]
fn the_gpu_card_headline_is_this_machines_busiest_accelerator() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        process(1, "init", 1.0),
        nu(EntityKind::Gpu, "local")
            .text("name", "Local Card")
            .metric("gpu_usage_percent", Metric::f64(12.0)),
        nu(EntityKind::Gpu, "n2/0")
            .text("name", "Remote Card")
            .attr("node", "n2")
            .metric("gpu_usage_percent", Metric::f64(97.0)),
    ]);
    let shot = world_of(b.g).draw(200, 50);
    assert!(shot.has("12.0%"), "{}", shot.text());
    assert!(!shot.has("97.0%"), "{}", shot.text());
}

#[test]
fn cards_for_what_a_machine_lacks_say_so() {
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0)]);
    let shot = world_of(b.g).draw(200, 50);
    for want in [
        "no accelerator found",
        "none",
        "no container cgroups found",
        "N/A r · N/A w",
        "↓ N/A  ↑ N/A",
        "busiest — · / N/A",
        "battery — ",
    ] {
        assert!(shot.has(want), "{want}\n{}", shot.text());
    }
    assert_eq!(shot.fg_of("none"), theme::ACCENT);
    assert_eq!(shot.fg_of("N/A"), theme::FAINT);
    // The colour of nothing is the faint one; a host that reports nothing at all too.
    let shot = world_of(rtop_core::SystemGraph::default()).draw(200, 50);
    assert!(shot.has("N/A"));
    assert!(shot.has("╭ 2  CPU "));
}

#[test]
fn a_container_with_no_state_counts_as_running() {
    let shot = machine(&[]).draw(200, 50);
    assert!(
        shot.has("2 running"),
        "web is running, cache has no state, db exited"
    );
}

#[test]
fn the_card_grid_adapts_columns_and_height_to_the_terminal() {
    let w = machine(&[]);
    // Four cards to a row from 100 columns, two below.
    let shot = w.draw(100, 42);
    let cpu = card(&shot, View::Cpu);
    assert_eq!(card(&shot, View::Memory).y, cpu.y);
    assert_eq!(card(&shot, View::Network).y, cpu.y);
    assert_eq!(card(&shot, View::Gpu).y, cpu.y + cpu.height);
    let shot = w.draw(99, 42);
    let cpu = card(&shot, View::Cpu);
    assert_eq!(card(&shot, View::Memory).y, cpu.y);
    assert_eq!(card(&shot, View::Storage).y, cpu.y + cpu.height);
    // Taller terminals make taller cards: 5, 7 then 8 rows.
    for (rows, height) in [(30, 5), (31, 5), (32, 7), (41, 7), (42, 8)] {
        let shot = w.draw(120, rows);
        assert_eq!(card(&shot, View::Cpu).height, height, "{rows} rows");
    }
    // A short terminal shows as many rows of cards as leave room for the table.
    let shot = w.draw(100, 20);
    assert_eq!(card(&shot, View::Cpu).height, 5);
    let shot = w.draw(99, 42);
    assert!(
        shot.hits
            .iter()
            .any(|(r, h)| *h == Hit::Tab(View::Security) && r.height > 1)
    );
    let shot = w.draw(99, 22);
    assert!(
        shot.hits
            .iter()
            .all(|(r, h)| *h != Hit::Tab(View::Security) || r.height == 1)
    );
    // The table always keeps a few rows.
    for h in [18, 20, 24, 30, 50] {
        let shot = w.draw(120, h + 2);
        let table = shot.hits.panel_rect(rtop_app::Panel::Processes).unwrap();
        assert!(table.height >= 4, "{h}: {table:?}");
    }
}

#[test]
fn small_terminals_get_one_line_per_resource_above_the_table() {
    let w = machine(&[]);
    for (cols, rows) in [(100, 17), (59, 40)] {
        let shot = w.draw(cols, rows);
        assert!(
            shot.line(1).starts_with("CPU     40.0%"),
            "{}",
            shot.line(1)
        );
        assert!(shot.line(2).starts_with("Memory  62.5%"));
        assert!(
            shot.line(3)
                .starts_with("Storage 977 KiB/s r · 1.91 MiB/s w")
        );
        assert!(
            shot.line(4)
                .starts_with("Network ↓ 2.86 MiB/s  ↑ 3.81 MiB/s")
        );
        assert!(shot.line(5).starts_with("╭ Processes"));
        assert!(!shot.has("GPU"), "only the first four");
        assert_eq!(shot.fg_of("40.0%"), theme::GOOD);
        assert_eq!(shot.fg_of("CPU"), theme::DIM);
    }
    // 60 columns and 18 rows of room is the smallest full overview.
    assert!(w.draw(60, 20).has("╭ 2  CPU"));
    assert!(!w.draw(60, 19).has("╭ 2  CPU"));
    assert!(!w.draw(59, 20).has("╭ 2  CPU"));
}

#[test]
fn insights_sit_beside_the_table_on_wide_terminals_and_above_it_otherwise() {
    let w = machine(&[
        ("swap_used_bytes", 9e8),
        ("swap_in_pages_per_second", 100.0),
        ("psi_memory_full_avg10", 3.0),
        ("tcp_retransmits_per_second", 60.0),
    ]);
    // Beside: all of them in a titled panel.
    let shot = w.draw(160, 50);
    assert!(shot.has("╭ Insights "));
    for want in [
        "▲ Swap 90% occupied and actively paging",
        "▲ All runnable tasks stalled on memory 3.0%",
        "● 60 TCP retransmissions/s",
        "ℹ 4 security-related kernel events",
    ] {
        assert!(shot.has(want), "{want}\n{}", shot.text());
    }
    assert_eq!(shot.fg_of("▲"), theme::BAD);
    assert_eq!(shot.fg_of("●"), theme::WARN);
    assert_eq!(shot.fg_of("ℹ"), theme::ACCENT);
    let table = shot.hits.panel_rect(rtop_app::Panel::Processes).unwrap();
    assert!(table.width < 160 && table.width > 80, "{table:?}");
    // Narrower than 140 columns: the two most important above the table.
    let shot = w.draw(139, 50);
    assert!(!shot.has("Insights"));
    assert!(shot.has("▲ Swap 90%") && shot.has("▲ All runnable"));
    assert!(!shot.has("TCP retransmissions"), "only two lines");
    assert_eq!(
        shot.hits
            .panel_rect(rtop_app::Panel::Processes)
            .unwrap()
            .width,
        139
    );
    // Wide, but nothing to say: the table has the whole width and no panel is drawn.
    let quiet = machine(&[
        ("security_events_per_minute", 0.0),
        ("tcp_retransmits_per_second", 0.0),
    ]);
    let shot = quiet.draw(200, 50);
    assert!(!shot.has("Insights"));
    assert_eq!(
        shot.hits
            .panel_rect(rtop_app::Panel::Processes)
            .unwrap()
            .width,
        200
    );
    // One insight above the table takes one line.
    let one = machine(&[
        ("security_events_per_minute", 1.0),
        ("tcp_retransmits_per_second", 0.0),
    ]);
    let shot = one.draw(120, 50);
    assert!(shot.has("ℹ 1 security-related"));
    let table = shot.hits.panel_rect(rtop_app::Panel::Processes).unwrap();
    let none = quiet
        .draw(120, 50)
        .hits
        .panel_rect(rtop_app::Panel::Processes)
        .unwrap();
    assert_eq!(table.y, none.y + 1);
}

#[test]
fn emergency_mode_shows_a_minimal_summary_and_the_process_table() {
    let mut w = machine(&[("psi_io_some_avg10", 2.0), ("processes_blocked", 3.0)]);
    w.s.emergency = true;
    let shot = w.draw(120, 30);
    assert!(
        shot.line(1)
            .starts_with("EMERGENCY MODE — minimal collection; press ! to restore")
    );
    assert_eq!(shot.fg_of("EMERGENCY MODE"), theme::BAD);
    let l = shot.line(2);
    for want in [
        "cpu 40.0%",
        "load 1.50",
        "mem 62.5%",
        "avail 2.79 GiB",
        "psi cpu/mem/io 12.0% / 1.0% / 2.0%",
        "blocked 3",
    ] {
        assert!(l.contains(want), "{want}: {l}");
    }
    assert!(shot.line(3).starts_with("╭ Processes"));
    assert!(!shot.has("╭ 2  CPU"), "no cards");
    // Missing numbers are N/A, not zero.
    let mut b = Build::new();
    b.nodes(vec![host(), process(1, "init", 1.0)]);
    let mut w = world_of(b.g);
    w.s.emergency = true;
    assert!(
        w.draw(120, 30)
            .line(2)
            .contains("psi cpu/mem/io N/A / N/A / N/A")
    );
}

#[test]
fn card_graphs_follow_their_history_and_cards_without_one_start_their_lines_under_the_headline() {
    let mut w = machine(&[]);
    w.clear_history();
    let host = EntityId::host();
    w.history(
        &host,
        "cpu_usage_percent",
        &[Some(10.0), Some(100.0), Some(100.0)],
    );
    let shot = w.draw(200, 50);
    let cpu = card(&shot, View::Cpu);
    let rows: Vec<String> = (cpu.y + 1..cpu.y + cpu.height - 1)
        .map(|y| {
            shot.line(y)
                .chars()
                .skip(usize::from(cpu.x) + 1)
                .take(usize::from(cpu.width) - 2)
                .collect()
        })
        .collect();
    // Headline, then the graph filling the space the lines leave, newest sample at the right.
    assert!(rows[0].starts_with("40.0%"));
    assert!(
        rows[1..rows.len() - 1].iter().any(|r| r.ends_with('█')),
        "{rows:#?}"
    );
    assert!(rows.last().unwrap().starts_with("load 1.50"));
    let top = rows.iter().position(|r| r.ends_with('█')).unwrap();
    assert_eq!(
        shot.fg(cpu.x + cpu.width - 2, cpu.y + 1 + top as u16),
        theme::BAD
    );
    // Cards with no history put their lines directly under the headline.
    for (view, head, next) in [
        (View::Containers, "2 running", "top web"),
        (View::Security, "4 events/min", "conntrack 100"),
    ] {
        let c = card(&shot, view);
        assert!(shot.line(c.y + 1).contains(head), "{view:?}");
        assert!(
            shot.line(c.y + 2).contains(next),
            "{view:?}: {}",
            shot.line(c.y + 2)
        );
    }
}

/// The inside of `card`, row by row.
fn rows_of(shot: &Shot, c: ratatui::layout::Rect) -> Vec<String> {
    (c.y + 1..c.y + c.height - 1)
        .map(|y| {
            shot.line(y)
                .chars()
                .skip(usize::from(c.x) + 1)
                .take(usize::from(c.width) - 2)
                .collect()
        })
        .collect()
}

#[test]
fn a_card_fills_the_space_between_its_headline_and_its_lines_with_its_graph() {
    let mut w = machine(&[]);
    w.clear_history();
    let host = EntityId::host();
    w.history(&host, "cpu_usage_percent", &[Some(100.0), Some(100.0)]);
    w.history(
        &host,
        "memory_used_percent",
        &[Some(10.0), Some(20.0), Some(40.0)],
    );
    w.history(
        &host,
        "disk_read_bytes_per_second",
        &[Some(10.0), Some(20.0), Some(40.0)],
    );
    w.history(
        &host,
        "disk_write_bytes_per_second",
        &[Some(10.0), Some(20.0), Some(0.0)],
    );
    w.history(
        &host,
        "network_rx_bytes_per_second",
        &[Some(5.0), Some(5.0)],
    );
    let shot = w.draw(200, 50);
    // CPU: one line below the graph; the graph reaches down to it and not into it.
    let rows = rows_of(&shot, card(&shot, View::Cpu));
    assert!(rows[0].starts_with("40.0%"));
    assert!(rows[rows.len() - 2].ends_with("██"), "{rows:#?}");
    assert!(rows[rows.len() - 1].starts_with("load 1.50"));
    assert!(
        !rows[rows.len() - 1].contains('█'),
        "the line row holds no graph: {rows:#?}"
    );
    // Memory: two lines, one under the other.
    let rows = rows_of(&shot, card(&shot, View::Memory));
    assert!(rows[rows.len() - 2].starts_with("avail "), "{rows:#?}");
    assert!(rows[rows.len() - 1].starts_with("swap "), "{rows:#?}");
    // Fixed scale of 100 %: 10, 20 and 40 % of a three-row graph; 40 % is a full row and two eighths.
    let n = rows.len();
    assert!(rows[n - 3].ends_with("▂▅█"), "{rows:#?}");
    assert!(
        rows[n - 4].ends_with('▂') && !rows[n - 4].ends_with("█"),
        "{rows:#?}"
    );
    // Storage: read plus write, on the scale of their largest sum (40): 20, 40, 40.
    let rows = rows_of(&shot, card(&shot, View::Storage));
    let graph_rows = &rows[1..rows.len() - 1];
    assert!(
        graph_rows[0].ends_with("██"),
        "the last two sums reach the top: {rows:#?}"
    );
    assert!(!graph_rows[0].ends_with("███"));
    assert!(graph_rows.last().unwrap().ends_with("███"), "{rows:#?}");
    // Network: a series without a fixed scale fills its height at its own maximum.
    let rows = rows_of(&shot, card(&shot, View::Network));
    assert!(rows[1].ends_with("██"), "{rows:#?}");
}

#[test]
fn a_card_with_more_lines_than_rows_stays_inside_its_frame() {
    let mut b = Build::new();
    let mut v = vec![host(), process(1, "init", 1.0)];
    for i in 0..8 {
        v.push(
            nu(EntityKind::Gpu, &format!("g{i}"))
                .text("name", &format!("Card number {i}"))
                .metric("gpu_usage_percent", Metric::f64(10.0)),
        );
    }
    b.nodes(v);
    let w = world_of(b.g);
    let shot = w.draw(200, 50);
    let c = card(&shot, View::Gpu);
    let bottom = shot.line(c.y + c.height - 1);
    let edge: String = bottom
        .chars()
        .skip(usize::from(c.x))
        .take(usize::from(c.width))
        .collect();
    assert!(
        edge.starts_with('╰')
            && edge.ends_with('╯')
            && edge.chars().skip(1).take(10).all(|ch| ch == '─'),
        "{edge}"
    );
    let rows = rows_of(&shot, c);
    assert!(rows.iter().any(|r| r.contains("Card number 0")));
    assert!(
        !rows.iter().any(|r| r.contains("Card number 7")),
        "the rest do not fit"
    );
}

#[test]
fn the_busiest_of_a_kind_is_a_measured_one_whichever_comes_first() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        process(1, "init", 1.0),
        nu(EntityKind::BlockDevice, "sda"),
        nu(EntityKind::BlockDevice, "sdb").metric("utilization_percent", Metric::f64(0.0)),
    ]);
    let shot = world_of(b.g).draw(200, 50);
    let storage = rows_of(&shot, card(&shot, View::Storage));
    assert!(
        storage.iter().any(|r| r.contains("busiest sdb 0.0%")),
        "{storage:#?}"
    );
}

#[test]
fn the_busiest_of_a_kind_is_a_measured_one_even_when_the_last_has_no_measurement() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        process(1, "init", 1.0),
        nu(EntityKind::Gpu, "ga")
            .text("name", "Idle Card")
            .metric("gpu_usage_percent", Metric::f64(0.0)),
        nu(EntityKind::Gpu, "gb").text("name", "Unknown Card"),
        nu(EntityKind::Container, "ca")
            .text("name", "idle-box")
            .metric("cpu_usage_percent", Metric::f64(0.0)),
        nu(EntityKind::Container, "cb").text("name", "unknown-box"),
        nu(EntityKind::BlockDevice, "sda").metric("utilization_percent", Metric::f64(0.0)),
        nu(EntityKind::BlockDevice, "sdb"),
    ]);
    let shot = world_of(b.g).draw(200, 50);
    let gpu = rows_of(&shot, card(&shot, View::Gpu));
    assert!(gpu[0].starts_with("0.0%"), "{gpu:#?}");
    let containers = rows_of(&shot, card(&shot, View::Containers));
    assert!(
        containers.iter().any(|r| r.contains("top idle-box")),
        "{containers:#?}"
    );
    let storage = rows_of(&shot, card(&shot, View::Storage));
    assert!(
        storage.iter().any(|r| r.contains("busiest sda 0.0%")),
        "{storage:#?}"
    );
}

#[test]
fn swap_that_does_not_exist_is_not_a_percentage() {
    let shot = machine(&[("swap_total_bytes", 0.0), ("swap_used_bytes", 0.0)]).draw(200, 50);
    assert!(shot.has("swap N/A"), "{}", shot.text());
}
