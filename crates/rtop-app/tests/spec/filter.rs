// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for finding the one process or
// device that matters among thousands for its clients. If your team needs
// expertise in operator-facing filter languages then you can procure our
// services by sending an email to info@swedishembedded.com.

//! The search and filter expression language: what each term form selects.

use crate::support;

use rtop_app::filter::Filter;
use rtop_core::{
    CollectorId, EntityKind, GraphPatch, Metric, NodeUpdate, SystemGraph, Timestamp, Unavailable,
};

fn graph_of(n: NodeUpdate) -> SystemGraph {
    let mut g = SystemGraph::default();
    let mut p = GraphPatch::new(CollectorId("t"), 1, Timestamp(1));
    p.node(n);
    g.apply(p);
    g
}

fn matches(expr: &str, n: NodeUpdate) -> bool {
    let g = graph_of(n);
    Filter::parse(expr)
        .unwrap_or_else(|e| panic!("{expr}: {e}"))
        .matches(g.nodes().next().unwrap())
}

fn proc_node() -> NodeUpdate {
    support::process(42, "chrome")
        .text("cmdline", "/opt/chrome --type=renderer")
        .text("user", "alice")
        .text("state", "sleeping")
        .text("state_code", "S")
}

#[test]
fn a_bare_word_matches_name_command_line_pid_or_the_id_of_non_processes() {
    // (expression, node, expected): each row isolates one source of a match.
    let iface = |name: &str| support::node(EntityKind::Interface, "eth9", name);
    let cases: Vec<(&str, NodeUpdate, bool)> = vec![
        ("chrom", proc_node(), true),
        ("CHROM", proc_node(), true),
        ("renderer", proc_node(), true),
        ("42", proc_node(), true),
        ("4", proc_node(), false), // a PID matches whole, not by digits
        ("firefox", proc_node(), false),
        // The id of a process is not searched: "100" is only in its id.
        ("100", proc_node(), false),
        ("eth9", iface("uplink"), true),
        ("uplink", iface("uplink"), true),
        ("nothing", iface("uplink"), false),
    ];
    for (expr, n, expected) in cases {
        let id = n.id.to_string();
        assert_eq!(matches(expr, n), expected, "{expr} on {id}");
    }
}

#[test]
fn the_word_pid_alone_is_text_not_a_comparison() {
    assert!(matches("pid", support::process(1, "pidfile")));
    assert!(!matches("pid", support::process(1, "chrome")));
}

#[test]
fn attribute_terms_compare_by_containment_and_state_by_code_or_name() {
    let cases: Vec<(&str, bool)> = vec![
        ("user:ali", true),
        ("USER:ALICE", true),
        ("user:bob", false),
        ("name:chr", true),
        ("name:fire", false),
        ("cmd:renderer", true),
        ("cmdline:--type", true),
        ("cmd:gpu", false),
        ("kind:proc", true),
        ("kind:iface", false),
        // One letter is the state code, compared whole and ignoring case.
        ("state:S", true),
        ("state:s", true),
        ("state:D", false),
        // Longer values are matched against the state's name.
        ("state:sleep", true),
        ("state:run", false),
        ("nokey:x", false),
    ];
    for (expr, expected) in cases {
        assert_eq!(matches(expr, proc_node()), expected, "{expr}");
    }
}

#[test]
fn state_names_need_the_name_and_codes_need_the_code() {
    // No state name known: a long value cannot match, a code still can.
    let n = || support::process(1, "p").text("state_code", "D");
    assert!(matches("state:D", n()));
    assert!(!matches("state:disk", n()));
    // No code known: a single letter cannot match the name's first letter.
    let n = || support::process(1, "p").text("state", "sleeping");
    assert!(!matches("state:s", n()));
}

#[test]
fn attributes_of_every_type_are_matched_by_their_text() {
    let n = || {
        support::process(1, "p")
            .attr("nice", -5i64)
            .attr("threads_total", 12u64)
            .attr("container", true)
    };
    for (expr, expected) in [
        ("nice:-5", true),
        ("nice:5", true),
        ("nice:7", false),
        ("threads_total:12", true),
        ("threads_total:13", false),
        ("container:true", true),
        ("container:false", false),
    ] {
        assert_eq!(matches(expr, n()), expected, "{expr}");
    }
}

#[test]
fn numeric_terms_compare_with_the_operator_and_units() {
    let n = || {
        support::process(42, "p")
            .metric("cpu_usage_percent", Metric::f64(12.0))
            .metric("rss_bytes", Metric::u64(2 << 30))
            .metric("virtual_bytes", Metric::u64(4 << 30))
            .metric("threads", Metric::u64(8))
            .metric("age_seconds", Metric::f64(7200.0))
            .metric("gpu_usage_percent", Metric::f64(30.0))
            .metric("nice", Metric::f64(5.0))
    };
    let cases: Vec<(&str, bool)> = vec![
        ("cpu>11.9", true),
        ("cpu>12", false),
        ("cpu>=12", true),
        ("cpu>=12.1", false),
        ("cpu<12.1", true),
        ("cpu<12", false),
        ("cpu<=12", true),
        ("cpu<=11.9", false),
        ("cpu=12", true),
        ("cpu=12.0000001", false),
        ("CPU>1", true),
        ("rss>1GiB", true),
        ("mem>3GiB", false),
        ("memory<3GiB", true),
        ("virt>3GiB", true),
        ("vsz>5GiB", false),
        ("threads=8", true),
        ("threads>8", false),
        ("age>1h", true),
        ("age>3h", false),
        ("gpu>=30", true),
        ("nice=5", true),
        ("pid=42", true),
        ("pid>41", true),
        ("pid>=42", true),
        ("pid<42", false),
        ("pid<=42", true),
        ("pid>42", false),
        // The comparison is joined to a metric by AND like any other term.
        ("cpu>10 rss>1GiB", true),
        ("cpu>10 rss>3GiB", false),
    ];
    for (expr, expected) in cases {
        assert_eq!(matches(expr, n()), expected, "{expr}");
    }
}

#[test]
fn equality_tolerates_only_rounding_noise() {
    let n = |v| support::process(1, "p").metric("cpu_usage_percent", Metric::f64(v));
    assert!(matches("cpu=0", n(0.0)));
    assert!(matches("cpu=0", n(5e-10)));
    assert!(!matches("cpu=0", n(1e-9)));
    assert!(!matches("cpu=0", n(-1e-9)));
    assert!(matches("cpu=7", n(7.0 - 5e-10)));
}

#[test]
fn unavailable_or_missing_values_never_match_a_comparison() {
    let pending = || {
        support::process(1, "p").metric(
            "cpu_usage_percent",
            Metric::Unavailable(Unavailable::Pending),
        )
    };
    let none = || support::node(EntityKind::Interface, "x", "x");
    for expr in ["cpu>=0", "cpu<1", "cpu=0", "cpu<=0", "cpu>-1"] {
        assert!(!matches(expr, pending()), "{expr} on pending");
        assert!(!matches(expr, none()), "{expr} on missing");
    }
    // A node without a PID has no PID to compare.
    assert!(!matches("pid>=0", none()));
}

#[test]
fn rate_families_add_the_first_two_values_present() {
    let io = |read: Option<f64>, write: Option<f64>| {
        let mut n = support::process(1, "p");
        if let Some(r) = read {
            n = n.metric("io_read_bytes_per_second", Metric::f64(r));
        }
        if let Some(w) = write {
            n = n.metric("io_write_bytes_per_second", Metric::f64(w));
        }
        n
    };
    // Read and write count together.
    assert!(matches("io>150", io(Some(100.0), Some(100.0))));
    assert!(!matches("io>250", io(Some(100.0), Some(100.0))));
    assert!(matches("io=200", io(Some(100.0), Some(100.0))));
    // One alone stands for itself; neither never matches.
    assert!(matches("io=100", io(None, Some(100.0))));
    assert!(matches("io=100", io(Some(100.0), None)));
    assert!(!matches("io>=0", io(None, None)));
    // Block devices report the same family under shorter names.
    let dev = support::node(EntityKind::BlockDevice, "sda", "sda")
        .metric("read_bytes_per_second", Metric::f64(10.0))
        .metric("write_bytes_per_second", Metric::f64(5.0));
    assert!(matches("io=15", dev));
    // Network: transmit and receive count together as well.
    let net = || {
        support::node(EntityKind::Interface, "e", "e")
            .metric("rx_bytes_per_second", Metric::f64(1000.0))
            .metric("tx_bytes_per_second", Metric::f64(500.0))
    };
    assert!(matches("net=1500", net()));
    assert!(matches("net>1KiB", net()));
}

#[test]
fn byte_families_use_the_first_value_present_not_the_sum() {
    let n = support::process(1, "p")
        .metric("rss_bytes", Metric::u64(100))
        .metric("memory_current_bytes", Metric::u64(900));
    assert!(matches("rss=100", n));
    let n = support::node(EntityKind::Gpu, "g", "g")
        .metric("vram_used_bytes", Metric::u64(7))
        .metric("used_bytes", Metric::u64(9));
    assert!(matches("mem=7", n));
    let n = support::node(EntityKind::Sensor, "s", "s")
        .metric("value", Metric::f64(55.0))
        .metric("temperature_celsius", Metric::f64(99.0));
    assert!(matches("temp=55", n));
    let n = support::process(1, "p")
        .metric("swap_bytes", Metric::u64(3))
        .metric("swap_current_bytes", Metric::u64(4));
    assert!(matches("swap=3", n));
}

#[test]
fn boolean_structure_binds_and_tighter_than_or() {
    let n = || {
        support::process(42, "chrome")
            .text("user", "alice")
            .metric("cpu_usage_percent", Metric::f64(12.0))
    };
    let cases: Vec<(&str, bool)> = vec![
        ("chrome user:alice", true),
        ("chrome AND user:alice", true),
        ("chrome and user:alice", true),
        ("chrome && user:alice", true),
        ("chrome AND user:root", false),
        ("firefox OR chrome", true),
        ("firefox or chrome", true),
        ("firefox || chrome", true),
        ("firefox OR nginx", false),
        // a OR (b AND c)
        ("firefox OR chrome user:alice", true),
        ("firefox OR chrome user:root", false),
        ("firefox user:alice OR chrome cpu>10", true),
        ("firefox user:alice OR chrome cpu>50", false),
        // Dangling operators and empty groups change nothing.
        ("OR chrome", true),
        ("chrome OR", true),
        ("chrome OR OR firefox", true),
        ("AND", true),
        ("", true),
        ("   ", true),
    ];
    for (expr, expected) in cases {
        assert_eq!(matches(expr, n()), expected, "{expr:?}");
    }
}

#[test]
fn negation_with_bang_or_leading_dash() {
    let n = || support::process(42, "chrome").text("user", "alice");
    for (expr, expected) in [
        ("!chrome", false),
        ("-chrome", false),
        ("!firefox", true),
        ("-firefox", true),
        ("!user:alice", false),
        ("-user:bob", true),
        ("!!chrome", true),
        ("!-chrome", true),
        ("!cpu>10", true), // an unavailable value is not "greater", so its negation holds
        ("chrome !firefox", true),
        ("chrome !alice", true),
        // A lone dash is the text "-", not an empty negation.
        ("-", false),
        // A lone bang negates the empty text, which every row contains.
        ("!", false),
    ] {
        assert_eq!(matches(expr, n()), expected, "{expr}");
    }
    assert!(matches("-", support::process(1, "a-b")));
}

#[test]
fn incomplete_attribute_forms_are_plain_text() {
    // "user:" and ":x" name no attribute, so they search for those letters.
    let n = || support::process(1, "p").text("user", "alice");
    assert!(!matches("user:", n()));
    assert!(matches("user:", support::process(1, "user:")));
    assert!(matches(":x", support::process(1, "a:x")));
    assert!(!matches(":x", support::process(1, "ax")));
}

#[test]
fn malformed_comparisons_are_rejected_with_an_explanation() {
    for (expr, needle) in [
        ("bogus>1", "unknown metric 'bogus'"),
        ("cpu>", "cannot read '' as a value for cpu"),
        ("rss>lots", "cannot read 'lots' as a value for rss"),
        ("pid=abc", "'abc' is not a PID"),
        ("pid>", "'' is not a PID"),
        ("chrome !bogus>1", "unknown metric 'bogus'"),
        (
            "chrome OR age>soon",
            "cannot read 'soon' as a value for age",
        ),
    ] {
        let e = Filter::parse(expr).expect_err(expr);
        assert!(e.contains(needle), "{expr}: {e}");
    }
}

#[test]
fn a_filter_reports_its_source_and_whether_it_selects_anything() {
    let f = Filter::parse("  cpu>10 chrome ").unwrap();
    assert_eq!(f.source(), "cpu>10 chrome");
    assert!(!f.is_empty());
    for blank in ["", " ", "AND", "OR", "and or"] {
        assert!(Filter::parse(blank).unwrap().is_empty(), "{blank:?}");
    }
    assert!(Filter::default().is_empty());
    assert_eq!(Filter::default().source(), "");
    let any = graph_of(support::process(1, "p"));
    assert!(Filter::default().matches(any.nodes().next().unwrap()));
}
