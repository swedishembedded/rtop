// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for mouse-driven terminal
// interfaces that act on what the user actually saw for its clients. If
// your team needs expertise in terminal input handling then you can
// procure our services by sending an email to info@swedishembedded.com.

//! The registry of clickable regions: topmost wins, borders are two cells
//! thick, a modal covers what is beneath, and a boundary converts between
//! cells and thousandths of its layout without drifting.

use ratatui::layout::Rect;
use rtop_app::{Hit, Panel, SplitId, View};
use rtop_tui::HitMap;
use rtop_tui::hits::{Axis, Splitter, boundary_at};

fn tab(v: View) -> Hit {
    Hit::Tab(v)
}

#[test]
fn the_topmost_region_at_a_cell_wins_and_edges_are_half_open() {
    let mut h = HitMap::default();
    h.push(Rect::new(2, 3, 4, 2), tab(View::Cpu));
    h.push(Rect::new(4, 3, 4, 1), tab(View::Memory));
    // Inside the first only, inside both (the later one is on top), outside.
    assert_eq!(h.at(2, 3), Some(&tab(View::Cpu)));
    assert_eq!(h.at(3, 4), Some(&tab(View::Cpu)));
    assert_eq!(h.at(4, 3), Some(&tab(View::Memory)));
    assert_eq!(h.at(7, 3), Some(&tab(View::Memory)));
    assert_eq!(h.at(5, 4), Some(&tab(View::Cpu)));
    // Every side: the first cell inside and the first outside.
    for (x, y, inside) in [
        (1, 3, false),
        (2, 3, true),
        (2, 2, false),
        (5, 4, true),
        (6, 4, false),
        (5, 5, false),
        (3, 5, false),
    ] {
        let mut single = HitMap::default();
        single.push(Rect::new(2, 3, 4, 2), tab(View::Cpu));
        assert_eq!(single.at(x, y).is_some(), inside, "({x}, {y})");
    }
    assert_eq!(h.len(), 2);
    assert!(!h.is_empty());
    assert_eq!(h.iter().count(), 2);
}

#[test]
fn regions_without_area_are_not_registered() {
    let mut h = HitMap::default();
    h.push(Rect::new(1, 1, 0, 3), tab(View::Cpu));
    h.push(Rect::new(1, 1, 3, 0), tab(View::Cpu));
    h.push(Rect::new(1, 1, 0, 0), tab(View::Cpu));
    assert!(h.is_empty());
    assert_eq!(h.len(), 0);
    h.push(Rect::new(1, 1, 1, 1), tab(View::Cpu));
    assert_eq!(h.len(), 1);
    assert_eq!(h.at(1, 1), Some(&tab(View::Cpu)));
}

#[test]
fn a_region_touching_the_edge_of_the_coordinate_space_does_not_wrap() {
    let mut h = HitMap::default();
    h.push(Rect::new(u16::MAX - 2, u16::MAX - 2, 2, 2), tab(View::Cpu));
    assert_eq!(h.at(u16::MAX - 1, u16::MAX - 1), Some(&tab(View::Cpu)));
    assert_eq!(h.at(u16::MAX, u16::MAX), None);
    assert_eq!(h.at(0, 0), None);
}

#[test]
fn panels_are_found_by_cell_and_by_identity_topmost_first() {
    let mut h = HitMap::default();
    h.panel(Rect::new(0, 0, 10, 10), Panel::Processes);
    h.panel(Rect::new(5, 5, 10, 10), Panel::Mounts);
    assert_eq!(h.panel_at(1, 1), Some(Panel::Processes));
    assert_eq!(h.panel_at(6, 6), Some(Panel::Mounts));
    assert_eq!(h.panel_at(20, 20), None);
    assert_eq!(h.panel_rect(Panel::Mounts), Some(Rect::new(5, 5, 10, 10)));
    assert_eq!(h.panel_rect(Panel::Sockets), None);
    assert_eq!(
        h.panel_rects().collect::<Vec<_>>(),
        [Rect::new(0, 0, 10, 10), Rect::new(5, 5, 10, 10)]
    );
    // Asked twice, a panel is where it was first drawn.
    h.panel(Rect::new(0, 20, 3, 3), Panel::Processes);
    assert_eq!(
        h.panel_rect(Panel::Processes),
        Some(Rect::new(0, 0, 10, 10))
    );
}

fn splitter(axis: Axis, line: Rect) -> Splitter {
    Splitter {
        id: SplitId("t"),
        axis,
        line,
        boundary: 11,
        start: 2,
        len: 40,
    }
}

#[test]
fn borders_are_found_until_a_modal_covers_them() {
    let mut h = HitMap::default();
    h.splitter(splitter(Axis::Vertical, Rect::new(0, 10, 20, 2)));
    h.splitter(splitter(Axis::Horizontal, Rect::new(30, 0, 2, 0)));
    h.splitter(splitter(Axis::Horizontal, Rect::new(30, 0, 0, 5)));
    assert_eq!(h.splitters().count(), 1, "borders without area are dropped");
    assert!(h.splitter_at(5, 10).is_some());
    assert!(h.splitter_at(5, 11).is_some());
    assert!(h.splitter_at(5, 12).is_none());
    assert!(h.splitter_at(5, 9).is_none());
    assert!(h.splitter_at(20, 10).is_none());
    h.modal = Some(Rect::new(0, 0, 3, 3));
    assert!(
        h.splitter_at(5, 10).is_none(),
        "a modal covers every border"
    );
    assert!(h.in_modal(0, 0) && h.in_modal(2, 2));
    assert!(!h.in_modal(3, 2) && !h.in_modal(2, 3));
    h.clear();
    assert!(h.modal.is_none() && h.is_empty() && h.splitters().count() == 0);
    assert!(h.panel_rects().next().is_none());
    assert!(!h.in_modal(0, 0));
}

#[test]
fn clearing_forgets_everything_of_the_last_frame() {
    let mut h = HitMap::default();
    h.push(Rect::new(0, 0, 2, 2), tab(View::Cpu));
    h.panel(Rect::new(0, 0, 2, 2), Panel::Cpus);
    h.splitter(splitter(Axis::Vertical, Rect::new(0, 1, 2, 2)));
    h.modal = Some(Rect::new(0, 0, 1, 1));
    h.clear();
    assert_eq!(h.at(0, 0), None);
    assert_eq!(h.panel_at(0, 0), None);
    assert_eq!(h.panel_rect(Panel::Cpus), None);
    assert!(h.splitter_at(0, 1).is_none());
    assert_eq!(h.modal, None);
}

#[test]
fn a_border_reports_the_coordinate_along_its_axis() {
    let v = splitter(Axis::Vertical, Rect::new(0, 0, 1, 1));
    let hz = splitter(Axis::Horizontal, Rect::new(0, 0, 1, 1));
    assert_eq!(
        v.along(3, 8),
        8,
        "stacked panes: a border moves up and down"
    );
    assert_eq!(hz.along(3, 8), 3, "side by side: it moves left and right");
}

#[test]
fn boundaries_convert_to_thousandths_and_back_without_drifting() {
    let s = Splitter {
        start: 2,
        len: 40,
        ..splitter(Axis::Vertical, Rect::new(0, 0, 1, 1))
    };
    for (boundary, want) in [
        (22, 500),
        (2, 0),
        (42, 1000),
        (3, 25),
        // Outside the layout it saturates at the ends.
        (-5, 0),
        (1000, 1000),
        (i32::from(u16::MAX), 1000),
    ] {
        assert_eq!(s.permille(boundary), want, "{boundary}");
    }
    // Rounds to the nearest thousandth.
    let third = Splitter {
        start: 0,
        len: 3,
        ..s
    };
    assert_eq!(third.permille(1), 333);
    assert_eq!(third.permille(2), 667);
    // A layout of no cells never divides by zero.
    let none = Splitter { len: 0, ..s };
    assert_eq!(none.permille(2), 0);
    assert_eq!(none.permille(5), 1000);
    let one = Splitter {
        start: 0,
        len: 1,
        ..s
    };
    assert_eq!(one.permille(1), 1000);

    for (start, len, pm, want) in [
        (2, 40, 500, 22),
        (2, 40, 0, 2),
        (2, 40, 1000, 42),
        (2, 40, 3000, 42),
        (0, 3, 333, 1),
        (0, 3, 167, 1),
        (0, 3, 166, 0),
        (10, 7, 500, 14),
        (0, 65_535, 1000, 65_535),
    ] {
        assert_eq!(boundary_at(start, len, pm), want, "{start} {len} {pm}");
    }
    // The round trip lands on the same cell for every position.
    for b in 2..=42u16 {
        assert_eq!(boundary_at(2, 40, s.permille(i32::from(b))), b);
    }
}
