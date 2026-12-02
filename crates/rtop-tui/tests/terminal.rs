// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for terminal input handling that
// never blocks a monitor for its clients. If your team needs expertise in
// terminal drivers and mouse protocols then you can procure our services by
// sending an email to info@swedishembedded.com.

//! Terminal input translation: keys, the clipboard encoding, and mouse events
//! turned into semantic actions against the frame the user was looking at.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode as CtKey, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use rtop_app::input::{Key, KeyCode};
use rtop_app::{Hit, MouseAction, Panel, RowId, SplitId};
use rtop_tui::HitMap;
use rtop_tui::hits::{Axis, Splitter};
use rtop_tui::terminal::{MouseTracker, base64, convert_key};

fn key(code: CtKey, mods: KeyModifiers, kind: KeyEventKind) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: mods,
        kind,
        state: KeyEventState::NONE,
    }
}

#[test]
fn keys_are_translated_with_their_modifiers_and_releases_are_ignored() {
    let none = KeyModifiers::NONE;
    let press = KeyEventKind::Press;
    for (code, want) in [
        (CtKey::Enter, KeyCode::Enter),
        (CtKey::Esc, KeyCode::Esc),
        (CtKey::Backspace, KeyCode::Backspace),
        (CtKey::Tab, KeyCode::Tab),
        (CtKey::BackTab, KeyCode::BackTab),
        (CtKey::Up, KeyCode::Up),
        (CtKey::Down, KeyCode::Down),
        (CtKey::Left, KeyCode::Left),
        (CtKey::Right, KeyCode::Right),
        (CtKey::Home, KeyCode::Home),
        (CtKey::End, KeyCode::End),
        (CtKey::PageUp, KeyCode::PageUp),
        (CtKey::PageDown, KeyCode::PageDown),
        (CtKey::Delete, KeyCode::Delete),
        (CtKey::F(5), KeyCode::F(5)),
        (CtKey::Char('x'), KeyCode::Char('x')),
        (CtKey::Char('G'), KeyCode::Char('G')),
    ] {
        assert_eq!(
            convert_key(key(code, none, press)),
            Some(Key::plain(want)),
            "{code:?}"
        );
    }
    // Holding a key repeats it; releasing it does nothing.
    assert_eq!(
        convert_key(key(CtKey::Down, none, KeyEventKind::Repeat)),
        Some(Key::plain(KeyCode::Down))
    );
    assert_eq!(
        convert_key(key(CtKey::Down, none, KeyEventKind::Release)),
        None
    );
    // Keys rtop has no command for.
    for code in [CtKey::Insert, CtKey::Null, CtKey::CapsLock, CtKey::Menu] {
        assert_eq!(convert_key(key(code, none, press)), None, "{code:?}");
    }
}

#[test]
fn control_and_alt_are_kept_and_control_letters_are_lower_case() {
    let press = KeyEventKind::Press;
    // Terminals report Ctrl+D as an upper-case letter with some protocols.
    assert_eq!(
        convert_key(key(CtKey::Char('D'), KeyModifiers::CONTROL, press)),
        Some(Key::ctrl('d'))
    );
    assert_eq!(
        convert_key(key(CtKey::Char('d'), KeyModifiers::CONTROL, press)),
        Some(Key::ctrl('d'))
    );
    // Without control the case is the user's.
    assert_eq!(
        convert_key(key(CtKey::Char('D'), KeyModifiers::SHIFT, press)),
        Some(Key::ch('D'))
    );
    assert_eq!(
        convert_key(key(CtKey::Char('x'), KeyModifiers::ALT, press)),
        Some(Key {
            code: KeyCode::Char('x'),
            ctrl: false,
            alt: true
        })
    );
    assert_eq!(
        convert_key(key(
            CtKey::Up,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
            press
        )),
        Some(Key {
            code: KeyCode::Up,
            ctrl: true,
            alt: true
        })
    );
}

#[test]
fn the_clipboard_encoding_is_standard_base64() {
    for (i, o) in [
        (&b""[..], ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
        (
            b"Many hands make light work.",
            "TWFueSBoYW5kcyBtYWtlIGxpZ2h0IHdvcmsu",
        ),
        // The two non-alphanumeric symbols and every sextet boundary.
        (&[0xfb], "+w=="),
        (&[0xff, 0xfe, 0xfd], "//79"),
        (&[0x00, 0x10, 0x83], "ABCD"),
        (&[0xff, 0xff], "//8="),
        ("ü".as_bytes(), "w7w="),
    ] {
        assert_eq!(base64(i), o, "{i:?}");
    }
    let every: Vec<u8> = (0..=255).collect();
    let enc = base64(&every);
    assert_eq!(enc.len(), 344);
    assert!(enc.ends_with("=="));
    assert!(enc.starts_with("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4v"));
}

// ----- the mouse -------------------------------------------------------------

fn ev(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }
}

fn with(mods: KeyModifiers, mut e: MouseEvent) -> MouseEvent {
    e.modifiers = mods;
    e
}

fn down(x: u16, y: u16) -> MouseEvent {
    ev(MouseEventKind::Down(MouseButton::Left), x, y)
}

fn row(n: &'static str) -> Hit {
    Hit::Row {
        panel: Panel::Processes,
        row: RowId::Collector(n),
    }
}

/// Two rows on top of each other at x 0..10, a detail pane beside them, and
/// a panel behind everything.
fn map() -> HitMap {
    let mut h = HitMap::default();
    h.panel(Rect::new(0, 0, 30, 10), Panel::Processes);
    h.push(Rect::new(0, 0, 10, 1), row("a"));
    h.push(Rect::new(0, 1, 10, 1), row("b"));
    h.push(Rect::new(20, 0, 10, 5), Hit::Detail);
    h
}

const T0: fn() -> Instant = Instant::now;

fn ms(base: Instant, n: u64) -> Instant {
    base + Duration::from_millis(n)
}

#[test]
fn a_press_selects_and_a_second_quick_press_on_the_same_row_opens_it() {
    let h = map();
    let t = T0();
    for (second_at, second_row, want_double) in [
        (399, 0, true),
        (400, 0, false),
        (1000, 0, false),
        (100, 1, false),
    ] {
        let mut m = MouseTracker::default();
        assert_eq!(
            m.translate(down(1, 0), &h, t),
            Some(MouseAction::Click(row("a")))
        );
        let second = m.translate(down(1, second_row), &h, ms(t, second_at));
        let target = if second_row == 0 { row("a") } else { row("b") };
        let want = if want_double {
            MouseAction::DoubleClick(target)
        } else {
            MouseAction::Click(target)
        };
        assert_eq!(
            second,
            Some(want),
            "second press after {second_at} ms on row {second_row}"
        );
    }
    // A double click is spent: the third press starts a new pair.
    let mut m = MouseTracker::default();
    m.translate(down(1, 0), &h, t);
    assert!(matches!(
        m.translate(down(1, 0), &h, ms(t, 50)),
        Some(MouseAction::DoubleClick(_))
    ));
    assert_eq!(
        m.translate(down(1, 0), &h, ms(t, 100)),
        Some(MouseAction::Click(row("a")))
    );
    assert!(matches!(
        m.translate(down(1, 0), &h, ms(t, 150)),
        Some(MouseAction::DoubleClick(_))
    ));
    // Nothing under the pointer: nothing happens, and the earlier press still counts.
    let mut m = MouseTracker::default();
    m.translate(down(1, 0), &h, t);
    assert_eq!(m.translate(down(15, 8), &h, ms(t, 10)), None);
    assert!(matches!(
        m.translate(down(1, 0), &h, ms(t, 20)),
        Some(MouseAction::DoubleClick(_))
    ));
}

#[test]
fn modifiers_turn_a_press_into_a_toggle_or_a_range_and_never_a_double_click() {
    let h = map();
    let t = T0();
    for (mods, want) in [
        (
            KeyModifiers::CONTROL,
            Some(MouseAction::ToggleClick(row("a"))),
        ),
        (KeyModifiers::SHIFT, Some(MouseAction::RangeClick(row("a")))),
        (
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            Some(MouseAction::ToggleClick(row("a"))),
        ),
        // Other modifiers leave a plain click.
        (KeyModifiers::ALT, Some(MouseAction::Click(row("a")))),
    ] {
        let mut m = MouseTracker::default();
        assert_eq!(m.translate(with(mods, down(1, 0)), &h, t), want, "{mods:?}");
    }
    // Twice in a row is two toggles.
    let mut m = MouseTracker::default();
    let ctrl = with(KeyModifiers::CONTROL, down(1, 0));
    m.translate(ctrl, &h, t);
    assert_eq!(
        m.translate(ctrl, &h, ms(t, 10)),
        Some(MouseAction::ToggleClick(row("a")))
    );
    // On nothing, nothing.
    for mods in [
        KeyModifiers::CONTROL,
        KeyModifiers::SHIFT,
        KeyModifiers::ALT,
    ] {
        let mut m = MouseTracker::default();
        assert_eq!(
            m.translate(with(mods, down(15, 8)), &h, t),
            None,
            "{mods:?}"
        );
    }
}

#[test]
fn right_clicks_carry_the_target_and_the_position_for_the_menu() {
    let h = map();
    let mut m = MouseTracker::default();
    let right = |x, y| ev(MouseEventKind::Down(MouseButton::Right), x, y);
    assert_eq!(
        m.translate(right(3, 1), &h, T0()),
        Some(MouseAction::RightClick {
            hit: row("b"),
            x: 3,
            y: 1
        })
    );
    assert_eq!(m.translate(right(15, 8), &h, T0()), None);
    // Other buttons do nothing.
    for e in [
        ev(MouseEventKind::Down(MouseButton::Middle), 1, 0),
        ev(MouseEventKind::Up(MouseButton::Right), 1, 0),
        ev(MouseEventKind::Drag(MouseButton::Right), 1, 0),
        ev(MouseEventKind::Moved, 1, 0),
        ev(MouseEventKind::ScrollLeft, 1, 0),
        ev(MouseEventKind::ScrollRight, 1, 0),
    ] {
        assert_eq!(m.translate(e, &h, T0()), None, "{e:?}");
    }
}

#[test]
fn the_wheel_scrolls_the_detail_it_is_over_else_the_panel_under_it() {
    let h = map();
    let mut m = MouseTracker::default();
    let wheel = |k, x, y| ev(k, x, y);
    assert_eq!(
        m.translate(wheel(MouseEventKind::ScrollDown, 22, 1), &h, T0()),
        Some(MouseAction::ScrollDetail { lines: 3 })
    );
    assert_eq!(
        m.translate(wheel(MouseEventKind::ScrollUp, 22, 1), &h, T0()),
        Some(MouseAction::ScrollDetail { lines: -3 })
    );
    assert_eq!(
        m.translate(wheel(MouseEventKind::ScrollDown, 2, 0), &h, T0()),
        Some(MouseAction::Scroll {
            panel: Some(Panel::Processes),
            lines: 3
        })
    );
    assert_eq!(
        m.translate(wheel(MouseEventKind::ScrollUp, 12, 8), &h, T0()),
        Some(MouseAction::Scroll {
            panel: Some(Panel::Processes),
            lines: -3
        })
    );
    assert_eq!(
        m.translate(wheel(MouseEventKind::ScrollDown, 50, 20), &h, T0()),
        Some(MouseAction::Scroll {
            panel: None,
            lines: 3
        })
    );
}

#[test]
fn a_press_outside_an_open_modal_dismisses_it_and_inside_it_acts() {
    let mut h = map();
    h.modal = Some(Rect::new(4, 4, 10, 4));
    h.push(Rect::new(4, 4, 10, 1), Hit::MenuItem(0));
    let mut m = MouseTracker::default();
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        assert_eq!(
            m.translate(ev(MouseEventKind::Down(button), 1, 0), &h, T0()),
            Some(MouseAction::Dismiss),
            "{button:?}"
        );
    }
    assert_eq!(
        m.translate(down(5, 4), &h, T0()),
        Some(MouseAction::Click(Hit::MenuItem(0)))
    );
    // Only presses dismiss: the wheel and releases outside pass through.
    assert_eq!(
        m.translate(ev(MouseEventKind::ScrollDown, 1, 0), &h, T0()),
        Some(MouseAction::Scroll {
            panel: Some(Panel::Processes),
            lines: 3
        })
    );
    assert_eq!(
        m.translate(ev(MouseEventKind::Up(MouseButton::Left), 1, 0), &h, T0()),
        None
    );
    // Without a modal the same press is a click.
    let h = map();
    assert_eq!(
        m.translate(down(1, 0), &h, T0()),
        Some(MouseAction::Click(row("a")))
    );
}

fn border_map(modal: bool) -> HitMap {
    let mut h = HitMap::default();
    h.panel(Rect::new(0, 0, 40, 40), Panel::Processes);
    h.push(Rect::new(0, 0, 40, 1), Hit::Panel(Panel::Processes));
    h.push(Rect::new(0, 21, 40, 1), Hit::Panel(Panel::Mounts));
    h.push(Rect::new(0, 22, 40, 5), row("below"));
    // Two lines thick: the first pane's last line and the second's first.
    h.splitter(Splitter {
        id: SplitId("a"),
        axis: Axis::Vertical,
        line: Rect::new(0, 20, 40, 2),
        boundary: 21,
        start: 2,
        len: 40,
    });
    h.splitter(Splitter {
        id: SplitId("b"),
        axis: Axis::Horizontal,
        line: Rect::new(30, 30, 2, 8),
        boundary: 31,
        start: 0,
        len: 100,
    });
    if modal {
        h.modal = Some(Rect::new(0, 0, 1, 1));
    }
    h
}

#[test]
fn dragging_a_border_resizes_relative_to_where_it_was_grabbed() {
    let h = border_map(false);
    let t = T0();
    let drag = |x, y| ev(MouseEventKind::Drag(MouseButton::Left), x, y);
    let up = |x, y| ev(MouseEventKind::Up(MouseButton::Left), x, y);

    // Grabbed on the first line (y 20): the boundary (21) is one below the pointer.
    let mut m = MouseTracker::default();
    assert_eq!(
        m.translate(down(5, 20), &h, t),
        None,
        "a press on a border only arms the drag"
    );
    assert_eq!(
        m.translate(drag(5, 12), &h, ms(t, 10)),
        Some(MouseAction::Resize {
            split: SplitId("a"),
            permille: 275
        })
    );
    assert_eq!(
        m.translate(up(5, 12), &h, ms(t, 20)),
        Some(MouseAction::Resize {
            split: SplitId("a"),
            permille: 275
        })
    );
    // Released: moving the pointer is not a drag any more.
    assert_eq!(m.translate(drag(5, 30), &h, ms(t, 30)), None);

    // Grabbed on the second line (y 21): the boundary is under the pointer.
    let mut m = MouseTracker::default();
    m.translate(down(5, 21), &h, t);
    assert_eq!(
        m.translate(drag(5, 22), &h, ms(t, 10)),
        Some(MouseAction::Resize {
            split: SplitId("a"),
            permille: 500
        })
    );

    // A border between side-by-side panes follows x.
    let mut m = MouseTracker::default();
    m.translate(down(31, 33), &h, t);
    assert_eq!(
        m.translate(drag(51, 0), &h, ms(t, 10)),
        Some(MouseAction::Resize {
            split: SplitId("b"),
            permille: 510
        })
    );

    // Releasing without moving is a click, not a resize.
    let mut m = MouseTracker::default();
    m.translate(down(5, 20), &h, t);
    assert_eq!(m.translate(up(5, 20), &h, ms(t, 10)), None);
    assert_eq!(m.translate(up(5, 20), &h, ms(t, 20)), None);
    // A drag needs a press on a border first.
    let mut m = MouseTracker::default();
    assert_eq!(m.translate(drag(5, 12), &h, t), None);
    assert_eq!(m.translate(up(5, 12), &h, t), None);
    // Other buttons do not drag.
    m.translate(down(5, 20), &h, t);
    assert_eq!(
        m.translate(ev(MouseEventKind::Drag(MouseButton::Right), 5, 12), &h, t),
        None
    );
    // A later plain press elsewhere abandons the drag.
    m.translate(down(5, 22), &h, ms(t, 5));
    assert_eq!(m.translate(drag(5, 12), &h, ms(t, 10)), None);
}

#[test]
fn a_press_on_a_border_focuses_only_a_pane_title_and_a_second_one_resets_it() {
    let h = border_map(false);
    let t = T0();
    let mut m = MouseTracker::default();
    // The border's second line is the next pane's title line: focus that pane.
    assert_eq!(
        m.translate(down(5, 21), &h, t),
        Some(MouseAction::Click(Hit::Panel(Panel::Mounts)))
    );
    // Quickly again on the same border: reset, whichever line is hit.
    assert_eq!(
        m.translate(down(5, 20), &h, ms(t, 399)),
        Some(MouseAction::ResetSplit(SplitId("a")))
    );
    // Reset is spent: the next press arms a drag again.
    assert_eq!(m.translate(down(5, 20), &h, ms(t, 450)), None);

    // Too slow, or another border: no reset.
    for (second, at) in [((5, 20), 400), ((31, 33), 100), ((5, 20), 5_000)] {
        let mut m = MouseTracker::default();
        m.translate(down(5, 20), &h, t);
        let got = m.translate(down(second.0, second.1), &h, ms(t, at));
        assert!(
            !matches!(got, Some(MouseAction::ResetSplit(_))),
            "{second:?} after {at}: {got:?}"
        );
    }

    // A reset also forgets the last row click: a row pressed right after is a fresh click.
    let mut m = MouseTracker::default();
    assert_eq!(
        m.translate(down(5, 23), &h, t),
        Some(MouseAction::Click(row("below")))
    );
    m.translate(down(5, 20), &h, ms(t, 50));
    assert!(matches!(
        m.translate(down(5, 20), &h, ms(t, 100)),
        Some(MouseAction::ResetSplit(_))
    ));
    assert_eq!(
        m.translate(down(5, 23), &h, ms(t, 150)),
        Some(MouseAction::Click(row("below")))
    );
}

#[test]
fn an_open_modal_covers_the_borders_beneath_it() {
    let h = border_map(true);
    let mut m = MouseTracker::default();
    // The press is outside the modal: it dismisses and never grabs a border.
    assert_eq!(
        m.translate(down(5, 20), &h, T0()),
        Some(MouseAction::Dismiss)
    );
    // Inside the modal the border is not there to grab: a plain click on what is there.
    let mut h = border_map(true);
    h.modal = Some(Rect::new(0, 0, 40, 40));
    assert_eq!(
        m.translate(down(5, 23), &h, T0()),
        Some(MouseAction::Click(row("below")))
    );
    assert_eq!(
        m.translate(ev(MouseEventKind::Drag(MouseButton::Left), 5, 12), &h, T0()),
        None
    );
}
