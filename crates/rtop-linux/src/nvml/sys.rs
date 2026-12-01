// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for reading accelerator
// telemetry without stalling the driver for its clients. If your team needs
// expertise in GPU driver interfaces then you can procure our services by
// sending an email to info@swedishembedded.com.

//! The part of `nvml.h` rtop uses: return codes, field ids, structure
//! layouts and the entry points, resolved by name at runtime.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

use super::error_name;

pub(super) type Device = *mut c_void;
pub(super) type Ret = c_int;

pub(super) const SUCCESS: Ret = 0;
pub(super) const ERROR_INVALID_ARGUMENT: Ret = 2;
pub(super) const ERROR_NOT_SUPPORTED: Ret = 3;
pub(super) const ERROR_NOT_FOUND: Ret = 6;
pub(super) const ERROR_INSUFFICIENT_SIZE: Ret = 7;
pub(super) const ERROR_FUNCTION_NOT_FOUND: Ret = 13;
pub(super) const ERROR_ARGUMENT_VERSION_MISMATCH: Ret = 25;

pub(super) const CLOCK_GRAPHICS: c_int = 0;
pub(super) const CLOCK_SM: c_int = 1;
pub(super) const CLOCK_MEM: c_int = 2;
pub(super) const CLOCK_VIDEO: c_int = 3;

/// Field ids from nvml.h (`NVML_FI_DEV_*`).
pub(super) const FI_ECC_SBE_VOL_TOTAL: u32 = 3;
pub(super) const FI_ECC_DBE_VOL_TOTAL: u32 = 4;
pub(super) const FI_ECC_SBE_AGG_TOTAL: u32 = 5;
pub(super) const FI_ECC_DBE_AGG_TOTAL: u32 = 6;
pub(super) const FI_MEMORY_TEMP: u32 = 82;
pub(super) const FI_NVLINK_LINK_COUNT: u32 = 91;
pub(super) const FI_PCIE_REPLAY_COUNTER: u32 = 94;
pub(super) const FI_REMAPPED_COR: u32 = 142;
pub(super) const FI_REMAPPED_UNC: u32 = 143;
pub(super) const FI_REMAPPED_PENDING: u32 = 144;
pub(super) const FI_REMAPPED_FAILURE: u32 = 145;
pub(super) const FI_NVLINK_THROUGHPUT_DATA_TX: u32 = 138;
pub(super) const FI_NVLINK_THROUGHPUT_DATA_RX: u32 = 139;
pub(super) const FI_C2C_LINK_COUNT: u32 = 170;
pub(super) const FI_C2C_LINK_GET_STATUS: u32 = 171;
pub(super) const FI_C2C_LINK_GET_MAX_BW: u32 = 172;
/// `scopeId` meaning "all links".
pub(super) const SCOPE_ALL_LINKS: u32 = u32::MAX;
/// Error counters, read in one batch per periodic refresh.
pub(super) const HEALTH_FIELDS: [u32; 10] = [
    FI_C2C_LINK_GET_STATUS,
    FI_PCIE_REPLAY_COUNTER,
    FI_ECC_SBE_VOL_TOTAL,
    FI_ECC_DBE_VOL_TOTAL,
    FI_ECC_SBE_AGG_TOTAL,
    FI_ECC_DBE_AGG_TOTAL,
    FI_REMAPPED_COR,
    FI_REMAPPED_UNC,
    FI_REMAPPED_PENDING,
    FI_REMAPPED_FAILURE,
];

/// Upper bound on processes listed per GPU and kind.
pub(super) const MAX_PROCESSES: usize = 4096;

#[repr(C)]
#[derive(Default)]
pub(super) struct Utilization {
    pub(super) gpu: c_uint,
    pub(super) memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Memory {
    pub(super) total: u64,
    pub(super) free: u64,
    pub(super) used: u64,
}

/// `nvmlMemory_v2_t`; `used` excludes `reserved`.
#[repr(C)]
#[derive(Default)]
pub(super) struct MemoryV2 {
    pub(super) version: c_uint,
    pub(super) total: u64,
    pub(super) reserved: u64,
    pub(super) free: u64,
    pub(super) used: u64,
}

/// `nvmlMemory_v2` = `sizeof(nvmlMemory_v2_t) | 2 << 24`.
pub(super) const MEMORY_V2: c_uint = std::mem::size_of::<MemoryV2>() as c_uint | (2 << 24);

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct ProcessInfo {
    pub(super) pid: c_uint,
    pub(super) used_gpu_memory: u64,
    pub(super) gpu_instance_id: c_uint,
    pub(super) compute_instance_id: c_uint,
}

/// `nvmlPciInfo_t` (v3): legacy bus id, then domain/bus/device.
#[repr(C)]
pub(super) struct PciInfo {
    pub(super) bus_id_legacy: [c_char; 16],
    pub(super) domain: c_uint,
    pub(super) bus: c_uint,
    pub(super) device: c_uint,
    pub(super) pci_device_id: c_uint,
    pub(super) pci_sub_system_id: c_uint,
    pub(super) bus_id: [c_char; 32],
}

/// `nvmlProcessUtilizationSample_t`.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct ProcessUtilization {
    pub(super) pid: c_uint,
    pub(super) timestamp_us: u64,
    pub(super) sm: c_uint,
    pub(super) memory: c_uint,
    pub(super) encoder: c_uint,
    pub(super) decoder: c_uint,
}

/// `nvmlFieldValue_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct FieldValue {
    pub(super) field_id: c_uint,
    pub(super) scope_id: c_uint,
    pub(super) timestamp: i64,
    pub(super) latency_usec: i64,
    pub(super) value_type: c_uint,
    pub(super) nvml_return: Ret,
    /// `nvmlValue_t` union; interpreted through `value_type`.
    pub(super) value: u64,
}

impl FieldValue {
    pub(super) fn new(id: u32) -> Self {
        FieldValue {
            field_id: id,
            ..Default::default()
        }
    }

    pub(super) fn as_u64(&self) -> Option<u64> {
        let v = self.value;
        match self.value_type {
            // double
            0 => {
                let d = f64::from_bits(v);
                (d.is_finite() && d >= 0.0).then_some(d as u64)
            }
            // unsigned int
            1 => Some(v & 0xffff_ffff),
            // unsigned long / unsigned long long
            2 | 3 => Some(v),
            // signed long long
            4 => u64::try_from(v as i64).ok(),
            // signed int
            5 => u64::try_from(v as u32 as i32).ok(),
            // unsigned short
            6 => Some(v & 0xffff),
            _ => None,
        }
    }
}

pub(super) type Fn0<A> = unsafe extern "C" fn(Device, *mut A) -> Ret;
pub(super) type Fn2<A, B> = unsafe extern "C" fn(Device, *mut A, *mut B) -> Ret;
pub(super) type FnArg<A> = unsafe extern "C" fn(Device, c_int, *mut A) -> Ret;
pub(super) type FnStr = unsafe extern "C" fn(Device, *mut c_char, c_uint) -> Ret;
pub(super) type FnProcs = unsafe extern "C" fn(Device, *mut c_uint, *mut ProcessInfo) -> Ret;
pub(super) type FnFields = unsafe extern "C" fn(Device, c_int, *mut FieldValue) -> Ret;
pub(super) type FnProcessUtil =
    unsafe extern "C" fn(Device, *mut ProcessUtilization, *mut c_uint, u64) -> Ret;

/// Resolved entry points. Only identity is mandatory; everything else
/// is optional so an older driver still yields what it supports.
pub(super) struct Fns {
    pub(super) count: unsafe extern "C" fn(*mut c_uint) -> Ret,
    pub(super) handle: unsafe extern "C" fn(c_uint, *mut Device) -> Ret,
    pub(super) name: FnStr,
    pub(super) pci: Fn0<PciInfo>,
    pub(super) driver_version: Option<unsafe extern "C" fn(*mut c_char, c_uint) -> Ret>,
    pub(super) nvml_version: Option<unsafe extern "C" fn(*mut c_char, c_uint) -> Ret>,
    pub(super) cuda_version: Option<unsafe extern "C" fn(*mut c_int) -> Ret>,
    pub(super) uuid: Option<FnStr>,
    pub(super) serial: Option<FnStr>,
    pub(super) vbios: Option<FnStr>,
    pub(super) part_number: Option<FnStr>,
    pub(super) architecture: Option<Fn0<c_uint>>,
    pub(super) compute_capability: Option<Fn2<c_int, c_int>>,
    pub(super) cores: Option<Fn0<c_uint>>,
    pub(super) bus_width: Option<Fn0<c_uint>>,
    pub(super) max_clock: Option<FnArg<c_uint>>,
    pub(super) max_pcie_gen: Option<Fn0<c_uint>>,
    pub(super) max_pcie_width: Option<Fn0<c_uint>>,
    pub(super) temp_threshold: Option<FnArg<c_uint>>,
    pub(super) power_constraints: Option<Fn2<c_uint, c_uint>>,
    pub(super) power_default: Option<Fn0<c_uint>>,
    pub(super) display_mode: Option<Fn0<c_int>>,
    pub(super) persistence: Option<Fn0<c_int>>,
    pub(super) compute_mode: Option<Fn0<c_int>>,
    pub(super) mig_mode: Option<Fn2<c_uint, c_uint>>,
    pub(super) ecc_mode: Option<Fn2<c_int, c_int>>,
    pub(super) nvlink_state: Option<unsafe extern "C" fn(Device, c_uint, *mut c_int) -> Ret>,
    pub(super) util: Option<Fn0<Utilization>>,
    pub(super) memory_v2: Option<Fn0<MemoryV2>>,
    pub(super) memory: Option<Fn0<Memory>>,
    pub(super) temperature: Option<FnArg<c_uint>>,
    pub(super) power: Option<Fn0<c_uint>>,
    pub(super) power_limit: Option<Fn0<c_uint>>,
    pub(super) fan: Option<Fn0<c_uint>>,
    pub(super) clock: Option<FnArg<c_uint>>,
    pub(super) pstate: Option<Fn0<c_int>>,
    pub(super) clock_events: Option<Fn0<u64>>,
    pub(super) encoder: Option<Fn2<c_uint, c_uint>>,
    pub(super) decoder: Option<Fn2<c_uint, c_uint>>,
    pub(super) pcie_gen: Option<Fn0<c_uint>>,
    pub(super) pcie_width: Option<Fn0<c_uint>>,
    pub(super) fields: Option<FnFields>,
    pub(super) brand: Option<Fn0<c_uint>>,
    pub(super) numa_node: Option<Fn0<c_uint>>,
    pub(super) gsp_version: Option<unsafe extern "C" fn(Device, *mut c_char) -> Ret>,
    pub(super) inforom: Option<FnStr>,
    pub(super) board_id: Option<Fn0<c_uint>>,
    pub(super) boost_clock: Option<FnArg<c_uint>>,
    pub(super) energy: Option<Fn0<u64>>,
    pub(super) compute_procs: Option<FnProcs>,
    pub(super) graphics_procs: Option<FnProcs>,
    pub(super) process_util: Option<FnProcessUtil>,
}

/// Resolves `name` through `lookup` as a function pointer of type `T`.
///
/// # Safety
/// `T` must be the function pointer type `name` has in nvml.h.
unsafe fn sym<T: Copy>(lookup: &dyn Fn(&CStr) -> *mut c_void, name: &CStr) -> Option<T> {
    let p = lookup(name);
    // SAFETY: `T` is a function pointer type of the same size as `p`.
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

impl Fns {
    /// Initialises NVML and resolves its entry points through `lookup`.
    ///
    /// # Safety
    /// Every symbol `lookup` returns must have its nvml.h prototype.
    pub(super) unsafe fn resolve(lookup: &dyn Fn(&CStr) -> *mut c_void) -> Result<Fns, String> {
        // SAFETY: the caller vouches for the prototypes.
        unsafe {
            let init: unsafe extern "C" fn() -> Ret =
                sym(lookup, c"nvmlInit_v2").ok_or("nvmlInit_v2 missing")?;
            let r = init();
            if r != SUCCESS {
                return Err(format!("nvmlInit_v2 failed: {} ({r})", error_name(r)));
            }
            Ok(Fns {
                count: sym(lookup, c"nvmlDeviceGetCount_v2")
                    .ok_or("nvmlDeviceGetCount_v2 missing")?,
                handle: sym(lookup, c"nvmlDeviceGetHandleByIndex_v2")
                    .ok_or("nvmlDeviceGetHandleByIndex_v2 missing")?,
                name: sym(lookup, c"nvmlDeviceGetName").ok_or("nvmlDeviceGetName missing")?,
                pci: sym(lookup, c"nvmlDeviceGetPciInfo_v3")
                    .ok_or("nvmlDeviceGetPciInfo_v3 missing")?,
                driver_version: sym(lookup, c"nvmlSystemGetDriverVersion"),
                nvml_version: sym(lookup, c"nvmlSystemGetNVMLVersion"),
                cuda_version: sym(lookup, c"nvmlSystemGetCudaDriverVersion_v2"),
                uuid: sym(lookup, c"nvmlDeviceGetUUID"),
                serial: sym(lookup, c"nvmlDeviceGetSerial"),
                vbios: sym(lookup, c"nvmlDeviceGetVbiosVersion"),
                part_number: sym(lookup, c"nvmlDeviceGetBoardPartNumber"),
                architecture: sym(lookup, c"nvmlDeviceGetArchitecture"),
                compute_capability: sym(lookup, c"nvmlDeviceGetCudaComputeCapability"),
                cores: sym(lookup, c"nvmlDeviceGetNumGpuCores"),
                bus_width: sym(lookup, c"nvmlDeviceGetMemoryBusWidth"),
                max_clock: sym(lookup, c"nvmlDeviceGetMaxClockInfo"),
                max_pcie_gen: sym(lookup, c"nvmlDeviceGetMaxPcieLinkGeneration"),
                max_pcie_width: sym(lookup, c"nvmlDeviceGetMaxPcieLinkWidth"),
                temp_threshold: sym(lookup, c"nvmlDeviceGetTemperatureThreshold"),
                power_constraints: sym(lookup, c"nvmlDeviceGetPowerManagementLimitConstraints"),
                power_default: sym(lookup, c"nvmlDeviceGetPowerManagementDefaultLimit"),
                display_mode: sym(lookup, c"nvmlDeviceGetDisplayMode"),
                persistence: sym(lookup, c"nvmlDeviceGetPersistenceMode"),
                compute_mode: sym(lookup, c"nvmlDeviceGetComputeMode"),
                mig_mode: sym(lookup, c"nvmlDeviceGetMigMode"),
                ecc_mode: sym(lookup, c"nvmlDeviceGetEccMode"),
                nvlink_state: sym(lookup, c"nvmlDeviceGetNvLinkState"),
                util: sym(lookup, c"nvmlDeviceGetUtilizationRates"),
                memory_v2: sym(lookup, c"nvmlDeviceGetMemoryInfo_v2"),
                memory: sym(lookup, c"nvmlDeviceGetMemoryInfo"),
                temperature: sym(lookup, c"nvmlDeviceGetTemperature"),
                power: sym(lookup, c"nvmlDeviceGetPowerUsage"),
                power_limit: sym(lookup, c"nvmlDeviceGetEnforcedPowerLimit"),
                fan: sym(lookup, c"nvmlDeviceGetFanSpeed"),
                clock: sym(lookup, c"nvmlDeviceGetClockInfo"),
                pstate: sym(lookup, c"nvmlDeviceGetPerformanceState"),
                clock_events: sym(lookup, c"nvmlDeviceGetCurrentClocksEventReasons")
                    .or_else(|| sym(lookup, c"nvmlDeviceGetCurrentClocksThrottleReasons")),
                encoder: sym(lookup, c"nvmlDeviceGetEncoderUtilization"),
                decoder: sym(lookup, c"nvmlDeviceGetDecoderUtilization"),
                pcie_gen: sym(lookup, c"nvmlDeviceGetCurrPcieLinkGeneration"),
                pcie_width: sym(lookup, c"nvmlDeviceGetCurrPcieLinkWidth"),
                fields: sym(lookup, c"nvmlDeviceGetFieldValues"),
                brand: sym(lookup, c"nvmlDeviceGetBrand"),
                numa_node: sym(lookup, c"nvmlDeviceGetNumaNodeId"),
                gsp_version: sym(lookup, c"nvmlDeviceGetGspFirmwareVersion"),
                inforom: sym(lookup, c"nvmlDeviceGetInforomImageVersion"),
                board_id: sym(lookup, c"nvmlDeviceGetBoardId"),
                boost_clock: sym(lookup, c"nvmlDeviceGetMaxCustomerBoostClock"),
                energy: sym(lookup, c"nvmlDeviceGetTotalEnergyConsumption"),
                compute_procs: sym(lookup, c"nvmlDeviceGetComputeRunningProcesses_v3")
                    .or_else(|| sym(lookup, c"nvmlDeviceGetComputeRunningProcesses_v2")),
                graphics_procs: sym(lookup, c"nvmlDeviceGetGraphicsRunningProcesses_v3")
                    .or_else(|| sym(lookup, c"nvmlDeviceGetGraphicsRunningProcesses_v2")),
                process_util: sym(lookup, c"nvmlDeviceGetProcessUtilization"),
            })
        }
    }
}
