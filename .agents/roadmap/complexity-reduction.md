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
  `rtop-export` and the `rtop-linux` parsers have no open condition; their
  remaining ones are in `verification/exceptions.toml`. Next: the
  collectors not yet pinned (docker, security, gpu/intel, health, host,
  memory, filesystems, firewall, inspect), then `rtop-app` and `rtop-tui`
  from their own tests. Each uncovered condition gets a test that shows its
  effect, or is shown redundant and removed.
- Surviving mutants (`make verify/mutation CRATE=...`): done for the same
  crates; next `rtop-collectors`, `rtop-app`, `rtop-tui`, `rtop`.
- Line, region and branch coverage with a pinned `cargo-llvm-cov`.
- A synthetic NVML library implementing the exported ABI subset, so the
  production loader and queries run in tests without NVIDIA hardware;
  needed before simplifying `nvml.rs`.

## Simplification, in hotspot order

Ranked by `make verify/complexity`; re-rank after each change. Since v1.4.0
the product's cognitive complexity is 8.6% lower and its duplicated tokens
13% lower; lines are flat, so the next gains must come from removing
duplicated logic, not from splitting it.

- Collector `sample` methods still in one piece: network, processes,
  storage (they share counter/rate and host-total handling), docker,
  security, gpu/intel, health; `gpu::sysfs_devices`.
- `rtop-app` reducer: `run` (cognitive 60), `mouse`, `key`, `modal_key`,
  `command_line`, `insight::insights`; mouse input should reuse command
  semantics instead of its own arms.
- `rtop-linux` NVML: one query path for the optional-capability lifecycle;
  the symbol table and the `Fns` fields from one list.
- `rtop-tui`: CPU grid and `widgets::table`; repeated summary layouts of
  the views.
- `rtop` interactive loop: event-loop policy as a pure function.
- `/proc/<pid>/stat` is read in five places (`rtop-actions`, `inspect`,
  `sockets`) with their own limits: one reader in `rtop-linux`.
