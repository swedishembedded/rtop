// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! What the reducer takes in and what it asks the event loop to do.

use rtop_actions::{Outcome, WorkloadAction};
use rtop_collectors::inspect::ProcessDetail;
use rtop_core::ProcessIdentity;

use crate::input::{Key, MouseAction};
use crate::state::Target;

#[derive(Debug, Clone)]
pub enum Event {
    Key(Key),
    Mouse(MouseAction),
    Resize {
        width: u16,
        height: u16,
    },
    /// The graph changed (patches applied by the owner).
    GraphChanged,
    /// Periodic wake-up (expiring notices).
    Tick,
    ActionDone {
        target: Target,
        signal_name: &'static str,
        outcome: Outcome,
    },
    Detail(Result<Box<ProcessDetail>, (ProcessIdentity, String)>),
    /// The recent log of a container, or why it could not be read.
    Logs {
        container: rtop_core::ContainerIdentity,
        lines: Result<Vec<rtop_linux::docker::LogLine>, String>,
    },
    ComposeDone {
        project: String,
        action: rtop_linux::docker::ComposeAction,
        outcome: rtop_actions::WorkloadOutcome,
    },
    CleanupDone {
        target: rtop_actions::CleanupTarget,
        outcome: rtop_actions::WorkloadOutcome,
    },
    WorkloadDone {
        target: rtop_actions::WorkloadTarget,
        action: WorkloadAction,
        outcome: rtop_actions::WorkloadOutcome,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Deliver `signal` to each target, validating identity first.
    Signal {
        targets: Vec<Target>,
        signal: i32,
        signal_name: &'static str,
    },
    /// Carry out `action` on each container, checking its identity first.
    Workload {
        targets: Vec<rtop_actions::WorkloadTarget>,
        action: WorkloadAction,
    },
    /// A Compose operation on a trusted project.
    Compose {
        project: String,
        action: rtop_linux::docker::ComposeAction,
    },
    /// Remove each image or volume, once no container uses it.
    Cleanup(Vec<rtop_actions::CleanupTarget>),
    /// Hand the terminal to a shell in the container until it exits.
    Shell(rtop_actions::WorkloadTarget),
    /// Keep reading the recent log of a container (or stop with `None`).
    FollowLogs(Option<rtop_core::ContainerIdentity>),
    /// Start (or stop with `None`) deep inspection of a process.
    Inspect(Option<ProcessIdentity>),
    /// Expensive collection the current view needs.
    Subscribe {
        process_io: bool,
        socket_owners: bool,
        gpu_clients: bool,
    },
    Emergency(bool),
    Pause(bool),
    IntervalScale(f64),
    /// Put text on the clipboard (OSC 52).
    Copy(String),
    /// Stop rtop with SIGTSTP (Ctrl+Z).
    SuspendSelf,
    Quit,
}
