// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Evaluates `child_and` from its two arguments (`1`/`0`) in a process of
//! its own, so the conformance suite covers evidence from child processes.

fn main() {
    let bit = |n: usize| std::env::args().nth(n).is_some_and(|a| a == "1");
    std::process::exit(i32::from(mcdc_conformance::child_and(bit(1), bit(2))));
}
