// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! MC/DC from recorded condition vectors.
//!
//! A condition is shown to independently affect its decision by two
//! recorded evaluations whose outcomes differ, in which the condition was
//! evaluated both times with different values, and in which every other
//! condition evaluated both times had the same value. A condition left
//! unevaluated by short-circuiting in either evaluation does not count
//! against the pair (masking MC/DC, as LLVM reports it for C).
//!
//! A `let` pattern condition records only that it matched; one that failed
//! is recognised by every condition before it in its `&&` chain having been
//! evaluated true.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One evaluation of a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Vector {
    pub evaluated: u64,
    pub values: u64,
    pub outcome: bool,
}

/// Every vector recorded under `dir`, per decision identifier. Malformed
/// lines are an error: evidence is never guessed.
pub fn load(dir: &Path) -> Result<BTreeMap<String, BTreeSet<Vector>>, String> {
    let mut out: BTreeMap<String, BTreeSet<Vector>> = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(out);
    };
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for (n, line) in text.lines().enumerate() {
            let bad = || format!("{}:{}: malformed vector `{line}`", path.display(), n + 1);
            let f: Vec<&str> = line.split('\t').collect();
            let [id, evaluated, values, outcome] = f[..] else {
                return Err(bad());
            };
            let v = Vector {
                evaluated: evaluated.parse().map_err(|_| bad())?,
                values: values.parse().map_err(|_| bad())?,
                outcome: match outcome {
                    "0" => false,
                    "1" => true,
                    _ => return Err(bad()),
                },
            };
            out.entry(id.to_owned()).or_default().insert(v);
        }
    }
    Ok(out)
}

/// Completes a vector with the `let` conditions (`lets[i]`) that were
/// evaluated and failed.
fn with_failed_patterns(v: Vector, lets: &[bool]) -> Vector {
    let mut v = v;
    for (j, _) in lets.iter().enumerate().filter(|(_, l)| **l) {
        let bit = 1u64 << j;
        let before = bit - 1;
        if v.evaluated & bit == 0 && v.evaluated & before == before && v.values & before == before {
            v.evaluated |= bit;
        }
    }
    v
}

/// Per condition, whether its independent effect is shown.
pub fn independence(lets: &[bool], vectors: &BTreeSet<Vector>) -> Vec<bool> {
    let vs: Vec<Vector> = vectors
        .iter()
        .map(|v| with_failed_patterns(*v, lets))
        .collect();
    (0..lets.len())
        .map(|i| {
            let bit = 1u64 << i;
            vs.iter().any(|a| {
                vs.iter().any(|b| {
                    let both = a.evaluated & b.evaluated;
                    a.outcome != b.outcome
                        && both & bit != 0
                        && (a.values ^ b.values) & bit != 0
                        && (a.values ^ b.values) & both & !bit == 0
                })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(evaluated: u64, values: u64, outcome: bool) -> Vector {
        Vector {
            evaluated,
            values,
            outcome,
        }
    }

    #[test]
    fn a_and_b_needs_three_vectors() {
        let tt = v(0b11, 0b11, true);
        let tf = v(0b11, 0b01, false);
        let f_ = v(0b01, 0b00, false);
        let set = |vs: &[Vector]| vs.iter().copied().collect::<BTreeSet<_>>();
        assert_eq!(
            independence(&[false, false], &set(&[tt, tf, f_])),
            [true, true]
        );
        // Both outcomes seen, but `a` never independently.
        assert_eq!(
            independence(&[false, false], &set(&[tt, tf])),
            [false, true]
        );
        // Aggregate counts would call this covered: a=T,F and b=T,F were all
        // seen; no pair varies only `a`.
        let ft = v(0b11, 0b10, false);
        assert_eq!(
            independence(&[false, false], &set(&[tf, ft])),
            [false, false]
        );
    }

    #[test]
    fn short_circuited_conditions_are_masked() {
        // a || b: F,F -> F ; T,- -> T ; F,T -> T
        let set: BTreeSet<Vector> = [v(0b11, 0, false), v(0b01, 0b01, true), v(0b11, 0b10, true)]
            .into_iter()
            .collect();
        assert_eq!(independence(&[false, false], &set), [true, true]);
    }

    #[test]
    fn a_failed_pattern_is_inferred_from_its_chain() {
        // let Some(x) = o && x > 3: matched and true, matched and false,
        // not matched (nothing recorded).
        let set: BTreeSet<Vector> = [v(0b11, 0b11, true), v(0b11, 0b01, false), v(0, 0, false)]
            .into_iter()
            .collect();
        assert_eq!(independence(&[true, false], &set), [true, true]);
    }
}
