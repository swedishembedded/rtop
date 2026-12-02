// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! In-memory kernel filesystem with fault injection.
//!
//! Used to simulate machines of any size (thousands of CPUs or processes)
//! and to inject the failures real kernels produce: permission errors,
//! files vanishing mid-scan, oversized content, slow and indefinitely
//! blocking reads. Contents can be changed between samples to model
//! counters advancing, devices disappearing and PID reuse.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

use crate::fs::{FsUsage, KernelError, KernelFs};

/// A barrier that blocks reads until opened; models a hung driver or NFS.
#[derive(Debug, Default)]
pub struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    pub fn new() -> Arc<Self> {
        Arc::new(Gate::default())
    }

    pub fn open(&self) {
        *self.open.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.cv.notify_all();
    }

    /// Blocks until [`Gate::open`] is called.
    pub fn wait(&self) {
        let mut g = self.open.lock().unwrap_or_else(|p| p.into_inner());
        while !*g {
            g = self.cv.wait(g).unwrap_or_else(|p| p.into_inner());
        }
    }
}

#[derive(Debug, Clone)]
enum Entry {
    File(Vec<u8>),
    Link(String),
    Dir,
    Fail(KernelError),
    Slow(Duration, Vec<u8>),
    Blocked(Arc<Gate>, Vec<u8>),
}

#[derive(Debug, Default)]
pub struct MemoryKernelFs {
    entries: RwLock<BTreeMap<String, Entry>>,
    usage: RwLock<BTreeMap<String, Result<FsUsage, KernelError>>>,
    live: bool,
}

fn norm(path: &str) -> String {
    let t = path.trim_end_matches('/');
    if t.is_empty() {
        "/".into()
    } else {
        t.to_owned()
    }
}

impl MemoryKernelFs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pretends to be the live system (enables action code paths in tests
    /// that use a mock process controller).
    pub fn with_live(mut self, live: bool) -> Self {
        self.live = live;
        self
    }

    fn put(&self, path: &str, e: Entry) {
        self.entries
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(norm(path), e);
    }

    pub fn file(&self, path: &str, content: impl AsRef<[u8]>) -> &Self {
        self.put(path, Entry::File(content.as_ref().to_vec()));
        self
    }

    pub fn link(&self, path: &str, target: &str) -> &Self {
        self.put(path, Entry::Link(target.to_owned()));
        self
    }

    pub fn dir(&self, path: &str) -> &Self {
        self.put(path, Entry::Dir);
        self
    }

    pub fn fail(&self, path: &str, err: KernelError) -> &Self {
        self.put(path, Entry::Fail(err));
        self
    }

    pub fn slow(&self, path: &str, delay: Duration, content: impl AsRef<[u8]>) -> &Self {
        self.put(path, Entry::Slow(delay, content.as_ref().to_vec()));
        self
    }

    /// Reads of `path` block until `gate` is opened.
    pub fn blocked(&self, path: &str, gate: Arc<Gate>, content: impl AsRef<[u8]>) -> &Self {
        self.put(path, Entry::Blocked(gate, content.as_ref().to_vec()));
        self
    }

    /// Removes `path` and everything below it.
    pub fn remove(&self, path: &str) -> &Self {
        let p = norm(path);
        let prefix = format!("{p}/");
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| *k != p && !k.starts_with(&prefix));
        self
    }

    pub fn set_usage(&self, mount: &str, usage: Result<FsUsage, KernelError>) -> &Self {
        self.usage
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(norm(mount), usage);
        self
    }

    /// Loads a captured fixture tree (regular files and symlinks).
    pub fn load_dir(&self, root: &Path) -> std::io::Result<()> {
        fn walk(fs: &MemoryKernelFs, root: &Path, dir: &Path) -> std::io::Result<()> {
            for ent in std::fs::read_dir(dir)? {
                let ent = ent?;
                let path = ent.path();
                let rel = format!(
                    "/{}",
                    path.strip_prefix(root)
                        .expect("below root")
                        .to_string_lossy()
                );
                let ft = ent.file_type()?;
                if ft.is_symlink() {
                    fs.link(&rel, &std::fs::read_link(&path)?.to_string_lossy());
                } else if ft.is_dir() {
                    fs.dir(&rel);
                    walk(fs, root, &path)?;
                } else {
                    fs.file(&rel, std::fs::read(&path)?);
                }
            }
            Ok(())
        }
        walk(self, root, root)
    }

    fn get(&self, path: &str) -> Option<Entry> {
        self.entries
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&norm(path))
            .cloned()
    }
}

impl KernelFs for MemoryKernelFs {
    fn read(&self, path: &str, buf: &mut Vec<u8>, limit: usize) -> Result<(), KernelError> {
        buf.clear();
        let data = match self.get(path) {
            Some(Entry::File(d)) => d,
            Some(Entry::Slow(delay, d)) => {
                std::thread::sleep(delay);
                d
            }
            Some(Entry::Blocked(gate, d)) => {
                gate.wait();
                d
            }
            Some(Entry::Fail(e)) => return Err(e),
            Some(Entry::Dir) => return Err(KernelError::Os(libc::EISDIR)),
            Some(Entry::Link(_)) => return Err(KernelError::Unsupported),
            None => return Err(KernelError::NotFound),
        };
        if data.len() > limit {
            return Err(KernelError::TooLarge { limit });
        }
        buf.extend_from_slice(&data);
        Ok(())
    }

    fn read_dir(&self, path: &str) -> Result<Vec<String>, KernelError> {
        let p = norm(path);
        if let Some(Entry::Fail(e)) = self.get(&p) {
            return Err(e);
        }
        let prefix = if p == "/" {
            "/".to_owned()
        } else {
            format!("{p}/")
        };
        let entries = self.entries.read().unwrap_or_else(|e| e.into_inner());
        let mut names = BTreeSet::new();
        for k in entries
            .range(prefix.clone()..)
            .map(|(k, _)| k)
            .take_while(|k| k.starts_with(&prefix))
        {
            if let Some(first) = k[prefix.len()..]
                .split('/')
                .next()
                .filter(|s| !s.is_empty())
            {
                names.insert(first.to_owned());
            }
        }
        if names.is_empty() && !matches!(entries.get(&p), Some(Entry::Dir)) {
            return Err(KernelError::NotFound);
        }
        Ok(names.into_iter().collect())
    }

    fn read_link(&self, path: &str) -> Result<String, KernelError> {
        match self.get(path) {
            Some(Entry::Link(t)) => Ok(t),
            Some(Entry::Fail(e)) => Err(e),
            Some(_) => Err(KernelError::Os(libc::EINVAL)),
            None => Err(KernelError::NotFound),
        }
    }

    fn statvfs(&self, path: &str) -> Result<FsUsage, KernelError> {
        if let Some(Entry::Blocked(gate, _)) = self.get(&format!("statvfs:{}", norm(path))) {
            gate.wait();
        }
        self.usage
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&norm(path))
            .cloned()
            .unwrap_or(Err(KernelError::Unsupported))
    }

    fn is_live(&self) -> bool {
        self.live
    }
}

impl MemoryKernelFs {
    /// Makes `statvfs(mount)` block until `gate` opens (hung NFS server).
    pub fn block_statvfs(&self, mount: &str, gate: Arc<Gate>) -> &Self {
        self.put(
            &format!("statvfs:{}", norm(mount)),
            Entry::Blocked(gate, Vec::new()),
        );
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_stat_is_read_parsed_or_refused() {
        use crate::fs::KernelFsExt;
        let fs = MemoryKernelFs::new();
        fs.file(
            "/proc/42/stat",
            "42 (a b) S 1 42 42 0 -1 0 0 0 0 0 7 3 0 0 20 0 1 0 900 0 5\n",
        );
        let mut buf = Vec::new();
        let st = fs.pid_stat(42, &mut buf).unwrap();
        assert_eq!(
            (st.comm.as_slice(), st.starttime, st.utime),
            (&b"a b"[..], 900, 7)
        );
        fs.file("/proc/43/stat", "garbage");
        assert_eq!(
            fs.pid_stat(43, &mut buf),
            Err(KernelError::Invalid("/proc/<pid>/stat"))
        );
        assert_eq!(fs.pid_stat(44, &mut buf), Err(KernelError::NotFound));
        fs.fail("/proc/45/stat", KernelError::PermissionDenied);
        assert_eq!(
            fs.pid_stat(45, &mut buf),
            Err(KernelError::PermissionDenied)
        );
        // Nothing near a stat line's size is accepted beyond a page.
        fs.file("/proc/46/stat", "x".repeat(4097));
        assert_eq!(
            fs.pid_stat(46, &mut buf),
            Err(KernelError::TooLarge { limit: 4096 })
        );
    }

    #[test]
    fn directories_are_implied_and_removal_is_recursive() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/1/stat", "x")
            .file("/proc/2/stat", "y")
            .file("/proc/stat", "z");
        let mut d = fs.read_dir("/proc").unwrap();
        d.sort();
        assert_eq!(d, ["1", "2", "stat"]);
        fs.remove("/proc/1");
        assert_eq!(fs.read_dir("/proc").unwrap().len(), 2);
        assert_eq!(fs.read_dir("/nope"), Err(KernelError::NotFound));
    }

    #[test]
    fn gate_blocks_until_opened() {
        let fs = Arc::new(MemoryKernelFs::new());
        let gate = Gate::new();
        fs.blocked("/sys/hang", gate.clone(), "ok");
        let f2 = fs.clone();
        let h = std::thread::spawn(move || {
            let mut b = Vec::new();
            f2.read("/sys/hang", &mut b, 10).map(|_| b)
        });
        std::thread::sleep(Duration::from_millis(30));
        assert!(!h.is_finished());
        gate.open();
        assert_eq!(h.join().unwrap().unwrap(), b"ok");
    }

    use crate::fs::tests::Scratch;
    use std::time::Instant;

    fn read(fs: &MemoryKernelFs, path: &str, limit: usize) -> Result<Vec<u8>, KernelError> {
        let mut buf = Vec::new();
        fs.read(path, &mut buf, limit).map(|()| buf)
    }

    #[test]
    fn paths_are_normalised_without_trailing_slashes() {
        let fs = MemoryKernelFs::new();
        fs.file("/a/b/", "x").dir("/d/").link("/l/", "t");
        assert_eq!(read(&fs, "/a/b", 9).unwrap(), b"x");
        assert_eq!(read(&fs, "/a/b///", 9).unwrap(), b"x");
        assert_eq!(fs.read_dir("/d"), Ok(vec![]));
        assert_eq!(fs.read_link("/l").unwrap(), "t");
        fs.dir("");
        fs.file("/top", "");
        assert_eq!(
            fs.read_dir("///"),
            Ok(vec!["a".into(), "d".into(), "l".into(), "top".into()])
        );
    }

    #[test]
    fn reads_return_replaced_content_within_the_limit() {
        let fs = MemoryKernelFs::new();
        fs.file("/f", "abc");
        assert_eq!(read(&fs, "/f", 3).unwrap(), b"abc");
        assert_eq!(read(&fs, "/f", 2), Err(KernelError::TooLarge { limit: 2 }));
        fs.file("/f", "xyz!");
        assert_eq!(read(&fs, "/f", 10).unwrap(), b"xyz!");
        fs.file("/empty", "");
        assert_eq!(read(&fs, "/empty", 0).unwrap(), b"");
        let mut buf = b"old".to_vec();
        fs.read("/f", &mut buf, 10).unwrap();
        assert_eq!(buf, b"xyz!");
        assert_eq!(
            fs.read("/f", &mut buf, 1),
            Err(KernelError::TooLarge { limit: 1 })
        );
        assert!(buf.is_empty());
        buf = b"old".to_vec();
        assert_eq!(fs.read("/nope", &mut buf, 1), Err(KernelError::NotFound));
        assert!(buf.is_empty());
    }

    #[test]
    fn non_files_cannot_be_read_as_files() {
        let fs = MemoryKernelFs::new();
        fs.dir("/d")
            .link("/l", "target")
            .fail("/denied", KernelError::PermissionDenied);
        assert_eq!(read(&fs, "/d", 9), Err(KernelError::Os(libc::EISDIR)));
        assert_eq!(read(&fs, "/l", 9), Err(KernelError::Unsupported));
        assert_eq!(read(&fs, "/denied", 9), Err(KernelError::PermissionDenied));
        assert_eq!(read(&fs, "/missing", 9), Err(KernelError::NotFound));
        // An implied directory is not a file either.
        fs.file("/p/x", "1");
        assert_eq!(read(&fs, "/p", 9), Err(KernelError::NotFound));
    }

    #[test]
    fn injected_failures_replace_whatever_was_there() {
        let fs = MemoryKernelFs::new();
        fs.file("/f", "x").fail("/f", KernelError::Os(libc::EIO));
        assert_eq!(read(&fs, "/f", 9), Err(KernelError::Os(libc::EIO)));
        assert_eq!(fs.read_link("/f"), Err(KernelError::Os(libc::EIO)));
        assert_eq!(fs.read_dir("/f"), Err(KernelError::Os(libc::EIO)));
        fs.file("/f", "back");
        assert_eq!(read(&fs, "/f", 9).unwrap(), b"back");
    }

    #[test]
    fn slow_reads_wait_and_still_obey_the_limit() {
        let fs = MemoryKernelFs::new();
        fs.slow("/s", Duration::from_millis(40), "late");
        let start = Instant::now();
        assert_eq!(read(&fs, "/s", 9).unwrap(), b"late");
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(read(&fs, "/s", 3), Err(KernelError::TooLarge { limit: 3 }));
    }

    #[test]
    fn a_gate_releases_every_waiting_reader() {
        let fs = Arc::new(MemoryKernelFs::new());
        let gate = Gate::new();
        fs.blocked("/h", gate.clone(), "ok");
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let fs = fs.clone();
                std::thread::spawn(move || read(&fs, "/h", 9))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(30));
        assert!(readers.iter().all(|r| !r.is_finished()));
        gate.open();
        gate.open();
        for r in readers {
            assert_eq!(r.join().unwrap().unwrap(), b"ok");
        }
        // Once open it stays open.
        assert_eq!(read(&fs, "/h", 9).unwrap(), b"ok");
        assert_eq!(read(&fs, "/h", 1), Err(KernelError::TooLarge { limit: 1 }));
    }

    #[test]
    fn a_poisoned_gate_still_opens_and_waits() {
        let gate = Gate::new();
        let g = gate.clone();
        let _ = std::thread::spawn(move || {
            let _held = g.open.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        gate.open();
        gate.wait();
    }

    #[test]
    fn directories_list_direct_children_only() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/1/stat", "")
            .file("/proc/1/status", "")
            .file("/proc/10/stat", "")
            .file("/proc/uptime", "")
            .file("/proc-x/1", "")
            .file("/proc0/1", "")
            .file("/procfs/stat", "")
            .dir("/proc/empty");
        let mut top = fs.read_dir("/proc").unwrap();
        top.sort();
        assert_eq!(top, ["1", "10", "empty", "uptime"]);
        let mut one = fs.read_dir("/proc/1/").unwrap();
        one.sort();
        assert_eq!(one, ["stat", "status"]);
        assert_eq!(fs.read_dir("/proc/empty"), Ok(vec![]));
        assert_eq!(fs.read_dir("/proc/uptime"), Err(KernelError::NotFound));
        assert_eq!(fs.read_dir("/proc/1/st"), Err(KernelError::NotFound));
        assert_eq!(fs.read_dir("/missing"), Err(KernelError::NotFound));
        let mut root = fs.read_dir("/").unwrap();
        root.sort();
        assert_eq!(root, ["proc", "proc-x", "proc0", "procfs"]);
    }

    #[test]
    fn the_root_directory_exists_only_when_declared_or_populated() {
        let fs = MemoryKernelFs::new();
        assert_eq!(fs.read_dir("/"), Err(KernelError::NotFound));
        fs.dir("/");
        assert_eq!(fs.read_dir("/"), Ok(vec![]));
        fs.file("/a", "");
        assert_eq!(fs.read_dir("/"), Ok(vec!["a".into()]));
    }

    #[test]
    fn links_report_their_target_or_why_not() {
        let fs = MemoryKernelFs::new();
        fs.link("/l", "socket:[1]")
            .file("/f", "")
            .dir("/d")
            .fail("/x", KernelError::PermissionDenied);
        assert_eq!(fs.read_link("/l").unwrap(), "socket:[1]");
        assert_eq!(fs.read_link("/f"), Err(KernelError::Os(libc::EINVAL)));
        assert_eq!(fs.read_link("/d"), Err(KernelError::Os(libc::EINVAL)));
        assert_eq!(fs.read_link("/x"), Err(KernelError::PermissionDenied));
        assert_eq!(fs.read_link("/missing"), Err(KernelError::NotFound));
    }

    #[test]
    fn removal_takes_the_subtree_but_not_siblings_sharing_a_prefix() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/1", "a")
            .file("/proc/1/stat", "b")
            .file("/proc/10/stat", "c")
            .file("/proc/1x", "d")
            .file("/proc/2/stat", "e");
        fs.remove("/proc/1/");
        assert_eq!(read(&fs, "/proc/1", 9), Err(KernelError::NotFound));
        assert_eq!(read(&fs, "/proc/1/stat", 9), Err(KernelError::NotFound));
        for kept in ["/proc/10/stat", "/proc/1x", "/proc/2/stat"] {
            assert!(read(&fs, kept, 9).is_ok(), "{kept}");
        }
        fs.remove("/never-existed");
        assert_eq!(fs.read_dir("/proc").unwrap().len(), 3);
    }

    #[test]
    fn capacity_is_configured_per_mount() {
        let usage = FsUsage {
            total_bytes: 10,
            free_bytes: 5,
            available_bytes: 4,
            total_inodes: 100,
            free_inodes: 50,
        };
        let fs = MemoryKernelFs::new();
        assert_eq!(fs.statvfs("/"), Err(KernelError::Unsupported));
        fs.set_usage("/data/", Ok(usage))
            .set_usage("/gone", Err(KernelError::NotFound));
        assert_eq!(fs.statvfs("/data"), Ok(usage));
        assert_eq!(fs.statvfs("/data/"), Ok(usage));
        assert_eq!(fs.statvfs("/gone"), Err(KernelError::NotFound));
        assert_eq!(fs.statvfs("/data/sub"), Err(KernelError::Unsupported));
        fs.set_usage("/data", Err(KernelError::Unsupported));
        assert_eq!(fs.statvfs("/data"), Err(KernelError::Unsupported));
    }

    #[test]
    fn a_hung_mount_blocks_only_its_own_capacity_query() {
        let fs = Arc::new(MemoryKernelFs::new());
        let usage = FsUsage {
            total_bytes: 1,
            free_bytes: 1,
            available_bytes: 1,
            total_inodes: 1,
            free_inodes: 1,
        };
        let gate = Gate::new();
        fs.set_usage("/nfs", Ok(usage)).set_usage("/ok", Ok(usage));
        fs.block_statvfs("/nfs/", gate.clone());
        let f2 = fs.clone();
        let h = std::thread::spawn(move || f2.statvfs("/nfs"));
        assert_eq!(fs.statvfs("/ok"), Ok(usage));
        std::thread::sleep(Duration::from_millis(30));
        assert!(!h.is_finished());
        gate.open();
        assert_eq!(h.join().unwrap(), Ok(usage));
    }

    #[test]
    fn liveness_is_opt_in() {
        assert!(!MemoryKernelFs::new().is_live());
        assert!(MemoryKernelFs::new().with_live(true).is_live());
        assert!(
            !MemoryKernelFs::new()
                .with_live(true)
                .with_live(false)
                .is_live()
        );
    }

    #[test]
    fn captured_trees_load_files_directories_and_links() {
        let dir = Scratch::new("memfs-load");
        std::fs::create_dir_all(dir.0.join("proc/1/fd")).unwrap();
        std::fs::create_dir(dir.0.join("sys")).unwrap();
        std::fs::write(dir.0.join("proc/stat"), "cpu 1 2 3 4\n").unwrap();
        std::fs::write(dir.0.join("proc/1/stat"), b"\xff").unwrap();
        std::os::unix::fs::symlink("socket:[9]", dir.0.join("proc/1/fd/3")).unwrap();
        let fs = MemoryKernelFs::new();
        fs.load_dir(&dir.0).unwrap();
        assert_eq!(read(&fs, "/proc/stat", 99).unwrap(), b"cpu 1 2 3 4\n");
        assert_eq!(read(&fs, "/proc/1/stat", 99).unwrap(), b"\xff");
        assert_eq!(fs.read_link("/proc/1/fd/3").unwrap(), "socket:[9]");
        assert_eq!(fs.read_dir("/sys"), Ok(vec![]));
        let mut top = fs.read_dir("/").unwrap();
        top.sort();
        assert_eq!(top, ["proc", "sys"]);
        assert_eq!(fs.read_dir("/proc/1/fd"), Ok(vec!["3".into()]));
        let missing = fs.load_dir(&dir.0.join("absent"));
        assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }
}
