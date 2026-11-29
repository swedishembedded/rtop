// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Following the kernel log: `/dev/kmsg` read without blocking.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crate::fs::KernelError;

/// Longest record the kernel returns in one read.
const RECORD_BYTES: usize = 8192;

/// An open `/dev/kmsg`; every read returns the records logged since the last.
#[derive(Debug)]
pub struct Kmsg(OwnedFd);

impl Kmsg {
    pub fn open() -> Result<Kmsg, KernelError> {
        // SAFETY: open with a constant NUL-terminated path.
        let raw = unsafe {
            libc::open(
                c"/dev/kmsg".as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if raw < 0 {
            return Err(KernelError::from_io(&std::io::Error::last_os_error()));
        }
        // SAFETY: a fresh descriptor owned by nobody else.
        Ok(Kmsg(unsafe { OwnedFd::from_raw_fd(raw) }))
    }

    /// Appends the pending records to `out` until it holds `max`.
    pub fn read_pending(&self, out: &mut Vec<String>, max: usize) {
        let mut buf = vec![0u8; RECORD_BYTES];
        while out.len() < max {
            // SAFETY: a valid descriptor and buffer of the stated length.
            let n = unsafe { libc::read(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                out.push(String::from_utf8_lossy(&buf[..n as usize]).into_owned());
                continue;
            }
            // EPIPE: records were overwritten before they were read; the
            // next read continues with the oldest available.
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EPIPE) {
                continue;
            }
            break; // EAGAIN (caught up) or an error
        }
    }
}
