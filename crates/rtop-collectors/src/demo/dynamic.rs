// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's changing kernel files, rewritten after every step.

use super::*;

/// Uptime, load, CPU times and clock frequencies.
pub(super) fn system(fs: &MemoryKernelFs, s: &State) {
    let t = s.t;
    let uptime = 37_000.0 + t;
    fs.file(
        "/proc/uptime",
        format!("{uptime:.2} {:.2}\n", uptime * 12.0),
    );
    let load = 4.02 + 0.6 * s.wave(0.1, 0.0);
    fs.file(
        "/proc/loadavg",
        format!(
            "{load:.2} {:.2} {:.2} 7/{} 9{:04}\n",
            load * 0.9,
            load * 0.7,
            900 + s.procs.len(),
            (t as u64) % 10_000
        ),
    );

    let mut stat = String::new();
    let sum: [f64; 4] = s.cpu_ticks.iter().fold([0.0; 4], |a, c| {
        [a[0] + c[0], a[1] + c[1], a[2] + c[2], a[3] + c[3]]
    });
    let base = 1_000_000.0;
    let _ = writeln!(
        stat,
        "cpu  {:.0} 0 {:.0} {:.0} {:.0} 0 0 0 0 0",
        base + sum[0],
        base + sum[1],
        base * 4.0 + sum[2],
        1000.0 + sum[3]
    );
    for (c, tk) in s.cpu_ticks.iter().enumerate() {
        let _ = writeln!(
            stat,
            "cpu{c} {:.0} 0 {:.0} {:.0} {:.0} 0 0 0 0 0",
            60_000.0 + tk[0],
            60_000.0 + tk[1],
            250_000.0 + tk[2],
            60.0 + tk[3]
        );
    }
    let _ = writeln!(
        stat,
        "intr {:.0}\nctxt {:.0}\nbtime 1767225600\nprocesses {:.0}\nprocs_running 7\nprocs_blocked 1",
        9e7 + t * 41_000.0,
        2e8 + t * 98_000.0,
        400_000.0 + t * 35.0
    );
    fs.file("/proc/stat", stat);
    for c in 0..s.cpus {
        let khz = if c < s.cpus / 2 {
            3_900_000.0 + 800_000.0 * s.wave(0.3, c as f64)
        } else {
            2_600_000.0 + 400_000.0 * s.wave(0.3, c as f64)
        };
        fs.file(
            &format!("/sys/devices/system/cpu/cpu{c}/cpufreq/scaling_cur_freq"),
            format!("{khz:.0}\n"),
        );
    }
}

/// Memory, paging and pressure.
pub(super) fn memory(fs: &MemoryKernelFs, s: &State) {
    let t = s.t;
    let total = 31_744u64 * MIB;
    let avail = (16.3 * GIB as f64 + 0.2 * GIB as f64 * s.wave(0.05, 0.0)) as u64;
    let swap_total = 8 * GIB - 8 * MIB;
    let swap_free = 112 * MIB;
    fs.file(
        "/proc/meminfo",
        format!(
            "MemTotal: {} kB\nMemFree: {} kB\nMemAvailable: {} kB\nBuffers: {} kB\nCached: {} kB\nSwapTotal: {} kB\nSwapFree: {} kB\nZswap: {} kB\nDirty: {} kB\nAnonPages: {} kB\nShmem: {} kB\nSReclaimable: {} kB\nSUnreclaim: {} kB\n",
            total / 1024, 2 * GIB / 1024, avail / 1024, 420 * MIB / 1024, 11 * GIB / 1024, swap_total / 1024, swap_free / 1024, 1210 * MIB / 1024, 180 * MIB / 1024, 12 * GIB / 1024, 900 * MIB / 1024, 780 * MIB / 1024, 310 * MIB / 1024
        ),
    );
    fs.file("/proc/vmstat", format!("pgfault {:.0}\npgmajfault {:.0}\npswpin {:.0}\npswpout {:.0}\npgscan_direct {:.0}\noom_kill 1\n", 9e8 + t * 41_000.0, 22_000.0 + t * 3.0, 410_000.0 + t * 0.4, 2_100_000.0 + t * 0.2, 31_000.0));
    let psi = |avg: f64, total: f64| {
        format!(
            "some avg10={avg:.2} avg60={:.2} avg300={:.2} total={total:.0}\nfull avg10={:.2} avg60={:.2} avg300={:.2} total={:.0}\n",
            avg * 0.8,
            avg * 0.6,
            avg / 3.0,
            avg / 4.0,
            avg / 5.0,
            total / 3.0
        )
    };
    fs.file(
        "/proc/pressure/cpu",
        psi(18.0 + 4.0 * s.wave(0.2, 0.0), s.psi_total[0]),
    );
    fs.file(
        "/proc/pressure/memory",
        psi(0.4 + 0.3 * s.wave(0.15, 1.0).abs(), s.psi_total[1]),
    );
    fs.file(
        "/proc/pressure/io",
        psi(12.0 + 3.0 * s.wave(0.25, 2.0), s.psi_total[2]),
    );
}

/// Every process's files and its sockets.
pub(super) fn processes(fs: &MemoryKernelFs, s: &State) {
    // Processes.
    for p in &s.procs {
        let base = format!("/proc/{}", p.pid);
        let rss_pages = p.rss_mib * MIB / 4096;
        let (ut, st) = (p.ticks * 0.8, p.ticks * 0.2);
        let start = start_ticks(p.pid);
        fs.file(
            &format!("{base}/stat"),
            format!("{} ({}) {} {} {} {} 0 -1 4194560 {:.0} 0 {:.0} 0 {:.0} {:.0} 0 0 20 0 {} 0 {start} {} {rss_pages} 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 {} 0 0 0 0 0\n", p.pid, p.name, p.state, p.ppid, p.pid, p.pid, p.faults, p.faults / 500.0, ut, st, p.threads, p.rss_mib * MIB * 3 + 120 * MIB, p.pid % s.cpus),
        );
        fs.file(&format!("{base}/status"), format!("Name:\t{}\nUid:\t{u}\t{u}\t{u}\t{u}\nThreads:\t{}\nVmRSS:\t{} kB\nVmSwap:\t{} kB\nvoluntary_ctxt_switches:\t{:.0}\nnonvoluntary_ctxt_switches:\t{:.0}\n", p.name, p.threads, p.rss_mib * 1024, if p.pid == 3000 { 412 * 1024 } else { 0 }, p.ticks * 9.0 + 100.0, p.ticks + 10.0, u = p.user));
        fs.file(&format!("{base}/cmdline"), p.cmdline.replace(' ', "\0"));
        fs.file(&format!("{base}/cgroup"), format!("0::{}\n", p.cgroup));
        fs.file(&format!("{base}/io"), format!("rchar: {:.0}\nwchar: {:.0}\nsyscr: 1\nsyscw: 1\nread_bytes: {:.0}\nwrite_bytes: {:.0}\ncancelled_write_bytes: 0\n", p.read_bytes * 1.2, p.write_bytes * 1.1, p.read_bytes, p.write_bytes));
        fs.file(&format!("{base}/net/dev"), net_dev_text(s, p.pid));
        if s.t == 0.0 {
            write_process_detail(fs, p, start);
        }
    }
    for (i, d) in s.socks.iter().enumerate() {
        if s.procs.iter().any(|p| p.pid == d.owner) {
            fs.link(
                &format!("/proc/{}/fd/{}", d.owner, 10 + i),
                &format!("socket:[{}]", d.inode),
            );
        }
        // fork-inherited listener shared by both nginx workers
        if d.inode == 9002 {
            for w in [806, 807] {
                fs.link(&format!("/proc/{w}/fd/6"), "socket:[9002]");
            }
        }
    }
    fs.file("/proc/net/dev", net_dev_text(s, 0));
}

/// Disk I/O counters.
pub(super) fn disks(fs: &MemoryKernelFs, s: &State) {
    // Disks: sectors read/written etc.
    let d = &s.disk;
    let sec = |b: f64| b / 512.0;
    fs.file(
        "/proc/diskstats",
        format!(
            " 259 0 nvme0n1 {r:.0} 0 {sr:.0} {rms:.0} {w:.0} 0 {sw:.0} {wms:.0} 2 {io:.0} {wio:.0} 900 0 1800 30 1200 60\n 259 1 nvme0n1p1 300 0 2400 40 2 0 16 1 0 60 41 0 0 0 0 0 0\n 259 2 nvme0n1p2 {r:.0} 0 {sr:.0} {rms:.0} {w:.0} 0 {sw:.0} {wms:.0} 2 {io:.0} {wio:.0} 900 0 1800 30 0 0\n 8 0 sda {hr:.0} 0 {hsr:.0} {hms:.0} 40 0 320 90 1 {hio:.0} {hms:.0}\n 8 1 sda1 {hr:.0} 0 {hsr:.0} {hms:.0} 40 0 320 90 1 {hio:.0} {hms:.0}\n 7 0 loop0 12 0 24 1 0 0 0 0 0 4 1\n",
            r = 1e6 + d[2] * 1.0,
            sr = 4e7 + sec(d[1] * 3.0),
            rms = 2e5 + d[2] * 0.12,
            w = 2e6 + d[3],
            sw = 9e7 + sec(d[1]),
            wms = 4e5 + d[3] * 0.4,
            io = 3e6 + d[4] * 1.1,
            wio = 6e6 + d[4] * 2.0,
            hr = 5e4 + d[2] * 0.9,
            hsr = 1e7 + sec(d[0]),
            hms = 1e5 + d[2] * 7.5,
            hio = 2e5 + d[4] * 2.3
        ),
    );
}

/// Control group accounting and limits.
pub(super) fn cgroups(fs: &MemoryKernelFs, s: &State) {
    let t = s.t;
    // cgroups.
    let cgroups: Vec<(String, f64, u64, u64)> = vec![
        (
            "/system.slice".into(),
            s.cg_usage.iter().sum::<f64>(),
            1500 * MIB,
            0,
        ),
        (scope(DOCKER_PG), s.cg_usage[1], 512 * MIB, 6),
        (scope(DOCKER_REDIS), s.cg_usage[2], 128 * MIB, 1),
        (scope(DOCKER_API), s.cg_usage[0], 384 * MIB, 1),
        (
            "/system.slice/nginx.service".into(),
            s.cg_usage[0] * 0.12,
            30 * MIB,
            3,
        ),
        (
            "/system.slice/docker.service".into(),
            s.cg_usage[2] * 0.5,
            112 * MIB,
            1,
        ),
        (
            "/system.slice/containerd.service".into(),
            s.cg_usage[2] * 0.4,
            99 * MIB,
            4,
        ),
        ("/system.slice/ssh.service".into(), 1000.0, 9 * MIB, 1),
        ("/user.slice".into(), s.cg_usage[0] * 22.0, 6 * GIB, 0),
        (
            "/user.slice/user-1000.slice".into(),
            s.cg_usage[0] * 22.0,
            6 * GIB,
            0,
        ),
    ];
    for (path, usage, mem, procs) in &cgroups {
        let base = format!("/sys/fs/cgroup{path}");
        // A stopped container has no cgroup.
        if !s.docker.has_cgroup(path) {
            fs.remove(&base);
            continue;
        }
        fs.file(&format!("{base}/cpu.stat"), format!("usage_usec {usage:.0}\nuser_usec {:.0}\nsystem_usec {:.0}\nnr_periods 100\nnr_throttled {}\nthrottled_usec {:.0}\n", usage * 0.8, usage * 0.2, if path.contains(DOCKER_API) { (t * 8.0) as u64 } else { 0 }, if path.contains(DOCKER_API) { t * 41_000.0 } else { 0.0 }));
        fs.file(&format!("{base}/memory.current"), format!("{mem}\n"));
        fs.file(
            &format!("{base}/memory.stat"),
            format!(
                "anon {}\nfile {}\nkernel {}\nshmem 0\ninactive_file {}\n",
                mem * 7 / 10,
                mem * 2 / 10,
                mem / 10,
                mem / 4
            ),
        );
        fs.file(
            &format!("{base}/memory.peak"),
            format!("{}\n", mem + mem / 5),
        );
        fs.file(
            &format!("{base}/memory.max"),
            if path.contains(DOCKER_PG) {
                format!("{}\n", 2 * GIB)
            } else {
                "max\n".into()
            },
        );
        fs.file(
            &format!("{base}/cpu.max"),
            if path.contains(DOCKER_API) {
                "200000 100000\n".into()
            } else {
                "max 100000\n".to_string()
            },
        );
        fs.file(
            &format!("{base}/pids.current"),
            format!("{}\n", procs.max(&1)),
        );
        fs.file(
            &format!("{base}/io.stat"),
            format!(
                "259:0 rbytes={:.0} wbytes={:.0} rios=10 wios=10\n",
                usage * 3.0,
                usage * 1.5
            ),
        );
        fs.file(&format!("{base}/memory.pressure"), "some avg10=0.10 avg60=0.05 avg300=0.01 total=100\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n");
        let members: String = s
            .procs
            .iter()
            .filter(|p| p.cgroup == *path)
            .map(|p| format!("{}\n", p.pid))
            .collect();
        fs.file(&format!("{base}/cgroup.procs"), members);
    }
}

/// Temperatures, fans, package energy and the battery.
pub(super) fn sensors(fs: &MemoryKernelFs, s: &State) {
    let t = s.t;
    // Sensors.
    let pkg = 71_000.0 + 6_000.0 * s.wave(0.2, 0.0);
    fs.file("/sys/class/hwmon/hwmon0/temp1_input", format!("{pkg:.0}\n"));
    for c in 0..4 {
        fs.file(
            &format!("/sys/class/hwmon/hwmon0/temp{}_input", c + 2),
            format!("{:.0}\n", pkg - 3000.0 + 2500.0 * s.wave(0.4, c as f64)),
        );
    }
    fs.file(
        "/sys/class/hwmon/hwmon1/temp1_input",
        format!("{:.0}\n", 48_850.0 + 900.0 * s.wave(0.1, 1.0)),
    );
    fs.file(
        "/sys/class/hwmon/hwmon2/fan1_input",
        format!("{:.0}\n", 3_400.0 + 500.0 * s.wave(0.2, 0.5)),
    );
    fs.file(
        "/sys/class/thermal/thermal_zone0/temp",
        format!("{:.0}\n", 54_000.0 + 1_000.0 * s.wave(0.1, 0.0)),
    );
    fs.file(
        "/sys/class/powercap/intel-rapl:0/energy_uj",
        format!("{:.0}\n", 1e9 + s.rapl_uj),
    );
    let energy_now = 37_600_000.0 - t * 3_900.0;
    fs.file(
        "/sys/class/power_supply/BAT0/energy_now",
        format!("{energy_now:.0}\n"),
    );
    fs.file(
        "/sys/class/power_supply/BAT0/capacity",
        format!("{:.0}\n", 100.0 * energy_now / 52_800_000.0),
    );
    fs.file("/sys/class/power_supply/BAT0/status", "Discharging\n");
    fs.file(
        "/sys/class/power_supply/BAT0/power_now",
        format!("{:.0}\n", 14_100_000.0 + 1_500_000.0 * s.wave(0.3, 0.0)),
    );
    fs.file("/sys/class/power_supply/BAT0/voltage_now", "16420000\n");
}

/// Fabric links, accelerators and connection tracking.
pub(super) fn fabric(fs: &MemoryKernelFs, s: &State) {
    let t = s.t;
    for (i, name) in ["hsn0", "hsn1"].iter().enumerate() {
        let tele = format!("/sys/class/net/{name}/device/telemetry");
        for (d, f) in ["hni_sts_rx_ok_octets", "hni_sts_tx_ok_octets"]
            .iter()
            .enumerate()
        {
            fs.file(
                &format!("{tele}/{f}"),
                format!("{:.0}@{:.9}\n", s.fabric[i][d], 1.7e9 + t),
            );
        }
    }
    let browser_gpu = s.procs.iter().any(|p| p.pid == 3021);
    accel::write_dynamic(fs, t, s.gpu_ns, browser_gpu);
    let ct = 1_900 + (40.0 * s.wave(0.2, 0.0)) as i64;
    fs.file(
        "/proc/sys/net/netfilter/nf_conntrack_count",
        format!("{ct}\n"),
    );
    fs.file("/proc/net/stat/nf_conntrack", format!("entries clashres found new invalid ignore delete delete_list insert insert_failed drop early_drop\n{:08x} 0 0 0 {:08x} 0 0 0 0 0 {:08x} 0\n", ct, (t * 3.0) as u64, (t * 18.0) as u64));
}

/// The demo InfiniBand port's traffic: about 1.2 GB/s in, 0.8 GB/s out,
/// counted in units of four octets as the hardware does.
pub(super) fn rdma(fs: &MemoryKernelFs, t: f64) {
    let counters = "/sys/class/infiniband/mlx5_0/ports/1/counters";
    for (f, base, per_second) in [
        ("port_rcv_data", 4.0e9, 1.2e9 / 4.0),
        ("port_xmit_data", 3.0e9, 0.8e9 / 4.0),
        ("port_rcv_packets", 2.0e8, 300_000.0),
        ("port_xmit_packets", 1.5e8, 200_000.0),
    ] {
        fs.file(
            &format!("{counters}/{f}"),
            format!("{:.0}\n", base + per_second * t),
        );
    }
}
