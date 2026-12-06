// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Docker Compose operations on a project file the operator named.
//!
//! rtop runs the Compose CLI with an explicit argument vector (never through
//! a shell) against the endpoint rtop observes, and only for a file given on
//! its command line: a path found in a container's labels is never run.
//! Output is kept to its last [`OUTPUT_TAIL`] bytes, so a long build cannot
//! grow rtop's memory.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use super::Endpoint;

/// Bytes of a command's output kept (its end).
pub const OUTPUT_TAIL: usize = 16 << 10;

/// A Compose file the operator named: an existing regular file, by its
/// canonical absolute path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComposeFile(PathBuf);

impl ComposeFile {
    pub fn new(path: &Path) -> Result<ComposeFile, String> {
        let canonical = std::fs::canonicalize(path)
            .map_err(|e| format!("compose file {}: {e}", path.display()))?;
        let meta = std::fs::metadata(&canonical).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err(format!(
                "compose file {}: not a regular file",
                path.display()
            ));
        }
        Ok(ComposeFile(canonical))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// What can be asked of a Compose project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposeAction {
    /// Create and start its services (`up -d`).
    Up,
    Pull,
    Build,
    /// Stop and remove its containers and networks; volumes are kept.
    Down,
    /// Its resolved configuration, as JSON (to learn the project's name).
    Config,
}

impl ComposeAction {
    pub fn verb(self) -> &'static str {
        match self {
            ComposeAction::Up => "up",
            ComposeAction::Pull => "pull",
            ComposeAction::Build => "build",
            ComposeAction::Down => "down",
            ComposeAction::Config => "config",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            ComposeAction::Up => &["up", "--detach"],
            ComposeAction::Pull => &["pull"],
            ComposeAction::Build => &["build"],
            ComposeAction::Down => &["down"],
            ComposeAction::Config => &["config", "--format", "json"],
        }
    }
}

/// The command that performs `action` on `file`.
pub fn compose_command(
    endpoint: &Endpoint,
    file: &ComposeFile,
    action: ComposeAction,
) -> Vec<String> {
    let mut argv: Vec<String> = ["docker", "--host", &endpoint.url(), "compose", "--file"]
        .map(str::to_owned)
        .to_vec();
    argv.push(file.path().display().to_string());
    argv.extend(action.args().iter().map(|a| (*a).to_owned()));
    argv
}

/// What a Compose command did: its status, and the end of its output.
#[derive(Debug, Clone)]
pub struct ComposeRun {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    /// The end of what it printed to stderr (Compose reports progress there).
    pub stderr: Vec<u8>,
}

/// Runs `action` on `file` until it ends.
pub fn run_compose(
    endpoint: &Endpoint,
    file: &ComposeFile,
    action: ComposeAction,
) -> io::Result<ComposeRun> {
    let argv = compose_command(endpoint, file, action);
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::other("empty command"))?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut err = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("no stderr"))?;
    let reader = std::thread::spawn(move || tail(&mut err));
    let mut out = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no stdout"))?;
    // The configuration is read whole (bounded); progress output by its end.
    let stdout = tail(&mut out)?;
    let status = child.wait()?;
    let stderr = reader
        .join()
        .map_err(|_| io::Error::other("stderr reader"))??;
    Ok(ComposeRun {
        status,
        stdout,
        stderr,
    })
}

/// The last [`OUTPUT_TAIL`] bytes of `r`.
fn tail(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(kept);
        }
        kept.extend_from_slice(buf.get(..n).unwrap_or_default());
        if kept.len() > OUTPUT_TAIL {
            kept.drain(..kept.len() - OUTPUT_TAIL);
        }
    }
}
