// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The file-size ratchet: production files stay under the limit; the ones
//! already over it may only shrink.

use std::path::Path;

use super::Result;
use super::config::Config;
use super::tree::SourceFile;

pub fn check(cfg: &Config, files: &[SourceFile]) -> Vec<String> {
    let limit = cfg.limits.file_lines;
    let mut v = Vec::new();
    for f in files.iter().filter(|f| f.lines.len() > limit) {
        let n = f.lines.len();
        match cfg.allow.large_file.iter().find(|a| a.path == f.path) {
            None => v.push(format!(
                "file size: {} has {n} production lines, more than {limit}; split it",
                f.path
            )),
            Some(a) if n > a.lines => v.push(format!(
                "file size grew: {} has {n} production lines, its high-water mark is {}; move code out of it",
                f.path, a.lines
            )),
            Some(a) if n < a.lines => v.push(format!(
                "file shrank: lower the mark of {} from {} to {n} (`make check/arch/bless`)",
                f.path, a.lines
            )),
            Some(_) => {}
        }
    }
    for a in &cfg.allow.large_file {
        if !files
            .iter()
            .any(|f| f.path == a.path && f.lines.len() > limit)
        {
            v.push(format!(
                "stale [[allow.large_file]] entry: {} is within the limit or gone",
                a.path
            ));
        }
    }
    v
}

const MARKER: &str = "[[allow.large_file]]";

/// Rewrites the large-file entries, which must be the last section, keeping
/// everything before them byte for byte.
pub fn bless(root: &Path, limit: usize, files: &[SourceFile]) -> Result<()> {
    let path = root.join("architecture.toml");
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    std::fs::write(&path, blessed(&text, limit, files))
        .map_err(|e| format!("writing {}: {e}", path.display()))
}

fn blessed(text: &str, limit: usize, files: &[SourceFile]) -> String {
    let mut out: String = text
        .split_inclusive('\n')
        .take_while(|l| l.trim() != MARKER)
        .collect();
    let mut large: Vec<&SourceFile> = files.iter().filter(|f| f.lines.len() > limit).collect();
    large.sort_by(|a, b| (b.lines.len(), &a.path).cmp(&(a.lines.len(), &b.path)));
    for f in large {
        out.push_str(&format!(
            "{MARKER}\npath = \"{}\"\nlines = {}\n",
            f.path,
            f.lines.len()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::tree::file;

    fn config(mark: usize) -> Config {
        toml::from_str(&format!(
            "[tiers]\norder = []\n[crates]\n[limits]\nfile_lines = 2\nduplicate_lines = 12\n{MARKER}\npath = \"big.rs\"\nlines = {mark}\n"
        ))
        .unwrap()
    }

    #[test]
    fn marks_only_ratchet_down() {
        let files = [
            file("a", "big.rs", "1\n2\n3\n4\n"),
            file("a", "new.rs", "1\n2\n3\n"),
        ];
        let v = check(&config(3), &files).join("\n");
        assert!(v.contains("file size grew: big.rs"), "{v}");
        assert!(v.contains("file size: new.rs"), "{v}");
        assert!(check(&config(5), &files[..1])[0].contains("lower the mark"));
        assert!(check(&config(4), &files[..1]).is_empty());
        assert!(check(&config(4), &[])[0].contains("stale"));
    }

    #[test]
    fn blessing_keeps_the_rest_of_the_file() {
        let text = format!("# keep\n[limits]\n{MARKER}\npath = \"old\"\nlines = 9\n");
        let out = blessed(&text, 2, &[file("a", "big.rs", "1\n2\n3\n")]);
        assert_eq!(
            out,
            format!("# keep\n[limits]\n{MARKER}\npath = \"big.rs\"\nlines = 3\n")
        );
    }
}
