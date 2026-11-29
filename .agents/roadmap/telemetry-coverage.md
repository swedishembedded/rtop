# Telemetry coverage

Scope: every resource and measurement rtop should discover and does not yet, in priority order.

Goal: discover every physical and virtual resource, collect every useful
measurement the kernel or an optional vendor library exposes, attribute it to
processes and workloads, and say why anything is missing, within the overhead
budget. Never wake devices, enable instrumentation or ask for privilege.

An item leaves this file in the commit that implements it. Proprietary
interfaces are verified against real documentation and, where possible,
hardware before they are implemented.

## P0: accelerators

Correctness of DRM/accel accounting:
- `drm-cycles-*` with `drm-total-cycles-*` (Xe) and `drm-maxfreq-*` / `drm-curfreq-*`.
- Clients of devices without `drm-pdev` (platform GPUs and NPUs).
- An unknown memory unit is taken as bytes.
- A client shared by several processes is attributed to whichever is scanned first.
- NVML devices get nothing from DRM fdinfo or sysfs, even what NVML lacks.

Discovery and identity:
- Platform, devfreq, remoteproc, FPGA (`fpga_manager`, `fpga_region`, `dfl`),
  DMA, uio, misc, CXL, video4linux and InfiniBand interfaces.
- One identity for a device seen through several (PCI address, platform path,
  UUID, major:minor, vendor handle); partitions, tiles, MIG, SR-IOV VFs, vGPUs
  as sub-resources. `gpu:` ids and `uses_gpu` stay in the export schema.
- NUMA node and IOMMU group as relationships; PCI class helps classify only.

Capability inspection:
- `rtop --capabilities [--json]`: per resource, each capability as available,
  not_collected, permission_denied, dependency_missing, driver_unsupported,
  disabled_by_kernel, unimplemented, unsupported, not_applicable or
  unknown_attribute.
- A provider interface (discover, capabilities, sample) under the collector,
  registered provider-specific metric descriptors with unit, semantics,
  source and cost.

Vendors:
- AMD: `gpu_metrics`, KFD, optional AMD SMI (loaded like NVML): engine and
  occupancy, clocks, hotspot and HBM temperature, throttling, XGMI, PCIe,
  ECC, retired pages, partitions, compute processes, firmware.
- Intel: `xe` driver (tile and GT sysfs, idle residency, PMU), optional Level
  Zero Sysman (memory bandwidth, fabric, RAS, resets, tiles).
- Intel NPU: firmware version, contexts, resets (driver ABI).
- AMD XDNA NPU (`amdxdna`): contexts, memory, clocks, power modes, busy time
  where the interface exists.
- NVIDIA: PCIe throughput, per-process memory/encoder/decoder use, JPEG/OFA,
  throttle durations, per-link NVLink traffic, errors and topology, MIG
  instances, vGPU, per-fan speed, retired pages, XID events, GPM; optional
  DCGM (SM, tensor, FP, DRAM activity).

PCIe topology and health (every PCI device, not only accelerators):
- AER correctable, non-fatal and fatal counts; bridge hierarchy; SR-IOV
  mapping; link below its maximum as an insight (a limitation, not a verdict).

## P1

CPU:
- PMU collector discovering `event_source` devices: cycles, instructions, IPC,
  branches, cache and TLB misses, stalls, FP and vector activity, uncore
  memory and inter-socket bandwidth, top-down; refused means permission_denied.
- Effective frequency (APERF/MPERF), governor, EPP, driver, limits, frequency
  and C-state residency, thermal throttle counts, cache and die topology,
  isolation, offline CPUs.

Memory:
- NUMA collector (per-node meminfo, numastat, vmstat, distance, CPUs, tiers,
  per-process and per-cgroup placement).
- Remaining meminfo and vmstat (reclaim, refaults, compaction, migration),
  buddyinfo, zoneinfo, slabinfo, KSM, huge pages, THP, zram, zswap.
- EDAC, resctrl occupancy and bandwidth, CXL and persistent memory.

Networking and fabrics:
- RDMA: `/sys/class/infiniband` port counters (data counters count 4-byte
  words), state, speed, errors, congestion; QP and resource inventory; owners.
- ethtool and devlink: per-queue traffic, PHY/CRC/FEC errors, pause frames,
  firmware, health, optics.
- softnet_stat, snmp6, TcpExt, sockstat, TCP_INFO detail, qdisc and XDP
  statistics; nl80211 radio telemetry; optional eBPF (off by default).

Power, thermal, reliability:
- Every powercap provider and sub-domain (DRAM, core, uncore, platform),
  limits, time windows and energy totals; use `max_energy_range_uj` across a
  wrap instead of dropping the sample.
- hwmon average power, energy, PWM, emergency and fault attributes; thermal
  trips and cooling devices; IIO, IPMI, Redfish, PMBus, UPS, USB-C.
- RAS view: machine checks, EDAC, AER, GPU resets, watchdog, PSU and fan
  failures, intrusion.

Processes and scheduler:
- schedstat, scheduling policy, migrations, voluntary and involuntary
  switches, taskstats delays, wait channel, stack, syscall, affinity,
  per-thread load and latency, per-process IPC and misses, locks, I/O priority,
  FD limit use.
- Interrupts and softirqs by CPU, IRQ affinity, scheduler domains.

Containers:
- Remaining cgroup v2 files (cpu.stat periods, weights, cpusets, memory
  events and protections, NUMA stat, swap and zswap, pids, per-device io.stat
  and limits, hugetlb, rdma, full PSI).
- Device attribution to cgroups from verified process relationships.

Slurm:
- Request the job's actual accelerator GRES (not `gpu` only), heterogeneous
  nodes; agents carry storage, memory hierarchy, fabric, sensors, RAS and
  on-demand processes; job energy; straggler insight. Application metrics only
  from an optional interface.

## P2

- Embedded: Mali (panfrost, panthor; their profiling stays off unless the user
  enables it), Adreno, VideoCore, Tegra and DLA, Vivante, PowerVR, Rockchip,
  QAIC, Hexagon, Hailo, Coral, MediaTek, NXP, TI.
- Datacenter AI: TPU, Trainium and Inferentia, Gaudi, Tenstorrent, others.
- FPGA (XRT) and non-AI accelerators (QAT, CCP, DSA, IAA, V4L2 M2M, ISP,
  SmartNIC, computational storage, remote processors).
- Storage: discard and flush, merges, queue settings, NVMe topology and logs,
  SCSI, eMMC and UFS health, MD, device mapper, LVM thin, dm-cache, Btrfs,
  ZFS, NFS, SMB, Ceph, Lustre, BeeGFS, GPFS, FUSE.
- Runtimes and VMs: Podman, containerd, CRI-O, Kubernetes, Apptainer, Incus,
  systemd over D-Bus, libvirt/QMP, Firecracker, Xen.
- Historical recording and replay; application telemetry.

## Acceptance

Fixture tests and failure injection for every collector, differential checks
against the reference tool, measured zero distinct from missing, counter wrap
and reset, per-device timeout isolation, no duplicate devices, remote equals
local, unprivileged and restricted-container runs, static musl, hotplug and
reset, bounded memory and overhead, unchanged YAML/JSON compatibility.

Hardware checked so far: Intel `i915` iGPU and `intel_vpu` NPU (Meteor Lake,
unprivileged), NVIDIA GH200 (NVML). Unchecked: i915 PMU and RAPL with
privilege, AMD, Intel `xe`, discrete Intel, ARM and other accelerators.
