// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Decisions evaluated only in a child process count.

use std::process::Command;

#[test]
fn child_process_vectors() {
    for (a, b, want) in [("1", "1", 1), ("1", "0", 0), ("0", "1", 0)] {
        let status = Command::new(env!("CARGO_BIN_EXE_mcdc-conformance"))
            .args([a, b])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(want));
    }
}
