# Workloads

Scope: inspecting, correlating and explicitly managing containerised workloads (Docker first) inside the one system graph, in dependency order.

Goal: everything Lazydocker offers, native to rtop: containers, Compose
projects and services, images, volumes, networks, logs, lifecycle events and
explicit, opt-in management, all navigable to the processes, cgroups,
storage, networks and devices they use. No second container model, no async
runtime, no Docker SDK: the graph, the collectors, the pure reducer and the
action thread are extended. An item leaves this file in the commit that
implements it.

## WP01: identities and reconciliation (breaking: next major release)

- Container ids are `container:<runtime>:<scope>:<full native id>` from
  cgroups and Docker alike; the 12-character prefix is display only.
- A node observation can be authoritative for its collector's fields, so a
  field the collector no longer reports (health, init_pid of a stopped
  container) disappears instead of surviving forever.
- Docker re-inspects running containers on an interval and when their
  start time, state or status changes, not once per run.
- Container network counters come from the verified init process (PID and
  start time) and are keyed by network namespace: shared namespaces and host
  networking are attributed to the namespace, not to one container.
- `runtime_reported` evidence for relationships only the daemon claims.

## WP02: Docker transport in rtop-linux

- `rtop-linux::docker`: endpoint (only `unix://`; any other `DOCKER_HOST`
  is refused, never replaced by the default socket), HTTP/1.1 with status,
  content-length and chunked bodies, absolute deadlines, bounded headers and
  bodies, typed read and control requests with validated path components,
  API version negotiation, multiplexed stream decoding.
- Read and control APIs are separate traits; collectors get the read one,
  `rtop-actions` the control one.

## WP03: complete inventory

- Container engine node (`/version`, `/info`), images (`/images/json`),
  all volumes (`/volumes`), networks (`/networks`), Compose projects and
  services from the canonical labels, `ContainerMount` entities so one
  volume mounted twice keeps both destinations.
- Split the collector by cost: inventory every 2 s, re-inspection, image,
  volume and network inventories slower; nothing expensive (`/system/df`,
  history, changes) unless asked.

## WP04: kernel correlation

- Container metrics owned by cgroups, Docker's own by Docker (ownership
  table in docs/architecture.md); Compose aggregates with coverage.
- Remaining cgroup files that workloads need (memory events and
  protections, cpu weights, cpusets, pids, full PSI).

## WP05: workload workspace (view 6)

- Containers, Services, Compose, Images, Volumes, Networks, Events
  subsections of the existing view; detail sections; navigation Project →
  Service → Container → Process/Image/Volume/Network/Cgroup; compact layout.

## WP06: logs and events

- Bounded session-owned log store (lines and bytes), follow, pause, search,
  multi-container merge, stdout/stderr, dropped-line counts; never exported.
- `/events` stream into `TelemetryEvent`s with a dedicated bounded ingress;
  events trigger inventory refresh, gaps are recorded.

## WP07: histories and insights

- Bounded histories for the selected and pinned workloads; insights:
  restarting, near memory limit, throttled, OOM, unhealthy, unreferenced
  image, volume on a nearly full filesystem, daemon inaccessible.

## WP08: management (opt-in)

- `--manage-containers` enables, `--read-only` overrides; start, stop,
  restart, pause, unpause, kill, remove stopped; full-identity targets with
  engine and start-time preflight; separate action thread; confirmations;
  requested/accepted/observed outcomes. AGENTS.md security rule revised.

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
