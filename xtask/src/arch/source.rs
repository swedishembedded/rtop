// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Restricted APIs: what a layer must not do is expressed as names only the
//! owning crates may write, so the shared implementation is the only way in.

use super::config::Restricted;
use super::tree::SourceFile;

pub fn check(rules: &[Restricted], files: &[SourceFile]) -> Vec<String> {
    let mut v = Vec::new();
    for rule in rules {
        for f in files.iter().filter(|f| !rule.only.contains(&f.crate_name)) {
            for l in f.lines.iter().filter(|l| l.code.contains(&rule.pattern)) {
                v.push(format!(
                    "restricted API: {}:{} uses `{}`, allowed only in {} ({})",
                    f.path,
                    l.number,
                    rule.pattern,
                    rule.only.join(", "),
                    rule.why.trim()
                ));
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::tree::file;

    #[test]
    fn only_the_owning_crates_may_name_a_restricted_api() {
        let rules = [Restricted {
            pattern: "libc::".into(),
            only: vec!["kernel".into()],
            why: "one syscall layer".into(),
        }];
        let files = [
            file("kernel", "k.rs", "libc::getpid();"),
            file(
                "ui",
                "u.rs",
                "// libc::getpid\n#[cfg(test)]\nmod t {\n libc::x();\n}\nlibc::kill(1, 9);",
            ),
        ];
        let v = check(&rules, &files);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("u.rs:6"), "{v:?}");
    }
}
