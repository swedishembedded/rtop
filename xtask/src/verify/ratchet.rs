// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The complexity ratchet of `verification.toml`.
//!
//! - `[limits]`: a function over any limit needs an `[[allow.function]]`
//!   entry, whose values it may not exceed.
//! - `[totals.<crate>]`: high-water marks of each crate's structure.
//!
//! Marks and entries only move through `make verify/bless`, which refuses
//! any increase unless asked to record growth (`GROW=1`), a reviewed
//! decision for a new capability. A mark above the live value fails too, so
//! the file always states the current structure; a stale entry fails.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::metrics::Function;
use super::{Report, Totals, analyze};
use crate::arch::Result;

const FILE: &str = "verification.toml";
const MARKER: &str = "# Ratchet: written by `make verify/bless`; values may only shrink.";

/// The per-function measures limits apply to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Measures {
    pub cyclomatic: usize,
    pub cognitive: usize,
    pub nesting: usize,
    pub statements: usize,
    /// Atomic conditions of the largest decision.
    pub conditions: usize,
    pub params: usize,
}

impl Measures {
    pub fn of(f: &Function) -> Measures {
        Measures {
            cyclomatic: f.cyclomatic,
            cognitive: f.cognitive,
            nesting: f.nesting,
            statements: f.statements,
            conditions: f.max_conditions,
            params: f.params,
        }
    }

    fn pairs(&self) -> [(&'static str, usize); 6] {
        [
            ("cyclomatic", self.cyclomatic),
            ("cognitive", self.cognitive),
            ("nesting", self.nesting),
            ("statements", self.statements),
            ("conditions", self.conditions),
            ("params", self.params),
        ]
    }

    /// The measures of `f` over these limits: `(name, value, limit)`.
    pub fn exceeded(&self, f: &Function) -> Vec<(&'static str, usize, usize)> {
        Measures::of(f)
            .pairs()
            .into_iter()
            .zip(self.pairs())
            .filter(|((_, v), (_, l))| v > l)
            .map(|((n, v), (_, l))| (n, v, l))
            .collect()
    }
}

fn mark_pairs(t: &Totals) -> [(&'static str, usize); 8] {
    [
        ("lines", t.lines),
        ("decisions", t.decisions),
        ("conditions", t.conditions),
        ("cyclomatic", t.cyclomatic),
        ("cognitive", t.cognitive),
        ("duplicate_tokens", t.duplicate_tokens),
        ("panics", t.panics),
        ("unsafe_blocks", t.unsafe_blocks),
    ]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub limits: Measures,
    /// Weight of a crate's functions in the hotspot ranking (0..1).
    #[serde(default)]
    criticality: BTreeMap<String, f64>,
    #[serde(default)]
    totals: BTreeMap<String, BTreeMap<String, usize>>,
    #[serde(default)]
    allow: Allow,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Allow {
    #[serde(default)]
    function: Vec<AllowFunction>,
}

#[derive(Debug, Deserialize)]
struct AllowFunction {
    id: String,
    #[serde(flatten)]
    marks: Measures,
}

impl Policy {
    pub fn criticality(&self, crate_name: &str) -> f64 {
        self.criticality.get(crate_name).copied().unwrap_or(0.0)
    }
}

pub fn load(root: &Path) -> Result<Policy> {
    let path = root.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text)
}

fn parse(text: &str) -> Result<Policy> {
    toml::from_str(text).map_err(|e| format!("{FILE}: {e}"))
}

/// Every violation of the ratchet.
pub fn check(root: &Path) -> Result<Vec<String>> {
    Ok(violations(&load(root)?, &analyze(root)?))
}

fn violations(p: &Policy, r: &Report) -> Vec<String> {
    let mut v = Vec::new();
    let allowed: BTreeMap<&str, &Measures> = p
        .allow
        .function
        .iter()
        .map(|a| (a.id.as_str(), &a.marks))
        .collect();
    let mut used = Vec::new();
    for f in &r.functions {
        let over = p.limits.exceeded(f);
        if over.is_empty() {
            continue;
        }
        let Some(marks) = allowed.get(f.id.as_str()) else {
            let what: Vec<String> = over
                .iter()
                .map(|(n, x, l)| format!("{n} {x} > {l}"))
                .collect();
            v.push(format!(
                "complexity: {} ({}:{}) has {}; simplify it",
                f.id,
                f.file,
                f.line,
                what.join(", ")
            ));
            continue;
        };
        used.push(f.id.as_str());
        for ((n, x), (_, m)) in Measures::of(f).pairs().into_iter().zip(marks.pairs()) {
            if x > m {
                v.push(format!(
                    "complexity grew: {} {n} is {x}, its mark is {m}",
                    f.id
                ));
            } else if x < m {
                v.push(format!(
                    "complexity shrank: lower the {n} mark of {} from {m} to {x} (`make verify/bless`)",
                    f.id
                ));
            }
        }
    }
    for a in p
        .allow
        .function
        .iter()
        .filter(|a| !used.contains(&a.id.as_str()))
    {
        v.push(format!(
            "stale [[allow.function]] entry: {} is within the limits or gone",
            a.id
        ));
    }
    for (krate, t) in &r.crates {
        let marks = p.totals.get(krate);
        for (n, x) in mark_pairs(t) {
            match marks.and_then(|m| m.get(n)) {
                None => v.push(format!("totals: {krate} has no {n} mark (`make verify/bless`)")),
                Some(&m) if x > m => v.push(format!(
                    "totals grew: {krate} {n} is {x}, its mark is {m}; simplify, or record reviewed growth with `make verify/bless GROW=1`"
                )),
                Some(&m) if x < m => v.push(format!(
                    "totals shrank: lower the {n} mark of {krate} from {m} to {x} (`make verify/bless`)"
                )),
                Some(_) => {}
            }
        }
    }
    for krate in p.totals.keys().filter(|k| !r.crates.contains_key(*k)) {
        v.push(format!("stale [totals.{krate}]: no such crate"));
    }
    v
}

/// Rewrites the ratchet section from the live tree. Without `grow`, any
/// value above its current mark is refused.
pub fn bless(root: &Path, grow: bool) -> Result<()> {
    let path = root.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let policy = parse(&text)?;
    let report = analyze(root)?;
    if !grow {
        let growth: Vec<String> = violations(&policy, &report)
            .into_iter()
            .filter(|v| {
                v.starts_with("complexity:")
                    || v.starts_with("complexity grew")
                    || v.starts_with("totals grew")
                    || (v.contains("has no") && !policy.totals.is_empty())
            })
            .collect();
        if !growth.is_empty() {
            return Err(format!(
                "refusing to record growth (review it, then `make verify/bless GROW=1`):\n  {}",
                growth.join("\n  ")
            ));
        }
    }
    std::fs::write(&path, blessed(&text, &policy, &report))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn blessed(text: &str, p: &Policy, r: &Report) -> String {
    let mut out: String = text
        .split_inclusive('\n')
        .take_while(|l| l.trim() != MARKER)
        .collect();
    out.push_str(MARKER);
    out.push('\n');
    for (krate, t) in &r.crates {
        out.push_str(&format!("\n[totals.{krate}]\n"));
        for (n, x) in mark_pairs(t) {
            out.push_str(&format!("{n} = {x}\n"));
        }
    }
    let mut over: Vec<&Function> = r
        .functions
        .iter()
        .filter(|f| !p.limits.exceeded(f).is_empty())
        .collect();
    over.sort_by(|a, b| a.id.cmp(&b.id));
    for f in over {
        out.push_str(&format!("\n[[allow.function]]\nid = \"{}\"\n", f.id));
        for (n, x) in Measures::of(f).pairs() {
            out.push_str(&format!("{n} = {x}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "[limits]\ncyclomatic = 3\ncognitive = 99\nnesting = 99\nstatements = 99\nconditions = 99\nparams = 99\n";

    fn report(cyclomatic: usize) -> Report {
        let f = Function {
            id: "c::f".into(),
            crate_name: "c".into(),
            cyclomatic,
            ..Function::default()
        };
        let mut t = Totals::default();
        t.add_function(&f);
        Report {
            crates: [("c".to_owned(), t)].into(),
            total: t,
            functions: vec![f],
            duplicates: BTreeMap::new(),
            decisions: Vec::new(),
            clones: Vec::new(),
        }
    }

    #[test]
    fn blessed_marks_hold_until_the_structure_changes() {
        let p = parse(HEAD).unwrap();
        let v = violations(&p, &report(5));
        assert!(v.iter().any(|v| v.contains("cyclomatic 5 > 3")), "{v:?}");
        let text = blessed(HEAD, &p, &report(5));
        let p = parse(&text).unwrap();
        assert!(violations(&p, &report(5)).is_empty(), "{text}");
        // Re-blessing is idempotent.
        assert_eq!(blessed(&text, &p, &report(5)), text);
        let grew = violations(&p, &report(6));
        assert!(
            grew.iter().any(|v| v.contains("complexity grew")),
            "{grew:?}"
        );
        assert!(grew.iter().any(|v| v.contains("totals grew")), "{grew:?}");
        let shrank = violations(&p, &report(4));
        assert!(
            shrank.iter().any(|v| v.contains("complexity shrank")),
            "{shrank:?}"
        );
        let within = violations(&p, &report(2));
        assert!(within.iter().any(|v| v.contains("stale")), "{within:?}");
    }
}
