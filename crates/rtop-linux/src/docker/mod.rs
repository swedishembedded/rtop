// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for observing and managing
// containerised workloads safely from system tools for its clients. If your
// team needs expertise in container runtimes and their APIs then you can
// procure our services by sending an email to info@swedishembedded.com.

//! The Docker Engine API, spoken over the daemon's local Unix socket.
//!
//! Only typed [`ReadRequest`]s and [`ControlRequest`]s reach the daemon, so
//! no caller can send an arbitrary path; ids in paths are validated. Reading
//! and changing are separate traits, so code that only observes cannot
//! change anything. A change is sent once and never retried: after a timeout
//! its effect is unknown, and the caller says so rather than guessing. Every request has an absolute
//! deadline that a trickle of bytes cannot extend, and headers and bodies are
//! bounded. The API version is negotiated once through `/_ping` and pinned
//! between [`MIN_API`] and [`MAX_API`]. Replies are returned as bytes: what
//! they mean is the caller's business.

mod client;
mod compose;
mod endpoint;
mod exec;
mod http;
mod logs;
mod request;

use std::fmt;

pub use client::{Change, DockerClient, DockerControl, DockerRead, MAX_API, MIN_API};
pub use compose::{
    ComposeAction, ComposeFile, ComposeRun, OUTPUT_TAIL, compose_command, run_compose,
};
pub use endpoint::{DEFAULT_SOCKET, Endpoint};
pub use exec::{exec_shell, shell_command};
pub use http::{Limits, Response, read_response};
pub use logs::{LogLine, LogStream, MAX_LOG_LINE, decode_logs};
pub use request::{ContainerId, ControlRequest, ImageId, ReadRequest, STOP_SECONDS, VolumeName};

/// Why a request to the daemon did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerError {
    /// No daemon at the endpoint: no socket, or nobody listening.
    Unreachable(String),
    /// The socket, or the daemon's authorization, refused rtop.
    PermissionDenied(String),
    TimedOut,
    /// The daemon's API is older than [`MIN_API`].
    UnsupportedVersion(String),
    /// The daemon answered with an error status and this message.
    Status {
        code: u16,
        message: String,
    },
    /// The reply broke the protocol.
    Protocol(&'static str),
    /// The reply exceeded a limit.
    TooLarge,
}

impl fmt::Display for DockerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DockerError::Unreachable(why) => write!(f, "docker daemon unreachable: {why}"),
            DockerError::PermissionDenied(why) => write!(f, "docker refused access: {why}"),
            DockerError::TimedOut => f.write_str("docker daemon did not answer in time"),
            DockerError::UnsupportedVersion(v) => {
                write!(f, "docker API {v} is older than {MIN_API}")
            }
            DockerError::Status { code, message } => write!(f, "docker: HTTP {code}: {message}"),
            DockerError::Protocol(what) => write!(f, "docker: {what}"),
            DockerError::TooLarge => f.write_str("docker reply too large"),
        }
    }
}

impl std::error::Error for DockerError {}

#[cfg(test)]
mod tests;
