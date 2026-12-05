// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Which daemon rtop talks to.

use std::path::Path;

pub const DEFAULT_SOCKET: &str = "/var/run/docker.sock";

/// A local Docker daemon's Unix socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    socket: String,
}

impl Endpoint {
    /// The daemon `DOCKER_HOST` names, or the default socket when it is unset.
    /// Only `unix://` with an absolute path is accepted: any other value is
    /// refused with the reason, never replaced by the default socket, so rtop
    /// never shows another daemon than the one the operator named.
    pub fn from_docker_host(host: Option<&str>) -> Result<Endpoint, String> {
        let host = match host {
            None | Some("") => return Ok(Endpoint::at(DEFAULT_SOCKET)),
            Some(h) => h,
        };
        match host.strip_prefix("unix://") {
            Some(path) if Path::new(path).is_absolute() => Ok(Endpoint::at(path)),
            Some(_) => Err(format!(
                "DOCKER_HOST={host}: a unix:// endpoint needs an absolute socket path"
            )),
            None => Err(format!(
                "DOCKER_HOST={host}: only a local unix:// socket is supported"
            )),
        }
    }

    fn at(socket: &str) -> Endpoint {
        Endpoint {
            socket: socket.to_owned(),
        }
    }

    pub fn socket(&self) -> &str {
        &self.socket
    }

    /// `unix://<socket>`, as the docker CLI's `--host` takes it.
    pub fn url(&self) -> String {
        format!("unix://{}", self.socket)
    }
}
