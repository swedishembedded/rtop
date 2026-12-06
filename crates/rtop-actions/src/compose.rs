// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Operations on a Compose project whose file the operator named
//! (`--compose-file`): up, pull, build and down. A project found only
//! through its containers' labels is never operated on this way; its
//! containers can still be started, stopped and restarted one by one.

use rtop_linux::docker::{ComposeAction, ComposeFile, Endpoint, run_compose};

use crate::WorkloadOutcome;

/// A trusted Compose project: its name, as Compose resolves it, and its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeProject {
    pub name: String,
    pub file: ComposeFile,
}

/// Runs Compose operations.
pub trait ComposeController: Send + std::fmt::Debug {
    fn run(&self, project: &ComposeProject, action: ComposeAction) -> WorkloadOutcome;
}

/// The Compose CLI against the endpoint rtop observes.
#[derive(Debug)]
pub struct DockerCompose {
    endpoint: Endpoint,
}

impl DockerCompose {
    pub fn new(endpoint: Endpoint) -> Self {
        DockerCompose { endpoint }
    }

    /// The project `file` defines, as Compose names it.
    pub fn resolve(&self, file: ComposeFile) -> Result<ComposeProject, String> {
        let run =
            run_compose(&self.endpoint, &file, ComposeAction::Config).map_err(|e| e.to_string())?;
        if !run.status.success() {
            return Err(last_lines(&run.stderr));
        }
        let config: serde_json::Value = serde_json::from_slice(&run.stdout)
            .map_err(|_| "compose config: invalid JSON".to_owned())?;
        let name = config
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or("compose config names no project")?;
        Ok(ComposeProject {
            name: name.to_owned(),
            file,
        })
    }
}

impl ComposeController for DockerCompose {
    fn run(&self, project: &ComposeProject, action: ComposeAction) -> WorkloadOutcome {
        match run_compose(&self.endpoint, &project.file, action) {
            Ok(run) if run.status.success() => WorkloadOutcome::Done,
            Ok(run) => WorkloadOutcome::Failed(last_lines(&run.stderr)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                WorkloadOutcome::Refused("the docker command is not installed".into())
            }
            Err(e) => WorkloadOutcome::Failed(e.to_string()),
        }
    }
}

/// Refuses every operation, saying why.
#[derive(Debug)]
pub struct NoCompose(pub String);

impl ComposeController for NoCompose {
    fn run(&self, _: &ComposeProject, _: ComposeAction) -> WorkloadOutcome {
        WorkloadOutcome::Refused(self.0.clone())
    }
}

/// The last three lines of a command's output, without terminal controls.
fn last_lines(out: &[u8]) -> String {
    let text = String::from_utf8_lossy(out);
    let mut lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let shown = lines.split_off(lines.len().saturating_sub(3)).join(" / ");
    rtop_core::text::sanitize(&shown).into_owned()
}

#[cfg(test)]
mod tests {
    use super::last_lines;

    #[test]
    fn a_failure_reports_the_last_lines_without_terminal_controls() {
        let out = b"pulling\n\nstep 1\nstep 2\n\x1b[31merror: no such image\x1b[0m\n";
        let shown = last_lines(out);
        assert!(shown.starts_with("step 1 / step 2 / "), "{shown}");
        assert!(shown.contains("error: no such image"), "{shown}");
        assert!(!shown.contains('\x1b'), "{shown:?}");
    }
}
