// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for MC/DC evidence on Rust
// code for its clients. If your team needs expertise in structural
// coverage then you can procure our services by sending an email to
// info@swedishembedded.com.

//! MC/DC by decision tracing.
//!
//! rustc has no MC/DC instrumentation (the unstable one was removed in
//! 2025), and per-condition branch counts cannot show independence. This
//! backend copies a workspace, rewrites every inventoried decision so each
//! evaluation records its condition vector (`instrument`), runs the tests
//! of the copy, and derives MC/DC from the recorded vectors (`evidence`).
//! `make verify/mcdc/conformance` checks the backend against constructs
//! with known answers before its numbers are trusted.

mod evidence;
mod instrument;
mod runtime;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::analyze;
use super::decisions::Kind;
use crate::arch::{Result, deps};

/// Where `make verify/mcdc` writes every decision's result.
pub const REPORT: &str = "target/verification/mcdc.json";

/// MC/DC of one decision.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub id: String,
    pub file: String,
    pub line: usize,
    pub function: String,
    pub crate_name: String,
    pub conditions: Vec<String>,
    /// False for a decision in a `const fn`, which cannot record.
    pub instrumented: bool,
    /// Distinct evaluations recorded.
    pub vectors: usize,
    /// Per condition: its independent effect is shown.
    pub covered: Vec<bool>,
    /// Its uncovered conditions are a reviewed exception
    /// (`verification/exceptions.toml`).
    pub excepted: bool,
    /// Why, and what stands in for the missing evidence.
    pub exception: Option<Excuse>,
}

/// An exception as the report carries it.
#[derive(Debug, Clone, Serialize)]
pub struct Excuse {
    category: Category,
    reason: String,
    evidence: String,
}

/// A decision whose uncovered conditions cannot be shown by any test on a
/// supported host, with the evidence that stands in for MC/DC.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Exception {
    decision: String,
    category: Category,
    reason: String,
    evidence: String,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    /// Needs hardware or a kernel feature a test host does not have.
    Hardware,
    /// Needs the host to fail (thread creation, memory) in a way tests
    /// cannot provoke without harming it.
    Environment,
    /// Shown infeasible: no input reaches the missing vector.
    Infeasible,
    /// A defensive check kept on purpose; the evidence names its review.
    Defensive,
}

const EXCEPTIONS: &str = "verification/exceptions.toml";

#[derive(Debug, Default, Deserialize)]
struct Exceptions {
    #[serde(default)]
    exception: Vec<Exception>,
}

/// Marks the excepted decisions; returns the stale exceptions: a decision
/// now fully covered, or gone from a crate that was measured.
fn apply_exceptions(root: &Path, outcomes: &mut [Outcome]) -> Result<Vec<String>> {
    let path = root.join(EXCEPTIONS);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let list: Exceptions = toml::from_str(&text).map_err(|e| format!("{EXCEPTIONS}: {e}"))?;
    let mut stale = Vec::new();
    for x in &list.exception {
        match outcomes.iter_mut().find(|o| o.id == x.decision) {
            Some(o) if o.covered.iter().any(|c| !c) => {
                o.excepted = true;
                o.exception = Some(Excuse {
                    category: x.category,
                    reason: x.reason.clone(),
                    evidence: x.evidence.clone(),
                });
            }
            Some(_) => stale.push(format!("stale exception: {} is fully covered", x.decision)),
            None => {
                let krate = x
                    .decision
                    .split("::")
                    .next()
                    .unwrap_or("")
                    .replace('_', "-");
                if outcomes.iter().any(|o| o.crate_name == krate) {
                    stale.push(format!("stale exception: {} no longer exists", x.decision));
                }
            }
        }
    }
    Ok(stale)
}

/// Instruments a copy of the workspace at `root` under `work`, runs `test`
/// (a cargo command line) in it, and returns the MC/DC of every decision.
pub fn run(root: &Path, work: &Path, test: &[&str]) -> Result<Vec<Outcome>> {
    let tree = work.join("src");
    let vectors = work.join("vectors");
    for d in [&tree, &vectors] {
        if d.exists() {
            std::fs::remove_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
    }
    copy_tree(root, &tree)?;
    std::fs::create_dir_all(&vectors).map_err(|e| format!("{}: {e}", vectors.display()))?;
    let report = analyze(&tree)?;
    let mut sites: BTreeMap<&str, HashMap<(super::decisions::Span, Kind), String>> =
        BTreeMap::new();
    for d in report.decisions.iter().filter(|d| d.instrumentable) {
        sites
            .entry(d.file.as_str())
            .or_default()
            .insert((d.decision.span, d.decision.kind), d.decision.id.clone());
    }
    for (file, sites) in &sites {
        let path = tree.join(file);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
        let mut ast = syn::parse_file(&text).map_err(|e| format!("{file}: {e}"))?;
        let n = instrument::instrument(&mut ast, sites);
        if n != sites.len() {
            return Err(format!(
                "{file}: instrumented {n} of {} inventoried decisions",
                sites.len()
            ));
        }
        std::fs::write(&path, instrument::print(&ast)).map_err(|e| format!("{file}: {e}"))?;
    }
    for p in deps::packages(&tree)? {
        for root_file in ["src/lib.rs", "src/main.rs"].map(|f| p.dir.join(f)) {
            if root_file.exists() {
                let text = std::fs::read_to_string(&root_file)
                    .map_err(|e| format!("{}: {e}", root_file.display()))?;
                // A recorded Boolean is computed into a parenthesised
                // value; the lint about it is noise in the copy.
                let text = format!("#![allow(unused_parens)]\n{text}{}", runtime::RUNTIME);
                std::fs::write(&root_file, text)
                    .map_err(|e| format!("{}: {e}", root_file.display()))?;
            }
        }
    }
    let status = Command::new(env!("CARGO"))
        .args(test)
        .current_dir(&tree)
        .env("CARGO_TARGET_DIR", work.join("target"))
        .env("RTOP_MCDC_DIR", &vectors)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!(
            "the instrumented tests failed ({status}); instrumentation must not change behaviour"
        ));
    }
    let recorded = evidence::load(&vectors)?;
    let crate_of: HashMap<&str, &str> = report
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f.crate_name.as_str()))
        .collect();
    Ok(report
        .decisions
        .iter()
        .map(|d| {
            let lets: Vec<bool> = d
                .decision
                .conditions
                .iter()
                .map(|c| c.starts_with("let "))
                .collect();
            let empty = Default::default();
            let vs = recorded.get(&d.decision.id).unwrap_or(&empty);
            Outcome {
                id: d.decision.id.clone(),
                file: d.file.clone(),
                line: d.decision.line,
                function: d.function.clone(),
                crate_name: crate_of
                    .get(d.function.as_str())
                    .copied()
                    .unwrap_or("")
                    .to_owned(),
                conditions: d.decision.conditions.clone(),
                instrumented: d.instrumentable,
                vectors: vs.len(),
                covered: evidence::independence(&lets, vs),
                excepted: false,
                exception: None,
            }
        })
        .collect())
}

/// Copies `from` to `to` without build output and version control.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let entries = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
        let name = entry.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        let (src, dst): (PathBuf, PathBuf) = (entry.path(), to.join(&name));
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", src.display()))?;
        if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else if kind.is_file() {
            std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// Totals of MC/DC obligations.
#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Summary {
    pub decisions: usize,
    pub evaluated: usize,
    pub conditions: usize,
    pub covered: usize,
    /// Uncovered conditions of excepted decisions.
    pub excepted: usize,
    pub uninstrumentable: usize,
}

pub fn summarize<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> Summary {
    let mut s = Summary::default();
    for o in outcomes {
        s.decisions += 1;
        if !o.instrumented {
            s.uninstrumentable += o.conditions.len();
            continue;
        }
        s.evaluated += usize::from(o.vectors > 0);
        s.conditions += o.covered.len();
        let covered = o.covered.iter().filter(|c| **c).count();
        s.covered += covered;
        if o.excepted {
            s.excepted += o.covered.len() - covered;
        }
    }
    s
}

/// `make verify/mcdc`: MC/DC of the workspace's tests, per crate, with the
/// full result in `target/verification/mcdc.json`. With a package, only its
/// own tests run and only its decisions are reported.
pub fn workspace(root: &Path, package: Option<&str>) -> Result<bool> {
    let work = root.join("target/verification/mcdc");
    let mut test = vec!["test", "--bins", "--tests", "--quiet"];
    match package {
        Some(p) => {
            // `--lib` fails for a package that is only a program.
            let has_lib = deps::packages(root)?
                .iter()
                .any(|k| k.name == p && k.dir.join("src/lib.rs").exists());
            if has_lib {
                test.push("--lib");
            }
            test.extend(["-p", p]);
        }
        None => test.extend(["--lib", "--workspace"]),
    }
    let mut outcomes: Vec<Outcome> = run(root, &work, &test)?
        .into_iter()
        .filter(|o| package.is_none_or(|p| o.crate_name == p))
        .collect();
    let stale = apply_exceptions(root, &mut outcomes)?;
    let mut by_crate: BTreeMap<&str, Vec<&Outcome>> = BTreeMap::new();
    for o in &outcomes {
        by_crate.entry(o.crate_name.as_str()).or_default().push(o);
    }
    println!(
        "{:<18} {:>10} {:>10} {:>11} {:>9} {:>9} {:>6} {:>8}",
        "crate", "decisions", "evaluated", "conditions", "covered", "excepted", "open", "MC/DC"
    );
    let rows = by_crate
        .iter()
        .map(|(k, v)| (*k, summarize(v.iter().copied())))
        .chain([("all", summarize(&outcomes))]);
    for (name, s) in rows {
        println!(
            "{name:<18} {:>10} {:>10} {:>11} {:>9} {:>9} {:>6} {:>7.1}%",
            s.decisions,
            s.evaluated,
            s.conditions,
            s.covered,
            s.excepted,
            s.conditions - s.covered - s.excepted,
            s.covered as f64 * 100.0 / s.conditions.max(1) as f64
        );
    }
    for s in &stale {
        eprintln!("{s}");
    }
    let path = root.join(REPORT);
    let text = serde_json::to_string_pretty(&outcomes).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("\nreport: {}", path.display());
    Ok(stale.is_empty())
}

/// `make verify/mcdc/conformance`: the backend against constructs whose
/// MC/DC is known (`verification/conformance/expected.toml`).
pub fn conformance(root: &Path) -> Result<bool> {
    let suite = root.join("verification/conformance");
    let work = root.join("target/verification/conformance");
    let outcomes = run(&suite, &work, &["test", "--quiet"])?;
    let text = std::fs::read_to_string(suite.join("expected.toml"))
        .map_err(|e| format!("expected.toml: {e}"))?;
    let expected: BTreeMap<String, Vec<String>> =
        toml::from_str(&text).map_err(|e| format!("expected.toml: {e}"))?;
    let mut actual: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for o in &outcomes {
        let marks: String = if o.instrumented {
            o.covered
                .iter()
                .map(|c| if *c { 'T' } else { '-' })
                .collect()
        } else {
            "const".to_owned()
        };
        actual.entry(o.function.clone()).or_default().push(marks);
    }
    let mut ok = true;
    for (f, want) in &expected {
        let got = actual.get(f).cloned().unwrap_or_default();
        if &got != want {
            ok = false;
            eprintln!("conformance: {f}: expected {want:?}, measured {got:?}");
        }
    }
    for f in actual.keys().filter(|f| !expected.contains_key(*f)) {
        ok = false;
        eprintln!(
            "conformance: {f}: measured {:?}, not in expected.toml",
            actual[f]
        );
    }
    if ok {
        println!(
            "MC/DC conformance: OK ({} decisions in {} functions)",
            outcomes.len(),
            expected.len()
        );
    }
    Ok(ok)
}
