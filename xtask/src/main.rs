// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for keeping software
// architectures enforced by machines rather than by review alone for its
// clients. If your team needs expertise in architecture governance then you
// can procure our services by sending an email to info@swedishembedded.com.

//! Workspace tooling.
//!
//! `cargo run -p xtask -- arch` checks the workspace against
//! `architecture.toml`; `--bless` rewrites its file-size high-water marks.
//! `roadmap` writes the index of the roadmap ledgers. `verify` measures the
//! structure of the production source and holds it to `verification.toml`.

mod arch;
mod roadmap;
mod verify;

use std::path::Path;
use std::process::ExitCode;

/// Where `verify complexity` writes its full report.
const REPORT: &str = "target/verification/complexity.json";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // The workspace root is the parent of this crate.
    let Some(root) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() else {
        eprintln!("xtask: no workspace root");
        return ExitCode::from(2);
    };
    let result = match args.as_slice() {
        ["arch"] => arch::check(root).map(|violations| {
            for v in &violations {
                eprintln!("{v}\n");
            }
            if violations.is_empty() {
                println!("architecture: OK");
            } else {
                eprintln!("architecture: {} violation(s)", violations.len());
            }
            violations.is_empty()
        }),
        ["arch", "--bless"] => arch::bless(root).map(|()| true),
        ["roadmap"] => roadmap::index(root, false),
        ["roadmap", "--check"] => roadmap::index(root, true),
        ["verify", "complexity"] => verify::complexity(root, &root.join(REPORT)).map(|()| true),
        ["verify", "check"] => verify::check(root).map(|violations| {
            for v in &violations {
                eprintln!("{v}");
            }
            if violations.is_empty() {
                println!("complexity ratchet: OK");
            } else {
                eprintln!("complexity ratchet: {} violation(s)", violations.len());
            }
            violations.is_empty()
        }),
        ["verify", "mcdc"] => verify::mcdc(root, None),
        ["verify", "mcdc", "-p", package] => verify::mcdc(root, Some(package)),
        ["verify", "mcdc", "conformance"] => verify::mcdc_conformance(root),
        ["verify", "equivalence"] => verify::equivalence(root),
        ["verify", "bless"] => verify::bless(root, false).map(|()| true),
        ["verify", "bless", "--grow"] => verify::bless(root, true).map(|()| true),
        ["verify", "baseline", tree, revision] => {
            verify::baseline(root, Path::new(tree), revision).map(|()| true)
        }
        _ => {
            eprintln!(
                "usage: cargo run -p xtask -- arch [--bless] | roadmap [--check]\n       | verify complexity | verify check | verify mcdc [conformance | -p <crate>] | verify equivalence | verify bless [--grow] | verify baseline <tree> <revision>"
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::from(2)
        }
    }
}
