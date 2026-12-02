// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for mouse and keyboard parity in
// terminal applications for its clients. If your team needs expertise in
// terminal user interfaces then you can procure our services by sending an
// email to info@swedishembedded.com.

//! What each mouse action does with and without a modal open.

use crate::support;

use crate::support::{Session, busy, node, row};
use rtop_app::state::Modal;
use rtop_app::{Effect, Hit, KeyCode, MouseAction, Panel, RowId, SortKey, SplitId, View};
use rtop_core::EntityKind;

fn three() -> Session {
    Session::with(vec![
        busy(11, "alpha", 30.0),
        busy(22, "beta", 20.0),
        busy(33, "gamma", 10.0),
    ])
}

fn click_menu(t: &mut Session, i: usize) {
    t.mouse(MouseAction::Click(Hit::MenuItem(i)));
}

fn row_hit(pid: u32) -> Hit {
    Hit::Row {
        panel: Panel::Processes,
        row: row(pid),
    }
}

#[test]
fn clicking_a_context_menu_item_runs_it_and_a_click_past_the_list_only_closes_it() {
    let open = || {
        let mut t = three();
        t.select(22);
        t.keys("m");
        t
    };
    let mut t = open();
    click_menu(&mut t, 0);
    assert!(t.s.modal.is_none());
    assert_eq!(t.s.location.inspect, Some(support::pid_id(22)));
    let mut t = open();
    click_menu(&mut t, 7);
    assert_eq!(t.signals(), [(vec![22], "SIGKILL")]);
    let mut t = open();
    click_menu(&mut t, 8);
    assert!(t.s.modal.is_none());
    assert!(t.signals().is_empty());
    assert_eq!(t.s.location.inspect, None);
}

#[test]
fn clicking_a_signal_in_the_signal_menu_sends_it_and_a_click_past_the_list_closes_it() {
    let open = |query: &str| {
        let mut t = three();
        t.select(11);
        t.keys("gs");
        t.keys(query);
        t
    };
    let mut t = open("usr");
    click_menu(&mut t, 1);
    assert_eq!(t.signals(), [(vec![11], "SIGUSR2")]);
    let mut t = open("usr");
    click_menu(&mut t, 2);
    assert!(t.s.modal.is_none());
    assert!(t.signals().is_empty());
    // Several processes: the click leads to the confirmation.
    let mut t = three();
    t.select(11);
    t.keys("  ");
    t.keys("gs");
    t.keys("usr1");
    click_menu(&mut t, 0);
    assert!(matches!(&t.s.modal, Some(Modal::Confirm { targets, .. }) if targets.len() == 2));
}

#[test]
fn clicking_a_sort_key_in_the_sort_menu_sorts_by_it_and_a_click_past_the_list_closes_it() {
    let mut t = three();
    t.keys("s?");
    click_menu(&mut t, 1);
    assert!(t.s.modal.is_none());
    assert_eq!(t.s.location.table().sort, SortKey::Mem);
    t.keys("s?");
    click_menu(&mut t, 1);
    assert!(
        !t.s.location.table().descending,
        "the same key again reverses"
    );
    t.keys("s?");
    click_menu(&mut t, 11);
    assert!(t.s.modal.is_none());
    assert_eq!(t.s.location.table().sort, SortKey::Mem, "no such key");
}

#[test]
fn the_wheel_scrolls_help_and_other_clicks_close_it() {
    let scroll = |t: &Session| match &t.s.modal {
        Some(Modal::Help { scroll }) => *scroll,
        other => panic!("{other:?}"),
    };
    let mut t = three();
    t.code(KeyCode::F(1));
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: 7,
    });
    assert_eq!(scroll(&t), 7);
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: -3,
    });
    assert_eq!(scroll(&t), 4);
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: -30,
    });
    assert_eq!(scroll(&t), 0);
    // Something that is neither a click nor the wheel leaves it open.
    t.mouse(MouseAction::ScrollDetail { lines: 1 });
    t.mouse(MouseAction::Resize {
        split: SplitId("x"),
        permille: 5,
    });
    assert!(t.s.modal.is_some());
    assert!(
        t.s.splits.is_empty(),
        "a border is not dragged under a dialog"
    );
    t.mouse(MouseAction::Click(Hit::Tab(View::Gpu)));
    assert!(t.s.modal.is_none());
    assert_eq!(
        t.s.location.view,
        View::Processes,
        "the click only closed it"
    );
}

#[test]
fn the_confirmation_is_answered_by_its_first_button_and_cancelled_by_anything_else() {
    let open = || {
        let mut t = three();
        t.select(11);
        t.keys("x");
        t
    };
    let mut t = open();
    click_menu(&mut t, 0);
    assert_eq!(t.signals(), [(vec![11], "SIGTERM")]);
    for action in [
        MouseAction::Click(Hit::MenuItem(1)),
        MouseAction::Click(Hit::MenuItem(5)),
        MouseAction::Dismiss,
    ] {
        let mut t = open();
        t.mouse(action.clone());
        assert!(t.signals().is_empty(), "{action:?}");
        assert!(t.s.modal.is_none(), "{action:?}");
        assert_eq!(
            t.s.current_notice().unwrap().text,
            "SIGTERM cancelled; nothing was sent"
        );
    }
    // A click elsewhere dismisses without claiming a cancellation.
    for action in [
        MouseAction::Click(row_hit(22)),
        MouseAction::RightClick {
            hit: row_hit(22),
            x: 1,
            y: 1,
        },
    ] {
        let mut t = open();
        t.s.notices.clear();
        t.mouse(action.clone());
        assert!(t.s.modal.is_none(), "{action:?}");
        assert!(t.signals().is_empty());
        assert!(t.s.current_notice().is_none());
        assert_eq!(
            t.selected(),
            Some(row(11)),
            "the click did not reach the table"
        );
    }
    // The wheel is not an answer.
    let mut t = open();
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: 3,
    });
    assert!(matches!(t.s.modal, Some(Modal::Confirm { .. })));
}

#[test]
fn dismissing_closes_menus() {
    for open in ["m", "s?", "gs"] {
        let mut t = three();
        t.select(11);
        t.keys(open);
        assert!(t.s.modal.is_some());
        t.mouse(MouseAction::Dismiss);
        assert!(t.s.modal.is_none(), "{open}");
        assert!(t.signals().is_empty());
    }
    // Menus stay open under the wheel.
    let mut t = three();
    t.select(11);
    t.keys("m");
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: 1,
    });
    assert!(matches!(t.s.modal, Some(Modal::Context { .. })));
}

#[test]
fn borders_are_dragged_clamped_and_reset() {
    let mut t = three();
    let split = SplitId("table.detail");
    t.mouse(MouseAction::Resize {
        split,
        permille: 640,
    });
    assert_eq!(t.s.splits.get(&split), Some(&640));
    t.mouse(MouseAction::Resize {
        split,
        permille: 5000,
    });
    assert_eq!(t.s.splits.get(&split), Some(&1000));
    t.mouse(MouseAction::ResetSplit(split));
    assert!(t.s.splits.is_empty());
    t.mouse(MouseAction::ResetSplit(split));
    assert!(t.s.splits.is_empty());
    assert!(t.s.dirty);
}

#[test]
fn tabs_and_the_back_button_navigate() {
    let mut t = three();
    t.mouse(MouseAction::Click(Hit::Tab(View::Storage)));
    assert_eq!(t.s.location.view, View::Storage);
    t.mouse(MouseAction::Click(Hit::Back));
    assert_eq!(t.s.location.view, View::Processes);
}

#[test]
fn clicking_a_row_focuses_its_panel_and_selects_it_only_if_it_is_shown() {
    let mut t = Session::in_view(View::Cpu);
    t.patch(|p| {
        p.nodes.extend([
            node(EntityKind::LogicalCpu, "0", "cpu0"),
            busy(11, "alpha", 1.0),
        ]);
    });
    assert_eq!(t.s.location.focus, 0);
    t.click_row(Panel::Processes, row(11));
    assert_eq!(t.s.location.focus, 1);
    assert_eq!(t.s.location.tables[1].selected, Some(row(11)));
    // A row that is not in the table, or a panel not on screen: no selection.
    let mut t = three();
    t.click_row(Panel::Processes, row(99));
    assert_eq!(t.selected(), None);
    t.click_row(Panel::Gpus, row(11));
    assert_eq!(t.selected(), None);
    let mut t = Session::in_view(View::Cpu);
    t.patch(|p| p.nodes.push(busy(11, "alpha", 1.0)));
    t.click_row(Panel::Gpus, row(11));
    assert_eq!(t.s.location.focus, 0, "no panel by that name, focus stays");
    t.mouse(MouseAction::Click(Hit::Panel(Panel::Processes)));
    assert_eq!(t.s.location.focus, 1);
    t.mouse(MouseAction::Click(Hit::Panel(Panel::Gpus)));
    assert_eq!(t.s.location.focus, 1);
}

#[test]
fn a_double_click_opens_the_row_and_a_right_click_opens_its_menu() {
    let mut t = three();
    t.mouse(MouseAction::DoubleClick(row_hit(22)));
    assert_eq!(t.s.location.inspect, Some(support::pid_id(22)));
    let mut t = three();
    t.mouse(MouseAction::DoubleClick(row_hit(99)));
    assert_eq!(t.s.location.inspect, None);
    assert!(t.fx.iter().all(|e| !matches!(e, Effect::Inspect(_))));
    let mut t = three();
    t.mouse(MouseAction::RightClick {
        hit: row_hit(33),
        x: 12,
        y: 7,
    });
    match &t.s.modal {
        Some(Modal::Context { title, x, y, .. }) => {
            assert_eq!((title.as_str(), *x, *y), ("gamma · PID 33", 12, 7));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(t.selected(), Some(row(33)));
    let mut t = three();
    t.mouse(MouseAction::RightClick {
        hit: row_hit(99),
        x: 1,
        y: 1,
    });
    assert!(t.s.modal.is_none());
    t.mouse(MouseAction::RightClick {
        hit: Hit::Tab(View::Cpu),
        x: 1,
        y: 1,
    });
    assert!(t.s.modal.is_none());
}

#[test]
fn control_click_marks_and_unmarks_and_shift_click_marks_a_range() {
    let mut t = three();
    t.mouse(MouseAction::ToggleClick(row_hit(22)));
    assert_eq!(t.s.selection.iter().cloned().collect::<Vec<_>>(), [row(22)]);
    assert_eq!(t.selected(), Some(row(22)));
    t.mouse(MouseAction::ToggleClick(row_hit(33)));
    assert_eq!(t.s.selection.len(), 2);
    t.mouse(MouseAction::ToggleClick(row_hit(22)));
    assert_eq!(t.s.selection.iter().cloned().collect::<Vec<_>>(), [row(33)]);
    t.mouse(MouseAction::ToggleClick(row_hit(99)));
    assert_eq!(t.s.selection.len(), 1);
    // A range runs from the cursor to the clicked row, either way round.
    for (from, to) in [(11, 33), (33, 11)] {
        let mut t = three();
        t.select(from);
        t.mouse(MouseAction::RangeClick(row_hit(to)));
        assert_eq!(t.s.selection.len(), 3, "{from}..{to}");
        assert_eq!(t.selected(), Some(row(to)));
    }
    // Without a cursor there is no range, only the row.
    let mut t = three();
    t.mouse(MouseAction::RangeClick(row_hit(22)));
    assert!(t.s.selection.is_empty());
    assert_eq!(t.selected(), Some(row(22)));
    // A row that is not shown changes nothing.
    t.mouse(MouseAction::RangeClick(row_hit(99)));
    assert!(t.s.selection.is_empty());
    assert_eq!(t.selected(), Some(row(22)));
}

#[test]
fn clicking_a_header_sorts_by_it_and_clicking_the_active_one_reverses() {
    let mut t = three();
    let header = |sort| Hit::Header {
        panel: Panel::Processes,
        sort,
    };
    t.mouse(MouseAction::Click(header(SortKey::Mem)));
    assert_eq!(
        (t.s.location.table().sort, t.s.location.table().descending),
        (SortKey::Mem, true)
    );
    t.mouse(MouseAction::Click(header(SortKey::Mem)));
    assert!(!t.s.location.table().descending);
    t.mouse(MouseAction::DoubleClick(header(SortKey::Mem)));
    assert!(t.s.location.table().descending);
    t.mouse(MouseAction::Click(header(SortKey::Name)));
    assert_eq!(
        (t.s.location.table().sort, t.s.location.table().descending),
        (SortKey::Name, false)
    );
    // A header of a panel that is not on screen is no sort.
    t.mouse(MouseAction::Click(Hit::Header {
        panel: Panel::Gpus,
        sort: SortKey::Gpu,
    }));
    assert_eq!(t.s.location.table().sort, SortKey::Name);
    // Focus follows the header clicked.
    let mut t = Session::in_view(View::Cpu);
    t.mouse(MouseAction::Click(Hit::Header {
        panel: Panel::Processes,
        sort: SortKey::Mem,
    }));
    assert_eq!(t.s.location.focus, 1);
    assert_eq!(t.s.location.tables[1].sort, SortKey::Mem);
}

#[test]
fn the_wheel_moves_the_selection_or_scrolls_the_view_when_nothing_is_selected() {
    let mut t = Session::with(
        (0..30)
            .map(|i| busy(100 + i, "p", 100.0 - f64::from(i)))
            .collect(),
    );
    t.s.location.table().viewport.set(10);
    let offset = |t: &Session| t.s.location.table().offset.get();
    // No selection: the view scrolls, within the rows.
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: 3,
    });
    assert_eq!(offset(&t), 3);
    assert_eq!(t.selected(), None);
    t.mouse(MouseAction::Scroll {
        panel: Some(Panel::Processes),
        lines: 100,
    });
    assert_eq!(offset(&t), 20, "30 rows, 10 on screen");
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: -5,
    });
    assert_eq!(offset(&t), 15);
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: -100,
    });
    assert_eq!(offset(&t), 0);
    // A table shorter than the screen does not scroll.
    t.s.location.table().viewport.set(40);
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: 5,
    });
    assert_eq!(offset(&t), 0);
    // With a selection the wheel moves it.
    t.select(105);
    t.mouse(MouseAction::Scroll {
        panel: None,
        lines: 3,
    });
    assert_eq!(t.s.cursor(), Some(8));
    t.mouse(MouseAction::Scroll {
        panel: Some(Panel::Processes),
        lines: -2,
    });
    assert_eq!(t.s.cursor(), Some(6));
    assert_eq!(offset(&t), 0);
}

#[test]
fn the_wheel_acts_on_the_panel_it_is_over_else_on_the_focused_one() {
    let mut t = Session::in_view(View::Cpu);
    t.patch(|p| {
        p.nodes.extend([
            node(EntityKind::LogicalCpu, "0", "cpu0"),
            node(EntityKind::LogicalCpu, "1", "cpu1"),
            busy(11, "a", 3.0),
            busy(22, "b", 2.0),
        ]);
    });
    t.s.location.tables[1].selected = Some(row(11));
    t.mouse(MouseAction::Scroll {
        panel: Some(Panel::Processes),
        lines: 1,
    });
    assert_eq!(t.s.location.tables[1].selected, Some(row(22)));
    assert_eq!(t.s.location.tables[0].selected, None);
    assert_eq!(t.s.location.focus, 0, "the wheel does not move the focus");
    // A panel not on screen falls back to the focused one.
    t.s.location.tables[0].selected = Some(RowId::Node(rtop_core::EntityId::new(
        EntityKind::LogicalCpu,
        "0",
    )));
    t.mouse(MouseAction::Scroll {
        panel: Some(Panel::Gpus),
        lines: 1,
    });
    assert_eq!(
        t.s.location.tables[0].selected,
        Some(RowId::Node(rtop_core::EntityId::new(
            EntityKind::LogicalCpu,
            "1"
        )))
    );
}

#[test]
fn the_detail_wheel_scrolls_within_what_was_drawn() {
    let mut t = three();
    t.s.location.detail.max.set(4);
    t.mouse(MouseAction::ScrollDetail { lines: 3 });
    assert_eq!(t.s.location.detail.offset, 3);
    t.mouse(MouseAction::ScrollDetail { lines: 3 });
    assert_eq!(t.s.location.detail.offset, 4);
    t.mouse(MouseAction::ScrollDetail { lines: -10 });
    assert_eq!(t.s.location.detail.offset, 0);
}

#[test]
fn clicks_that_name_nothing_change_nothing() {
    let mut t = three();
    t.select(22);
    let before = (t.s.location.view, t.selected(), t.s.back.len());
    for m in [
        MouseAction::Click(Hit::Detail),
        MouseAction::Click(Hit::MenuItem(0)),
        MouseAction::DoubleClick(Hit::Tab(View::Cpu)),
        MouseAction::DoubleClick(Hit::Back),
        MouseAction::ToggleClick(Hit::Back),
        MouseAction::RangeClick(Hit::Detail),
        MouseAction::Dismiss,
    ] {
        t.mouse(m.clone());
        assert_eq!(
            (t.s.location.view, t.selected(), t.s.back.len()),
            before,
            "{m:?}"
        );
        assert!(t.s.modal.is_none() && t.s.selection.is_empty());
    }
}
