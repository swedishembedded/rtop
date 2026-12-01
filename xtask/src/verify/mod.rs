// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for measurement-driven
// simplification of production code for its clients. If your team needs
// expertise in software verification then you can procure our services by
// sending an email to info@swedishembedded.com.

//! Verification measurements of the production source: structure per
//! function and crate, the decision inventory, structural duplication, and
//! the complexity ratchet of `verification.toml`.
//!
//! `verification/baseline.json` holds the totals of the release the
//! simplification started from; every report shows the change against it.

mod clones;
mod decisions;
mod equivalence;
mod mcdc;
mod metrics;
mod ratchet;

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::arch::{self, deps, tree};
use metrics::{Function, Located};

pub use equivalence::equivalence;
pub use mcdc::{conformance as mcdc_conformance, workspace as mcdc};
pub use ratchet::{bless, check};

/// Sums over a set of production files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    pub files: usize,
    /// Production lines that hold code (blank and comment lines excluded).
    pub lines: usize,
    pub functions: usize,
    pub statements: usize,
    pub decisions: usize,
    pub conditions: usize,
    pub cyclomatic: usize,
    pub cognitive: usize,
    pub matches: usize,
    pub arms: usize,
    pub panics: usize,
    pub unsafe_blocks: usize,
    pub duplicate_tokens: usize,
    pub pub_items: usize,
}

impl Totals {
    fn add_function(&mut self, f: &Function) {
        self.functions += 1;
        self.statements += f.statements;
        self.decisions += f.decisions;
        self.conditions += f.conditions;
        self.cyclomatic += f.cyclomatic;
        self.cognitive += f.cognitive;
        self.matches += f.matches;
        self.arms += f.arms;
        self.panics += f.panics;
        self.unsafe_blocks += f.unsafe_blocks;
    }

    fn add(&mut self, o: &Totals) {
        *self = Totals {
            files: self.files + o.files,
            lines: self.lines + o.lines,
            functions: self.functions + o.functions,
            statements: self.statements + o.statements,
            decisions: self.decisions + o.decisions,
            conditions: self.conditions + o.conditions,
            cyclomatic: self.cyclomatic + o.cyclomatic,
            cognitive: self.cognitive + o.cognitive,
            matches: self.matches + o.matches,
            arms: self.arms + o.arms,
            panics: self.panics + o.panics,
            unsafe_blocks: self.unsafe_blocks + o.unsafe_blocks,
            duplicate_tokens: self.duplicate_tokens + o.duplicate_tokens,
            pub_items: self.pub_items + o.pub_items,
        };
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub crates: BTreeMap<String, Totals>,
    /// The product: every crate outside the tooling tier.
    pub total: Totals,
    pub functions: Vec<Function>,
    /// Duplicated tokens per function.
    pub duplicates: BTreeMap<String, usize>,
    pub decisions: Vec<Located>,
    pub clones: Vec<clones::Clone>,
}

/// Measures the production source of the workspace at `root`.
pub fn analyze(root: &Path) -> arch::Result<Report> {
    let packages = deps::packages(root)?;
    let files = tree::production_files(root, &packages)?;
    let mut crates: BTreeMap<String, Totals> = BTreeMap::new();
    let (mut functions, mut decisions, mut bodies) = (Vec::new(), Vec::new(), Vec::new());
    for f in &files {
        let text =
            std::fs::read_to_string(root.join(&f.path)).map_err(|e| format!("{}: {e}", f.path))?;
        let ast = syn::parse_file(&text).map_err(|e| format!("{}: {e}", f.path))?;
        let m = metrics::analyze(&ast, &metrics::module_path(&f.crate_name, &f.path), &f.path);
        let t = crates.entry(f.crate_name.clone()).or_default();
        t.files += 1;
        t.lines += f.lines.iter().filter(|l| !l.code.is_empty()).count();
        t.pub_items += m.pub_items;
        for mut func in m.functions {
            t.add_function(&func);
            func.crate_name = f.crate_name.clone();
            functions.push(func);
        }
        decisions.extend(m.decisions);
        bodies.extend(m.bodies);
    }
    let (duplicates, clones) = clones::find(&bodies);
    for f in &functions {
        if let (Some(n), Some(t)) = (duplicates.get(&f.id), crates.get_mut(&f.crate_name)) {
            t.duplicate_tokens += n;
        }
    }
    // The product is everything but the tooling tier (all of a tree
    // without an architecture).
    let tooling: Vec<String> = match root.join("architecture.toml").exists() {
        true => arch::config::load(root)?
            .crates
            .into_iter()
            .filter(|(_, tier)| tier == "tooling")
            .map(|(k, _)| k)
            .collect(),
        false => Vec::new(),
    };
    let mut total = Totals::default();
    crates
        .iter()
        .filter(|(k, _)| !tooling.contains(k))
        .for_each(|(_, t)| total.add(t));
    Ok(Report {
        crates,
        total,
        functions,
        duplicates: duplicates.into_iter().collect(),
        decisions,
        clones,
    })
}

/// The totals a simplification is measured against.
#[derive(Debug, Serialize, Deserialize)]
pub struct Baseline {
    pub revision: String,
    pub crates: BTreeMap<String, Totals>,
    pub total: Totals,
}

const BASELINE: &str = "verification/baseline.json";

/// Records the totals of the tree at `tree` (an export of `revision`) as
/// the baseline of the workspace at `root`.
pub fn baseline(root: &Path, tree: &Path, revision: &str) -> arch::Result<()> {
    let r = analyze(tree)?;
    let b = Baseline {
        revision: revision.to_owned(),
        crates: r.crates,
        total: r.total,
    };
    let text = serde_json::to_string_pretty(&b).map_err(|e| e.to_string())? + "\n";
    std::fs::write(root.join(BASELINE), text).map_err(|e| format!("{BASELINE}: {e}"))
}

fn load_baseline(root: &Path) -> Option<Baseline> {
    let text = std::fs::read_to_string(root.join(BASELINE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Prints the per-crate totals against the baseline and the hotspots, and
/// writes the full report as JSON to `json`.
pub fn complexity(root: &Path, json: &Path) -> arch::Result<()> {
    let r = analyze(root)?;
    let base = load_baseline(root);
    let policy = ratchet::load(root)?;
    let delta = |now: usize, then: Option<usize>| match then {
        Some(t) if t > 0 => format!(
            "{now} ({:+.1}%)",
            (now as f64 - t as f64) * 100.0 / t as f64
        ),
        _ => now.to_string(),
    };
    if let Some(b) = &base {
        println!("baseline: {}", b.revision);
    }
    println!(
        "{:<18} {:>15} {:>15} {:>15} {:>15} {:>15} {:>15}",
        "crate", "lines", "decisions", "conditions", "cyclomatic", "cognitive", "dup tokens"
    );
    let rows = r
        .crates
        .iter()
        .map(|(k, v)| (k.as_str(), v))
        .chain([("product", &r.total)]);
    for (name, t) in rows {
        let then = base.as_ref().and_then(|b| {
            if name == "product" {
                Some(b.total)
            } else {
                b.crates.get(name).copied()
            }
        });
        println!(
            "{name:<18} {:>15} {:>15} {:>15} {:>15} {:>15} {:>15}",
            delta(t.lines, then.map(|t| t.lines)),
            delta(t.decisions, then.map(|t| t.decisions)),
            delta(t.conditions, then.map(|t| t.conditions)),
            delta(t.cyclomatic, then.map(|t| t.cyclomatic)),
            delta(t.cognitive, then.map(|t| t.cognitive)),
            delta(t.duplicate_tokens, then.map(|t| t.duplicate_tokens)),
        );
    }
    let over = r
        .functions
        .iter()
        .filter(|f| !policy.limits.exceeded(f).is_empty())
        .count();
    println!(
        "\n{} functions, {over} over a review limit, {} decisions with more than {} conditions",
        r.functions.len(),
        r.decisions
            .iter()
            .filter(|d| d.decision.conditions.len() > policy.limits.conditions)
            .count(),
        policy.limits.conditions
    );
    let open = uncovered(root);
    println!(
        "\nhotspots (cognitive, cyclomatic, uncovered MC/DC{}, duplication, criticality, size)",
        if open.is_empty() {
            ": not measured, run make verify/mcdc"
        } else {
            ""
        }
    );
    for (score, f) in hotspots(&r, &policy, &open).into_iter().take(25) {
        println!(
            "  {score:5.3}  {}  cyc {} cog {} nest {} stmts {} dup {} mcdc-open {}  {}:{}",
            f.id,
            f.cyclomatic,
            f.cognitive,
            f.nesting,
            f.statements,
            r.duplicates.get(&f.id).copied().unwrap_or(0),
            open.get(&f.id).copied().unwrap_or(0),
            f.file,
            f.line
        );
    }
    if let Some(dir) = json.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
    std::fs::write(json, text).map_err(|e| format!("{}: {e}", json.display()))?;
    println!("\nreport: {}", json.display());
    Ok(())
}

/// Uncovered MC/DC conditions per function, from the last
/// `make verify/mcdc` (empty when it has not run). Decision identifiers do
/// not depend on lines, so the result stays meaningful across edits that do
/// not touch the decision.
fn uncovered(root: &Path) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(root.join(mcdc::REPORT)) else {
        return out;
    };
    let Ok(serde_json::Value::Array(decisions)) = serde_json::from_str(&text) else {
        return out;
    };
    for d in decisions {
        let missing = d["covered"].as_array().map_or(0, |c| {
            c.iter()
                .filter(|c| c == &&serde_json::Value::Bool(false))
                .count()
        });
        if let Some(f) = d["function"].as_str() {
            *out.entry(f.to_owned()).or_default() += missing;
        }
    }
    out
}

/// Functions ranked by a weighted score of normalized metrics: cognitive
/// 25%, cyclomatic 15%, uncovered MC/DC conditions 20%, duplication 20%,
/// criticality 15% and size 5%.
fn hotspots<'a>(
    r: &'a Report,
    policy: &ratchet::Policy,
    uncovered: &BTreeMap<String, usize>,
) -> Vec<(f64, &'a Function)> {
    let max =
        |m: fn(&Function) -> usize| r.functions.iter().map(m).max().unwrap_or(1).max(1) as f64;
    let (cog, cyc, size) = (
        max(|f| f.cognitive),
        max(|f| f.cyclomatic),
        max(|f| f.statements),
    );
    let dup = r.duplicates.values().copied().max().unwrap_or(1).max(1) as f64;
    let open = uncovered.values().copied().max().unwrap_or(1).max(1) as f64;
    let mut out: Vec<(f64, &Function)> = r
        .functions
        .iter()
        .map(|f| {
            let score = 0.25 * f.cognitive as f64 / cog
                + 0.15 * f.cyclomatic as f64 / cyc
                + 0.20 * r.duplicates.get(&f.id).copied().unwrap_or(0) as f64 / dup
                + 0.20 * uncovered.get(&f.id).copied().unwrap_or(0) as f64 / open
                + 0.15 * policy.criticality(&f.crate_name)
                + 0.05 * f.statements as f64 / size;
            (score, f)
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    out
}
