# Verification

rtop is kept small by measurement: every change to existing functionality
must leave its implementation simpler or equal, and must show that its
behaviour did not change. This file defines the measures and the rules. Open
work is in `.agents/roadmap/complexity-reduction.md`.

## Structure

`make verify/complexity` measures the production source (each crate's `src/`
without test-only items, and without the files of modules declared
`#[cfg(test)] mod name;`) with a Rust parser, prints each crate against the
baseline with the hotspots, and writes the full report, every function and
every decision, to `target/verification/complexity.json`.

| Measure | Definition |
| --- | --- |
| lines | production lines holding code |
| decision | the condition of an `if` or `while` (patterns and let chains included), a match guard, or any other expression whose top is `&&`/`\|\|` |
| condition | a leaf of a decision's `&&`/`\|\|` tree, including the leaves of a parenthesised group inside a let chain; `!` over a parenthesised tree is looked through |
| cyclomatic | 1 + `if`, `while`, `for`, `?`, `let`-`else`, guards, `&&`/`\|\|`, and match arms beyond the first |
| cognitive | Campbell's cognitive complexity: structures cost one plus their nesting; `else`, `else if`, labelled jumps and each run of one logical operator cost one |
| nesting | deepest branch, arm, loop body or closure |
| duplicate tokens | tokens of function bodies repeating a 60-token run seen elsewhere (in another body, or further on in the same one); the rows of a table are repetition, not copies: a run that repeats a unit of at most half its length (two tokens may differ, where the table ends), or that overlaps where it last occurred in its own body, with identifiers and literals normalized, so renamed copies count; a function declared inside another is its own body |
| panics | `unwrap`, `expect`, indexing and the panicking macros |

Decisions in the arguments of the standard expression macros (`vec!`, the
`format!`/`write!`/`print!` family, `assert!` and its variants, `panic!`,
`unreachable!`) are measured like any other code; the tokens of other macro
invocations (`matches!`, whose second argument is a pattern, and
project-defined macros) are opaque. `const` and `static` initialisers are not
production logic.

A decision's identifier is its qualified function and a fingerprint of its
kind and conditions, never a line number, so moving code keeps it; the MC/DC
evidence and the ratchet use the same identifiers.

## MC/DC

rustc has no MC/DC instrumentation: the unstable implementation was removed
in 2025, and `-Zcoverage-options=condition` counts each condition's outcomes
without correlating them, which cannot show independence. rtop measures
MC/DC by decision tracing (`make verify/mcdc`):

1. A copy of the workspace (`target/verification/mcdc/src`) has every
   inventoried decision rewritten so each evaluation records its vector:
   which conditions were evaluated, their values and the outcome. Each
   condition still evaluates exactly where and when it did, so
   short-circuiting and side effects are unchanged; a `let` pattern is
   followed in its chain by a marker that runs only when it matched.
   Recording restores `errno`. Sites are found by their exact source range
   from the inventory, and a count mismatch fails the run.
2. The whole test suite runs in the copy, child processes (CLI and PTY
   tests) included; it must pass, or instrumentation changed behaviour.
3. A condition is covered when two recorded evaluations have different
   outcomes, the condition was evaluated in both with different values, and
   every other condition evaluated in both had the same value (masking
   MC/DC: a short-circuited condition does not count against a pair).
   Evaluations repeated in loops and closures are separate vectors.

A condition no test on a supported host can show (hardware the host lacks,
a host failure tests must not provoke, a proven infeasible vector, a
defensive check kept on purpose) is an entry in
`verification/exceptions.toml` with its category, reason and the evidence
that stands in. Excepted conditions are reported in their own column, never
as covered; an exception whose decision is covered or gone fails the run.

`make verify/mcdc/conformance` first measures `verification/conformance`,
one function per construct (`&&`, `||`, compound and infeasible decisions,
coupled conditions, `if let`, let chains, guards, `?`, closures, loops,
generics, macro definitions and macro arguments, `const fn`, side effects,
`errno`, nested decisions,
`else if`, child processes), against `expected.toml`. Decisions written in a
macro definition are not inventoried; decisions in a `const fn` cannot
record and are reported apart. Results: `target/verification/mcdc.json`;
`make verify/complexity` adds each function's uncovered conditions to its
hotspot score.

## Equivalence

`make verify/equivalence` builds the baseline release
(`verification/equivalence.toml`) from a clean export next to the working
tree and compares what both observably do: `--stats` and `--capabilities`
of the demo machine in YAML and JSON, `--strict`, `--help` and an unknown
flag (status, stdout, stderr), every screen of the screenshot example at
every size, and the interaction sessions of `crates/rtop-tui/examples/sessions.rs`
(every key binding in two places, and longer walks through modes, menus,
confirmations and the mouse), step by step: the event, the effects it
emitted and the screen. The session runner uses only interfaces both
versions have and is copied into the baseline, so both run one script. The baseline gets only `verification/baseline/determinism.patch`,
which gives its demo machine its own clock and its screenshots invented
durations; nothing else of it changes. A refactoring leaves every
observation byte for byte the same. An intended change of behaviour is an
approved `[[difference]]` with its reason, in the commit that makes it.

## Mutation

`make verify/mutation` (cargo-mutants, pinned) changes the code one operator,
return value or match arm at a time and runs the tests: a mutant that
survives is behaviour no test asserts. Every survivor gets an assertion, or
an entry in `.cargo/mutants.toml` stating why it is equivalent or cannot be
observed on any supported test host. Results land in
`target/verification/mutants.out`.

## The ratchet

`verification.toml` (`make check/complexity`, part of `make check`):

- A function over a `[limits]` value (cyclomatic or cognitive 15, nesting 4,
  80 statements, 4 conditions in a decision, 7 parameters) may exist only as
  an `[[allow.function]]` entry, whose values it may not exceed.
- Each crate's totals (`[totals.<crate>]`) may not exceed their marks.
- A mark above the live value fails too: after a simplification,
  `make verify/bless` lowers the marks, so the file states the current
  structure. It refuses any increase; growth for a new capability is
  recorded after review with `make verify/bless GROW=1`.

## Baseline

`verification/baseline.json` holds the totals of v1.4.0, measured from a
clean export (`make verify/baseline`). It does not move: every report shows
the change since then.

## What a simplification must show

1. The behaviour it touches is captured by tests before the change.
2. Every decision it keeps has MC/DC evidence; one it removes is shown
   redundant, unreachable or duplicated.
3. Structure is lower (`make verify/complexity`), and the ratchet is blessed
   in the same commit.
4. Observations are unchanged: graph patches, reducer state and effects,
   rendered cells, exported documents and CLI output.
5. No metric, attribute, command or key binding is removed; no performance
   budget regresses (`make test/performance`).

A low score is not a reason to delete a defensive check for malformed kernel
data, a hardware failure or a permission error.
