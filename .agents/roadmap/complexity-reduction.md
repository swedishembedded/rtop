# Complexity reduction

Scope: making the implementation of rtop's existing functionality smaller and simpler, with MC/DC, structure, mutation and equivalence evidence for every change.

Goal: the smallest, simplest and most efficient implementation of everything
rtop does today. Every decision is necessary, independently tested, owned by
one layer and implemented once. Method and measures: `docs/verification.md`;
the baseline is v1.4.0 (`verification/baseline.json`).

An item leaves this file in the commit that completes it. A refactoring
changes no observable behaviour; a bug it exposes is fixed in its own commit
with a regression test.

## Measurement

- MC/DC evidence: the decision-trace backend (instrumented copy of the
  workspace, correlated condition vectors per evaluation, short-circuit
  preserved), validated by a conformance suite before it reports on rtop.
  Native rustc MC/DC was removed in 2025 and `-Zcoverage-options=condition`
  gives per-condition counts only, which cannot show independence.
- Line, region and branch coverage with a pinned `cargo-llvm-cov`.
- Mutation testing with a pinned `cargo-mutants`, critical crates first
  (`rtop-actions`, `rtop-core`, `rtop-runtime`).
- Behavioural equivalence: scenario replay of the reducer, graph and export
  against the v1.4.0 build.

## Simplification, in hotspot order

Ranked by `make verify/complexity`; re-rank after each change.

- `rtop-app` reducer `run`: one shared implementation per command family
  (movement, focus, expand/collapse) instead of one arm each.
- Collector `sample` methods (cgroups, cluster, sockets, sensors, gpu,
  network, processes, storage, docker, security): split discovery,
  measurement and publication; share the counter/rate and metric-publication
  steps.
- `rtop-linux` `nftables::decode_rule` (nesting 9) and the netlink attribute
  walks: one validated attribute iterator.
- `rtop-linux` NVML: one query path for the optional-capability lifecycle.
- `rtop-core` `SystemGraph::apply`: one attributed-entity update for nodes
  and edges.
- `rtop-tui` GPU sections, tables and CPU grid: shared presentation
  primitives for the repeated metric rows.
- `rtop` interactive loop: event-loop policy as a pure function.
- `rtop-linux` `sys::signals` and other repeated FFI sequences.
