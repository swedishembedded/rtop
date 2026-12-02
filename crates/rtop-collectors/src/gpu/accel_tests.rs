// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Integrated GPUs, NPUs and other accelerators, on an invented machine laid
//! out like the kernel's sysfs, perf event sources and DRM fdinfo.

use super::*;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rtop_core::{Node, SystemGraph, Timestamp};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::perf::{PmuCounter, PmuSource};
use rtop_linux::{KernelError, MemoryKernelFs};

const IGPU: &str = "0000:00:02.0";
const NPU: &str = "0000:00:0b.0";
const CARD: &str = "/sys/class/drm/card1";

fn pci_device(
    fs: &MemoryKernelFs,
    class_dir: &str,
    pci: &str,
    device: &str,
    class: &str,
    driver: &str,
) {
    for base in [format!("/sys/bus/pci/devices/{pci}"), class_dir.to_owned()] {
        if base.is_empty() {
            continue;
        }
        fs.file(&format!("{base}/vendor"), "0x8086\n");
        fs.file(&format!("{base}/device"), format!("{device}\n"));
        fs.file(&format!("{base}/class"), format!("{class}\n"));
        fs.file(&format!("{base}/revision"), "0x08\n");
        fs.file(&format!("{base}/power_state"), "D0\n");
        fs.file(&format!("{base}/power/runtime_status"), "active\n");
        if !driver.is_empty() {
            fs.link(
                &format!("{base}/driver"),
                &format!("../../../bus/pci/drivers/{driver}"),
            );
        }
    }
}

/// Counters that advance between the two samples of [`run`].
fn counters(fs: &MemoryKernelFs, second: bool) {
    let step = u64::from(second);
    // gt0 idles 750 ms of the second, gt1 all of it.
    fs.file(
        &format!("{CARD}/gt/gt0/rc6_residency_ms"),
        format!("{}\n", 5_000 + 750 * step),
    );
    fs.file(
        &format!("{CARD}/gt/gt1/rc6_residency_ms"),
        format!("{}\n", 9_000 + 1_000 * step),
    );
    fs.file(
        "/sys/class/accel/accel0/device/npu_busy_time_us",
        format!("{}\n", 1_000_000 + 400_000 * step),
    );
    fs.file(
        "/sys/class/powercap/intel-rapl:0/energy_uj",
        format!("{}\n", 1_000_000 + 12_000_000 * step),
    );
    // Two render clients (one fd duplicated) and one video client.
    let client = |pid: u32, fd: u32, id: u32, render: u64, video: u64, mem: u64| {
        fs.link(&format!("/proc/{pid}/fd/{fd}"), "/dev/dri/renderD128");
        fs.file(
            &format!("/proc/{pid}/fdinfo/{fd}"),
            format!(
                "drm-driver:\ti915\ndrm-pdev:\t{IGPU}\ndrm-client-id:\t{id}\n\
                 drm-total-system0:\t{} KiB\ndrm-resident-system0:\t{mem} KiB\n\
                 drm-shared-system0:\t64 KiB\ndrm-engine-render:\t{} ns\n\
                 drm-engine-video:\t{} ns\ndrm-engine-capacity-video:\t2\n",
                2 * mem,
                render * step,
                video * step
            ),
        );
    };
    client(7, 3, 1, 100_000_000, 0, 1024);
    client(7, 4, 1, 100_000_000, 0, 1024);
    client(8, 3, 2, 200_000_000, 600_000_000, 2048);
    fs.link("/proc/8/fd/9", "/dev/accel/accel0");
    fs.file(
        "/proc/8/fdinfo/9",
        format!("drm-driver:\tintel_vpu\ndrm-pdev:\t{NPU}\ndrm-client-id:\t3\ndrm-total-memory:\t4 MiB\ndrm-shared-memory:\t0\n"),
    );
}

fn machine() -> Arc<MemoryKernelFs> {
    let fs = MemoryKernelFs::new();
    for pid in [7, 8] {
        fs.file(
            &format!("/proc/{pid}/stat"),
            format!("{pid} (app) S 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 500 0 0\n"),
        );
    }
    fs.file("/proc/meminfo", "MemTotal:       32000000 kB\n");
    fs.file("/proc/sys/kernel/osrelease", "6.99.0-demo\n");
    fs.file(
        "/usr/share/misc/pci.ids",
        "1234  Other\n\t7d55  Not this one\n8086  Intel Corporation\n\t7d1d  Meteor Lake NPU\n\t7d55  Meteor Lake-P [Intel Arc Graphics]\n",
    );

    fs.link(&format!("{CARD}/device"), &format!("../../../{IGPU}"));
    pci_device(
        &fs,
        &format!("{CARD}/device"),
        IGPU,
        "0x7d55",
        "0x030000",
        "i915",
    );
    for (f, v) in [
        ("gt_act_freq_mhz", 900),
        ("gt_max_freq_mhz", 2250),
        ("gt_min_freq_mhz", 100),
        ("gt_cur_freq_mhz", 950),
        ("gt_boost_freq_mhz", 2200),
    ] {
        fs.file(&format!("{CARD}/{f}"), format!("{v}\n"));
    }
    for gt in ["gt0", "gt1"] {
        let base = format!("{CARD}/gt/{gt}");
        for (f, v) in [
            ("rps_act_freq_mhz", 900),
            ("rps_cur_freq_mhz", 950),
            ("rps_max_freq_mhz", 2250),
            ("rps_RP0_freq_mhz", 2250),
            ("punit_req_freq_mhz", 925),
            ("rc6_enable", 1),
        ] {
            fs.file(&format!("{base}/{f}"), format!("{v}\n"));
        }
        for (reason, on) in [
            ("status", gt == "gt0"),
            ("pl1", gt == "gt0"),
            ("thermal", false),
        ] {
            fs.file(
                &format!("{base}/throttle_reason_{reason}"),
                format!("{}\n", u8::from(on)),
            );
        }
    }
    for (engine, class, capabilities) in [("rcs0", 0, ""), ("vcs0", 2, "hevc sfc"), ("vcs1", 2, "")]
    {
        let base = format!("{CARD}/engine/{engine}");
        fs.file(&format!("{base}/class"), format!("{class}\n"));
        fs.file(&format!("{base}/capabilities"), format!("{capabilities}\n"));
    }

    let accel = "/sys/class/accel/accel0";
    fs.link(&format!("{accel}/device"), &format!("../../../{NPU}"));
    pci_device(
        &fs,
        &format!("{accel}/device"),
        NPU,
        "0x7d1d",
        "0x120000",
        "intel_vpu",
    );
    for (f, v) in [
        ("npu_current_frequency_mhz", "700"),
        ("npu_max_frequency_mhz", "1400"),
        ("npu_memory_utilization", "1048576"),
        ("sched_mode", "HW"),
    ] {
        fs.file(&format!("{accel}/device/{f}"), format!("{v}\n"));
    }
    // An accelerator nothing drives.
    pci_device(&fs, "", "0000:05:00.0", "0x1234", "0x120000", "");

    fs.file("/sys/class/hwmon/hwmon0/name", "coretemp\n");
    fs.file("/sys/class/hwmon/hwmon0/temp1_label", "Package id 0\n");
    fs.file("/sys/class/hwmon/hwmon0/temp1_input", "61000\n");
    fs.file("/sys/class/hwmon/hwmon0/temp1_crit", "110000\n");
    fs.file("/sys/class/powercap/intel-rapl:0/name", "package-0\n");
    fs.file("/sys/class/powercap/intel-rapl:0:1/name", "uncore\n");
    fs.fail(
        "/sys/class/powercap/intel-rapl:0:1/energy_uj",
        KernelError::PermissionDenied,
    );

    let pmu = "/sys/bus/event_source/devices/i915";
    fs.file(&format!("{pmu}/type"), "34\n");
    fs.file(&format!("{pmu}/cpumask"), "0\n");
    for (event, config) in [
        ("rcs0-busy", 0x0),
        ("rcs0-wait", 0x1),
        ("rcs0-sema", 0x2),
        ("interrupts", 0x10_0002),
        ("actual-frequency-gt0", 0x10_0000),
    ] {
        fs.file(
            &format!("{pmu}/events/{event}"),
            format!("config=0x{config:x}\n"),
        );
    }
    counters(&fs, false);
    Arc::new(fs)
}

/// Every counter advances by a value derived from its config per read, one
/// second apart.
#[derive(Debug)]
struct FakePmu;

#[derive(Debug)]
struct FakeCounter {
    step: u64,
    value: u64,
}

impl PmuSource for FakePmu {
    fn open(&self, kind: u32, config: u64, cpu: u32) -> Result<Box<dyn PmuCounter>, KernelError> {
        assert_eq!((kind, cpu), (34, 0));
        let step = match config {
            0x0 => 250_000_000,
            0x10_0002 => 5_000,
            0x10_0000 => 1_100,
            _ => 10_000_000,
        };
        Ok(Box::new(FakeCounter { step, value: 0 }))
    }
}

impl PmuCounter for FakeCounter {
    fn read(&mut self) -> Result<u64, KernelError> {
        self.value += self.step;
        Ok(self.value)
    }
}

/// Two samples one second apart.
fn run(fs: Arc<MemoryKernelFs>, clients: bool, tune: impl FnOnce(&mut Env)) -> SystemGraph {
    let subs = Arc::new(crate::Subscriptions::default());
    subs.gpu_clients.store(clients, Ordering::Relaxed);
    let mut env = Env::simulated(fs.clone(), subs);
    tune(&mut env);
    let mut c = GpuCollector::new(env);
    let mut g = SystemGraph::default();
    for i in 1..=2 {
        counters(&fs, i == 2);
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(i * 1000),
                sequence: i,
            })
            .unwrap();
        g.apply(s.patch);
    }
    g
}

fn node<'g>(g: &'g SystemGraph, pci: &str) -> &'g Node {
    g.node(&gpu_id(pci))
        .unwrap_or_else(|| panic!("no device {pci}"))
}

fn value(n: &Node, key: &str) -> f64 {
    n.f64(key)
        .unwrap_or_else(|| panic!("{key}: {:?}", n.metric(key)))
}

fn na(n: &Node, key: &str) -> Unavailable {
    match n.metric(key) {
        Some(Metric::Unavailable(u)) => *u,
        other => panic!("{key}: {other:?}"),
    }
}

#[test]
fn an_integrated_intel_gpu_reports_identity_load_clocks_limits_and_package() {
    let g = run(machine(), false, |_| {});
    let n = node(&g, IGPU);
    assert_eq!(n.text("name"), Some("Intel Arc Graphics"));
    assert_eq!(n.text("class"), Some("gpu"));
    assert_eq!(n.text("driver"), Some("i915"));
    assert_eq!(n.text("driver_version"), Some("kernel 6.99.0-demo"));
    assert_eq!(n.text("pci_device_id"), Some("8086:7d55"));
    assert_eq!(n.text("engines"), Some("rcs0 vcs0 vcs1"));
    assert_eq!(n.text("engine_capabilities"), Some("vcs0: hevc sfc"));
    assert_eq!(n.text("power_state"), Some("D0"));
    // Load is the time a GT was not in its idle state; the busiest GT leads.
    assert_eq!(value(n, "gt0_awake_percent"), 25.0);
    assert_eq!(value(n, "gt1_awake_percent"), 0.0);
    assert_eq!(value(n, "gpu_usage_percent"), 25.0);
    assert!(matches!(
        n.metric("gpu_usage_percent"),
        Some(Metric::Estimated(_))
    ));
    assert_eq!(value(n, "frequency_mhz"), 900.0);
    assert_eq!(value(n, "frequency_requested_mhz"), 950.0);
    assert_eq!(value(n, "frequency_max_mhz"), 2250.0);
    assert_eq!(value(n, "frequency_min_mhz"), 100.0);
    assert_eq!(value(n, "gt0_punit_frequency_mhz"), 925.0);
    assert_eq!(value(n, "gt1_rp0_frequency_mhz"), 2250.0);
    assert_eq!(n.text("clock_event_reasons"), Some("gt0_pl1"));
    assert_eq!(value(n, "shared_memory_total_bytes"), 32_000_000.0 * 1024.0);
    assert_eq!(value(n, "package_temperature_celsius"), 61.0);
    assert_eq!(value(n, "package_temperature_max_celsius"), 110.0);
    assert_eq!(value(n, "package_power_w"), 12.0);
    // The GPU's own energy counter is root-only: said so, never zero.
    assert_eq!(na(n, "power_w"), Unavailable::PermissionDenied);
    // Engine load needs the client scan, which only some views request.
    assert_eq!(na(n, "render_usage_percent"), Unavailable::NotCollected);
}

#[test]
fn engine_load_and_memory_add_up_over_the_clients_of_a_device() {
    let g = run(machine(), true, |_| {});
    let n = node(&g, IGPU);
    // 100 ms + 200 ms of a second; the duplicated descriptor counts once.
    assert_eq!(value(n, "render_usage_percent"), 30.0);
    // Two video engines: 600 ms is 30 % of their capacity.
    assert_eq!(value(n, "video_usage_percent"), 30.0);
    assert_eq!(value(n, "client_memory_resident_bytes"), 3072.0 * 1024.0);
    assert_eq!(value(n, "client_memory_total_bytes"), 6144.0 * 1024.0);
    assert_eq!(value(n, "client_memory_shared_bytes"), 128.0 * 1024.0);
    assert_eq!(value(n, "client_processes"), 2.0);
    let edge = |pid: u32, pci: &str| {
        g.edges_of(EdgeKind::UsesGpu)
            .find(|e| {
                e.key.target == gpu_id(pci) && e.key.source.key().starts_with(&format!("{pid}:"))
            })
            .unwrap_or_else(|| panic!("pid {pid} on {pci}"))
    };
    let of = |pid, key: &str| edge(pid, IGPU).metric(key).and_then(Metric::as_f64);
    assert_eq!(of(8, "gpu_usage_percent"), Some(30.0));
    assert_eq!(of(8, "render_usage_percent"), Some(20.0));
    assert_eq!(of(8, "gpu_memory_bytes"), Some(2048.0 * 1024.0));
    // The NPU driver accounts memory but no engine time per client.
    let npu = edge(8, NPU);
    assert_eq!(
        npu.metric("gpu_usage_percent"),
        Some(&Metric::Unavailable(Unavailable::NotMeasurable))
    );
    assert_eq!(
        npu.metric("gpu_memory_bytes").and_then(Metric::as_f64),
        Some(4.0 * 1024.0 * 1024.0)
    );
}

#[test]
fn totals_are_estimates_when_some_processes_cannot_be_inspected() {
    let fs = machine();
    fs.file(
        "/proc/9/stat",
        "9 (other) S 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n",
    );
    fs.fail("/proc/9/fd", KernelError::PermissionDenied);
    let g = run(fs, true, |_| {});
    let n = node(&g, IGPU);
    assert!(matches!(
        n.metric("render_usage_percent"),
        Some(Metric::Estimated(_))
    ));
    assert_eq!(
        n.text("client_scope"),
        Some("only processes this user may inspect")
    );
}

#[test]
fn an_npu_reports_load_clock_memory_and_package() {
    let g = run(machine(), true, |_| {});
    let n = node(&g, NPU);
    assert_eq!(n.text("name"), Some("Meteor Lake NPU"));
    assert_eq!(n.text("class"), Some("npu"));
    assert_eq!(n.text("driver"), Some("intel_vpu"));
    assert_eq!(n.text("scheduler_mode"), Some("HW"));
    assert_eq!(value(n, "gpu_usage_percent"), 40.0);
    assert_eq!(value(n, "busy_time_seconds"), 1.4);
    assert_eq!(value(n, "frequency_mhz"), 700.0);
    assert_eq!(value(n, "frequency_max_mhz"), 1400.0);
    assert_eq!(value(n, "memory_used_bytes"), 1048576.0);
    assert_eq!(value(n, "package_temperature_celsius"), 61.0);
    assert_eq!(na(n, "power_w"), Unavailable::Unsupported);
    assert_eq!(value(n, "client_processes"), 1.0);
}

#[test]
fn an_accelerator_without_a_driver_is_still_listed() {
    let g = run(machine(), false, |_| {});
    let n = node(&g, "0000:05:00.0");
    assert_eq!(n.text("class"), Some("accelerator"));
    assert_eq!(n.text("driver"), Some("none"));
    assert_eq!(n.text("name"), Some("Intel accelerator 0x1234"));
    assert_eq!(na(n, "gpu_usage_percent"), Unavailable::Unsupported);
    assert_eq!(g.nodes_of(EntityKind::Gpu).count(), 3, "each device once");
}

#[test]
fn devices_seen_only_on_the_pci_bus_are_classed_by_their_pci_class() {
    let fs = machine();
    // An Intel display device whose DRM card is not there, and an NVIDIA
    // one without NVML: GPUs, with usage not measurable and unsupported.
    pci_device(&fs, "", "0000:06:00.0", "0x56a0", "0x030000", "i915");
    pci_device(&fs, "", "0000:08:00.0", "0x2330", "0x030200", "nvidia");
    fs.file("/sys/bus/pci/devices/0000:08:00.0/vendor", "0x10de\n");
    // Other measurements do not stand in for the usage.
    fs.file(
        "/sys/bus/pci/devices/0000:08:00.0/aer_dev_fatal",
        "TOTAL_ERR_FATAL 0\n",
    );
    // A connector is not a card, whatever it links to.
    fs.link("/sys/class/drm/card0-DP-1/device", "../../../0000:07:00.0");
    pci_device(&fs, "", "0000:07:00.0", "0x1234", "0x038000", "");
    fs.file("/sys/bus/pci/devices/0000:07:00.0/class", "0x058000\n");
    let g = run(fs, false, |e| e.pmu = Arc::new(FakePmu));
    let intel = node(&g, "0000:06:00.0");
    assert_eq!(intel.text("class"), Some("gpu"));
    assert_eq!(na(intel, "gpu_usage_percent"), Unavailable::NotMeasurable);
    assert_eq!(
        intel.metric("gt0_awake_percent"),
        None,
        "no GT without its card"
    );
    assert_eq!(
        intel.metric("interrupts_per_second"),
        None,
        "no PMU without its card"
    );
    assert_eq!(intel.text("card"), None);
    let nvidia = node(&g, "0000:08:00.0");
    assert_eq!(nvidia.text("class"), Some("gpu"));
    assert_eq!(na(nvidia, "gpu_usage_percent"), Unavailable::Unsupported);
    assert!(g.node(&gpu_id("0000:07:00.0")).is_none());
}

#[test]
fn an_integrated_gpu_without_its_card_gets_no_intel_counters() {
    let fs = machine();
    fs.remove(CARD);
    let g = run(fs, false, |e| e.pmu = Arc::new(FakePmu));
    let n = node(&g, IGPU);
    assert_eq!(n.text("class"), Some("gpu"));
    assert_eq!(n.metric("interrupts_per_second"), None);
    assert_eq!(n.text("pmu"), None);
}

#[test]
fn a_suspended_device_is_not_woken_for_its_link_state() {
    let fs = machine();
    let dev = "/sys/class/accel/accel0/device";
    fs.file(&format!("{dev}/power/runtime_status"), "suspended\n");
    fs.file(&format!("{dev}/current_link_speed"), "16.0 GT/s PCIe\n");
    let n_of = |g: &SystemGraph| node(g, NPU).text("pcie_link_speed").map(str::to_owned);
    assert_eq!(n_of(&run(fs.clone(), false, |_| {})), None);
    fs.file(&format!("{dev}/power/runtime_status"), "active\n");
    assert_eq!(
        n_of(&run(fs, false, |_| {})).as_deref(),
        Some("16.0 GT/s PCIe")
    );
}

#[test]
fn the_pmu_gives_engine_counters_when_permitted_and_says_so_when_not() {
    let g = run(machine(), false, |env| env.pmu = Arc::new(FakePmu));
    let n = node(&g, IGPU);
    assert_eq!(value(n, "rcs0_busy_percent"), 25.0);
    assert_eq!(value(n, "rcs0_wait_percent"), 1.0);
    assert_eq!(value(n, "rcs0_semaphore_percent"), 1.0);
    assert_eq!(value(n, "interrupts_per_second"), 5000.0);
    assert_eq!(value(n, "gt0_average_frequency_mhz"), 1100.0);

    #[derive(Debug)]
    struct Denied;
    impl PmuSource for Denied {
        fn open(&self, _: u32, _: u64, _: u32) -> Result<Box<dyn PmuCounter>, KernelError> {
            Err(KernelError::PermissionDenied)
        }
    }
    let g = run(machine(), false, |env| env.pmu = Arc::new(Denied));
    let n = node(&g, IGPU);
    assert_eq!(na(n, "rcs0_busy_percent"), Unavailable::PermissionDenied);
    assert!(n.text("pmu").unwrap().contains("perf_event_paranoid"));
}

#[test]
fn every_published_metric_is_registered() {
    let g = run(machine(), true, |env| env.pmu = Arc::new(FakePmu));
    for n in g.nodes_of(EntityKind::Gpu) {
        for key in n.metrics.keys() {
            assert!(
                crate::metrics::describe(key).is_some(),
                "unregistered {key}"
            );
        }
    }
}

/// A device without a PCI address (a platform GPU), driven by cycle
/// counters, and one client shared by two processes.
fn platform_machine(second: bool) -> Arc<MemoryKernelFs> {
    let fs = machine();
    let step = u64::from(second);
    fs.link("/sys/class/drm/renderD130/device", "../../../fb000000.gpu");
    fs.link("/sys/class/drm/card2/device", "../../../fb000000.gpu");
    for pid in [11, 12] {
        fs.file(
            &format!("/proc/{pid}/stat"),
            format!("{pid} (app) S 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 500 0 0\n"),
        );
        fs.link(&format!("/proc/{pid}/fd/3"), "/dev/dri/renderD130");
        fs.file(
            &format!("/proc/{pid}/fdinfo/3"),
            format!(
                "drm-driver:\txe\ndrm-client-id:\t90\ndrm-cycles-rcs:\t{}\ndrm-total-cycles-rcs:\t{}\n\
                 drm-cycles-fragment:\t{}\ndrm-maxfreq-fragment:\t800 MHz\n\
                 drm-resident-memory:\t8 KiB\ndrm-total-memory:\t3 parsecs\n",
                1_000 + 300 * step,
                5_000 + 1_000 * step,
                200_000_000 * step,
            ),
        );
    }
    fs
}

#[test]
fn cycle_counters_platform_devices_and_shared_clients_are_accounted() {
    let subs = Arc::new(crate::Subscriptions::default());
    subs.gpu_clients.store(true, Ordering::Relaxed);
    let fs = platform_machine(false);
    let mut c = GpuCollector::new(Env::simulated(fs.clone(), subs));
    let mut g = SystemGraph::default();
    for i in 1..=2 {
        // The same tree, with the counters advanced for the second sample.
        for pid in [11, 12] {
            let path = format!("/proc/{pid}/fdinfo/3");
            let next = platform_machine(i == 2);
            fs.file(&path, next.read_string(&path, 4096).unwrap());
        }
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(i * 1000),
                sequence: i,
            })
            .unwrap();
        g.apply(s.patch);
    }
    let n = node(&g, "fb000000.gpu");
    // Share of the GPU's own cycles, and of the cycles at its top frequency.
    assert_eq!(value(n, "render_usage_percent"), 30.0);
    assert_eq!(value(n, "fragment_usage_percent"), 25.0);
    assert_eq!(value(n, "client_memory_resident_bytes"), 8192.0);
    // An unknown unit is not bytes.
    assert!(n.metric("client_memory_total_bytes").is_none());
    assert_eq!(value(n, "client_processes"), 2.0);
    let edge = |pid: u32| {
        g.edges_of(EdgeKind::UsesGpu)
            .find(|e| e.key.source.key().starts_with(&format!("{pid}:")))
            .unwrap()
    };
    // The lowest PID holding a shared client owns its figures.
    assert_eq!(
        edge(11)
            .metric("gpu_usage_percent")
            .and_then(Metric::as_f64),
        Some(30.0)
    );
    assert_eq!(
        edge(12).metric("gpu_usage_percent"),
        Some(&Metric::Unavailable(Unavailable::NotMeasurable))
    );
}

#[test]
fn pcie_errors_and_iommu_group_are_reported() {
    let fs = machine();
    let dev = format!("{CARD}/device");
    for (file, total) in [("correctable", 7), ("nonfatal", 2), ("fatal", 0)] {
        let kind = if file == "correctable" {
            "COR".to_owned()
        } else {
            file.to_uppercase()
        };
        fs.file(
            &format!("{dev}/aer_dev_{file}"),
            format!("RxErr 1\nTOTAL_ERR_{kind} {total}\n"),
        );
    }
    fs.link(
        &format!("{dev}/iommu_group"),
        "../../../kernel/iommu_groups/3",
    );
    let g = run(fs, false, |_| {});
    let n = node(&g, IGPU);
    assert_eq!(value(n, "pcie_correctable_errors_total"), 7.0);
    assert_eq!(value(n, "pcie_nonfatal_errors_total"), 2.0);
    assert_eq!(value(n, "pcie_fatal_errors_total"), 0.0);
    assert_eq!(n.text("iommu_group"), Some("3"));
}
