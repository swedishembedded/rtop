# Changelog

All notable changes to rtop are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and rtop adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The public
interfaces covered by semantic versioning are the command-line options, the
`rtop --stats` document (`schema_version`) and the key bindings.

## [Unreleased]

## [2.0.0] - 2026-12-06

### Fixed

- Machine-check detail lines (`mce: [Hardware Error]: CPU 3: Machine Check:
  …`) and `PCIe Bus Error` lines were not recognised as hardware errors;
  reports with the kernel's `[Hardware Error]` prefix now are.
- A `DOCKER_HOST` that was not a `unix://` socket (`tcp://`, `ssh://`)
  was silently replaced by the local socket, showing another daemon than
  the one named. It is refused, and the Docker collector says why.
- The Docker client spoke HTTP/1.0 with a timeout per read, so a daemon
  trickling bytes could hold a sample indefinitely. It speaks HTTP/1.1
  (chunked and sized bodies) with one deadline per request, bounded
  headers and bodies, and negotiates the API version (1.41 to 1.47).
- A container's mounts were `kernel_confirmed`, though only the Docker
  daemon says so; they are `runtime_reported`, a new evidence level.
- A Docker container that stopped kept its health and init process, and
  one that restarted between two samples kept its old health, restart
  count and init process for as long as it ran. Running containers are
  re-inspected every 10 seconds and at once when their init process
  changes, and what a container no longer reports disappears.
- The PID the Docker daemon names is trusted only when the kernel places
  that process in the container's cgroup, and is pinned by its start time,
  so a reused PID never lends a container another process's traffic.
- Containers sharing a network namespace, or the host's, each showed the
  whole namespace's traffic. Traffic is now counted once, on the
  `net_namespace` its containers are `member_of`, and credited to a
  container only when the namespace is its own.
- A large number of new containers could hold the Docker collector past
  its deadline; at most eight are inspected per sample and the rest follow.
- Without netlink, Unix sockets whose inode has fewer than five digits
  were missing: the kernel pads the column, and the padding was read as
  part of the path.
- Two processes talking over both TCP and Unix sockets showed one
  communication entry, which lost the TCP traffic; it now names both
  protocols (`tcp+unix`) and keeps the traffic.
- With more than 1024 recorded series, history graphs lost a different
  series on every run; the least recently updated one is dropped, the same
  one every time.
- The firewall's host-wide packet rates read 0 on the first sample and
  after a rule's counters were reset; they are pending until a rule's rate
  is known, as the storage and network totals are.
- The direct reclaim rate counted throttled tasks
  (`pgscan_direct_throttle`) as scanned pages.
- An NVMe drive whose persistent memory region became read-only or
  unreliable (critical warning bit 5) was reported healthy; it is failing.
- With native NVMe multipath, the controller's path devices were described
  as namespaces.
- Opening an inspection from a view and then pressing the view's key
  showed the view as first opened, losing its sort, filter and selection.
- `:sort` with a key the table cannot use still applied an `asc`/`desc`
  argument.
- A backward search whose only match was the selected row did not say it
  had wrapped, as a forward one does.
- `:view` without a name opened the overview; it now shows its usage.
- A summary block whose lines wrapped (memory, storage, network and
  security views on narrower terminals) was sized by its line count, so its
  last rows were cut off; it is as tall as its wrapped text.
- A GPU collector warning whose words wrapped onto more rows than its
  length suggested lost its end; the GPU detail sizes it as drawn.
- The overview's GPU card took its headline from the busiest accelerator of
  any cluster node while listing only this machine's; both are this
  machine's.
- A battery of unknown charge read "N/A%" on the overview; it reads "N/A".
- A context menu with a non-ASCII title or an ellipsis in an entry was
  measured in bytes, which widened the menu and misplaced its hints.
- A unitless value that is not whole (a load average, a disk's mean queue
  depth) was rounded to a whole count; it keeps two decimals.
- Text containing a variation selector could draw one cell wider than the
  room it was truncated to.

### Changed

- **Breaking:** a container's mounts are `container_mount` entities the
  container `contains`, each `backed_by` its volume or the host filesystem
  holding its source, instead of `mounts` edges to volumes: a volume
  mounted at two destinations keeps both. Volumes are
  `volume:docker:local:<name>` and come from the engine's volume list;
  bind mounts are no longer volumes. The `mounts` edge kind is gone.
- The relationship `member_of` reads "member of" in the inspector.
- **Breaking:** container ids are `container:<runtime>:local:<full id>`
  instead of the first 12 digits of the id, so two containers can never
  share one and Podman, containerd and CRI-O containers never alias Docker
  ones. The `--stats` document is `schema_version: 2`; the next release is
  2.0.0. Containers without a name are still shown by their 12-digit id.
- `rtop --demo --stats` prints the same document on every run: the demo
  machine has a clock of its own, and its cluster agents report in step
  with it.
- A cluster agent is shown stale after five seconds of rtop's sampling
  time without a report, and a stopped one restarts thirty seconds of
  sampling time after it started.

### Added

- Intel GPUs driven by `xe` (Lunar Lake, Battlemage and later) report each
  GT's load (time outside its C6 idle state, an estimate like `i915`'s),
  actual, requested, minimum, maximum, RP0 and RPn clocks, and throttle
  reasons, from `<device>/tile#/gt#/`. Those reads wake a GPU from runtime
  suspend, so a suspended GPU is not read at all: it is shown idle with its
  `runtime_status`, and its load is measured afresh once it wakes.
- Hardware error reports in the kernel log are `hardware` events (they were
  generic kernel events) that lead to what they name: a PCIe AER or bus
  error to its PCI function (a root port's report to the source after
  `received:`), an EDAC report to its memory controller, a machine check to
  its CPU. Corrected errors are warnings, others critical. The host counts
  them (`hardware_errors_total`, shown in the security view), and an
  insight says how many there were and what the latest concerns. The
  insights also name an RDMA port whose link is up but which is not active,
  or whose link went down after errors.
- RDMA devices and their ports (an `rdma` collector, every second, from the
  stable `/sys/class/infiniband` ABI): each port's state, physical state,
  link layer and rate, receive and transmit bytes (the data counters count
  four-octet units) and packets per second, and its link error totals. A
  device is `observed_on` its PCI function and `contains` its ports; a RoCE
  port is `backed_by` its network interface. The network view (`5`) shows
  them in an RDMA tab that shares the lower pane with the interfaces. A
  32-bit counter that saturated reads as not measurable rather than as no
  traffic; node and port GUIDs are never read. The demo machine has an
  InfiniBand adapter; `--capabilities` no longer lists InfiniBand as
  uncollected.
- Memory controllers and their modules (an `edac` collector, every 30 s):
  each module's label, slot, type, ECC mode and size, and the errors ECC
  corrected and could not correct, for controllers and modules alike. The
  memory view (`3`) lists them under the processes when there is room, and
  insights name a module that lost data or keeps having corrected errors.
- Thermal zones carry their trip points (critical, hot, passive), so the
  near-critical insight covers them; every cooling device is a sensor whose
  value is how hard it throttles now against the most it can, and one that
  throttles a PCIe link is `observed_on` that PCI function. An insight says
  what is being thermally throttled.
- A container's TCP and UDP connections, read from its own network
  namespace's tables through its verified init process: the `net_namespace`
  it is a `member_of` `contains` them, and they are listed with every other
  connection in the network view. The processes in that namespace that
  hold them `own` them, and two containers' ends of one TCP connection over
  a Docker network are matched by their mirrored endpoints, so their
  processes `communicate_with` each other. rtop's own namespace stays the
  socket collector's; a daemon whose processes rtop cannot see (one in another PID
  namespace) gets none, since its PIDs cannot be verified.
- Every PCI function (a `pci` collector, every 15 s): what it is, its
  vendor, driver, NUMA node and IOMMU group, its link speed and lane count
  now against what it supports (unavailable, not zero, without a link) and
  the errors it reported (AER); a bridge `contains` what hangs off it and
  an accelerator is `observed_on` its function. The GPU view (`7`) shows
  them in a PCI devices tab beside the accelerator processes, and an
  insight names a function linked with fewer lanes than it supports (link
  speed, which drops at idle to save power, is not one).
- A Compose project or service selected in the Compose tab stands for the
  containers it holds: the container keys and menu act on all of them,
  each captured by its full identity and listed in the confirmation.
  Operations that need the project's configuration (`up`, `build`, `pull`)
  are offered only for a file the operator named: rtop never runs a
  Compose file it found in a label.
- `--compose-file FILE` (with `--manage-containers`, repeatable) names a
  trusted Compose file: rtop resolves its project with `docker compose
  config` at startup (exiting if it does not resolve), lists the project
  in the Compose tab even while down, and offers Compose up, pull, build
  and down (confirmed; volumes kept) in its context menu. They run one at
  a time on a thread of their own, as an argument vector, keeping the last
  16 KiB of output for the failure notice.
- Removing an image or volume no container uses (with
  `--manage-containers`): `x` or the context menu on a selected image or
  volume asks for confirmation, warning that a volume's data is deleted
  for good; the containers are read again right before, one still in use
  is refused naming the container, and the daemon is never asked to force.
  There is no global prune.
- `e` opens a shell in the selected container (with `--manage-containers`
  on the live system): rtop hands the terminal to `docker --host <the
  observed endpoint> exec -it <full id> sh`, an argument vector never built
  by a shell, reads no key while it runs, and takes the terminal back when
  it exits.
- An inspected container shows its recent log: the last 200 lines of
  stdout and stderr (stderr marked), read every two seconds on a thread of
  their own while it is inspected and never followed as a stream,
  searched with `:logs <text>` (kept across refreshes; `:logs` clears it)
  and scrolled back with `K` and forward with `J`, decoded
  from Docker's multiplexed frames (or raw for a container with a
  terminal), each line cut at 4 KiB and sanitised. Logs stay in the session:
  they are never exported or kept.
- A container and a systemd service `contain` the processes of their cgroup
  (kernel confirmed, at most 512 each), so the inspector leads from a
  container straight to its processes and on to their sockets and peers,
  and a process to the container or service it runs in.
- Workload insights, each naming its evidence and subject: a container
  that reports itself unhealthy, uses 90% of its memory limit, had
  out-of-memory kills or restarted three times or more; a volume on a
  filesystem 90% full; images no container uses (with their reported
  size) and volumes no container mounts.
- Docker lifecycle events in the event log (category `workload`) and in an
  Events tab of view `6`: containers started, stopped, exited (with a
  non-zero code as a warning), out of memory (critical), unhealthy,
  removed; images pulled and deleted; networks connected; volumes created
  and removed. Each sample asks for the window since the previous one, so
  no stream is held open, logs each event once, counts any beyond 256 per
  sample instead of dropping them silently, and re-inspects the containers
  an event concerns at once.
- Container management, off unless asked for with `--manage-containers`
  (`--read-only` overrides it): in view `6` the process keys act on the
  selected containers (`x` stop, `X` kill, `gp` pause, `gr` unpause) and
  the context menu offers start, stop, restart, pause, unpause, kill and
  remove. Stop, restart, kill and remove are confirmed; the container is
  re-checked by its full id before anything is sent, a running one is
  never removed, a request is sent once, and an unanswered one is reported
  as of unknown effect. Container actions run on a thread of their own, so
  a slow daemon never delays a process signal. On the demo machine
  (`rtop --demo --manage-containers`) the simulated engine acts as one:
  a stopped container's processes and cgroup end, a started one's come
  back, a running one is not removed, and each action is an event.
- The workload view (`6`): containers above, and below them Compose,
  services, images, volumes or networks, chosen by a row of tabs (the one
  that had focus last stays shown). Compose projects list their services
  with their running containers' totals (`RUNNING 2/3`, health, CPU,
  memory, traffic, disk I/O), each shown only when every running replica
  has the value and counting a shared network namespace once; images,
  volumes and networks show how many containers, mounts or members use
  them, `unused` when none do.
- Compose projects and services, discovered from the canonical labels of
  running and stopped containers: a project `contains` its services, a
  service its containers. A container is an `instance_of` its image and a
  `member_of` its Docker networks (with its address there), and shows its
  published ports. Other label values, such as working directories, are
  never taken up.
- The Docker engine's inventory, sampled every 10 seconds apart from the
  containers: the engine (version, API, storage and cgroup driver,
  rootless, container and image counts), its images by content id with
  their tags and reported size, every volume (mounted or not) with the
  host filesystem holding it, and its networks with their subnets and the
  Linux bridge that carries them.
- Debian packages: `make deb` builds `dist/rtop_<version>_<arch>.deb` from
  the static musl binary (no dependencies, any Debian or Ubuntu release),
  `make deb/install` checks and installs it, and every release publishes
  the amd64 and arm64 packages next to the tarballs.

## [1.4.0] - 2026-12-01

### Added

- `rtop --capabilities`: per resource, every measurement with its status and
  meaning, the kernel interfaces present that nothing collects yet, and each
  collector's state, as YAML or `--json`.
- PCIe error (AER) counts and the IOMMU group of every accelerator.
- The accelerator detail scrolls (`J`/`K` or the wheel over it), so every
  metric of a device can be reached, with sections for engines, each GT,
  engine counters, power management and shared memory, and history of
  clocks, buffers, power and engine load.
- The accelerator table shows the device class, and memory and temperature
  of devices without memory or sensors of their own (package temperature
  dimmed); the process table shows which engines each process keeps busy.
- The overview's GPU card lists every accelerator with its load and memory.

### Fixed

- Engine load is read from busy cycles where a driver reports no busy time
  (`xe`, ARM tilers), and clients of devices off the PCI bus are counted.
- A memory value in an unknown unit is ignored instead of read as bytes; a
  client shared by several processes is always attributed to the lowest PID.
- Power sensors cover every powercap provider and sub-domain (core, uncore,
  DRAM, platform), and keep their reading when an energy counter wraps.

### Changed

- The "GPU processes" panel is now "Accelerator processes".

## [1.3.0] - 2026-11-29

### Added

- Every accelerator is listed: DRM cards, compute accelerators
  (`/sys/class/accel`) and PCI display and processing devices, including
  ones no driver is bound to, each with its `class` (`gpu`, `npu`,
  `accelerator`), name from the PCI ID database, driver, bus identity and
  runtime power-management state.
- Intel GPUs (`i915`): load and clocks per GT, throttle reasons, engines and
  their capabilities, load per engine class, buffer memory, and, for
  integrated parts, package temperature, package power and shared memory.
  With `CAP_PERFMON` (or `kernel.perf_event_paranoid <= 0`) the driver's PMU
  adds busy, semaphore and wait time per engine, mean clocks and interrupts;
  GPU power is read from RAPL when permitted. What is refused is shown as
  `permission_denied`.
- Intel NPUs (`intel_vpu`): load, clock, memory in use, scheduler mode and
  client processes; reading them does not wake a suspended NPU.
- Processes using accelerator devices are listed with load per engine class
  and memory (DRM and accel `fdinfo`).
- The demo machine has an integrated GPU with two GTs and an NPU.
- The architecture is enforced by `make check/arch`, also a pre-commit hook
  (`make hooks/install`): crate layers, restricted APIs, file sizes and
  duplicate code.
- Slurm clusters: inside a Slurm job rtop starts one `rtop --agent` per
  other node of the job (`srun --overlap --gres=gpu:<n>`), adds those
  nodes' GPUs to the GPU view (`<node> #<index> <name>`) and shows the
  job's nodes in a new Nodes view (`c`, present only inside a Slurm job)
  with Slurm state, CPU, load, memory, GPU utilisation and power, and
  fabric traffic. `--no-cluster` and `--cluster-wrapper` control it.
- Fabric traffic of HPE Slingshot (CXI) NICs, including RDMA, per
  interface and for the host.
- The network view shows fabric traffic (`FABRIC ↓/↑` per NIC, fabric total
  in the summary); link speeds of 1 Gb/s and more are shown in Gb/s.
- The demo machine (`--demo`) has two Slingshot NICs and runs in a simulated
  Slurm job with two GPU nodes of four demo accelerators each; the README
  shows the GPU and Nodes views.

- Full NVIDIA GPU detail through NVML: identity (UUID, serial, VBIOS, board
  part, architecture, compute capability, cores, bus width), driver, CUDA and
  NVML versions, graphics/SM/memory/video clocks with their maxima, P-state
  and clock event (throttle) reasons, power and its limits, temperature
  thresholds and memory temperature, fan, encoder/decoder, PCIe link and
  replays, NVLinks, ECC and row-remapping counters, persistence/compute/MIG
  modes, and per-process SM utilisation.
- The GPU view details the GPU under the cursor (click or `j`/`k`) in
  titled sections (load, memory, power, thermal, clocks, links, errors,
  configuration, identity, driver and firmware, and everything else the
  collector reports), beside a pane of utilisation, memory and power
  history; a GPU's inspection page shows the same panels. GPUs are
  labelled with their driver index (`#0 …`).
- NVLink send/receive rates (while the GPU view is shown), C2C links,
  energy since driver load, brand, NUMA node, GSP firmware, InfoROM, board
  and PCI ids.
- When this process may open only some GPUs (e.g. a Slurm step granted
  fewer GPUs than the node has), the GPU view names the denied
  `/dev/nvidia*` nodes and the Slurm job and step.
- NVIDIA GPUs stay visible from `/proc/driver/nvidia` when NVML cannot be
  used, and the GPU view says why; NVML is searched for in the usual driver
  locations and retried every 30 samples.
- `make test/leak` runs the heap-growth test in a release build.

### Changed

- NVML queries are tiered by cost, and the per-GPU process list is read only
  while shown; the DRM descriptor scan runs only when a DRM GPU that NVML
  does not cover exists. On a 4-GPU node the GPU collector's sample time in
  `rtop --stats` fell from 38.5 ms to about 15 ms.
- `make test` no longer runs the multi-minute heap-growth test.
- Mouse capture reports clicks, wheel and drags only, no longer every
  pointer movement.
- `rtop --stats --timeout` defaults to 10 s, so agents on other Slurm nodes
  can report.

### Fixed

- Engine load is divided by the number of engines of a class, and buffers are
  accounted by kind (total, resident, shared, active, purgeable) instead of
  resident memory alone.
- `make check/privacy` no longer exits silently on a machine whose host name
  is too generic to check.
- The interface could stop taking input (keys and Ctrl+C) while it kept
  updating: after a burst of mouse reports larger than one read, the
  terminal input was left undrained. Input is now read from `/dev/tty`
  with level-triggered polling, so every pending byte is consumed.
- Ctrl+C and F10 quit from every prompt, menu and pending key prefix.

## [1.2.0] - 2026-11-25

### Added

- Pane borders can be dragged with the mouse to resize the panes on both
  sides; a double click restores the view's own proportions.

### Changed

- Load is drawn in three lanes: graphs and bars of a 0–100 % load (CPU,
  CPU cores, memory, swap, GPU, pressure) are green up to 50 %, yellow up to
  80 % and red above, and values use the same thresholds. The overview's
  load cards no longer draw a bar above their graph; the percentage stays.

### Fixed

- The overview's card grid and the border between the cards and the process
  table can be dragged too, and pressing a card's border no longer opens
  that card's view.

## [1.1.0] - 2026-11-25

### Added

- Disk health: NVMe SMART / Health log and ATA SMART via read-only ioctls,
  with a per-drive verdict, wear, temperature and error counters in the
  Storage view and as insights.
- `make test/soak`: long-running UI soak that fails on memory growth or
  rising CPU.

### Fixed

- Graph history grew with every inspected entity and slowed the event
  loop over long sessions; it is now bounded by live entities.

### Changed

- Lower idle cost: cached sensor discovery, slow sensor inputs refreshed
  every 10 s, duplicate thermal zones skipped, telemetry redraws at most
  twice per second.

## [1.0.0] - 2026-11-24

### Added

- Unified telemetry graph: entities, relationships and metrics from every
  collector with provenance, reconciliation and bounded size.
- Collectors for host, CPU (hybrid topology, frequency), memory and paging,
  pressure stall information, processes, block devices, filesystems,
  network interfaces and protocols, sockets with owners, Unix peers, TCP
  throughput and process-to-process communication, cgroup v2 services and
  containers, Docker metadata and volumes, hwmon/thermal/RAPL sensors and
  batteries, GPUs (DRM, per-process DRM fdinfo, NVML), kernel-log security
  events, connection tracking and rtop's own overhead.
- Interactive TUI with ten views, entity inspection with navigable
  relationships and deep process detail, Vim modes, search and filter
  expressions, sorting, process tree, mouse support, context menus,
  generated help, insights and emergency mode.
- Read-only nftables rule counters (per-rule packet/byte totals and rates,
  verdicts, comments) over `NETLINK_NETFILTER`; uninstrumented rules are
  reported as not measurable.
- PID-reuse-safe process actions through pidfd: terminate with
  confirmation, immediate force kill, suspend, resume, any signal.
- `rtop --stats` YAML/JSON export with `--interval`, `--timeout`, `--strict`.
- `--demo` simulated machine, `--sysroot` captured trees, `--read-only`,
  `--no-mouse`.
- CPU view shows every logical CPU without scrolling: full cells, compact
  cells, then a heat strip, depending on terminal size and CPU count.
- Tables start without a selection and `Esc` clears it, so the view stays
  put while rows re-sort.
- Makefile, CI, semantic release pipeline, privacy and advisory gates.
- Test suites: unit, property, render (all views, all sizes), PTY
  journeys, fault injection, differential (free, nproc, df, ss, ps),
  performance and latency budgets, and libFuzzer targets.
