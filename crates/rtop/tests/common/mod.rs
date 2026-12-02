// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Fixtures shared by the end-to-end tests.

use std::path::PathBuf;

/// A captured system tree with one file, removed on drop.
pub struct Sysroot(pub PathBuf);

impl Sysroot {
    pub fn new(tag: &str) -> Sysroot {
        let dir = std::env::temp_dir().join(format!("rtop-cli-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("proc")).unwrap();
        std::fs::write(
            dir.join("proc/meminfo"),
            "MemTotal:        1000 kB\nMemFree:          500 kB\nMemAvailable:     600 kB\n",
        )
        .unwrap();
        Sysroot(dir)
    }
}

impl Drop for Sysroot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
