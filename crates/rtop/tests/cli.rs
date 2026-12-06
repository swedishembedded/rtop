// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! End-to-end tests of the `rtop` command line.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

mod common;
use common::Sysroot;

fn rtop() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rtop"))
}

#[test]
fn stats_json_on_demo_machine_is_a_valid_graph() {
    let out = rtop()
        .args(["--stats", "--json", "--demo", "--interval", "200ms"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout is pure JSON");
    let nodes = doc["nodes"].as_array().unwrap();
    let host = nodes.iter().find(|n| n["kind"] == "host").unwrap();
    assert_eq!(host["hostname"], "demo-host");
    assert!(
        host["metrics"]["cpu_usage_percent"].is_number(),
        "rates need two samples"
    );
    assert!(
        nodes
            .iter()
            .any(|n| n["kind"] == "container" && n["name"] == "postgres-db")
    );
    assert!(
        doc["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "communicates_with")
    );
}

#[test]
fn stats_yaml_on_live_system_has_no_terminal_escapes() {
    let out = rtop()
        .args(["--stats", "--interval", "200ms"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("schema_version: 2\n"));
    assert!(!text.contains('\x1b'));
    assert!(text.contains("kind: process"));
}

/// `rtop --stats | head`: the reader is gone before the document is
/// written (collection takes at least the sample window), which is the
/// reader's choice and not an error.
#[test]
fn broken_pipe_is_not_an_error() {
    let mut child = rtop()
        .args(["--stats", "--demo", "--interval", "300ms"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let status = wait(&mut child, Duration::from_secs(30));
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(status.success(), "{err}");
    assert!(err.is_empty(), "stderr: {err}");
}

/// A failing output that is not a closed pipe is reported and fails.
#[test]
fn a_full_output_device_fails_the_snapshot() {
    let out = rtop()
        .args(["--stats", "--demo", "--interval", "200ms"])
        .stdout(
            std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("rtop: writing output"));
}

/// Waits for `child` to exit, killing it when it does not within `limit`.
fn wait(child: &mut Child, limit: Duration) -> ExitStatus {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let status = child.wait().unwrap();
    panic!("did not exit within {limit:?} (killed: {status})");
}

#[test]
fn strict_fails_a_captured_tree_that_lacks_what_collectors_need() {
    let tree = Sysroot::new("strict");
    let args = ["--stats", "--json", "--interval", "200ms", "--sysroot"];
    let lenient = rtop().args(args).arg(&tree.0).output().unwrap();
    assert!(
        lenient.status.success(),
        "{}",
        String::from_utf8_lossy(&lenient.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&lenient.stdout).unwrap();
    assert_eq!(doc["complete"], false);

    let strict = rtop()
        .args(args)
        .arg(&tree.0)
        .arg("--strict")
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&strict.stderr).contains("incomplete collection"));
    assert!(serde_json::from_slice::<serde_json::Value>(&strict.stdout).is_ok());
}

#[test]
fn stats_on_the_live_system_without_cluster_agents() {
    let out = rtop()
        .args(["--stats", "--no-cluster", "--interval", "200ms"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("schema_version: 2\n"));
}

#[test]
fn the_interactive_interface_needs_a_terminal_for_output() {
    let out = rtop().stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
    assert!(out.stdout.is_empty());
}

fn agent(interval: &str) -> Child {
    rtop()
        .args(["--agent", "--interval", interval])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn the_agent_streams_json_lines_until_stdin_closes() {
    let mut child = agent("200ms");
    let mut lines = BufReader::new(child.stdout.take().unwrap());
    for _ in 0..2 {
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let report: serde_json::Value = serde_json::from_str(&line).expect("one JSON object");
        assert!(report.is_object(), "{line}");
    }
    drop(child.stdin.take());
    assert!(wait(&mut child, Duration::from_secs(10)).success());
}

/// One report per interval, the first one after the first interval: the
/// k-th line never arrives before k intervals have passed (a loaded host
/// may deliver later, and then catch up, but never earlier).
#[test]
fn the_agent_reports_once_per_interval() {
    let interval = Duration::from_millis(500);
    let start = Instant::now();
    let mut child = agent("500ms");
    let mut lines = BufReader::new(child.stdout.take().unwrap());
    for k in 1..=3u32 {
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "line {k}");
        assert!(
            start.elapsed() + Duration::from_millis(50) >= interval * k,
            "line {k} after {:?}",
            start.elapsed()
        );
    }
    drop(child.stdin.take());
    assert!(wait(&mut child, Duration::from_secs(10)).success());
}

#[test]
fn the_agent_ends_quietly_when_its_reader_goes_away() {
    let mut child = agent("100ms");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(!line.is_empty());
    // stdin stays open: only the closed output ends the agent.
    let status = wait(&mut child, Duration::from_secs(10));
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(status.success(), "{err}");
    assert!(err.is_empty(), "stderr: {err}");
}

#[test]
fn the_agent_reports_an_output_that_fails() {
    let mut child = rtop()
        .args(["--agent", "--interval", "100ms"])
        .stdin(Stdio::piped())
        .stdout(
            std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = wait(&mut child, Duration::from_secs(10));
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(err.contains("rtop --agent:"), "{err}");
}

#[test]
fn invalid_arguments_fail_with_usage() {
    let out = rtop()
        .args(["--stats", "--interval", "forever"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid duration"));
    assert!(
        !rtop().arg("--json").output().unwrap().status.success(),
        "--json requires --stats"
    );
}

/// `--strict` turns an incomplete snapshot into exit status 2 while still
/// printing the document; the demo machine is always incomplete because it
/// has no rtop process for the self-monitoring collector to measure.
#[test]
fn strict_fails_an_incomplete_snapshot_but_still_prints_it() {
    let lenient = rtop()
        .args(["--stats", "--json", "--demo", "--interval", "200ms"])
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&lenient.stdout).unwrap();
    assert_eq!(doc["complete"], false);
    assert!(
        lenient.status.success(),
        "incomplete is not an error by default"
    );

    let strict = rtop()
        .args([
            "--stats",
            "--json",
            "--demo",
            "--interval",
            "200ms",
            "--strict",
        ])
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(2));
    let doc: serde_json::Value =
        serde_json::from_slice(&strict.stdout).expect("document still printed");
    assert!(doc["nodes"].as_array().is_some_and(|n| !n.is_empty()));
    assert!(String::from_utf8_lossy(&strict.stderr).contains("monitor"));
}

#[test]
fn capabilities_say_what_each_resource_measures_and_why_not() {
    let out = rtop()
        .args(["--capabilities", "--json", "--demo", "--interval", "200ms"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let gpu = doc["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "Demo Integrated Graphics")
        .expect("the demo integrated GPU");
    assert_eq!(gpu["driver"], "i915");
    let capability = |key: &str| &gpu["capabilities"][key];
    assert_eq!(capability("gpu_usage_percent")["status"], "estimated");
    assert_eq!(capability("power_w")["status"], "permission_denied");
    assert_eq!(capability("frequency_mhz")["status"], "available");
    assert!(
        capability("frequency_mhz")["description"]
            .as_str()
            .is_some_and(|d| !d.is_empty())
    );
    // Process and socket entities are traffic, not capabilities.
    assert!(
        !doc["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["kind"] == "process" || r["kind"] == "socket")
    );
    assert_eq!(
        doc["unimplemented"][0]["interface"],
        "/sys/class/fpga_region"
    );
    assert_eq!(doc["unimplemented"][0]["entries"][0], "region0");
    assert!(doc["collectors"]["gpu"]["status"].is_string());
}

#[test]
fn container_management_is_asked_for_only_where_something_could_act() {
    let help = rtop().arg("--help").output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("--manage-containers"));
    for other in [
        ["--stats"].as_slice(),
        &["--capabilities"],
        &["--sysroot", "/"],
    ] {
        let out = rtop()
            .arg("--manage-containers")
            .args(other)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{other:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("cannot be used with"),
            "{other:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn only_a_compose_file_that_resolves_is_trusted() {
    let alone = rtop().args(["--compose-file", "x.yml"]).output().unwrap();
    assert!(!alone.status.success());
    assert!(String::from_utf8_lossy(&alone.stderr).contains("--manage-containers"));
    let missing = rtop()
        .args([
            "--manage-containers",
            "--compose-file",
            "/nonexistent/compose.yml",
        ])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let err = String::from_utf8_lossy(&missing.stderr);
    assert!(
        err.contains("compose file /nonexistent/compose.yml"),
        "{err}"
    );
}
