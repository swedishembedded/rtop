// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for resource summaries that tell
// operators where a machine is limited for its clients. If your team needs
// expertise in systems performance dashboards then you can procure our
// services by sending an email to info@swedishembedded.com.

//! The summary blocks and table layouts of the memory, storage, network,
//! security and workload views, and how they adapt to the terminal.

#[allow(dead_code)]
mod common;

use common::*;
use rtop_app::Panel;
use rtop_core::{EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric};
use rtop_tui::theme;
use rtop_tui::widgets::bar_text;

fn on(shot: &Shot, needle: &str) -> bool {
    shot.has(needle)
}

#[test]
fn the_memory_view_draws_each_share_of_ram_as_a_bar_with_its_size() {
    let mut w = machine(&[
        ("memory_cached_bytes", 2e9),
        ("memory_anon_bytes", 1e9),
        ("memory_slab_unreclaimable_bytes", 2e8),
        ("memory_used_bytes", 4e9),
        ("swap_out_pages_per_second", 20.0),
        ("major_faults_per_second", 3.0),
        ("direct_reclaim_pages_per_second", 150.0),
        ("psi_memory_full_avg10", 0.0),
    ]);
    w.keys("3");
    let shot = w.draw(160, 40);
    assert!(shot.line(1).starts_with("╭ Memory "));
    let row = |label: &str| {
        let (x, y) = shot.at(&format!("│{label}"));
        shot.line(y)
            .chars()
            .skip(usize::from(x) + 13)
            .collect::<String>()
    };
    // The bar is a third of the width, at most 40 cells.
    let used = row("used ");
    assert!(used.starts_with(&bar_text(Some(50.0), 40)), "{used}");
    assert!(
        used[used.find(' ').unwrap()..].contains("3.73 GiB"),
        "{used}"
    );
    assert!(row("available").starts_with(&bar_text(Some(37.5), 40)));
    assert!(row("page cache").starts_with(&bar_text(Some(25.0), 40)));
    assert!(row("anonymous").starts_with(&bar_text(Some(12.5), 40)));
    assert!(row("kernel slab").starts_with(&bar_text(Some(2.5), 40)));
    assert!(row("swap used").starts_with(&bar_text(Some(40.0), 40)));
    for want in [
        "swap in 10.0/s · out 20.0/s · major faults 3.0/s",
        "direct reclaim 150/s · PSI some 1.0% · full 0.0%",
    ] {
        assert!(on(&shot, want), "{want}\n{}", shot.text());
    }
    // Plain colours for the categories, load lanes for the totals.
    let (x, y) = shot.at("│available");
    assert_eq!(shot.fg(x + 13, y), theme::GOOD);
    let (x, y) = shot.at("│page cache");
    assert_eq!(shot.fg(x + 13, y), theme::CYAN);
    let (x, y) = shot.at("│anonymous");
    assert_eq!(shot.fg(x + 13, y), theme::MAGENTA);
    let (x, y) = shot.at("│kernel slab");
    assert_eq!(shot.fg(x + 13, y), theme::WARN);
    // The bar is narrower on small terminals and never below ten cells.
    let narrow = w.draw(60, 40);
    let (x, y) = narrow.at("│used");
    let rest: String = narrow.line(y).chars().skip(usize::from(x) + 13).collect();
    assert!(rest.starts_with(&bar_text(Some(50.0), 20)), "{rest}");
    let tiny = w.draw(30, 40);
    let (x, y) = tiny.at("│used");
    let rest: String = tiny.line(y).chars().skip(usize::from(x) + 13).collect();
    assert!(rest.starts_with(&bar_text(Some(50.0), 10)), "{rest}");
}

#[test]
fn memory_without_a_total_shows_empty_bars_and_unknown_sizes_as_na() {
    let view = |metrics: &[(&'static str, f64)]| {
        let mut b = Build::new();
        b.nodes(vec![host_with(metrics), process(1, "init", 1.0)]);
        let mut w = world_of(b.g);
        w.keys("3");
        w.draw(160, 40)
    };
    // A total of zero is no total either.
    let zero = view(&[("memory_used_bytes", 5e9), ("memory_total_bytes", 0.0)]);
    let shot = view(&[("memory_used_bytes", 5e9)]);
    for shot in [&zero, &shot] {
        let (x, y) = shot.at("│used");
        let used: String = shot.line(y).chars().skip(usize::from(x) + 13).collect();
        assert!(
            used.starts_with(&bar_text(Some(0.0), 40)),
            "no share without a total: {used}"
        );
        assert!(used.contains("4.66 GiB"));
    }
    let (x, y) = shot.at("│available");
    let l: String = shot.line(y).chars().skip(usize::from(x) + 13).collect();
    assert!(l.trim_start_matches('·').trim().starts_with("N/A"), "{l}");
    // Swap without a total is unknown, not zero.
    let (x, y) = shot.at("│swap used");
    let l: String = shot.line(y).chars().skip(usize::from(x) + 13).collect();
    assert!(l.contains("N/A"), "{l}");
}

#[test]
fn swap_is_a_share_of_its_own_total_and_empty_swap_is_not_a_share() {
    let swap = |used: f64, total: f64| {
        let mut w = machine(&[("swap_used_bytes", used), ("swap_total_bytes", total)]);
        w.keys("3");
        let shot = w.draw(160, 40);
        let (x, y) = shot.at("│swap used");
        shot.line(y)
            .chars()
            .skip(usize::from(x) + 13)
            .collect::<String>()
    };
    assert!(swap(5e8, 1e9).starts_with(&bar_text(Some(50.0), 40)));
    assert!(swap(0.0, 0.0).starts_with(&bar_text(None, 40)));
    assert!(swap(5e8, 0.0).starts_with(&bar_text(None, 40)));
    let none = swap(0.0, 0.0);
    assert!(none.contains("0 B"), "{none}");
}

#[test]
fn the_memory_view_adds_only_the_insights_about_memory() {
    let mut w = machine(&[
        ("psi_memory_full_avg10", 3.0),
        ("tcp_retransmits_per_second", 60.0),
        ("swap_used_bytes", 5e8),
    ]);
    w.keys("3");
    let shot = w.draw(200, 40);
    assert!(
        on(&shot, "▲ All runnable tasks stalled on memory 3.0%"),
        "{}",
        shot.text()
    );
    assert!(!on(&shot, "TCP retransmissions"));
    assert!(!on(&shot, "kernel events"));
    // A swap insight is a memory insight too.
    let mut w = machine(&[("swap_used_bytes", 9e8), ("swap_in_pages_per_second", 1.0)]);
    w.keys("3");
    assert!(on(
        &w.draw(200, 40),
        "ℹ Swap 90% occupied but only 1 pages/s swapped in"
    ));
}

#[test]
fn the_memory_summary_takes_half_the_view_at_most_and_the_table_the_rest() {
    let mut w = machine(&[]);
    w.keys("3");
    for h in [14, 20, 40, 60] {
        let shot = w.draw(160, h);
        let table = shot.hits.panel_rect(Panel::Processes).unwrap();
        assert!(table.height >= 4, "{h}: {table:?}");
        assert!(shot.line(1).starts_with("╭ Memory "));
    }
    let small = w.draw(160, 14);
    assert!(
        small.line(6).contains('╰') || small.line(7).contains('╰'),
        "{}",
        small.text()
    );
}

#[test]
fn storage_and_the_other_two_table_views_split_their_height_by_a_fixed_proportion() {
    let mut w = machine(&[]);
    w.add(
        vec![
            nu(EntityKind::Container, "extra").text("name", "extra"),
            nu(EntityKind::Service, "svc").text("name", "svc.service"),
            nu(EntityKind::Sensor, "s0")
                .text("name", "cpu temp")
                .text("unit", "celsius"),
        ],
        vec![],
    );
    // Storage keeps its summary from 24 rows of body, and not below.
    w.keys("4");
    assert!(
        w.draw(100, 26).has("╭ Storage "),
        "{}",
        w.draw(100, 26).text()
    );
    assert!(!w.draw(100, 25).has("╭ Storage "));
    let shot = w.draw(100, 40);
    for want in [
        "read 977 KiB/s · write 1.91 MiB/s",
        "I/O pressure N/A · full N/A · blocked tasks N/A",
        "Latency and busy time are block-layer accounting",
    ] {
        assert!(on(&shot, want), "{want}\n{}", shot.text());
    }
    let (devices, mounts) = (
        shot.hits.panel_rect(Panel::BlockDevices).unwrap(),
        shot.hits.panel_rect(Panel::Mounts).unwrap(),
    );
    assert_eq!(devices.y + devices.height, mounts.y);
    assert_eq!(shot.fg_of("Latency"), theme::FAINT);
    // The workload view: containers above, a row of tabs, and the tab shown below it.
    w.keys("6");
    let shot = w.draw(100, 40);
    let (a, b) = (
        shot.hits.panel_rect(Panel::Containers).unwrap(),
        shot.hits.panel_rect(Panel::Compose).unwrap(),
    );
    assert!(a.height > b.height, "{a:?} {b:?}");
    assert_eq!(a.y + a.height + 1, b.y, "the tab row lies between them");
    assert!(shot.has(" Compose   Services   Images   Volumes   Networks "));
    assert!(!shot.has("Storage"));
    // The sensor view has no summary, only its two tables, 60 / 40.
    w.keys("9");
    let shot = w.draw(100, 40);
    let (a, b) = (
        shot.hits.panel_rect(Panel::Sensors).unwrap(),
        shot.hits.panel_rect(Panel::Batteries).unwrap(),
    );
    assert!(a.height > b.height && a.y + a.height == b.y);
}

#[test]
fn the_network_view_adds_a_fabric_line_only_for_fabric_hosts_and_adapts_to_width_and_height() {
    let mut w = machine(&[]);
    w.keys("5");
    let shot = w.draw(200, 40);
    assert!(shot.has("╭ Network "), "{}", shot.text());
    for want in [
        "↓ 2.86 MiB/s · ↑ 3.81 MiB/s",
        "established 12 · listening 3 · time-wait N/A · udp N/A · unix N/A",
        "retransmits 5.0/s · failed opens N/A · udp errors N/A",
    ] {
        assert!(shot.has(want), "{want}\n{}", shot.text());
    }
    assert!(!shot.has("fabric"));
    let mut f = machine(&[
        ("fabric_rx_bytes_per_second", 2048.0),
        ("fabric_tx_bytes_per_second", 1024.0),
    ]);
    f.keys("5");
    assert!(f.draw(200, 40).has("fabric ↓ 2.00 KiB/s · ↑ 1.00 KiB/s"));
    // The summary needs 26 rows of body.
    assert!(w.draw(120, 28).has("╭ Network "));
    assert!(!w.draw(120, 27).has("╭ Network "));
    // Narrow: communication, then sockets, then the interfaces under their
    // tab row (shared with RDMA); wide: communication and sockets side by
    // side above the tabbed interfaces.
    let rect = |s: &Shot, p| s.hits.panel_rect(p).unwrap();
    let narrow = w.draw(139, 50);
    let (c, s, i) = (
        rect(&narrow, Panel::Communication),
        rect(&narrow, Panel::Sockets),
        rect(&narrow, Panel::Interfaces),
    );
    assert_eq!(c.width, 139);
    assert!(c.y < s.y && s.y + s.height + 1 == i.y && s.width == 139);
    assert!(narrow.has(" Interfaces   RDMA "), "{}", narrow.text());
    let wide = w.draw(140, 50);
    let (c, s, i) = (
        rect(&wide, Panel::Communication),
        rect(&wide, Panel::Sockets),
        rect(&wide, Panel::Interfaces),
    );
    assert_eq!(c.y, s.y);
    assert_eq!(c.x + c.width, s.x);
    assert_eq!(i.width, 140);
    assert!(i.y > c.y + c.height - 1);
}

#[test]
fn the_security_view_summarises_events_firewall_conntrack_and_rtop_itself() {
    let mut w = machine(&[
        ("oom_kills_total", 2.0),
        ("security_events_total", 10.0),
        ("firewall_packets_per_second", 120.0),
        ("firewall_drop_packets_per_second", 5.0),
        ("firewall_counted_rules", 7.0),
        ("firewall_rules", 9.0),
        ("conntrack_max", 1000.0),
        ("conntrack_invalid_per_second", 0.0),
        ("rtop_cpu_percent", 1.5),
        ("rtop_rss_bytes", 52_428_800.0),
        ("rtop_nice", -10.0),
    ]);
    w.keys("8");
    let shot = w.draw(140, 40);
    for want in [
        "╭ Security & telemetry health ",
        "security events/min 4 · since start 10 · OOM kills 2",
        "firewall matches 120/s · drops 5.0/s · counted rules 7 of 9",
        "conntrack 100 · of 1000 · drops 0.0/s · invalid 0.0/s",
        "rtop itself 1.5% CPU · 50.0 MiB RSS · nice -10",
        "Observation only: rtop never changes audit, logging or firewall configuration.",
        "Security & kernel events",
        "Firewall rules",
        "Telemetry sources",
    ] {
        assert!(shot.has(want), "{want}\n{}", shot.text());
    }
    assert_eq!(shot.fg_of("Observation only"), theme::FAINT);
    // Missing numbers are not zeros.
    let mut bare = world_of({
        let mut b = Build::new();
        b.nodes(vec![host(), process(1, "init", 1.0)]);
        b.g
    });
    bare.keys("8");
    let shot = bare.draw(140, 40);
    assert!(shot.has("counted rules N/A of N/A"));
    assert!(shot.has("rtop itself N/A CPU · N/A RSS · nice N/A"));
    // The summary needs 28 rows of body and takes seven.
    assert!(w.draw(140, 30).has("Observation only"));
    assert!(!w.draw(140, 29).has("Observation only"));
    let with = w.draw(140, 30).hits.panel_rect(Panel::Events).unwrap();
    let without = w.draw(140, 29).hits.panel_rect(Panel::Events).unwrap();
    assert_eq!(with.y, without.y + 7);
}

#[test]
fn the_nodes_view_lists_the_job_nodes_and_their_accelerators() {
    let mut w = machine(&[]);
    w.add(
        vec![
            nu(EntityKind::ClusterNode, "n1")
                .text("name", "n1")
                .attr("local", true),
            nu(EntityKind::ClusterNode, "n2")
                .text("name", "n2")
                .text("agent", "streaming"),
        ],
        vec![],
    );
    w.keys("c");
    let shot = w.draw(160, 40);
    assert!(shot.has("╭ Slurm job nodes 2 "), "{}", shot.text());
    assert!(shot.has("n1 (here)") && shot.has("n2"));
    assert!(shot.has("GPUs & accelerators"));
    let (a, b) = (
        shot.hits.panel_rect(Panel::ClusterNodes).unwrap(),
        shot.hits.panel_rect(Panel::Gpus).unwrap(),
    );
    assert!(a.height < b.height, "40 / 60: {a:?} {b:?}");
    let _ = (
        EdgeKind::Contains,
        EdgeUpdate::new(
            EdgeKind::Contains,
            EntityId::host(),
            EntityId::host(),
            Evidence::Inferred,
        ),
        Metric::u64(1),
    );
}

#[test]
fn a_border_next_to_an_empty_pane_is_not_draggable_and_keeps_the_default_split() {
    use ratatui::layout::{Constraint, Rect};
    use rtop_app::{AppState, SplitId};
    use rtop_tui::HitMap;
    use rtop_tui::hits::Axis;
    use rtop_tui::views::resizable;

    let mut s = AppState::new(true);
    let id = SplitId("t.border");
    let area = Rect::new(0, 0, 20, 10);
    for (constraints, empty_first) in [
        ([Constraint::Length(0), Constraint::Length(10)], true),
        ([Constraint::Length(10), Constraint::Length(0)], false),
    ] {
        s.splits.insert(id, 500);
        let mut hits = HitMap::default();
        let rects = resizable(Axis::Vertical, area, constraints, &[id], &s, &mut hits);
        assert_eq!(
            hits.splitters().count(),
            0,
            "no border beside an empty pane"
        );
        let (empty, full) = if empty_first {
            (rects[0], rects[1])
        } else {
            (rects[1], rects[0])
        };
        assert_eq!(empty.height, 0);
        assert_eq!(
            full.height, 10,
            "the dragged position is ignored: {rects:?}"
        );
    }
    // Between two panes the same stored position moves the border and registers it.
    let mut hits = HitMap::default();
    let rects = resizable(
        Axis::Vertical,
        area,
        [Constraint::Length(3), Constraint::Length(7)],
        &[id],
        &s,
        &mut hits,
    );
    assert_eq!(hits.splitters().count(), 1);
    assert_eq!(rects[0].height, 5);
    assert_eq!(rects[1].y, 5);
}

/// The `y` of the first row of `needle` and of the bottom border of the block it is in.
fn block_rows(shot: &Shot, title: &str) -> (u16, u16) {
    let (_, top) = shot.at(title);
    let bottom = (top + 1..shot.height)
        .find(|y| shot.line(*y).starts_with('╰'))
        .unwrap();
    (top, bottom)
}

#[test]
fn a_summary_block_puts_its_graphs_in_the_right_half_from_70_columns_inside() {
    let mut w = machine(&[]);
    w.keys("3");
    w.clear_history();
    let host = EntityId::host();
    w.history(
        &host,
        "memory_used_percent",
        &[Some(60.0), Some(50.0), Some(25.0), Some(40.0)],
    );
    w.history(
        &host,
        "psi_memory_some_avg10",
        &[Some(10.0), Some(20.0), Some(40.0)],
    );
    // 72 columns: 70 inside, text on the left half and the graphs from the 37th column.
    let shot = w.draw(72, 40);
    assert!(shot.has("used %"));
    let (gx, ly) = shot.at("used %");
    assert_eq!(
        gx,
        1 + 35 + 1,
        "the graph column starts one cell after the text half"
    );
    let (top, bottom) = block_rows(&shot, "╭ Memory");
    let inner = bottom - top - 1;
    let each = inner / 2;
    // The second graph starts `each` rows below the first, its label in the same column.
    let (gx2, ly2) = shot.at("memory pressure");
    assert_eq!((gx2, ly2), (gx, ly + each));
    // The graph is drawn to the right edge of the block, newest sample last, on the fixed 0-100 scale
    // (a series that never exceeds 60 does not fill its height).
    let right = 71 - 1;
    let at = |y: u16, dx: u16| shot.line(y).chars().nth(usize::from(right - dx)).unwrap();
    let last = ly + each - 1;
    // Seven rows are 56 eighths: 60% fills four rows and a sixth of the fifth.
    let rows = |y: u16| [at(y, 3), at(y, 2), at(y, 1), at(y, 0)];
    assert_eq!(rows(last), ['█', '█', '█', '█']);
    assert_eq!(rows(last - 1), ['█', '█', '▆', '█']);
    assert_eq!(rows(last - 2), ['█', '█', ' ', '▆']);
    assert_eq!(rows(last - 4), ['▂', ' ', ' ', ' ']);
    assert_eq!(
        at(ly + 1, 3),
        ' ',
        "a series below 100% leaves the top empty"
    );
    assert_eq!(shot.fg(right, last), theme::GOOD);
    // The text half never reaches into the graph half.
    for y in top + 1..bottom {
        assert_eq!(
            shot.line(y).chars().nth(36),
            Some(' '),
            "row {y}: {}",
            shot.line(y)
        );
    }
    // Dragged to its smallest, the block draws the graphs that fit and no more.
    w.s.splits.insert(rtop_app::SplitId("memory.summary"), 0);
    let small = w.draw(72, 40);
    let (top, bottom) = block_rows(&small, "╭ Memory");
    assert_eq!(bottom - top + 1, 3);
    assert!(
        small.has("used %") && !small.has("memory pressure"),
        "{}",
        small.text()
    );
    w.s.splits.clear();
    // Below 70 columns inside there are no graphs and the text takes the whole width.
    let narrow = w.draw(71, 40);
    assert!(!narrow.has("used %") && !narrow.has("memory pressure"));
    assert!(narrow.has("swap in 10.0/s"));
}

#[test]
fn graphs_without_a_fixed_scale_follow_their_own_maximum() {
    let mut w = machine(&[]);
    w.keys("4");
    w.clear_history();
    let host = EntityId::host();
    w.history(
        &host,
        "disk_read_bytes_per_second",
        &[Some(10.0), Some(40.0), Some(20.0), Some(40.0)],
    );
    w.history(
        &host,
        "disk_write_bytes_per_second",
        &[Some(0.0), Some(0.0), Some(0.0)],
    );
    let shot = w.draw(120, 40);
    // The tallest sample reaches the top of its cell column and the others scale to it.
    let text = shot.text();
    assert!(text.contains('█'), "{text}");
    assert!(
        text.contains('▂') || text.contains('▃'),
        "a quarter-height sample is drawn: {text}"
    );
    // A series of zeros draws nothing (and does not divide by zero).
    assert!(shot.has("write"));
}

#[test]
fn borders_are_two_cells_thick_and_sit_on_the_boundary_of_their_panes() {
    use rtop_tui::hits::Axis;
    let mut w = machine(&[]);
    w.add(
        vec![
            nu(EntityKind::LogicalCpu, "0")
                .attr("index", 0u64)
                .metric("cpu_usage_percent", Metric::f64(1.0)),
        ],
        vec![],
    );
    // A stacked border (storage) and a side-by-side one (the scheduler beside the CPU grid).
    for (keys, width, axis, id) in [
        ("4", 120, Axis::Vertical, "storage.tables"),
        ("2", 140, Axis::Horizontal, "cpu.scheduler"),
    ] {
        w.keys(keys);
        let shot = w.draw(width, 40);
        let sp = shot
            .hits
            .splitters()
            .find(|s| s.id == rtop_app::SplitId(id))
            .unwrap_or_else(|| panic!("{id}"));
        assert_eq!(sp.axis, axis);
        match axis {
            Axis::Vertical => {
                assert_eq!(
                    (sp.line.x, sp.line.width, sp.line.height),
                    (0, width, 2),
                    "{id}"
                );
                assert_eq!(
                    sp.line.y + 1,
                    sp.boundary,
                    "the second pane starts on the second line"
                );
                let below = shot.hits.panel_rect(rtop_app::Panel::Mounts).unwrap();
                assert_eq!(below.y, sp.boundary);
            }
            Axis::Horizontal => {
                assert_eq!(
                    (sp.line.y, sp.line.width, sp.line.height),
                    (1, 2, 10),
                    "{id}"
                );
                assert_eq!(sp.line.x + 1, sp.boundary);
                assert_eq!(sp.boundary, width - 46);
            }
        }
        assert!(sp.start + sp.len > sp.boundary);
        w.keys("0");
    }
}

#[test]
fn summary_heights_are_their_wrapped_rows_and_the_frame() {
    // Narrow summaries wrap their lines and grow to keep the last one whole.
    let mut n = machine(&[]);
    n.keys("5");
    let shot = n.draw(100, 40);
    assert!(shot.has("udp errors"), "{}", shot.text());
    let mut s = machine(&[]);
    s.keys("8");
    let shot = s.draw(64, 40);
    assert!(shot.has("firewall configuration."), "{}", shot.text());
    // Wrapping past its share of the view, a summary stops at it: half of
    // the 28 rows of the security view, a third of 24 above two tables.
    let (top, bottom) = block_rows(&s.draw(24, 30), "╭ Security");
    assert_eq!(bottom - top + 1, 14);
    let mut d = machine(&[]);
    d.keys("4");
    let (top, bottom) = block_rows(&d.draw(30, 26), "╭ Storage");
    assert_eq!(bottom - top + 1, 8);
    // Memory: eight lines plus the frame, and no more than half the view.
    let mut w = machine(&[]);
    w.keys("3");
    let shot = w.draw(160, 40);
    let table = shot.hits.panel_rect(Panel::Processes).unwrap();
    assert_eq!(
        table.y,
        1 + 10,
        "header row, then a summary block of eight lines and its frame"
    );
    let tiny = w.draw(160, 14);
    assert_eq!(
        tiny.hits.panel_rect(Panel::Processes).unwrap().y,
        1 + 6,
        "half of the 12 rows, not fewer than five"
    );
    // Network: the summary needs its lines (three, or four with a fabric line) and the frame.
    let mut n = machine(&[]);
    n.keys("5");
    assert_eq!(
        n.draw(200, 40)
            .hits
            .panel_rect(Panel::Communication)
            .unwrap()
            .y,
        1 + 5
    );
    let mut f = machine(&[("fabric_rx_bytes_per_second", 1.0)]);
    f.keys("5");
    assert_eq!(
        f.draw(200, 40)
            .hits
            .panel_rect(Panel::Communication)
            .unwrap()
            .y,
        1 + 6
    );
}

#[test]
fn the_cpu_scheduler_summary_appears_exactly_when_full_cells_fit_beside_it() {
    let mut b = Build::new();
    let mut v = vec![host()];
    v.extend((0..12).map(|i| cpu(i, Some(10.0), None)));
    v.push(process(1, "init", 1.0));
    b.nodes(v);
    let mut w = world_of(b.g);
    w.keys("2");
    // Twelve CPUs in five rows need three columns of 25: 74 cells beside the 46 of the summary.
    assert!(
        !w.draw(121, 14).has("Scheduler"),
        "{}",
        w.draw(121, 14).text()
    );
    assert!(w.draw(122, 14).has("Scheduler"));
    // The grid takes three rows of text and the frame, the summary at least ten.
    let shot = w.draw(140, 22);
    assert_eq!(shot.hits.panel_rect(Panel::Cpus).unwrap().height, 10);
    let shot = w.draw(121, 14);
    assert_eq!(shot.hits.panel_rect(Panel::Cpus).unwrap().height, 6);
}

#[test]
fn the_storage_summary_is_its_three_lines_and_the_frame_and_grows_when_one_wraps() {
    let mut w = machine(&[]);
    w.keys("4");
    let shot = w.draw(200, 40);
    let (top, bottom) = block_rows(&shot, "╭ Storage");
    assert_eq!(bottom - top + 1, 5);
    // Beside graphs at 120 columns the accounting note takes two rows.
    let shot = w.draw(120, 40);
    let (top, bottom) = block_rows(&shot, "╭ Storage");
    assert_eq!(bottom - top + 1, 6);
    assert!(shot.has("application-observed latency."), "{}", shot.text());
}
