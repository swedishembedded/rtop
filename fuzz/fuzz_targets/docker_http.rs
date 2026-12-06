// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The Docker Engine API response reader and log decoder: whatever the
//! socket sends, they stay within their limits and never panic.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rtop_linux::docker::{Limits, MAX_LOG_LINE, decode_logs, read_response};

fuzz_target!(|data: &[u8]| {
    let limits = Limits { headers: 512, body: 1024 };
    if let Ok(r) = read_response(&mut &data[..], limits) {
        assert!(r.body.len() <= limits.body);
    }
    for tty in [false, true] {
        assert!(decode_logs(data, tty).iter().all(|l| l.text.len() <= 3 * MAX_LOG_LINE));
    }
});
