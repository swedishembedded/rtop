// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Rewrites the decisions of a source file so each evaluation records its
//! condition vector, without changing what is evaluated or in which order.
//!
//! Each condition `c` becomes `m.c(i, c)`, which evaluates `c` exactly where
//! it was and passes its value on, so short-circuiting is untouched. A `let`
//! pattern condition stays as it is and is followed in its chain by
//! `m.hit(i)`, which runs only when the pattern matched; a pattern that
//! failed is recognised in the evidence by everything before it being true.
//! The outcome is recorded on entry to the branch it selects (`if`,
//! `while`), or from the value (guards and other Boolean expressions).
//!
//! Sites are found by their exact source range from the inventory, so the
//! instrumented decisions are by construction the inventoried ones; a
//! mismatch in either direction fails the run.

use std::collections::HashMap;

use quote::{ToTokens, format_ident};
use syn::visit_mut::{self, VisitMut};
use syn::{Arm, Block, Expr, Ident, Stmt, parse_quote};

use crate::verify::decisions::{self, Kind, Span, is_logical, span_of};

/// Instruments `file` in place: `sites` maps each instrumentable decision's
/// (range, kind) to its identifier. Returns how many were instrumented.
pub fn instrument(file: &mut syn::File, sites: &HashMap<(Span, Kind), String>) -> usize {
    let mut v = Rewriter {
        sites,
        done: 0,
        next: 0,
    };
    v.visit_file_mut(file);
    v.done
}

struct Rewriter<'a> {
    sites: &'a HashMap<(Span, Kind), String>,
    done: usize,
    /// Numbers the recorder variables of the file.
    next: usize,
}

impl Rewriter<'_> {
    fn site(&mut self, e: &Expr, kind: Kind) -> Option<(String, Ident)> {
        let id = self.sites.get(&(span_of(e), kind))?.clone();
        self.done += 1;
        self.next += 1;
        Some((id, format_ident!("__mcdc_{}", self.next)))
    }
}

/// `let mut m = crate::__mcdc::Eval::new("id");`
fn recorder(id: &str, m: &Ident) -> Stmt {
    parse_quote!(let mut #m = crate::__mcdc::Eval::new(#id);)
}

/// The decision with each condition recording its value through `m`.
fn conditions(cond: Expr, m: &Ident) -> Expr {
    let has_let = decisions::conditions(&cond)
        .iter()
        .any(|c| matches!(c, Expr::Let(_)));
    let mut i = 0u32;
    if has_let {
        // A let chain is a flat `&&` chain; rebuild it left-associated so no
        // `let` ends up inside parentheses.
        let mut parts: Vec<Expr> = Vec::new();
        for c in flatten_and(cond) {
            if matches!(c, Expr::Let(_)) {
                parts.push(c);
                parts.push(parse_quote!(#m.hit(#i)));
                i += 1;
            } else {
                // An `||` group is one part with a condition per leaf.
                parts.push(tree(c, m, &mut i));
            }
        }
        let mut it = parts.into_iter();
        let first = it.next().expect("a decision has a condition");
        it.fold(first, |acc, e| parse_quote!(#acc && #e))
    } else {
        tree(cond, m, &mut i)
    }
}

fn flatten_and(e: Expr) -> Vec<Expr> {
    match e {
        Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
            let mut v = flatten_and(*b.left);
            v.extend(flatten_and(*b.right));
            v
        }
        // Only an `&&` group joins the chain; any other keeps its parentheses.
        Expr::Paren(p) if matches!(&*p.expr, Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_))) => {
            flatten_and(*p.expr)
        }
        e => vec![e],
    }
}

/// Rebuilds a logical tree with recording leaves, keeping its shape.
fn tree(e: Expr, m: &Ident, i: &mut u32) -> Expr {
    match e {
        Expr::Binary(mut b) if is_logical(&b.op) => {
            *b.left = tree(*b.left, m, i);
            *b.right = tree(*b.right, m, i);
            Expr::Binary(b)
        }
        Expr::Paren(mut p) if decisions::is_logical_tree(&p.expr) => {
            *p.expr = tree(*p.expr, m, i);
            Expr::Paren(p)
        }
        Expr::Group(mut g) if decisions::is_logical_tree(&g.expr) => {
            *g.expr = tree(*g.expr, m, i);
            Expr::Group(g)
        }
        Expr::Unary(mut u)
            if matches!(u.op, syn::UnOp::Not(_)) && decisions::is_logical_tree(&u.expr) =>
        {
            *u.expr = tree(*u.expr, m, i);
            Expr::Unary(u)
        }
        leaf => {
            let n = *i;
            *i += 1;
            parse_quote!(#m.c(#n, #leaf))
        }
    }
}

/// `{ let mut m = ...; let r = <decision>; m.done(r) }`
fn by_value(id: &str, m: &Ident, e: Expr) -> Expr {
    let rec = recorder(id, m);
    let e = conditions(e, m);
    parse_quote!({ #rec let __mcdc_r = #e; #m.done(__mcdc_r) })
}

fn prepend(block: &mut Block, s: Stmt) {
    block.stmts.insert(0, s);
}

impl VisitMut for Rewriter<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        // Find the site on the original ranges, before children change.
        let site = match &*e {
            Expr::If(i) => self.site(&i.cond, Kind::If).map(|s| (s, Kind::If)),
            Expr::While(w) => self.site(&w.cond, Kind::While).map(|s| (s, Kind::While)),
            e if decisions::is_logical_tree(e) => self.site(e, Kind::Bool).map(|s| (s, Kind::Bool)),
            _ => None,
        };
        visit_mut::visit_expr_mut(self, e);
        let Some(((id, m), kind)) = site else {
            return;
        };
        let rec = recorder(&id, &m);
        let placeholder: Expr = parse_quote!(());
        match (kind, std::mem::replace(e, placeholder)) {
            (Kind::If, Expr::If(mut i)) => {
                *i.cond = conditions(*i.cond, &m);
                prepend(&mut i.then_branch, parse_quote!(#m.done(true);));
                let otherwise: Block = match i.else_branch.take().map(|(_, e)| *e) {
                    Some(Expr::Block(mut b)) => {
                        prepend(&mut b.block, parse_quote!(#m.done(false);));
                        b.block
                    }
                    Some(other) => parse_quote!({ #m.done(false); #other }),
                    None => parse_quote!({ #m.done(false); }),
                };
                i.else_branch = Some((Default::default(), Box::new(parse_quote!(#otherwise))));
                *e = parse_quote!({ #rec #i });
            }
            (Kind::While, Expr::While(w)) => {
                let cond = conditions(*w.cond, &m);
                let (label, body) = (w.label, w.body);
                *e = parse_quote!(#label loop {
                    #rec
                    if #cond { #m.done(true); #body } else { #m.done(false); break; }
                });
            }
            (Kind::Bool, other) => *e = by_value(&id, &m, other),
            (_, other) => *e = other,
        }
    }

    fn visit_macro_mut(&mut self, m: &mut syn::Macro) {
        if let Some(mut args) = decisions::MacroArgs::parse(m) {
            for e in args.exprs_mut() {
                self.visit_expr_mut(e);
            }
            m.tokens = args.into_token_stream();
        }
    }

    fn visit_arm_mut(&mut self, arm: &mut Arm) {
        let site = arm
            .guard
            .as_ref()
            .and_then(|(_, g)| self.site(g, Kind::Guard));
        visit_mut::visit_arm_mut(self, arm);
        if let (Some((id, m)), Some((_, g))) = (site, arm.guard.as_mut()) {
            let guard = std::mem::replace(&mut **g, parse_quote!(true));
            **g = by_value(&id, &m, guard);
        }
    }
}

/// The source of an instrumented file.
pub fn print(file: &syn::File) -> String {
    file.to_token_stream().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::metrics;

    fn rewrite(src: &str) -> (String, usize, usize) {
        let mut file = syn::parse_file(src).unwrap();
        let inv = metrics::analyze(&file, "c", "c/src/lib.rs");
        let sites = inv
            .decisions
            .iter()
            .map(|d| ((d.decision.span, d.decision.kind), d.decision.id.clone()))
            .collect();
        let n = instrument(&mut file, &sites);
        (print(&file), n, inv.decisions.len())
    }

    #[test]
    fn an_or_group_in_a_let_chain_records_each_leaf_and_keeps_its_parentheses() {
        let (out, n, total) = rewrite(
            "fn f(o: Option<u8>, b: bool) -> bool {
                if let Some(x) = o && (x > 3 || b) { true } else { false }
            }",
        );
        assert_eq!((n, total), (1, 1));
        syn::parse_file(&out).unwrap();
        assert!(
            out.contains("(__mcdc_1 . c (1u32 , x > 3) || __mcdc_1 . c (2u32 , b))"),
            "{out}"
        );
    }

    #[test]
    fn decisions_in_macro_arguments_are_instrumented_in_place() {
        let (out, n, total) = rewrite(
            "fn f(a: bool, b: bool) -> Vec<String> {
                vec![format!(\"{} {x}\", if a && b { 1 } else { 2 }, x = a || b); 2]
            }",
        );
        assert_eq!((n, total), (2, 2));
        syn::parse_file(&out).unwrap();
        assert!(out.contains("x = { let mut __mcdc_"), "{out}");
    }

    #[test]
    fn every_inventoried_decision_is_instrumented_and_the_result_parses() {
        let (out, n, total) = rewrite(
            "fn f(a: bool, b: Option<u8>, v: &[u8]) -> bool {
                if a && (v.len() > 2 || !a) { return true; } else if let Some(x) = b && x > 1 { return false; }
                while let Some(y) = b && a { break; }
                let n = v.iter().filter(|x| **x > 1 && a).count();
                match b { Some(z) if z > 3 || a => true, _ => n > 0 && a }
            }",
        );
        assert_eq!(n, total);
        assert_eq!(n, 6);
        syn::parse_file(&out).unwrap();
        assert!(out.contains("let Some (x) = b && __mcdc_"), "{out}");
        assert!(out.contains(". hit (0u32)"), "{out}");
    }
}
