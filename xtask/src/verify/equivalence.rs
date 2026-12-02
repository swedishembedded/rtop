// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for proving that a refactoring
// preserved observable behaviour for its clients. If your team needs
// expertise in differential testing then you can procure our services by
// sending an email to info@swedishembedded.com.

//! Behavioural equivalence against a released baseline.
//!
//! The baseline revision (`verification/equivalence.toml`) is exported,
//! patched with the reviewed changes that only make its output
//! deterministic, and built in a directory of its own. Both builds then
//! produce the same observations through interfaces that exist in both:
//! the exported documents and CLI behaviour of the demo machine, and every
//! rendered screen of the screenshot example. Any difference fails, unless
//! listed there as an approved difference with its reason.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::arch::Result;

const CONFIG: &str = "verification/equivalence.toml";
const WORK: &str = "target/verification/equivalence";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    /// The release the observations must match.
    baseline: String,
    /// Determinism-only changes applied to the baseline export.
    patch: String,
    #[serde(default)]
    difference: Vec<Difference>,
}

/// An observation allowed to differ, after review.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Difference {
    observation: String,
    /// Why the change is intended; printed with the difference.
    reason: String,
}

/// The CLI runs observed, by output name.
const RUNS: &[(&str, &[&str])] = &[
    ("stats.yaml", &["--demo", "--stats"]),
    ("stats.json", &["--demo", "--stats", "--json"]),
    ("strict.yaml", &["--demo", "--stats", "--strict"]),
    ("capabilities.yaml", &["--demo", "--capabilities"]),
    ("capabilities.json", &["--demo", "--capabilities", "--json"]),
    ("help.txt", &["--help"]),
    ("unknown-flag.txt", &["--no-such-flag"]),
];

fn run(cmd: &mut Command) -> Result<std::process::Output> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    Ok(out)
}

fn check(cmd: &mut Command) -> Result<()> {
    let out = run(cmd)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{cmd:?} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// The baseline source: the revision exported and patched, once per
/// revision and patch.
fn baseline_tree(root: &Path, cfg: &Config, work: &Path) -> Result<PathBuf> {
    let patch = std::fs::read(root.join(&cfg.patch)).map_err(|e| format!("{}: {e}", cfg.patch))?;
    let key = format!(
        "{} {:016x}\n",
        cfg.baseline,
        super::decisions::fingerprint(&String::from_utf8_lossy(&patch))
    );
    let tree = work.join("baseline-src");
    let stamp = work.join("baseline-src.stamp");
    if std::fs::read_to_string(&stamp).ok().as_deref() == Some(key.as_str()) {
        return Ok(tree);
    }
    if tree.exists() {
        std::fs::remove_dir_all(&tree).map_err(|e| format!("{}: {e}", tree.display()))?;
    }
    std::fs::create_dir_all(&tree).map_err(|e| format!("{}: {e}", tree.display()))?;
    let tar = work.join("baseline.tar");
    check(
        Command::new("git")
            .current_dir(root)
            .args(["archive", "--format=tar", "-o"])
            .arg(&tar)
            .arg(&cfg.baseline),
    )?;
    check(
        Command::new("tar")
            .arg("-xf")
            .arg(&tar)
            .arg("-C")
            .arg(&tree),
    )?;
    check(
        Command::new("patch")
            .args(["-p1", "--quiet", "-d"])
            .arg(&tree)
            .arg("-i")
            .arg(root.join(&cfg.patch)),
    )?;
    std::fs::write(&stamp, key).map_err(|e| format!("{}: {e}", stamp.display()))?;
    Ok(tree)
}

/// The interaction-session runner, which only uses interfaces both
/// versions have: copied into the baseline so both run the same script.
const SESSIONS: &str = "crates/rtop-tui/examples/sessions.rs";

/// Builds `tree` into `target` and records every observation under `out`.
fn observe(tree: &Path, target: &Path, out: &Path) -> Result<()> {
    let cargo = || {
        let mut c = Command::new(env!("CARGO"));
        c.current_dir(tree).env("CARGO_TARGET_DIR", target);
        c
    };
    check(cargo().args(["build", "--release", "--locked", "--quiet", "-p", "rtop"]))?;
    check(cargo().args([
        "build",
        "--release",
        "--locked",
        "--quiet",
        "-p",
        "rtop-tui",
        "--example",
        "screenshots",
        "--example",
        "sessions",
    ]))?;
    if out.exists() {
        std::fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    let release = target.join("release");
    for (example, dir) in [("screenshots", "shots"), ("sessions", "sessions")] {
        let dir = out.join(dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut cmd = Command::new(release.join("examples").join(example));
        check(cmd.arg(&dir).current_dir(tree))?;
    }
    for (name, args) in RUNS {
        let o = run(Command::new(release.join("rtop"))
            .args(*args)
            .current_dir(tree))?;
        let text = format!(
            "status: {}\n--- stdout\n{}--- stderr\n{}",
            o.status
                .code()
                .map_or("signal".to_owned(), |c| c.to_string()),
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        std::fs::write(out.join(name), text).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// Every file under `dir`, by path relative to it.
fn files(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))? {
            let p = e.map_err(|e| format!("{}: {e}", d.display()))?.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(dir)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                out.insert(
                    rel,
                    std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?,
                );
            }
        }
    }
    Ok(out)
}

/// Where two observations first differ, with a little context.
fn first_difference(a: &[u8], b: &[u8]) -> String {
    let (a, b) = (String::from_utf8_lossy(a), String::from_utf8_lossy(b));
    let Some((i, (x, y))) = a
        .lines()
        .zip(b.lines())
        .enumerate()
        .find(|(_, (x, y))| x != y)
    else {
        return format!("{} lines, now {}", a.lines().count(), b.lines().count());
    };
    let at = x.chars().zip(y.chars()).take_while(|(p, q)| p == q).count();
    let window = |s: &str| -> String { s.chars().skip(at.saturating_sub(30)).take(70).collect() };
    format!("line {}: `{}` became `{}`", i + 1, window(x), window(y))
}

/// `make verify/equivalence`: the observations of the workspace at `root`
/// against those of the baseline.
pub fn equivalence(root: &Path) -> Result<bool> {
    let text = std::fs::read_to_string(root.join(CONFIG)).map_err(|e| format!("{CONFIG}: {e}"))?;
    let cfg: Config = toml::from_str(&text).map_err(|e| format!("{CONFIG}: {e}"))?;
    let work = root.join(WORK);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let base = baseline_tree(root, &cfg, &work)?;
    std::fs::copy(root.join(SESSIONS), base.join(SESSIONS))
        .map_err(|e| format!("{SESSIONS}: {e}"))?;
    observe(&base, &work.join("baseline-target"), &work.join("baseline"))?;
    observe(root, &root.join("target"), &work.join("candidate"))?;
    let (then, now) = (
        files(&work.join("baseline"))?,
        files(&work.join("candidate"))?,
    );
    let approved = |name: &str| cfg.difference.iter().find(|d| d.observation == name);
    let (mut differences, mut differing) = (0, Vec::new());
    let names: std::collections::BTreeSet<&String> = then.keys().chain(now.keys()).collect();
    for name in &names {
        let verdict = match (then.get(*name), now.get(*name)) {
            (Some(a), Some(b)) if a == b => continue,
            (Some(a), Some(b)) => first_difference(a, b),
            (Some(_), None) => "no longer produced".to_owned(),
            (None, _) => "new".to_owned(),
        };
        differing.push(name.as_str());
        if let Some(d) = approved(name) {
            println!("approved difference: {name}: {verdict} ({})", d.reason);
        } else {
            differences += 1;
            eprintln!("differs: {name}: {verdict}");
        }
    }
    for d in cfg
        .difference
        .iter()
        .filter(|d| !differing.contains(&d.observation.as_str()))
    {
        differences += 1;
        eprintln!(
            "stale approved difference: {} no longer differs",
            d.observation
        );
    }
    println!(
        "equivalence with {}: {} observations, {differences} unapproved difference(s)",
        cfg.baseline,
        names.len()
    );
    Ok(differences == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_difference_is_shown_where_it_starts() {
        let a = format!(
            "same\n{}Accelerator processes{}\n",
            "x".repeat(100),
            "y".repeat(100)
        );
        let b = a.replace("processes", "procs");
        let d = first_difference(a.as_bytes(), b.as_bytes());
        assert!(d.starts_with("line 2: "), "{d}");
        assert!(
            d.contains("Accelerator processes") && d.contains("Accelerator procs"),
            "{d}"
        );
        assert_eq!(first_difference(b"a\n", b"a\nb\n"), "1 lines, now 2");
    }
}
