// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Decisions: the Boolean expressions that select control flow, split into
//! their atomic conditions.
//!
//! One identification serves both the static inventory and the MC/DC trace
//! instrumentation, so a decision has the same identifier in the complexity
//! report, in the recorded evidence and in the ratchet. An identifier is the
//! qualified function plus a fingerprint of the decision's normalized tokens
//! (and an occurrence number when a function repeats one), never a line
//! number: moving code keeps it.
//!
//! A decision is the condition of an `if` or `while` (including `let`
//! patterns and let chains), a match guard, and any other expression whose
//! top is `&&` or `||`. The conditions are the leaves of its `&&`/`||` tree;
//! a `!` over a parenthesised tree is looked through. The arguments of the
//! [`EXPRESSION_MACROS`] are expressions and are looked into; the tokens of
//! any other macro invocation, and macro definitions, are opaque.

use proc_macro2::TokenStream;
use quote::ToTokens;
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{BinOp, Expr, Token, UnOp};

/// Standard macros whose arguments are ordinary comma-separated
/// expressions (and `vec![x; n]`). `matches!` is not one: its second
/// argument is a pattern.
pub const EXPRESSION_MACROS: [&str; 17] = [
    "vec",
    "format",
    "format_args",
    "write",
    "writeln",
    "print",
    "println",
    "eprint",
    "eprintln",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "panic",
    "unreachable",
];

/// The parsed arguments of an expression macro.
pub enum MacroArgs {
    List(Punctuated<Expr, Token![,]>),
    /// `vec![value; count]`
    Repeat(Box<Expr>, Token![;], Box<Expr>),
}

impl MacroArgs {
    /// `None` for other macros, and for arguments that do not parse as
    /// expressions (left opaque, as before).
    pub fn parse(m: &syn::Macro) -> Option<MacroArgs> {
        let name = m.path.get_ident()?.to_string();
        if !EXPRESSION_MACROS.contains(&name.as_str()) {
            return None;
        }
        let repeat = |input: ParseStream<'_>| -> syn::Result<MacroArgs> {
            Ok(MacroArgs::Repeat(
                Box::new(input.parse()?),
                input.parse()?,
                Box::new(input.parse()?),
            ))
        };
        if name == "vec"
            && let Ok(args) = repeat.parse2(m.tokens.clone())
        {
            return Some(args);
        }
        Punctuated::parse_terminated
            .parse2(m.tokens.clone())
            .ok()
            .map(MacroArgs::List)
    }

    pub fn exprs(&self) -> Vec<&Expr> {
        match self {
            MacroArgs::List(l) => l.iter().collect(),
            MacroArgs::Repeat(v, _, n) => vec![&**v, &**n],
        }
    }

    pub fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            MacroArgs::List(l) => l.iter_mut().collect(),
            MacroArgs::Repeat(v, _, n) => vec![&mut **v, &mut **n],
        }
    }
}

impl ToTokens for MacroArgs {
    fn to_tokens(&self, out: &mut TokenStream) {
        match self {
            MacroArgs::List(l) => l.to_tokens(out),
            MacroArgs::Repeat(v, semi, n) => {
                v.to_tokens(out);
                semi.to_tokens(out);
                n.to_tokens(out);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    If,
    While,
    Guard,
    Bool,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::If => "if",
            Kind::While => "while",
            Kind::Guard => "guard",
            Kind::Bool => "bool",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Decision {
    pub id: String,
    pub kind: Kind,
    pub line: usize,
    /// Where the decision's expression starts and ends in its file, as
    /// (line, column) pairs: how instrumentation finds it again.
    #[serde(skip)]
    pub span: Span,
    /// The atomic conditions in evaluation order, as normalized tokens; a
    /// `let` pattern condition starts with `let `.
    pub conditions: Vec<String>,
}

/// A source range: `(line, column)` of the first and past the last token.
pub type Span = [(usize, usize); 2];

/// The range of an expression in the file it was parsed from.
pub fn span_of(e: &Expr) -> Span {
    let s = syn::spanned::Spanned::span(e);
    let (a, b) = (s.start(), s.end());
    [(a.line, a.column), (b.line, b.column)]
}

pub fn is_logical(op: &BinOp) -> bool {
    matches!(op, BinOp::And(_) | BinOp::Or(_))
}

/// The expression under any parentheses.
pub fn strip_parens(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(p) => strip_parens(&p.expr),
        Expr::Group(g) => strip_parens(&g.expr),
        e => e,
    }
}

/// Whether `e` is the top of an `&&`/`||` tree (seen through parentheses
/// and `!`).
pub fn is_logical_tree(e: &Expr) -> bool {
    match strip_parens(e) {
        Expr::Binary(b) => is_logical(&b.op),
        Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => is_logical_tree(&u.expr),
        _ => false,
    }
}

/// The atomic conditions of a decision, in evaluation order.
pub fn conditions(e: &Expr) -> Vec<&Expr> {
    let mut out = Vec::new();
    collect(e, &mut out);
    out
}

fn collect<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match strip_parens(e) {
        Expr::Binary(b) if is_logical(&b.op) => {
            collect(&b.left, out);
            collect(&b.right, out);
        }
        Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) && is_logical_tree(&u.expr) => {
            collect(&u.expr, out)
        }
        _ => out.push(e),
    }
}

/// The operators of a logical tree in source order, for cognitive
/// complexity: each change of operator costs one.
pub fn operator_runs(e: &Expr) -> usize {
    fn ops(e: &Expr, out: &mut Vec<bool>) {
        match strip_parens(e) {
            Expr::Binary(b) if is_logical(&b.op) => {
                ops(&b.left, out);
                out.push(matches!(b.op, BinOp::And(_)));
                ops(&b.right, out);
            }
            Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => ops(&u.expr, out),
            _ => {}
        }
    }
    let mut seq = Vec::new();
    ops(e, &mut seq);
    seq.iter()
        .enumerate()
        .filter(|(i, op)| *i == 0 || seq[i - 1] != **op)
        .count()
}

/// The normalized text of tokens: one space between tokens, whatever the
/// layout.
pub fn text<T: ToTokens>(t: &T) -> String {
    t.to_token_stream().to_string()
}

/// FNV-1a: a stable 64-bit fingerprint (the standard hasher is not stable
/// across releases).
pub fn fingerprint(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Names things by content, numbering repeats in visiting order.
#[derive(Debug, Default)]
pub struct Namer {
    seen: std::collections::HashMap<String, usize>,
}

impl Namer {
    /// `name` the first time, then `name{sep}2`, `name{sep}3`, ...
    pub fn unique(&mut self, name: String, sep: char) -> String {
        let n = self.seen.entry(name.clone()).or_insert(0);
        *n += 1;
        if *n == 1 {
            name
        } else {
            format!("{name}{sep}{n}")
        }
    }

    /// The identifier of a decision of `function`.
    pub fn id(&mut self, function: &str, kind: Kind, conditions: &[String]) -> String {
        let key = format!("{}|{}", kind.name(), conditions.join(" ; "));
        let base = format!(
            "{function}#{}:{:08x}",
            kind.name(),
            fingerprint(&key) as u32
        );
        self.unique(base, '.')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conds(src: &str) -> Vec<String> {
        let e: Expr = syn::parse_str(src).unwrap();
        conditions(&e).into_iter().map(text).collect()
    }

    #[test]
    fn conditions_are_the_leaves_of_the_logical_tree_in_evaluation_order() {
        assert_eq!(
            conds("!w.enabled || self.paused || now < w.next_due"),
            ["! w . enabled", "self . paused", "now < w . next_due"]
        );
        assert_eq!(conds("!(a && (b || c))"), ["a", "b", "c"]);
        assert_eq!(conds("f(a && b)"), ["f (a && b)"]);
        assert_eq!(
            conds("let Some(x) = y && x > 3"),
            ["let Some (x) = y", "x > 3"]
        );
    }

    #[test]
    fn each_change_of_operator_is_one_run() {
        let runs = |s: &str| operator_runs(&syn::parse_str(s).unwrap());
        assert_eq!(runs("a && b && c"), 1);
        assert_eq!(runs("a && b || c"), 2);
        assert_eq!(runs("a && (b || c) && d"), 3);
        assert_eq!(runs("a"), 0);
    }

    #[test]
    fn identifiers_depend_on_content_not_position() {
        let mut n = Namer::default();
        let c = vec!["a".to_owned(), "b".to_owned()];
        let first = n.id("m::f", Kind::If, &c);
        assert!(first.starts_with("m::f#if:"), "{first}");
        assert_eq!(n.id("m::f", Kind::If, &c), format!("{first}.2"));
        assert_ne!(n.id("m::f", Kind::While, &c), first);
        assert_eq!(Namer::default().id("m::f", Kind::If, &c), first);
    }
}
