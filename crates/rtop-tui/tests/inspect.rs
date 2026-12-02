// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for drilling from a system
// overview down to one process or device for its clients. If your team
// needs expertise in operational diagnostics interfaces then you can
// procure our services by sending an email to info@swedishembedded.com.

//! The inspection page of one entity: identity, every metric with its
//! meaning and history, relationships, and the deep inspection of a process.

#[allow(dead_code)]
mod common;

use common::*;
use rtop_app::state::{Detail, Location};
use rtop_app::{Hit, View};
use rtop_collectors::inspect::{FdInfo, ProcessDetail, ThreadInfo};
use rtop_core::{EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, ProcessIdentity};
use rtop_linux::KernelError;
use rtop_linux::parse::pid::SmapsRollup;
use rtop_tui::theme;

fn pid1() -> EntityId {
    EntityId::new(EntityKind::Process, "1:1")
}

fn inspected() -> World {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        process(1, "init", 12.5)
            .text("cmdline", "/sbin/init --demo")
            .text("user", "root")
            .metric("rss_bytes", Metric::u64(3 << 20))
            .metric("threads", Metric::u64(4)),
        process(2, "child", 1.0),
    ]);
    b.edges(vec![EdgeUpdate::new(
        EdgeKind::ParentOf,
        pid1(),
        EntityId::new(EntityKind::Process, "2:1"),
        Evidence::KernelConfirmed,
    )]);
    let mut w = world_of(b.g);
    w.keys("1");
    w.keys("gg\r");
    w
}

fn detail() -> ProcessDetail {
    ProcessDetail {
        identity: ProcessIdentity {
            pid: 1,
            start_time_ticks: 1,
        },
        exe: Ok("/sbin/init".into()),
        cwd: Err(KernelError::PermissionDenied),
        memory: Ok(SmapsRollup {
            rss: Some(3 << 20),
            pss: Some(2 << 20),
            private: Some(1 << 20),
            shared: None,
            swap: Some(0),
            ..SmapsRollup::default()
        }),
        threads: vec![
            ThreadInfo {
                tid: 1,
                name: "init".into(),
                state: "sleeping",
                cpu_time_seconds: 1.5,
                last_cpu: Some(3),
            },
            ThreadInfo {
                tid: 7,
                name: "a-very-long-thread-name".into(),
                state: "running",
                cpu_time_seconds: 0.25,
                last_cpu: None,
            },
        ],
        threads_truncated: false,
        fds: Ok(vec![
            FdInfo {
                fd: 0,
                kind: "file",
                target: "/dev/null".into(),
                socket_inode: None,
            },
            FdInfo {
                fd: 3,
                kind: "socket",
                target: "socket:[42]".into(),
                socket_inode: Some(42),
            },
        ]),
        fds_truncated: false,
        limits: Ok(vec![
            ("Max open files".into(), "1024".into(), "4096".into()),
            (
                "Max cpu time".into(),
                "unlimited".into(),
                "unlimited".into(),
            ),
            (
                "Max address space".into(),
                "unlimited".into(),
                "unlimited".into(),
            ),
            ("Max locked memory".into(), "64".into(), "64".into()),
            (
                "Max stack size".into(),
                "8388608".into(),
                "unlimited".into(),
            ),
            ("Max processes".into(), "100".into(), "200".into()),
        ]),
        oom_score: Some(666),
        wchan: Some("do_epoll_wait".into()),
        namespaces: vec![
            ("pid".into(), "pid:[4026531836]".into()),
            ("net".into(), "[7]".into()),
        ],
    }
}

fn ready(w: &mut World, d: ProcessDetail) {
    w.s.detail = Some(Detail::Ready(Box::new(d)));
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_inspect_page_shows_identity_attributes_command_metrics_and_relations() {
    let w = inspected();
    assert_eq!(w.s.location.inspect, Some(pid1()));
    let shot = w.draw(160, 50);
    for want in [
        "╭ Inspect ",
        "process init (1)  process:1:1",
        "pid 1",
        "user root",
        "cmd /sbin/init --demo",
        "╭ Metrics ",
        "cpu_usage_percent",
        "12.5%",
        "rss_bytes",
        "3.00 MiB",
        "╭ Relationships 1 ",
        "child",
        "child (2)  process",
        "kernel confi…",
    ] {
        assert!(
            norm(&shot.text()).contains(&norm(want)),
            "{want}\n{}",
            shot.text()
        );
    }
    // `name` and `cmdline` are the title and the cmd line, not attributes.
    assert!(!shot.has("name init") && !shot.has("cmdline "));
    assert_eq!(shot.fg_of("process:1:1"), theme::FAINT);
    let (x, y) = shot.at("process init (1)");
    assert_eq!(shot.fg(x + 8, y), theme::ACCENT);
    // Metrics carry what they mean, dimmed.
    assert!(shot.has("CPU") || shot.has("Resident"), "{}", shot.text());
    // The relationship rows are targets and the panel is the Relations one.
    assert!(shot.hits.iter().any(|(_, h)| matches!(
        h,
        Hit::Row {
            panel: rtop_app::Panel::Relations,
            ..
        }
    )));
}

#[test]
fn wide_pages_put_metrics_and_relations_side_by_side_and_narrow_ones_stack_them() {
    let w = inspected();
    let side = w.draw(110, 50);
    let (m, r) = (side.at("╭ Metrics "), side.at("╭ Relationships"));
    assert_eq!(m.1, r.1);
    assert!(r.0 > m.0);
    let stack = w.draw(109, 50);
    let (m, r) = (stack.at("╭ Metrics "), stack.at("╭ Relationships"));
    assert_eq!(m.0, r.0);
    assert!(r.1 > m.1);
}

#[test]
fn metrics_with_history_show_a_sparkline_and_those_without_leave_it_blank() {
    let mut w = inspected();
    w.history(
        &pid1(),
        "cpu_usage_percent",
        &[Some(0.0), Some(50.0), Some(100.0)],
    );
    let shot = w.draw(160, 50);
    let (x, y) = shot.at("cpu_usage_percent");
    let line = shot.line(y);
    assert!(line.contains('▄') && line.contains('█'), "{line}");
    assert_eq!(
        shot.fg(line.chars().take_while(|c| *c != '█').count() as u16, y),
        theme::ACCENT
    );
    let (_, ry) = shot.at("rss_bytes");
    assert!(!shot.line(ry).contains('█') && !shot.line(ry).contains('▄'));
    let _ = x;
    // One sample is not a history; two are.
    let mut one = inspected();
    one.clear_history();
    one.history(&pid1(), "threads", &[Some(5.0)]);
    let shot = one.draw(160, 50);
    let (_, ty) = shot.at("threads");
    assert!(
        !shot
            .line(ty)
            .contains(['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']),
        "{}",
        shot.line(ty)
    );
    one.history(&pid1(), "threads", &[Some(2.0), Some(5.0)]);
    let shot = one.draw(160, 50);
    let (_, ty) = shot.at("threads");
    assert!(shot.line(ty).contains('█'), "{}", shot.line(ty));
}

#[test]
fn an_entity_that_is_gone_says_so_and_still_names_itself() {
    let mut w = inspected();
    let gone = EntityId::new(EntityKind::Process, "99:9");
    w.s.location = Location::inspecting(View::Processes, gone);
    let shot = w.draw(120, 40);
    assert!(shot.has("process 99:9  process:99:9"), "{}", shot.text());
    assert!(
        shot.has(
            "No longer observed: the entity exited or was removed. Actions on it are refused."
        )
    );
    assert_eq!(shot.fg_of("No longer observed"), theme::WARN);
    // Back is still offered.
    assert_eq!(shot.hits.at(7, 0), Some(&Hit::Back));
    // Unknown kinds are an entity.
    let odd = EntityId::parse("weird:thing");
    if let Some(odd) = odd {
        w.s.location = Location::inspecting(View::Processes, odd);
        assert!(w.draw(120, 40).has("entity "));
    }
}

#[test]
fn deep_inspection_reports_its_state_until_the_details_arrive() {
    let mut w = inspected();
    w.s.detail = None;
    let tall = |w: &World| w.draw(160, 60);
    assert!(tall(&w).has("╭ Deep inspection "));
    assert!(tall(&w).has("zc/zo fold · zM/zR all"));
    assert_eq!(tall(&w).fg_of("No detail requested"), theme::FAINT);
    w.s.detail = Some(Detail::Loading(ProcessIdentity {
        pid: 1,
        start_time_ticks: 1,
    }));
    assert!(tall(&w).has("Reading threads, descriptors and memory maps…"));
    assert_eq!(tall(&w).fg_of("Reading threads"), theme::DIM);
    w.s.detail = Some(Detail::Failed(
        ProcessIdentity {
            pid: 1,
            start_time_ticks: 1,
        },
        "process exited".into(),
    ));
    assert!(tall(&w).has("Detail unavailable: process exited"));
    assert_eq!(tall(&w).fg_of("Detail unavailable"), theme::WARN);
    // Short pages have no room for it.
    assert!(!w.draw(160, 20).has("Deep inspection"));
}

#[test]
fn a_ready_inspection_lists_memory_paths_threads_descriptors_namespaces_and_limits() {
    let mut w = inspected();
    ready(&mut w, detail());
    let wide = norm(&w.draw(200, 70).text());
    for want in [
        "▾ Memory (smaps_rollup)",
        "RSS 3.00 MiB PSS 2.00 MiB private 1.00 MiB shared N/A swap 0 B",
        "exe /sbin/init cwd N/A (permission denied)",
        "oom score 666 waiting in do_epoll_wait",
        "▾ Threads (2)",
        "1 init sleeping 1.5s cpu3",
        "7 a-very-long-thr… running 0.2s",
        "▾ Open descriptors (2)",
        "0 file /dev/null",
        "3 socket socket:[42]",
        "▾ Namespaces",
        "pid=[4026531836] net=[7]",
        "▾ Resource limits (soft / hard)",
        "Max open files 1024 / 4096",
        "Max address space unlimited / unlimited",
        "Max locked memory 64 / 64",
        "Max stack size 8388608 / unlimited",
        "Max processes 100 / 200",
    ] {
        assert!(wide.contains(want), "{want}\n{wide}");
    }
    assert!(
        !wide.contains("Max cpu time"),
        "only the limits that matter"
    );
    // In two columns from 100 cells inside the frame; below, one list.
    let two = w.draw(200, 70);
    let (a, b) = (two.at("▾ Memory"), two.at("▾ Open descriptors"));
    assert_eq!(a.1, b.1, "descriptors start beside the memory block");
    let one = w.draw(100, 70);
    assert!(one.at("▾ Open descriptors").1 > one.at("▾ Threads").1);
}

#[test]
fn failures_to_read_and_truncated_lists_are_marked_and_folded_sections_collapse() {
    let mut w = inspected();
    let mut d = detail();
    d.memory = Err(KernelError::NotFound);
    d.fds = Err(KernelError::PermissionDenied);
    d.limits = Err(KernelError::Unsupported);
    d.threads_truncated = true;
    d.oom_score = None;
    d.wchan = None;
    d.threads[0].last_cpu = None;
    ready(&mut w, d);
    let flat = norm(&w.draw(200, 70).text());
    for want in [
        "▾ Memory: N/A (not found)",
        "▾ Descriptors: N/A (permission denied)",
        "oom score N/A waiting in —",
        "▾ Threads (2+)",
        "▾ Namespaces",
    ] {
        assert!(flat.contains(want), "{want}\n{flat}");
    }
    assert!(
        !flat.contains("Resource limits"),
        "an unreadable limits file shows no section"
    );
    assert!(!flat.contains("cpu3"));
    // Open descriptors that were cut are marked.
    let mut d = detail();
    d.fds_truncated = true;
    ready(&mut w, d);
    assert!(norm(&w.draw(200, 70).text()).contains("▾ Open descriptors (2+)"));
    // Folded sections show only their heading, with the closed marker.
    let mut d = detail();
    d.fds_truncated = false;
    ready(&mut w, d);
    for (name, open, gone) in [
        ("threads", "▸ Threads (2)", "a-very-long-thr…"),
        ("descriptors", "▸ Open descriptors (2)", "/dev/null"),
        ("namespaces", "▸ Namespaces", "pid=[4026531836]"),
        (
            "limits",
            "▸ Resource limits (soft / hard)",
            "Max open files",
        ),
    ] {
        w.s.folded.clear();
        w.s.folded.insert(name);
        let flat = norm(&w.draw(200, 70).text());
        assert!(flat.contains(open), "{name}\n{flat}");
        assert!(!flat.contains(gone), "{name} still shows {gone}");
    }
}

#[test]
fn long_lists_are_cut_to_the_rows_the_pane_has() {
    let mut w = inspected();
    let mut d = detail();
    d.threads = (1..=200)
        .map(|t| ThreadInfo {
            tid: t,
            name: format!("t{t}"),
            state: "sleeping",
            cpu_time_seconds: 0.0,
            last_cpu: None,
        })
        .collect();
    d.fds = Ok((0..200)
        .map(|f| FdInfo {
            fd: f,
            kind: "file",
            target: format!("/f{f}"),
            socket_inode: None,
        })
        .collect());
    ready(&mut w, d);
    let shot = w.draw(200, 40);
    let text = shot.text();
    let threads = text.lines().filter(|l| l.contains("sleeping")).count();
    let fds = text.lines().filter(|l| l.contains(" file ")).count();
    assert!(threads > 0 && threads < 40, "{threads}");
    assert!(fds > 0 && fds < 40, "{fds}");
    assert!(text.contains("Threads (200)") && text.contains("Open descriptors (200)"));
}

#[test]
fn an_inspected_accelerator_gets_the_full_detail_below_its_metrics() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        nu(EntityKind::Gpu, "g0")
            .text("name", "Invented Accelerator")
            .metric("gpu_usage_percent", Metric::f64(40.0))
            .metric("vram_used_bytes", Metric::u64(1 << 30))
            .metric("vram_total_bytes", Metric::u64(4 << 30)),
    ]);
    let mut w = world_of(b.g);
    w.keys("7");
    w.keys("j\r");
    assert!(w.s.location.inspect.is_some());
    let tall = w.draw(160, 60);
    assert!(
        tall.has("╭ Metrics ") && tall.has("╭ Invented Accelerator · g0"),
        "{}",
        tall.text()
    );
    assert!(!tall.has("Deep inspection"));
    // Too short for the second pane: metrics and relations only.
    let short = w.draw(160, 20);
    assert!(!short.has("╭ Invented Accelerator ·"));
    // A process of the same height gets no deep pane either.
    let p = inspected();
    assert!(!p.draw(160, 20).has("Deep inspection"));
    assert!(p.draw(160, 26).has("Deep inspection"));
}

#[test]
fn metrics_are_formatted_by_the_unit_their_key_declares() {
    let mut b = Build::new();
    b.nodes(vec![
        host(),
        nu(EntityKind::Sensor, "s0")
            .text("name", "probe")
            .metric("rx_bytes_per_second", Metric::f64(2048.0))
            .metric("interrupts_per_second", Metric::f64(5.0))
            .metric("age_seconds", Metric::f64(3700.0))
            .metric("read_latency_ms", Metric::f64(1.5))
            .metric("temperature_celsius", Metric::f64(70.4))
            .metric("power_w", Metric::f64(75.0))
            .metric("frequency_mhz", Metric::f64(1500.0))
            .metric("threads", Metric::f64(4.0))
            .metric("cpu_usage_percent", Metric::f64(12.5))
            .metric("rss_bytes", Metric::f64(1048576.0)),
    ]);
    let mut w = world_of(b.g);
    w.s.location = Location::inspecting(View::Sensors, EntityId::new(EntityKind::Sensor, "s0"));
    let shot = w.draw(160, 50);
    for (key, want) in [
        ("rx_bytes_per_second", "2.00 KiB/s"),
        ("interrupts_per_second", "5.0/s"),
        ("age_seconds", "1h01m"),
        ("read_latency_ms", "1.50 ms"),
        ("temperature_celsius", "70°C"),
        ("power_w", "75.0 W"),
        ("frequency_mhz", "1.50 GHz"),
        ("threads", "4"),
        ("cpu_usage_percent", "12.5%"),
        ("rss_bytes", "1.00 MiB"),
    ] {
        let (_, y) = shot.at(key);
        assert!(
            norm(&shot.line(y)).contains(want),
            "{key}: {}",
            shot.line(y)
        );
    }
}

#[test]
fn the_identity_box_takes_its_lines_and_at_most_a_third_of_a_short_page() {
    let w = inspected();
    // Three lines and the frame, then the metrics.
    assert_eq!(w.draw(160, 50).at("╭ Metrics").1, 6);
    // On a short page a third of the body: 12 rows give 4.
    assert_eq!(w.draw(160, 14).at("╭ Metrics").1, 5);
}
