// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rtop_core::Timestamp;
use rtop_linux::MemoryKernelFs;
use rtop_linux::nvml::{
    NvidiaDevice, NvidiaProcess, NvidiaProvider, NvidiaSample, NvidiaSession, NvidiaStatic,
    NvidiaSystem,
};

/// Records whether processes were requested; answers with one GPU and
/// one process.
#[derive(Debug, Default)]
struct FakeNvml {
    process_requests: Arc<AtomicU32>,
    fail: Option<String>,
    /// The whole sample fails with this.
    sample_error: Option<String>,
    /// The device reports this error next to its readings.
    device_error: Option<String>,
}

#[derive(Debug)]
struct FakeSession {
    requests: Arc<AtomicU32>,
    sample_error: Option<String>,
    device_error: Option<String>,
}

impl NvidiaProvider for FakeNvml {
    fn open(&self) -> Result<Box<dyn NvidiaSession>, String> {
        match &self.fail {
            Some(e) => Err(e.clone()),
            None => Ok(Box::new(FakeSession {
                requests: self.process_requests.clone(),
                sample_error: self.sample_error.clone(),
                device_error: self.device_error.clone(),
            })),
        }
    }
}

impl NvidiaSession for FakeSession {
    fn sample(&mut self, processes: bool) -> Result<NvidiaSample, String> {
        if processes {
            self.requests.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(e) = &self.sample_error {
            return Err(e.clone());
        }
        Ok(NvidiaSample {
            system: Arc::new(NvidiaSystem {
                driver_version: Some("999.1".into()),
                ..Default::default()
            }),
            problems: Vec::new(),
            devices: vec![NvidiaDevice {
                info: Arc::new(NvidiaStatic {
                    name: "Fake GPU\x1b[31m".into(),
                    pci: "0000:65:00.0".into(),
                    temperature_slowdown_celsius: Some(90),
                    ..Default::default()
                }),
                gpu_usage_percent: Some(40.0),
                vram_total_bytes: Some(8 << 30),
                vram_used_bytes: Some(1 << 30),
                clock_event_reasons: Some(0x4),
                processes: if processes {
                    vec![NvidiaProcess {
                        pid: 7,
                        used_memory_bytes: Some(1 << 20),
                        graphics: false,
                        sm_usage_percent: Some(12.5),
                    }]
                } else {
                    Vec::new()
                },
                error: self.device_error.clone(),
                ..Default::default()
            }],
        })
    }
}

fn machine() -> Arc<MemoryKernelFs> {
    let fs = MemoryKernelFs::new();
    fs.file(
        "/proc/7/stat",
        "7 (trainer) S 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 500 0 0\n",
    );
    // A DRM client of a device NVML does not cover and sysfs does not
    // list: only a /proc descriptor scan could find it.
    fs.link("/proc/7/fd/3", "/dev/dri/renderD128");
    fs.file(
        "/proc/7/fdinfo/3",
        "drm-driver:\tnouveau\ndrm-pdev:\t0000:99:00.0\ndrm-client-id:\t1\n",
    );
    Arc::new(fs)
}

fn sample(nvml: FakeNvml, clients: bool) -> (Result<Sample, CollectorError>, Arc<AtomicU32>) {
    let requests = nvml.process_requests.clone();
    let subs = Arc::new(crate::Subscriptions::default());
    subs.gpu_clients.store(clients, Ordering::Relaxed);
    let mut env = Env::simulated(machine(), subs);
    env.nvidia = Arc::new(nvml);
    let mut c = GpuCollector::new(env);
    let ctx = SampleContext {
        now: Timestamp::from_millis(1000),
        sequence: 1,
    };
    (c.sample(&ctx), requests)
}

#[test]
fn nvml_devices_become_detailed_nodes_with_process_edges() {
    let (s, requests) = sample(FakeNvml::default(), true);
    let mut g = rtop_core::SystemGraph::default();
    g.apply(s.unwrap().patch);
    let n = g.node(&gpu_id("0000:65:00.0")).unwrap();
    assert!(
        !n.text("name").unwrap().contains('\x1b'),
        "names are sanitised"
    );
    assert_eq!(n.text("driver_version"), Some("999.1"));
    assert_eq!(n.text("clock_event_reasons"), Some("sw_power_cap"));
    assert_eq!(n.f64("temperature_slowdown_celsius"), Some(90.0));
    assert_eq!(n.f64("vram_used_bytes"), Some((1u64 << 30) as f64));
    // Values the device did not report are absent or explicitly N/A.
    assert!(n.metric("fan_speed_percent").is_none());
    assert_eq!(
        n.metric("power_w"),
        Some(&Metric::Unavailable(Unavailable::Unsupported))
    );
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    let e = g.edges_of(EdgeKind::UsesGpu).collect::<Vec<_>>();
    assert_eq!(e.len(), 1, "only the NVML process; no DRM scan: {e:?}");
    assert_eq!(e[0].key.target, n.id);
    assert_eq!(
        e[0].metric("gpu_usage_percent").and_then(|m| m.as_f64()),
        Some(12.5)
    );
}

#[test]
fn processes_are_not_queried_unless_shown() {
    let (s, requests) = sample(FakeNvml::default(), false);
    let mut g = rtop_core::SystemGraph::default();
    g.apply(s.unwrap().patch);
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    assert_eq!(g.edges_of(EdgeKind::UsesGpu).count(), 0);
    assert!(g.node(&gpu_id("0000:65:00.0")).is_some());
}

#[test]
fn without_nvml_nvidia_gpus_come_from_procfs_with_the_reason() {
    // nvidia-drm not loaded: no DRM card, only the driver's procfs.
    let fs = machine();
    fs.file(
        "/proc/driver/nvidia/gpus/0009:01:00.0/information",
        "Model: \t\t Demo NVIDIA GPU\nIRQ:   \t\t 7\nGPU UUID: \t GPU-0000\nVideo BIOS: \t 96.00.00.00.01\nBus Location: \t 0009:01:00.0\nDevice Minor: \t 0\n",
    );
    let mut env = Env::simulated(fs, Arc::new(crate::Subscriptions::default()));
    env.nvidia = Arc::new(FakeNvml {
        fail: Some("libnvidia-ml.so.1 not found".into()),
        ..Default::default()
    });
    let s = GpuCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::from_millis(1000),
            sequence: 1,
        })
        .unwrap();
    assert!(s.degraded.unwrap().contains("libnvidia-ml.so.1 not found"));
    let mut g = rtop_core::SystemGraph::default();
    g.apply(s.patch);
    let n = g.node(&gpu_id("0009:01:00.0")).expect("GPU from procfs");
    assert_eq!(n.text("name"), Some("Demo NVIDIA GPU"));
    assert_eq!(n.text("uuid"), Some("GPU-0000"));
    assert_eq!(n.text("provider"), Some("nvidia-procfs"));
    assert_eq!(
        n.metric("gpu_usage_percent"),
        Some(&Metric::Unavailable(Unavailable::Unsupported))
    );
}

#[test]
fn gpus_outside_the_slurm_step_are_explained() {
    #[derive(Debug)]
    struct OneOfTwo;
    impl NvidiaProvider for OneOfTwo {
        fn open(&self) -> Result<Box<dyn NvidiaSession>, String> {
            FakeNvml::default().open()
        }
        fn device_access(&self, minor: u32) -> Result<(), String> {
            Err(format!("/dev/nvidia{minor}: permission denied"))
        }
    }
    let fs = machine();
    fs.file(
        "/proc/driver/nvidia/gpus/0000:66:00.0/information",
        "Model: \t\t Demo NVIDIA GPU\nDevice Minor: \t 1\n",
    );
    fs.file(
        "/proc/4242/cgroup",
        "0::/system.slice/slurmstepd.scope/job_77/step_249/user/task_0\n",
    );
    let mut env = Env::simulated(fs, Arc::new(crate::Subscriptions::default()));
    env.nvidia = Arc::new(OneOfTwo);
    env.self_pid = Some(4242);
    let s = GpuCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::from_millis(1000),
            sequence: 1,
        })
        .unwrap();
    let d = s.degraded.unwrap();
    assert!(
        d.contains("may open 1 of 2 NVIDIA GPUs (/dev/nvidia1: permission denied)")
            && d.contains("Slurm job 77 step 249")
            && d.contains("--gres=gpu:2"),
        "{d}"
    );
}

#[test]
fn nvml_listing_no_gpu_says_why() {
    #[derive(Debug)]
    struct Empty;
    impl NvidiaSession for Empty {
        fn sample(&mut self, _: bool) -> Result<NvidiaSample, String> {
            Ok(NvidiaSample {
                problems: vec!["NVML cannot open GPU 0: no permission (4)".into()],
                ..Default::default()
            })
        }
    }
    #[derive(Debug)]
    struct EmptyNvml;
    impl NvidiaProvider for EmptyNvml {
        fn open(&self) -> Result<Box<dyn NvidiaSession>, String> {
            Ok(Box::new(Empty))
        }
    }
    let fs = machine();
    fs.file(
        "/proc/driver/nvidia/gpus/0009:01:00.0/information",
        "Model: \t\t Demo NVIDIA GPU\n",
    );
    let mut env = Env::simulated(fs, Arc::new(crate::Subscriptions::default()));
    env.nvidia = Arc::new(EmptyNvml);
    let s = GpuCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::from_millis(1000),
            sequence: 1,
        })
        .unwrap();
    let d = s.degraded.unwrap();
    assert!(d.contains("NVML cannot open GPU 0: no permission"), "{d}");
}

#[test]
fn nvml_is_retried_after_a_failed_open() {
    #[derive(Debug)]
    struct FlakyNvml(Arc<AtomicU32>);
    impl NvidiaProvider for FlakyNvml {
        fn open(&self) -> Result<Box<dyn NvidiaSession>, String> {
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                Err("nvmlInit_v2 failed: driver not loaded".into())
            } else {
                FakeNvml::default().open()
            }
        }
    }
    let opens = Arc::new(AtomicU32::new(0));
    let mut env = Env::simulated(machine(), Arc::new(crate::Subscriptions::default()));
    env.nvidia = Arc::new(FlakyNvml(opens.clone()));
    let mut c = GpuCollector::new(env);
    let mut ok = false;
    for i in 1..=2 * u64::from(NVML_RETRY_SAMPLES) {
        ok = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(i * 1000),
                sequence: i,
            })
            .is_ok();
    }
    assert!(ok, "GPU found once NVML opens");
    assert_eq!(
        opens.load(Ordering::Relaxed),
        2,
        "one retry, not one per sample"
    );
}

#[test]
fn missing_nvml_is_reported_only_with_an_nvidia_card() {
    let fail = || FakeNvml {
        fail: Some("libnvidia-ml.so.1 not found".into()),
        ..Default::default()
    };
    let (s, _) = sample(fail(), true);
    assert!(s.is_err(), "no GPU at all");
    let fs = machine();
    fs.link("/sys/class/drm/card0/device", "../../../0000:65:00.0");
    fs.file("/sys/class/drm/card0/device/vendor", "0x10de\n");
    let mut env = Env::simulated(fs, Arc::new(crate::Subscriptions::default()));
    env.nvidia = Arc::new(fail());
    let s = GpuCollector::new(env)
        .sample(&SampleContext {
            now: Timestamp::from_millis(1000),
            sequence: 1,
        })
        .unwrap();
    assert!(s.degraded.unwrap().contains("libnvidia-ml.so.1 not found"));
}

#[test]
fn nvml_failures_are_reported_with_what_they_hit() {
    let degraded_of = |nvml: FakeNvml| {
        let fs = machine();
        fs.link("/sys/class/drm/card0/device", "../../../0000:65:00.0");
        let mut env = Env::simulated(fs, Arc::new(crate::Subscriptions::default()));
        env.nvidia = Arc::new(nvml);
        GpuCollector::new(env)
            .sample(&SampleContext {
                now: Timestamp::from_millis(1000),
                sequence: 1,
            })
            .unwrap()
            .degraded
    };
    assert_eq!(degraded_of(FakeNvml::default()), None);
    assert_eq!(
        degraded_of(FakeNvml {
            sample_error: Some("driver/library version mismatch".into()),
            ..Default::default()
        })
        .as_deref(),
        Some("nvml: driver/library version mismatch")
    );
    assert_eq!(
        degraded_of(FakeNvml {
            device_error: Some("ECC counters unreadable".into()),
            ..Default::default()
        })
        .as_deref(),
        Some("nvml 0000:65:00.0: ECC counters unreadable")
    );
}

#[test]
fn only_numbered_class_entries_are_candidates() {
    let fs = MemoryKernelFs::new();
    for entry in ["card", "card0", "card1-DP-1", "cardx", "card10", "card2"] {
        fs.link(
            &format!("/sys/class/drm/{entry}/device"),
            &format!("../../../0000:00:0{}.0", entry.len() % 10),
        );
    }
    let entries: Vec<String> = candidates(&fs).into_iter().map(|c| c.entry).collect();
    assert_eq!(entries, ["card0", "card2", "card10"]);
}

#[test]
fn fdinfo_parses_engines_and_memory() {
    let t = "pos:\t0\ndrm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t42\ndrm-engine-gfx:\t1000 ns\ndrm-engine-capacity-gfx:\t2\ndrm-memory-vram:\t4 MiB\ndrm-resident-system:\t1024\n";
    let c = drm_fdinfo(t).unwrap();
    assert_eq!((c.client_id, c.pdev.as_str()), (42, "0000:03:00.0"));
    assert_eq!(c.engines.get("gfx"), Some(&1000));
    assert!(!c.engines.contains_key("capacity-gfx"));
    assert_eq!(c.memory_of("resident"), Some((4 << 20) + 1024));
    assert_eq!(c.capacity.get("gfx"), Some(&2));
    assert!(drm_fdinfo("pos: 0\nflags: 2\n").is_none());
}
