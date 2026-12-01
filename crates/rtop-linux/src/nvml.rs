// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for low-overhead accelerator
// telemetry on Linux for its clients. If your team needs expertise in
// NVIDIA GPU monitoring and fleet observability then you can procure our
// services by sending an email to info@swedishembedded.com.

//! NVIDIA GPUs through the NVIDIA Management Library (NVML).
//!
//! `libnvidia-ml.so.1` is loaded at runtime, so rtop neither links against
//! nor requires the driver. Every NVML call costs a driver round trip, and
//! some cost milliseconds (measured on a 4 x GH200 node with driver 580:
//! total energy ~5.5 ms, maximum clocks ~2-5 ms, PCIe throughput ~20 ms
//! because it samples for 20 ms), so queries are tiered:
//!
//! * identity, limits and thresholds are read once per device;
//! * configuration (persistence, compute, MIG and ECC modes, active NVLinks)
//!   and the error counters (ECC, row remapping, PCIe replays; ~0.5 ms per
//!   GPU) are re-read every [`PERIODIC_REFRESH_SAMPLES`] samples;
//! * live values (utilisation, memory, temperatures, power, clocks, P-state,
//!   clock event reasons, encoder/decoder, PCIe link) are read every sample;
//!   at a 1 s interval each costs a few to 25 microseconds;
//! * processes and their SM utilisation (1.5-3 ms per busy GPU) are listed
//!   only when the caller asks for them;
//! * a query a device answers with "not supported" (or a symbol the driver
//!   lacks) is never issued again for that device;
//! * energy and PCIe throughput are not read at all: the first blocks the
//!   driver for milliseconds, the second for 20 ms per direction.
//!
//! Without processes a sample costs well under a millisecond per GPU.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;

/// Live samples between two reads of a device's configuration and error
/// counters.
pub const PERIODIC_REFRESH_SAMPLES: u32 = 30;

/// Identity, capabilities and limits of one GPU; read once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NvidiaStatic {
    pub index: u32,
    pub name: String,
    /// `domain:bus:device.function`, lower-case hex.
    pub pci: String,
    pub uuid: Option<String>,
    pub serial: Option<String>,
    pub vbios_version: Option<String>,
    pub board_part_number: Option<String>,
    pub architecture: Option<&'static str>,
    pub compute_capability: Option<String>,
    pub cuda_cores: Option<u32>,
    pub memory_bus_width_bits: Option<u32>,
    pub graphics_clock_max_mhz: Option<u32>,
    pub sm_clock_max_mhz: Option<u32>,
    pub memory_clock_max_mhz: Option<u32>,
    pub video_clock_max_mhz: Option<u32>,
    pub pcie_generation_max: Option<u32>,
    pub pcie_width_max: Option<u32>,
    pub temperature_shutdown_celsius: Option<u32>,
    pub temperature_slowdown_celsius: Option<u32>,
    pub temperature_max_operating_celsius: Option<u32>,
    pub memory_temperature_max_celsius: Option<u32>,
    pub power_limit_min_w: Option<f64>,
    pub power_limit_max_w: Option<f64>,
    pub power_limit_default_w: Option<f64>,
    pub nvlink_links: Option<u32>,
    /// Product brand, e.g. `NVIDIA`, `GeForce`, `Quadro RTX`.
    pub brand: Option<&'static str>,
    pub numa_node: Option<u32>,
    pub gsp_firmware_version: Option<String>,
    pub inforom_version: Option<String>,
    pub board_id: Option<u32>,
    /// PCI device and subsystem ids, e.g. `0x234210de`.
    pub pci_device_id: Option<String>,
    pub pci_subsystem_id: Option<String>,
    /// Highest boost clock the customer may run at.
    pub graphics_clock_boost_mhz: Option<u32>,
    /// Chip-to-chip (Grace–Hopper) links and per-link bandwidth.
    pub c2c_links: Option<u32>,
    pub c2c_link_bandwidth_bytes_per_second: Option<u64>,
    /// A display can be attached (graphics processes are only listed then).
    pub display_mode: Option<bool>,
}

/// Administrative state that changes rarely; re-read periodically.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NvidiaConfig {
    pub persistence_mode: Option<bool>,
    pub compute_mode: Option<&'static str>,
    pub mig_mode: Option<bool>,
    pub ecc_mode: Option<bool>,
    pub nvlink_links_active: Option<u32>,
}

/// Error counters; re-read periodically.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NvidiaHealth {
    pub pcie_replays_total: Option<u64>,
    /// `None` while ECC is disabled.
    pub ecc_corrected_volatile_total: Option<u64>,
    pub ecc_uncorrected_volatile_total: Option<u64>,
    pub ecc_corrected_aggregate_total: Option<u64>,
    pub ecc_uncorrected_aggregate_total: Option<u64>,
    pub remapped_rows_corrected_total: Option<u64>,
    pub remapped_rows_uncorrected_total: Option<u64>,
    pub remapping_pending: Option<bool>,
    pub remapping_failed: Option<bool>,
    /// Energy since the driver loaded, in millijoules.
    pub energy_mj_total: Option<u64>,
    pub c2c_active: Option<bool>,
}

/// A process with a context on the GPU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NvidiaProcess {
    pub pid: u32,
    /// `None` when the driver withholds it (e.g. under MIG or without
    /// permission).
    pub used_memory_bytes: Option<u64>,
    pub graphics: bool,
    /// Mean SM utilisation over the samples the driver took since the
    /// previous call; 0 for a process with no sample in that window (the
    /// driver samples only processes that ran); `None` when the driver
    /// does not report per-process utilisation.
    pub sm_usage_percent: Option<f64>,
}

/// One sample of one GPU. `None` means the device or driver does not report
/// the value; it is never a stand-in for zero.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NvidiaDevice {
    pub info: Arc<NvidiaStatic>,
    pub config: NvidiaConfig,
    pub health: NvidiaHealth,
    pub gpu_usage_percent: Option<f64>,
    pub memory_busy_percent: Option<f64>,
    pub vram_total_bytes: Option<u64>,
    pub vram_used_bytes: Option<u64>,
    pub vram_reserved_bytes: Option<u64>,
    pub temperature_celsius: Option<f64>,
    pub memory_temperature_celsius: Option<f64>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub fan_speed_percent: Option<f64>,
    pub graphics_clock_mhz: Option<u32>,
    pub sm_clock_mhz: Option<u32>,
    pub memory_clock_mhz: Option<u32>,
    pub video_clock_mhz: Option<u32>,
    /// P-state, 0 (maximum performance) to 15.
    pub performance_state: Option<u32>,
    /// `nvmlClocksEventReason*` bit set; see [`clock_event_reasons`].
    pub clock_event_reasons: Option<u64>,
    pub encoder_usage_percent: Option<f64>,
    pub decoder_usage_percent: Option<f64>,
    pub pcie_generation: Option<u32>,
    pub pcie_width: Option<u32>,
    /// NVLink data sent and received over all links since the driver
    /// loaded, in KiB; read only for detailed samples.
    pub nvlink_tx_kib_total: Option<u64>,
    pub nvlink_rx_kib_total: Option<u64>,
    /// Listed only for detailed samples.
    pub processes: Vec<NvidiaProcess>,
    /// Set when the device failed in a way that is not "unsupported", e.g.
    /// it fell off the bus.
    pub error: Option<String>,
}

/// Driver-wide versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NvidiaSystem {
    pub driver_version: Option<String>,
    /// e.g. `13.0`.
    pub cuda_driver_version: Option<String>,
    pub nvml_version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NvidiaSample {
    pub system: Arc<NvidiaSystem>,
    pub devices: Vec<NvidiaDevice>,
    /// Why devices the driver has are missing from `devices` (e.g. a
    /// handle refused for lack of access to `/dev/nvidia*`), or that NVML
    /// reports no device at all.
    pub problems: Vec<String>,
}

/// Opens a connection to the NVIDIA driver. Opening may be slow (NVML
/// initialisation takes ~200 ms), so collectors open lazily on their worker.
pub trait NvidiaProvider: Send + Sync + std::fmt::Debug {
    fn open(&self) -> Result<Box<dyn NvidiaSession>, String>;

    /// Whether this process may open `/dev/nvidia<minor>`; NVML silently
    /// leaves out GPUs it may not open (e.g. a cgroup device constraint).
    fn device_access(&self, minor: u32) -> Result<(), String> {
        let _ = minor;
        Ok(())
    }
}

/// An open driver connection holding per-device caches.
pub trait NvidiaSession: Send + std::fmt::Debug {
    /// Samples every device; `detail` also lists the processes on each and
    /// reads NVLink traffic (milliseconds per GPU, so callers ask only while
    /// it is shown).
    fn sample(&mut self, detail: bool) -> Result<NvidiaSample, String>;
}

/// The real driver, through `libnvidia-ml.so.1`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Nvml;

impl NvidiaProvider for Nvml {
    fn open(&self) -> Result<Box<dyn NvidiaSession>, String> {
        Ok(Box::new(ffi::Session::open()?))
    }

    fn device_access(&self, minor: u32) -> Result<(), String> {
        let path = format!("/dev/nvidia{minor}");
        // Read-only, non-blocking, closed at once: the same open NVML does.
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
            .map(drop)
            .map_err(|e| access_error(&path, &e))
    }
}

/// Why `path` could not be opened, in the words the GPU view shows.
fn access_error(path: &str, e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EPERM | libc::EACCES) => format!("{path}: permission denied"),
        Some(libc::ENOENT) => format!("{path}: missing"),
        _ => format!("{path}: {e}"),
    }
}

/// No NVIDIA driver (captured or simulated systems).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNvidia;

impl NvidiaProvider for NoNvidia {
    fn open(&self) -> Result<Box<dyn NvidiaSession>, String> {
        Err("NVML is not available for a captured or simulated system".into())
    }
}

/// Names of the set `nvmlClocksEventReason*` bits, in bit order. "gpu_idle"
/// is a reason too: clocks are low because nothing runs.
pub fn clock_event_reasons(bits: u64) -> Vec<&'static str> {
    const NAMES: [(u64, &str); 9] = [
        (0x1, "gpu_idle"),
        (0x2, "applications_clocks_setting"),
        (0x4, "sw_power_cap"),
        (0x8, "hw_slowdown"),
        (0x10, "sync_boost"),
        (0x20, "sw_thermal_slowdown"),
        (0x40, "hw_thermal_slowdown"),
        (0x80, "hw_power_brake_slowdown"),
        (0x100, "display_clock_setting"),
    ];
    let mut out: Vec<&str> = NAMES
        .iter()
        .filter(|(b, _)| bits & b != 0)
        .map(|(_, n)| *n)
        .collect();
    if bits & !0x1ff != 0 {
        out.push("other");
    }
    out
}

/// Human-readable `nvmlReturn_t`.
pub fn error_name(code: i32) -> &'static str {
    match code {
        1 => "NVML not initialised",
        2 => "invalid argument",
        3 => "not supported",
        4 => "no permission (no access to /dev/nvidia*?)",
        6 => "not found",
        9 => "NVIDIA driver not loaded",
        10 => "timeout",
        12 => "NVML library not found",
        13 => "function not found",
        14 => "corrupted infoROM",
        15 => "GPU fell off the bus",
        16 => "GPU reset required",
        17 => "blocked by the operating system or cgroups",
        18 => "driver/library version mismatch",
        28 => "no GPUs found",
        _ => "error",
    }
}

/// Where `libnvidia-ml.so.1` is looked for after the dynamic loader's own
/// search path: driver installs that are not on it (container images with
/// the NVIDIA runtime, distribution layouts, WSL).
pub const LIBRARY_PATHS: &[&str] = &[
    "libnvidia-ml.so.1",
    "/usr/lib64/libnvidia-ml.so.1",
    "/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
    "/usr/lib/aarch64-linux-gnu/libnvidia-ml.so.1",
    "/usr/lib/libnvidia-ml.so.1",
    "/usr/local/nvidia/lib64/libnvidia-ml.so.1",
    "/.singularity.d/libs/libnvidia-ml.so.1",
    "/usr/lib/wsl/lib/libnvidia-ml.so.1",
];

/// `nvmlBrandType_t` to a name.
pub fn brand_name(brand: u32) -> Option<&'static str> {
    Some(match brand {
        1 => "Quadro",
        2 => "Tesla",
        3 => "NVS",
        4 => "GRID",
        5 => "GeForce",
        6 => "Titan",
        7 => "NVIDIA Virtual Applications",
        8 => "NVIDIA Virtual PC",
        9 => "NVIDIA Virtual Compute Server",
        10 => "NVIDIA RTX Virtual Workstation",
        11 => "NVIDIA Cloud Gaming",
        12 => "Quadro RTX",
        13 => "NVIDIA RTX",
        14 => "NVIDIA",
        15 => "GeForce RTX",
        16 => "Titan RTX",
        _ => return None,
    })
}

/// `NVML_DEVICE_ARCH_*` to a name.
pub fn architecture_name(arch: u32) -> Option<&'static str> {
    Some(match arch {
        2 => "Kepler",
        3 => "Maxwell",
        4 => "Pascal",
        5 => "Volta",
        6 => "Turing",
        7 => "Ampere",
        8 => "Ada",
        9 => "Hopper",
        10 => "Blackwell",
        _ => return None,
    })
}

/// `nvmlComputeMode_t` to a name.
pub fn compute_mode_name(mode: u32) -> Option<&'static str> {
    Some(match mode {
        0 => "default",
        1 => "exclusive_thread",
        2 => "prohibited",
        3 => "exclusive_process",
        _ => return None,
    })
}

#[cfg(test)]
mod fake;
mod ffi;
mod sys;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_event_reasons_name_every_bit() {
        assert!(clock_event_reasons(0).is_empty());
        assert_eq!(
            clock_event_reasons(0x4 | 0x40),
            ["sw_power_cap", "hw_thermal_slowdown"]
        );
        assert_eq!(clock_event_reasons(1 << 40), ["other"]);
    }

    #[test]
    fn device_access_explains_why_a_device_cannot_be_opened() {
        assert_eq!(
            Nvml.device_access(4_000_000),
            Err("/dev/nvidia4000000: missing".into())
        );
        let e = |code| access_error("/dev/nvidia0", &std::io::Error::from_raw_os_error(code));
        assert_eq!(e(libc::EACCES), "/dev/nvidia0: permission denied");
        assert_eq!(e(libc::EPERM), "/dev/nvidia0: permission denied");
        assert!(e(libc::EIO).starts_with("/dev/nvidia0: Input/output error"));
        assert_eq!(NoNvidia.device_access(0), Ok(()));
    }

    #[test]
    fn every_documented_code_has_its_name() {
        let errors = [
            (1, "NVML not initialised"),
            (2, "invalid argument"),
            (3, "not supported"),
            (4, "no permission (no access to /dev/nvidia*?)"),
            (6, "not found"),
            (9, "NVIDIA driver not loaded"),
            (10, "timeout"),
            (12, "NVML library not found"),
            (13, "function not found"),
            (14, "corrupted infoROM"),
            (15, "GPU fell off the bus"),
            (16, "GPU reset required"),
            (17, "blocked by the operating system or cgroups"),
            (18, "driver/library version mismatch"),
            (28, "no GPUs found"),
            (999, "error"),
        ];
        for (code, name) in errors {
            assert_eq!(error_name(code), name, "{code}");
        }
        let brands = [
            "Quadro",
            "Tesla",
            "NVS",
            "GRID",
            "GeForce",
            "Titan",
            "NVIDIA Virtual Applications",
            "NVIDIA Virtual PC",
            "NVIDIA Virtual Compute Server",
            "NVIDIA RTX Virtual Workstation",
            "NVIDIA Cloud Gaming",
            "Quadro RTX",
            "NVIDIA RTX",
            "NVIDIA",
            "GeForce RTX",
            "Titan RTX",
        ];
        for (i, name) in brands.iter().enumerate() {
            assert_eq!(brand_name(i as u32 + 1), Some(*name), "{i}");
        }
        assert_eq!((brand_name(0), brand_name(17)), (None, None));
        let modes = [
            (0, "default"),
            (1, "exclusive_thread"),
            (2, "prohibited"),
            (3, "exclusive_process"),
        ];
        for (mode, name) in modes {
            assert_eq!(compute_mode_name(mode), Some(name));
        }
        let architectures = [
            "Kepler",
            "Maxwell",
            "Pascal",
            "Volta",
            "Turing",
            "Ampere",
            "Ada",
            "Hopper",
            "Blackwell",
        ];
        for (i, name) in architectures.iter().enumerate() {
            assert_eq!(architecture_name(i as u32 + 2), Some(*name), "{i}");
        }
        assert_eq!((architecture_name(1), architecture_name(11)), (None, None));
    }

    #[test]
    fn enum_names() {
        assert_eq!(architecture_name(9), Some("Hopper"));
        assert_eq!(architecture_name(0xffff_ffff), None);
        assert_eq!(compute_mode_name(3), Some("exclusive_process"));
        assert_eq!(compute_mode_name(7), None);
    }
}
