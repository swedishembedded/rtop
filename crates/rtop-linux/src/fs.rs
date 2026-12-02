// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The kernel filesystem abstraction and its real implementation.

use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Default upper bound for a single kernel file read. Large tables (e.g.
/// `/proc/net/tcp` on a busy server) pass an explicit larger limit.
pub const DEFAULT_READ_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelError {
    NotFound,
    PermissionDenied,
    /// The file is larger than the caller's limit; nothing was returned.
    TooLarge {
        limit: usize,
    },
    /// The interface exists but the operation is not supported here.
    Unsupported,
    /// Any other OS error (errno).
    Os(i32),
    /// Content was present but malformed.
    Invalid(&'static str),
}

impl KernelError {
    pub fn from_io(e: &io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => KernelError::NotFound,
            io::ErrorKind::PermissionDenied => KernelError::PermissionDenied,
            _ => match e.raw_os_error() {
                Some(libc::ESRCH) => KernelError::NotFound,
                Some(libc::EACCES) | Some(libc::EPERM) => KernelError::PermissionDenied,
                Some(libc::EOPNOTSUPP) | Some(libc::ENOSYS) | Some(libc::EINVAL) => {
                    KernelError::Unsupported
                }
                Some(n) => KernelError::Os(n),
                None => KernelError::Os(0),
            },
        }
    }
}

impl fmt::Display for KernelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KernelError::NotFound => f.write_str("not found"),
            KernelError::PermissionDenied => f.write_str("permission denied"),
            KernelError::TooLarge { limit } => write!(f, "larger than {limit} bytes"),
            KernelError::Unsupported => f.write_str("unsupported"),
            KernelError::Os(n) => write!(f, "{}", io::Error::from_raw_os_error(*n)),
            KernelError::Invalid(what) => write!(f, "invalid data: {what}"),
        }
    }
}

impl std::error::Error for KernelError {}

/// Filesystem capacity as reported by `statvfs()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsUsage {
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Available to unprivileged users (excludes reserved blocks).
    pub available_bytes: u64,
    pub total_inodes: u64,
    pub free_inodes: u64,
}

/// Read-only access to procfs, sysfs and other kernel-provided files.
///
/// Paths are absolute kernel paths such as `/proc/stat`. Implementations
/// must bound memory: reads beyond `limit` fail with
/// [`KernelError::TooLarge`] rather than allocate.
pub trait KernelFs: Send + Sync + fmt::Debug {
    fn read(&self, path: &str, buf: &mut Vec<u8>, limit: usize) -> Result<(), KernelError>;
    /// Entry names (not paths) of a directory, in unspecified order.
    fn read_dir(&self, path: &str) -> Result<Vec<String>, KernelError>;
    fn read_link(&self, path: &str) -> Result<String, KernelError>;
    /// Capacity of the filesystem mounted at `path`. May block on remote
    /// filesystems; only isolated collectors call it.
    fn statvfs(&self, path: &str) -> Result<FsUsage, KernelError>;

    /// Whether this backend observes the live machine (actions allowed).
    fn is_live(&self) -> bool {
        false
    }
}

/// Convenience helpers on top of [`KernelFs`].
pub trait KernelFsExt: KernelFs {
    fn read_string(&self, path: &str, limit: usize) -> Result<String, KernelError> {
        let mut buf = Vec::new();
        self.read(path, &mut buf, limit)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Small attribute file, trimmed (sysfs style).
    fn read_attr(&self, path: &str) -> Result<String, KernelError> {
        let mut s = self.read_string(path, 64 * 1024)?;
        let t = s.trim_end().len();
        s.truncate(t);
        Ok(s)
    }

    fn read_u64(&self, path: &str) -> Result<u64, KernelError> {
        self.read_attr(path)?
            .trim()
            .parse()
            .map_err(|_| KernelError::Invalid("integer"))
    }

    /// `/proc/<pid>/stat`, read through `buf` (reusable between calls).
    fn pid_stat(
        &self,
        pid: u32,
        buf: &mut Vec<u8>,
    ) -> Result<crate::parse::pid::PidStat, KernelError> {
        // A stat line is well under 1 KiB: 52 numbers and a short name.
        self.read(&format!("/proc/{pid}/stat"), buf, 4096)?;
        crate::parse::pid::stat(buf).ok_or(KernelError::Invalid("/proc/<pid>/stat"))
    }

    fn read_i64(&self, path: &str) -> Result<i64, KernelError> {
        self.read_attr(path)?
            .trim()
            .parse()
            .map_err(|_| KernelError::Invalid("integer"))
    }
}

impl<T: KernelFs + ?Sized> KernelFsExt for T {}

/// The real kernel, optionally rooted at a captured fixture tree.
#[derive(Debug, Clone)]
pub struct RealKernelFs {
    root: Option<PathBuf>,
}

impl RealKernelFs {
    /// The live system.
    pub fn live() -> Self {
        RealKernelFs { root: None }
    }

    /// A directory containing a captured `proc/`, `sys/`, ... tree. Rooted
    /// backends are never live: process actions are refused against them.
    pub fn rooted(root: impl Into<PathBuf>) -> Self {
        RealKernelFs {
            root: Some(root.into()),
        }
    }

    fn resolve(&self, path: &str) -> PathBuf {
        match &self.root {
            None => PathBuf::from(path),
            Some(r) => r.join(path.trim_start_matches('/')),
        }
    }
}

impl KernelFs for RealKernelFs {
    fn read(&self, path: &str, buf: &mut Vec<u8>, limit: usize) -> Result<(), KernelError> {
        buf.clear();
        let f = std::fs::File::open(self.resolve(path)).map_err(|e| KernelError::from_io(&e))?;
        // procfs reports size 0, so read incrementally up to limit + 1.
        let mut take = f.take(limit as u64 + 1);
        take.read_to_end(buf)
            .map_err(|e| KernelError::from_io(&e))?;
        if buf.len() > limit {
            buf.clear();
            return Err(KernelError::TooLarge { limit });
        }
        Ok(())
    }

    fn read_dir(&self, path: &str) -> Result<Vec<String>, KernelError> {
        let rd = std::fs::read_dir(self.resolve(path)).map_err(|e| KernelError::from_io(&e))?;
        let mut out = Vec::new();
        for ent in rd {
            match ent {
                Ok(e) => out.push(e.file_name().to_string_lossy().into_owned()),
                // An entry vanishing mid-iteration (exiting process) is normal.
                Err(_) => continue,
            }
        }
        Ok(out)
    }

    fn read_link(&self, path: &str) -> Result<String, KernelError> {
        std::fs::read_link(self.resolve(path))
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| KernelError::from_io(&e))
    }

    fn statvfs(&self, path: &str) -> Result<FsUsage, KernelError> {
        if self.root.is_some() {
            // Capacity of a fixture directory says nothing about the
            // captured machine.
            return Err(KernelError::Unsupported);
        }
        crate::sys::statvfs(Path::new(path))
    }

    fn is_live(&self) -> bool {
        self.root.is_none()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn oversized_reads_fail_without_returning_partial_data() {
        let dir = std::env::temp_dir().join(format!("rtop-fs-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("proc")).unwrap();
        std::fs::write(dir.join("proc/big"), vec![b'x'; 100]).unwrap();
        let fs = RealKernelFs::rooted(&dir);
        let mut buf = Vec::new();
        assert_eq!(
            fs.read("/proc/big", &mut buf, 10),
            Err(KernelError::TooLarge { limit: 10 })
        );
        assert!(buf.is_empty());
        fs.read("/proc/big", &mut buf, 100).unwrap();
        assert_eq!(buf.len(), 100);
        assert_eq!(
            fs.read("/proc/missing", &mut buf, 10),
            Err(KernelError::NotFound)
        );
        assert!(!fs.is_live());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn live_backend_reads_real_procfs() {
        let fs = RealKernelFs::live();
        let s = fs
            .read_string("/proc/self/stat", DEFAULT_READ_LIMIT)
            .unwrap();
        assert!(s.starts_with(&std::process::id().to_string()));
    }

    use crate::memfs::MemoryKernelFs;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    /// A private directory removed on drop.
    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl Scratch {
        pub(crate) fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rtop-fs-{name}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn io_errors_map_to_kernel_errors() {
        use io::ErrorKind;
        let raw = io::Error::from_raw_os_error;
        for (err, want) in [
            (io::Error::from(ErrorKind::NotFound), KernelError::NotFound),
            (
                io::Error::from(ErrorKind::PermissionDenied),
                KernelError::PermissionDenied,
            ),
            (raw(libc::ENOENT), KernelError::NotFound),
            (raw(libc::ESRCH), KernelError::NotFound),
            (raw(libc::EACCES), KernelError::PermissionDenied),
            (raw(libc::EPERM), KernelError::PermissionDenied),
            (raw(libc::EOPNOTSUPP), KernelError::Unsupported),
            (raw(libc::ENOSYS), KernelError::Unsupported),
            (raw(libc::EINVAL), KernelError::Unsupported),
            (raw(libc::EIO), KernelError::Os(libc::EIO)),
            (raw(libc::EISDIR), KernelError::Os(libc::EISDIR)),
            (io::Error::other("no errno"), KernelError::Os(0)),
        ] {
            assert_eq!(KernelError::from_io(&err), want, "{err:?}");
        }
    }

    #[test]
    fn errors_display_for_humans() {
        for (err, text) in [
            (KernelError::NotFound, "not found"),
            (KernelError::PermissionDenied, "permission denied"),
            (KernelError::TooLarge { limit: 10 }, "larger than 10 bytes"),
            (KernelError::Unsupported, "unsupported"),
            (KernelError::Invalid("integer"), "invalid data: integer"),
        ] {
            assert_eq!(err.to_string(), text);
        }
        let os = KernelError::Os(libc::EIO).to_string();
        assert!(os.contains("os error 5"), "{os}");
        assert_ne!(os, KernelError::Os(libc::ENOSPC).to_string());
    }

    #[test]
    fn default_read_limit_is_one_mebibyte() {
        assert_eq!(DEFAULT_READ_LIMIT, 1024 * 1024);
    }

    #[test]
    fn read_string_decodes_lossily_and_honours_the_limit() {
        let fs = MemoryKernelFs::new();
        fs.file("/a", b"ok\xff").file("/b", "12345");
        assert_eq!(fs.read_string("/a", 10).unwrap(), "ok\u{fffd}");
        assert_eq!(fs.read_string("/b", 5).unwrap(), "12345");
        assert_eq!(
            fs.read_string("/b", 4),
            Err(KernelError::TooLarge { limit: 4 })
        );
        assert_eq!(fs.read_string("/missing", 4), Err(KernelError::NotFound));
    }

    #[test]
    fn read_attr_trims_trailing_whitespace_only() {
        let fs = MemoryKernelFs::new();
        fs.file("/a", " x y \t\r\n\n")
            .file("/blank", "\n \n")
            .file("/edge", vec![b'a'; 64 * 1024])
            .file("/over", vec![b'a'; 64 * 1024 + 1]);
        assert_eq!(fs.read_attr("/a").unwrap(), " x y");
        assert_eq!(fs.read_attr("/blank").unwrap(), "");
        assert_eq!(fs.read_attr("/edge").unwrap().len(), 64 * 1024);
        assert_eq!(
            fs.read_attr("/over"),
            Err(KernelError::TooLarge { limit: 64 * 1024 })
        );
        assert_eq!(fs.read_attr("/missing"), Err(KernelError::NotFound));
    }

    #[test]
    fn integer_attributes_parse_or_report_invalid() {
        let fs = MemoryKernelFs::new();
        for (text, u, i) in [
            ("42\n", Some(42), Some(42)),
            ("  42 \n", Some(42), Some(42)),
            ("0", Some(0), Some(0)),
            ("-5", None, Some(-5)),
            ("18446744073709551615", Some(u64::MAX), None),
            ("9223372036854775807", Some(i64::MAX as u64), Some(i64::MAX)),
            ("-9223372036854775808", None, Some(i64::MIN)),
            ("18446744073709551616", None, None),
            ("", None, None),
            ("abc", None, None),
            ("4 2", None, None),
            ("1.5", None, None),
            ("max", None, None),
        ] {
            fs.file("/n", text);
            let invalid = KernelError::Invalid("integer");
            assert_eq!(fs.read_u64("/n"), u.ok_or(invalid.clone()), "{text:?}");
            assert_eq!(fs.read_i64("/n"), i.ok_or(invalid), "{text:?}");
        }
        assert_eq!(fs.read_u64("/missing"), Err(KernelError::NotFound));
        assert_eq!(fs.read_i64("/missing"), Err(KernelError::NotFound));
    }

    #[derive(Debug)]
    struct Minimal;

    impl KernelFs for Minimal {
        fn read(&self, _: &str, _: &mut Vec<u8>, _: usize) -> Result<(), KernelError> {
            Err(KernelError::NotFound)
        }
        fn read_dir(&self, _: &str) -> Result<Vec<String>, KernelError> {
            Err(KernelError::NotFound)
        }
        fn read_link(&self, _: &str) -> Result<String, KernelError> {
            Err(KernelError::NotFound)
        }
        fn statvfs(&self, _: &str) -> Result<FsUsage, KernelError> {
            Err(KernelError::Unsupported)
        }
    }

    #[test]
    fn backends_are_not_live_unless_they_say_so() {
        assert!(!Minimal.is_live());
        assert!(RealKernelFs::live().is_live());
        assert!(!RealKernelFs::rooted("/nonexistent").is_live());
    }

    #[test]
    fn rooted_paths_stay_below_the_root() {
        let dir = Scratch::new("rooted");
        std::fs::create_dir_all(dir.0.join("proc")).unwrap();
        std::fs::write(dir.0.join("proc/x"), "in root").unwrap();
        let fs = RealKernelFs::rooted(&dir.0);
        assert_eq!(fs.read_string("/proc/x", 100).unwrap(), "in root");
        assert_eq!(fs.read_string("proc/x", 100).unwrap(), "in root");
        assert_eq!(fs.read_string("//proc/x", 100).unwrap(), "in root");
        // The fixture tree has no /etc/passwd even though the host does.
        assert_eq!(
            fs.read_string("/etc/passwd", 100),
            Err(KernelError::NotFound)
        );
    }

    #[test]
    fn reads_replace_the_buffer_and_enforce_the_limit_exactly() {
        let dir = Scratch::new("limit");
        std::fs::write(dir.0.join("ten"), "0123456789").unwrap();
        std::fs::write(dir.0.join("empty"), "").unwrap();
        let fs = RealKernelFs::rooted(&dir.0);
        let mut buf = b"stale".to_vec();
        fs.read("/ten", &mut buf, 10).unwrap();
        assert_eq!(buf, b"0123456789");
        assert_eq!(
            fs.read("/ten", &mut buf, 9),
            Err(KernelError::TooLarge { limit: 9 })
        );
        assert!(buf.is_empty());
        fs.read("/ten", &mut buf, 10).unwrap();
        assert_eq!(
            fs.read("/missing", &mut buf, 10),
            Err(KernelError::NotFound)
        );
        assert!(buf.is_empty());
        fs.read("/empty", &mut buf, 0).unwrap();
        assert!(buf.is_empty());
        assert_eq!(
            fs.read("/ten", &mut buf, 0),
            Err(KernelError::TooLarge { limit: 0 })
        );
    }

    #[test]
    fn read_errors_keep_their_errno() {
        let dir = Scratch::new("errno");
        std::fs::create_dir(dir.0.join("d")).unwrap();
        std::fs::write(dir.0.join("f"), "x").unwrap();
        let fs = RealKernelFs::rooted(&dir.0);
        let mut buf = Vec::new();
        assert_eq!(
            fs.read("/d", &mut buf, 10),
            Err(KernelError::Os(libc::EISDIR))
        );
        assert_eq!(
            fs.read("/f/below", &mut buf, 10),
            Err(KernelError::Os(libc::ENOTDIR))
        );
        assert_eq!(fs.read_dir("/f"), Err(KernelError::Os(libc::ENOTDIR)));
    }

    #[test]
    fn directories_list_entry_names_lossily() {
        let dir = Scratch::new("dirs");
        std::fs::create_dir(dir.0.join("d")).unwrap();
        for name in ["b", "a"] {
            std::fs::write(dir.0.join("d").join(name), "").unwrap();
        }
        std::fs::write(dir.0.join("d").join(OsStr::from_bytes(b"bad\xff")), "").unwrap();
        std::fs::create_dir(dir.0.join("d/sub")).unwrap();
        std::fs::create_dir(dir.0.join("empty")).unwrap();
        let fs = RealKernelFs::rooted(&dir.0);
        let mut names = fs.read_dir("/d").unwrap();
        names.sort();
        assert_eq!(names, ["a", "b", "bad\u{fffd}", "sub"]);
        assert_eq!(fs.read_dir("/empty"), Ok(vec![]));
        assert_eq!(fs.read_dir("/missing"), Err(KernelError::NotFound));
    }

    #[test]
    fn links_are_read_without_following_them() {
        let dir = Scratch::new("links");
        std::fs::write(dir.0.join("file"), "x").unwrap();
        std::os::unix::fs::symlink("socket:[4242]", dir.0.join("sock")).unwrap();
        std::os::unix::fs::symlink(OsStr::from_bytes(b"/tmp/bad\xff"), dir.0.join("bad")).unwrap();
        let fs = RealKernelFs::rooted(&dir.0);
        assert_eq!(fs.read_link("/sock").unwrap(), "socket:[4242]");
        assert_eq!(fs.read_link("/bad").unwrap(), "/tmp/bad\u{fffd}");
        assert_eq!(fs.read_link("/file"), Err(KernelError::Unsupported));
        assert_eq!(fs.read_link("/missing"), Err(KernelError::NotFound));
    }

    #[test]
    fn capacity_comes_only_from_the_live_system() {
        let rooted = RealKernelFs::rooted(std::env::temp_dir());
        assert_eq!(rooted.statvfs("/"), Err(KernelError::Unsupported));
        let live = RealKernelFs::live();
        let u = live
            .statvfs(std::env::temp_dir().to_str().unwrap())
            .unwrap();
        assert!(u.total_bytes > 0 && u.total_inodes > 0);
        assert!(u.available_bytes <= u.free_bytes && u.free_bytes <= u.total_bytes);
        assert!(u.free_inodes <= u.total_inodes);
        assert_eq!(
            live.statvfs("/nonexistent-mount"),
            Err(KernelError::NotFound)
        );
    }
}
