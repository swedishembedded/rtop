// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Copied code: two places that share a run of significant lines should share
//! one implementation instead.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::config::Config;
use super::tree::SourceFile;

/// Whether a line says something: punctuation, imports and attributes recur
/// by nature.
fn significant(code: &str) -> bool {
    code.chars().any(char::is_alphanumeric)
        && !["use ", "pub use ", "#[", "mod ", "pub mod "]
            .iter()
            .any(|p| code.starts_with(p))
}

/// Shared significant lines per pair of files: how many of the first file's
/// lines are copies, and the first place they start in each.
#[derive(Debug, Default)]
struct Shared {
    lines: BTreeSet<usize>,
    at: Option<(usize, usize)>,
}

fn shared(files: &[SourceFile], window: usize) -> BTreeMap<(usize, usize), Shared> {
    let code: Vec<Vec<(usize, &str)>> = files
        .iter()
        .map(|f| {
            f.lines
                .iter()
                .filter(|l| significant(&l.code))
                .map(|l| (l.number, l.code.as_str()))
                .collect()
        })
        .collect();
    let mut first: HashMap<Vec<&str>, (usize, usize)> = HashMap::new();
    let mut out: BTreeMap<(usize, usize), Shared> = BTreeMap::new();
    for (f, lines) in code.iter().enumerate() {
        for (start, w) in lines.windows(window).enumerate() {
            let key: Vec<&str> = w.iter().map(|(_, c)| *c).collect();
            let (g, other) = *first.entry(key).or_insert((f, start));
            // Overlapping windows of one file are one place, not a copy.
            if g == f && start < other + window {
                continue;
            }
            let s = out.entry((g, f)).or_default();
            s.lines.extend(w.iter().map(|(n, _)| *n));
            s.at.get_or_insert((code[g][other].0, w[0].0));
        }
    }
    out
}

pub fn check(cfg: &Config, files: &[SourceFile]) -> Vec<String> {
    let mut v = Vec::new();
    let mut used = BTreeSet::new();
    for ((a, b), s) in shared(files, cfg.limits.duplicate_lines) {
        let (a, b) = (&files[a].path, &files[b].path);
        let (at_a, at_b) = s.at.unwrap_or_default();
        let n = s.lines.len();
        match cfg
            .allow
            .duplicate
            .iter()
            .position(|d| d.files == [a.clone(), b.clone()])
        {
            Some(i) if n == cfg.allow.duplicate[i].lines => {
                used.insert(i);
            }
            Some(i) => {
                used.insert(i);
                let d = &cfg.allow.duplicate[i];
                v.push(format!(
                    "duplicate code changed: {a} and {b} share {n} lines, the reviewed number is {} (kept because: {})",
                    d.lines,
                    d.why.trim()
                ));
            }
            None => v.push(format!(
                "duplicate code: {n} lines of {b}:{at_b} repeat {a}:{at_a}; move them into one shared implementation"
            )),
        }
    }
    for (i, d) in cfg.allow.duplicate.iter().enumerate() {
        if !used.contains(&i) {
            v.push(format!(
                "stale [[allow.duplicate]] entry: {} and {} share nothing now",
                d.files[0], d.files[1]
            ));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::tree::file;

    fn config(extra: &str) -> Config {
        toml::from_str(&format!(
            "[tiers]\norder = []\n[crates]\n[limits]\nfile_lines = 800\nduplicate_lines = 3\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn a_copy_is_reported_whatever_its_layout_and_comments() {
        let a = file(
            "a",
            "a.rs",
            "fn f() {\n    let x = 1;\n    let y = 2;\n    x + y\n}\n",
        );
        let b = file(
            "b",
            "b.rs",
            "// copied\nfn f() {\nlet x = 1;\n\n  let y = 2; // two\n  x + y\n}\n",
        );
        let v = check(&config(""), &[a.clone(), b.clone()]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("4 lines of b.rs:2 repeat a.rs:1"), "{v:?}");
        let allow = "[[allow.duplicate]]\nfiles = [\"a.rs\", \"b.rs\"]\nlines = 4\nwhy = \"x\"\n";
        assert!(check(&config(allow), &[a.clone(), b]).is_empty());
        assert!(check(&config(allow), &[a])[0].contains("stale"));
    }

    #[test]
    fn short_or_repetitive_runs_are_not_copies() {
        let a = file("a", "a.rs", "a();\nb();\n}\nuse x;\n");
        let b = file("b", "b.rs", "a();\nb();\n}\nuse x;\n");
        assert!(check(&config(""), &[a, b]).is_empty());
        // A run repeating itself line by line is one place.
        let c = file("c", "c.rs", "x();\nx();\nx();\nx();\n");
        assert!(check(&config(""), &[c]).is_empty());
    }
}
