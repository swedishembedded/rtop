// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's kernel files that never change, written once.

use super::*;

/// Host name, kernel, operating system, users and the CPU model.
pub(super) fn identity(fs: &MemoryKernelFs, cpus: u32) {
    fs.file("/proc/sys/kernel/hostname", "demo-host\n");
    fs.file("/proc/sys/kernel/osrelease", "6.12.0-demo\n");
    fs.file(
        "/proc/sys/kernel/random/boot_id",
        "00000000-0000-4000-8000-000000000000\n",
    );
    fs.file(
        "/etc/os-release",
        "NAME=\"Demo Linux\"\nPRETTY_NAME=\"Demo Linux 26.04\"\n",
    );
    fs.file("/etc/passwd", "root:x:0:0:root:/root:/bin/bash\nwww-data:x:33:33:www-data:/var/www:/usr/sbin/nologin\ndbuser:x:999:999::/home/dbuser:/bin/sh\ndemo:x:1000:1000:Demo User:/home/demo:/bin/zsh\n");
    fs.file(
        "/proc/cpuinfo",
        format!("processor\t: 0\nmodel name\t: Demo Hybrid CPU {cpus}-Core @ 4.8GHz\n"),
    );
    fs.link("/proc/self/ns/net", "net:[4026531840]");
}

/// CPU topology: the first half P-cores, the rest E-cores; no SMT.
pub(super) fn topology(fs: &MemoryKernelFs, cpus: u32) {
    fs.file(
        "/sys/devices/cpu_core/cpus",
        format!("0-{}\n", cpus / 2 - 1),
    );
    fs.file(
        "/sys/devices/cpu_atom/cpus",
        format!("{}-{}\n", cpus / 2, cpus - 1),
    );
    for c in 0..cpus {
        let base = format!("/sys/devices/system/cpu/cpu{c}");
        fs.file(&format!("{base}/topology/physical_package_id"), "0\n");
        fs.file(&format!("{base}/topology/core_id"), format!("{c}\n"));
    }
}

/// Block devices, mounts and filesystem usage.
pub(super) fn storage(fs: &MemoryKernelFs) {
    for (name, parent, size_gib) in [
        ("nvme0n1", None, 954u64),
        ("nvme0n1p1", Some("nvme0n1"), 1),
        ("nvme0n1p2", Some("nvme0n1"), 953),
        ("sda", None, 3726),
        ("sda1", Some("sda"), 3726),
    ] {
        let base = format!("/sys/class/block/{name}");
        fs.file(
            &format!("{base}/size"),
            format!("{}\n", size_gib * GIB / 512),
        );
        match parent {
            Some(p) => {
                fs.file(&format!("{base}/partition"), "1\n");
                fs.link(
                    &base,
                    &format!("../../devices/pci0000:00/0000:00:06.0/block/{p}/{name}"),
                );
            }
            None => {
                fs.file(
                    &format!("/sys/block/{name}/queue/rotational"),
                    if name == "sda" { "1\n" } else { "0\n" },
                );
                fs.file(
                    &format!("/sys/block/{name}/device/model"),
                    if name == "sda" {
                        "Demo HDD 4TB\n"
                    } else {
                        "Demo NVMe SSD 1TB\n"
                    },
                );
            }
        }
    }
    fs.dir("/sys/class/nvme/nvme0/nvme0n1");
    fs.file("/sys/class/nvme/nvme0/firmware_rev", "DEMO1.20\n");
    fs.file("/sys/block/sda/device/vendor", "ATA     \n");
    fs.link(
        "/sys/dev/block/259:2",
        "../../devices/pci0000:00/0000:00:06.0/nvme/nvme0/nvme0n1/nvme0n1p2",
    );
    fs.link(
        "/sys/dev/block/259:1",
        "../../devices/pci0000:00/0000:00:06.0/nvme/nvme0/nvme0n1/nvme0n1p1",
    );
    fs.link(
        "/sys/dev/block/8:1",
        "../../devices/pci0000:00/0000:00:17.0/ata1/block/sda/sda1",
    );
    fs.file(
        "/proc/self/mountinfo",
        "22 1 259:2 / / rw,relatime - ext4 /dev/nvme0n1p2 rw\n\
         23 22 0:21 / /proc rw - proc proc rw\n\
         24 22 0:25 / /run rw,nosuid - tmpfs tmpfs rw,size=3200000k\n\
         25 22 259:1 / /boot/efi rw - vfat /dev/nvme0n1p1 rw\n\
         26 22 8:1 / /mnt/archive rw,noatime - ext4 /dev/sda1 rw\n\
         27 22 0:42 / /srv/backup rw - nfs4 nas.example:/backup rw\n\
         28 22 0:26 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n",
    );
    fs.set_usage(
        "/",
        Ok(FsUsage {
            total_bytes: 937 * GIB,
            free_bytes: 172 * GIB,
            available_bytes: 125 * GIB,
            total_inodes: 61_000_000,
            free_inodes: 52_000_000,
        }),
    );
    fs.set_usage(
        "/run",
        Ok(FsUsage {
            total_bytes: 3 * GIB,
            free_bytes: 3 * GIB - 4 * MIB,
            available_bytes: 3 * GIB - 4 * MIB,
            total_inodes: 800_000,
            free_inodes: 799_000,
        }),
    );
    fs.set_usage(
        "/boot/efi",
        Ok(FsUsage {
            total_bytes: 511 * MIB,
            free_bytes: 440 * MIB,
            available_bytes: 440 * MIB,
            total_inodes: 0,
            free_inodes: 0,
        }),
    );
    fs.set_usage(
        "/mnt/archive",
        Ok(FsUsage {
            total_bytes: 3667 * GIB,
            free_bytes: 1210 * GIB,
            available_bytes: 1024 * GIB,
            total_inodes: 240_000_000,
            free_inodes: 238_000_000,
        }),
    );
    fs.set_usage("/srv/backup", Err(KernelError::Os(rtop_linux::sys::EIO)));
}

/// Interfaces, fabric NICs with hardware telemetry and protocol counters.
pub(super) fn network(fs: &MemoryKernelFs) {
    for (name, physical, speed, wireless) in [
        ("lo", false, -1, false),
        ("wlan0", true, 1200, true),
        ("eth0", true, 1000, false),
        ("docker0", false, -1, false),
        ("hsn0", true, 200_000, false),
        ("hsn1", true, 200_000, false),
    ] {
        let base = format!("/sys/class/net/{name}");
        fs.file(
            &format!("{base}/operstate"),
            if name == "eth0" { "down\n" } else { "up\n" },
        );
        fs.file(&format!("{base}/speed"), format!("{speed}\n"));
        fs.file(
            &format!("{base}/mtu"),
            if name == "lo" { "65536\n" } else { "1500\n" },
        );
        if physical {
            fs.link(&format!("{base}/device"), "../../../0000:00:14.3");
        }
        if wireless {
            fs.dir(&format!("{base}/wireless"));
        }
    }
    // HPE Slingshot (CXI) NICs with hardware telemetry.
    for (name, pci) in [("hsn0", "0002:01:00.0"), ("hsn1", "0003:01:00.0")] {
        let dev = format!("/sys/class/net/{name}/device");
        fs.link(&dev, &format!("../../../{pci}"));
        fs.file(&format!("{dev}/port/link"), "up\n");
        fs.file(&format!("{dev}/port/speed"), "BS_200G\n");
        fs.file(&format!("/sys/class/net/{name}/mtu"), "9000\n");
    }
    fs.file("/proc/net/snmp", "Tcp: RtoAlgorithm RtoMin RtoMax MaxConn ActiveOpens PassiveOpens AttemptFails EstabResets CurrEstab InSegs OutSegs RetransSegs InErrs OutRsts\nTcp: 1 200 120000 -1 1500 900 12 30 11 900000 880000 140 0 60\nUdp: InDatagrams NoPorts InErrors OutDatagrams RcvbufErrors SndbufErrors\nUdp: 40000 12 0 39000 0 0\n");
}

/// Cgroup controllers, sensors, power, accelerators and kernel events.
pub(super) fn platform(fs: &MemoryKernelFs) {
    // cgroups.
    fs.file(
        "/sys/fs/cgroup/cgroup.controllers",
        "cpuset cpu io memory hugetlb pids rdma misc\n",
    );
    // Sensors.
    fs.file("/sys/class/hwmon/hwmon0/name", "coretemp\n");
    fs.file("/sys/class/hwmon/hwmon0/temp1_label", "Package id 0\n");
    fs.file("/sys/class/hwmon/hwmon0/temp1_crit", "100000\n");
    fs.file("/sys/class/hwmon/hwmon0/temp1_max", "90000\n");
    for c in 0..4 {
        fs.file(
            &format!("/sys/class/hwmon/hwmon0/temp{}_label", c + 2),
            format!("Core {}\n", c * 4),
        );
    }
    fs.file("/sys/class/hwmon/hwmon1/name", "nvme\n");
    fs.file("/sys/class/hwmon/hwmon1/temp1_label", "Composite\n");
    fs.file("/sys/class/hwmon/hwmon2/name", "demo_ec\n");
    fs.file("/sys/class/hwmon/hwmon2/fan1_label", "CPU Fan\n");
    fs.file("/sys/class/thermal/thermal_zone0/type", "acpitz\n");
    fs.file("/sys/class/powercap/intel-rapl:0/name", "package-0\n");
    fs.file(
        "/sys/class/powercap/intel-rapl:0/max_energy_range_uj",
        "262143328850\n",
    );
    fs.file("/sys/class/power_supply/BAT0/type", "Battery\n");
    fs.file("/sys/class/power_supply/BAT0/manufacturer", "DemoCell\n");
    fs.file("/sys/class/power_supply/BAT0/model_name", "DC-5X\n");
    fs.file("/sys/class/power_supply/BAT0/technology", "Li-poly\n");
    fs.file("/sys/class/power_supply/BAT0/energy_full", "52800000\n");
    fs.file(
        "/sys/class/power_supply/BAT0/energy_full_design",
        "57000000\n",
    );
    fs.file("/sys/class/power_supply/BAT0/cycle_count", "212\n");
    fs.file("/sys/class/power_supply/AC/type", "Mains\n");
    fs.file("/sys/class/power_supply/AC/online", "0\n");
    accel::write_static(fs);
    fs.file(
        "/dev/kmsg",
        "4,1001,8200000,-;audit: type=1400 apparmor=\"DENIED\" operation=\"open\" profile=\"browser\" name=\"/proc/3000/mountinfo\" pid=3000 comm=\"browser\"\n\
         4,1002,9100000,-;[UFW BLOCK] IN=wlan0 OUT= MAC=00:00:00:00:00:00 SRC=198.51.100.99 DST=192.0.2.15 PROTO=TCP SPT=40404 DPT=23\n\
         3,1003,9600000,-;Out of memory: Killed process 4100 (test-runner) total-vm:9000000kB\n\
         4,1004,9900000,-;[UFW BLOCK] IN=wlan0 OUT= MAC=00:00:00:00:00:00 SRC=198.51.100.99 DST=192.0.2.15 PROTO=TCP SPT=40405 DPT=3389\n\
         4,1005,10200000,-;pcieport 0000:00:01.0: AER: Corrected error received: 0000:01:00.0\n",
    );
    fs.file("/proc/sys/net/netfilter/nf_conntrack_max", "262144\n");
}

/// (path below /sys/devices, class, vendor, driver, link speed and width:
/// now and most).
type Function = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<(&'static str, &'static str, &'static str, &'static str)>,
);

/// The PCI functions of the demo machine: its bridges, the accelerators the
/// other demo files describe, and the NVMe drive; the discrete AMD GPU is in
/// a slot that gives it 8 of its 16 lanes.
pub(super) fn pci(fs: &MemoryKernelFs) {
    let functions: [Function; 10] = [
        ("pci0000:00/0000:00:00.0", "0x060000", "0x8086", "", None),
        (
            "pci0000:00/0000:00:01.0",
            "0x060400",
            "0x8086",
            "pcieport",
            Some(("16.0", "16.0", "16", "16")),
        ),
        (
            "pci0000:00/0000:00:01.0/0000:01:00.0",
            "0x030200",
            "0x10de",
            "nvidia",
            Some(("16.0", "16.0", "16", "16")),
        ),
        (
            "pci0000:00/0000:00:02.0",
            "0x030000",
            "0x8086",
            "i915",
            Some(("Unknown", "Unknown", "0", "255")),
        ),
        (
            "pci0000:00/0000:00:06.0",
            "0x060400",
            "0x8086",
            "pcieport",
            Some(("16.0", "16.0", "4", "4")),
        ),
        (
            "pci0000:00/0000:00:06.0/0000:04:00.0",
            "0x010802",
            "0x144d",
            "nvme",
            Some(("16.0", "16.0", "4", "4")),
        ),
        (
            "pci0000:00/0000:00:0b.0",
            "0x120000",
            "0x8086",
            "intel_vpu",
            None,
        ),
        (
            "pci0000:00/0000:00:1c.0",
            "0x060400",
            "0x8086",
            "pcieport",
            Some(("16.0", "16.0", "8", "8")),
        ),
        (
            "pci0000:00/0000:00:1c.0/0000:03:00.0",
            "0x030000",
            "0x1002",
            "amdgpu",
            Some(("16.0", "16.0", "8", "16")),
        ),
        (
            "pci0000:00/0000:00:1c.0/0000:05:00.0",
            "0x020700",
            "0x15b3",
            "mlx5_core",
            Some(("16.0", "16.0", "8", "8")),
        ),
    ];
    for (path, class, vendor, driver, link) in functions {
        let address = path.rsplit('/').next().unwrap_or_default();
        let dir = format!("/sys/bus/pci/devices/{address}");
        fs.link(&dir, &format!("../../../devices/{path}"));
        fs.file(&format!("{dir}/class"), format!("{class}\n"));
        fs.file(&format!("{dir}/vendor"), format!("{vendor}\n"));
        fs.file(&format!("{dir}/numa_node"), "0\n");
        if !driver.is_empty() {
            fs.link(
                &format!("{dir}/driver"),
                &format!("../../../bus/pci/drivers/{driver}"),
            );
        }
        if let Some((speed, max_speed, width, max_width)) = link {
            let gts = |v: &str| {
                if v == "Unknown" {
                    "Unknown".to_owned()
                } else {
                    format!("{v} GT/s PCIe")
                }
            };
            fs.file(
                &format!("{dir}/current_link_speed"),
                format!("{}\n", gts(speed)),
            );
            fs.file(
                &format!("{dir}/max_link_speed"),
                format!("{}\n", gts(max_speed)),
            );
            fs.file(&format!("{dir}/current_link_width"), format!("{width}\n"));
            fs.file(&format!("{dir}/max_link_width"), format!("{max_width}\n"));
        }
    }
    fs.file(
        "/sys/bus/pci/devices/0000:01:00.0/aer_dev_correctable",
        "RxErr 2\nTOTAL_ERR_COR 2\n",
    );
}

/// Two memory controllers with two modules each; one module has corrected
/// errors, as a module about to fail does.
pub(super) fn edac(fs: &MemoryKernelFs) {
    for mc in 0..2 {
        let dir = format!("/sys/devices/system/edac/mc/mc{mc}");
        fs.file(&format!("{dir}/mc_name"), format!("Demo SoC MC#{mc}\n"));
        fs.file(&format!("{dir}/size_mb"), "16384\n");
        fs.file(&format!("{dir}/ue_count"), "0\n");
        fs.file(
            &format!("{dir}/ce_count"),
            if mc == 1 { "3\n" } else { "0\n" },
        );
        for d in 0..2 {
            let dimm = format!("{dir}/dimm{d}");
            let ce = if mc == 1 && d == 0 { "3" } else { "0" };
            files(
                fs,
                &dimm,
                &[
                    ("dimm_label", format!("MC#{mc}_DIMM#{d}")),
                    ("dimm_location", format!("channel {d} slot 0 ")),
                    ("dimm_mem_type", "DDR5".to_owned()),
                    ("dimm_edac_mode", "SECDED".to_owned()),
                    ("size", "8192".to_owned()),
                    ("dimm_ce_count", ce.to_owned()),
                    ("dimm_ue_count", "0".to_owned()),
                ],
            );
        }
    }
}

/// An InfiniBand adapter with one active HDR port that has seen a few
/// symbol errors; its traffic counters advance with simulated time.
pub(super) fn rdma(fs: &MemoryKernelFs) {
    let dev = "/sys/class/infiniband/mlx5_0";
    fs.link(&format!("{dev}/device"), "../../../0000:05:00.0");
    files(
        fs,
        dev,
        &[
            ("node_type", "1: CA"),
            ("fw_ver", "20.39.1002"),
            ("hca_type", "MT4123"),
            ("board_id", "DEMO_0000000001"),
        ],
    );
    let port = format!("{dev}/ports/1");
    files(
        fs,
        &port,
        &[
            ("state", "4: ACTIVE"),
            ("phys_state", "5: LinkUp"),
            ("link_layer", "InfiniBand"),
            ("rate", "200 Gb/sec (4X HDR)"),
            ("counters/symbol_error", "4"),
            ("counters/port_rcv_errors", "0"),
            ("counters/port_xmit_discards", "0"),
            ("counters/link_downed", "0"),
            ("counters/link_error_recovery", "1"),
        ],
    );
}

/// Writes each `(file, value)` under `dir`, one value per line as sysfs has it.
fn files(fs: &MemoryKernelFs, dir: &str, entries: &[(&str, impl std::fmt::Display)]) {
    for (f, v) in entries {
        fs.file(&format!("{dir}/{f}"), format!("{v}\n"));
    }
}
