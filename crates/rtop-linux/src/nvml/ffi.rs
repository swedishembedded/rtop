// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for reading accelerator
// telemetry without stalling the driver for its clients. If your team needs
// expertise in GPU driver interfaces then you can procure our services by
// sending an email to info@swedishembedded.com.

//! The NVML calls behind [`super::Nvml`]: symbols resolved at runtime,
//! per-device caches and the tiered queries described on the module.

use super::sys::*;
use super::*;

/// Live queries a device still answers; cleared on "not supported".
#[derive(Debug, Clone, Copy)]
struct Caps {
    util: bool,
    memory_v2: bool,
    memory: bool,
    temperature: bool,
    power: bool,
    power_limit: bool,
    fan: bool,
    clocks: [bool; 4],
    pstate: bool,
    clock_events: bool,
    encoder: bool,
    decoder: bool,
    pcie_gen: bool,
    pcie_width: bool,
    memory_temperature: bool,
    compute_procs: bool,
    graphics_procs: bool,
    process_util: bool,
    nvlink_traffic: bool,
}

impl Caps {
    fn from(f: &Fns, display: bool) -> Caps {
        Caps {
            util: f.util.is_some(),
            memory_v2: f.memory_v2.is_some(),
            memory: f.memory.is_some(),
            temperature: f.temperature.is_some(),
            power: f.power.is_some(),
            power_limit: f.power_limit.is_some(),
            fan: f.fan.is_some(),
            clocks: [f.clock.is_some(); 4],
            pstate: f.pstate.is_some(),
            clock_events: f.clock_events.is_some(),
            encoder: f.encoder.is_some(),
            decoder: f.decoder.is_some(),
            pcie_gen: f.pcie_gen.is_some(),
            pcie_width: f.pcie_width.is_some(),
            memory_temperature: f.fields.is_some(),
            compute_procs: f.compute_procs.is_some(),
            graphics_procs: f.graphics_procs.is_some() && display,
            process_util: f.process_util.is_some(),
            nvlink_traffic: f.fields.is_some(),
        }
    }
}

/// Records the outcome of an optional query: success yields the value;
/// "not supported" disables the query for good.
fn keep<T>(cap: &mut bool, r: Ret, v: T) -> Option<T> {
    match r {
        SUCCESS => Some(v),
        ERROR_NOT_SUPPORTED | ERROR_FUNCTION_NOT_FOUND => {
            *cap = false;
            None
        }
        _ => None,
    }
}

struct DeviceState {
    handle: Device,
    info: Arc<NvidiaStatic>,
    caps: Caps,
    config: NvidiaConfig,
    health: NvidiaHealth,
    samples: u32,
    /// Health fields the device still answers.
    health_fields: Vec<FieldValue>,
    procs: Vec<ProcessInfo>,
    utils: Vec<ProcessUtilization>,
    /// Newest process utilisation sample seen (driver timestamp, us).
    util_seen_us: u64,
}

pub(super) struct Session {
    fns: Fns,
    system: Arc<NvidiaSystem>,
    devices: Vec<DeviceState>,
    /// Device count the device list was built for.
    enumerated: Option<u32>,
    problems: Vec<String>,
}

// SAFETY: NVML is thread-safe; the library handle, function pointers and
// device handles stay valid for the process lifetime (never dlclosed or
// shut down). The session is used by one thread at a time (`&mut`).
unsafe impl Send for Session {}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NvmlSession")
            .field("devices", &self.devices.len())
            .finish()
    }
}

/// Reads a NUL-terminated string through `f`; `None` unless it succeeds
/// with a non-empty result.
fn string(f: impl FnOnce(*mut c_char, c_uint) -> Ret) -> Option<String> {
    let mut buf = [0 as c_char; 96];
    if f(buf.as_mut_ptr(), buf.len() as c_uint) != SUCCESS {
        return None;
    }
    buf[buf.len() - 1] = 0;
    // SAFETY: buf is NUL-terminated (forced above).
    let s = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .trim()
        .to_owned();
    (!s.is_empty()).then_some(s)
}

fn mw_to_w(mw: c_uint) -> f64 {
    f64::from(mw) / 1000.0
}

impl Session {
    pub(super) fn open() -> Result<Session, String> {
        let lib = LIBRARY_PATHS
            .iter()
            .filter_map(|p| std::ffi::CString::new(*p).ok())
            .map(|p| {
                // SAFETY: dlopen with a constant, NUL-terminated path.
                unsafe { libc::dlopen(p.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }
            })
            .find(|l| !l.is_null());
        let Some(lib) = lib else {
            return Err(
                "libnvidia-ml.so.1 not found (NVIDIA driver libraries not installed or \
                 not mounted into this container)"
                    .into(),
            );
        };
        // SAFETY: `lib` is a live dlopen handle, never closed.
        Session::with(&|name: &CStr| unsafe { libc::dlsym(lib, name.as_ptr()) })
    }

    /// A session over the entry points `lookup` resolves: the driver's, or
    /// a stand-in's. Fails when NVML does not initialise or an identity
    /// entry point is missing.
    pub(super) fn with(lookup: &dyn Fn(&CStr) -> *mut c_void) -> Result<Session, String> {
        // SAFETY: `lookup` yields symbols with their nvml.h prototypes.
        let fns = unsafe { Fns::resolve(lookup)? };
        let f = &fns;
        let system = NvidiaSystem {
            // SAFETY (all three): out-pointers to sized locals.
            driver_version: f
                .driver_version
                .and_then(|g| string(|p, n| unsafe { g(p, n) })),
            nvml_version: f
                .nvml_version
                .and_then(|g| string(|p, n| unsafe { g(p, n) })),
            cuda_driver_version: f.cuda_version.and_then(|g| {
                let mut v: c_int = 0;
                (unsafe { g(&mut v) } == SUCCESS && v > 0)
                    .then(|| format!("{}.{}", v / 1000, v % 1000 / 10))
            }),
        };
        Ok(Session {
            fns,
            system: Arc::new(system),
            devices: Vec::new(),
            enumerated: None,
            problems: Vec::new(),
        })
    }

    /// Re-enumerates when the device count changes (hot plug, reset).
    fn enumerate(&mut self) -> Result<(), String> {
        let mut n: c_uint = 0;
        // SAFETY: out-pointer to a local.
        let r = unsafe { (self.fns.count)(&mut n) };
        if r != SUCCESS {
            return Err(format!(
                "nvmlDeviceGetCount failed: {} ({r})",
                error_name(r)
            ));
        }
        let n = n.min(64);
        if self.enumerated == Some(n) {
            return Ok(());
        }
        self.enumerated = Some(n);
        self.devices.clear();
        self.problems.clear();
        if n == 0 {
            self.problems.push(
                "NVML reports no GPU (this container or cgroup may not grant access to \
                 /dev/nvidia*)"
                    .into(),
            );
        }
        for i in 0..n {
            let mut d: Device = std::ptr::null_mut();
            // SAFETY: out-pointer to a local.
            let r = unsafe { (self.fns.handle)(i, &mut d) };
            if r != SUCCESS {
                self.problems
                    .push(format!("NVML cannot open GPU {i}: {} ({r})", error_name(r)));
                continue;
            }
            let info = self.identify(i, d);
            let caps = Caps::from(&self.fns, info.display_mode == Some(true));
            self.devices.push(DeviceState {
                handle: d,
                info: Arc::new(info),
                caps,
                config: NvidiaConfig::default(),
                health: NvidiaHealth::default(),
                samples: 0,
                health_fields: HEALTH_FIELDS
                    .iter()
                    .map(|&id| FieldValue::new(id))
                    .collect(),
                procs: vec![ProcessInfo::default(); 64],
                utils: vec![ProcessUtilization::default(); 64],
                util_seen_us: 0,
            });
        }
        Ok(())
    }

    /// Static identity and limits of device `i`.
    fn identify(&self, i: u32, d: Device) -> NvidiaStatic {
        let f = &self.fns;
        // SAFETY (whole function): `d` is a valid handle and every call
        // writes only to properly sized locals.
        unsafe {
            let u32_of = |g: Option<Fn0<c_uint>>| {
                g.and_then(|g| {
                    let mut v: c_uint = 0;
                    (g(d, &mut v) == SUCCESS).then_some(v)
                })
            };
            let with_arg = |g: Option<FnArg<c_uint>>, a: c_int| {
                g.and_then(|g| {
                    let mut v: c_uint = 0;
                    (g(d, a, &mut v) == SUCCESS && v > 0).then_some(v)
                })
            };
            let text = |g: Option<FnStr>| g.and_then(|g| string(|p, n| g(d, p, n)));
            let mut pci: PciInfo = std::mem::zeroed();
            let pci_ok = (f.pci)(d, &mut pci) == SUCCESS;
            let (pci_device_id, pci_subsystem_id) = if pci_ok {
                (
                    Some(format!("0x{:08x}", pci.pci_device_id)),
                    Some(format!("0x{:08x}", pci.pci_sub_system_id)),
                )
            } else {
                (None, None)
            };
            let pci = if pci_ok {
                format!("{:04x}:{:02x}:{:02x}.0", pci.domain, pci.bus, pci.device)
            } else {
                format!("nvml{i}")
            };
            let mut c2c = [
                FieldValue::new(FI_C2C_LINK_COUNT),
                FieldValue::new(FI_C2C_LINK_GET_MAX_BW),
            ];
            let c2c_ok = f
                .fields
                .is_some_and(|g| g(d, 2, c2c.as_mut_ptr()) == SUCCESS);
            let c2c_value = |fv: &FieldValue| {
                (c2c_ok && fv.nvml_return == SUCCESS)
                    .then(|| fv.as_u64())
                    .flatten()
            };
            let c2c_links = c2c_value(&c2c[0])
                .and_then(|v| u32::try_from(v).ok())
                .filter(|n| *n > 0);
            let (pl_min, pl_max) = f
                .power_constraints
                .and_then(|g| {
                    let (mut a, mut b): (c_uint, c_uint) = (0, 0);
                    (g(d, &mut a, &mut b) == SUCCESS).then(|| (mw_to_w(a), mw_to_w(b)))
                })
                .unzip();
            let mut nvlink = FieldValue::new(FI_NVLINK_LINK_COUNT);
            let nvlink_links = f.fields.and_then(|g| {
                (g(d, 1, &mut nvlink) == SUCCESS && nvlink.nvml_return == SUCCESS)
                    .then(|| nvlink.as_u64())
                    .flatten()
                    .and_then(|v| u32::try_from(v).ok())
            });
            NvidiaStatic {
                index: i,
                name: text(Some(f.name)).unwrap_or_else(|| format!("NVIDIA GPU {i}")),
                pci,
                uuid: text(f.uuid),
                serial: text(f.serial),
                vbios_version: text(f.vbios),
                board_part_number: text(f.part_number),
                architecture: u32_of(f.architecture).and_then(architecture_name),
                compute_capability: f.compute_capability.and_then(|g| {
                    let (mut a, mut b): (c_int, c_int) = (0, 0);
                    (g(d, &mut a, &mut b) == SUCCESS).then(|| format!("{a}.{b}"))
                }),
                cuda_cores: u32_of(f.cores),
                memory_bus_width_bits: u32_of(f.bus_width),
                graphics_clock_max_mhz: with_arg(f.max_clock, CLOCK_GRAPHICS),
                sm_clock_max_mhz: with_arg(f.max_clock, CLOCK_SM),
                memory_clock_max_mhz: with_arg(f.max_clock, CLOCK_MEM),
                video_clock_max_mhz: with_arg(f.max_clock, CLOCK_VIDEO),
                pcie_generation_max: u32_of(f.max_pcie_gen),
                pcie_width_max: u32_of(f.max_pcie_width),
                temperature_shutdown_celsius: with_arg(f.temp_threshold, 0),
                temperature_slowdown_celsius: with_arg(f.temp_threshold, 1),
                memory_temperature_max_celsius: with_arg(f.temp_threshold, 2),
                temperature_max_operating_celsius: with_arg(f.temp_threshold, 3),
                power_limit_min_w: pl_min,
                power_limit_max_w: pl_max,
                power_limit_default_w: u32_of(f.power_default).map(mw_to_w),
                nvlink_links,
                brand: u32_of(f.brand).and_then(brand_name),
                numa_node: u32_of(f.numa_node),
                gsp_firmware_version: f.gsp_version.and_then(|g| {
                    string(|p, n| {
                        if n >= 64 {
                            g(d, p)
                        } else {
                            ERROR_INSUFFICIENT_SIZE
                        }
                    })
                }),
                inforom_version: text(f.inforom),
                board_id: u32_of(f.board_id),
                pci_device_id,
                pci_subsystem_id,
                graphics_clock_boost_mhz: with_arg(f.boost_clock, CLOCK_GRAPHICS),
                c2c_link_bandwidth_bytes_per_second: c2c_links
                    .and(c2c_value(&c2c[1]))
                    .map(|mbps| mbps.saturating_mul(1_000_000)),
                c2c_links,
                display_mode: f.display_mode.and_then(|g| {
                    let mut v: c_int = 0;
                    (g(d, &mut v) == SUCCESS).then_some(v != 0)
                }),
            }
        }
    }
}

impl NvidiaSession for Session {
    fn sample(&mut self, detail: bool) -> Result<NvidiaSample, String> {
        self.enumerate()?;
        let f = &self.fns;
        let devices = self
            .devices
            .iter_mut()
            .map(|dev| {
                if dev.samples % PERIODIC_REFRESH_SAMPLES == 0 {
                    dev.config = config(f, dev.handle, &dev.info);
                    dev.health = health(f, dev);
                }
                dev.samples = dev.samples.wrapping_add(1);
                let mut out = live(f, dev);
                if detail {
                    list_processes(f, dev, &mut out.processes);
                    nvlink_traffic(f, dev, &mut out);
                }
                out
            })
            .collect();
        Ok(NvidiaSample {
            system: self.system.clone(),
            devices,
            problems: self.problems.clone(),
        })
    }
}

fn config(f: &Fns, d: Device, info: &NvidiaStatic) -> NvidiaConfig {
    // SAFETY (whole function): valid handle, sized out-pointers.
    unsafe {
        let flag = |g: Option<Fn0<c_int>>| {
            g.and_then(|g| {
                let mut v: c_int = 0;
                (g(d, &mut v) == SUCCESS).then_some(v)
            })
        };
        let nvlink_links_active = f.nvlink_state.zip(info.nvlink_links).and_then(|(g, n)| {
            let mut active = 0;
            for link in 0..n.min(64) {
                let mut v: c_int = 0;
                match g(d, link, &mut v) {
                    SUCCESS => active += u32::from(v != 0),
                    ERROR_INVALID_ARGUMENT => break,
                    _ => return None,
                }
            }
            Some(active)
        });
        NvidiaConfig {
            persistence_mode: flag(f.persistence).map(|v| v != 0),
            compute_mode: flag(f.compute_mode)
                .and_then(|v| u32::try_from(v).ok())
                .and_then(compute_mode_name),
            mig_mode: f.mig_mode.and_then(|g| {
                let (mut cur, mut pend): (c_uint, c_uint) = (0, 0);
                (g(d, &mut cur, &mut pend) == SUCCESS).then_some(cur != 0)
            }),
            ecc_mode: f.ecc_mode.and_then(|g| {
                let (mut cur, mut pend): (c_int, c_int) = (0, 0);
                (g(d, &mut cur, &mut pend) == SUCCESS).then_some(cur != 0)
            }),
            nvlink_links_active,
        }
    }
}

fn health(f: &Fns, dev: &mut DeviceState) -> NvidiaHealth {
    let mut h = NvidiaHealth::default();
    let Some(g) = f.fields else {
        return h;
    };
    if dev.health_fields.is_empty() {
        return h;
    }
    // Energy costs ~5 ms per call: periodic only.
    for fv in &mut dev.health_fields {
        *fv = FieldValue::new(fv.field_id);
    }
    // SAFETY: valid handle; the buffer holds `len` initialised fields.
    let r = unsafe {
        g(
            dev.handle,
            dev.health_fields.len() as c_int,
            dev.health_fields.as_mut_ptr(),
        )
    };
    if r != SUCCESS {
        return h;
    }
    if let Some(g) = f.energy {
        let mut mj = 0u64;
        // SAFETY: valid handle, sized out-pointer.
        h.energy_mj_total = (unsafe { g(dev.handle, &mut mj) } == SUCCESS).then_some(mj);
    }
    for fv in &dev.health_fields {
        let v = (fv.nvml_return == SUCCESS).then(|| fv.as_u64()).flatten();
        match fv.field_id {
            FI_C2C_LINK_GET_STATUS if dev.info.c2c_links.is_some() => {
                h.c2c_active = v.map(|v| v != 0)
            }
            FI_PCIE_REPLAY_COUNTER => h.pcie_replays_total = v,
            FI_ECC_SBE_VOL_TOTAL => h.ecc_corrected_volatile_total = v,
            FI_ECC_DBE_VOL_TOTAL => h.ecc_uncorrected_volatile_total = v,
            FI_ECC_SBE_AGG_TOTAL => h.ecc_corrected_aggregate_total = v,
            FI_ECC_DBE_AGG_TOTAL => h.ecc_uncorrected_aggregate_total = v,
            FI_REMAPPED_COR => h.remapped_rows_corrected_total = v,
            FI_REMAPPED_UNC => h.remapped_rows_uncorrected_total = v,
            FI_REMAPPED_PENDING => h.remapping_pending = v.map(|v| v != 0),
            FI_REMAPPED_FAILURE => h.remapping_failed = v.map(|v| v != 0),
            _ => {}
        }
    }
    // ECC counters are meaningless while ECC is off.
    if dev.config.ecc_mode != Some(true) {
        h.ecc_corrected_volatile_total = None;
        h.ecc_uncorrected_volatile_total = None;
        h.ecc_corrected_aggregate_total = None;
        h.ecc_uncorrected_aggregate_total = None;
    }
    // Fields the device does not support are not asked again.
    dev.health_fields.retain(|fv| {
        !matches!(
            fv.nvml_return,
            ERROR_NOT_SUPPORTED | ERROR_FUNCTION_NOT_FOUND
        )
    });
    h
}

/// NVLink data counters summed over all links (one call, ~2 ms).
fn nvlink_traffic(f: &Fns, dev: &mut DeviceState, out: &mut NvidiaDevice) {
    let (Some(g), Some(n)) = (f.fields, dev.info.nvlink_links) else {
        return;
    };
    if n == 0 || !dev.caps.nvlink_traffic {
        return;
    }
    let mut fv = [
        FieldValue::new(FI_NVLINK_THROUGHPUT_DATA_TX),
        FieldValue::new(FI_NVLINK_THROUGHPUT_DATA_RX),
    ];
    for v in &mut fv {
        v.scope_id = SCOPE_ALL_LINKS;
    }
    // SAFETY: valid handle; two initialised fields.
    let r = unsafe { g(dev.handle, 2, fv.as_mut_ptr()) };
    let r = if r == SUCCESS { fv[0].nvml_return } else { r };
    if keep(&mut dev.caps.nvlink_traffic, r, ()).is_some() {
        out.nvlink_tx_kib_total = fv[0].as_u64();
        out.nvlink_rx_kib_total = (fv[1].nvml_return == SUCCESS)
            .then(|| fv[1].as_u64())
            .flatten();
    }
}

/// Compute and graphics processes with their SM utilisation; a PID in
/// both lists is reported once, as compute, with memory summed.
fn list_processes(f: &Fns, dev: &mut DeviceState, out: &mut Vec<NvidiaProcess>) {
    let d = dev.handle;
    let c = &mut dev.caps;
    // SAFETY: valid handle; functions are called only when resolved and
    // write into the device's own buffers of the stated length.
    unsafe {
        if c.compute_procs
            && let Some(g) = f.compute_procs
        {
            processes(g, d, &mut dev.procs, &mut c.compute_procs, false, out);
        }
        if c.graphics_procs
            && let Some(g) = f.graphics_procs
        {
            let first_graphics = out.len();
            processes(g, d, &mut dev.procs, &mut c.graphics_procs, true, out);
            let mut i = first_graphics;
            while i < out.len() {
                let p = out[i];
                if let Some(c) = out[..first_graphics].iter_mut().find(|c| c.pid == p.pid) {
                    c.used_memory_bytes = match (c.used_memory_bytes, p.used_memory_bytes) {
                        (Some(a), Some(b)) => Some(a.saturating_add(b)),
                        (a, b) => a.or(b),
                    };
                    out.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
        if out.is_empty() || !c.process_util {
            return;
        }
        let Some(g) = f.process_util else {
            return;
        };
        for _ in 0..2 {
            let mut n = dev.utils.len() as c_uint;
            let r = g(d, dev.utils.as_mut_ptr(), &mut n, dev.util_seen_us);
            if r == ERROR_INSUFFICIENT_SIZE && (n as usize) > dev.utils.len() {
                let want = (n as usize + 16).min(MAX_PROCESSES);
                if want <= dev.utils.len() {
                    return;
                }
                dev.utils.resize(want, ProcessUtilization::default());
                continue;
            }
            // NOT_FOUND: no samples since the last call, so nothing ran.
            if r == ERROR_NOT_FOUND {
                out.iter_mut().for_each(|p| p.sm_usage_percent = Some(0.0));
                return;
            }
            if keep(&mut c.process_util, r, ()).is_none() {
                return;
            }
            let samples = &dev.utils[..(n as usize).min(dev.utils.len())];
            for p in out.iter_mut() {
                let (sum, k) = samples
                    .iter()
                    .filter(|s| s.pid == p.pid)
                    .fold((0u64, 0u64), |(s, k), x| {
                        (s + u64::from(x.sm.min(100)), k + 1)
                    });
                p.sm_usage_percent = Some(if k > 0 { sum as f64 / k as f64 } else { 0.0 });
            }
            if let Some(t) = samples.iter().map(|s| s.timestamp_us).max() {
                dev.util_seen_us = dev.util_seen_us.max(t);
            }
            return;
        }
    }
}

/// Lists processes through `g`, growing the reused buffer when the
/// driver reports more than it holds (bounded by `MAX_PROCESSES`).
unsafe fn processes(
    g: FnProcs,
    d: Device,
    buf: &mut Vec<ProcessInfo>,
    cap: &mut bool,
    graphics: bool,
    out: &mut Vec<NvidiaProcess>,
) {
    for _ in 0..2 {
        let mut n = buf.len() as c_uint;
        // SAFETY: `buf` holds `n` writable entries.
        let r = unsafe { g(d, &mut n, buf.as_mut_ptr()) };
        if r == ERROR_INSUFFICIENT_SIZE && (n as usize) > buf.len() {
            let want = (n as usize + 16).min(MAX_PROCESSES);
            if want <= buf.len() {
                return;
            }
            buf.resize(want, ProcessInfo::default());
            continue;
        }
        if keep(cap, r, ()).is_some() {
            out.extend(
                buf[..(n as usize).min(buf.len())]
                    .iter()
                    .map(|p| NvidiaProcess {
                        pid: p.pid,
                        // NVML_VALUE_NOT_AVAILABLE = u64::MAX
                        used_memory_bytes: (p.used_gpu_memory != u64::MAX)
                            .then_some(p.used_gpu_memory),
                        graphics,
                        sm_usage_percent: None,
                    }),
            );
        }
        return;
    }
}

fn live(f: &Fns, dev: &mut DeviceState) -> NvidiaDevice {
    let d = dev.handle;
    let c = &mut dev.caps;
    let mut out = NvidiaDevice {
        info: dev.info.clone(),
        config: dev.config.clone(),
        health: dev.health.clone(),
        ..Default::default()
    };
    // SAFETY (whole function): `d` is a valid handle; each call writes
    // only into properly sized locals or the device's own buffers; an
    // optional function is called only when resolved (`Some`).
    unsafe {
        if c.util
            && let Some(g) = f.util
        {
            let mut u = Utilization::default();
            let r = g(d, &mut u);
            if r != SUCCESS && r != ERROR_NOT_SUPPORTED {
                out.error = Some(format!("utilisation query failed: {} ({r})", error_name(r)));
            }
            if let Some(u) = keep(&mut c.util, r, u) {
                out.gpu_usage_percent = Some(f64::from(u.gpu));
                out.memory_busy_percent = Some(f64::from(u.memory));
            }
        }
        let mut have_mem = false;
        if c.memory_v2
            && let Some(g) = f.memory_v2
        {
            let mut m = MemoryV2 {
                version: MEMORY_V2,
                ..Default::default()
            };
            let r = g(d, &mut m);
            // An old driver rejects the struct version: use v1.
            if r == ERROR_ARGUMENT_VERSION_MISMATCH {
                c.memory_v2 = false;
            }
            if let Some(m) = keep(&mut c.memory_v2, r, m) {
                have_mem = true;
                out.vram_total_bytes = Some(m.total);
                out.vram_used_bytes = Some(m.used);
                out.vram_reserved_bytes = Some(m.reserved);
            }
        }
        if !have_mem
            && c.memory
            && let Some(g) = f.memory
        {
            let mut m = Memory::default();
            let r = g(d, &mut m);
            if let Some(m) = keep(&mut c.memory, r, m) {
                out.vram_total_bytes = Some(m.total);
                out.vram_used_bytes = Some(m.used);
            }
        }
        let mut v: c_uint = 0;
        if c.temperature
            && let Some(g) = f.temperature
        {
            out.temperature_celsius = keep(&mut c.temperature, g(d, 0, &mut v), v).map(f64::from);
        }
        if c.power
            && let Some(g) = f.power
        {
            out.power_w = keep(&mut c.power, g(d, &mut v), v).map(mw_to_w);
        }
        if c.power_limit
            && let Some(g) = f.power_limit
        {
            out.power_limit_w = keep(&mut c.power_limit, g(d, &mut v), v).map(mw_to_w);
        }
        if c.fan
            && let Some(g) = f.fan
        {
            out.fan_speed_percent = keep(&mut c.fan, g(d, &mut v), v).map(f64::from);
        }
        if let Some(g) = f.clock {
            let mut clock = |i: usize, kind: c_int| {
                if !c.clocks[i] {
                    return None;
                }
                let mut v: c_uint = 0;
                keep(&mut c.clocks[i], g(d, kind, &mut v), v)
            };
            out.graphics_clock_mhz = clock(0, CLOCK_GRAPHICS);
            out.sm_clock_mhz = clock(1, CLOCK_SM);
            out.memory_clock_mhz = clock(2, CLOCK_MEM);
            out.video_clock_mhz = clock(3, CLOCK_VIDEO);
        }
        if c.pstate
            && let Some(g) = f.pstate
        {
            let mut p: c_int = 0;
            out.performance_state = keep(&mut c.pstate, g(d, &mut p), p)
                .and_then(|p| u32::try_from(p).ok())
                .filter(|p| *p <= 15);
        }
        if c.clock_events
            && let Some(g) = f.clock_events
        {
            let mut bits = 0u64;
            out.clock_event_reasons = keep(&mut c.clock_events, g(d, &mut bits), bits);
        }
        let mut period: c_uint = 0;
        if c.encoder
            && let Some(g) = f.encoder
        {
            out.encoder_usage_percent =
                keep(&mut c.encoder, g(d, &mut v, &mut period), v).map(f64::from);
        }
        if c.decoder
            && let Some(g) = f.decoder
        {
            out.decoder_usage_percent =
                keep(&mut c.decoder, g(d, &mut v, &mut period), v).map(f64::from);
        }
        if c.pcie_gen
            && let Some(g) = f.pcie_gen
        {
            out.pcie_generation = keep(&mut c.pcie_gen, g(d, &mut v), v);
        }
        if c.pcie_width
            && let Some(g) = f.pcie_width
        {
            out.pcie_width = keep(&mut c.pcie_width, g(d, &mut v), v);
        }
        if c.memory_temperature
            && let Some(g) = f.fields
        {
            let mut fv = FieldValue::new(FI_MEMORY_TEMP);
            let r = g(d, 1, &mut fv);
            let r = if r == SUCCESS { fv.nvml_return } else { r };
            out.memory_temperature_celsius = keep(&mut c.memory_temperature, r, ())
                .and_then(|()| fv.as_u64())
                .filter(|t| *t > 0)
                .map(|t| t as f64);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_layouts_match_nvml_h() {
        assert_eq!(std::mem::size_of::<FieldValue>(), 40);
        assert_eq!(std::mem::size_of::<MemoryV2>(), 40);
        assert_eq!(MEMORY_V2, 40 | (2 << 24));
        assert_eq!(std::mem::size_of::<ProcessInfo>(), 24);
        assert_eq!(std::mem::size_of::<PciInfo>(), 68);
        assert_eq!(std::mem::size_of::<ProcessUtilization>(), 32);
    }

    #[test]
    fn field_values_decode_by_type() {
        let fv = |value_type, value| FieldValue {
            value_type,
            value,
            ..FieldValue::new(1)
        };
        assert_eq!(fv(1, 0xdead_beef_0000_0007).as_u64(), Some(7));
        assert_eq!(fv(3, u64::MAX - 1).as_u64(), Some(u64::MAX - 1));
        assert_eq!(fv(0, 42.0f64.to_bits()).as_u64(), Some(42));
        assert_eq!(fv(4, (-1i64) as u64).as_u64(), None);
        assert_eq!(fv(9, 1).as_u64(), None);
    }

    #[test]
    fn unsupported_queries_are_dropped_for_good() {
        let mut cap = true;
        assert_eq!(keep(&mut cap, 4, 1), None, "no permission is transient");
        assert!(cap);
        assert_eq!(keep(&mut cap, SUCCESS, 1), Some(1));
        assert_eq!(keep(&mut cap, ERROR_NOT_SUPPORTED, 1), None);
        assert!(!cap);
    }
}
