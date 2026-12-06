# RTOP - The Only Linux System Monitor You Need

rtop is a real-time Linux system monitor and process manager written in Rust.
It collects CPU, memory, pressure, processes, storage, network, sockets,
containers, GPUs, sensors and security events into **one connected telemetry
graph**, shows that graph in a keyboard- and mouse-driven terminal UI, and
prints the same graph as YAML or JSON with `rtop --stats`.

![rtop overview: resource tiles, process table and insights](docs/screenshots/overview.webp)

*All screenshots show `rtop --demo`, a built-in simulated machine. No real
system appears in them.*

## One tool for live diagnosis

Ten views share one data model:

| Question | Usual tools | rtop view |
| --- | --- | --- |
| What is using CPU and memory? | `top`, `htop`, `btop` | `0` Overview, `1` Processes |
| Which cores are busy, and are tasks waiting? | `mpstat`, `/proc/pressure` | `2` CPU |
| Is swap a problem or just occupied? | `free`, `vmstat` | `3` Memory |
| Which disk and which process do the I/O? | `iostat`, `iotop`, `df` | `4` Storage |
| Who talks to whom, and how much? | `ss`, `nethogs`, `lsof -i` | `5` Network |
| Which container or service is throttled? | `docker stats`, `systemd-cgtop` | `6` Containers |
| What is the GPU doing, and for whom? | `nvtop`, `radeontop`, `nvidia-smi` | `7` GPU |
| Were there denials, OOM kills, conntrack drops? | `dmesg`, `conntrack -S` | `8` Security |
| Temperatures, fans, power, battery? | `sensors`, `upower` | `9` Sensors |
| What exactly is this process holding open? | `lsof`, `pmap`, `/proc/PID/*` | `Enter` on a process |

rtop diagnoses a machine *now*. It does not replace everything those tools do;
see [limitations](#limitations).

## Everything is connected

Collectors publish nodes and edges into one graph: processes are `member_of`
cgroups, containers are `accounted_to` them, processes `owns_socket` sockets,
sockets are `connected_to` their peers, volumes are `backed_by` filesystems,
processes `uses_gpu` a GPU. `Enter` follows a relationship; `Ctrl+o` goes
back.

The path *busy container → its processes → their sockets → the process on the
other end* takes a few key presses.

Relationships are asserted only with evidence, and the evidence is shown:

- **kernel confirmed** — for example `/proc/PID/fd/N` links to the socket inode.
- **socket peer confirmed** — the kernel's `UNIX_DIAG_PEER` names the other
  end of a Unix socket.
- **endpoint matched** — both ends of a TCP connection were observed in this
  namespace with mirrored addresses.
- **runtime reported** — a container runtime's daemon says so (a container's
  mounts), and the kernel was not asked.

Process-to-process communication is derived from these, never inferred from
addresses that merely look compatible.

## Missing data is never shown as zero

A measured zero and "could not measure" are different types. Anything without
a value carries a reason, in the UI and in the export:

| Shown as | Reason in `--stats` | Meaning |
| --- | --- | --- |
| `…` | `pending`, `counter_reset` | A rate needs a second sample, or a counter restarted |
| `N/A (perm)` | `permission_denied` | The kernel refused access |
| `N/A (unsup)` | `unsupported` | Kernel, driver or hardware does not expose it |
| `N/A (off)` | `disabled` | Its collector is switched off (emergency mode) |
| `N/A (idle)` | `not_collected` | Not subscribed to in the current view |
| `N/A` | `not_measurable` | Cannot be measured cheaply or reliably |
| `N/A (bad)` | `invalid_data` | The source returned data rtop could not interpret |
| `N/A (gone)` | `removed` | The entity disappeared during sampling |
| `N/A (timeout)` | `timed_out` | The provider missed its deadline |

Two more markers apply to values that do exist:

- **stale** — the collector that produced the value is overdue or blocked; the
  last reading is kept and marked.
- **estimated** — derived by a heuristic, such as a container's working set;
  shown with a leading `~`.

The *Insights* panel states hypotheses with their evidence, for example "Swap
99% occupied but only 0 pages/s swapped in — inactive pages parked in swap,
not current pressure". When the data needed for a judgement is missing, rtop
says so or says nothing.

## Actions cannot hit the wrong process

A PID can be reused between the moment you look at a row and the moment you
press a key. rtop identifies a process by PID *and* start time, opens a pidfd,
verifies that the pidfd still refers to that exact process, and only then
sends the signal through the pidfd. A mismatch aborts with "not sent".

Delivery is not reported as success. After a terminating signal rtop observes
whether the process exited, and reports a process stuck in uninterruptible
sleep (state `D`) as still present, not as killed. On kernels without pidfd,
actions are disabled; there is no racy fallback.

Containers are managed only when you ask for it: `rtop --manage-containers`
lets the same keys act on the containers selected in view `6` (`x` stop,
`X` kill, `gp` pause, `gr` unpause; start, restart and remove from the
context menu `m`; `e` opens a shell in the container with `docker exec`,
handing it the terminal until it exits). On a selected image or volume,
`x` removes it after confirmation, only if no container uses it (checked
again just before; the daemon is never asked to force). Name a Compose
file with `--compose-file FILE` (repeatable) and its project is listed in
the Compose tab even while down, with Compose up, pull, build and down
(confirmed; volumes are kept) in its context menu; they run one at a time
on a thread of their own, as `docker compose` against the observed daemon,
and only for files named on the command line, never one found in a
container's labels. Stop, restart, kill and remove are confirmed first, the
target is the container's full id captured when you chose it, and the
daemon is asked about that id again before anything is sent: a container
that is gone is reported as gone, and a running one is never removed.
Docker cannot bind a request to one incarnation of a container as a pidfd
does for a process, so this narrows the race without closing it. A request
that gets no answer is reported as of unknown effect, never retried.
`--read-only` turns all of it off.

## It stays usable when the system is not

- Every collector runs on its own worker thread with its own deadline. A slow
  collector misses deadlines (which are counted) and has its interval
  stretched; it never queues work.
- A collector that blocks in the kernel is marked *blocked*, its last data
  stays visible as stale, and no replacement thread is spawned.
- `statvfs()` on remote filesystems runs on helper threads with a deadline, so
  a dead NFS server parks at most one thread per mount and nothing else.
- The event loop drains keyboard input before telemetry and executes a key's
  effect (such as a kill request) before rendering.
- Terminal output goes through a writer thread. If the terminal stops reading
  (a stuck SSH session, a paused tmux pane), rendering is skipped; input and
  actions do not wait for it.
- `!` switches to emergency mode: only the essential collectors (host, CPU,
  memory, pressure, processes, rtop's own overhead) keep running.
- rtop reports its own CPU, memory and thread count, and the cost and missed
  deadlines of every telemetry source, in view `8`. Expensive detail (socket
  tables, descriptor scans, per-process I/O, GPU clients) is collected only
  while a view shows it; telemetry redraws are coalesced to two per second.

## Everything on screen is scriptable

`rtop --stats` prints the complete graph with a versioned schema:

```sh
rtop --stats --json | jq '.nodes[] | select(.kind == "host") | .metrics.cpu_usage_percent'
```

## A short tour

**Process tree** (`t` in view `1`). CPU is in the per-CPU convention (100% =
one CPU). The red `D` marks a process in uninterruptible kernel wait.

![Process tree](docs/screenshots/processes-tree.webp)

**CPU** (`2`). Every logical CPU is on screen at once, with usage, frequency
and performance (`P`) or efficiency (`E`) core type read from sysfs. The grid
adds columns as the terminal allows and switches to compact cells, then to a
one-cell-per-CPU heat strip, before it would ever scroll a saturated core out
of view.

![CPU view with hybrid core types](docs/screenshots/cpu.webp)

**Network** (`5`). Process-to-process communication with protocol, rate and
evidence; every socket with its owner; interface counters. Unix-socket traffic
shows `N/A` because the kernel keeps no byte counters for it.

![Network view: communication, connections, interfaces](docs/screenshots/network.webp)

On HPE Slingshot nodes the interfaces table adds the NICs' hardware fabric
counters (`FABRIC ↓/↑`), which include the RDMA traffic the IP counters never
see, and the summary shows the host's fabric total.

InfiniBand and RoCE adapters appear in the RDMA tab beside the interfaces:
each device (its firmware and the PCI function it sits on) followed by its
ports, with their state, link layer, signalling rate, traffic and packet
rates, and the link errors they counted (symbol errors, receive errors,
discards, recoveries, integrity errors, overruns; times the link went down
separately). A RoCE port leads to the network interface it runs over. GUIDs
are never read.

**Accelerators.** Every GPU, NPU and PCI accelerator, whether or not a
driver measures it. Intel integrated GPUs report load and clocks per GT,
engine load, throttle reasons and their share of the processor package;
Intel NPUs report load, clock and memory. Some Intel counters (exact engine
counters, GPU and package power) need privilege and are shown as
`permission_denied` without it.

**GPUs.** NVIDIA, AMD and Intel GPUs with utilisation, memory, power
against its limit, temperature, clock and P-state. The panel below details
the GPU under the cursor: load, memory, power, thermal limits, clocks and what
is limiting them, PCIe, NVLink and chip-to-chip links with NVLink traffic, ECC
and row remapping, configuration, identity, driver and firmware, beside its
history. Below that, the processes using accelerators with their memory and
load (NVIDIA: SM utilisation; elsewhere the engines they keep busy).

![GPU view: accelerators of this node and of the Slurm job's other nodes, detail of the selected one, accelerator processes](docs/screenshots/gpu.webp)

**Slurm jobs.** Inside a Slurm job, `c` lists the job's nodes with their
Slurm state, CPU, load, memory, GPU utilisation and power, and Slingshot
traffic; their GPUs appear in the GPU view as `<node> #<index> <name>`, with
full detail (see [Slurm jobs and GPU clusters](#slurm-jobs-and-gpu-clusters)).

![Nodes view: the Slurm job's nodes with GPU and fabric load](docs/screenshots/nodes.webp)

**Workloads** (`6`). Containers above; below them, one of Compose,
services, images, volumes, networks and Docker lifecycle events, chosen by tabs (`Tab`/`l` moves
focus to the next, a click on a tab shows it). Compose projects list their
services with their running containers' totals (`RUNNING 2/3`, CPU, memory,
traffic, disk I/O), each shown only when every running replica has the
value; images, volumes and networks show how many containers, mounts or
members use them, `unused` when none do. cgroup v2 accounting joined with
Docker metadata. `WORKSET` values carry `~` because they are estimates; an unlimited
memory limit is `N/A`, not `0`. A container's traffic is its network
namespace's: containers that share one, or use the host's, show it as not
measurable rather than each claiming all of it, and the namespace itself is
an entity they are `member_of`.

![Containers and systemd services](docs/screenshots/containers.webp)

**Inspecting a process** (`Enter`). Metrics with descriptions, relationships
with traffic and evidence, and on-demand deep inspection: `smaps_rollup`
memory, threads, open descriptors, namespaces and resource limits.

![Process inspector](docs/screenshots/inspect-process.webp)

**Security and telemetry health** (`8`). Kernel-log denials, OOM kills and
firewall log matches, conntrack counters, per-rule nftables hit rates, and the
state of every collector. Hardware error reports in the kernel log (machine
checks, PCIe AER, EDAC) are events of their own: each leads to the PCI
function, memory controller or CPU it names (Enter opens it), corrected
errors warn and others are critical, and an insight counts them and points
at the hardware the latest concerns.

![Security events and telemetry sources](docs/screenshots/security.webp)

**Actions.** `m` or a right click opens the action menu; `x` asks before
sending SIGTERM and states how the signal will be delivered.

![Action menu](docs/screenshots/context-menu.webp)

![Terminate confirmation](docs/screenshots/confirm-terminate.webp)

**Small terminals.** Layouts adapt to the available size. This is 80×24:

![Overview at 80x24](docs/screenshots/overview-compact.webp)

## Install

Requirements:

- Linux. rtop reads procfs, sysfs, netlink and cgroup v2.
- Rust 1.89 or newer to build.
- Linux 5.3 or newer for process actions (pidfd). Monitoring works without it.

```sh
make build/release        # optimised binary at target/release/rtop
make install              # installs ~/.local/bin/rtop and the rtop(1) man page
make install PREFIX=/usr/local            # another prefix
make install PREFIX=/usr DESTDIR=/tmp/pkg # staged install for packaging
make uninstall
```

As a Debian or Ubuntu package (amd64 or arm64), built from the fully static
musl binary so that it depends on nothing and installs on every release:

```sh
rustup target add $(uname -m)-unknown-linux-musl   # once
make deb                  # dist/rtop_<version>_<arch>.deb
make deb/install          # checks the package, then installs it with dpkg (sudo when not root)
sudo dpkg -r rtop         # removes it
```

Every GitHub release carries the same packages: `sudo apt install
./rtop_<version>_amd64.deb`.

Without `make`:

```sh
cargo build --release --locked -p rtop
```

`make help` lists every target.

## Quick start

```sh
rtop                # interactive UI
rtop --demo         # explore the UI on the simulated demo machine
rtop --read-only    # monitoring only; every process action disabled
rtop --no-mouse     # keyboard only; the terminal keeps its own text selection
rtop --sysroot DIR  # observe a captured procfs/sysfs tree (read-only)
rtop --stats        # print the telemetry graph as YAML and exit
```

In `--demo`, actions work against the simulated machine only: "killing" a demo
process removes it from the simulation and sends no real signal.

### Keys

`F1` shows this reference inside rtop.

**Views**

| Key | View |
| --- | --- |
| `0` | System overview |
| `1` | Processes |
| `2` | CPU |
| `3` | Memory |
| `4` | Storage and filesystems |
| `5` | Networking and sockets |
| `6` | Workloads: containers, Compose, services, images, volumes, networks |
| `7` | GPUs and accelerators |
| `8` | Security, events and telemetry health |
| `9` | Sensors and power |
| `c` | Nodes of the Slurm job (the tab appears only inside a Slurm job) |

**Move**

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Down / up |
| `h` / `l`, `←` / `→`, `Shift+Tab` / `Tab` | Previous / next panel |
| `gg` / `G`, `Home` / `End` | First / last item |
| `Ctrl+d` / `Ctrl+u` | Half page down / up |
| `J` / `K` | Scroll the accelerator detail down / up (or the wheel over it) |
| `Ctrl+f` / `Ctrl+b`, `PgDn` / `PgUp` | Page down / up |
| `H` / `M` / `L` | Top / middle / bottom visible item |
| `w` / `b` | Sort by next / previous column |

**Inspect**

| Key | Action |
| --- | --- |
| `Enter` | Inspect the selected entity, or follow a relationship |
| `Ctrl+o` / `Ctrl+i` | Back / forward in the navigation history |
| `t` | Toggle process tree |
| `zo` / `zc` | Expand / collapse branch |
| `zR` / `zM` | Expand / collapse all |

**Search, filter, select**

| Key | Action |
| --- | --- |
| `/` / `?` | Search forward / backward |
| `n` / `N` | Next / previous match |
| `F` | Filter rows |
| `v` | Visual (range) selection |
| `Space` | Toggle selection |
| `y` | Copy entity information (OSC 52 clipboard) |

**Sort** — `s` followed by a key; `s?` lists them.

| Key | Sort by | Key | Sort by |
| --- | --- | --- | --- |
| `sc` | CPU | `sn` | Network activity |
| `sm` | Resident memory | `sg` | GPU activity |
| `sp` | Proportional memory | `st` | Thread count |
| `sv` | Virtual memory | `sa` | Age |
| `si` | Storage I/O | `sd` | PID |
| `sr` | Reverse order | `s?` | List sort keys |

**Act**

| Key | Action |
| --- | --- |
| `x`, `F9` | Terminate (SIGTERM, asks for confirmation) |
| `X` | Force kill (SIGKILL, immediate) |
| `gs` | Send any signal |
| `gp` / `gr` | Suspend (SIGSTOP) / resume (SIGCONT) |
| `m` | Action menu for the selection |
| `!` | Emergency mode (minimal collection) |
| `p` | Pause / resume updates |
| `+` / `-` | Refresh faster / slower |

**General**

| Key | Action |
| --- | --- |
| `:` | Command mode |
| `Esc` | Cancel; clear the selection so the view stays put; close; back |
| `q` | Close view; quit from the root |
| `Ctrl+c`, `F10` | Quit |
| `F1` | Help |
| `Ctrl+z` | Suspend rtop to the shell |

Command mode accepts `:help`, `:q`, `:view <name>`, `:sort <key> [asc|desc]`,
`:filter <expr>`, `:nofilter`, `:signal <name|number>`, `:tree`, `:pause`,
`:emergency`, `:interval <factor>`, `:back` and `:forward`.

Tables start with nothing selected, so the view stays where it is while rows
re-sort. The first motion key selects the top visible row; `Esc` clears the
selection again.

### Filter expressions

`F` (or `:filter`) takes an expression evaluated per row:

```text
chrome                      name or command line contains "chrome"
user:root  state:D          attribute contains / equals
cpu>10  rss>1GiB  age>1h    numeric comparisons with units
name:nginx AND rss>200MiB   explicit AND (juxtaposition is AND too)
nginx OR postgres           OR binds weaker than AND
!kworker  -kworker          negation
```

Numeric keys: `cpu`, `rss` (`mem`), `virt`, `swap`, `threads`, `io`, `net`,
`gpu`, `age`, `nice`, `temp`, `pid`. Operators: `>`, `>=`, `<`, `<=`, `=`.

### Mouse

| Gesture | Action |
| --- | --- |
| Click a tab | Switch view |
| Click a row | Select it |
| Double click a row | Inspect it |
| Right click | Action menu |
| Ctrl+click / Shift+click | Toggle / range selection |
| Click a column header | Sort by that column |
| Wheel | Scroll |
| Click outside a dialog | Close it |
| Drag a border between panes | Resize the panes on both sides |
| Double click a border | Restore the view's own proportions |

Resized panes keep their proportions when the terminal is resized. Apart
from resizing, mouse input produces the same commands as the keyboard. Start with
`--no-mouse` to leave the mouse to the terminal.

## Slurm jobs and GPU clusters

When rtop runs inside a Slurm job (found from its own cgroup,
`…/job_<id>/step_<name>/`), it lists the job's nodes and starts one
`rtop --agent` on each other node as an overlapping step:

```
srun --jobid=<job> --overlap --nodes=1 --ntasks=1 --nodelist=<node> --gres=gpu:<n> <rtop> --agent
```

The agent streams that node's host, GPU (full NVML detail, NVLink) and
fabric telemetry as one JSON line per `--interval`; it ends when rtop closes
its stdin or exits, so each rtop session costs one job step per other node.
Remote GPUs join the GPU view as `<node> #<index> <name>`, and the Nodes view
(`c`) shows every node's Slurm state, CPU, load, memory, GPU utilisation and
power, and fabric traffic. The rtop binary must be reachable at the same path
on every node (a shared home or project directory).

- `--no-cluster` starts no agents.
- `--cluster-wrapper "WORDS"` runs the agent through a launcher, e.g.
  `--cluster-wrapper "apptainer exec --nv image.sif"` when rtop runs inside a
  container whose image holds its dependencies.

GPU telemetry needs access to `/dev/nvidia*`. Slurm with
`ConstrainDevices=yes` grants a step only the GPUs it requested, so start the
shell that runs rtop with all of the node's GPUs, for example
`srun --jobid=<job> --overlap -w <node> --gres=gpu:4 --pty bash`; rtop says
which device nodes it may not open otherwise. Fabric traffic comes from HPE
Slingshot (CXI) NIC counters (`/sys/class/net/hsn*/device/telemetry`), which
include the kernel-bypass RDMA traffic the IP counters miss.

## `rtop --capabilities`

`--capabilities` samples like `--stats` and prints, per resource (every entity
except processes and sockets), each measurement with its status (`available`,
`estimated`, or why there is no value, such as `permission_denied`,
`unsupported` or `not_collected`) and meaning. `unimplemented` lists kernel
interfaces present on the machine that rtop does not collect yet (FPGA, CXL,
devfreq, video, DMA, watchdogs and others), and `collectors` says how
each source fared. Use `--json` for JSON.

```sh
# Everything rtop was refused, by resource
rtop --capabilities --json | jq -r '.resources[] | .id as $id
  | .capabilities | to_entries[] | select(.value.status == "permission_denied")
  | "\($id) \(.key)"'
```

## `rtop --stats`

`--stats` takes two samples of every collector, separated by `--interval`, so
rates are measured, then prints the graph and exits.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--stats` | | Print the graph as YAML and exit |
| `--json` | | Emit JSON instead of YAML |
| `--interval` | `1s` | Rate measurement window (`500ms`, `2s`, `1m`) |
| `--timeout` | `10s` | Upper bound on collection time (agents on other Slurm nodes need a few seconds to start) |
| `--strict` | | Exit with status 2 if any collector did not deliver |
| `--demo`, `--sysroot DIR` | | Observe the demo machine or a captured tree |

A collector that does not answer in time is reported as timed out; the rest of
the document is still printed.

### Document structure

Top-level keys: `schema_version`, `generator`, `sample_window_ms`, `complete`,
`nodes`, `edges`, `events`, `collectors`.

- **Nodes** have `id` and `kind`; their attributes are flattened next to those
  (`pid`, `name`, `user`, ...). Measurements are under `metrics`.
- Ids never alias: a process is `process:<pid>:<start time>`, a container
  `container:<runtime>:local:<full 64-digit id>` (the runtime is `docker`,
  `podman`, `containerd` or `cri-o`), whichever collector saw it.
- A metric without a value is `null` under `metrics` and has its reason under
  `unavailable`. It is never replaced by zero.
- `stale` lists metrics whose collector is overdue; `estimated` lists
  heuristic values.
- **Edges** are a flat list with `kind`, `source`, `target`, `evidence` and
  `resolved`. They reference nodes by id, so the output is never recursive.
- **Units are in the metric names**: `_bytes`, `_per_second`, `_percent`,
  `_seconds`, `_ms`, `_celsius`, `_w`, `_mhz`.
- Ordering is deterministic and all strings are sanitised, so the output
  contains no terminal escape sequences.
- `collectors` reports `status`, `duration_ms` and sample counts per source,
  with `reason` and `detail` when one did not deliver. `complete` is `true`
  only when all of them did.

Excerpt from `rtop --stats --demo` (demo data, shortened):

```yaml
schema_version: 2
generator: "rtop 1.0.0"
sample_window_ms: 300
complete: false
nodes:
  - id: battery:BAT0
    kind: battery
    name: BAT0
    status: Discharging
    metrics:
      capacity_percent: 71.0
      current_a: null
      energy_now_wh: 37.596
    unavailable:
      current_a: unsupported
  - id: process:1420:53040
    kind: process
    cmdline: "/app/api-server --listen 0.0.0.0:8080 --db postgres://db:5432/appdb"
    name: api-server
    pid: 1420
    state: running
    user: demo
    metrics:
      cpu_usage_percent: 56.655
      rss_bytes: 402653184
      tcp_rx_bytes_per_second: 257639.179
      threads: 22
edges:
  - kind: communicates_with
    source: process:1420:53040
    target: process:1263:47231
    evidence: endpoint_matched
    resolved: true
    protocol: tcp
    metrics:
      sockets: 1
      tx_bytes_per_second: 24118.264
collectors:
  cpu:
    status: available
    duration_ms: 0.6
    samples: 2
  monitor:
    status: unavailable
    reason: not_measurable
    detail: "not observing the live system"
```

`complete` is `false` here because the demo machine has no rtop process to
measure, so the self-monitoring collector reports itself unavailable.

### Examples

These use jq syntax. They work unchanged with `rtop --stats --json | jq` and
with the jq-wrapper `yq` reading YAML; the Go `yq` uses a different expression
language.

```sh
# Host CPU usage
rtop --stats | yq '.nodes[] | select(.kind == "host") | .metrics.cpu_usage_percent'

# Three largest processes by resident memory
rtop --stats | yq -r '[.nodes[] | select(.kind == "process")]
  | sort_by(.metrics.rss_bytes) | reverse | .[:3][]
  | "\(.pid) \(.name) \(.metrics.rss_bytes)"'

# Who sends TCP traffic to whom
rtop --stats | yq -r '.edges[]
  | select(.kind == "communicates_with" and .protocol == "tcp")
  | "\(.source) -> \(.target) \(.metrics.tx_bytes_per_second)"'

# Everything rtop could not measure, with the reason
rtop --stats | yq -r '.nodes[] | select(.unavailable) | .id as $id
  | .unavailable | to_entries[] | "\($id) \(.key): \(.value)"'

# Collectors that did not deliver
rtop --stats | yq -r '.collectors | to_entries[]
  | select(.value.status != "available") | "\(.key): \(.value.status)"'

# Fail a script when the snapshot is incomplete
rtop --stats --strict > snapshot.yaml || echo "incomplete snapshot"
```

## What is collected

| Area | Source | Notes |
| --- | --- | --- |
| Host | procfs | Identity, uptime, load |
| CPU | `/proc/stat`, sysfs topology, cpufreq | Sparse numbering, offline CPUs, SMT and hybrid P/E core types are read, not assumed |
| Memory | `/proc/meminfo`, `/proc/vmstat` | Swap-in/out, major faults and direct reclaim rates alongside occupancy |
| Pressure | `/proc/pressure/*` | PSI averages plus stall share over the last sample interval |
| Processes | `/proc/PID/stat`, `status`, `io` | Identified by PID and start time; `io` is read only while a view needs it |
| Block devices | `/proc/diskstats` | Throughput, IOPS, block-layer latency, queue depth |
| Filesystems | mountinfo, `statvfs` | Remote mounts queried with a deadline |
| Disk health | NVMe SMART / Health log, ATA SMART (read-only ioctls, once a minute) | Verdict from the drive's own state, wear, spare, temperature, media errors, reallocated/pending sectors, power-on hours |
| Network | `/proc/net/dev`, `/proc/net/snmp`, Slingshot CXI telemetry | Interface rates, errors, drops; TCP and UDP protocol counters; fabric traffic including RDMA |
| Sockets | netlink `sock_diag`, `/proc/PID/fd` | Owners, Unix peers, `tcp_info` byte counters, RTT, retransmits |
| Containers, services | cgroup v2 | CPU, throttling, memory, working-set estimate, PIDs, I/O |
| RDMA | `/sys/class/infiniband` (stable sysfs ABI) | Devices, port state, link layer and rate, traffic and packet rates (a saturated 32-bit counter reads as not measurable), link error totals, PCI function and RoCE interface |
| PCI | `/sys/bus/pci/devices` | Every function: class, vendor, driver, NUMA node, IOMMU group, link speed and lanes against their maximum, AER errors, bridge topology |
| Docker | Engine API over its Unix socket | Names, images, health, restarts, mounts; the engine, its images, every volume and its networks (every 10 s) |
| Sensors and power | hwmon, thermal zones, RAPL, power supplies | Temperatures, fans, package power, battery energy and health |
| GPU, NPU, accelerators | DRM and accel sysfs (`i915` GT, `xe` tile/GT), PCI sysfs, DRM/accel fdinfo, i915 PMU, RAPL, NVML, `/proc/driver/nvidia` | Utilisation, memory, thermals, power and limits, clocks and throttle reasons, PCIe/NVLink links, ECC and row remapping, identity; per-process engine time (NVIDIA: SM utilisation) and memory |
| Security | `/dev/kmsg`, conntrack statistics | LSM denials, OOM kills, firewall log matches, hardware error reports (machine checks, AER, EDAC) and the hardware they name, conntrack drops |
| Firewall | nftables over `NETLINK_NETFILTER` (read-only dump) | Per-rule packet and byte totals and rates for rules that have a `counter`; rules without one are `N/A`, never zero; needs `CAP_NET_ADMIN` |
| rtop itself | procfs | Its own CPU, memory, threads and nice value |

NVML is loaded at runtime from `libnvidia-ml.so.1` (the loader's search path,
then the usual driver locations: `/usr/lib64`, `/usr/lib/<arch>-linux-gnu`,
`/usr/local/nvidia/lib64`, Apptainer's `/.singularity.d/libs`, WSL); rtop has
no build-time dependency on NVIDIA software. NVML queries are tiered by cost:
identity and limits once, configuration and error counters every 30 samples,
live values every sample, and the per-GPU process list (milliseconds on a busy
GPU) only while the GPU view or a process inspection shows it. When NVML cannot
be used (library missing, driver mismatch, no access to `/dev/nvidia*`, e.g.
in a Slurm step without `--gres=gpu`), NVIDIA GPUs are still listed from
`/proc/driver/nvidia` and the GPU view says why telemetry is missing; NVML is
retried every 30 samples.

In the GPU view (`7`) the panel under the GPU table details the accelerator
under the cursor and scrolls with `J`/`K` or the wheel, so every metric the
device reports can be reached; click a GPU or move with `j`/`k`. `Enter` opens the same detail with
every metric and relationship. Process environment variables
are never read, because they routinely hold credentials.

## Permissions and privileges

rtop runs as an ordinary user and never asks for more.

| Data | Needs | Without it |
| --- | --- | --- |
| I/O rates of other users' processes | Access to their `/proc/PID/io` | `N/A (perm)` |
| Socket owners and descriptors of other users' processes | Access to their `/proc/PID/fd` | Sockets are listed without an owner |
| Kernel-log security events | `CAP_SYSLOG` when `kernel.dmesg_restrict=1` | Kernel log source unavailable; other sources continue |
| Disk health | Read access to `/dev/nvme*` and `/dev/sd*` (usually root) | Health shows `unknown`; the collector reports permission denied |
| Per-rule firewall counters | `CAP_NET_ADMIN` to dump the nftables ruleset | The firewall source reports permission denied |
| Docker names, images, volumes | Read access to the Docker socket (`/var/run/docker.sock`, or a `unix://` socket named by `DOCKER_HOST`; any other `DOCKER_HOST` is refused, never replaced by the local socket) | Containers still appear, from cgroups alone, and the Docker collector says why |
| Signalling a process | The usual kernel permission to signal it | "permission denied" is reported |
| Managing containers | `--manage-containers`, and write access to the Docker socket (which, for a rootful daemon, is root-equivalent; rtop's own switch is a policy, not a security boundary) | The action is refused with the daemon's reason |

rtop asks the kernel for a better nice value for its event loop and action
thread, and runs expensive collectors at a lower priority. If the request is
refused, it carries on. It never invokes `sudo`, never requests real-time
scheduling, never changes permissions on the Docker socket, and never
reconfigures audit, logging or the firewall.

## Architecture

```text
collectors ──patches──▶ runtime ──▶ SystemGraph ──▶ app state ──▶ TUI
 (one thread each)     (deadlines)   (one owner)    (reducer)     └▶ --stats export
```

| Crate | Responsibility |
| --- | --- |
| `rtop-core` | The telemetry graph, metric availability, identities, counters, history, units |
| `rtop-linux` | Kernel access: procfs/sysfs parsers, netlink `sock_diag`, pidfd, an in-memory filesystem for tests |
| `rtop-collectors` | One collector per area, the metric registry, on-demand process inspection, the demo machine |
| `rtop-runtime` | Worker threads, deadline scheduling, backoff, blocked-collector containment, emergency mode, one-shot snapshots |
| `rtop-actions` | pidfd-verified signalling and exit observation |
| `rtop-app` | UI state as a pure reducer: key bindings, filters, sorting, projections, insights |
| `rtop-tui` | Rendering, adaptive layouts, mouse hit map, non-blocking terminal writer |
| `rtop-export` | The YAML/JSON document |
| `rtop` | The binary: CLI and the interactive event loop |

Design rules:

- Only the graph owner applies patches. A collector can retract only what it
  asserted itself, and an older patch can never overwrite a newer one.
- All kernel access goes through one interface, so every collector runs
  unchanged against the live system, a captured tree, or the demo machine.
- The help screen and the key resolver read the same bindings table.
- Queues, buffers and the graph itself are bounded.

## Testing and quality gates

```sh
make check       # formatting, clippy and rustdoc with warnings as errors, privacy check
make test        # test/unit and test/e2e
make test/unit   # unit, property and UI snapshot tests
make test/e2e    # CLI and PTY end-to-end tests
make test/leak   # release build: live heap stays flat over thousands of UI cycles
make check/audit # RustSec advisory scan of Cargo.lock
make test/performance  # release-build performance, scale and kill-latency budgets
make test/soak   # drive the UI for SOAK_SECONDS; memory and CPU must stay flat
make test/fuzz   # libFuzzer campaign over parsers and decoders (nightly + cargo-fuzz)
make shots       # render every view from the demo machine into target/shots/
```

- **Property tests** cover the parsers, counters, graph reconciliation, filter
  expressions and formatting.
- **PTY end-to-end tests** drive the real binary through a pseudo-terminal:
  navigation, search and filter, inspection, terminate with confirmation,
  cancelled termination, force kill, suspend and resume, resize, and terminal
  restoration. They signal only child processes that the test itself started.
- **Contract tests** check the `--stats` document, that every metric a
  collector emits is in the registry, and that first-pass rates are pending
  rather than zero.
- **`make check/privacy`** fails if a tracked file contains the kernel
  release, host name, machine id or login of the machine running the check.
  Fixtures and screenshots come from the demo machine only.
- **Render tests** draw every view, dialog and the inspector at sizes from
  1×1 to 300×100 (and arbitrary sizes), check that every clickable region is
  a real row, and that hostile process names cannot inject escape sequences.
- **Differential tests** compare `rtop --stats` on the live machine with
  `free`, `nproc`, `df`, `ss` and `ps`.
- **Performance tests** hold the budgets: re-sorting 10,000 processes under
  20 ms, key handling under 5 ms, rendering under 30 ms, a 1,000-process scan
  under 50 ms, a graph of 100,000 processes and 200,000 sockets, and SIGKILL
  from keypress to observed exit under 150 ms while every CPU is saturated.
- **Fuzz targets** (`fuzz/`) cover the procfs and process parsers, the
  netlink decoders, filter expressions and the export emitters.
- **Fault-injection tests** run collectors against hung remote filesystems,
  permission errors, processes vanishing mid-scan, PID reuse and counter
  resets.
- **`make check/audit`** needs `cargo-audit`; CI runs it on every push.


`make test/docker` runs the tests that need the local Docker daemon. Each
creates uniquely named resources from an image already present
(`RTOP_TEST_IMAGE`, default `alpine:3.24`; nothing is pulled) and removes
them however it ends; nothing else is touched. They check that rtop
observes a container, reads its stdout and stderr, and pauses, unpauses,
stops, starts, kills and removes it; removes a volume only once no
container uses it; brings a Compose project up and down, by the
controller and through the interface; opens a shell in a container; and,
behind a proxy that answers control requests as a denying authorization
plugin does, reports the denial while still observing the container. They
pass against a rootless daemon, where container processes live in another
PID namespace, so their connections are checked only where rtop can see
the daemon's processes.

## Releases

rtop follows semantic versioning with one version shared by all crates.

```sh
make release/patch   # x.y.Z
make release/minor   # x.Y.0
make release/major   # X.0.0
make package/dist    # dist/rtop-<version>-<arch>-linux.tar.gz and its .sha256
```

A release target runs `make check test`, bumps the version with
`bump2version` (`.bumpversion.cfg`), dates the changelog's Unreleased
section, and creates the `chore: release vX.Y.Z` commit and the `vX.Y.Z` tag
locally. Nothing is pushed automatically.

Pushing the tag starts `.github/workflows/release.yml`. It verifies that the
tag matches the workspace version and that `CHANGELOG.md` has a section for
it, runs every check, the full test suite and the RustSec advisory scan, and
only when all of them pass builds x86_64 and aarch64 binaries (glibc and fully
static musl), smoke-tests them, packages the musl builds as amd64 and arm64
Debian packages (`scripts/deb.sh`, checked by `scripts/test-deb.sh`) and
publishes a GitHub release with the tarballs, the `.deb` packages,
`SHA256SUMS` and the changelog section as release notes. Every push and pull
request to `main` runs the same checks in `.github/workflows/ci.yml`, plus a
build with the minimum supported Rust version and a Debian package that is
built, checked and installed.

## Limitations

- **Linux only**, and containers and services need **cgroup v2**. On a
  cgroup v1 system that collector reports itself unavailable.
- **Per-process network rates are TCP only.** They come from the kernel's
  `tcp_info` counters. UDP and Unix-socket bandwidth per process would need
  eBPF, which rtop does not use; those values are shown as unavailable instead
  of being guessed from interface totals.
- **TCP peers are matched only within the observed network namespace.** A
  connection whose other end is elsewhere appears as a remote endpoint. A
  container's connections in its own namespace are listed with the
  processes that hold them, and connections between two containers are
  matched by their endpoints; a container's connection to a process in
  rtop's own namespace is not matched yet.
- **Firewall counters come from existing instrumentation only.** rtop reads
  nftables rules and their `counter` expressions but never adds counters or
  enables tracing; rules without a counter show `N/A`. Reading the ruleset
  needs `CAP_NET_ADMIN`. Legacy iptables counters are not read.
- **Docker health, restarts and init process are re-read every 10 seconds**,
  and at once when the container's init process changes; at most eight
  inspections run per sample, so on a host with many new containers some
  show their health a few samples later (the collector says how many are
  deferred). An init process the kernel does not place in the container's
  cgroup is not trusted.
- **Exclusive Docker volume usage is reported as not measurable.** rtop shows
  the capacity of the backing filesystem and does not present it as the
  volume's own usage.
- **Docker is the only container runtime with metadata.** Podman, containerd
  and CRI-O containers are recognised from their cgroups and get resource
  accounting, but no names or images from a daemon.
- **Static (musl) release binaries cannot load NVML**, which is a shared
  library; use the glibc build for NVIDIA GPU telemetry.
- **The NVML path is exercised in the test suite only through the demo
  machine's simulated NVIDIA GPU**; the real driver binding is checked by
  hand on NVIDIA hardware (GH200). The AMD path is exercised through the
  demo machine's DRM data; the Intel `i915` and NPU paths through simulated
  machines and by hand on a Meteor Lake laptop, without privilege, so the
  PMU and RAPL readings have not been checked on hardware.
- **Intel GPUs on the `xe` driver** are listed with identity and per-process
  memory, but no load or clocks.
- **Storage latency and utilisation are block-layer accounting**, not
  application-observed latency, and 100% utilisation does not mean saturation
  on devices that serve requests in parallel.
- **CPU frequency is what cpufreq reports**, not a measured effective
  frequency.
- **No history on disk, no alerting.** rtop shows the live state and short
  in-memory history of one machine, plus, inside a Slurm job, the host, GPU
  and fabric summary of the job's other nodes; processes, storage and sockets
  of other nodes are not shown.
- **Process actions are signals.** Changing priority or CPU affinity is not
  implemented.
- **The project is young.** The `--stats` document is versioned
  (`schema_version: 2`) and covered by semantic versioning, but expect new
  collectors and metrics in minor releases.

## License

Apache-2.0. See [LICENSE](LICENSE).

Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>

Swedish Embedded AB implements solutions for Linux observability and embedded
systems for its clients. If your team needs expertise in Linux performance and
diagnostics then you can procure our services by sending an email to
info@swedishembedded.com.
