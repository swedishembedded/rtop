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

/// The live queries a device still answers: the resolved entry points,
/// each dropped for good when the device reports it unsupported.
#[derive(Clone, Copy)]
struct Caps {
    util: Option<Fn0<Utilization>>,
    memory_v2: Option<Fn0<MemoryV2>>,
    memory: Option<Fn0<Memory>>,
    temperature: Option<FnArg<c_uint>>,
    power: Option<Fn0<c_uint>>,
    power_limit: Option<Fn0<c_uint>>,
    fan: Option<Fn0<c_uint>>,
    /// Graphics, SM, memory and video clocks.
    clocks: [Option<FnArg<c_uint>>; 4],
    pstate: Option<Fn0<c_int>>,
    clock_events: Option<Fn0<u64>>,
    encoder: Option<Fn2<c_uint, c_uint>>,
    decoder: Option<Fn2<c_uint, c_uint>>,
    pcie_gen: Option<Fn0<c_uint>>,
    pcie_width: Option<Fn0<c_uint>>,
    memory_temperature: Option<FnFields>,
    compute_procs: Option<FnProcs>,
    graphics_procs: Option<FnProcs>,
    process_util: Option<FnProcessUtil>,
    nvlink_traffic: Option<FnFields>,
}

impl Caps {
    /// Everything resolved; graphics processes only on a display GPU.
    fn from(f: &Fns, display: bool) -> Caps {
        Caps {
            util: f.util,
            memory_v2: f.memory_v2,
            memory: f.memory,
            temperature: f.temperature,
            power: f.power,
            power_limit: f.power_limit,
            fan: f.fan,
            clocks: [f.clock; 4],
            pstate: f.pstate,
            clock_events: f.clock_events,
            encoder: f.encoder,
            decoder: f.decoder,
            pcie_gen: f.pcie_gen,
            pcie_width: f.pcie_width,
            memory_temperature: f.fields,
            compute_procs: f.compute_procs,
            graphics_procs: f.graphics_procs.filter(|_| display),
            process_util: f.process_util,
            nvlink_traffic: f.fields,
        }
    }
}

/// Records the outcome of an optional query: success yields the value;
/// "not supported" drops the query for good.
fn keep<T, F>(query: &mut Option<F>, r: Ret, v: T) -> Option<T> {
    match r {
        SUCCESS => Some(v),
        ERROR_NOT_SUPPORTED | ERROR_FUNCTION_NOT_FOUND => {
            *query = None;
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

/// Bytes for any string NVML returns; at least the 64 the GSP firmware
/// version may take.
const STRING_BUFFER: usize = 96;
const _: () = assert!(STRING_BUFFER >= 64);

/// Reads a NUL-terminated string through `f`; `None` unless it succeeds
/// with a non-empty result.
fn string(f: impl FnOnce(*mut c_char, c_uint) -> Ret) -> Option<String> {
    let mut buf = [0 as c_char; STRING_BUFFER];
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
                // The entry point takes no length: it writes at most 64
                // bytes, and `string`'s buffer holds more.
                gsp_firmware_version: f.gsp_version.and_then(|g| string(|p, _| g(d, p))),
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
                let mut out = live(dev);
                if detail {
                    list_processes(dev, &mut out.processes);
                    nvlink_traffic(dev, &mut out);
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
fn nvlink_traffic(dev: &mut DeviceState, out: &mut NvidiaDevice) {
    let (Some(g), Some(1..)) = (dev.caps.nvlink_traffic, dev.info.nvlink_links) else {
        return;
    };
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
/// Lists each process once: a graphics entry after the first `computing`
/// ones whose process also computes is folded into its compute entry,
/// their memory added.
fn merge_graphics(out: &mut Vec<NvidiaProcess>, computing: usize) {
    for p in out.split_off(computing) {
        match out[..computing].iter_mut().find(|c| c.pid == p.pid) {
            Some(c) => {
                c.used_memory_bytes = match (c.used_memory_bytes, p.used_memory_bytes) {
                    (Some(a), Some(b)) => Some(a.saturating_add(b)),
                    (a, b) => a.or(b),
                }
            }
            None => out.push(p),
        }
    }
}

fn list_processes(dev: &mut DeviceState, out: &mut Vec<NvidiaProcess>) {
    let d = dev.handle;
    let c = &mut dev.caps;
    // SAFETY: valid handle; functions are called only when resolved and
    // write into the device's own buffers of the stated length.
    unsafe {
        if let Some(g) = c.compute_procs {
            processes(g, d, &mut dev.procs, &mut c.compute_procs, false, out);
        }
        if let Some(g) = c.graphics_procs {
            let computing = out.len();
            processes(g, d, &mut dev.procs, &mut c.graphics_procs, true, out);
            merge_graphics(out, computing);
        }
        let Some(g) = c.process_util.filter(|_| !out.is_empty()) else {
            return;
        };
        for _ in 0..2 {
            let mut n = dev.utils.len() as c_uint;
            let r = g(d, dev.utils.as_mut_ptr(), &mut n, dev.util_seen_us);
            if grow(&mut dev.utils, r, n) {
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

/// Grows a list buffer the driver found too small for its `n` entries,
/// with room for a few more by the next call, up to `MAX_PROCESSES`;
/// `true` means call again.
fn grow<T: Default + Clone>(buf: &mut Vec<T>, r: Ret, n: c_uint) -> bool {
    let want = (n as usize + 16).min(MAX_PROCESSES);
    let more = r == ERROR_INSUFFICIENT_SIZE && want > buf.len();
    if more {
        buf.resize(want, T::default());
    }
    more
}

/// Lists processes through `g`, growing the reused buffer when the
/// driver reports more than it holds (bounded by `MAX_PROCESSES`).
unsafe fn processes(
    g: FnProcs,
    d: Device,
    buf: &mut Vec<ProcessInfo>,
    query: &mut Option<FnProcs>,
    graphics: bool,
    out: &mut Vec<NvidiaProcess>,
) {
    for _ in 0..2 {
        let mut n = buf.len() as c_uint;
        // SAFETY: `buf` holds `n` writable entries.
        let r = unsafe { g(d, &mut n, buf.as_mut_ptr()) };
        if grow(buf, r, n) {
            continue;
        }
        if keep(query, r, ()).is_some() {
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

/// One value through a query the device still answers.
///
/// # Safety
/// `d` is a valid device handle.
unsafe fn read<T: Default>(query: &mut Option<Fn0<T>>, d: Device) -> Option<T> {
    let g = (*query)?;
    let mut v = T::default();
    // SAFETY: `d` is valid and `v` a sized out-pointer.
    let r = unsafe { g(d, &mut v) };
    keep(query, r, v)
}

/// [`read`] for a query that takes an argument (a clock or sensor).
///
/// # Safety
/// `d` is a valid device handle.
unsafe fn read_arg(query: &mut Option<FnArg<c_uint>>, d: Device, arg: c_int) -> Option<c_uint> {
    let g = (*query)?;
    let mut v = 0;
    // SAFETY: `d` is valid and `v` a sized out-pointer.
    let r = unsafe { g(d, arg, &mut v) };
    keep(query, r, v)
}

/// [`read`] for a query that answers two values.
///
/// # Safety
/// `d` is a valid device handle.
unsafe fn read2(query: &mut Option<Fn2<c_uint, c_uint>>, d: Device) -> Option<(c_uint, c_uint)> {
    let g = (*query)?;
    let (mut a, mut b) = (0, 0);
    // SAFETY: `d` is valid and both out-pointers sized.
    let r = unsafe { g(d, &mut a, &mut b) };
    keep(query, r, (a, b))
}

fn live(dev: &mut DeviceState) -> NvidiaDevice {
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
        if let Some(g) = c.util {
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
        if let Some(g) = c.memory_v2 {
            let mut m = MemoryV2 {
                version: MEMORY_V2,
                ..Default::default()
            };
            let r = g(d, &mut m);
            // An old driver rejects the struct version: use v1.
            if r == ERROR_ARGUMENT_VERSION_MISMATCH {
                c.memory_v2 = None;
            }
            if let Some(m) = keep(&mut c.memory_v2, r, m) {
                have_mem = true;
                out.vram_total_bytes = Some(m.total);
                out.vram_used_bytes = Some(m.used);
                out.vram_reserved_bytes = Some(m.reserved);
            }
        }
        if !have_mem && let Some(g) = c.memory {
            let mut m = Memory::default();
            let r = g(d, &mut m);
            if let Some(m) = keep(&mut c.memory, r, m) {
                out.vram_total_bytes = Some(m.total);
                out.vram_used_bytes = Some(m.used);
            }
        }
        out.temperature_celsius = read_arg(&mut c.temperature, d, 0).map(f64::from);
        out.power_w = read(&mut c.power, d).map(mw_to_w);
        out.power_limit_w = read(&mut c.power_limit, d).map(mw_to_w);
        out.fan_speed_percent = read(&mut c.fan, d).map(f64::from);
        let [graphics, sm, memory, video] = &mut c.clocks;
        out.graphics_clock_mhz = read_arg(graphics, d, CLOCK_GRAPHICS);
        out.sm_clock_mhz = read_arg(sm, d, CLOCK_SM);
        out.memory_clock_mhz = read_arg(memory, d, CLOCK_MEM);
        out.video_clock_mhz = read_arg(video, d, CLOCK_VIDEO);
        out.performance_state = read(&mut c.pstate, d)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p <= 15);
        out.clock_event_reasons = read(&mut c.clock_events, d);
        // Utilisation and its sampling period; only the first is shown.
        out.encoder_usage_percent = read2(&mut c.encoder, d).map(|(v, _)| f64::from(v));
        out.decoder_usage_percent = read2(&mut c.decoder, d).map(|(v, _)| f64::from(v));
        out.pcie_generation = read(&mut c.pcie_gen, d);
        out.pcie_width = read(&mut c.pcie_width, d);
        if let Some(g) = c.memory_temperature {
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
    use super::super::fake::{self, Driver, Gpu};
    use super::*;

    const GIB: u64 = 1 << 30;

    /// A GPU answering every query the session makes.
    fn full_gpu() -> Gpu {
        let mut g = Gpu {
            pci: Some([0, 0x41, 0, 0x2330_10de, 0x16c1_10de]),
            ..Gpu::default()
        }
        .text("nvmlDeviceGetName", "Example GPU 80GB")
        .text(
            "nvmlDeviceGetUUID",
            "GPU-00000000-1111-2222-3333-444444444444",
        )
        .text("nvmlDeviceGetGspFirmwareVersion", "570.10")
        .ok("nvmlDeviceGetArchitecture", 9)
        .ok("nvmlDeviceGetBrand", 2)
        .ok2("nvmlDeviceGetCudaComputeCapability", 9, 0)
        .ok("nvmlDeviceGetMaxClockInfo/0", 1980)
        .ok("nvmlDeviceGetMaxClockInfo/2", 0)
        .ok("nvmlDeviceGetTemperatureThreshold/1", 88)
        .ok2(
            "nvmlDeviceGetPowerManagementLimitConstraints",
            200_000,
            700_000,
        )
        .ok("nvmlDeviceGetDisplayMode", 0)
        .ok("nvmlDeviceGetPersistenceMode", 1)
        .ok("nvmlDeviceGetComputeMode", 3)
        .ok2("nvmlDeviceGetMigMode", 0, 0)
        .ok2("nvmlDeviceGetEccMode", 1, 1)
        .ok2("nvmlDeviceGetUtilizationRates", 87, 41)
        .ok2("nvmlDeviceGetMemoryInfo_v2", 80 * GIB, 30 * GIB)
        .ok("nvmlDeviceGetTemperature/0", 61)
        .ok("nvmlDeviceGetPowerUsage", 412_500)
        .ok("nvmlDeviceGetEnforcedPowerLimit", 700_000)
        .ok("nvmlDeviceGetClockInfo/0", 1755)
        .ok("nvmlDeviceGetClockInfo/2", 2619)
        .ok("nvmlDeviceGetPerformanceState", 0)
        .ok("nvmlDeviceGetCurrentClocksEventReasons", 0x4)
        .ok2("nvmlDeviceGetEncoderUtilization", 12, 167)
        .ok("nvmlDeviceGetCurrPcieLinkGeneration", 5)
        .ok("nvmlDeviceGetCurrPcieLinkWidth", 16)
        .ok("nvmlDeviceGetTotalEnergyConsumption", 9_000_000)
        .field(FI_MEMORY_TEMP, SUCCESS, 1, 70)
        .field(FI_NVLINK_LINK_COUNT, SUCCESS, 1, 4)
        .field(FI_ECC_SBE_VOL_TOTAL, SUCCESS, 3, 2)
        .field(FI_PCIE_REPLAY_COUNTER, SUCCESS, 3, 5)
        .field(FI_REMAPPED_PENDING, SUCCESS, 1, 0)
        .field(FI_NVLINK_THROUGHPUT_DATA_TX, SUCCESS, 3, 1000)
        .field(FI_NVLINK_THROUGHPUT_DATA_RX, SUCCESS, 3, 2000);
        for link in 0..4 {
            g = g.ok(
                &format!("nvmlDeviceGetNvLinkState/{link}"),
                u64::from(link != 2),
            );
        }
        g
    }

    fn driver(gpus: Vec<Gpu>) -> Driver {
        Driver {
            gpus,
            ..Driver::default()
        }
    }

    fn session(d: Driver) -> Session {
        fake::install(d);
        Session::with(&fake::lookup).expect("session opens")
    }

    #[test]
    fn opening_needs_nvml_to_initialise_and_the_identity_entry_points() {
        fake::install(Driver {
            init: 999,
            ..Driver::default()
        });
        let e = Session::with(&fake::lookup).unwrap_err();
        assert!(e.starts_with("nvmlInit_v2 failed"), "{e}");
        for missing in [
            "nvmlInit_v2",
            "nvmlDeviceGetCount_v2",
            "nvmlDeviceGetHandleByIndex_v2",
            "nvmlDeviceGetName",
            "nvmlDeviceGetPciInfo_v3",
        ] {
            fake::install(Driver {
                missing: vec![missing],
                ..Driver::default()
            });
            let e = Session::with(&fake::lookup).unwrap_err();
            assert_eq!(e, format!("{missing} missing"));
        }
    }

    #[test]
    fn driver_versions_are_read_once_at_open() {
        let mut d = driver(vec![]);
        d.strings.insert("nvmlSystemGetDriverVersion", "570.86.15");
        d.cuda = Some(12080);
        let mut s = session(d);
        let sys = s.sample(false).unwrap().system;
        assert_eq!(sys.driver_version.as_deref(), Some("570.86.15"));
        assert_eq!(sys.cuda_driver_version.as_deref(), Some("12.8"));
        assert_eq!(sys.nvml_version, None);
        let mut d = driver(vec![]);
        d.cuda = Some(0);
        assert_eq!(session(d).system.cuda_driver_version, None);
    }

    #[test]
    fn devices_are_enumerated_again_only_when_their_count_changes() {
        let mut s = session(driver(vec![full_gpu()]));
        let out = s.sample(false).unwrap();
        assert_eq!(out.devices.len(), 1);
        assert!(out.problems.is_empty());
        s.sample(false).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetName"), 1);
        // A GPU that cannot be opened is a problem, not a device.
        fake::change(|d| {
            d.gpus.push(Gpu {
                open: 999,
                ..full_gpu()
            })
        });
        let out = s.sample(false).unwrap();
        assert_eq!(out.devices.len(), 1);
        assert_eq!(fake::calls("nvmlDeviceGetName"), 2);
        assert!(
            out.problems[0].starts_with("NVML cannot open GPU 1:"),
            "{:?}",
            out.problems
        );
        // None at all is reported as such.
        fake::change(|d| d.gpus.clear());
        let out = s.sample(false).unwrap();
        assert!(out.devices.is_empty());
        assert!(
            out.problems[0].starts_with("NVML reports no GPU"),
            "{:?}",
            out.problems
        );
        fake::change(|d| d.count = 999);
        assert!(
            s.sample(false)
                .unwrap_err()
                .starts_with("nvmlDeviceGetCount failed")
        );
    }

    #[test]
    fn identity_reads_names_limits_and_links() {
        let mut s = session(driver(vec![full_gpu()]));
        let info = s.sample(false).unwrap().devices[0].info.clone();
        assert_eq!(info.name, "Example GPU 80GB");
        assert_eq!(info.pci, "0000:41:00.0");
        assert_eq!(info.pci_device_id.as_deref(), Some("0x233010de"));
        assert_eq!(info.pci_subsystem_id.as_deref(), Some("0x16c110de"));
        assert_eq!(info.architecture, Some("Hopper"));
        assert_eq!(info.brand, Some("Tesla"));
        assert_eq!(info.compute_capability.as_deref(), Some("9.0"));
        // A zero maximum clock is no maximum.
        assert_eq!(info.graphics_clock_max_mhz, Some(1980));
        assert_eq!(info.memory_clock_max_mhz, None);
        assert_eq!(info.temperature_slowdown_celsius, Some(88));
        assert_eq!(
            (info.power_limit_min_w, info.power_limit_max_w),
            (Some(200.0), Some(700.0))
        );
        assert_eq!(info.nvlink_links, Some(4));
        assert_eq!(info.gsp_firmware_version.as_deref(), Some("570.10"));
        assert_eq!(info.display_mode, Some(false));
        assert_eq!(
            (info.c2c_links, info.c2c_link_bandwidth_bytes_per_second),
            (None, None)
        );
        assert_eq!(info.serial, None);
    }

    #[test]
    fn identity_falls_back_without_pci_or_name_and_reads_c2c() {
        let gpu = Gpu::default()
            .field(FI_C2C_LINK_COUNT, SUCCESS, 1, 10)
            .field(FI_C2C_LINK_GET_MAX_BW, SUCCESS, 1, 45_000);
        let mut s = session(driver(vec![gpu]));
        let info = s.sample(false).unwrap().devices[0].info.clone();
        assert_eq!(info.name, "NVIDIA GPU 0");
        assert_eq!(info.pci, "nvml0");
        assert_eq!(info.pci_device_id, None);
        assert_eq!(info.c2c_links, Some(10));
        assert_eq!(
            info.c2c_link_bandwidth_bytes_per_second,
            Some(45_000_000_000)
        );
        // No links: no bandwidth either; a failed call: neither.
        for gpu in [
            Gpu::default()
                .field(FI_C2C_LINK_COUNT, SUCCESS, 1, 0)
                .field(FI_C2C_LINK_GET_MAX_BW, SUCCESS, 1, 45_000),
            Gpu {
                fields_call: 999,
                ..Gpu::default()
                    .field(FI_C2C_LINK_COUNT, SUCCESS, 1, 10)
                    .field(FI_C2C_LINK_GET_MAX_BW, SUCCESS, 1, 45_000)
            },
        ] {
            let mut s = session(driver(vec![gpu]));
            let info = s.sample(false).unwrap().devices[0].info.clone();
            assert_eq!(
                (info.c2c_links, info.c2c_link_bandwidth_bytes_per_second),
                (None, None)
            );
        }
    }

    #[test]
    fn a_sample_reads_every_live_value() {
        let mut s = session(driver(vec![full_gpu()]));
        let d = s.sample(false).unwrap().devices.remove(0);
        assert_eq!(
            (d.gpu_usage_percent, d.memory_busy_percent),
            (Some(87.0), Some(41.0))
        );
        assert_eq!(d.vram_total_bytes, Some(80 * GIB));
        assert_eq!(d.vram_used_bytes, Some(30 * GIB));
        assert_eq!(d.vram_reserved_bytes, Some(80 * GIB / 100));
        assert_eq!(d.temperature_celsius, Some(61.0));
        assert_eq!(d.memory_temperature_celsius, Some(70.0));
        assert_eq!((d.power_w, d.power_limit_w), (Some(412.5), Some(700.0)));
        assert_eq!(
            (d.graphics_clock_mhz, d.memory_clock_mhz),
            (Some(1755), Some(2619))
        );
        assert_eq!((d.sm_clock_mhz, d.fan_speed_percent), (None, None));
        assert_eq!(d.performance_state, Some(0));
        assert_eq!(d.clock_event_reasons, Some(0x4));
        assert_eq!(
            (d.encoder_usage_percent, d.decoder_usage_percent),
            (Some(12.0), None)
        );
        assert_eq!((d.pcie_generation, d.pcie_width), (Some(5), Some(16)));
        assert_eq!(d.error, None);
        // Not detailed: no processes, no NVLink traffic.
        assert!(d.processes.is_empty());
        assert_eq!(d.nvlink_tx_kib_total, None);
    }

    #[test]
    fn an_unsupported_query_is_dropped_and_a_failing_one_is_retried() {
        let gpu = full_gpu()
            .answer("nvmlDeviceGetUtilizationRates", 15, 0, 0)
            .answer("nvmlDeviceGetPowerUsage", 4, 0, 0);
        let mut s = session(driver(vec![gpu]));
        let d = s.sample(false).unwrap().devices.remove(0);
        assert_eq!(d.gpu_usage_percent, None);
        assert!(
            d.error
                .as_deref()
                .unwrap()
                .starts_with("utilisation query failed")
        );
        assert_eq!(d.power_w, None);
        s.sample(false).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetUtilizationRates"), 2);
        assert_eq!(fake::calls("nvmlDeviceGetPowerUsage"), 2);
        // "Not supported" is final and is no error.
        assert_eq!(fake::calls("nvmlDeviceGetFanSpeed"), 1);
        assert_eq!(fake::calls("nvmlDeviceGetClockInfo/1"), 1);
        let gpu = full_gpu().answer("nvmlDeviceGetUtilizationRates", ERROR_NOT_SUPPORTED, 0, 0);
        let mut s = session(driver(vec![gpu]));
        assert_eq!(s.sample(false).unwrap().devices[0].error, None);
        s.sample(false).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetUtilizationRates"), 1);
    }

    #[test]
    fn memory_falls_back_to_the_first_structure_version_for_good() {
        let gpu = full_gpu()
            .answer(
                "nvmlDeviceGetMemoryInfo_v2",
                ERROR_ARGUMENT_VERSION_MISMATCH,
                0,
                0,
            )
            .ok2("nvmlDeviceGetMemoryInfo", 16 * GIB, 4 * GIB);
        let mut s = session(driver(vec![gpu]));
        for _ in 0..2 {
            let d = s.sample(false).unwrap().devices.remove(0);
            assert_eq!(
                (d.vram_total_bytes, d.vram_used_bytes),
                (Some(16 * GIB), Some(4 * GIB))
            );
            assert_eq!(d.vram_reserved_bytes, None);
        }
        assert_eq!(fake::calls("nvmlDeviceGetMemoryInfo_v2"), 1);
        // With the second version answering, the first is never asked.
        let gpu = full_gpu().ok2("nvmlDeviceGetMemoryInfo", 16 * GIB, 4 * GIB);
        session(driver(vec![gpu])).sample(false).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetMemoryInfo"), 0);
    }

    #[test]
    fn out_of_range_states_and_absent_memory_temperatures_are_not_reported() {
        let gpu =
            full_gpu()
                .ok("nvmlDeviceGetPerformanceState", 32)
                .field(FI_MEMORY_TEMP, SUCCESS, 1, 0);
        let d = session(driver(vec![gpu]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.performance_state, None);
        assert_eq!(d.memory_temperature_celsius, None);
        let gpu = Gpu {
            fields_call: ERROR_NOT_SUPPORTED,
            ..full_gpu()
        };
        let mut s = session(driver(vec![gpu]));
        assert_eq!(
            s.sample(false).unwrap().devices[0].memory_temperature_celsius,
            None
        );
    }

    #[test]
    fn configuration_and_health_are_read_every_periodic_refresh() {
        let mut s = session(driver(vec![full_gpu()]));
        let d = s.sample(false).unwrap().devices.remove(0);
        assert_eq!(d.config.persistence_mode, Some(true));
        assert_eq!(d.config.compute_mode, Some("exclusive_process"));
        assert_eq!(
            (d.config.mig_mode, d.config.ecc_mode),
            (Some(false), Some(true))
        );
        assert_eq!(d.config.nvlink_links_active, Some(3));
        assert_eq!(d.health.ecc_corrected_volatile_total, Some(2));
        assert_eq!(d.health.pcie_replays_total, Some(5));
        assert_eq!(d.health.remapping_pending, Some(false));
        assert_eq!(d.health.energy_mj_total, Some(9_000_000));
        for _ in 1..PERIODIC_REFRESH_SAMPLES {
            s.sample(false).unwrap();
        }
        assert_eq!(fake::calls("nvmlDeviceGetPersistenceMode"), 1);
        s.sample(false).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetPersistenceMode"), 2);
        assert_eq!(fake::calls("nvmlDeviceGetTotalEnergyConsumption"), 2);
    }

    #[test]
    fn every_health_field_lands_in_its_place() {
        let mut gpu = full_gpu();
        for (i, id) in [
            FI_ECC_SBE_VOL_TOTAL,
            FI_ECC_DBE_VOL_TOTAL,
            FI_ECC_SBE_AGG_TOTAL,
            FI_ECC_DBE_AGG_TOTAL,
            FI_REMAPPED_COR,
            FI_REMAPPED_UNC,
            FI_PCIE_REPLAY_COUNTER,
        ]
        .into_iter()
        .enumerate()
        {
            gpu = gpu.field(id, SUCCESS, 3, 10 + i as u64);
        }
        let gpu =
            gpu.field(FI_REMAPPED_PENDING, SUCCESS, 1, 1)
                .field(FI_REMAPPED_FAILURE, SUCCESS, 1, 0);
        let h = session(driver(vec![gpu]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0)
            .health;
        assert_eq!(
            [
                h.ecc_corrected_volatile_total,
                h.ecc_uncorrected_volatile_total,
                h.ecc_corrected_aggregate_total,
                h.ecc_uncorrected_aggregate_total,
                h.remapped_rows_corrected_total,
                h.remapped_rows_uncorrected_total,
                h.pcie_replays_total,
            ],
            [10, 11, 12, 13, 14, 15, 16].map(Some)
        );
        assert_eq!(
            (h.remapping_pending, h.remapping_failed),
            (Some(true), Some(false))
        );
    }

    #[test]
    fn identity_needs_both_the_call_and_the_field_to_succeed() {
        let gpu = Gpu::default().field(FI_C2C_LINK_COUNT, 4, 1, 10).field(
            FI_NVLINK_LINK_COUNT,
            SUCCESS,
            1,
            6,
        );
        let info = session(driver(vec![gpu])).sample(false).unwrap().devices[0]
            .info
            .clone();
        assert_eq!((info.c2c_links, info.nvlink_links), (None, Some(6)));
        let gpu = Gpu {
            fields_call: 999,
            ..Gpu::default().field(FI_NVLINK_LINK_COUNT, SUCCESS, 1, 6)
        };
        let info = session(driver(vec![gpu])).sample(false).unwrap().devices[0]
            .info
            .clone();
        assert_eq!(info.nvlink_links, None);
    }

    #[test]
    fn a_session_shows_its_device_count() {
        let mut s = session(driver(vec![full_gpu(), full_gpu()]));
        s.sample(false).unwrap();
        assert_eq!(format!("{s:?}"), "NvmlSession { devices: 2 }");
    }

    #[test]
    fn ecc_counters_are_hidden_while_ecc_is_off() {
        let gpu = full_gpu().ok2("nvmlDeviceGetEccMode", 0, 1);
        let d = session(driver(vec![gpu]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.config.ecc_mode, Some(false));
        assert_eq!(d.health.ecc_corrected_volatile_total, None);
        assert_eq!(d.health.pcie_replays_total, Some(5));
    }

    #[test]
    fn health_needs_the_field_call_and_counts_active_links_until_one_fails() {
        let gpu = Gpu {
            fields_call: 999,
            ..full_gpu()
        };
        let d = session(driver(vec![gpu]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.health, NvidiaHealth::default());
        // A link beyond the last ends the count; any other failure voids it.
        let gpu = full_gpu().answer("nvmlDeviceGetNvLinkState/1", ERROR_INVALID_ARGUMENT, 0, 0);
        let d = session(driver(vec![gpu]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.config.nvlink_links_active, Some(1));
        let gpu = full_gpu().answer("nvmlDeviceGetNvLinkState/1", 999, 0, 0);
        let d = session(driver(vec![gpu]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.config.nvlink_links_active, None);
    }

    #[test]
    fn c2c_link_state_is_read_only_for_a_gpu_with_c2c_links() {
        let with_links = |n| {
            full_gpu().field(FI_C2C_LINK_COUNT, SUCCESS, 1, n).field(
                FI_C2C_LINK_GET_STATUS,
                SUCCESS,
                1,
                1,
            )
        };
        let d = session(driver(vec![with_links(2)]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.health.c2c_active, Some(true));
        let d = session(driver(vec![with_links(0)]))
            .sample(false)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.health.c2c_active, None);
    }

    #[test]
    fn a_detailed_sample_lists_processes_once_with_their_sm_share() {
        let mut gpu = full_gpu().ok("nvmlDeviceGetDisplayMode", 1);
        gpu.compute = vec![(100, GIB), (200, u64::MAX)];
        // 100 also renders: listed once, as compute, memory summed.
        gpu.graphics = vec![(100, GIB), (300, 2 * GIB)];
        gpu.utils = vec![(100, 40, 10), (100, 60, 20), (300, 250, 30)];
        let mut s = session(driver(vec![gpu]));
        let d = s.sample(true).unwrap().devices.remove(0);
        let procs: Vec<_> = d
            .processes
            .iter()
            .map(|p| (p.pid, p.used_memory_bytes, p.graphics, p.sm_usage_percent))
            .collect();
        assert_eq!(
            procs,
            [
                (100, Some(2 * GIB), false, Some(50.0)),
                (200, None, false, Some(0.0)),
                (300, Some(2 * GIB), true, Some(100.0)),
            ]
        );
        assert_eq!(
            (d.nvlink_tx_kib_total, d.nvlink_rx_kib_total),
            (Some(1000), Some(2000))
        );
        // Without a display the graphics list is not asked for.
        let mut gpu = full_gpu();
        gpu.graphics = vec![(300, GIB)];
        let d = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert!(d.processes.is_empty());
        assert_eq!(fake::calls("nvmlDeviceGetGraphicsRunningProcesses_v3"), 0);
        assert_eq!(fake::calls("nvmlDeviceGetProcessUtilization"), 0);
    }

    #[test]
    fn process_buffers_grow_when_the_driver_has_more() {
        let mut gpu = full_gpu();
        gpu.compute = (1..=100).map(|pid| (pid, GIB)).collect();
        gpu.utils = (1..=100).map(|pid| (pid, 10, 1)).collect();
        let d = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.processes.len(), 100);
        assert!(d.processes.iter().all(|p| p.sm_usage_percent == Some(10.0)));
        assert_eq!(fake::calls("nvmlDeviceGetComputeRunningProcesses_v3"), 2);
        assert_eq!(fake::calls("nvmlDeviceGetProcessUtilization"), 2);
    }

    #[test]
    fn a_dropped_query_is_not_asked_again() {
        let mut s = session(driver(vec![Gpu::default()]));
        for _ in 0..2 {
            let d = s.sample(true).unwrap().devices.remove(0);
            assert_eq!(d.temperature_celsius, None);
            assert_eq!(d.memory_temperature_celsius, None);
        }
        for q in [
            "nvmlDeviceGetTemperature/0",
            "nvmlDeviceGetPowerUsage",
            "nvmlDeviceGetEnforcedPowerLimit",
            "nvmlDeviceGetPerformanceState",
            "nvmlDeviceGetCurrentClocksEventReasons",
            "nvmlDeviceGetEncoderUtilization",
            "nvmlDeviceGetCurrPcieLinkGeneration",
            "nvmlDeviceGetCurrPcieLinkWidth",
            "nvmlDeviceGetMemoryInfo",
        ] {
            assert_eq!(fake::calls(q), 1, "{q}");
        }
        // Memory temperature and the health fields share one entry point:
        // once the device declined every field, a refresh asks nothing.
        let calls = fake::calls("nvmlDeviceGetFieldValues");
        for _ in 0..PERIODIC_REFRESH_SAMPLES {
            s.sample(false).unwrap();
        }
        assert_eq!(fake::calls("nvmlDeviceGetFieldValues"), calls);
    }

    #[test]
    fn energy_and_nvlink_traffic_need_their_entry_points() {
        let mut d = driver(vec![full_gpu()]);
        d.missing = vec!["nvmlDeviceGetTotalEnergyConsumption"];
        let out = session(d).sample(true).unwrap().devices.remove(0);
        assert_eq!(out.health.energy_mj_total, None);
        assert_eq!(out.health.pcie_replays_total, Some(5));
        // Traffic unsupported: dropped for good.
        let gpu = full_gpu().field(FI_NVLINK_THROUGHPUT_DATA_TX, ERROR_NOT_SUPPORTED, 0, 0);
        let mut s = session(driver(vec![gpu]));
        let out = s.sample(true).unwrap().devices.remove(0);
        assert_eq!(
            (out.nvlink_tx_kib_total, out.nvlink_rx_kib_total),
            (None, None)
        );
        let calls = fake::calls("nvmlDeviceGetFieldValues");
        s.sample(true).unwrap();
        // The second sample reads only the memory temperature.
        assert_eq!(fake::calls("nvmlDeviceGetFieldValues"), calls + 1);
        // One direction failing leaves the other.
        let gpu = full_gpu().field(FI_NVLINK_THROUGHPUT_DATA_RX, 4, 0, 0);
        let out = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(
            (out.nvlink_tx_kib_total, out.nvlink_rx_kib_total),
            (Some(1000), None)
        );
        // A call that fails after the links were counted reports nothing.
        let mut s = session(driver(vec![full_gpu()]));
        s.sample(false).unwrap();
        fake::change(|d| d.gpus[0].fields_call = 999);
        let out = s.sample(true).unwrap().devices.remove(0);
        assert_eq!(out.info.nvlink_links, Some(4));
        assert_eq!(out.nvlink_tx_kib_total, None);
    }

    #[test]
    fn a_list_that_fits_takes_one_call() {
        let mut gpu = full_gpu();
        gpu.compute = (1..=60).map(|pid| (pid, GIB)).collect();
        gpu.utils = (1..=60).map(|pid| (pid, 10, 1)).collect();
        let d = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.processes.len(), 60);
        assert_eq!(fake::calls("nvmlDeviceGetComputeRunningProcesses_v3"), 1);
        assert_eq!(fake::calls("nvmlDeviceGetProcessUtilization"), 1);
    }

    #[test]
    fn process_lists_stop_at_their_bound_and_only_unsupported_drops_them() {
        let mut gpu = full_gpu();
        gpu.compute = (1..=5000).map(|pid| (pid, GIB)).collect();
        let d = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert!(d.processes.is_empty());
        assert_eq!(fake::calls("nvmlDeviceGetComputeRunningProcesses_v3"), 2);
        let mut gpu = full_gpu();
        gpu.compute = vec![(100, GIB)];
        gpu.utils = (1..=5000).map(|pid| (pid, 10, 1)).collect();
        let d = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.processes[0].sm_usage_percent, None);
        // A failed listing is transient: nothing now, asked again later.
        let mut gpu = full_gpu();
        gpu.compute = vec![(100, GIB)];
        gpu.compute_call = Some(999);
        let mut s = session(driver(vec![gpu]));
        assert!(s.sample(true).unwrap().devices[0].processes.is_empty());
        s.sample(true).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetComputeRunningProcesses_v3"), 2);
        let mut gpu = full_gpu();
        gpu.compute_call = Some(ERROR_NOT_SUPPORTED);
        let mut s = session(driver(vec![gpu]));
        s.sample(true).unwrap();
        s.sample(true).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetComputeRunningProcesses_v3"), 1);
    }

    #[test]
    fn utilisation_without_samples_or_with_a_short_answer() {
        let mut gpu = full_gpu();
        gpu.compute = vec![(100, GIB)];
        let d = session(driver(vec![gpu.clone()]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.processes[0].sm_usage_percent, Some(0.0));
        // "Insufficient size" without a larger count is a failure.
        gpu.utils_call = Some(ERROR_INSUFFICIENT_SIZE);
        let d = session(driver(vec![gpu]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.processes[0].sm_usage_percent, None);
    }

    #[test]
    fn memory_has_no_value_when_both_versions_fail() {
        let gpu = full_gpu().answer("nvmlDeviceGetMemoryInfo_v2", 999, 0, 0);
        let mut d = driver(vec![gpu]);
        d.missing = vec!["nvmlDeviceGetMemoryInfo"];
        let out = session(d).sample(false).unwrap().devices.remove(0);
        assert_eq!((out.vram_total_bytes, out.vram_used_bytes), (None, None));
    }

    #[test]
    fn no_new_utilisation_samples_means_idle_and_unsupported_means_unknown() {
        let mut gpu = full_gpu();
        gpu.compute = vec![(100, GIB)];
        gpu.utils_call = Some(ERROR_NOT_FOUND);
        let d = session(driver(vec![gpu.clone()]))
            .sample(true)
            .unwrap()
            .devices
            .remove(0);
        assert_eq!(d.processes[0].sm_usage_percent, Some(0.0));
        gpu.utils_call = Some(ERROR_NOT_SUPPORTED);
        let mut s = session(driver(vec![gpu]));
        assert_eq!(
            s.sample(true).unwrap().devices[0].processes[0].sm_usage_percent,
            None
        );
        s.sample(true).unwrap();
        assert_eq!(fake::calls("nvmlDeviceGetProcessUtilization"), 1);
    }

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
        assert_eq!(fv(0, 42.9f64.to_bits()).as_u64(), Some(42));
        assert_eq!(fv(0, f64::NAN.to_bits()).as_u64(), None);
        assert_eq!(fv(0, (-1.0f64).to_bits()).as_u64(), None);
        assert_eq!(fv(4, (-1i64) as u64).as_u64(), None);
        assert_eq!(fv(4, 1 << 40).as_u64(), Some(1 << 40));
        // A signed int lives in the low 32 bits.
        assert_eq!(fv(5, 0xffff_ffff_0000_0007).as_u64(), Some(7));
        assert_eq!(fv(5, 0x8000_0000).as_u64(), None);
        assert_eq!(fv(6, 0xffff_1234).as_u64(), Some(0x1234));
        assert_eq!(fv(2, 1 << 40).as_u64(), Some(1 << 40));
        assert_eq!(fv(9, 1).as_u64(), None);
    }

    #[test]
    fn unsupported_queries_are_dropped_for_good() {
        let mut query = Some(());
        assert_eq!(keep(&mut query, 4, 1), None, "no permission is transient");
        assert!(query.is_some());
        assert_eq!(keep(&mut query, SUCCESS, 1), Some(1));
        assert_eq!(keep(&mut query, ERROR_NOT_SUPPORTED, 1), None);
        assert!(query.is_none());
    }
}
