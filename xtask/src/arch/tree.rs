// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The production source of the workspace, which every source rule reads:
//! each crate's `src/` without test-only files and test-only items.

use std::path::Path;

use super::Result;
use super::deps::Package;

/// A production line of code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 1-based line number in the file.
    pub number: usize,
    /// The code without its line comment, trimmed; empty for blank lines.
    pub code: String,
}

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub crate_name: String,
    /// Path relative to the workspace root.
    pub path: String,
    pub lines: Vec<Line>,
}

/// Whether a file holds only tests (`#[cfg(test)] mod tests;`).
fn test_file(name: &str) -> bool {
    name == "tests.rs" || name.ends_with("_tests.rs") || name == "tests"
}

pub fn production_files(root: &Path, packages: &[Package]) -> Result<Vec<SourceFile>> {
    let mut out = Vec::new();
    for p in packages {
        walk(root, &p.dir.join("src"), &p.name, &mut out)?;
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, crate_name: &str, out: &mut Vec<SourceFile>) -> Result<()> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(name) = name.filter(|n| !test_file(n)) else {
            continue;
        };
        if path.is_dir() {
            walk(root, &path, crate_name, out)?;
        } else if name.ends_with(".rs") {
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            out.push(SourceFile {
                crate_name: crate_name.to_owned(),
                path: path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned(),
                lines: production_lines(&text),
            });
        }
    }
    Ok(())
}

/// The lines of `text` outside items compiled only for tests.
pub fn production_lines(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((i, line)) = lines.next() {
        if !test_only_attribute(line) {
            out.push(Line {
                number: i + 1,
                code: without_comment(line).trim().to_owned(),
            });
            continue;
        }
        // Skip the guarded item: up to its closing brace, or the `;` of a
        // declaration that opens none.
        let mut depth = 0isize;
        let mut opened = false;
        for (_, body) in lines.by_ref() {
            let code = without_comment(body);
            depth += code.matches('{').count() as isize;
            depth -= code.matches('}').count() as isize;
            opened |= code.contains('{');
            if (opened && depth <= 0) || (!opened && code.trim_end().ends_with(';')) {
                break;
            }
        }
    }
    out
}

/// `#[cfg(test)]` or `#[cfg(all(test, ...))]`: the item exists only in a test
/// build. `any(test, ...)` does not count.
fn test_only_attribute(line: &str) -> bool {
    let line = line.trim();
    line == "#[cfg(test)]" || line.starts_with("#[cfg(all(test,")
}

/// `line` up to a `//` that is not inside a string literal.
fn without_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let (mut in_string, mut i) = (false, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            // A quote character literal does not open a string.
            b'\'' if !in_string && bytes.get(i + 1..i + 3) == Some(b"\"'") => i += 2,
            b'"' => in_string = !in_string,
            b'/' if !in_string && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

#[cfg(test)]
pub fn file(crate_name: &str, path: &str, text: &str) -> SourceFile {
    SourceFile {
        crate_name: crate_name.into(),
        path: path.into(),
        lines: production_lines(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_items_and_comments_are_not_production_code() {
        let text = "fn a() {} // libc::\nlet u = \"http://x\";\n#[cfg(test)]\nmod tests {\n    fn t() {\n    }\n}\n#[cfg(all(test, unix))]\nmod more;\nfn b() {}\n";
        let code: Vec<(usize, String)> = production_lines(text)
            .into_iter()
            .map(|l| (l.number, l.code))
            .collect();
        assert_eq!(
            code,
            [
                (1, "fn a() {}".to_owned()),
                (2, "let u = \"http://x\";".to_owned()),
                (10, "fn b() {}".to_owned()),
            ]
        );
        // A feature compiles this into production too.
        assert_eq!(
            production_lines("#[cfg(any(test, feature = \"x\"))]\nfn c() {}\n").len(),
            2
        );
    }
}
