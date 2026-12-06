// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! A shell in a container, handed the terminal.
//!
//! rtop does not emulate a terminal: it runs the Docker CLI with an explicit
//! argument vector (never through a shell), against the endpoint rtop
//! observes and the container's full id, and waits for it. The caller hands
//! the terminal over first and takes it back after.

use std::io;
use std::process::{Command, ExitStatus};

use super::{ContainerId, Endpoint};

/// The command that opens a shell in `id`: shown to the operator, and run.
pub fn shell_command(endpoint: &Endpoint, id: &ContainerId) -> Vec<String> {
    [
        "docker",
        "--host",
        &endpoint.url(),
        "exec",
        "-it",
        id.as_str(),
        "sh",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Runs a shell in `id` on this terminal until it exits.
pub fn exec_shell(endpoint: &Endpoint, id: &ContainerId) -> io::Result<ExitStatus> {
    let argv = shell_command(endpoint, id);
    Command::new(&argv[0]).args(&argv[1..]).status()
}
