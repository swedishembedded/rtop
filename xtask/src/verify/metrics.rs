// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for measuring and ratcheting the
// structural complexity of production code for its clients. If your team
// needs expertise in software verification then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Per-function structure of the production source: cyclomatic and
//! cognitive complexity, nesting, statements, parameters, decisions and
//! their conditions, pattern arms and panic-capable operations.
//!
//! - Cyclomatic: 1, plus one per `if`, `while`, `for`, `?`, `let`-`else`,
//!   match guard and `&&`/`||`, plus the arms of each `match` beyond the
//!   first. `loop` adds nothing: its exits are the decisions inside it.
//! - Cognitive (after G. Ann Campbell, "Cognitive Complexity", SonarSource
//!   2018): `if`, `match` and loops cost one plus their nesting; `else if`,
//!   `else`, `let`-`else`, a labelled `break`/`continue` and each run of one
//!   logical operator cost one. Branches, arms, loop bodies and closures
//!   nest. `?` costs nothing.
//!
//! Test-only items (`#[cfg(test)]`), `const` and `static` items are not
//! production logic and are skipped. A nested `fn` item is its own function.
//! Decisions in a `const fn` are inventoried but cannot be instrumented.

use proc_macro2::Span;
use quote::ToTokens;
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, ImplItemFn, Item, ItemFn, ItemImpl, ItemMod, Signature, Stmt};

use super::clones;
use super::decisions::{self, Decision, Kind, Namer};

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Function {
    pub id: String,
    pub crate_name: String,
    pub file: String,
    pub line: usize,
    pub params: usize,
    pub statements: usize,
    pub cyclomatic: usize,
    pub cognitive: usize,
    pub nesting: usize,
    pub decisions: usize,
    pub conditions: usize,
    pub max_conditions: usize,
    pub matches: usize,
    pub arms: usize,
    pub panics: usize,
    pub unsafe_blocks: usize,
    /// Whether decisions can carry trace instrumentation (not a `const fn`).
    #[serde(skip)]
    pub instrumentable: bool,
}

/// A decision and the function it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Located {
    #[serde(flatten)]
    pub decision: Decision,
    pub file: String,
    pub function: String,
    pub instrumentable: bool,
}

#[derive(Debug, Default)]
pub struct FileMetrics {
    pub functions: Vec<Function>,
    pub decisions: Vec<Located>,
    /// Each function body as normalized tokens, for clone detection.
    pub bodies: Vec<(String, Vec<u32>)>,
    /// Items visible outside their crate (`pub` without a restriction).
    pub pub_items: usize,
}

/// `#[cfg(test)]` or `#[cfg(all(test, ...))]`.
pub fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && {
            let t = decisions::text(&a.meta);
            t == "cfg (test)" || t.starts_with("cfg (all (test ,")
        }
    })
}

/// The module path of a source file: `crates/rtop-core/src/graph.rs` in
/// crate `rtop-core` is `rtop_core::graph`.
pub fn module_path(crate_name: &str, path: &str) -> String {
    let mut out = crate_name.replace('-', "_");
    let rel = path
        .strip_prefix("src/")
        .or_else(|| path.split_once("/src/").map(|(_, r)| r))
        .unwrap_or(path);
    let rel = rel.strip_suffix(".rs").unwrap_or(rel);
    for part in rel.split('/') {
        if !matches!(part, "lib" | "main" | "mod") {
            out.push_str("::");
            out.push_str(part);
        }
    }
    out
}

pub fn analyze(file: &syn::File, module: &str, path: &str) -> FileMetrics {
    let mut w = Items {
        path,
        module: module.to_owned(),
        owner: None,
        out: FileMetrics::default(),
        names: Namer::default(),
    };
    w.visit_file(file);
    w.out
}

fn line(span: Span) -> usize {
    span.start().line
}

/// Walks items: modules, impls and functions.
struct Items<'a> {
    path: &'a str,
    module: String,
    owner: Option<String>,
    out: FileMetrics,
    /// Disambiguates functions of one name in one module.
    names: Namer,
}

impl Items<'_> {
    fn function(&mut self, sig: &Signature, block: &syn::Block, base: Option<String>) {
        let name = match (&base, &self.owner) {
            (Some(parent), _) => format!("{parent}::{}", sig.ident),
            (None, Some(owner)) => format!("{}::{owner}::{}", self.module, sig.ident),
            (None, None) => format!("{}::{}", self.module, sig.ident),
        };
        let id = self.names.unique(name, '#');
        let mut b = Body {
            f: Function {
                id: id.clone(),
                file: self.path.to_owned(),
                line: line(sig.ident.span()),
                params: sig
                    .inputs
                    .iter()
                    .filter(|a| matches!(a, syn::FnArg::Typed(_)))
                    .count(),
                cyclomatic: 1,
                instrumentable: sig.constness.is_none(),
                ..Function::default()
            },
            nesting: 0,
            namer: Namer::default(),
            decisions: Vec::new(),
            nested: Vec::new(),
        };
        b.visit_block(block);
        // Items declared inside the body are bodies of their own.
        let mut own = block.clone();
        own.stmts.retain(|s| !matches!(s, Stmt::Item(_)));
        self.out
            .bodies
            .push((id.clone(), clones::normalize(own.to_token_stream())));
        let Body {
            f,
            decisions,
            nested,
            ..
        } = b;
        let instrumentable = f.instrumentable;
        self.out
            .decisions
            .extend(decisions.into_iter().map(|decision| Located {
                decision,
                file: self.path.to_owned(),
                function: id.clone(),
                instrumentable,
            }));
        self.out.functions.push(f);
        for item in nested {
            if let Item::Fn(inner) = &item {
                self.function(&inner.sig, &inner.block, Some(id.clone()));
            } else {
                self.visit_item(&item);
            }
        }
    }
}

impl<'ast> Visit<'ast> for Items<'_> {
    fn visit_item(&mut self, i: &'ast Item) {
        if public(i) {
            self.out.pub_items += 1;
        }
        let attrs = match i {
            Item::Fn(f) => &f.attrs,
            Item::Impl(f) => &f.attrs,
            Item::Mod(f) => &f.attrs,
            Item::Trait(f) => &f.attrs,
            Item::Const(_) | Item::Static(_) | Item::Macro(_) => return,
            _ => return visit::visit_item(self, i),
        };
        if !test_only(attrs) {
            visit::visit_item(self, i);
        }
    }

    fn visit_item_mod(&mut self, m: &'ast ItemMod) {
        let inner = format!("{}::{}", self.module, m.ident);
        let outer = std::mem::replace(&mut self.module, inner);
        visit::visit_item_mod(self, m);
        self.module = outer;
    }

    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        let ty = last_segment(&i.self_ty);
        let owner = match &i.trait_ {
            Some((_, t, _)) => format!(
                "<{ty} as {}>",
                t.segments
                    .last()
                    .map(|s| s.ident.to_string())
                    .unwrap_or_default()
            ),
            None => ty,
        };
        let outer = self.owner.replace(owner);
        for item in &i.items {
            if let syn::ImplItem::Fn(f) = item {
                self.visit_impl_item_fn(f);
            }
        }
        self.owner = outer;
    }

    fn visit_impl_item_fn(&mut self, f: &'ast ImplItemFn) {
        if !test_only(&f.attrs) {
            self.function(&f.sig, &f.block, None);
        }
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        if let Some(block) = f.default.as_ref().filter(|_| !test_only(&f.attrs)) {
            self.function(&f.sig, block, None);
        }
    }

    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        let outer = self.owner.replace(t.ident.to_string());
        visit::visit_item_trait(self, t);
        self.owner = outer;
    }

    fn visit_item_fn(&mut self, f: &'ast ItemFn) {
        self.function(&f.sig, &f.block, None);
    }
}

fn public(i: &Item) -> bool {
    let vis = match i {
        Item::Const(x) => &x.vis,
        Item::Enum(x) => &x.vis,
        Item::Fn(x) => &x.vis,
        Item::Mod(x) => &x.vis,
        Item::Static(x) => &x.vis,
        Item::Struct(x) => &x.vis,
        Item::Trait(x) => &x.vis,
        Item::Type(x) => &x.vis,
        Item::Union(x) => &x.vis,
        _ => return false,
    };
    matches!(vis, syn::Visibility::Public(_))
}

fn last_segment(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(p) => p
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default(),
        t => decisions::text(t).replace(' ', ""),
    }
}

/// Walks one function body.
struct Body {
    f: Function,
    nesting: usize,
    namer: Namer,
    decisions: Vec<Decision>,
    /// Items declared inside the body, analysed on their own.
    nested: Vec<Item>,
}

const PANICS: [&str; 7] = [
    "panic",
    "unreachable",
    "todo",
    "unimplemented",
    "assert",
    "assert_eq",
    "assert_ne",
];

impl Body {
    fn nested<F: FnOnce(&mut Self)>(&mut self, f: F) {
        self.nesting += 1;
        self.f.nesting = self.f.nesting.max(self.nesting);
        f(self);
        self.nesting -= 1;
    }

    /// Records a decision and visits its conditions (not its operators).
    fn decision(&mut self, kind: Kind, e: &Expr) {
        let conds = decisions::conditions(e);
        let texts: Vec<String> = conds.iter().map(|c| decisions::text(*c)).collect();
        self.f.decisions += 1;
        self.f.conditions += conds.len();
        self.f.max_conditions = self.f.max_conditions.max(conds.len());
        self.f.cyclomatic += conds.len() - 1;
        self.f.cognitive += decisions::operator_runs(e);
        let id = self.namer.id(&self.f.id, kind, &texts);
        self.decisions.push(Decision {
            id,
            kind,
            line: line(syn::spanned::Spanned::span(e)),
            span: decisions::span_of(e),
            conditions: texts,
        });
        for c in conds {
            match c {
                Expr::Let(l) => self.visit_expr(&l.expr),
                c => self.visit_expr(c),
            }
        }
    }

    fn if_chain(&mut self, i: &syn::ExprIf) {
        self.f.cyclomatic += 1;
        self.decision(Kind::If, &i.cond);
        self.nested(|s| s.visit_block(&i.then_branch));
        match i.else_branch.as_ref().map(|(_, e)| &**e) {
            Some(Expr::If(next)) => {
                self.f.cognitive += 1;
                self.if_chain(next);
            }
            Some(e) => {
                self.f.cognitive += 1;
                self.nested(|s| s.visit_expr(e));
            }
            None => {}
        }
    }
}

impl<'ast> Visit<'ast> for Body {
    fn visit_expr(&mut self, e: &'ast Expr) {
        if decisions::is_logical_tree(e) {
            return self.decision(Kind::Bool, e);
        }
        match e {
            Expr::If(i) => {
                self.f.cognitive += 1 + self.nesting;
                self.if_chain(i);
            }
            Expr::While(w) => {
                self.f.cyclomatic += 1;
                self.f.cognitive += 1 + self.nesting;
                self.decision(Kind::While, &w.cond);
                self.nested(|s| s.visit_block(&w.body));
            }
            Expr::ForLoop(l) => {
                self.f.cyclomatic += 1;
                self.f.cognitive += 1 + self.nesting;
                self.visit_expr(&l.expr);
                self.nested(|s| s.visit_block(&l.body));
            }
            Expr::Loop(l) => {
                self.f.cognitive += 1 + self.nesting;
                self.nested(|s| s.visit_block(&l.body));
            }
            Expr::Match(m) => {
                self.f.cognitive += 1 + self.nesting;
                self.f.cyclomatic += m.arms.len().saturating_sub(1);
                self.f.matches += 1;
                self.f.arms += m.arms.len();
                self.visit_expr(&m.expr);
                for arm in &m.arms {
                    if let Some((_, guard)) = &arm.guard {
                        self.f.cyclomatic += 1;
                        self.decision(Kind::Guard, guard);
                    }
                    self.nested(|s| s.visit_expr(&arm.body));
                }
            }
            Expr::Closure(c) => self.nested(|s| s.visit_expr(&c.body)),
            Expr::Try(t) => {
                self.f.cyclomatic += 1;
                self.visit_expr(&t.expr);
            }
            Expr::Break(b) if b.label.is_some() => {
                self.f.cognitive += 1;
                visit::visit_expr(self, e);
            }
            Expr::Continue(c) if c.label.is_some() => self.f.cognitive += 1,
            Expr::MethodCall(m) if m.method == "unwrap" || m.method == "expect" => {
                self.f.panics += 1;
                visit::visit_expr(self, e);
            }
            Expr::Index(_) => {
                self.f.panics += 1;
                visit::visit_expr(self, e);
            }
            Expr::Unsafe(_) => {
                self.f.unsafe_blocks += 1;
                visit::visit_expr(self, e);
            }
            _ => visit::visit_expr(self, e),
        }
    }

    fn visit_stmt(&mut self, s: &'ast Stmt) {
        if let Stmt::Item(item) = s {
            if !matches!(item, Item::Const(_) | Item::Static(_) | Item::Use(_)) {
                self.nested.push(item.clone());
            }
            return;
        }
        self.f.statements += 1;
        if let Stmt::Local(local) = s
            && let Some(init) = &local.init
            && let Some((_, diverge)) = &init.diverge
        {
            self.f.cyclomatic += 1;
            self.f.cognitive += 1;
            self.visit_expr(&init.expr);
            return self.nested(|s| s.visit_expr(diverge));
        }
        visit::visit_stmt(self, s);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if m.path.segments.len() == 1 && PANICS.iter().any(|p| m.path.is_ident(p)) {
            self.f.panics += 1;
        }
        if let Some(args) = decisions::MacroArgs::parse(m) {
            for e in args.exprs() {
                self.visit_expr(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(src: &str) -> (Function, Vec<Located>) {
        let file = syn::parse_file(src).unwrap();
        let mut m = analyze(&file, "c::m", "c/src/m.rs");
        (m.functions.remove(0), m.decisions)
    }

    #[test]
    fn a_nested_function_is_part_of_its_own_body_only() {
        let file = syn::parse_file(
            "fn outer() -> u8 { fn inner(a: u8) -> u8 { a + 1 } let x = inner(2); x }",
        )
        .unwrap();
        let m = analyze(&file, "c::m", "c/src/m.rs");
        let outer = clones::normalize(quote::quote!({
            let x = inner(2);
            x
        }));
        let body = |id: &str| {
            m.bodies
                .iter()
                .find(|(i, _)| i == id)
                .map(|(_, b)| b.clone())
        };
        assert_eq!(body("c::m::outer"), Some(outer));
        assert!(body("c::m::outer::inner").is_some(), "{:?}", m.bodies);
    }

    #[test]
    fn decisions_in_expression_macro_arguments_are_counted() {
        let (f, d) = one("fn f(a: bool, b: bool, w: &mut String) -> Vec<u8> {
                let _ = write!(w, \"{}\", a || b);
                assert!(a && !b, \"{}\", a);
                let _ = matches!(a, true | false);
                vec![if a && b { 1 } else { 2 }; if a { 3 } else { 4 }]
            }");
        let conditions: Vec<usize> = d.iter().map(|l| l.decision.conditions.len()).collect();
        assert_eq!(conditions, [2, 2, 2, 1]);
        assert_eq!(f.decisions, 4);
    }

    #[test]
    fn complexity_follows_the_documented_rules() {
        let (f, d) = one("fn f(a: bool, b: u8, c: Vec<u8>) -> Option<u8> {
                if a && b > 1 {            // cyc +1 +1, cog +1 +1 (run)
                    for x in &c {          // cyc +1, cog +2 (nested)
                        if *x == 0 { continue; } // cyc +1, cog +3
                    }
                } else if !a {             // cyc +1, cog +1
                    return None;
                } else {                   // cog +1
                    let v = c.first()?;    // cyc +1
                    return Some(*v);
                }
                match b {                  // cyc +2, cog +1
                    0 => None,
                    n if n > 3 || a => Some(n), // cyc +1 +1, cog +1 (run)
                    _ => c.get(1).copied(),
                }
            }");
        assert_eq!(f.params, 3);
        assert_eq!(f.cyclomatic, 1 + 2 + 1 + 1 + 1 + 1 + 2 + 2);
        assert_eq!(f.cognitive, 2 + 2 + 3 + 1 + 1 + 1 + 1);
        assert_eq!(f.nesting, 3);
        assert_eq!((f.decisions, f.conditions, f.max_conditions), (4, 6, 2));
        assert_eq!((f.matches, f.arms), (1, 3));
        let kinds: Vec<Kind> = d.iter().map(|d| d.decision.kind).collect();
        assert_eq!(kinds, [Kind::If, Kind::If, Kind::If, Kind::Guard]);
        assert_eq!(d[0].function, "c::m::f");
    }

    #[test]
    fn functions_are_named_by_module_owner_and_nesting() {
        let file = syn::parse_file(
            "impl S { fn a(&self) { fn inner() { let _ = x || y; } } }
             impl T for S { fn a(&self) {} }
             mod k { pub fn b() {} }
             #[cfg(test)] mod tests { fn t() { if a && b {} } }
             const C: bool = A && B;",
        )
        .unwrap();
        let m = analyze(&file, "c", "c/src/lib.rs");
        let ids: Vec<&str> = m.functions.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            ["c::S::a", "c::S::a::inner", "c::<S as T>::a", "c::k::b"]
        );
        assert_eq!(m.decisions.len(), 1);
        assert_eq!(m.decisions[0].function, "c::S::a::inner");
        assert_eq!(
            module_path("rtop-core", "crates/rtop-core/src/a/mod.rs"),
            "rtop_core::a"
        );
    }

    #[test]
    fn panics_unsafe_and_let_else_are_counted() {
        let (f, _) = one(
            "fn f(v: &[u8]) -> u8 { let Some(x) = v.first() else { panic!() }; unsafe { g() }; v[0] + x.checked_add(1).unwrap() }",
        );
        assert_eq!((f.panics, f.unsafe_blocks), (3, 1));
        assert_eq!((f.cyclomatic, f.cognitive), (2, 1));
    }
}
