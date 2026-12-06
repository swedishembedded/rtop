// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for safe, race-free process
// management on Linux for its clients. If your team needs expertise in
// Linux systems programming then you can procure our services by sending an
// email to info@swedishembedded.com.

//! Signalling processes without ever hitting the wrong one.
//!
//! A target is a [`ProcessIdentity`] (PID + start time), never a bare PID or
//! a table row. Delivery opens a pidfd, then re-reads the start time of the
//! process the pidfd refers to: the pidfd pins that exact process, so if the
//! start time matches, the signal sent through it cannot reach a recycled
//! PID. Any mismatch aborts. Kernels without pidfd (< 5.3) get no
//! destructive actions at all rather than a racy fallback.
//!
//! Delivery is not success: after SIGTERM/SIGKILL the controller observes
//! whether the process actually exited, and reports a process stuck in
//! uninterruptible sleep as still present.

use std::time::Duration;

pub mod compose;
pub mod workload;

pub use compose::{ComposeController, ComposeProject, DockerCompose, NoCompose};
pub use workload::{
    CleanupTarget, DisabledWorkloads, DockerWorkloads, Unused, WorkloadAction, WorkloadController,
    WorkloadOutcome, WorkloadTarget,
};

use rtop_core::ProcessIdentity;
use rtop_linux::KernelError;
use rtop_linux::fs::{KernelFs, KernelFsExt};
use rtop_linux::parse::pid;
use rtop_linux::sys::PidFd;

/// What happened to one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Signal delivered; for terminating signals the process exited.
    Exited,
    /// Signal delivered (non-terminating signal, or exit not awaited).
    Delivered,
    /// Delivered, but the process is still present after the grace period.
    StillRunning {
        state: String,
    },
    /// The identity no longer matches a live process; nothing was sent.
    Gone,
    /// Refused by the kernel.
    PermissionDenied,
    /// Not attempted (actions disabled, no pidfd support, ...).
    Refused(String),
    Failed(String),
}

impl Outcome {
    pub fn describe(&self) -> String {
        match self {
            Outcome::Exited => "exited".into(),
            Outcome::Delivered => "signal delivered".into(),
            Outcome::StillRunning { state } if state == "disk_sleep" => "still present: in uninterruptible sleep (D); it exits when its kernel wait completes".into(),
            Outcome::StillRunning { state } => format!("still running ({state}); escalate with X (SIGKILL)"),
            Outcome::Gone => "not sent: the process already exited or its PID was reused".into(),
            Outcome::PermissionDenied => "permission denied".into(),
            Outcome::Refused(why) => format!("not sent: {why}"),
            Outcome::Failed(e) => format!("failed: {e}"),
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self, Outcome::Exited | Outcome::Delivered)
    }
}

/// Executes signals. Implementations must validate identity themselves.
pub trait ProcessController: Send + std::fmt::Debug {
    fn signal(&self, target: ProcessIdentity, signal: i32) -> Outcome;
}

/// How long to wait for exit after a terminating signal.
pub fn grace_period(signal: i32) -> Option<Duration> {
    match signal {
        libc::SIGKILL => Some(Duration::from_millis(500)),
        libc::SIGTERM | libc::SIGINT | libc::SIGQUIT | libc::SIGHUP => {
            Some(Duration::from_millis(1000))
        }
        _ => None,
    }
}

/// pidfd-based controller for the live system.
#[derive(Debug)]
pub struct PidfdController<F: KernelFs> {
    fs: F,
}

impl<F: KernelFs> PidfdController<F> {
    pub fn new(fs: F) -> Self {
        PidfdController { fs }
    }
}

/// Start time and state of the process `p` names now.
fn stat_of(fs: &dyn KernelFs, p: u32) -> Option<(u64, u8)> {
    fs.pid_stat(p, &mut Vec::new())
        .ok()
        .map(|s| (s.starttime, s.state))
}

/// A kernel refusal of `pidfd_open` or `pidfd_send_signal`.
fn refusal(e: KernelError) -> Outcome {
    match e {
        KernelError::NotFound => Outcome::Gone,
        KernelError::PermissionDenied => Outcome::PermissionDenied,
        e => Outcome::Failed(e.to_string()),
    }
}

/// The verdict once a terminating signal's grace period has passed without
/// the pidfd reporting an exit, from what the target's PID names `now`:
/// still running only if it is the same process and not a zombie.
fn after_grace(target: ProcessIdentity, now: Option<(u64, u8)>) -> Outcome {
    match now {
        Some((start, state)) if start == target.start_time_ticks && state != b'Z' => {
            Outcome::StillRunning {
                state: pid::state_name(state).into(),
            }
        }
        _ => Outcome::Exited,
    }
}

impl<F: KernelFs> ProcessController for PidfdController<F> {
    fn signal(&self, target: ProcessIdentity, signal: i32) -> Outcome {
        let fd = match PidFd::open(target.pid) {
            Ok(fd) => fd,
            Err(KernelError::Unsupported) => {
                return Outcome::Refused("kernel lacks pidfd_open (needs Linux 5.3+)".into());
            }
            Err(e) => return refusal(e),
        };
        // The pidfd now pins one specific process; verify it is ours.
        match stat_of(&self.fs, target.pid) {
            Some((start, _)) if start == target.start_time_ticks => {}
            _ => return Outcome::Gone,
        }
        if let Err(e) = fd.send_signal(signal) {
            return refusal(e);
        }
        let Some(grace) = grace_period(signal) else {
            return Outcome::Delivered;
        };
        if fd.wait_exit(grace) {
            return Outcome::Exited;
        }
        after_grace(target, stat_of(&self.fs, target.pid))
    }
}

/// Refuses everything (replays, fixtures, restricted mode).
#[derive(Debug)]
pub struct DisabledController(pub String);

impl ProcessController for DisabledController {
    fn signal(&self, _: ProcessIdentity, _: i32) -> Outcome {
        Outcome::Refused(self.0.clone())
    }
}

/// Whether this kernel supports pidfd-based actions (probed on ourselves).
pub fn pidfd_supported() -> bool {
    PidFd::open(std::process::id()).is_ok()
}

/// Reads the identity of a live PID (for CLI use by PID).
pub fn identity_of(fs: &dyn KernelFs, p: u32) -> Option<ProcessIdentity> {
    stat_of(fs, p).map(|(start_time_ticks, _)| ProcessIdentity {
        pid: p,
        start_time_ticks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_linux::RealKernelFs;
    use rtop_linux::fs::KernelFsExt;

    fn spawn() -> (std::process::Child, ProcessIdentity) {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let id = identity_of(&RealKernelFs::live(), child.id()).unwrap();
        (child, id)
    }

    #[test]
    fn terminate_observes_exit() {
        let (mut child, id) = spawn();
        let c = PidfdController::new(RealKernelFs::live());
        let reaper = std::thread::spawn(move || child.wait());
        assert_eq!(c.signal(id, libc::SIGTERM), Outcome::Exited);
        reaper.join().unwrap().unwrap();
    }

    #[test]
    fn stale_identity_is_never_signalled() {
        let (mut child, id) = spawn();
        let c = PidfdController::new(RealKernelFs::live());
        // Same PID, different start time: simulated PID reuse.
        let wrong = ProcessIdentity {
            pid: id.pid,
            start_time_ticks: id.start_time_ticks + 1,
        };
        assert_eq!(c.signal(wrong, libc::SIGKILL), Outcome::Gone);
        assert!(
            child.try_wait().unwrap().is_none(),
            "victim must be untouched"
        );
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(c.signal(id, libc::SIGKILL), Outcome::Gone);
    }

    #[test]
    fn after_the_grace_period_only_the_same_live_process_is_still_running() {
        let target = ProcessIdentity {
            pid: 7,
            start_time_ticks: 100,
        };
        let running = |state: &str| Outcome::StillRunning {
            state: state.into(),
        };
        assert_eq!(after_grace(target, Some((100, b'S'))), running("sleeping"));
        assert_eq!(
            after_grace(target, Some((100, b'D'))),
            running("disk_sleep")
        );
        // A zombie has exited; so has a process whose PID now names another.
        assert_eq!(after_grace(target, Some((100, b'Z'))), Outcome::Exited);
        assert_eq!(after_grace(target, Some((101, b'S'))), Outcome::Exited);
        assert_eq!(after_grace(target, None), Outcome::Exited);
    }

    #[test]
    fn kernel_errors_become_outcomes() {
        assert_eq!(refusal(KernelError::NotFound), Outcome::Gone);
        assert_eq!(
            refusal(KernelError::PermissionDenied),
            Outcome::PermissionDenied
        );
        // An invalid signal maps to Unsupported, which is a failure here, not
        // a missing pidfd.
        assert_eq!(
            refusal(KernelError::Unsupported),
            Outcome::Failed("unsupported".into())
        );
    }

    #[test]
    fn outcomes_say_what_happened() {
        let still = |s: &str| Outcome::StillRunning { state: s.into() }.describe();
        assert!(still("disk_sleep").contains("uninterruptible sleep"));
        assert_eq!(
            still("sleeping"),
            "still running (sleeping); escalate with X (SIGKILL)"
        );
        assert!(Outcome::Exited.is_success() && Outcome::Delivered.is_success());
        assert!(!Outcome::Gone.is_success() && !still("sleeping").is_empty());
    }

    #[test]
    fn a_process_that_ignores_sigterm_is_reported_still_running() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; echo ready; exec sleep 30"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // The trap is installed once the shell prints; `exec` keeps the
        // ignored disposition for sleep.
        let mut ready = [0u8; 6];
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut ready).unwrap();
        let id = identity_of(&RealKernelFs::live(), child.id()).unwrap();
        let c = PidfdController::new(RealKernelFs::live());
        assert_eq!(
            c.signal(id, libc::SIGTERM),
            Outcome::StillRunning {
                state: "sleeping".into()
            }
        );
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn kill_observes_exit_and_pidfd_is_supported_here() {
        assert!(pidfd_supported());
        let (mut child, id) = spawn();
        let c = PidfdController::new(RealKernelFs::live());
        let reaper = std::thread::spawn(move || child.wait());
        assert_eq!(c.signal(id, libc::SIGKILL), Outcome::Exited);
        reaper.join().unwrap().unwrap();
    }

    #[test]
    fn a_signal_the_kernel_rejects_is_a_failure_and_leaves_the_target_alone() {
        let (mut child, id) = spawn();
        let c = PidfdController::new(RealKernelFs::live());
        assert_eq!(c.signal(id, 1000), Outcome::Failed("unsupported".into()));
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn stop_and_continue_are_delivered() {
        let (mut child, id) = spawn();
        let c = PidfdController::new(RealKernelFs::live());
        assert_eq!(c.signal(id, libc::SIGSTOP), Outcome::Delivered);
        std::thread::sleep(Duration::from_millis(50));
        let state = RealKernelFs::live()
            .read_string(&format!("/proc/{}/stat", id.pid), 4096)
            .unwrap();
        assert_eq!(pid::stat(state.as_bytes()).unwrap().state, b'T');
        assert_eq!(c.signal(id, libc::SIGCONT), Outcome::Delivered);
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
