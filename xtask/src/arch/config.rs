// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The model of `architecture.toml`.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::Result;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub tiers: Tiers,
    /// Workspace crate to tier.
    pub crates: BTreeMap<String, String>,
    pub limits: Limits,
    #[serde(default)]
    pub same_layer: Vec<Edge>,
    #[serde(default)]
    pub forbidden: Vec<Edge>,
    #[serde(default)]
    pub restricted: Vec<Restricted>,
    #[serde(default)]
    pub allow: Allow,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tiers {
    /// Lowest first.
    pub order: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Production lines a source file may have.
    pub file_lines: usize,
    /// Significant lines two places may share before it counts as a copy.
    pub duplicate_lines: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub why: String,
}

/// An API only the listed crates may name in production code.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restricted {
    pub pattern: String,
    pub only: Vec<String>,
    pub why: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allow {
    #[serde(default)]
    pub large_file: Vec<LargeFile>,
    #[serde(default)]
    pub duplicate: Vec<Duplicate>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LargeFile {
    pub path: String,
    pub lines: usize,
}

/// A reviewed copy shared by two files: at most `lines` significant lines.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Duplicate {
    pub files: [String; 2],
    pub lines: usize,
    #[allow(dead_code)] // read by reviewers; required so every entry has one
    pub why: String,
}

pub fn load(root: &Path) -> Result<Config> {
    let path = root.join("architecture.toml");
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))
}
