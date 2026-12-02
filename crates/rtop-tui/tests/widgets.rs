// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for readable load graphs and
// tables in terminal monitors for its clients. If your team needs
// expertise in terminal user interface design then you can procure our
// services by sending an email to info@swedishembedded.com.

//! The building blocks: bars, sparklines and area graphs, panel frames and
//! the generic table with its columns, selection and scroll hints.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use rtop_app::state::Mode;
use rtop_app::{Hit, Panel, RowId, SortKey};
use rtop_tui::theme;
use rtop_tui::widgets::{
    Column, Fill, bar, bar_text, corner_note, graph, kv_line, name_and_count, panel, sparkline,
    table,
};

fn cells(pct: Option<f64>, width: usize) -> String {
    bar_text(pct, width)
}

#[test]
fn a_bar_fills_in_eighths_and_rounds_to_the_nearest() {
    for (pct, width, want) in [
        (Some(0.0), 4, "····"),
        (Some(100.0), 4, "████"),
        (Some(50.0), 10, "█████·····"),
        // 53 % of 80 eighths is 42.4: five cells and two eighths.
        (Some(53.0), 10, "█████▎····"),
        // 1 % of 80 eighths is 0.8, which rounds up to one eighth.
        (Some(1.0), 10, "▏·········"),
        // 0.5 % is 0.4 of an eighth: nothing yet.
        (Some(0.5), 10, "··········"),
        (Some(87.5), 8, "███████·"),
        // Out of range is clamped, not wrapped.
        (Some(-20.0), 4, "····"),
        (Some(250.0), 4, "████"),
        (Some(100.0), 1, "█"),
        (Some(0.0), 0, ""),
        (Some(100.0), 0, ""),
        // Unknown is a faint dotted track, never an empty bar.
        (None, 5, "·····"),
        (Some(f64::NAN), 5, "·····"),
        (Some(f64::INFINITY), 3, "···"),
    ] {
        assert_eq!(cells(pct, width), want, "{pct:?} in {width}");
    }
    let unknown = bar(None, 3, Fill::Lanes);
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].style.fg, Some(theme::FAINT));
    // The unfilled rest is drawn faint in its own span.
    let half = bar(Some(50.0), 10, Fill::Solid(Color::Red));
    assert_eq!(half.len(), 2);
    assert_eq!(half[0].style.fg, Some(Color::Red));
    assert_eq!(half[1].style.fg, Some(theme::FAINT));
}

#[test]
fn a_sparkline_shows_the_latest_samples_right_aligned() {
    let line = |s: &[Option<f64>], w, max| sparkline(s, w, max, Color::Red);
    let a = line(&[Some(0.0), Some(50.0), Some(100.0), None], 6, 100.0);
    assert_eq!(a.content, "   ▄█ ");
    assert_eq!(a.style.fg, Some(Color::Red));
    // Only the last `width` samples; values above the scale are capped.
    let b = line(
        &[Some(100.0), Some(100.0), Some(25.0), Some(1000.0)],
        2,
        100.0,
    );
    assert_eq!(b.content, "▂█");
    // Without a scale nothing can be drawn, but the width is kept.
    assert_eq!(line(&[Some(5.0)], 3, 0.0).content, "   ");
    assert_eq!(line(&[], 3, 100.0).content, "   ");
    // Steps of one eighth of the scale.
    let steps: String = (0..=8)
        .map(|i| line(&[Some(f64::from(i))], 1, 8.0).content.to_string())
        .collect();
    assert_eq!(steps, " ▁▂▃▄▅▆▇█");
}

fn drawn(area: Rect, samples: &[Option<f64>], max: f64) -> Buffer {
    let mut buf = Buffer::empty(area);
    graph(&mut buf, area, samples, max, Fill::Solid(Color::Cyan));
    buf
}

fn picture(buf: &Buffer, area: Rect) -> Vec<String> {
    (area.y..area.y + area.height)
        .map(|y| {
            (area.x..area.x + area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect()
        })
        .collect()
}

#[test]
fn an_area_graph_grows_from_the_bottom_with_the_newest_sample_at_the_right() {
    let area = Rect::new(0, 0, 4, 2);
    let buf = drawn(area, &[Some(25.0), None, Some(100.0)], 100.0);
    assert_eq!(picture(&buf, area), ["   █", " ▄ █"]);
    assert_eq!(buf[(1, 1)].fg, Color::Cyan);
    // A longer history keeps the newest columns.
    let buf = drawn(
        area,
        &[Some(100.0), Some(50.0), Some(0.0), Some(100.0), Some(50.0)],
        100.0,
    );
    assert_eq!(picture(&buf, area), ["  █ ", "█ ██"]);
    // Values beyond the scale stop at the top; no scale draws nothing.
    let buf = drawn(area, &[Some(900.0)], 100.0);
    assert_eq!(picture(&buf, area), ["   █", "   █"]);
    let buf = drawn(area, &[Some(50.0)], 0.0);
    assert_eq!(picture(&buf, area), ["    ", "    "]);
    // An area offset from the origin draws inside itself only.
    let area = Rect::new(2, 1, 2, 1);
    let mut buf = Buffer::empty(Rect::new(0, 0, 6, 3));
    graph(
        &mut buf,
        area,
        &[Some(100.0), Some(100.0)],
        100.0,
        Fill::Lanes,
    );
    assert_eq!(buf[(2, 1)].symbol(), "█");
    assert_eq!(buf[(3, 1)].symbol(), "█");
    assert_eq!(buf[(1, 1)].symbol(), " ");
    assert_eq!(buf[(2, 0)].symbol(), " ");
    assert_eq!(buf[(2, 2)].symbol(), " ");
}

#[test]
fn an_area_graph_tolerates_degenerate_and_clipped_areas() {
    let buf_area = Rect::new(0, 0, 2, 2);
    for area in [
        Rect::new(0, 0, 0, 2),
        Rect::new(0, 0, 2, 0),
        // Partly outside the buffer: the part inside is drawn.
        Rect::new(0, 0, 4, 2),
    ] {
        let mut buf = Buffer::empty(buf_area);
        graph(&mut buf, area, &[Some(100.0); 4], 100.0, Fill::Lanes);
    }
    let mut buf = Buffer::empty(buf_area);
    graph(
        &mut buf,
        Rect::new(0, 0, 4, 2),
        &[Some(100.0); 4],
        100.0,
        Fill::Lanes,
    );
    assert_eq!(picture(&buf, buf_area), ["██", "██"]);
}

fn text_of(l: &ratatui::text::Line<'_>) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn key_value_lines_separate_pairs_with_faint_dots() {
    let line = kv_line(vec![
        ("load", ratatui::text::Span::raw("1.5")),
        ("cpus", ratatui::text::Span::raw("4")),
    ]);
    assert_eq!(text_of(&line), "load 1.5 · cpus 4");
    assert_eq!(line.spans[0].style, theme::dim());
    assert_eq!(line.spans[2].style, theme::faint());
    assert_eq!(text_of(&kv_line(vec![])), "");
    assert_eq!(
        text_of(&kv_line(vec![("only", ratatui::text::Span::raw("x"))])),
        "only x"
    );
}

#[test]
fn a_panel_names_itself_and_counts_its_rows_accenting_the_focus() {
    let focused = name_and_count(Panel::Mounts, 7, true);
    let other = name_and_count(Panel::Mounts, 7, false);
    assert_eq!(
        text_of(&ratatui::text::Line::from(focused.clone())),
        " Filesystems 7 "
    );
    assert_eq!(focused[0].style, theme::accent());
    assert_eq!(other[0].style, theme::title());
    assert_eq!(other[1].style, theme::dim());
}

fn frame_of(f: impl FnOnce(&mut ratatui::Frame), w: u16, h: u16) -> Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(f).unwrap();
    t.backend().buffer().clone()
}

#[test]
fn a_panel_frame_is_rounded_and_brighter_when_focused() {
    for (focused, border) in [(true, theme::BORDER_FOCUS), (false, theme::BORDER)] {
        let buf = frame_of(
            |f| {
                let inner = rtop_tui::widgets::framed(
                    f,
                    f.area(),
                    panel(ratatui::text::Line::from("T"), focused),
                );
                assert_eq!(inner, Rect::new(1, 1, 8, 2));
            },
            10,
            4,
        );
        assert_eq!(buf[(0, 0)].symbol(), "╭");
        assert_eq!(buf[(9, 3)].symbol(), "╯");
        assert_eq!(buf[(0, 0)].fg, border);
        assert_eq!(buf[(1, 0)].symbol(), "T");
        assert_eq!(buf[(4, 2)].bg, theme::PANEL);
    }
}

#[test]
fn the_corner_note_sits_in_the_bottom_border_and_is_clipped_to_its_maximum() {
    let area = Rect::new(0, 0, 20, 5);
    let buf = frame_of(|f| corner_note(f, area, " 5/10 ".into(), u16::MAX), 20, 5);
    assert_eq!(buf[(12, 4)].symbol(), " ");
    assert_eq!(buf[(13, 4)].symbol(), "5");
    assert_eq!(buf[(13, 4)].fg, theme::DIM);
    assert_eq!(buf[(11, 4)].symbol(), " ");
    let buf = frame_of(|f| corner_note(f, area, "abcdef".into(), 3), 20, 5);
    let row: String = (0..20).map(|x| buf[(x, 4)].symbol()).collect();
    assert_eq!(row.trim(), "abc");
    assert_eq!(&row[15..18], "abc");
    // A note wider than the area starts at its left edge.
    let buf = frame_of(
        |f| corner_note(f, Rect::new(0, 0, 4, 3), "wxyz".into(), 9),
        4,
        3,
    );
    assert_eq!(buf[(0, 2)].symbol(), "w");
}

#[test]
fn columns_have_defaults_and_builders_that_change_one_thing_each() {
    let c = Column::new("X", 5, |_, _, _| (String::new(), Style::default()));
    assert_eq!(
        (c.flex, c.right, c.priority, c.sort),
        (false, false, 5, None)
    );
    assert_eq!(format!("{c:?}"), "Column { title: \"X\", width: 5, .. }");
    let c = Column::new("X", 5, |_, _, _| (String::new(), Style::default()))
        .prio(9)
        .right()
        .sort(SortKey::Mem);
    assert_eq!(
        (c.flex, c.right, c.priority, c.sort),
        (false, true, 9, Some(SortKey::Mem))
    );
    let c = c.flex();
    assert_eq!(
        (c.flex, c.priority),
        (true, 0),
        "a flexible column is never dropped"
    );
}

// ----- the table ------------------------------------------------------------

fn name_of(r: &RowId, _: usize, _: usize) -> (String, Style) {
    (
        r.entity().map(|e| e.key().to_owned()).unwrap_or_default(),
        Style::default(),
    )
}

fn pid_cell(r: &RowId, _: usize, _: usize) -> (String, Style) {
    (
        r.entity()
            .and_then(|e| e.key().split(':').next().map(str::to_owned))
            .unwrap_or_default(),
        Style::default().fg(Color::Magenta),
    )
}

fn columns() -> Vec<Column<'static>> {
    vec![
        Column::new("NAME", 12, name_of).flex().sort(SortKey::Name),
        Column::new("PID", 5, pid_cell).right().sort(SortKey::Pid),
        Column::new("LOW", 5, |_, _, _| ("lo".into(), Style::default())).prio(1),
        Column::new("MID", 5, |_, _, _| ("mid".into(), Style::default())).prio(2),
    ]
}

/// `n` processes where process `i` is `i`% busy: the table lists the
/// highest pid first.
fn procs(n: u64) -> World {
    let mut b = Build::new();
    b.nodes(
        (1..=n)
            .map(|i| process(i, &format!("p{i}"), i as f64))
            .collect(),
    );
    let mut w = world_of(b.g);
    w.keys("1");
    w
}

fn draw_table(w: &World, width: u16, height: u16) -> Shot {
    draw_table_with(w, width, height, &columns(), "nothing here")
}

fn draw_table_with(w: &World, width: u16, height: u16, cols: &[Column<'_>], empty: &str) -> Shot {
    draw_with(width, height, |f, hits| {
        table(f, f.area(), &w.s, 0, cols, hits, empty);
    })
}

#[test]
fn a_table_lists_rows_under_sortable_headers_with_the_sort_marked() {
    let mut w = procs(5);
    w.s.location.table_mut().sort = SortKey::Pid;
    w.s.location.table_mut().descending = true;
    w.refresh();
    let shot = draw_table(&w, 40, 9);
    let lines = shot.lines();
    assert!(lines[0].starts_with("╭ Processes 5 "), "{}", lines[0]);
    assert!(
        lines[1].contains("NAME") && lines[1].contains("PID↓"),
        "{}",
        lines[1]
    );
    assert!(lines[1].contains("LOW") && lines[1].contains("MID"));
    // Rows in sort order, right-aligned numbers, text truncated to its column.
    assert!(
        lines[2].contains("5:1") || lines[2].contains(" 5 "),
        "{}",
        lines[2]
    );
    let order: Vec<&str> = (2..7)
        .map(|y| lines[y].split_whitespace().nth(1).unwrap_or(""))
        .collect();
    assert_eq!(order, ["5", "4", "3", "2", "1"], "{lines:#?}");
    // The active column is accented, the others bold and dim.
    let (x, y) = shot.at("PID↓");
    assert_eq!(shot.style(x, y).fg, Some(theme::ACCENT));
    assert!(shot.modifier(x, y).contains(Modifier::BOLD));
    let (x, y) = shot.at("NAME");
    assert_eq!(shot.fg(x, y), theme::DIM);
    assert!(shot.modifier(x, y).contains(Modifier::BOLD));
    // Cell styles come from the column.
    let (x, y) = shot.at("mid");
    assert_eq!(shot.fg(x, y), theme::TEXT);
    // Ascending flips the arrow; another sort key moves the mark.
    w.s.location.table_mut().descending = false;
    assert!(draw_table(&w, 40, 9).has("PID↑"));
    w.s.location.table_mut().sort = SortKey::Name;
    let t = draw_table(&w, 40, 9);
    assert!(t.has("NAME↑") && !t.has("PID↑") && !t.has("PID↓"));
}

#[test]
fn clicking_a_header_or_row_targets_what_is_drawn() {
    let w = procs(5);
    let shot = draw_table(&w, 40, 9);
    let (nx, ny) = shot.at("NAME");
    let (px, _) = shot.at("PID");
    assert_eq!(
        shot.hits.at(nx, ny),
        Some(&Hit::Header {
            panel: Panel::Processes,
            sort: SortKey::Name
        })
    );
    assert_eq!(
        shot.hits.at(px + 1, ny),
        Some(&Hit::Header {
            panel: Panel::Processes,
            sort: SortKey::Pid
        })
    );
    // Unsortable columns have no header target; the title line selects the panel.
    let (lx, _) = shot.at("LOW");
    assert_eq!(shot.hits.at(lx, ny), None);
    assert_eq!(shot.hits.at(5, 0), Some(&Hit::Panel(Panel::Processes)));
    assert_eq!(
        shot.hits.panel_rect(Panel::Processes),
        Some(Rect::new(0, 0, 40, 9))
    );
    for (i, id) in w.s.panel_rows(0).ids.iter().enumerate() {
        assert_eq!(
            shot.hits.at(3, 2 + i as u16),
            Some(&Hit::Row {
                panel: Panel::Processes,
                row: id.clone()
            })
        );
    }
    assert_eq!(shot.hits.at(3, 7), None, "below the last row");
    // The frame is not a row.
    assert_eq!(shot.hits.at(0, 3), None);
}

#[test]
fn narrow_tables_drop_low_priority_columns_first_and_flexible_ones_take_the_rest() {
    let w = procs(3);
    // 4 columns need 13 + 6 + 6 + 6 = 31 cells inside the frame.
    let widths = [
        (33, ["NAME", "PID", "LOW", "MID"]),
        (32, ["NAME", "PID", "", "MID"]),
    ];
    for (width, want) in widths {
        let t = draw_table(&w, width, 6);
        for title in ["NAME", "PID", "LOW", "MID"] {
            assert_eq!(t.has(title), want.contains(&title), "{title} at {width}");
        }
    }
    let t = draw_table(&w, 25, 6);
    assert!(
        t.has("NAME") && t.has("PID") && !t.has("LOW") && !t.has("MID"),
        "{}",
        t.text()
    );
    // The columns that cannot be dropped stay even when they do not fit.
    let t = draw_table(&w, 12, 6);
    assert!(t.has("NAME"), "{}", t.text());
    // Equal priorities: the later column goes first.
    let cols = vec![
        Column::new("A", 6, name_of).flex(),
        Column::new("B", 6, |_, _, _| ("b".into(), Style::default())).prio(3),
        Column::new("C", 6, |_, _, _| ("c".into(), Style::default())).prio(3),
    ];
    let t = draw_table_with(&w, 17, 6, &cols, "");
    assert!(t.has("B") && !t.has(" C"), "{}", t.text());
    // Spare width is shared by the flexible columns.
    let cols = vec![
        Column::new("ONE", 4, name_of).flex(),
        Column::new("TWO", 4, name_of).flex(),
    ];
    let t = draw_table_with(&w, 24, 6, &cols, "");
    // inner 22, needs 10, spare 12: each gets 6 more.
    let (one, y) = t.at("ONE");
    let (two, _) = t.at("TWO");
    assert_eq!((one, two - one), (1, 11), "{}", t.line(y));
    // A column of fixed width keeps it however much is spare.
    let cols = vec![
        Column::new("FIX", 4, name_of),
        Column::new("FLEX", 4, name_of).flex(),
    ];
    let t = draw_table_with(&w, 24, 6, &cols, "");
    assert_eq!(t.at("FLEX").0 - t.at("FIX").0, 5);
}

/// The row text of row `i` of the drawn table.
fn row_y(i: u16) -> u16 {
    2 + i
}

#[test]
fn the_cursor_row_is_highlighted_marked_rows_are_tinted_and_an_unfocused_cursor_is_underlined() {
    let mut w = procs(6);
    w.keys("jj");
    let selected = w.s.location.table().selected.clone().unwrap();
    assert_eq!(w.s.panel_rows(0).position(&selected), Some(1));
    let shot = draw_table(&w, 40, 10);
    let bg_of_row = |shot: &Shot, i: u16| shot.bg(3, row_y(i));
    assert_eq!(bg_of_row(&shot, 0), theme::PANEL);
    assert_eq!(bg_of_row(&shot, 1), theme::SELECT_BG);
    assert_eq!(bg_of_row(&shot, 2), theme::PANEL);
    assert!(!shot.modifier(3, row_y(1)).contains(Modifier::UNDERLINED));
    assert!(!shot.has("selected"));

    // Toggled rows are tinted, and the title counts them while focused.
    w.keys(" jj ");
    let shot = draw_table(&w, 60, 10);
    assert!(shot.has("2 selected "), "{}", shot.line(0));
    assert_eq!(shot.fg_of("2 selected"), theme::WARN);
    let rows = w.s.panel_rows(0);
    let cursor = rows
        .position(w.s.location.table().selected.as_ref().unwrap())
        .unwrap() as u16;
    let picked: Vec<u16> =
        w.s.selection
            .iter()
            .map(|r| rows.position(r).unwrap() as u16)
            .collect();
    assert_eq!(picked.len(), 2);
    for i in 0..6 {
        let want = if i == cursor {
            theme::SELECT_BG
        } else if picked.contains(&i) {
            theme::MARK_BG
        } else {
            theme::PANEL
        };
        assert_eq!(bg_of_row(&shot, i), want, "row {i}");
    }

    // Without the focus the cursor row is only underlined and nothing is counted.
    w.s.location.focus = 1;
    let shot = draw_table(&w, 60, 10);
    assert!(!shot.has("selected"));
    for i in 0..6 {
        let want = if picked.contains(&i) {
            theme::MARK_BG
        } else {
            theme::PANEL
        };
        assert_eq!(bg_of_row(&shot, i), want, "unfocused row {i}");
        assert_eq!(
            shot.modifier(3, row_y(i)).contains(Modifier::UNDERLINED),
            i == cursor
        );
    }
    assert_eq!(shot.fg_of("Processes"), theme::TEXT);
}

#[test]
fn a_visual_range_tints_every_row_between_the_anchor_and_the_cursor() {
    let mut w = procs(8);
    w.keys("jjj");
    let anchor = w.s.location.table().selected.clone().unwrap();
    w.s.mode = Mode::Visual { anchor };
    w.keys("jj");
    let shot = draw_table(&w, 40, 12);
    let tint = |i| shot.bg(3, row_y(i));
    assert_eq!(
        (0..8).map(tint).collect::<Vec<_>>(),
        [
            theme::PANEL,
            theme::PANEL,
            theme::MARK_BG,
            theme::MARK_BG,
            theme::SELECT_BG,
            theme::PANEL,
            theme::PANEL,
            theme::PANEL,
        ]
    );
    // Moving back above the anchor reaches up, not down.
    w.keys("kkkk");
    let shot = draw_table(&w, 40, 12);
    let tinted: Vec<u16> = (0..8)
        .filter(|i| {
            shot.bg(3, row_y(*i)) == theme::MARK_BG || shot.bg(3, row_y(*i)) == theme::SELECT_BG
        })
        .collect();
    assert_eq!(tinted, [0, 1, 2]);
    // A range of an unfocused table is not drawn.
    w.s.location.focus = 1;
    let shot = draw_table(&w, 40, 12);
    assert!((0..8).all(|i| shot.bg(3, row_y(i)) == theme::PANEL));
}

#[test]
fn the_title_names_the_filter_the_tree_and_the_cpu_scale_of_the_process_table() {
    let mut w = procs(12);
    let shot = draw_table(&w, 80, 8);
    let title = shot.line(0);
    assert!(
        title.starts_with("╭ Processes 12 100% = one CPU "),
        "{title}"
    );
    assert!(!title.contains("filter") && !title.contains("tree"));
    assert_eq!(shot.fg_of("100% = one CPU"), theme::FAINT);

    w.keys("t");
    let shot = draw_table(&w, 80, 8);
    assert!(shot.line(0).contains("tree "), "{}", shot.line(0));
    assert_eq!(shot.fg_of("tree"), theme::CYAN);

    // A filter replaces the tree with a flat list and says what it is.
    w.keys("Fp1\r");
    let shot = draw_table(&w, 80, 8);
    let title = shot.line(0);
    assert!(title.starts_with("╭ Processes 4 filter: p1 "), "{title}");
    assert!(!title.contains("tree"));
    assert_eq!(shot.fg_of("filter: p1"), theme::WARN);
    w.keys("t");
    assert!(!draw_table(&w, 80, 8).line(0).contains("tree"));
}

#[test]
fn only_the_process_table_explains_its_cpu_scale() {
    let mut w = world();
    w.keys("4");
    let shot = draw_with(120, 12, |f, hits| {
        table(
            f,
            f.area(),
            &w.s,
            0,
            &rtop_tui::views::columns::for_panel(&w.g, Panel::BlockDevices, 4.0, None),
            hits,
            "",
        );
    });
    assert!(
        shot.line(0).starts_with("╭ Block devices "),
        "{}",
        shot.line(0)
    );
    assert!(!shot.line(0).contains("one CPU") && !shot.line(0).contains("tree"));
}

#[test]
fn a_long_table_scrolls_to_its_cursor_and_says_where_it_is() {
    let mut w = procs(30);
    let visible = 6;
    let height = visible + 3;
    let shot = draw_table(&w, 40, height);
    // No cursor yet: the range on view.
    assert!(
        shot.line(height - 1).contains(" 1-6/30 "),
        "{}",
        shot.line(height - 1)
    );
    assert_eq!(w.s.location.table().viewport.get(), 6);
    // Moving the cursor within the view leaves it where it is; one past it scrolls by one.
    w.keys("jjjjjj");
    let shot = draw_table(&w, 40, height);
    assert!(
        shot.line(height - 1).contains(" 6/30 "),
        "{}",
        shot.line(height - 1)
    );
    assert_eq!(w.s.location.table().offset.get(), 0);
    w.keys("j");
    let shot = draw_table(&w, 40, height);
    assert!(shot.line(height - 1).contains(" 7/30 "));
    assert_eq!(w.s.location.table().offset.get(), 1);
    assert!(shot.line(2).contains("29:1"), "{}", shot.line(2));
    // The note sits at the right end of the bottom border.
    assert!(
        shot.line(height - 1).ends_with(" 7/30 ─╯"),
        "{}",
        shot.line(height - 1)
    );
    // The end of the list shows the last screenful, never blank rows.
    w.keys("G");
    let shot = draw_table(&w, 40, height);
    assert_eq!(w.s.location.table().offset.get(), 24);
    assert!(
        shot.line(height - 2).contains("1:1"),
        "{}",
        shot.line(height - 2)
    );
    // Moving back up scrolls only as far as needed to show the cursor.
    w.keys("kkkkkkkkkk");
    let shot = draw_table(&w, 40, height);
    assert_eq!(w.s.location.table().offset.get(), 19);
    assert!(
        shot.line(height - 1).ends_with(" 20/30 ─╯"),
        "{}",
        shot.line(height - 1)
    );
    w.keys("kk");
    draw_table(&w, 40, height);
    assert_eq!(w.s.location.table().offset.get(), 17);
    // A cursor still on screen leaves the view alone.
    w.keys("jj");
    draw_table(&w, 40, height);
    assert_eq!(w.s.location.table().offset.get(), 17);
    w.keys("gg");
    draw_table(&w, 40, height);
    assert_eq!(w.s.location.table().offset.get(), 0);
    // A note needs room: not in a table ten cells wide, nor when everything fits.
    assert!(!draw_table(&w, 12, height).line(height - 1).contains('/'));
    let shot = draw_table(&w, 40, 40);
    assert!(!shot.line(39).contains('/'), "{}", shot.line(39));
}

#[test]
fn tables_too_small_for_rows_draw_only_their_frame_and_empty_ones_say_why() {
    let w = procs(4);
    // Inner height 1: no room for a header and a row.
    let shot = draw_table(&w, 30, 3);
    assert!(shot.line(0).starts_with("╭ Processes"));
    assert_eq!(shot.line(1).trim_matches(['│', ' ']), "");
    assert_eq!(shot.hits.at(3, 1), None);
    // Inner width 3.
    let shot = draw_table(&w, 5, 8);
    assert!((1..7).all(|y| shot.line(y).trim_matches(['│', ' ']).is_empty()));
    // The smallest table that draws: header and one row.
    let shot = draw_table(&w, 30, 4);
    assert!(shot.line(1).contains("NAME") && shot.line(2).contains("4:1"));
    // Four cells inside: the first column, clipped.
    let shot = draw_table(&w, 6, 4);
    assert!(shot.line(1).contains("NAM"), "{}", shot.line(1));

    // No rows: the explanation, faint, and no row targets.
    let empty = procs(0);
    let shot = draw_table_with(&empty, 40, 6, &columns(), "no processes here");
    assert!(
        shot.line(2).contains("no processes here"),
        "{}",
        shot.text()
    );
    assert_eq!(shot.fg_of("no processes here"), theme::FAINT);
    assert!(shot.hits.iter().all(|(_, h)| !matches!(h, Hit::Row { .. })));
    assert!(shot.line(1).contains("NAME"), "the header stays");
}

#[test]
fn cells_are_padded_aligned_and_truncated_to_their_column() {
    let mut b = Build::new();
    b.nodes(vec![process(7, "abcdefghijklmnopqrstuvwxyz", 1.0)]);
    let mut w = world_of(b.g);
    w.keys("1");
    let cols = vec![
        Column::new("NAME", 8, |r, _, _| {
            (
                match r {
                    RowId::Node(_) => "abcdefghijklmnopqrstuvwxyz".to_owned(),
                    _ => String::new(),
                },
                Style::default(),
            )
        }),
        Column::new("R", 4, |_, _, _| ("ab".into(), Style::default())).right(),
        Column::new("L", 4, |_, _, _| ("ab".into(), Style::default())),
    ];
    let shot = draw_table_with(&w, 24, 5, &cols, "");
    assert_eq!(shot.line(2), "│abcdefg…   ab ab      │");
}

#[test]
fn a_bar_colours_each_cell_by_the_lane_of_its_middle_and_never_leaves_empty_spans() {
    // Seven cells: the middles are 7 %, 21 %, 36 %, 50 %, 64 %, 79 % and 93 %.
    let cells: Vec<Color> = bar(Some(100.0), 7, Fill::Lanes)
        .iter()
        .flat_map(|s| s.content.chars().map(move |_| s.style.fg.unwrap()))
        .collect();
    use rtop_tui::theme::{BAD, GOOD, WARN};
    assert_eq!(cells, [GOOD, GOOD, GOOD, WARN, WARN, WARN, BAD]);
    // No run of equal colour is split, and none is empty.
    for (pct, width) in [
        (100.0, 4),
        (100.0, 0),
        (0.0, 5),
        (50.0, 10),
        (53.0, 10),
        (37.0, 7),
    ] {
        let spans = bar(Some(pct), width, Fill::Lanes);
        assert!(
            spans.iter().all(|s| !s.content.is_empty()),
            "{pct} in {width}"
        );
    }
    assert!(bar(Some(100.0), 0, Fill::Lanes).is_empty());
    let two: Vec<_> = bar(Some(100.0), 4, Fill::Solid(Color::Red));
    assert_eq!(two.len(), 1);
}

#[test]
fn a_table_that_fits_all_its_rows_has_no_position_note() {
    let w = procs(6);
    // Six rows in six lines: nothing to scroll.
    assert!(
        !draw_table(&w, 40, 9).line(8).contains('/'),
        "{}",
        draw_table(&w, 40, 9).line(8)
    );
    // One line fewer: the note appears.
    assert!(
        draw_table(&w, 40, 8).line(7).contains(" 1-5/6 "),
        "{}",
        draw_table(&w, 40, 8).line(7)
    );
}

#[test]
fn sortable_headers_are_targets_exactly_over_their_column_and_not_over_the_gaps() {
    let w = procs(3);
    let shot = draw_table(&w, 40, 8);
    let y = 1;
    let mut headers: Vec<(Rect, Hit)> = shot
        .hits
        .iter()
        .filter(|(_, h)| matches!(h, Hit::Header { .. }))
        .cloned()
        .collect();
    headers.sort_by_key(|(r, _)| r.x);
    assert_eq!(
        headers.len(),
        2,
        "NAME and PID are sortable, LOW and MID are not"
    );
    let (name, pid) = (&headers[0], &headers[1]);
    assert_eq!(
        name.1,
        Hit::Header {
            panel: Panel::Processes,
            sort: SortKey::Name
        }
    );
    assert_eq!(
        pid.1,
        Hit::Header {
            panel: Panel::Processes,
            sort: SortKey::Pid
        }
    );
    assert_eq!((name.0.x, name.0.y, name.0.height), (1, y, 1));
    // One blank cell separates columns, and it is not a target.
    assert_eq!(pid.0.x, name.0.x + name.0.width + 1);
    assert_eq!(shot.hits.at(name.0.x + name.0.width, y), None);
    assert_eq!(shot.hits.at(name.0.x + name.0.width - 1, y), Some(&name.1));
    assert_eq!(shot.hits.at(pid.0.x, y), Some(&pid.1));
    assert_eq!(pid.0.width, 5);
    // The label of a right-aligned column sits inside its own rectangle.
    let (px, _) = shot.at("PID");
    assert!(px >= pid.0.x && px + 3 <= pid.0.x + pid.0.width);
}

#[test]
fn an_area_graph_colours_each_row_by_the_lane_of_its_middle() {
    // Seven rows: the middles are 7 %, 21 %, 36 %, 50 %, 64 %, 79 % and 93 % of the height.
    let area = Rect::new(0, 0, 1, 7);
    let mut buf = Buffer::empty(area);
    graph(&mut buf, area, &[Some(100.0)], 100.0, Fill::Lanes);
    let colours: Vec<Color> = (0..7).rev().map(|y| buf[(0, y)].fg).collect();
    use rtop_tui::theme::{BAD, GOOD, WARN};
    assert_eq!(colours, [GOOD, GOOD, GOOD, WARN, WARN, WARN, BAD]);
}
