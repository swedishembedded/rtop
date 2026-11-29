// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Tables of firewall rules, security events and collector health.

use ratatui::style::{Modifier, Style};
use rtop_app::view::{RowId, SortKey};
use rtop_core::{CollectorState, Severity, SystemGraph};

use super::{m, node};
use crate::fmt::Fmt;
use crate::theme;
use crate::widgets::Column;

pub fn firewall(g: &SystemGraph) -> Vec<Column<'_>> {
    vec![
        Column::new("RULE", 20, move |r, _, _| {
            (
                node(g, r).map_or("", |n| n.label()).to_owned(),
                Style::default(),
            )
        })
        .flex()
        .sort(SortKey::Name),
        Column::new("CHAIN", 14, move |r, _, _| {
            let n = node(g, r);
            (
                n.map_or(String::new(), |n| {
                    format!(
                        "{} {}",
                        n.text("family").unwrap_or(""),
                        n.text("chain").unwrap_or("")
                    )
                }),
                theme::dim(),
            )
        })
        .prio(4),
        Column::new("VERDICT", 8, move |r, _, _| {
            let v = node(g, r)
                .and_then(|n| n.text("verdict"))
                .unwrap_or("")
                .to_owned();
            let st = match v.as_str() {
                "drop" | "reject" => Style::default().fg(theme::BAD),
                "accept" => Style::default().fg(theme::GOOD),
                _ => theme::dim(),
            };
            (v, st)
        }),
        Column::new("PKT/S", 9, m(g, "packets_per_second", Fmt::PerSecond))
            .right()
            .sort(SortKey::Net),
        Column::new("RATE", 10, m(g, "bytes_per_second", Fmt::Rate))
            .right()
            .prio(5),
        Column::new("PACKETS", 10, m(g, "packets_total", Fmt::Count))
            .right()
            .prio(3),
        Column::new("BYTES", 9, m(g, "bytes_total", Fmt::Bytes))
            .right()
            .prio(2),
    ]
}

pub fn events(g: &SystemGraph) -> Vec<Column<'_>> {
    let ev = move |r: &RowId| match r {
        RowId::Seq(seq) => seq
            .checked_sub(g.events_dropped())
            .and_then(|i| g.events().nth(i as usize)),
        _ => None,
    };
    vec![
        Column::new("TIME", 8, move |r, _, _| {
            (
                ev(r).and_then(|e| e.wall_time).map_or("—".into(), clock),
                theme::dim(),
            )
        }),
        Column::new("SEV", 4, move |r, _, _| match ev(r).map(|e| e.severity) {
            Some(Severity::Critical) => (
                "CRIT".into(),
                Style::default().fg(theme::BAD).add_modifier(Modifier::BOLD),
            ),
            Some(Severity::Warning) => ("WARN".into(), Style::default().fg(theme::WARN)),
            Some(Severity::Info) => ("INFO".into(), theme::dim()),
            None => (String::new(), Style::default()),
        }),
        Column::new("TYPE", 8, move |r, _, _| {
            (
                ev(r).map_or("", |e| e.category.as_str()).to_owned(),
                Style::default().fg(theme::CYAN),
            )
        })
        .prio(3),
        Column::new("EVENT", 30, move |r, _, _| {
            (
                ev(r).map_or(String::new(), |e| e.message.clone()),
                Style::default(),
            )
        })
        .flex(),
    ]
}

/// `HH:MM:SS` UTC of a Unix timestamp (no local timezone database needed).
fn clock(t: f64) -> String {
    let s = t as u64 % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

pub fn collectors(g: &SystemGraph) -> Vec<Column<'_>> {
    let st = move |r: &RowId| match r {
        RowId::Collector(c) => g
            .collectors()
            .find(|(id, _)| id.as_str() == *c)
            .map(|(_, s)| s),
        _ => None,
    };
    vec![
        Column::new("SOURCE", 11, |r, _, _| match r {
            RowId::Collector(c) => ((*c).to_owned(), Style::default()),
            _ => (String::new(), Style::default()),
        }),
        Column::new("STATUS", 11, move |r, _, _| match st(r) {
            Some(s) => (
                s.state.as_str().to_owned(),
                Style::default().fg(match s.state {
                    CollectorState::Available => theme::GOOD,
                    CollectorState::Degraded
                    | CollectorState::Pending
                    | CollectorState::Disabled => theme::WARN,
                    _ => theme::BAD,
                }),
            ),
            None => (String::new(), Style::default()),
        }),
        Column::new("COST", 8, move |r, _, _| {
            (
                st(r).and_then(|s| s.last_duration).map_or("—".into(), |d| {
                    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
                }),
                theme::dim(),
            )
        })
        .right()
        .prio(4),
        Column::new("EVERY", 6, move |r, _, _| {
            (
                st(r).map_or(String::new(), |s| {
                    format!("{:.1}s", s.interval.as_secs_f64())
                }),
                theme::dim(),
            )
        })
        .right()
        .prio(3),
        Column::new("MISSED", 6, move |r, _, _| {
            (
                st(r).map_or(String::new(), |s| s.missed_deadlines.to_string()),
                theme::dim(),
            )
        })
        .right()
        .prio(2),
        Column::new("DETAIL", 20, move |r, _, _| {
            (
                st(r)
                    .and_then(|s| {
                        s.detail
                            .clone()
                            .or_else(|| s.reason.map(|r| r.as_str().to_owned()))
                    })
                    .unwrap_or_default(),
                theme::dim(),
            )
        })
        .flex(),
    ]
}
