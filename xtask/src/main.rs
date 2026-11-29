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

mod arch;

use std::path::Path;
use std::process::ExitCode;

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
        _ => {
            eprintln!("usage: cargo run -p xtask -- arch [--bless]");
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
