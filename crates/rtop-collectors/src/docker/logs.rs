// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The recent log of one container, read on demand while it is inspected.
//!
//! Logs are not telemetry: they never enter the graph or an export. The
//! last [`TAIL`] lines are read as they are now (never followed), so a log
//! that floods costs one bounded request per refresh, not a stream.

use rtop_core::ContainerIdentity;
use rtop_linux::docker::{ContainerId, DockerRead, LogLine, ReadRequest, decode_logs};
use serde_json::Value;

/// Lines read per refresh.
pub const TAIL: u32 = 200;

/// The last [`TAIL`] lines of `container`, or why there are none.
pub fn logs(
    daemon: &dyn DockerRead,
    container: &ContainerIdentity,
) -> Result<Vec<LogLine>, String> {
    let id = ContainerId::new(container.native_id()).ok_or("not a full container id")?;
    let inspected = daemon
        .read(&ReadRequest::InspectContainer(id.clone()))
        .map_err(|e| e.to_string())?;
    // A container with a terminal sends one raw stream, not frames.
    let tty = serde_json::from_slice::<Value>(&inspected)
        .ok()
        .and_then(|v| v.get("Config")?.get("Tty")?.as_bool())
        .unwrap_or(false);
    let body = daemon
        .read(&ReadRequest::Logs { id, tail: TAIL })
        .map_err(|e| e.to_string())?;
    let mut lines = decode_logs(&body, tty);
    let excess = lines.len().saturating_sub(TAIL as usize);
    lines.drain(..excess);
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{ContainerRuntime, EngineScope};
    use rtop_linux::docker::{DockerError, LogStream};

    #[derive(Debug)]
    struct Daemon(bool);

    impl DockerRead for Daemon {
        fn read(&self, r: &ReadRequest) -> Result<Vec<u8>, DockerError> {
            match r {
                ReadRequest::InspectContainer(_) => {
                    Ok(format!(r#"{{"Config":{{"Tty":{}}}}}"#, self.0).into_bytes())
                }
                ReadRequest::Logs { tail, .. } => {
                    assert_eq!(*tail, TAIL);
                    let mut body = vec![2, 0, 0, 0, 0, 0, 0, 5];
                    body.extend_from_slice(b"oops\n");
                    Ok(body)
                }
                _ => Err(DockerError::Status {
                    code: 404,
                    message: "no".into(),
                }),
            }
        }
    }

    #[test]
    fn a_containers_log_is_read_as_its_terminal_setting_says() {
        let c = ContainerIdentity::new(
            ContainerRuntime::Docker,
            EngineScope::Local,
            &"a".repeat(64),
        )
        .unwrap();
        let framed = logs(&Daemon(false), &c).unwrap();
        assert_eq!(
            (framed[0].stream, framed[0].text.as_str()),
            (LogStream::Stderr, "oops")
        );
        // With a terminal the same bytes are one raw stream, header and all.
        let raw = logs(&Daemon(true), &c).unwrap();
        assert_eq!(raw[0].stream, LogStream::Stdout);
        assert!(raw[0].text.ends_with("oops"));
    }
}
