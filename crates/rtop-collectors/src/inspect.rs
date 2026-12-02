// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! On-demand deep inspection of one process (progressive reveal level 3).
//!
//! These reads are too expensive to repeat for every process every second
//! (smaps walks every mapping, fd tables can hold millions of entries), so
//! they happen only for the process the user opened, bounded in size, and
//! only after confirming the PID still belongs to the same process.
//! Environment variables are never read: they routinely hold credentials.

use rtop_core::ProcessIdentity;
use rtop_core::text::sanitize;
use rtop_linux::KernelError;
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::pid::{self, FdTarget, SmapsRollup};

use crate::SMALL;

const MAX_FDS: usize = 4096;
const MAX_THREADS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct ThreadInfo {
    pub tid: u32,
    pub name: String,
    pub state: &'static str,
    pub cpu_time_seconds: f64,
    pub last_cpu: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FdInfo {
    pub fd: u32,
    pub kind: &'static str,
    pub target: String,
    pub socket_inode: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessDetail {
    pub identity: ProcessIdentity,
    pub exe: Result<String, KernelError>,
    pub cwd: Result<String, KernelError>,
    pub memory: Result<SmapsRollup, KernelError>,
    pub threads: Vec<ThreadInfo>,
    pub threads_truncated: bool,
    pub fds: Result<Vec<FdInfo>, KernelError>,
    pub fds_truncated: bool,
    pub limits: Result<Vec<(String, String, String)>, KernelError>,
    pub oom_score: Option<i64>,
    pub wchan: Option<String>,
    pub namespaces: Vec<(String, String)>,
}

/// Inspects `identity`; fails with `NotFound` if the PID now belongs to a
/// different process (or none).
pub fn inspect(
    fs: &dyn KernelFs,
    identity: ProcessIdentity,
    clock_ticks: u64,
) -> Result<ProcessDetail, KernelError> {
    let base = format!("/proc/{}", identity.pid);
    // A pid that names another process, or no parsable one, is not found;
    // a refused read says so.
    let verify = |fs: &dyn KernelFs| match fs.pid_stat(identity.pid, &mut Vec::new()) {
        Ok(s) if s.starttime == identity.start_time_ticks => Ok(()),
        Ok(_) | Err(KernelError::Invalid(_)) => Err(KernelError::NotFound),
        Err(e) => Err(e),
    };
    verify(fs)?;

    let (threads, threads_truncated) = threads(fs, &base, clock_ticks);
    let (fds, fds_truncated) = match descriptors(fs, &base) {
        Ok((fds, truncated)) => (Ok(fds), truncated),
        Err(e) => (Err(e), false),
    };
    let limits = limits(fs, &base);

    let mut namespaces = Vec::new();
    for ns in ["cgroup", "ipc", "mnt", "net", "pid", "time", "user", "uts"] {
        if let Ok(l) = fs.read_link(&format!("{base}/ns/{ns}")) {
            namespaces.push((ns.to_owned(), l));
        }
    }

    let detail = ProcessDetail {
        identity,
        exe: fs
            .read_link(&format!("{base}/exe"))
            .map(|s| sanitize(&s).into_owned()),
        cwd: fs
            .read_link(&format!("{base}/cwd"))
            .map(|s| sanitize(&s).into_owned()),
        memory: fs
            .read_string(&format!("{base}/smaps_rollup"), SMALL)
            .map(|t| pid::smaps_rollup(&t)),
        threads,
        threads_truncated,
        fds,
        fds_truncated,
        limits,
        oom_score: fs.read_i64(&format!("{base}/oom_score")).ok(),
        wchan: fs
            .read_attr(&format!("{base}/wchan"))
            .ok()
            .filter(|w| !w.is_empty() && w != "0")
            .map(|w| sanitize(&w).into_owned()),
        namespaces,
    };
    // The PID could have been recycled while we read: verify again so the
    // result never mixes two processes.
    verify(fs)?;
    Ok(detail)
}

/// The first MAX_THREADS threads by id, and whether there were more.
fn threads(fs: &dyn KernelFs, base: &str, clock_ticks: u64) -> (Vec<ThreadInfo>, bool) {
    let ticks = clock_ticks.max(1) as f64;
    let mut tids: Vec<u32> = fs
        .read_dir(&format!("{base}/task"))
        .unwrap_or_default()
        .iter()
        .filter_map(|t| t.parse().ok())
        .collect();
    tids.sort_unstable();
    let mut threads = Vec::new();
    let mut buf = Vec::new();
    for tid in tids {
        // Truncated only when a thread is left over after the bound.
        if threads.len() >= MAX_THREADS {
            return (threads, true);
        }
        if fs
            .read(&format!("{base}/task/{tid}/stat"), &mut buf, SMALL)
            .is_err()
        {
            continue;
        }
        if let Some(st) = pid::stat(&buf) {
            threads.push(ThreadInfo {
                tid,
                name: sanitize(&String::from_utf8_lossy(&st.comm)).into_owned(),
                state: pid::state_name(st.state),
                cpu_time_seconds: (st.utime + st.stime) as f64 / ticks,
                last_cpu: st.processor,
            });
        }
    }
    (threads, false)
}

/// The first MAX_FDS open descriptors by number, and whether there were
/// more.
fn descriptors(fs: &dyn KernelFs, base: &str) -> Result<(Vec<FdInfo>, bool), KernelError> {
    let mut nums: Vec<u32> = fs
        .read_dir(&format!("{base}/fd"))?
        .iter()
        .filter_map(|n| n.parse().ok())
        .collect();
    nums.sort_unstable();
    let truncated = nums.len() > MAX_FDS;
    nums.truncate(MAX_FDS);
    let fds = nums
        .into_iter()
        .filter_map(|fd| {
            let link = fs.read_link(&format!("{base}/fd/{fd}")).ok()?;
            let (kind, socket_inode) = match pid::fd_target(&link) {
                FdTarget::Socket(ino) => ("socket", Some(ino)),
                FdTarget::Pipe(_) => ("pipe", None),
                FdTarget::AnonInode(_) => ("anon_inode", None),
                FdTarget::Path(p) if p.starts_with("/dev/") => ("device", None),
                FdTarget::Path(_) => ("file", None),
            };
            Some(FdInfo {
                fd,
                kind,
                target: sanitize(&link).into_owned(),
                socket_inode,
            })
        })
        .collect();
    Ok((fds, truncated))
}

/// The resource limits: name, soft and hard value.
fn limits(fs: &dyn KernelFs, base: &str) -> Result<Vec<(String, String, String)>, KernelError> {
    fs.read_string(&format!("{base}/limits"), SMALL).map(|t| {
        t.lines()
            .skip(1)
            .filter_map(|l| {
                // Columns are fixed-width: name (26), soft (21), hard (21), units.
                let name = l.get(..26)?.trim().to_owned();
                let soft = l.get(26..47)?.trim().to_owned();
                let hard = l.get(47..68)?.trim().to_owned();
                Some((name, soft, hard))
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_linux::fs::FsUsage;
    use rtop_linux::{MemoryKernelFs, RealKernelFs};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PID: u32 = 4242;
    const START: u64 = 5000;
    const BASE: &str = "/proc/4242";

    /// A stat line of the 52 fields kernels write, with the ones inspected
    /// set and the rest zero.
    fn stat_line(
        pid: u32,
        comm: &str,
        state: char,
        ticks: (u64, u64),
        start: u64,
        cpu: u32,
    ) -> String {
        let mut f = vec!["0".to_owned(); 50];
        f[0] = state.to_string();
        f[14 - 3] = ticks.0.to_string();
        f[15 - 3] = ticks.1.to_string();
        f[20 - 3] = "1".into();
        f[22 - 3] = start.to_string();
        f[39 - 3] = cpu.to_string();
        format!("{pid} ({comm}) {}\n", f.join(" "))
    }

    fn identity() -> ProcessIdentity {
        ProcessIdentity {
            pid: PID,
            start_time_ticks: START,
        }
    }

    /// A process that exists and nothing else about it.
    fn process() -> MemoryKernelFs {
        let fs = MemoryKernelFs::new();
        fs.file(
            &format!("{BASE}/stat"),
            stat_line(PID, "worker", 'S', (0, 0), START, 0),
        );
        fs
    }

    #[test]
    fn a_pid_that_is_not_the_process_asked_for_is_not_found() {
        let fs = process();
        let other = ProcessIdentity {
            start_time_ticks: START + 1,
            ..identity()
        };
        assert_eq!(inspect(&fs, other, 100), Err(KernelError::NotFound));
        fs.file(&format!("{BASE}/stat"), "not a stat line");
        assert_eq!(inspect(&fs, identity(), 100), Err(KernelError::NotFound));
        fs.remove(BASE);
        assert_eq!(inspect(&fs, identity(), 100), Err(KernelError::NotFound));
        fs.fail(&format!("{BASE}/stat"), KernelError::PermissionDenied);
        assert_eq!(
            inspect(&fs, identity(), 100),
            Err(KernelError::PermissionDenied)
        );
    }

    /// Serves a different process under the pid once the first stat read
    /// is over, as a recycled pid would look.
    #[derive(Debug)]
    struct Recycled {
        inner: MemoryKernelFs,
        stat_reads: AtomicUsize,
        later: String,
    }

    impl KernelFs for Recycled {
        fn read(&self, path: &str, buf: &mut Vec<u8>, limit: usize) -> Result<(), KernelError> {
            if path == format!("{BASE}/stat")
                && self.stat_reads.fetch_add(1, Ordering::Relaxed) >= 1
            {
                buf.extend_from_slice(self.later.as_bytes());
                return Ok(());
            }
            self.inner.read(path, buf, limit)
        }
        fn read_dir(&self, path: &str) -> Result<Vec<String>, KernelError> {
            self.inner.read_dir(path)
        }
        fn read_link(&self, path: &str) -> Result<String, KernelError> {
            self.inner.read_link(path)
        }
        fn statvfs(&self, path: &str) -> Result<FsUsage, KernelError> {
            self.inner.statvfs(path)
        }
    }

    #[test]
    fn a_pid_recycled_during_the_inspection_never_mixes_two_processes() {
        let fs = Recycled {
            inner: process(),
            stat_reads: AtomicUsize::new(0),
            later: stat_line(PID, "intruder", 'R', (0, 0), START + 77, 0),
        };
        assert_eq!(inspect(&fs, identity(), 100), Err(KernelError::NotFound));
        assert!(fs.stat_reads.load(Ordering::Relaxed) >= 2);
    }

    #[test]
    fn threads_are_listed_in_order_with_their_state_and_cpu_time() {
        let fs = process();
        let thread = |tid: u32, comm: &str, state, ticks, cpu| {
            fs.file(
                &format!("{BASE}/task/{tid}/stat"),
                stat_line(tid, comm, state, ticks, START, cpu),
            );
        };
        thread(PID, "worker", 'S', (150, 50), 3);
        thread(10000, "io\x1b[31m-pool", 'R', (30, 0), 12);
        // A thread that exited between listing and reading, one whose stat
        // is garbage, and entries that are not thread ids.
        fs.dir(&format!("{BASE}/task/4300"));
        fs.file(&format!("{BASE}/task/4301/stat"), "garbage");
        fs.fail(
            &format!("{BASE}/task/4302/stat"),
            KernelError::PermissionDenied,
        );
        fs.dir(&format!("{BASE}/task/self"));
        let d = inspect(&fs, identity(), 100).unwrap();
        let seen: Vec<_> = d
            .threads
            .iter()
            .map(|t| {
                (
                    t.tid,
                    t.name.as_str(),
                    t.state,
                    t.cpu_time_seconds,
                    t.last_cpu,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (PID, "worker", "sleeping", 2.0, Some(3)),
                (10000, "io\\x1b[31m-pool", "running", 0.3, Some(12)),
            ]
        );
        assert!(!d.threads_truncated);
    }

    #[test]
    fn a_zero_clock_rate_does_not_divide_by_zero() {
        let fs = process();
        fs.file(
            &format!("{BASE}/task/{PID}/stat"),
            stat_line(PID, "worker", 'S', (100, 0), START, 0),
        );
        let d = inspect(&fs, identity(), 0).unwrap();
        assert_eq!(d.threads[0].cpu_time_seconds, 100.0);
    }

    #[test]
    fn threads_and_descriptors_are_bounded_and_the_cut_is_reported() {
        for (count, truncated) in [(MAX_THREADS, false), (MAX_THREADS + 1, true)] {
            let fs = process();
            for tid in 1..=count {
                fs.file(
                    &format!("{BASE}/task/{tid}/stat"),
                    stat_line(tid as u32, "t", 'S', (0, 0), START, 0),
                );
            }
            let d = inspect(&fs, identity(), 100).unwrap();
            assert_eq!(d.threads.len(), MAX_THREADS, "{count} threads");
            assert_eq!(d.threads_truncated, truncated, "{count} threads");
            assert_eq!(d.threads.last().unwrap().tid, MAX_THREADS as u32);
        }
        for (count, truncated) in [(MAX_FDS, false), (MAX_FDS + 1, true)] {
            let fs = process();
            for fd in 0..count {
                fs.link(&format!("{BASE}/fd/{fd}"), "/dev/null");
            }
            let d = inspect(&fs, identity(), 100).unwrap();
            let fds = d.fds.unwrap();
            assert_eq!(fds.len(), MAX_FDS, "{count} descriptors");
            assert_eq!(d.fds_truncated, truncated, "{count} descriptors");
            assert_eq!(fds.last().unwrap().fd, MAX_FDS as u32 - 1);
        }
    }

    #[test]
    fn descriptors_are_classified_by_what_they_point_to() {
        let fs = process();
        for (fd, target) in [
            (0, "/dev/null"),
            (1, "socket:[8812]"),
            (2, "pipe:[77]"),
            (3, "anon_inode:[eventfd]"),
            (10, "/home/demo/notes.txt"),
            (9, "/dev/pts/3"),
            (11, "/home/demo/dev/not-a-device"),
            (12, "/tmp/log\x1b[2Jfile"),
        ] {
            fs.link(&format!("{BASE}/fd/{fd}"), target);
        }
        // An entry that is not a number, and one that vanished unreadable.
        fs.link(&format!("{BASE}/fd/notanumber"), "/dev/null");
        fs.fail(&format!("{BASE}/fd/13"), KernelError::NotFound);
        let d = inspect(&fs, identity(), 100).unwrap();
        let seen: Vec<_> = d
            .fds
            .unwrap()
            .into_iter()
            .map(|f| (f.fd, f.kind, f.target, f.socket_inode))
            .collect();
        let owned = |fd, kind, target: &str, ino| (fd, kind, target.to_owned(), ino);
        assert_eq!(
            seen,
            [
                owned(0, "device", "/dev/null", None),
                owned(1, "socket", "socket:[8812]", Some(8812)),
                owned(2, "pipe", "pipe:[77]", None),
                owned(3, "anon_inode", "anon_inode:[eventfd]", None),
                owned(9, "device", "/dev/pts/3", None),
                owned(10, "file", "/home/demo/notes.txt", None),
                owned(11, "file", "/home/demo/dev/not-a-device", None),
                owned(12, "file", "/tmp/log\\x1b[2Jfile", None),
            ]
        );
    }

    #[test]
    fn what_cannot_be_read_is_the_kernels_error_in_its_own_field() {
        let fs = process();
        let d = inspect(&fs, identity(), 100).unwrap();
        assert!(d.threads.is_empty());
        assert_eq!(d.fds, Err(KernelError::NotFound));
        assert_eq!(d.exe, Err(KernelError::NotFound));
        assert_eq!(d.cwd, Err(KernelError::NotFound));
        assert_eq!(d.memory, Err(KernelError::NotFound));
        assert_eq!(d.limits, Err(KernelError::NotFound));
        assert_eq!((d.oom_score, d.wchan), (None, None));
        assert!(d.namespaces.is_empty());
        fs.fail(&format!("{BASE}/fd"), KernelError::PermissionDenied);
        fs.fail(&format!("{BASE}/exe"), KernelError::PermissionDenied);
        let d = inspect(&fs, identity(), 100).unwrap();
        assert_eq!(d.fds, Err(KernelError::PermissionDenied));
        assert_eq!(d.exe, Err(KernelError::PermissionDenied));
    }

    #[test]
    fn executable_directory_memory_and_oom_score_are_read() {
        let fs = process();
        fs.link(&format!("{BASE}/exe"), "/usr/bin/worker")
            .link(&format!("{BASE}/cwd"), "/srv/jobs\x1b[0m")
            .file(
                &format!("{BASE}/smaps_rollup"),
                "Rss:   2048 kB\nPss:   1024 kB\nShared_Clean: 100 kB\nShared_Dirty: 20 kB\n\
                 Private_Clean: 5 kB\nPrivate_Dirty: 7 kB\nSwap: 3 kB\n",
            )
            .file(&format!("{BASE}/oom_score"), "667\n");
        let d = inspect(&fs, identity(), 100).unwrap();
        assert_eq!(d.identity, identity());
        assert_eq!(d.exe, Ok("/usr/bin/worker".to_owned()));
        assert_eq!(d.cwd, Ok("/srv/jobs\\x1b[0m".to_owned()));
        let m = d.memory.unwrap();
        assert_eq!(
            (m.rss, m.pss, m.shared, m.private, m.swap),
            (
                Some(2048 * 1024),
                Some(1024 * 1024),
                Some(120 * 1024),
                Some(12 * 1024),
                Some(3 * 1024)
            )
        );
        assert_eq!(d.oom_score, Some(667));
        fs.file(&format!("{BASE}/oom_score"), "high\n");
        assert_eq!(inspect(&fs, identity(), 100).unwrap().oom_score, None);
    }

    #[test]
    fn limits_are_read_from_their_fixed_width_columns() {
        let fs = process();
        let row = |name: &str, soft: &str, hard: &str, units: &str| {
            format!("{name:<26}{soft:<21}{hard:<21}{units}\n")
        };
        fs.file(
            &format!("{BASE}/limits"),
            row("Limit", "Soft Limit", "Hard Limit", "Units")
                + &row("Max cpu time", "unlimited", "unlimited", "seconds")
                + &row("Max open files", "1024", "524288", "files")
                + "Max short row 1 2\n",
        );
        let d = inspect(&fs, identity(), 100).unwrap();
        assert_eq!(
            d.limits.unwrap(),
            [
                ("Max cpu time", "unlimited", "unlimited"),
                ("Max open files", "1024", "524288"),
            ]
            .map(|(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned()))
        );
    }

    #[test]
    fn wait_channel_and_namespaces_are_reported_when_there_are_any() {
        let fs = process();
        fs.link(&format!("{BASE}/ns/pid"), "pid:[4026531836]")
            .link(&format!("{BASE}/ns/net"), "net:[4026531840]")
            .link(&format!("{BASE}/ns/cgroup"), "cgroup:[4026531835]");
        for (wchan, expected) in [
            ("do_epoll_wait\n", Some("do_epoll_wait")),
            ("0\n", None),
            ("\n", None),
            ("ep\x1b[1mpoll", Some("ep\\x1b[1mpoll")),
        ] {
            fs.file(&format!("{BASE}/wchan"), wchan);
            let d = inspect(&fs, identity(), 100).unwrap();
            assert_eq!(d.wchan.as_deref(), expected, "{wchan:?}");
        }
        let d = inspect(&fs, identity(), 100).unwrap();
        // In the order of the kernel's namespace list, not alphabetically.
        assert_eq!(
            d.namespaces,
            [
                ("cgroup", "cgroup:[4026531835]"),
                ("net", "net:[4026531840]"),
                ("pid", "pid:[4026531836]"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }

    #[test]
    fn the_running_process_can_be_inspected() {
        let fs = RealKernelFs::live();
        let me = std::process::id();
        let mut buf = Vec::new();
        fs.read(&format!("/proc/{me}/stat"), &mut buf, SMALL)
            .unwrap();
        let start = pid::stat(&buf).unwrap().starttime;
        let d = inspect(
            &fs,
            ProcessIdentity {
                pid: me,
                start_time_ticks: start,
            },
            100,
        )
        .unwrap();
        assert!(!d.threads.is_empty());
        assert!(d.fds.unwrap().iter().any(|f| f.fd <= 2));
        assert!(d.exe.is_ok());
    }
}
