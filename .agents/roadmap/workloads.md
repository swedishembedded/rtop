# Workloads

Scope: inspecting, correlating and explicitly managing containerised workloads (Docker first) inside the one system graph, in dependency order.

Goal: everything Lazydocker offers, native to rtop: containers, Compose
projects and services, images, volumes, networks, logs, lifecycle events and
explicit, opt-in management, all navigable to the processes, cgroups,
storage, networks and devices they use. No second container model, no async
runtime, no Docker SDK: the graph, the collectors, the pure reducer and the
action thread are extended. An item leaves this file in the commit that
implements it.

## WP02: Docker transport, remaining

- Control requests (`POST`, `DELETE`) and a control trait for
  `rtop-actions` (with WP08), the multiplexed stdout/stderr stream decoder
  and streaming reads with cancellation (with WP06): added with their first
  user.

## WP04: kernel correlation, remaining

- The cgroup files workloads need (memory events and protections, cpu
  weights, cpusets, pids.max, full PSI): items of the telemetry coverage
  ledger's Containers section, closed there.

## WP05: workload workspace, remaining

- Detail sections for the selected container (overview, processes,
  network, mounts) beside the tables on wide terminals; `:view` aliases
  for the tabs (`:view images`).
- Screenshots in `docs/screenshots/` refreshed with the new view (with the
  owner's confirmation).

## WP06: logs and events, remaining

- Container logs: a bounded session-owned store (lines and bytes),
  follow, pause, search, multi-container merge, stdout/stderr, dropped-line
  counts, never exported; needs the multiplexed stream decoder and a
  streaming read with cancellation in rtop-linux.
- Detect a daemon restart between event windows and record the gap.

## WP07: histories and insights, remaining

- Bounded histories for the selected and pinned workloads (Compose totals
  included), recorded only for new observations.
- Insights for a container's disk bottleneck (I/O pressure) and for
  incomplete Docker visibility (permission denied on the socket).

## WP08: management, remaining

- Report the observed result after the daemon's answer (requested,
  accepted, running, healthy) instead of the daemon's answer alone.
- The demo machine's containers respond to actions (with WP11's stateful
  demo daemon); they are refused today.

## WP09: exec and maintenance

- `docker exec -it` terminal hand-off with an explicit argument vector;
  remove selected unused images and volumes after a fresh reference check.

## WP10: Compose operations

- Start/stop/restart of a captured container set; configuration-dependent
  operations only for an explicitly trusted project file.

## WP11: verification and release

- Stateful demo Docker shared with the demo machine; fuzz targets for the
  HTTP and stream decoders; PTY tests; live tests against disposable
  containers (rootful, rootless, no daemon, denied); performance budgets.
