// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for telling measured values from
// missing ones in monitoring interfaces for its clients. If your team needs
// expertise in honest telemetry display then you can procure our services
// by sending an email to info@swedishembedded.com.

//! How metrics become table cells: units, availability markers and
//! truncation to display width.

#[allow(dead_code)]
mod common;

use common::*;
use ratatui::style::Style;
use rtop_core::units::format_duration_secs;
use rtop_core::{CollectorState, EntityId, EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_tui::fmt::{self, Fmt};
use rtop_tui::theme;
use unicode_width::UnicodeWidthStr;

#[test]
fn every_format_prints_its_unit_and_precision() {
    for (f, v, want) in [
        (Fmt::Percent, 12.345, "12.3%"),
        (Fmt::Percent, 0.0, "0.0%"),
        (Fmt::Count, 42.0, "42"),
        (Fmt::Count, 41.6, "41.60"),
        (Fmt::Float1, 2.25, "2.2"),
        (Fmt::Float2, 2.256, "2.26"),
        (Fmt::Celsius, 71.6, "72°C"),
        (Fmt::Watts, 12.34, "12.3 W"),
        (Fmt::Ms, 1.234, "1.23 ms"),
        (Fmt::Bytes, 1_048_576.0, "1.00 MiB"),
        (Fmt::Rate, 2048.0, "2.00 KiB/s"),
        (Fmt::Duration, 93_784.0, "1d02h"),
        // Per-second counts: whole numbers from 100, kilo from 10 000.
        (Fmt::PerSecond, 0.0, "0.0/s"),
        (Fmt::PerSecond, 99.94, "99.9/s"),
        (Fmt::PerSecond, 100.0, "100/s"),
        (Fmt::PerSecond, 9_999.0, "9999/s"),
        (Fmt::PerSecond, 10_000.0, "10.0k/s"),
        (Fmt::PerSecond, 12_345.0, "12.3k/s"),
        // Clocks: MHz below one gigahertz, GHz from it.
        (Fmt::Mhz, 999.0, "999 MHz"),
        (Fmt::Mhz, 1000.0, "1.00 GHz"),
        (Fmt::Mhz, 4_250.0, "4.25 GHz"),
    ] {
        assert_eq!(fmt::value(v, f), want, "{f:?} {v}");
    }
    assert_eq!(
        fmt::value(93_784.0, Fmt::Duration),
        format_duration_secs(93_784.0)
    );
}

/// A node whose metrics come from a fresh and an aged collector.
fn aged() -> rtop_core::SystemGraph {
    let mut b = Build::new();
    b.nodes(vec![
        NodeUpdate::new(EntityKind::Host, EntityId::host())
            .metric("fresh", Metric::u64(7))
            .metric("fresh_est", Metric::f64(2.5))
            .metric("gone", unavailable(Unavailable::PermissionDenied))
            .metric("pending", unavailable(Unavailable::Pending))
            .metric("a", Metric::u64(10))
            .metric("b", Metric::u64(5)),
    ]);
    b.patch(
        OLD,
        vec![
            NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric("old", Metric::u64(7))
                .metric("old_est", Metric::f64(2.5))
                .metric("old_gone", unavailable(Unavailable::TimedOut)),
        ],
    );
    b.status(SRC, CollectorState::Available);
    b.status(OLD, CollectorState::Stale);
    b.g
}

#[test]
fn entries_mark_estimates_staleness_and_missing_data() {
    let g = aged();
    let n = g.node(&EntityId::host()).unwrap();
    let e = |k: &str| n.metrics.get(k);
    let faint = theme::faint();
    let dim = theme::dim();
    let plain = Style::default();

    assert_eq!(fmt::entry(&g, None, Fmt::Count), ("N/A".into(), faint));
    assert_eq!(fmt::entry(&g, e("fresh"), Fmt::Count), ("7".into(), plain));
    assert_eq!(fmt::entry(&g, e("old"), Fmt::Count), ("7*".into(), dim));
    assert_eq!(
        fmt::entry(&g, e("gone"), Fmt::Count),
        ("N/A (perm)".into(), faint)
    );
    assert_eq!(
        fmt::entry(&g, e("pending"), Fmt::Count),
        ("…".into(), faint)
    );
    // Unavailable data is never starred, whatever its collector's health.
    assert_eq!(
        fmt::entry(&g, e("old_gone"), Fmt::Count),
        ("N/A (timeout)".into(), faint)
    );
}

#[test]
fn estimates_are_tilded_and_starred_only_when_stale() {
    let mut b = Build::new();
    let est = |src_key: &'static str| {
        NodeUpdate::new(EntityKind::Host, EntityId::host()).metric(
            src_key,
            rtop_core::Metric::Estimated(rtop_core::Value::F64(2.5)),
        )
    };
    b.nodes(vec![est("fresh_est")]);
    b.patch(OLD, vec![est("old_est")]);
    b.status(SRC, CollectorState::Available);
    b.status(OLD, CollectorState::Stale);
    let n = b.g.node(&EntityId::host()).unwrap();
    assert_eq!(
        fmt::entry(&b.g, n.metrics.get("fresh_est"), Fmt::Float1),
        ("~2.5".into(), theme::dim())
    );
    assert_eq!(
        fmt::entry(&b.g, n.metrics.get("old_est"), Fmt::Float1),
        ("~2.5*".into(), theme::dim())
    );
    // Every staleness state marks, a healthy one does not.
    for (state, marked) in [
        (CollectorState::Available, false),
        (CollectorState::Degraded, false),
        (CollectorState::Stale, true),
        (CollectorState::Blocked, true),
        (CollectorState::Disabled, true),
    ] {
        b.status(OLD, state);
        let n = b.g.node(&EntityId::host()).unwrap();
        let (t, _) = fmt::entry(&b.g, n.metrics.get("old_est"), Fmt::Float1);
        assert_eq!(t.ends_with('*'), marked, "{state:?}");
    }
}

#[test]
fn spans_and_metrics_read_a_node_by_key() {
    let g = aged();
    let n = g.node(&EntityId::host()).unwrap();
    assert_eq!(fmt::metric(&g, n, "fresh", Fmt::Count).0, "7");
    assert_eq!(
        fmt::metric(&g, n, "absent", Fmt::Count),
        ("N/A".into(), theme::faint())
    );
    let s = fmt::span(&g, n, "old", Fmt::Count);
    assert_eq!((s.content.as_ref(), s.style), ("7*", theme::dim()));
}

#[test]
fn a_pair_sums_what_it_has_and_is_unavailable_only_when_both_are() {
    let g = aged();
    let n = g.node(&EntityId::host()).unwrap();
    let plain = Style::default();
    assert_eq!(fmt::pair(&g, n, "a", "b", Fmt::Count), ("15".into(), plain));
    assert_eq!(
        fmt::pair(&g, n, "a", "absent", Fmt::Count),
        ("10".into(), plain)
    );
    assert_eq!(
        fmt::pair(&g, n, "absent", "b", Fmt::Count),
        ("5".into(), plain)
    );
    // Neither: the first one's own marker.
    assert_eq!(
        fmt::pair(&g, n, "absent", "absent2", Fmt::Count),
        ("N/A".into(), theme::faint())
    );
    assert_eq!(
        fmt::pair(&g, n, "gone", "absent", Fmt::Count),
        ("N/A (perm)".into(), theme::faint())
    );
}

#[test]
fn truncation_counts_display_columns_and_marks_the_cut() {
    for (s, w, want) in [
        ("", 0, ""),
        ("abc", 3, "abc"),
        ("abcd", 3, "ab…"),
        ("abcd", 1, "…"),
        ("abcd", 0, ""),
        ("chromium-browser", 8, "chromiu…"),
        // A wide character that does not fit with the mark is dropped.
        ("日本語", 6, "日本語"),
        ("日本語", 5, "日本…"),
        ("日本語", 4, "日…"),
        ("a日本", 3, "a…"),
        // Zero-width characters take no room.
        ("e\u{301}e\u{301}", 2, "e\u{301}e\u{301}"),
    ] {
        let t = fmt::truncate(s, w);
        assert_eq!(t, want, "{s:?} to {w}");
        assert!(t.width() <= w.max(1));
    }
}
