// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Thin, safe wrappers around the syscalls rtop needs.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use crate::fs::{FsUsage, KernelError};

fn err() -> KernelError {
    KernelError::from_io(&std::io::Error::last_os_error())
}

/// The result of a system call that returns a negative value on failure:
/// the value, or the kernel's error (read from `errno` at once).
pub(crate) fn check<T: Copy + PartialOrd + From<i8>>(r: T) -> Result<T, KernelError> {
    if r < T::from(0) { Err(err()) } else { Ok(r) }
}

pub fn statvfs(path: &Path) -> Result<FsUsage, KernelError> {
    let c = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| KernelError::Invalid("path"))?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid NUL-terminated path and a properly sized out-struct.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(err());
    }
    let frsize = s.f_frsize as u64;
    Ok(FsUsage {
        total_bytes: (s.f_blocks as u64).saturating_mul(frsize),
        free_bytes: (s.f_bfree as u64).saturating_mul(frsize),
        available_bytes: (s.f_bavail as u64).saturating_mul(frsize),
        total_inodes: s.f_files as u64,
        free_inodes: s.f_ffree as u64,
    })
}

/// `errno` of a failed read or write, for simulated kernel failures.
pub const EIO: i32 = libc::EIO;

/// Has the kernel send `SIGTERM` to the process `command` starts when its
/// parent dies, so it never outlives an rtop that could not clean up.
pub fn terminate_with_parent(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: prctl is async-signal-safe and touches no parent memory.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

/// CPU time the calling thread has used, excluding time spent waiting.
pub fn thread_cpu_time() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid out-pointer and a clock every Linux supports.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// Clock ticks per second (`USER_HZ`) used by `/proc/PID/stat` times.
pub fn clock_ticks() -> u64 {
    // SAFETY: sysconf has no memory-safety preconditions. On Linux this one
    // is a constant of the C library and cannot fail.
    unsafe { libc::sysconf(libc::_SC_CLK_TCK) as u64 }
}

pub fn page_size() -> u64 {
    // SAFETY: as above; the C library answers from the kernel's auxiliary
    // vector, so it cannot fail either.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 }
}

pub fn gettid() -> i32 {
    // SAFETY: gettid cannot fail.
    unsafe { libc::gettid() }
}

/// Sets the nice value of the calling *thread* (Linux nice is per-thread)
/// and returns the value actually in effect afterwards. Lowering below the
/// current value needs `CAP_SYS_NICE` or `RLIMIT_NICE`; on refusal the
/// thread keeps its current priority and that value is returned.
pub fn set_thread_nice(nice: i32) -> i32 {
    let tid = gettid() as libc::id_t;
    // SAFETY: setpriority/getpriority on our own thread id.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, tid, nice);
    }
    thread_nice()
}

/// The nice value of the calling thread.
pub fn thread_nice() -> i32 {
    let tid = gettid() as libc::id_t;
    // SAFETY: getpriority of our own thread id, which cannot fail; -1 is a
    // valid nice value.
    unsafe { libc::getpriority(libc::PRIO_PROCESS, tid) }
}

/// A stable handle to a process that cannot be redirected by PID reuse.
#[derive(Debug)]
pub struct PidFd {
    fd: OwnedFd,
    pub pid: u32,
}

impl PidFd {
    /// `pidfd_open(2)`. Fails with `Unsupported` on kernels < 5.3.
    pub fn open(pid: u32) -> Result<PidFd, KernelError> {
        let pid_t = libc::pid_t::try_from(pid).map_err(|_| KernelError::Invalid("pid"))?;
        // SAFETY: raw syscall with integer arguments.
        let fd = check(unsafe { libc::syscall(libc::SYS_pidfd_open, pid_t, 0) })?;
        // SAFETY: the kernel returned a fresh fd we now own.
        Ok(PidFd {
            fd: unsafe { OwnedFd::from_raw_fd(fd as i32) },
            pid,
        })
    }

    /// `pidfd_send_signal(2)`: delivered to exactly the process this handle
    /// was opened for, or fails with `NotFound` if it has exited.
    pub fn send_signal(&self, signal: i32) -> Result<(), KernelError> {
        // SAFETY: valid owned fd, null siginfo, zero flags.
        let r = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        check(r).map(|_| ())
    }

    /// Waits up to `timeout` for the process to exit (pidfd becomes
    /// readable). `true` if it exited.
    pub fn wait_exit(&self, timeout: Duration) -> bool {
        let mut pfd = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: one valid pollfd.
        // A pidfd reports an event only when its process exits.
        unsafe { libc::poll(&mut pfd, 1, ms) > 0 }
    }
}

/// A Linux signal known to this architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalInfo {
    pub number: i32,
    pub name: &'static str,
    pub description: &'static str,
}

/// Every standard signal plus the real-time range, numbered by this
/// architecture's libc constants rather than hard-coded values.
pub fn signals() -> Vec<SignalInfo> {
    let mut v = vec![
        SignalInfo {
            number: libc::SIGTERM,
            name: "SIGTERM",
            description: "Request termination",
        },
        SignalInfo {
            number: libc::SIGKILL,
            name: "SIGKILL",
            description: "Unconditionally terminate",
        },
        SignalInfo {
            number: libc::SIGINT,
            name: "SIGINT",
            description: "Interrupt (Ctrl+C)",
        },
        SignalInfo {
            number: libc::SIGHUP,
            name: "SIGHUP",
            description: "Hangup or reload configuration",
        },
        SignalInfo {
            number: libc::SIGQUIT,
            name: "SIGQUIT",
            description: "Quit with core dump",
        },
        SignalInfo {
            number: libc::SIGSTOP,
            name: "SIGSTOP",
            description: "Suspend execution",
        },
        SignalInfo {
            number: libc::SIGCONT,
            name: "SIGCONT",
            description: "Resume execution",
        },
        SignalInfo {
            number: libc::SIGTSTP,
            name: "SIGTSTP",
            description: "Terminal stop (Ctrl+Z)",
        },
        SignalInfo {
            number: libc::SIGUSR1,
            name: "SIGUSR1",
            description: "Application-defined 1",
        },
        SignalInfo {
            number: libc::SIGUSR2,
            name: "SIGUSR2",
            description: "Application-defined 2",
        },
        SignalInfo {
            number: libc::SIGABRT,
            name: "SIGABRT",
            description: "Abort with core dump",
        },
        SignalInfo {
            number: libc::SIGALRM,
            name: "SIGALRM",
            description: "Timer expired",
        },
        SignalInfo {
            number: libc::SIGPIPE,
            name: "SIGPIPE",
            description: "Broken pipe",
        },
        SignalInfo {
            number: libc::SIGCHLD,
            name: "SIGCHLD",
            description: "Child state changed",
        },
        SignalInfo {
            number: libc::SIGWINCH,
            name: "SIGWINCH",
            description: "Terminal window changed",
        },
        SignalInfo {
            number: libc::SIGTTIN,
            name: "SIGTTIN",
            description: "Background terminal read",
        },
        SignalInfo {
            number: libc::SIGTTOU,
            name: "SIGTTOU",
            description: "Background terminal write",
        },
        SignalInfo {
            number: libc::SIGURG,
            name: "SIGURG",
            description: "Urgent socket data",
        },
        SignalInfo {
            number: libc::SIGXCPU,
            name: "SIGXCPU",
            description: "CPU time limit exceeded",
        },
        SignalInfo {
            number: libc::SIGXFSZ,
            name: "SIGXFSZ",
            description: "File size limit exceeded",
        },
        SignalInfo {
            number: libc::SIGVTALRM,
            name: "SIGVTALRM",
            description: "Virtual timer expired",
        },
        SignalInfo {
            number: libc::SIGPROF,
            name: "SIGPROF",
            description: "Profiling timer expired",
        },
        SignalInfo {
            number: libc::SIGIO,
            name: "SIGIO",
            description: "I/O possible",
        },
        SignalInfo {
            number: libc::SIGPWR,
            name: "SIGPWR",
            description: "Power failure",
        },
        SignalInfo {
            number: libc::SIGSYS,
            name: "SIGSYS",
            description: "Bad system call",
        },
        SignalInfo {
            number: libc::SIGTRAP,
            name: "SIGTRAP",
            description: "Trace/breakpoint trap",
        },
        SignalInfo {
            number: libc::SIGBUS,
            name: "SIGBUS",
            description: "Bus error",
        },
        SignalInfo {
            number: libc::SIGFPE,
            name: "SIGFPE",
            description: "Arithmetic exception",
        },
        SignalInfo {
            number: libc::SIGILL,
            name: "SIGILL",
            description: "Illegal instruction",
        },
        SignalInfo {
            number: libc::SIGSEGV,
            name: "SIGSEGV",
            description: "Segmentation violation",
        },
    ];
    const RT_NAMES: [&str; 33] = [
        "SIGRTMIN",
        "SIGRTMIN+1",
        "SIGRTMIN+2",
        "SIGRTMIN+3",
        "SIGRTMIN+4",
        "SIGRTMIN+5",
        "SIGRTMIN+6",
        "SIGRTMIN+7",
        "SIGRTMIN+8",
        "SIGRTMIN+9",
        "SIGRTMIN+10",
        "SIGRTMIN+11",
        "SIGRTMIN+12",
        "SIGRTMIN+13",
        "SIGRTMIN+14",
        "SIGRTMIN+15",
        "SIGRTMIN+16",
        "SIGRTMIN+17",
        "SIGRTMIN+18",
        "SIGRTMIN+19",
        "SIGRTMIN+20",
        "SIGRTMIN+21",
        "SIGRTMIN+22",
        "SIGRTMIN+23",
        "SIGRTMIN+24",
        "SIGRTMIN+25",
        "SIGRTMIN+26",
        "SIGRTMIN+27",
        "SIGRTMIN+28",
        "SIGRTMIN+29",
        "SIGRTMIN+30",
        "SIGRTMIN+31",
        "SIGRTMIN+32",
    ];
    let (lo, hi) = (libc::SIGRTMIN(), libc::SIGRTMAX());
    for (i, n) in (lo..=hi).enumerate() {
        if let Some(name) = RT_NAMES.get(i) {
            v.push(SignalInfo {
                number: n,
                name,
                description: "Real-time, application-defined",
            });
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_have_their_own_ids_cpu_time_and_nice() {
        let me = gettid();
        let (other, spun) = std::thread::spawn(|| {
            // Spinning costs CPU time, however busy the host is.
            let (start, deadline) = (
                thread_cpu_time(),
                std::time::Instant::now() + Duration::from_secs(5),
            );
            while thread_cpu_time() - start < Duration::from_millis(10)
                && std::time::Instant::now() < deadline
            {
                std::hint::black_box(0u64);
            }
            (gettid(), thread_cpu_time() - start)
        })
        .join()
        .unwrap();
        assert_ne!(me, other);
        assert!(Path::new(&format!("/proc/self/task/{me}")).exists());
        assert!(spun >= Duration::from_millis(10), "{spun:?}");
        // Sleeping does not.
        let before = thread_cpu_time();
        std::thread::sleep(Duration::from_millis(30));
        assert!(thread_cpu_time() - before < Duration::from_millis(10));
        let nice = std::thread::spawn(|| (set_thread_nice(7), thread_nice()))
            .join()
            .unwrap();
        assert_eq!(nice, (7, 7));
        // Linux reports /proc times in USER_HZ, 100 on every supported
        // architecture; pages are at least 4 KiB and a power of two.
        assert_eq!(clock_ticks(), 100);
        assert!(page_size() >= 4096 && page_size().is_power_of_two());
    }

    #[test]
    fn a_child_ends_with_the_thread_that_started_it() {
        // The death signal follows the thread that spawned the child.
        let mut child = std::thread::spawn(|| {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("30");
            terminate_with_parent(&mut cmd);
            cmd.spawn().unwrap()
        })
        .join()
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() > deadline {
                child.kill().unwrap();
                panic!("the child outlived the thread that started it");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGTERM)
        );
    }

    #[test]
    fn a_negative_return_is_the_kernels_error() {
        assert_eq!(check(0), Ok(0));
        assert_eq!(check(7isize), Ok(7));
        // SAFETY: closing an invalid descriptor only sets errno.
        assert_eq!(
            check(unsafe { libc::close(-1) }),
            Err(KernelError::Os(libc::EBADF))
        );
        // A kernel without pidfd_open answers ENOSYS: unsupported, not a failure.
        let enosys = std::io::Error::from_raw_os_error(libc::ENOSYS);
        assert_eq!(KernelError::from_io(&enosys), KernelError::Unsupported);
    }

    #[test]
    fn pidfd_signals_only_the_opened_process() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let fd = PidFd::open(child.id()).unwrap();
        assert!(!fd.wait_exit(Duration::from_millis(10)), "still running");
        fd.send_signal(libc::SIGKILL).unwrap();
        assert!(fd.wait_exit(Duration::from_secs(5)));
        child.wait().unwrap();
        // After reaping, the handle refers to a dead process: no redirection.
        assert_eq!(fd.send_signal(libc::SIGKILL), Err(KernelError::NotFound));
    }

    #[test]
    fn signal_table_is_architecture_numbered_and_unique() {
        let s = signals();
        assert!(
            s.iter()
                .any(|x| x.name == "SIGKILL" && x.number == libc::SIGKILL)
        );
        let mut nums: Vec<_> = s.iter().map(|x| x.number).collect();
        nums.sort();
        nums.dedup();
        assert_eq!(nums.len(), s.len());
    }

    #[test]
    fn thread_nice_cannot_be_raised_above_19() {
        let handle = std::thread::spawn(|| set_thread_nice(30));
        assert_eq!(handle.join().unwrap(), 19);
    }

    #[test]
    fn statvfs_root() {
        let u = statvfs(Path::new("/")).unwrap();
        assert!(u.total_bytes >= u.free_bytes);
    }
}
