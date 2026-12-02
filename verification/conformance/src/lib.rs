// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! One function per construct the MC/DC backend must measure correctly. The
//! tests drive known condition vectors; `expected.toml` states, per
//! decision, which conditions those vectors show to be independent.

/// `A && B` as a value.
pub fn and(a: bool, b: bool) -> bool {
    a && b
}

/// `A || B` selecting a branch; `B` is masked when `A` is true.
pub fn or(a: bool, b: bool) -> bool {
    if a || b { true } else { false }
}

/// `(A && B) || C`.
pub fn compound(a: bool, b: bool, c: bool) -> bool {
    (a && b) || c
}

/// `A && !A`: the second condition can never act alone.
#[allow(clippy::nonminimal_bool, clippy::overly_complex_bool_expr)]
pub fn infeasible(a: bool) -> bool {
    a && !a
}

/// A repeated predicate: the second `a` is coupled to the first.
#[allow(clippy::nonminimal_bool)]
pub fn coupled(a: bool, b: bool, c: bool) -> bool {
    (a && b) || (a && c)
}

/// `if let`: the pattern matches or fails.
pub fn pattern(o: Option<u8>) -> u8 {
    if let Some(x) = o { x } else { 0 }
}

/// A let chain: a pattern, then conditions using its binding.
pub fn chain(o: Option<u8>, b: bool) -> bool {
    if let Some(x) = o
        && x > 3
        && b
    {
        true
    } else {
        false
    }
}

/// A match guard.
pub fn guard(n: u8, flag: bool) -> u8 {
    match n {
        x if x > 3 || flag => 1,
        _ => 0,
    }
}

/// `?` before a decision: the decision is not evaluated on the error path.
pub fn question(s: &str, min: u32) -> Option<bool> {
    let v: u32 = s.parse().ok()?;
    Some(v > min && v < 100)
}

/// A closure predicate evaluated many times by one call.
pub fn count(v: &[u8], lo: u8) -> usize {
    v.iter().filter(|x| **x >= lo && **x % 2 == 0).count()
}

/// A loop condition evaluated once per iteration.
pub fn first_gap(v: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < v.len() && v[i + 1] == v[i] + 1 {
        i += 1;
    }
    (i + 1 < v.len()).then_some(i)
}

/// One decision, several instantiations: evidence is aggregated.
pub fn within<T: PartialOrd>(x: T, lo: T, hi: T) -> bool {
    x >= lo && x <= hi
}

macro_rules! both {
    ($a:expr, $b:expr) => {
        $a && $b
    };
}

/// A decision written in a macro definition is not seen by the inventory:
/// a documented gap, so `expected.toml` lists this function with none.
pub fn via_macro(a: bool, b: bool) -> bool {
    both!(a, b)
}

/// An `||` group inside a let chain: each of its leaves is a condition.
pub fn chain_or(o: Option<u8>, b: bool) -> u8 {
    if let Some(x) = o
        && (x > 3 || b)
    {
        1
    } else {
        0
    }
}

/// A decision in the arguments of a standard expression macro is measured
/// like any other.
pub fn in_macro_args(a: bool, b: bool) -> String {
    format!("a, b: {}", if a && b { "both" } else { "not both" })
}

/// A `const fn` cannot record; its decision is inventoried as such.
pub const fn const_and(a: bool, b: bool) -> bool {
    a && b
}

/// Conditions with side effects: instrumentation must keep the order and
/// must never evaluate a condition short-circuiting skipped.
#[allow(clippy::nonminimal_bool)]
pub fn lazy(a: bool, log: &mut Vec<u8>) -> bool {
    a && {
        log.push(1);
        true
    } || {
        log.push(2);
        false
    }
}

fn pick(x: bool) -> bool {
    x
}

/// A decision inside a condition of another.
pub fn nested(a: bool, b: bool, c: bool) -> bool {
    if a && pick(b || c) { true } else { false }
}

/// An `else if` chain: one decision per condition.
pub fn classify(n: i32) -> u8 {
    if n < 0 {
        0
    } else if n == 0 || n > 100 {
        1
    } else {
        2
    }
}

/// The error of a failed call read after the decision that checked it:
/// recording the decision must leave `errno` as the call set it.
pub fn last_error(path: &str, check: bool) -> Option<i32> {
    let failed = std::fs::File::open(path).is_err();
    if failed && check {
        std::io::Error::last_os_error().raw_os_error()
    } else {
        None
    }
}

/// Evaluated only in a child process (the binary of this crate).
pub fn child_and(a: bool, b: bool) -> bool {
    a && b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors() {
        assert!(and(true, true) && !and(true, false) && !and(false, true));
        assert!(!or(false, false) && or(true, false) && or(false, true));
        assert!(compound(true, true, false));
        assert!(!compound(true, false, false));
        assert!(!compound(false, true, false));
        assert!(compound(false, false, true));
        assert!(!infeasible(true) && !infeasible(false));
        for n in 0..8u8 {
            let (a, b, c) = (n & 1 != 0, n & 2 != 0, n & 4 != 0);
            assert_eq!(coupled(a, b, c), a && (b || c));
        }
        assert_eq!((pattern(Some(1)), pattern(None)), (1, 0));
        assert!(chain(Some(5), true));
        assert!(!chain(None, true) && !chain(Some(1), true) && !chain(Some(5), false));
        assert_eq!((guard(5, false), guard(1, false), guard(1, true)), (1, 0, 1));
        assert_eq!(question("5", 1), Some(true));
        assert_eq!(question("5", 9), Some(false));
        assert_eq!(question("500", 1), Some(false));
        assert_eq!(question("x", 1), None);
        assert_eq!(count(&[1, 2, 3, 4, 6], 2), 3);
        assert_eq!(first_gap(&[1, 2, 3, 7]), Some(2));
        assert_eq!(first_gap(&[1]), None);
        assert!(within(5u8, 1, 9) && !within(0.5f64, 1.0, 2.0) && !within(5i32, 1, 4));
        assert!(via_macro(true, true) && !via_macro(false, true));
        assert_eq!(
            [(None, true), (Some(5), false), (Some(1), false), (Some(1), true)]
                .map(|(o, b)| chain_or(o, b)),
            [0, 1, 0, 1]
        );
        assert_eq!(in_macro_args(true, true), "a, b: both");
        assert_eq!(in_macro_args(true, false), "a, b: not both");
        assert_eq!(in_macro_args(false, true), "a, b: not both");
        assert!(const_and(true, true) && !const_and(true, false));
        assert!(nested(true, true, false) && !nested(true, false, false));
        assert!(!nested(false, true, true) && nested(true, false, true));
        assert_eq!([-1, 0, 5, 200].map(classify), [0, 1, 2, 1]);
    }

    #[test]
    fn errno_survives_recording() {
        // ENOENT, read after the decision recorded each new vector.
        assert_eq!(last_error("/nonexistent/mcdc", true), Some(2));
        assert_eq!(last_error("/nonexistent/mcdc", false), None);
        assert_eq!(last_error("/", true), None);
    }

    #[test]
    fn side_effects_keep_their_order_and_laziness() {
        let mut log = Vec::new();
        assert!(lazy(true, &mut log));
        assert_eq!(log, [1]);
        log.clear();
        assert!(!lazy(false, &mut log));
        assert_eq!(log, [2]);
    }
}
