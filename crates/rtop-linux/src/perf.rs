// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for reading hardware performance
// counters safely on Linux for its clients. If your team needs expertise in
// perf events and device counters then you can procure our services by
// sending an email to info@swedishembedded.com.

//! Counting perf events of a system-wide device PMU.
//!
//! Such events count on one CPU for every process, so the kernel requires
//! `CAP_PERFMON` or `kernel.perf_event_paranoid <= 0`; refusal is reported
//! as [`KernelError::PermissionDenied`].

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};

use crate::fs::KernelError;

/// One open counter.
pub trait PmuCounter: Send + fmt::Debug {
    /// The count since the counter was opened.
    fn read(&mut self) -> Result<u64, KernelError>;
}

pub trait PmuSource: Send + Sync + fmt::Debug {
    /// Opens event `config` of the PMU `kind`, counting every process on `cpu`.
    fn open(&self, kind: u32, config: u64, cpu: u32) -> Result<Box<dyn PmuCounter>, KernelError>;
}

/// The kernel's `perf_event_open`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PerfEvents;

/// No PMU: simulated machines.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPmu;

impl PmuSource for NoPmu {
    fn open(&self, _: u32, _: u64, _: u32) -> Result<Box<dyn PmuCounter>, KernelError> {
        Err(KernelError::Unsupported)
    }
}

/// `struct perf_event_attr` at its first published size (`PERF_ATTR_SIZE_VER0`),
/// which every kernel accepts.
#[repr(C)]
#[derive(Debug, Default)]
struct Attr {
    kind: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    bp_addr: u64,
}

const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 8;

#[derive(Debug)]
struct Counter(File);

impl PmuCounter for Counter {
    fn read(&mut self) -> Result<u64, KernelError> {
        let mut value = [0u8; 8];
        self.0
            .read_exact(&mut value)
            .map_err(|e| KernelError::from_io(&e))?;
        Ok(u64::from_ne_bytes(value))
    }
}

fn open(kind: u32, config: u64, pid: libc::pid_t, cpu: i32) -> Result<Counter, KernelError> {
    let attr = Attr {
        kind,
        size: std::mem::size_of::<Attr>() as u32,
        config,
        ..Attr::default()
    };
    // SAFETY: `attr` is a valid perf_event_attr of the size it states, and the
    // kernel only reads it.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            &attr as *const Attr,
            pid,
            cpu,
            -1 as libc::c_int,
            PERF_FLAG_FD_CLOEXEC,
        )
    };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        return Err(match e.raw_os_error() {
            Some(libc::EACCES | libc::EPERM) => KernelError::PermissionDenied,
            _ => KernelError::from_io(&e),
        });
    }
    // SAFETY: a fresh descriptor owned by nobody else.
    Ok(Counter(File::from(unsafe {
        OwnedFd::from_raw_fd(fd as i32)
    })))
}

impl PmuSource for PerfEvents {
    fn open(&self, kind: u32, config: u64, cpu: u32) -> Result<Box<dyn PmuCounter>, KernelError> {
        let cpu = i32::try_from(cpu).map_err(|_| KernelError::Invalid("cpu"))?;
        Ok(Box::new(open(kind, config, -1, cpu)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A software event of the calling thread needs no privilege, so it checks
    /// the attribute layout and the read format against the running kernel.
    #[test]
    fn an_event_of_this_thread_counts_up() {
        const PERF_TYPE_SOFTWARE: u32 = 1;
        const PERF_COUNT_SW_TASK_CLOCK: u64 = 1;
        let mut c = match open(PERF_TYPE_SOFTWARE, PERF_COUNT_SW_TASK_CLOCK, 0, -1) {
            Ok(c) => c,
            // perf is switched off or filtered (containers): nothing to check.
            Err(KernelError::PermissionDenied | KernelError::Unsupported) => return,
            Err(e) => panic!("{e}"),
        };
        let first = c.read().unwrap();
        let mut x = 0u64;
        while c.read().unwrap() <= first {
            x = std::hint::black_box(x + 1);
        }
    }

    #[test]
    fn an_event_type_the_kernel_does_not_know_is_refused() {
        // Event types are small; the kernel rejects this one (ENOENT, or
        // EACCES/EPERM where perf is off).
        assert!(open(0x7fff_ffff, 0, 0, -1).is_err());
    }
}
