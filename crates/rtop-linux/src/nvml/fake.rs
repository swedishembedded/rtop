// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for testing hardware telemetry
// without the hardware for its clients. If your team needs expertise in
// driver test doubles then you can procure our services by sending an email
// to info@swedishembedded.com.

//! A scripted stand-in for `libnvidia-ml`: every entry point the session
//! resolves answers from the calling thread's [`Driver`], so tests run in
//! parallel. A query the script does not answer reports "not supported",
//! as an older device does, and every call is counted.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

use super::sys::*;

/// One scripted GPU.
#[derive(Debug, Clone, Default)]
pub(super) struct Gpu {
    /// What opening its handle returns.
    pub open: Ret,
    /// Return code and values per entry point; an entry point taking an
    /// argument (clock kind, threshold, sensor, link) is keyed `name/arg`.
    pub answers: HashMap<String, (Ret, u64, u64)>,
    pub strings: HashMap<&'static str, &'static str>,
    /// Domain, bus, device, device id, subsystem id.
    pub pci: Option<[u32; 5]>,
    /// What one call of `nvmlDeviceGetFieldValues` returns.
    pub fields_call: Ret,
    /// Per field id: its return code, value type and raw value.
    pub fields: HashMap<u32, (Ret, u32, u64)>,
    /// Compute and graphics processes: pid and used memory.
    pub compute: Vec<(u32, u64)>,
    /// Overrides what listing compute processes returns.
    pub compute_call: Option<Ret>,
    pub graphics: Vec<(u32, u64)>,
    /// Process utilisation samples: pid, SM %, timestamp (us); `utils_call`
    /// overrides the return code (e.g. "not found": no new samples).
    pub utils: Vec<(u32, u32, u64)>,
    pub utils_call: Option<Ret>,
}

impl Gpu {
    pub fn answer(mut self, key: &str, r: Ret, a: u64, b: u64) -> Self {
        self.answers.insert(key.to_owned(), (r, a, b));
        self
    }

    pub fn ok(self, key: &str, a: u64) -> Self {
        self.answer(key, SUCCESS, a, 0)
    }

    pub fn ok2(self, key: &str, a: u64, b: u64) -> Self {
        self.answer(key, SUCCESS, a, b)
    }

    pub fn text(mut self, key: &'static str, s: &'static str) -> Self {
        self.strings.insert(key, s);
        self
    }

    pub fn field(mut self, id: u32, r: Ret, value_type: u32, value: u64) -> Self {
        self.fields.insert(id, (r, value_type, value));
        self
    }
}

/// The scripted driver of one thread.
#[derive(Debug, Clone, Default)]
pub(super) struct Driver {
    pub init: Ret,
    pub count: Ret,
    pub gpus: Vec<Gpu>,
    /// Entry points the library does not export.
    pub missing: Vec<&'static str>,
    pub strings: HashMap<&'static str, &'static str>,
    pub cuda: Option<c_int>,
    /// Calls per entry point (and argument).
    pub calls: HashMap<String, usize>,
}

thread_local! {
    static DRIVER: RefCell<Driver> = RefCell::new(Driver::default());
}

/// Makes `d` this thread's driver.
pub(super) fn install(d: Driver) {
    DRIVER.with_borrow_mut(|cur| *cur = d);
}

/// Changes this thread's driver, e.g. between two samples.
pub(super) fn change(f: impl FnOnce(&mut Driver)) {
    DRIVER.with_borrow_mut(f);
}

/// How often `key` was called.
pub(super) fn calls(key: &str) -> usize {
    DRIVER.with_borrow(|d| d.calls.get(key).copied().unwrap_or(0))
}

fn count_call(d: &mut Driver, key: &str) {
    *d.calls.entry(key.to_owned()).or_default() += 1;
}

/// Runs `f` on the scripted GPU behind handle `h` (its index plus one).
fn gpu<T>(h: Device, key: &str, f: impl FnOnce(&mut Gpu) -> T) -> T {
    DRIVER.with_borrow_mut(|d| {
        count_call(d, key);
        f(&mut d.gpus[h as usize - 1])
    })
}

fn answer(h: Device, key: &str) -> (Ret, u64, u64) {
    gpu(h, key, |g| {
        g.answers
            .get(key)
            .copied()
            .unwrap_or((ERROR_NOT_SUPPORTED, 0, 0))
    })
}

/// Copies `s` NUL-terminated into `buf` of `n` bytes.
unsafe fn put(s: &str, buf: *mut c_char, n: c_uint) -> Ret {
    if s.len() >= n as usize {
        return ERROR_INSUFFICIENT_SIZE;
    }
    // SAFETY: `buf` holds `n` > `s.len()` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr().cast(), buf, s.len());
        *buf.add(s.len()) = 0;
    }
    SUCCESS
}

macro_rules! one {
    ($($name:ident = $sym:literal: $t:ty),* $(,)?) => {$(
        unsafe extern "C" fn $name(h: Device, v: *mut $t) -> Ret {
            let (r, a, _) = answer(h, $sym);
            // SAFETY: the session passes a writable out-pointer.
            unsafe { *v = a as $t };
            r
        }
    )*};
}

macro_rules! two {
    ($($name:ident = $sym:literal: $t:ty),* $(,)?) => {$(
        unsafe extern "C" fn $name(h: Device, v: *mut $t, w: *mut $t) -> Ret {
            let (r, a, b) = answer(h, $sym);
            // SAFETY: the session passes writable out-pointers.
            unsafe { (*v, *w) = (a as $t, b as $t) };
            r
        }
    )*};
}

macro_rules! with_arg {
    ($($name:ident = $sym:literal: $a:ty),* $(,)?) => {$(
        unsafe extern "C" fn $name(h: Device, arg: $a, v: *mut c_uint) -> Ret {
            let (r, a, _) = answer(h, &format!("{}/{arg}", $sym));
            // SAFETY: the session passes a writable out-pointer.
            unsafe { *v = a as c_uint };
            r
        }
    )*};
}

macro_rules! text {
    ($($name:ident = $sym:literal),* $(,)?) => {$(
        unsafe extern "C" fn $name(h: Device, buf: *mut c_char, n: c_uint) -> Ret {
            match gpu(h, $sym, |g| g.strings.get($sym).copied()) {
                // SAFETY: the session passes a buffer of `n` bytes.
                Some(s) => unsafe { put(s, buf, n) },
                None => ERROR_NOT_SUPPORTED,
            }
        }
    )*};
}

one!(
    architecture = "nvmlDeviceGetArchitecture": c_uint,
    num_gpu_cores = "nvmlDeviceGetNumGpuCores": c_uint,
    memory_bus_width = "nvmlDeviceGetMemoryBusWidth": c_uint,
    max_pcie_link_generation = "nvmlDeviceGetMaxPcieLinkGeneration": c_uint,
    max_pcie_link_width = "nvmlDeviceGetMaxPcieLinkWidth": c_uint,
    power_management_default_limit = "nvmlDeviceGetPowerManagementDefaultLimit": c_uint,
    power_usage = "nvmlDeviceGetPowerUsage": c_uint,
    enforced_power_limit = "nvmlDeviceGetEnforcedPowerLimit": c_uint,
    fan_speed = "nvmlDeviceGetFanSpeed": c_uint,
    curr_pcie_link_generation = "nvmlDeviceGetCurrPcieLinkGeneration": c_uint,
    curr_pcie_link_width = "nvmlDeviceGetCurrPcieLinkWidth": c_uint,
    brand = "nvmlDeviceGetBrand": c_uint,
    numa_node_id = "nvmlDeviceGetNumaNodeId": c_uint,
    board_id = "nvmlDeviceGetBoardId": c_uint,
    display_mode = "nvmlDeviceGetDisplayMode": c_int,
    persistence_mode = "nvmlDeviceGetPersistenceMode": c_int,
    compute_mode = "nvmlDeviceGetComputeMode": c_int,
    performance_state = "nvmlDeviceGetPerformanceState": c_int,
    current_clocks_event_reasons = "nvmlDeviceGetCurrentClocksEventReasons": u64,
    total_energy_consumption = "nvmlDeviceGetTotalEnergyConsumption": u64,
);

two!(
    power_management_limit_constraints = "nvmlDeviceGetPowerManagementLimitConstraints": c_uint,
    mig_mode = "nvmlDeviceGetMigMode": c_uint,
    encoder_utilization = "nvmlDeviceGetEncoderUtilization": c_uint,
    decoder_utilization = "nvmlDeviceGetDecoderUtilization": c_uint,
    cuda_compute_capability = "nvmlDeviceGetCudaComputeCapability": c_int,
    ecc_mode = "nvmlDeviceGetEccMode": c_int,
);

with_arg!(
    max_clock_info = "nvmlDeviceGetMaxClockInfo": c_int,
    temperature_threshold = "nvmlDeviceGetTemperatureThreshold": c_int,
    temperature = "nvmlDeviceGetTemperature": c_int,
    clock_info = "nvmlDeviceGetClockInfo": c_int,
    max_customer_boost_clock = "nvmlDeviceGetMaxCustomerBoostClock": c_int,
);

text!(
    device_name = "nvmlDeviceGetName",
    uuid = "nvmlDeviceGetUUID",
    serial = "nvmlDeviceGetSerial",
    vbios_version = "nvmlDeviceGetVbiosVersion",
    board_part_number = "nvmlDeviceGetBoardPartNumber",
    inforom_image_version = "nvmlDeviceGetInforomImageVersion",
);

unsafe extern "C" fn init() -> Ret {
    DRIVER.with_borrow_mut(|d| {
        count_call(d, "nvmlInit_v2");
        d.init
    })
}

unsafe extern "C" fn count(n: *mut c_uint) -> Ret {
    DRIVER.with_borrow_mut(|d| {
        count_call(d, "nvmlDeviceGetCount_v2");
        // SAFETY: the session passes a writable out-pointer.
        unsafe { *n = d.gpus.len() as c_uint };
        d.count
    })
}

unsafe extern "C" fn handle(i: c_uint, h: *mut Device) -> Ret {
    DRIVER.with_borrow_mut(|d| {
        count_call(d, "nvmlDeviceGetHandleByIndex_v2");
        // SAFETY: the session passes a writable out-pointer.
        unsafe { *h = (i as usize + 1) as Device };
        d.gpus[i as usize].open
    })
}

unsafe fn system_text(key: &'static str, buf: *mut c_char, n: c_uint) -> Ret {
    let s = DRIVER.with_borrow_mut(|d| {
        count_call(d, key);
        d.strings.get(key).copied()
    });
    // SAFETY: the session passes a buffer of `n` bytes.
    s.map_or(ERROR_NOT_SUPPORTED, |s| unsafe { put(s, buf, n) })
}

unsafe extern "C" fn driver_version(buf: *mut c_char, n: c_uint) -> Ret {
    // SAFETY: forwarded from the session.
    unsafe { system_text("nvmlSystemGetDriverVersion", buf, n) }
}

unsafe extern "C" fn nvml_version(buf: *mut c_char, n: c_uint) -> Ret {
    // SAFETY: forwarded from the session.
    unsafe { system_text("nvmlSystemGetNVMLVersion", buf, n) }
}

unsafe extern "C" fn cuda_version(v: *mut c_int) -> Ret {
    DRIVER.with_borrow_mut(|d| {
        count_call(d, "nvmlSystemGetCudaDriverVersion_v2");
        match d.cuda {
            // SAFETY: the session passes a writable out-pointer.
            Some(c) => unsafe {
                *v = c;
                SUCCESS
            },
            None => ERROR_NOT_SUPPORTED,
        }
    })
}

unsafe extern "C" fn pci(h: Device, p: *mut PciInfo) -> Ret {
    match gpu(h, "nvmlDeviceGetPciInfo_v3", |g| g.pci) {
        Some([domain, bus, device, id, sub]) => {
            // SAFETY: the session passes a writable, zeroed struct.
            let p = unsafe { &mut *p };
            (p.domain, p.bus, p.device) = (domain, bus, device);
            (p.pci_device_id, p.pci_sub_system_id) = (id, sub);
            SUCCESS
        }
        None => ERROR_NOT_SUPPORTED,
    }
}

unsafe extern "C" fn gsp_version(h: Device, buf: *mut c_char) -> Ret {
    match gpu(h, "nvmlDeviceGetGspFirmwareVersion", |g| {
        g.strings.get("nvmlDeviceGetGspFirmwareVersion").copied()
    }) {
        // SAFETY: NVML documents a buffer of at least 64 bytes.
        Some(s) => unsafe { put(s, buf, 64) },
        None => ERROR_NOT_SUPPORTED,
    }
}

unsafe extern "C" fn nvlink_state(h: Device, link: c_uint, v: *mut c_int) -> Ret {
    let (r, a, _) = answer(h, &format!("nvmlDeviceGetNvLinkState/{link}"));
    // SAFETY: the session passes a writable out-pointer.
    unsafe { *v = a as c_int };
    r
}

unsafe extern "C" fn util(h: Device, u: *mut Utilization) -> Ret {
    let (r, gpu_pct, mem_pct) = answer(h, "nvmlDeviceGetUtilizationRates");
    // SAFETY: the session passes a writable struct.
    unsafe { (*u).gpu = gpu_pct as c_uint };
    unsafe { (*u).memory = mem_pct as c_uint };
    r
}

unsafe extern "C" fn memory_v2(h: Device, m: *mut MemoryV2) -> Ret {
    let (r, total, used) = answer(h, "nvmlDeviceGetMemoryInfo_v2");
    // SAFETY: the session passes a writable struct with its version set.
    let m = unsafe { &mut *m };
    if m.version != MEMORY_V2 {
        return ERROR_ARGUMENT_VERSION_MISMATCH;
    }
    (m.total, m.used, m.reserved) = (total, used, total / 100);
    m.free = total - used - m.reserved;
    r
}

unsafe extern "C" fn memory(h: Device, m: *mut Memory) -> Ret {
    let (r, total, used) = answer(h, "nvmlDeviceGetMemoryInfo");
    // SAFETY: the session passes a writable struct.
    let m = unsafe { &mut *m };
    (m.total, m.used, m.free) = (total, used, total - used);
    r
}

unsafe extern "C" fn fields(h: Device, n: c_int, out: *mut FieldValue) -> Ret {
    gpu(h, "nvmlDeviceGetFieldValues", |g| {
        if g.fields_call != SUCCESS {
            return g.fields_call;
        }
        // SAFETY: the session passes `n` initialised field values.
        let out = unsafe { std::slice::from_raw_parts_mut(out, n as usize) };
        for fv in out {
            let (r, t, v) =
                g.fields
                    .get(&fv.field_id)
                    .copied()
                    .unwrap_or((ERROR_NOT_SUPPORTED, 0, 0));
            (fv.nvml_return, fv.value_type, fv.value) = (r, t, v);
        }
        SUCCESS
    })
}

/// Lists `procs` into a buffer of `*n` entries as NVML does: too small a
/// buffer gets the needed count and "insufficient size".
unsafe fn list(procs: &[(u32, u64)], n: *mut c_uint, out: *mut ProcessInfo) -> Ret {
    // SAFETY: the session passes the buffer length in `*n` and a buffer
    // of that many entries.
    unsafe {
        if procs.len() > *n as usize {
            *n = procs.len() as c_uint;
            return ERROR_INSUFFICIENT_SIZE;
        }
        *n = procs.len() as c_uint;
        for (i, &(pid, mem)) in procs.iter().enumerate() {
            *out.add(i) = ProcessInfo {
                pid,
                used_gpu_memory: mem,
                ..Default::default()
            };
        }
    }
    SUCCESS
}

unsafe extern "C" fn compute_procs(h: Device, n: *mut c_uint, out: *mut ProcessInfo) -> Ret {
    let (procs, call) = gpu(h, "nvmlDeviceGetComputeRunningProcesses_v3", |g| {
        (g.compute.clone(), g.compute_call)
    });
    // SAFETY: forwarded from the session.
    call.unwrap_or_else(|| unsafe { list(&procs, n, out) })
}

unsafe extern "C" fn graphics_procs(h: Device, n: *mut c_uint, out: *mut ProcessInfo) -> Ret {
    let procs = gpu(h, "nvmlDeviceGetGraphicsRunningProcesses_v3", |g| {
        g.graphics.clone()
    });
    // SAFETY: forwarded from the session.
    unsafe { list(&procs, n, out) }
}

unsafe extern "C" fn process_util(
    h: Device,
    out: *mut ProcessUtilization,
    n: *mut c_uint,
    _since_us: u64,
) -> Ret {
    let (samples, call) = gpu(h, "nvmlDeviceGetProcessUtilization", |g| {
        (g.utils.clone(), g.utils_call)
    });
    if let Some(r) = call {
        return r;
    }
    // SAFETY: the session passes the buffer length in `*n` and a buffer
    // of that many entries.
    unsafe {
        if samples.len() > *n as usize {
            *n = samples.len() as c_uint;
            return ERROR_INSUFFICIENT_SIZE;
        }
        *n = samples.len() as c_uint;
        for (i, &(pid, sm, ts)) in samples.iter().enumerate() {
            *out.add(i) = ProcessUtilization {
                pid,
                sm,
                timestamp_us: ts,
                ..Default::default()
            };
        }
    }
    SUCCESS
}

/// Resolves `name` to its stand-in, or null when the script leaves it out
/// (or the session asks for something the stand-in does not provide).
pub(super) fn lookup(name: &CStr) -> *mut c_void {
    let name = name.to_str().expect("entry point names are ASCII");
    if DRIVER.with_borrow(|d| d.missing.contains(&name)) {
        return std::ptr::null_mut();
    }
    macro_rules! table {
        ($($sym:literal => $f:expr),* $(,)?) => {
            match name {
                $($sym => $f as *mut c_void,)*
                _ => std::ptr::null_mut(),
            }
        };
    }
    table! {
        "nvmlInit_v2" => init as unsafe extern "C" fn() -> Ret,
        "nvmlDeviceGetCount_v2" => count as unsafe extern "C" fn(_) -> _,
        "nvmlDeviceGetHandleByIndex_v2" => handle as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetName" => device_name as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetPciInfo_v3" => pci as unsafe extern "C" fn(_, _) -> _,
        "nvmlSystemGetDriverVersion" => driver_version as unsafe extern "C" fn(_, _) -> _,
        "nvmlSystemGetNVMLVersion" => nvml_version as unsafe extern "C" fn(_, _) -> _,
        "nvmlSystemGetCudaDriverVersion_v2" => cuda_version as unsafe extern "C" fn(_) -> _,
        "nvmlDeviceGetUUID" => uuid as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetSerial" => serial as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetVbiosVersion" => vbios_version as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetBoardPartNumber" => board_part_number as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetArchitecture" => architecture as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetCudaComputeCapability" => cuda_compute_capability as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetNumGpuCores" => num_gpu_cores as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMemoryBusWidth" => memory_bus_width as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMaxClockInfo" => max_clock_info as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetMaxPcieLinkGeneration" => max_pcie_link_generation as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMaxPcieLinkWidth" => max_pcie_link_width as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetTemperatureThreshold" => temperature_threshold as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetPowerManagementLimitConstraints" => power_management_limit_constraints as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetPowerManagementDefaultLimit" => power_management_default_limit as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetDisplayMode" => display_mode as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetPersistenceMode" => persistence_mode as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetComputeMode" => compute_mode as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMigMode" => mig_mode as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetEccMode" => ecc_mode as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetNvLinkState" => nvlink_state as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetUtilizationRates" => util as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMemoryInfo_v2" => memory_v2 as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMemoryInfo" => memory as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetTemperature" => temperature as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetPowerUsage" => power_usage as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetEnforcedPowerLimit" => enforced_power_limit as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetFanSpeed" => fan_speed as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetClockInfo" => clock_info as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetPerformanceState" => performance_state as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetCurrentClocksEventReasons" => current_clocks_event_reasons as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetEncoderUtilization" => encoder_utilization as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetDecoderUtilization" => decoder_utilization as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetCurrPcieLinkGeneration" => curr_pcie_link_generation as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetCurrPcieLinkWidth" => curr_pcie_link_width as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetFieldValues" => fields as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetBrand" => brand as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetNumaNodeId" => numa_node_id as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetGspFirmwareVersion" => gsp_version as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetInforomImageVersion" => inforom_image_version as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetBoardId" => board_id as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetMaxCustomerBoostClock" => max_customer_boost_clock as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetTotalEnergyConsumption" => total_energy_consumption as unsafe extern "C" fn(_, _) -> _,
        "nvmlDeviceGetComputeRunningProcesses_v3" => compute_procs as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetGraphicsRunningProcesses_v3" => graphics_procs as unsafe extern "C" fn(_, _, _) -> _,
        "nvmlDeviceGetProcessUtilization" => process_util as unsafe extern "C" fn(_, _, _, _) -> _,
    }
}
