// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The architecture ratchet: every rule of `architecture.toml` against the
//! live tree. A violation is a message; a broken tree or file is an error.

pub mod config;
pub mod deps;
mod duplicates;
mod size;
mod source;
pub mod tree;

use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

/// Every violation of the rules, in a deterministic order.
pub fn check(root: &Path) -> Result<Vec<String>> {
    let cfg = config::load(root)?;
    let packages = deps::packages(root)?;
    let files = tree::production_files(root, &packages)?;
    let mut v = deps::check(&cfg, &packages, &files);
    v.extend(source::check(&cfg.restricted, &files));
    v.extend(size::check(&cfg, &files));
    v.extend(duplicates::check(&cfg, &files));
    Ok(v)
}

/// Rewrites the `[[allow.large_file]]` section from the live tree.
pub fn bless(root: &Path) -> Result<()> {
    let cfg = config::load(root)?;
    let packages = deps::packages(root)?;
    let files = tree::production_files(root, &packages)?;
    size::bless(root, cfg.limits.file_lines, &files)
}
