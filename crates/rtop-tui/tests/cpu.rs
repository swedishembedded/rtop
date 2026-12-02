// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for seeing every core of large
// machines at a glance for its clients. If your team needs expertise in
// CPU and scheduler observability then you can procure our services by
// sending an email to info@swedishembedded.com.

//! The CPU view: the per-CPU grid in its three tiers (full cells, compact
//! cells and a heat strip), its selection and scrolling, and the scheduler
//! summary beside it.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use rtop_app::{Hit, Panel};
use rtop_core::{Metric, SystemGraph};
use rtop_tui::theme;
use rtop_tui::views::Ctx;
use rtop_tui::views::cpugrid::{self, GridLayout, Mode, layout};
use rtop_tui::widgets::bar_text;

/// `n` CPUs, every seventh unmeasured; cpu0..3 report a clock, even ones
/// are performance cores.
fn many(n: u64) -> World {
    let mut b = Build::new();
    let mut v = vec![host().metric("cpu_usage_percent", Metric::f64(40.0))];
    for i in 0..n {
        let usage = (i % 7 != 3).then(|| (i * 37 % 101) as f64);
        let mhz = (i < 4).then_some(3000.0 + i as f64);
        let mut c = cpu(i, usage, mhz);
        if i % 2 == 0 {
            c = c.text("core_type", "performance");
        } else if i % 4 == 1 {
            c = c.text("core_type", "efficiency");
        }
        v.push(c);
    }
    v.push(process(1, "init", 1.0));
    b.nodes(v);
    let mut w = world_of(b.g);
    w.keys("2");
    w
}

fn lay(columns: u16, cell_width: u16, rows: u16, mode: Mode, label_width: u16) -> GridLayout {
    GridLayout {
        columns,
        cell_width,
        rows,
        mode,
        label_width,
    }
}

#[test]
fn the_layout_picks_the_richest_tier_that_shows_every_cpu() {
    for (n, w, h, want) in [
        // Full cells while the columns they need fit.
        (22, 78, 10, lay(3, 25, 8, Mode::Full, 0)),
        (16, 60, 20, lay(1, 60, 16, Mode::Full, 0)),
        (1, 0, 0, lay(1, 0, 1, Mode::Full, 0)),
        (0, 30, 5, lay(1, 30, 1, Mode::Full, 0)),
        // Compact cells when full ones would need too many columns.
        (64, 118, 12, lay(6, 18, 11, Mode::Compact, 0)),
        (50, 24, 50, lay(1, 24, 50, Mode::Full, 0)),
        // A heat strip, labelled by the first CPU of each row.
        (256, 118, 18, lay(57, 2, 5, Mode::Micro, 4)),
        (4096, 40, 4, lay(17, 2, 241, Mode::Micro, 5)),
        (10, 1, 1, lay(1, 2, 10, Mode::Micro, 2)),
    ] {
        assert_eq!(layout(n, w, h), want, "{n} CPUs in {w}x{h}");
    }
    // Exactly at the width a column of full or compact cells needs.
    assert_eq!(layout(2, 49, 1).mode, Mode::Full);
    assert_eq!(layout(2, 48, 1).mode, Mode::Compact);
    assert_eq!(layout(2, 23, 1).mode, Mode::Compact);
    assert_eq!(layout(2, 22, 1).mode, Mode::Micro);
    assert_eq!(layout(2, 24, 1).mode, Mode::Compact);
    assert!(layout(8, 80, 8).fits(8) && !layout(4096, 40, 4).fits(4));
    assert!(layout(4096, 40, 4).fits(241) && !layout(4096, 40, 4).fits(240));
}

#[test]
fn the_view_asks_for_the_rows_its_grid_needs_and_knows_when_cells_are_full() {
    for (n, w, max_rows, rows, full) in [
        (22, 78, 10, 8, true),
        (64, 118, 12, 11, false),
        (4096, 40, 4, 4, false),
        (256, 118, 18, 5, false),
        (8, 98, 14, 8, true),
        (8, 98, 0, 1, false),
    ] {
        assert_eq!(
            cpugrid::wanted_rows(n, w, max_rows),
            rows,
            "rows for {n} in {w}x{max_rows}"
        );
        assert_eq!(
            cpugrid::full_cells(n, w, max_rows),
            full,
            "full for {n} in {w}x{max_rows}"
        );
    }
}

/// The bar of the cell starting at `x` on row `y`, as drawn.
fn bar_at(shot: &Shot, y: u16, x: u16) -> String {
    shot.line(y)
        .chars()
        .skip(usize::from(x))
        .take_while(|c| "█▏▎▍▌▋▊▉·".contains(*c))
        .collect()
}

#[test]
fn full_cells_show_the_cpu_its_type_a_bar_the_load_and_the_clock() {
    let w = many(8);
    let shot = w.draw(100, 30);
    assert!(shot.line(1).starts_with("╭ Logical CPUs 8 "));
    // cpu0: performance core at 0 %, clock known.
    let l = shot.line(2);
    assert!(l.starts_with("│cpu0 P "), "{l}");
    assert!(l.ends_with("   0.0% 3.00G│"), "{l}");
    assert_eq!(bar_at(&shot, 2, 8), bar_text(Some(0.0), 78));
    // cpu1 is an efficiency core; its clock follows the percentage.
    assert!(shot.line(3).starts_with("│cpu1 E "));
    assert_eq!(bar_at(&shot, 3, 8), bar_text(Some(37.0), 78));
    assert!(shot.line(3).ends_with("  37.0% 3.00G│"), "{}", shot.line(3));
    // cpu3 is not measured yet: no number, a faint empty track.
    assert!(shot.line(5).contains("      … 3.00G│"), "{}", shot.line(5));
    assert_eq!(bar_at(&shot, 5, 8), bar_text(None, 78));
    // No clock: the bar is wider by the missing text and the line ends at the percentage.
    assert!(shot.line(6).ends_with("  47.0%│"), "{}", shot.line(6));
    // A core of an unknown type has no letter.
    assert!(shot.line(4).starts_with("│cpu2 P "));
    assert!(shot.line(5).starts_with("│cpu3   "), "{}", shot.line(5));
    assert!(shot.line(7).starts_with("│cpu5 E "), "{}", shot.line(7));
    // Colours follow the level of the load.
    let (x, y) = shot.at("37.0%");
    assert_eq!(shot.fg(x, y), theme::GOOD);
    let (x, y) = shot.at("84.0%");
    assert_eq!(shot.fg(x, y), theme::BAD);
    let (x, y) = shot.at("47.0%");
    assert_eq!(shot.fg(x, y), theme::GOOD);
    let (x, y) = shot.at("cpu1");
    assert_eq!(shot.fg(x, y), theme::DIM);
    let (x, y) = shot.at("cpu0 P");
    assert_eq!(shot.fg(x + 5, y), theme::MAGENTA);
}

#[test]
fn a_saturated_core_is_bold_and_every_cell_is_a_click_target() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        cpu(0, Some(98.9), None),
        cpu(1, Some(99.0), None),
        cpu(2, Some(100.0), None),
    ]);
    let mut w = world_of(b.g);
    w.keys("2");
    let shot = w.draw(100, 30);
    for (y, text, bold) in [(2, "98.9%", false), (3, "99.0%", true), (4, "100.0%", true)] {
        let x = shot.find_in_row(text, y).unwrap();
        assert_eq!(shot.modifier(x, y).contains(Modifier::BOLD), bold, "{text}");
    }
    let rows = w.s.panel_rows(0).ids.clone();
    for (i, id) in rows.iter().enumerate() {
        assert_eq!(
            shot.hits.at(10, 2 + i as u16),
            Some(&Hit::Row {
                panel: Panel::Cpus,
                row: id.clone()
            })
        );
    }
    assert_eq!(shot.hits.panel_at(10, 2), Some(Panel::Cpus));
}

#[test]
fn compact_cells_drop_the_type_and_the_clock_but_keep_the_bar_and_percentage() {
    let w = many(40);
    let shot = w.draw(100, 20);
    let l = shot.line(2);
    // A column of five cells of 18 cells each, numbered from the right.
    assert!(l.starts_with("│ 0 "), "{l}");
    assert!(l.contains(" 8 "), "{l}");
    assert!(
        !l.contains("cpu") && !l.contains("GHz") && !l.contains('P'),
        "{l}"
    );
    assert_eq!(bar_at(&shot, 2, 4), bar_text(Some(0.0), 11));
    let cell = &l[..];
    assert!(cell.contains("  0"), "{cell}");
    // Percentages are whole numbers and unmeasured CPUs say so.
    let y = (2..10)
        .find(|y| shot.find_in_row("…", *y).is_some())
        .unwrap();
    assert!(shot.line(y).contains("  …"), "{}", shot.line(y));
    let text = shot.text();
    assert!(text.contains(" 37") && text.contains(" 74"));
}

#[test]
fn a_heat_strip_shows_one_block_per_cpu_with_its_row_labels_and_the_hottest() {
    let w = many(40);
    let shot = w.draw(60, 20);
    assert!(shot.line(2).starts_with("│ 0 "), "{}", shot.line(2));
    assert!(shot.line(3).starts_with("│27 "), "{}", shot.line(3));
    // Idle CPUs are a dot, unmeasured ones blank, busy ones a block by load.
    let l = shot.line(2);
    assert_eq!(l.chars().nth(4), Some('·'), "cpu0 is idle");
    assert_eq!(l.chars().nth(6), Some('▄'), "cpu1 at 37 %");
    assert_eq!(l.chars().nth(8), Some('▆'), "cpu2 at 74 %");
    assert_eq!(l.chars().nth(10), Some(' '), "cpu3 is not measured");
    let (x, y) = shot.at("▆");
    assert_eq!(shot.fg(x, y), theme::WARN);
    let (x, y) = shot.at("█");
    assert_eq!(shot.fg(x, y), theme::BAD);
    let (x, y) = shot.at("▄");
    assert_eq!(shot.fg(x, y), theme::GOOD);
    // The hottest CPU is named in the border.
    assert!(
        shot.line(4).contains("· max cpu30 100% ─╯"),
        "{}",
        shot.line(4)
    );
    // Every drawn cell is a target, two cells wide.
    let id = w.s.panel_rows(0).ids[1].clone();
    let hit = Hit::Row {
        panel: Panel::Cpus,
        row: id,
    };
    assert_eq!(shot.hits.at(6, 2), Some(&hit));
    assert_eq!(shot.hits.at(7, 2), Some(&hit));
    assert_eq!(shot.hits.at(8, 2).map(|h| h != &hit), Some(true));
}

#[test]
fn the_strip_of_a_huge_machine_scrolls_with_the_cursor_and_says_which_rows_are_shown() {
    let mut w = many(3000);
    let shot = w.draw(60, 14);
    // No cursor: the hottest CPU and the rows on show.
    assert!(
        shot.line(7)
            .contains("· max cpu2959 100% · rows 1-5/116 ─╯"),
        "{}",
        shot.line(7)
    );
    w.keys("G");
    let shot = w.draw(60, 14);
    assert!(shot.line(7).contains(" cpu2999 "), "{}", shot.line(7));
    assert!(
        shot.line(7).contains("rows 112-116/116"),
        "{}",
        shot.line(7)
    );
    assert!(
        shot.has("2990"),
        "the last rows are labelled by their first CPU"
    );
}

#[test]
fn the_cursor_cpu_is_highlighted_only_while_its_table_has_the_focus() {
    for (n, size) in [(8, (100, 30)), (40, (100, 20)), (40, (60, 20))] {
        let mut w = many(n);
        w.keys("jjj");
        let cursor = w.s.location.table().selected.clone().unwrap();
        let idx = w.s.panel_rows(0).position(&cursor).unwrap();
        let shot = w.draw(size.0, size.1);
        let selected: Vec<_> = shot
            .hits
            .iter()
            .filter(|(r, _)| shot.bg(r.x, r.y) == theme::SELECT_BG)
            .map(|(_, h)| h.clone())
            .collect();
        assert_eq!(
            selected,
            [Hit::Row {
                panel: Panel::Cpus,
                row: cursor.clone()
            }],
            "{n} CPUs at {size:?} (cursor {idx})"
        );
        // Moving to the process table leaves the CPU where it was, unmarked.
        w.keys("l");
        let shot = w.draw(size.0, size.1);
        assert!(
            shot.hits
                .iter()
                .all(|(r, _)| shot.bg(r.x, r.y) != theme::SELECT_BG
                    || shot.line(r.y).contains("init")),
            "{n} CPUs at {size:?}"
        );
        assert_eq!(w.s.location.table().selected.as_ref(), None);
        assert_eq!(shot.hits.panel_at(5, 3), Some(Panel::Cpus));
    }
}

#[test]
fn rows_projected_before_the_graph_changed_are_drawn_without_their_numbers() {
    // The state was projected from a graph with CPUs; the frame is drawn from one without.
    for n in [3, 40, 256] {
        let w = many(n);
        let empty = SystemGraph::default();
        let shot = draw(&w.s, &empty, 100, 30);
        assert!(shot.has("Logical CPUs"), "{n}");
        if n == 3 {
            // Full cells: `cpu?` with no load.
            assert!(shot.line(2).starts_with("│cpu? "), "{}", shot.line(2));
            assert!(shot.line(2).contains("…"));
        }
    }
}

#[test]
fn a_grid_without_room_or_rows_draws_only_its_frame() {
    let w = many(4);
    let g = &w.g;
    let draw_grid = |area: Rect, s: &rtop_app::AppState| {
        draw_with(20, 8, |f, hits| {
            let c = Ctx::new(s, g);
            cpugrid::render(f, area, &c, 0, hits);
        })
    };
    // Frames of zero width or height inside.
    for area in [
        Rect::new(0, 0, 2, 6),
        Rect::new(0, 0, 8, 2),
        Rect::new(0, 0, 1, 1),
    ] {
        let shot = draw_grid(area, &w.s);
        assert!(shot.hits.iter().next().is_none(), "{area:?}");
        assert_eq!(
            shot.hits.panel_rect(Panel::Cpus),
            Some(area),
            "the panel is still registered"
        );
    }
    // No CPUs at all.
    let empty = world_of(SystemGraph::default());
    let mut s = empty.s;
    s.location = rtop_app::state::Location::for_view(rtop_app::View::Cpu);
    let shot = draw_grid(Rect::new(0, 0, 20, 6), &s);
    assert!(
        shot.line(0).starts_with("╭ Logical CPUs 0 "),
        "{}",
        shot.line(0)
    );
    assert!(shot.hits.iter().next().is_none());
    // A table index the location does not have: nothing at all.
    let shot = draw_with(20, 8, |f, hits| {
        cpugrid::render(f, Rect::new(0, 0, 20, 6), &Ctx::new(&w.s, g), 9, hits);
    });
    assert!(shot.text().trim().is_empty());
}

#[test]
fn the_scheduler_summary_sits_beside_the_grid_while_full_cells_still_fit() {
    let w = many(40);
    let wide = w.draw(140, 40);
    assert!(wide.has("Scheduler"), "{}", wide.text());
    assert!(wide.has("busy 40.0%"));
    assert!(wide.has("CPU") && wide.has("pressure some N/A"));
    assert_eq!(wide.hits.panel_rect(Panel::Cpus).unwrap().width, 140 - 46);
    // Narrow terminals give the grid the whole width.
    let narrow = w.draw(109, 40);
    assert!(!narrow.has("Scheduler"));
    assert_eq!(narrow.hits.panel_rect(Panel::Cpus).unwrap().width, 109);
    // So does a machine whose CPUs would need smaller cells with the summary there.
    let many64 = many(64);
    let shot = many64.draw(140, 40);
    assert!(!shot.has("Scheduler"), "{}", shot.line(1));
    // The model is named when the host reports it.
    let mut b = Build::new();
    b.nodes(vec![
        host().text("cpu_model", "Invented Core 9000"),
        cpu(0, Some(1.0), None),
    ]);
    let mut model = world_of(b.g);
    model.keys("2");
    assert!(model.draw(140, 40).has("Invented Core 9000"));
}
