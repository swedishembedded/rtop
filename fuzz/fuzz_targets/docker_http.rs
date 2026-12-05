// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The Docker Engine API response reader: whatever the socket sends, it
//! returns a response within its limits or an error, never panics.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rtop_linux::docker::{Limits, read_response};

fuzz_target!(|data: &[u8]| {
    let limits = Limits { headers: 512, body: 1024 };
    if let Ok(r) = read_response(&mut &data[..], limits) {
        assert!(r.body.len() <= limits.body);
    }
});
