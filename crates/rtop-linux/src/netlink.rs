// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Minimal netlink dump client shared by the socket diagnostics and
//! nftables providers. Only read-only dump requests are ever sent.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use crate::fs::KernelError;
use crate::sys::check;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP: u16 = 0x300;
/// Upper bound on one dump, so a pathological table cannot exhaust memory.
const MAX_DUMP_BYTES: usize = 256 << 20;

/// A netlink socket of one protocol with a receive timeout.
#[derive(Debug)]
pub struct Socket {
    fd: OwnedFd,
    /// Bytes one dump may return before it is abandoned.
    limit: usize,
}

impl Socket {
    pub fn open(protocol: i32, timeout: Duration) -> Result<Socket, KernelError> {
        // SAFETY: plain socket creation.
        let fd = check(unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                protocol,
            )
        })?;
        // SAFETY: fresh fd owned by us.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let tv = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        // SAFETY: valid fd and correctly sized option value.
        unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&tv as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as u32,
            );
        }
        Ok(Socket {
            fd,
            limit: MAX_DUMP_BYTES,
        })
    }

    /// Sends a `NLM_F_DUMP` request of `msg_type` and calls `each` with the
    /// payload of every reply of the same type until the dump ends.
    pub fn dump(
        &self,
        msg_type: u16,
        payload: &[u8],
        mut each: impl FnMut(&[u8]),
    ) -> Result<(), KernelError> {
        let len = 16 + payload.len();
        let mut msg = Vec::with_capacity(len);
        msg.extend_from_slice(&(len as u32).to_ne_bytes());
        msg.extend_from_slice(&msg_type.to_ne_bytes());
        msg.extend_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
        msg.extend_from_slice(&1u32.to_ne_bytes()); // seq
        msg.extend_from_slice(&0u32.to_ne_bytes()); // pid: kernel assigns
        msg.extend_from_slice(payload);
        // SAFETY: zeroed sockaddr_nl addresses the kernel.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as u16;
        // SAFETY: valid buffers and address.
        let r = unsafe {
            libc::sendto(
                self.fd.as_raw_fd(),
                msg.as_ptr().cast(),
                msg.len(),
                0,
                (&addr as *const libc::sockaddr_nl).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as u32,
            )
        };
        check(r)?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0usize;
        loop {
            // SAFETY: buf is valid for writes of its length.
            let n = check(unsafe {
                libc::recv(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0)
            })? as usize;
            total += n;
            if total > self.limit {
                return Err(KernelError::TooLarge { limit: self.limit });
            }
            if let Some(end) = messages(&buf[..n], msg_type, &mut each) {
                return end;
            }
        }
    }
}

/// Walks the messages of one received datagram, handing each payload of
/// type `msg_type` to `each`. `None` while the dump goes on; its result
/// once it ended: `NLMSG_DONE`, `NLMSG_ERROR` with the kernel's verdict, or
/// a malformed message.
fn messages(
    buf: &[u8],
    msg_type: u16,
    each: &mut impl FnMut(&[u8]),
) -> Option<Result<(), KernelError>> {
    let mut off = 0;
    while off + 16 <= buf.len() {
        let len = u32::from_ne_bytes(buf[off..off + 4].try_into().expect("4 bytes")) as usize;
        let ty = u16::from_ne_bytes(buf[off + 4..off + 6].try_into().expect("2 bytes"));
        if len < 16 || off + len > buf.len() {
            return Some(Err(KernelError::Invalid("netlink length")));
        }
        match ty {
            NLMSG_DONE => return Some(Ok(())),
            NLMSG_ERROR => {
                let code = buf
                    .get(off + 16..off + 20)
                    .map(|b| i32::from_ne_bytes(b.try_into().expect("4 bytes")))
                    .unwrap_or(-1);
                return Some(if code == 0 {
                    Ok(())
                } else {
                    Err(KernelError::from_io(&std::io::Error::from_raw_os_error(
                        -code,
                    )))
                });
            }
            t if t == msg_type => each(&buf[off + 16..off + len]),
            _ => {}
        }
        off += (len + 3) & !3;
    }
    None
}

pub fn attrs(mut b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        if b.len() < 4 {
            return None;
        }
        let len = u16::from_ne_bytes([b[0], b[1]]) as usize;
        let ty = u16::from_ne_bytes([b[2], b[3]]);
        if len < 4 || len > b.len() {
            return None;
        }
        let payload = &b[4..len];
        b = &b[((len + 3) & !3).min(b.len())..];
        Some((ty & 0x3fff, payload))
    })
}

/// The payloads of every attribute of type `ty` in `b`, in order.
pub fn each(b: &[u8], ty: u16) -> impl Iterator<Item = &[u8]> {
    attrs(b).filter(move |(t, _)| *t == ty).map(|(_, p)| p)
}

/// The payload of the last attribute of type `ty` in `b`: a later one
/// replaces an earlier one, though the kernel sends each once.
pub fn attr(b: &[u8], ty: u16) -> Option<&[u8]> {
    each(b, ty).last()
}

pub fn u32_ne(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_ne_bytes(s.try_into().expect("4 bytes")))
}

pub fn u64_ne(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8)
        .map(|s| u64::from_ne_bytes(s.try_into().expect("8 bytes")))
}

pub fn u32_be(b: &[u8]) -> Option<u32> {
    b.get(..4)
        .map(|s| u32::from_be_bytes(s.try_into().expect("4 bytes")))
}

pub fn u64_be(b: &[u8]) -> Option<u64> {
    b.get(..8)
        .map(|s| u64::from_be_bytes(s.try_into().expect("8 bytes")))
}

/// NUL-terminated netlink string attribute.
pub fn string(b: &[u8]) -> String {
    String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or(b)).into_owned()
}

/// The result of a live dump in a test: a refusal for lack of privilege
/// skips (visibly); any other error is a failure, never a silent pass.
#[cfg(test)]
pub(crate) fn live<T>(r: Result<T, KernelError>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(KernelError::PermissionDenied) => {
            eprintln!("skipped: the kernel refuses this netlink dump here");
            None
        }
        Err(e) => panic!("live netlink dump failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One netlink message: header (native endian) and payload.
    fn msg(ty: u16, payload: &[u8]) -> Vec<u8> {
        let len = 16 + payload.len();
        let mut m = Vec::new();
        m.extend_from_slice(&(len as u32).to_ne_bytes());
        m.extend_from_slice(&ty.to_ne_bytes());
        m.extend_from_slice(&[0; 10]);
        m.extend_from_slice(payload);
        m.resize((len + 3) & !3, 0);
        m
    }

    fn walk(datagram: &[u8]) -> (Option<Result<(), KernelError>>, Vec<Vec<u8>>) {
        let mut seen = Vec::new();
        let end = messages(datagram, 20, &mut |p| seen.push(p.to_vec()));
        (end, seen)
    }

    #[test]
    fn a_dump_delivers_its_messages_until_done() {
        let datagram = [msg(20, b"a"), msg(21, b"skip"), msg(20, b"cc")].concat();
        assert_eq!(walk(&datagram), (None, vec![b"a".to_vec(), b"cc".to_vec()]));
        let last = [msg(20, b"d"), msg(NLMSG_DONE, &[]), msg(20, b"after")].concat();
        assert_eq!(walk(&last), (Some(Ok(())), vec![b"d".to_vec()]));
        // A tail too short for a header is not a message.
        assert_eq!(walk(&[msg(20, b"e"), vec![0; 12]].concat()).1.len(), 1);
    }

    #[test]
    fn an_error_message_ends_the_dump_with_the_kernels_verdict() {
        let error = |code: i32| msg(NLMSG_ERROR, &code.to_ne_bytes());
        assert_eq!(walk(&error(0)).0, Some(Ok(())));
        assert_eq!(
            walk(&error(-libc::EPERM)).0,
            Some(Err(KernelError::PermissionDenied))
        );
        assert_eq!(
            walk(&error(-libc::ENOBUFS)).0,
            Some(Err(KernelError::Os(libc::ENOBUFS)))
        );
        // No code at all reads as EPERM: refused, never success.
        assert_eq!(
            walk(&msg(NLMSG_ERROR, &[])).0,
            Some(Err(KernelError::PermissionDenied))
        );
    }

    #[test]
    fn a_message_whose_length_does_not_fit_ends_the_dump() {
        let invalid = Some(Err(KernelError::Invalid("netlink length")));
        let mut short = msg(20, b"x");
        short[..4].copy_from_slice(&15u32.to_ne_bytes());
        assert_eq!(walk(&short).0, invalid);
        let mut long = msg(20, b"x");
        long[..4].copy_from_slice(&64u32.to_ne_bytes());
        assert_eq!(walk(&long), (invalid, vec![]));
    }

    #[test]
    fn a_dump_larger_than_its_bound_is_abandoned() {
        // Every process has sockets; their dump is far more than 64 bytes.
        let mut sock = Socket::open(libc::NETLINK_SOCK_DIAG, Duration::from_secs(2)).unwrap();
        sock.limit = 64;
        let mut req = vec![0u8; 24];
        req[0] = libc::AF_UNIX as u8;
        req[4..8].copy_from_slice(&u32::MAX.to_ne_bytes());
        match sock.dump(20, &req, |_| {}) {
            Err(KernelError::TooLarge { limit: 64 }) => {}
            Err(KernelError::PermissionDenied) => eprintln!("skipped: sock_diag refused here"),
            r => panic!("a dump over its bound returned {r:?}"),
        }
    }

    #[test]
    fn attributes_are_found_by_type_and_the_last_one_counts() {
        let nla = |ty: u16, p: &[u8]| {
            let mut a = ((4 + p.len()) as u16).to_ne_bytes().to_vec();
            a.extend_from_slice(&ty.to_ne_bytes());
            a.extend_from_slice(p);
            a.resize((a.len() + 3) & !3, 0);
            a
        };
        // The nested flag (0x8000) is not part of the type.
        let b = [nla(1, b"a"), nla(2 | 0x8000, b"n"), nla(1, b"b")].concat();
        assert_eq!(each(&b, 1).collect::<Vec<_>>(), [b"a", b"b"]);
        assert_eq!(attr(&b, 1), Some(&b"b"[..]));
        assert_eq!(attr(&b, 2), Some(&b"n"[..]));
        assert_eq!(attr(&b, 3), None);
        // An empty payload, and a last attribute without padding, count.
        let empty = [4u16.to_ne_bytes(), 5u16.to_ne_bytes()].concat();
        assert_eq!(attr(&empty, 5), Some(&b""[..]));
        let unpadded = [5u16.to_ne_bytes().as_slice(), &6u16.to_ne_bytes(), b"z"].concat();
        assert_eq!(attr(&unpadded, 6), Some(&b"z"[..]));
        // A length below the header or past the buffer ends the walk.
        assert_eq!(attrs(&[[2, 0, 1, 0].as_slice(), &b].concat()).count(), 0);
        assert_eq!(attrs(&[9, 0, 1, 0, b'x']).count(), 0);
        assert_eq!(string(b"eth0\0junk"), "eth0");
        assert_eq!((u32_be(&[0, 0, 1]), u64_be(&[0; 8])), (None, Some(0)));
    }
}
