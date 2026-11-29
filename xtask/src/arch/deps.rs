// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Dependency rules: tiers, forbidden reachability and unused internal
//! dependencies. Only normal dependencies count; tests may reach upward.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::Result;
use super::config::Config;
use super::tree::SourceFile;

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub dir: PathBuf,
    /// Names of the normal dependencies, internal and external.
    pub deps: Vec<String>,
}

/// The workspace members according to `cargo metadata`.
pub fn packages(root: &Path) -> Result<Vec<Package>> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1", "--locked"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    parse(&out.stdout)
}

fn parse(json: &[u8]) -> Result<Vec<Package>> {
    let v: serde_json::Value =
        serde_json::from_slice(json).map_err(|e| format!("cargo metadata: {e}"))?;
    let missing = || "cargo metadata: unexpected document".to_owned();
    let mut out = Vec::new();
    for p in v["packages"].as_array().ok_or_else(missing)? {
        let manifest = Path::new(p["manifest_path"].as_str().ok_or_else(missing)?);
        let deps = p["dependencies"]
            .as_array()
            .ok_or_else(missing)?
            .iter()
            // `kind` is null for a normal dependency.
            .filter(|d| d["kind"].is_null())
            .filter_map(|d| d["name"].as_str().map(str::to_owned))
            .collect();
        out.push(Package {
            name: p["name"].as_str().ok_or_else(missing)?.to_owned(),
            dir: manifest.parent().ok_or_else(missing)?.to_owned(),
            deps,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn check(cfg: &Config, packages: &[Package], files: &[SourceFile]) -> Vec<String> {
    let mut v = Vec::new();
    let rank = |name: &str| {
        let tier = cfg.crates.get(name)?;
        cfg.tiers.order.iter().position(|t| t == tier)
    };
    let members: BTreeSet<&str> = packages.iter().map(|p| p.name.as_str()).collect();
    for name in &members {
        if rank(name).is_none() {
            v.push(format!(
                "undeclared crate: give `{name}` a tier from [tiers] under [crates]"
            ));
        }
    }
    for name in cfg.crates.keys() {
        if !members.contains(name.as_str()) {
            v.push(format!(
                "stale [crates] entry: `{name}` is not a workspace crate"
            ));
        }
    }
    let mut used_same_layer = BTreeSet::new();
    for p in packages {
        for dep in p.deps.iter().filter(|d| members.contains(d.as_str())) {
            if let (Some(from), Some(to)) = (rank(&p.name), rank(dep)) {
                if to > from {
                    v.push(format!(
                        "upward dependency: {} ({}) depends on {dep} ({})",
                        p.name, cfg.crates[&p.name], cfg.crates[dep]
                    ));
                } else if to == from {
                    match cfg
                        .same_layer
                        .iter()
                        .position(|e| e.from == p.name && e.to == *dep)
                    {
                        Some(i) => {
                            used_same_layer.insert(i);
                        }
                        None => v.push(format!(
                            "undeclared same-tier dependency: {} -> {dep}; add [[same_layer]] with a why, or move one crate",
                            p.name
                        )),
                    }
                }
            }
            let ident = dep.replace('-', "_");
            let used = files
                .iter()
                .filter(|f| f.crate_name == p.name)
                .any(|f| f.lines.iter().any(|l| names(&l.code, &ident)));
            if !used {
                v.push(format!(
                    "unused dependency: no production code of {} names {ident}; remove it or make it a dev-dependency",
                    p.name
                ));
            }
        }
    }
    for (i, e) in cfg.same_layer.iter().enumerate() {
        if !used_same_layer.contains(&i) {
            v.push(format!(
                "stale [[same_layer]] entry: {} -> {} ({})",
                e.from,
                e.to,
                e.why.trim()
            ));
        }
    }
    let graph: BTreeMap<&str, &[String]> = packages
        .iter()
        .map(|p| (p.name.as_str(), p.deps.as_slice()))
        .collect();
    for rule in &cfg.forbidden {
        if !graph.contains_key(rule.from.as_str()) {
            v.push(format!(
                "[[forbidden]] names an unknown crate: {}",
                rule.from
            ));
        } else if let Some(path) = path_between(&graph, &rule.from, &rule.to) {
            v.push(format!(
                "forbidden dependency: {} ({})",
                path.join(" -> "),
                rule.why.trim()
            ));
        }
    }
    v
}

/// Whether `code` names the identifier `ident` as a whole word.
pub fn names(code: &str, ident: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.match_indices(ident).any(|(i, m)| {
        !code[..i].chars().next_back().is_some_and(word)
            && !code[i + m.len()..].chars().next().is_some_and(word)
    })
}

/// The shortest dependency path from `from` to `to`, if there is one.
fn path_between(graph: &BTreeMap<&str, &[String]>, from: &str, to: &str) -> Option<Vec<String>> {
    let mut queue = VecDeque::from([vec![from.to_owned()]]);
    let mut seen = BTreeSet::from([from.to_owned()]);
    while let Some(path) = queue.pop_front() {
        let last = path.last()?;
        for dep in graph.get(last.as_str()).copied().unwrap_or_default() {
            let mut next = path.clone();
            next.push(dep.clone());
            if dep == to {
                return Some(next);
            }
            if seen.insert(dep.clone()) {
                queue.push_back(next);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::tree::file;

    fn package(name: &str, deps: &[&str]) -> Package {
        Package {
            name: name.into(),
            dir: PathBuf::new(),
            deps: deps.iter().map(|d| (*d).to_owned()).collect(),
        }
    }

    fn config(extra: &str) -> Config {
        toml::from_str(&format!(
            "[tiers]\norder = [\"low\", \"high\"]\n[crates]\na = \"low\"\nb = \"low\"\nc = \"high\"\n[limits]\nfile_lines = 800\nduplicate_lines = 12\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn upward_same_tier_unused_and_transitive_forbidden_edges_are_reported() {
        let packages = [
            package("a", &["c"]),
            package("b", &["a", "gui"]),
            package("c", &["b"]),
        ];
        let files = [
            file("a", "a.rs", "use c::X;"),
            file("b", "b.rs", "use a::X;"),
            // Only a comment names `b`: unused.
            file("c", "c.rs", "// b::X"),
        ];
        let cfg = config("[[forbidden]]\nfrom = \"c\"\nto = \"gui\"\nwhy = \"headless\"\n");
        let v = check(&cfg, &packages, &files).join("\n");
        assert!(
            v.contains("upward dependency: a (low) depends on c (high)"),
            "{v}"
        );
        assert!(v.contains("undeclared same-tier dependency: b -> a"), "{v}");
        assert!(v.contains("no production code of c names b"), "{v}");
        assert!(
            v.contains("forbidden dependency: c -> b -> gui (headless)"),
            "{v}"
        );
    }

    #[test]
    fn declared_same_tier_edges_pass_and_stale_ones_fail() {
        let packages = [package("a", &[]), package("b", &["a"]), package("c", &[])];
        let files = [file("b", "b.rs", "a::f();")];
        let edge = "[[same_layer]]\nfrom = \"b\"\nto = \"a\"\nwhy = \"x\"\n";
        assert_eq!(
            check(&config(edge), &packages, &files),
            Vec::<String>::new()
        );
        let stale = "[[same_layer]]\nfrom = \"a\"\nto = \"b\"\nwhy = \"x\"\n";
        let v = check(&config(&format!("{edge}{stale}")), &packages, &files);
        assert!(
            v[0].starts_with("stale [[same_layer]] entry: a -> b"),
            "{v:?}"
        );
    }
}
