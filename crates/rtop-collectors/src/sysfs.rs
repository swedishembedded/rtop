// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Reading sysfs class and bus directories the way their collectors share:
//! entries in a stable order, attribute files as text, and the containment
//! the directory layout states.

use rtop_core::{EdgeKind, EdgeUpdate, EntityId, Evidence, NodeUpdate};
use rtop_linux::fs::{KernelFs, KernelFsExt};

/// The entries of `path`, shortest first and then by name, so `mc2` comes
/// before `mc10`; none when it cannot be read.
pub(crate) fn sorted_dir(fs: &dyn KernelFs, path: &str) -> Vec<String> {
    let mut v = fs.read_dir(path).unwrap_or_default();
    v.sort_by_key(|s| (s.len(), s.clone()));
    v
}

/// Adds each `(key, file)` of `dir` that can be read to `n` as text, as
/// `shown` renders the file's contents.
pub(crate) fn push_texts(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    dir: &str,
    attrs: &[(&'static str, &str)],
    shown: fn(&str) -> &str,
) {
    for (key, file) in attrs {
        if let Ok(v) = fs.read_attr(&format!("{dir}/{file}")) {
            n.push_text(key, shown(&v));
        }
    }
}

/// `from` contains `to`, as the kernel's directory layout says.
pub(crate) fn contains(from: EntityId, to: EntityId) -> EdgeUpdate {
    EdgeUpdate::new(EdgeKind::Contains, from, to, Evidence::KernelConfirmed)
}
