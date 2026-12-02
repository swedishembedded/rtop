// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Following the kernel log: `/dev/kmsg` read without blocking.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crate::fs::KernelError;
use crate::sys::check;

/// Longest record the kernel returns in one read.
const RECORD_BYTES: usize = 8192;

/// An open `/dev/kmsg`; every read returns the records logged since the last.
#[derive(Debug)]
pub struct Kmsg(OwnedFd);

impl Kmsg {
    pub fn open() -> Result<Kmsg, KernelError> {
        // SAFETY: open with a constant NUL-terminated path.
        let raw = check(unsafe {
            libc::open(
                c"/dev/kmsg".as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        })?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A non-blocking pipe standing in for `/dev/kmsg`, and its write end.
    fn pipe() -> (Kmsg, std::fs::File) {
        let mut fds = [0; 2];
        // SAFETY: `fds` holds the two descriptors pipe2 writes.
        check(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) })
            .unwrap();
        // SAFETY: fresh descriptors owned by nobody else.
        unsafe {
            (
                Kmsg(OwnedFd::from_raw_fd(fds[0])),
                std::fs::File::from_raw_fd(fds[1]),
            )
        }
    }

    #[test]
    fn pending_records_are_read_until_caught_up_or_the_bound() {
        let (log, mut w) = pipe();
        let mut out = Vec::new();
        // Nothing pending: the read would block, so it stops.
        log.read_pending(&mut out, 8);
        assert!(out.is_empty());
        w.write_all(b"6,1,100,-;first\n").unwrap();
        log.read_pending(&mut out, 8);
        assert_eq!(out, ["6,1,100,-;first\n"]);
        // A full list reads nothing more.
        w.write_all(b"6,2,200,-;second\n").unwrap();
        log.read_pending(&mut out, 1);
        assert_eq!(out.len(), 1);
        log.read_pending(&mut out, 2);
        assert_eq!(out[1], "6,2,200,-;second\n");
        // The writer gone: end of stream stops it too.
        drop(w);
        log.read_pending(&mut out, 8);
        assert_eq!(out.len(), 2);
    }
}
