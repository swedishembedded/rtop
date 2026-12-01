# Verification

rtop is kept small by measurement: every change to existing functionality
must leave its implementation simpler or equal, and must show that its
behaviour did not change. This file defines the measures and the rules. Open
work is in `.agents/roadmap/complexity-reduction.md`.

## Structure

`make verify/complexity` measures the production source (each crate's `src/`
without test-only items) with a Rust parser, prints each crate against the
baseline with the hotspots, and writes the full report, every function and
every decision, to `target/verification/complexity.json`.

| Measure | Definition |
| --- | --- |
| lines | production lines holding code |
| decision | the condition of an `if` or `while` (patterns and let chains included), a match guard, or any other expression whose top is `&&`/`\|\|` |
| condition | a leaf of a decision's `&&`/`\|\|` tree; `!` over a parenthesised tree is looked through |
| cyclomatic | 1 + `if`, `while`, `for`, `?`, `let`-`else`, guards, `&&`/`\|\|`, and match arms beyond the first |
| cognitive | Campbell's cognitive complexity: structures cost one plus their nesting; `else`, `else if`, labelled jumps and each run of one logical operator cost one |
| nesting | deepest branch, arm, loop body or closure |
| duplicate tokens | tokens of function bodies repeating a 60-token run seen elsewhere, with identifiers and literals normalized, so renamed copies count |
| panics | `unwrap`, `expect`, indexing and the panicking macros |

Decisions inside macro invocations are opaque to the parser and are not
counted; `const` and `static` initialisers are not production logic.

A decision's identifier is its qualified function and a fingerprint of its
kind and conditions, never a line number, so moving code keeps it; the MC/DC
evidence and the ratchet use the same identifiers.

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
