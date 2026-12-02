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

- MC/DC (`make verify/mcdc`): `rtop-actions`, `rtop-runtime`, `rtop-core`,
  `rtop-export` and `rtop-linux` have no open condition but what
  `verification/exceptions.toml` records, apart from the success of
  `perf::open` (covered only where the host allows perf events).
  `rtop-collectors` has 45 of 420 conditions open (sockets, docker,
  sensors, processes, security, demo, storage noise filter, metric units,
  GPU problem reporting). Then `rtop-app` and `rtop-tui` from their own
  tests, then `rtop`.
- Surviving mutants (`make verify/mutation CRATE=...`): the same crates are
  done, file by file as they changed; next `rtop-app`, `rtop-tui`, `rtop`.
- Line, region and branch coverage with a pinned `cargo-llvm-cov`.

## Simplification, in hotspot order

Ranked by `make verify/complexity`; re-rank after each change. Since v1.4.0
the product has 8% fewer decisions, 11% fewer conditions, 17% lower
cognitive complexity and 23% fewer duplicated tokens; lines are 2% fewer,
so further gains must come from removing duplicated logic, not from
splitting it.

- Collector `sample` methods still in one piece: network, processes,
  storage (they share counter/rate and host-total handling), docker,
  security, cpu.
- `rtop-app` reducer: `run` (cognitive 60), `mouse`, `key`, `modal_key`,
  `command_line`, `insight::insights`; mouse input should reuse command
  semantics instead of its own arms.
- `rtop-linux` NVML: the `Fns` fields and the symbol names they resolve
  are written twice; `live` still reads each query in its own block.
- `rtop-tui`: `widgets::table`; repeated summary layouts of the views.
- `rtop-collectors` demo machine: its process and socket tables are data
  the clone detector counts as duplicated logic.
