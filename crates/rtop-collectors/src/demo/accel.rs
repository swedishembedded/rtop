// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's accelerators: an integrated Intel GPU and NPU, a
//! discrete AMD card, and an NVIDIA laptop GPU reported through NVML.

use std::sync::{Arc, Mutex};

use rtop_linux::{KernelError, MemoryKernelFs};

use super::{GIB, MIB, State};

const IGPU: &str = "0000:00:02.0";
const NPU: &str = "0000:00:0b.0";
const CARD0: &str = "/sys/class/drm/card0";
const ACCEL: &str = "/sys/class/accel/accel0/device";

fn pci_function(fs: &MemoryKernelFs, dir: &str, pci: &str, ids: [&str; 3], driver: &str) {
    fs.link(dir, &format!("../../../{pci}"));
    let [vendor, device, class] = ids;
    for (file, value) in [("vendor", vendor), ("device", device), ("class", class)] {
        fs.file(&format!("{dir}/{file}"), format!("{value}\n"));
    }
    fs.link(
        &format!("{dir}/driver"),
        &format!("../../../bus/pci/drivers/{driver}"),
    );
}

pub(super) fn write_static(fs: &MemoryKernelFs) {
    // A fabric adapter no collector reads yet.
    fs.dir("/sys/class/infiniband/demo_ib0");
    for (dir, pci, ids, driver, name) in [
        (
            format!("{CARD0}/device"),
            IGPU,
            ["0x8086", "0x7d55", "0x030000"],
            "i915",
            "Demo Integrated Graphics",
        ),
        (
            "/sys/class/drm/card1/device".to_owned(),
            "0000:03:00.0",
            ["0x1002", "0x73df", "0x030000"],
            "amdgpu",
            "Demo Radeon 6700M",
        ),
        (
            ACCEL.to_owned(),
            NPU,
            ["0x8086", "0x7d1d", "0x120000"],
            "intel_vpu",
            "Demo NPU",
        ),
    ] {
        pci_function(fs, &dir, pci, ids, driver);
        fs.file(&format!("{dir}/product_name"), format!("{name}\n"));
        fs.file(&format!("{dir}/power_state"), "D0\n");
        fs.file(&format!("{dir}/power/runtime_status"), "active\n");
    }
    for (file, value) in [
        ("gt_min_freq_mhz", 300),
        ("gt_max_freq_mhz", 2250),
        ("gt_boost_freq_mhz", 2250),
    ] {
        fs.file(&format!("{CARD0}/{file}"), format!("{value}\n"));
    }
    for (gt, max) in [("gt0", 2250), ("gt1", 1300)] {
        let dir = format!("{CARD0}/gt/{gt}");
        for (file, value) in [
            ("rps_min_freq_mhz", 300),
            ("rps_max_freq_mhz", max),
            ("rps_boost_freq_mhz", max),
            ("rps_RP0_freq_mhz", max),
            ("rps_RP1_freq_mhz", 800),
            ("rps_RPn_freq_mhz", 300),
            ("throttle_reason_status", 0),
            ("throttle_reason_pl1", 0),
            ("throttle_reason_thermal", 0),
        ] {
            fs.file(&format!("{dir}/{file}"), format!("{value}\n"));
        }
    }
    for (engine, class, capabilities) in [
        ("rcs0", 0, ""),
        ("bcs0", 1, ""),
        ("vcs0", 2, "hevc sfc"),
        ("vecs0", 3, "sfc"),
        ("ccs0", 4, ""),
    ] {
        let dir = format!("{CARD0}/engine/{engine}");
        fs.file(&format!("{dir}/class"), format!("{class}\n"));
        fs.file(&format!("{dir}/capabilities"), format!("{capabilities}\n"));
    }
    fs.file(&format!("{ACCEL}/npu_max_frequency_mhz"), "1400\n");
    fs.file(&format!("{ACCEL}/sched_mode"), "HW\n");
    fs.file(
        "/sys/class/drm/card1/device/mem_info_vram_total",
        format!("{}\n", 10 * GIB),
    );
    fs.file("/sys/class/powercap/intel-rapl:0:1/name", "uncore\n");
    // As on real machines, the GPU's energy counter is readable by root only.
    fs.fail(
        "/sys/class/powercap/intel-rapl:0:1/energy_uj",
        KernelError::PermissionDenied,
    );
}

/// The counters and readings at demo time `t`.
pub(super) fn write_dynamic(fs: &MemoryKernelFs, t: f64, gpu_ns: f64, browser_gpu: bool) {
    let wave = |f: f64, ph: f64| (t * f + ph).sin();
    // Busy counters are integrals of a load oscillating around its mean.
    let busy = |mean: f64, f: f64| mean * (t - 0.4 / f * (t * f).cos());
    let write = |path: String, value: f64| {
        fs.file(&path, format!("{value:.0}\n"));
    };
    let frequency = 900.0 + 300.0 * wave(0.3, 0.0);
    write(format!("{CARD0}/gt_act_freq_mhz"), frequency);
    write(format!("{CARD0}/gt_cur_freq_mhz"), frequency + 50.0);
    for (gt, load, f) in [("gt0", 0.22, 0.4), ("gt1", 0.07, 0.25)] {
        let dir = format!("{CARD0}/gt/{gt}");
        write(
            format!("{dir}/rc6_residency_ms"),
            1000.0 * (1000.0 + t - busy(load, f)),
        );
        for file in ["rps_act_freq_mhz", "rps_cur_freq_mhz", "punit_req_freq_mhz"] {
            write(format!("{dir}/{file}"), frequency);
        }
    }
    write(format!("{ACCEL}/npu_busy_time_us"), 1e6 * busy(0.31, 0.5));
    write(
        format!("{ACCEL}/npu_current_frequency_mhz"),
        1100.0 + 200.0 * wave(0.5, 0.0),
    );
    write(
        format!("{ACCEL}/npu_memory_utilization"),
        (412 * MIB) as f64,
    );

    let card1 = "/sys/class/drm/card1/device";
    for (file, value) in [
        ("gpu_busy_percent", 34.0 + 12.0 * wave(0.35, 0.0)),
        ("mem_busy_percent", 11.0 + 5.0 * wave(0.3, 1.0)),
        ("mem_info_vram_used", (3 * GIB + 200 * MIB) as f64),
        (
            "hwmon/hwmon5/temp1_input",
            58_000.0 + 2000.0 * wave(0.2, 0.0),
        ),
        (
            "hwmon/hwmon5/power1_average",
            31_000_000.0 + 6_000_000.0 * wave(0.3, 0.0),
        ),
    ] {
        write(format!("{card1}/{file}"), value);
    }
    if !browser_gpu {
        return;
    }
    // The browser's GPU process draws on the discrete card and the integrated
    // one; its renderer runs inference on the NPU.
    for (fd, node, info) in [
        (
            "3021/fd/40",
            "/dev/dri/renderD129",
            format!(
                "drm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t17\ndrm-engine-gfx:\t{gpu_ns:.0} ns\ndrm-memory-vram:\t{} KiB\n",
                1_536 * 1024
            ),
        ),
        (
            "3021/fd/41",
            "/dev/dri/renderD128",
            format!(
                "drm-driver:\ti915\ndrm-pdev:\t{IGPU}\ndrm-client-id:\t18\ndrm-engine-render:\t{:.0} ns\ndrm-engine-video:\t{:.0} ns\ndrm-total-system0:\t524288 KiB\ndrm-resident-system0:\t262144 KiB\n",
                1e9 * busy(0.14, 0.4),
                1e9 * busy(0.05, 0.25)
            ),
        ),
        (
            "3022/fd/12",
            "/dev/accel/accel0",
            format!(
                "drm-driver:\tintel_vpu\ndrm-pdev:\t{NPU}\ndrm-client-id:\t4\ndrm-total-memory:\t398 MiB\ndrm-resident-memory:\t398 MiB\n"
            ),
        ),
    ] {
        fs.link(&format!("/proc/{fd}"), node);
        fs.file(
            &format!("/proc/{}", fd.replace("/fd/", "/fdinfo/")),
            format!("pos:\t0\n{info}"),
        );
    }
}

/// NVIDIA driver of the demo machine: one discrete laptop GPU running the
/// API server's inference work.
#[derive(Debug)]
pub struct DemoNvidia {
    pub(super) state: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct DemoNvidiaSession {
    state: Arc<Mutex<State>>,
    system: Arc<rtop_linux::nvml::NvidiaSystem>,
    info: Arc<rtop_linux::nvml::NvidiaStatic>,
}

impl rtop_linux::nvml::NvidiaProvider for DemoNvidia {
    fn open(&self) -> Result<Box<dyn rtop_linux::nvml::NvidiaSession>, String> {
        use rtop_linux::nvml::{NvidiaStatic, NvidiaSystem};
        Ok(Box::new(DemoNvidiaSession {
            state: self.state.clone(),
            system: Arc::new(NvidiaSystem {
                driver_version: Some("999.10".into()),
                cuda_driver_version: Some("13.0".into()),
                nvml_version: Some("13.999.10".into()),
            }),
            info: Arc::new(NvidiaStatic {
                index: 0,
                name: "Demo RTX Laptop GPU".into(),
                pci: "0000:01:00.0".into(),
                uuid: Some("GPU-00000000-0000-4000-8000-00000000d3e0".into()),
                serial: Some("0000000000000".into()),
                vbios_version: Some("99.00.00.00.01".into()),
                board_part_number: Some("DEMO-0001".into()),
                architecture: Some("Ada"),
                compute_capability: Some("8.9".into()),
                cuda_cores: Some(4608),
                memory_bus_width_bits: Some(128),
                graphics_clock_max_mhz: Some(2370),
                sm_clock_max_mhz: Some(2370),
                memory_clock_max_mhz: Some(8001),
                video_clock_max_mhz: Some(1950),
                pcie_generation_max: Some(4),
                pcie_width_max: Some(8),
                temperature_shutdown_celsius: Some(101),
                temperature_slowdown_celsius: Some(98),
                temperature_max_operating_celsius: Some(87),
                memory_temperature_max_celsius: None,
                power_limit_min_w: Some(35.0),
                power_limit_max_w: Some(115.0),
                power_limit_default_w: Some(80.0),
                nvlink_links: Some(4),
                brand: Some("GeForce RTX"),
                numa_node: Some(0),
                gsp_firmware_version: Some("999.10".into()),
                inforom_version: Some("G000.0000.00.01".into()),
                board_id: Some(0x100),
                pci_device_id: Some("0x000010de".into()),
                pci_subsystem_id: Some("0x00000000".into()),
                graphics_clock_boost_mhz: Some(2370),
                c2c_links: Some(2),
                c2c_link_bandwidth_bytes_per_second: Some(40_000_000_000),
                display_mode: Some(false),
            }),
        }))
    }
}

impl rtop_linux::nvml::NvidiaSession for DemoNvidiaSession {
    fn sample(&mut self, processes: bool) -> Result<rtop_linux::nvml::NvidiaSample, String> {
        use rtop_linux::nvml::{
            NvidiaConfig, NvidiaDevice, NvidiaHealth, NvidiaProcess, NvidiaSample,
        };
        let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let t = s.t;
        let wave = |f: f64, ph: f64| (t * f + ph).sin();
        let busy = (62.0 + 20.0 * wave(0.4, 0.5)).round();
        let serving = s.procs.iter().any(|p| p.pid == 1420);
        Ok(NvidiaSample {
            problems: Vec::new(),
            system: self.system.clone(),
            devices: vec![NvidiaDevice {
                info: self.info.clone(),
                config: NvidiaConfig {
                    persistence_mode: Some(true),
                    compute_mode: Some("default"),
                    mig_mode: None,
                    ecc_mode: Some(false),
                    nvlink_links_active: Some(4),
                },
                health: NvidiaHealth {
                    pcie_replays_total: Some(3),
                    energy_mj_total: Some((4.2e9 + t * 68_000.0) as u64),
                    c2c_active: Some(true),
                    ..Default::default()
                },
                gpu_usage_percent: Some(busy),
                memory_busy_percent: Some((busy * 0.45).round()),
                vram_total_bytes: Some(8 * GIB),
                vram_used_bytes: Some(5 * GIB + 312 * MIB),
                vram_reserved_bytes: Some(284 * MIB),
                temperature_celsius: Some((71.0 + 4.0 * wave(0.2, 0.0)).round()),
                memory_temperature_celsius: None,
                power_w: Some(((68.0 + 9.0 * wave(0.4, 0.5)) * 100.0).round() / 100.0),
                power_limit_w: Some(80.0),
                fan_speed_percent: Some((48.0 + 6.0 * wave(0.1, 0.0)).round()),
                graphics_clock_mhz: Some(2040),
                sm_clock_mhz: Some(2040),
                memory_clock_mhz: Some(8001),
                video_clock_mhz: Some(1710),
                performance_state: Some(0),
                clock_event_reasons: Some(0x4),
                encoder_usage_percent: Some(0.0),
                decoder_usage_percent: Some(9.0),
                pcie_generation: Some(4),
                pcie_width: Some(8),
                nvlink_tx_kib_total: processes.then_some((t * 2.5e6) as u64),
                nvlink_rx_kib_total: processes.then_some((t * 1.9e6) as u64),
                processes: if processes && serving {
                    vec![NvidiaProcess {
                        pid: 1420,
                        used_memory_bytes: Some(4 * GIB + 896 * MIB),
                        graphics: false,
                        sm_usage_percent: Some((busy * 0.9).round()),
                    }]
                } else {
                    Vec::new()
                },
                error: None,
            }],
        })
    }
}
