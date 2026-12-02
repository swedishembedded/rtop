// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Structural duplication: function bodies that repeat a run of tokens with
//! identifiers and literals normalized away, so a copy that renamed its
//! variables or changed its constants is still a copy. The line-based check
//! of `make check/arch` finds verbatim copies; this one measures how much
//! logic is implemented more than once.

use std::collections::HashMap;

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::decisions::fingerprint;

/// Tokens a run must span to count: about five lines of ordinary code.
pub const WINDOW: usize = 60;

/// A body as normalized token codes.
pub fn normalize(body: TokenStream) -> Vec<u32> {
    let mut out = Vec::new();
    flatten(body, &mut out);
    out
}

fn flatten(ts: TokenStream, out: &mut Vec<u32>) {
    for t in ts {
        let code = |s: &str| fingerprint(s) as u32;
        match t {
            TokenTree::Group(g) => {
                let (open, close) = match g.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                out.push(code(open));
                flatten(g.stream(), out);
                out.push(code(close));
            }
            TokenTree::Ident(i) => {
                let s = i.to_string();
                out.push(code(if KEYWORDS.contains(&s.as_str()) {
                    &s
                } else {
                    "$i"
                }));
            }
            TokenTree::Literal(_) => out.push(code("$l")),
            TokenTree::Punct(p) => out.push(code(&p.as_char().to_string())),
        }
    }
}

const KEYWORDS: [&str; 30] = [
    "as", "break", "const", "continue", "crate", "else", "enum", "false", "fn", "for", "if",
    "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
    "Self", "static", "struct", "true", "unsafe", "use", "while",
];

/// Whether run `w` repeats a unit of at most half its length, as the rows
/// of a table do: it holds no more logic than the unit, which is too short
/// to count, whichever table it is part of. Two tokens may differ, where
/// the table meets the code around it.
fn periodic(w: &[u32]) -> bool {
    (1..=w.len() / 2).any(|p| {
        let mut differing = w[p..].iter().zip(w).filter(|(a, b)| a != b);
        differing.nth(2).is_none()
    })
}

/// Two functions sharing a normalized run.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Clone {
    pub first: String,
    pub copy: String,
    /// Tokens of `copy` covered by runs first seen in `first`.
    pub tokens: usize,
}

/// Duplicated tokens per function (every occurrence after the first of a
/// run) and the clone pairs, largest first.
pub fn find(bodies: &[(String, Vec<u32>)]) -> (HashMap<String, usize>, Vec<Clone>) {
    let mut first: HashMap<u64, (usize, usize)> = HashMap::new();
    let mut previous: HashMap<u64, (usize, usize)> = HashMap::new();
    let mut covered: Vec<Vec<bool>> = bodies.iter().map(|(_, b)| vec![false; b.len()]).collect();
    let mut pairs: HashMap<(usize, usize), usize> = HashMap::new();
    for (f, (_, body)) in bodies.iter().enumerate() {
        for (start, w) in body.windows(WINDOW).enumerate() {
            if periodic(w) {
                continue;
            }
            let key = w.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, t| {
                (h ^ u64::from(*t)).wrapping_mul(0x0000_0100_0000_01b3)
            });
            let (g, _) = *first.entry(key).or_insert((f, start));
            // A function's own run overlapping where it last occurred is
            // repetition (rows longer than half a run), not a copy. Functions are
            // scanned in turn, so a run first seen in this one last occurred
            // in it too.
            match previous.insert(key, (f, start)) {
                None => continue,
                Some((_, at)) if g == f && start < at + WINDOW => continue,
                Some(_) => {}
            }
            for c in &mut covered[f][start..start + WINDOW] {
                if !*c {
                    *c = true;
                    *pairs.entry((g, f)).or_default() += 1;
                }
            }
        }
    }
    let per_fn = bodies
        .iter()
        .zip(&covered)
        .map(|((id, _), c)| (id.clone(), c.iter().filter(|c| **c).count()))
        .filter(|(_, n)| *n > 0)
        .collect();
    let mut clones: Vec<Clone> = pairs
        .into_iter()
        .map(|((g, f), tokens)| Clone {
            first: bodies[g].0.clone(),
            copy: bodies[f].0.clone(),
            tokens,
        })
        .collect();
    clones.sort_by(|a, b| (b.tokens, &a.copy, &a.first).cmp(&(a.tokens, &b.copy, &b.first)));
    (per_fn, clones)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(src: &str) -> Vec<u32> {
        normalize(src.parse().unwrap())
    }

    #[test]
    fn a_renamed_copy_with_other_constants_is_a_clone() {
        let a = "let total = items.iter().map(|x| x.size * 2).sum::<u64>(); if total > 10 { log(total); } let avg = total / items.len() as u64; store(avg, \"a\"); let rest = items.iter().filter(|x| x.size > 3).count(); rest";
        let b = "let sum = rows.iter().map(|r| r.bytes * 8).sum::<u64>(); if sum > 99 { log(sum); } let mean = sum / rows.len() as u64; store(mean, \"b\"); let left = rows.iter().filter(|r| r.bytes > 1).count(); left";
        let bodies = vec![("a".to_owned(), body(a)), ("b".to_owned(), body(b))];
        assert!(bodies[0].1.len() > WINDOW);
        let (per_fn, clones) = find(&bodies);
        assert_eq!(per_fn.get("b"), Some(&bodies[1].1.len()));
        assert_eq!(per_fn.get("a"), None);
        assert_eq!(clones[0].first, "a");
    }

    #[test]
    fn different_logic_and_short_bodies_are_not_clones() {
        let walk = "while let Some(v) = q.pop() { if v.done() { break; } out.extend(v.children()); seen.insert(v.id()); } match out.len() { 0 => None, n => Some(n) }";
        let sum = "let mut t = 0; for row in rows { t += row.bytes; if t > LIMIT { return Err(Full); } } let avg = t / rows.len(); Ok(avg.min(cap))";
        let short = "a.b(c)";
        let bodies = [walk, walk, sum, short, short].map(|s| (s.to_owned(), body(s)));
        let (per_fn, clones) = find(&bodies[2..]);
        assert!(per_fn.is_empty() && clones.is_empty(), "{clones:?}");
        // The same text in two functions is one clone of its whole length.
        let (per_fn, _) = find(&bodies[..2]);
        assert_eq!(per_fn.values().sum::<usize>(), bodies[0].1.len());
    }

    #[test]
    fn the_rows_of_tables_are_repetition_not_clones() {
        // Rows short enough to repeat twice in a run, and rows longer than
        // half a run, in one function; and two tables of the same row shape.
        let row = "p(1, 0, \"init\", \"/sbin/init\", 0, 0.1, 14, \"/init.scope\"),";
        let wide = "q(1, 0, \"init\", \"/sbin/init\", 0, 0.1, 14, 2, 3, 4, 5, 6, 7, 8, 9, 10, \"/init.scope\"),";
        let body_of = |s: &str| body(s);
        let table = body_of(&format!("vec![{}]", row.repeat(12)));
        let long = body_of(&format!("vec![{}]", wide.repeat(12)));
        assert!(long.len() / 12 > WINDOW / 2);
        let (per_fn, _) = find(&[("t".to_owned(), table.clone()), ("l".to_owned(), long)]);
        assert!(per_fn.is_empty(), "{per_fn:?}");
        let other = body_of(&format!("[{}]", row.replace("init", "x").repeat(9)));
        let (per_fn, _) = find(&[("t".to_owned(), table), ("o".to_owned(), other)]);
        assert!(per_fn.is_empty(), "{per_fn:?}");
        // A block written twice in one function, apart, is still a copy.
        let block = "let total = items.iter().map(|x| x.size * 2).sum::<u64>(); if total > 10 { log(total); } let avg = total / items.len() as u64; store(avg, \"a\"); let rest = items.iter().filter(|x| x.size > 3).count();";
        let apart = "while let Some(v) = q.pop() { if v.done() { break; } out.extend(v.children()); seen.insert(v.id()); } match out.len() { 0 => None, n => Some(n) }; let mut t = 0; for row in rows { t += row.bytes; }";
        let twice = format!("{block} {apart} {block}");
        let (per_fn, _) = find(&[("w".to_owned(), body_of(&twice))]);
        assert!(per_fn.get("w").is_some_and(|n| *n >= WINDOW), "{per_fn:?}");
    }
}
