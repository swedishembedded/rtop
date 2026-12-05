// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The Engine API over its Unix socket: HTTP/1.0 with strict timeouts and a
//! response size limit.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rtop_core::Unavailable;
use serde_json::Value;

use crate::CollectorError;

const MAX_RESPONSE: usize = 32 << 20;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Minimal Docker Engine API client.
pub trait DockerApi: Send + std::fmt::Debug {
    fn get(&self, path: &str) -> Result<Value, CollectorError>;
}

#[derive(Debug)]
pub struct UnixSocketApi {
    socket: String,
}

impl UnixSocketApi {
    pub fn new(socket: impl Into<String>) -> Self {
        UnixSocketApi {
            socket: socket.into(),
        }
    }
}

fn io_err(e: &std::io::Error) -> CollectorError {
    let reason = match e.kind() {
        std::io::ErrorKind::PermissionDenied => Unavailable::PermissionDenied,
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            Unavailable::Unsupported
        }
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => Unavailable::TimedOut,
        _ => Unavailable::Unsupported,
    };
    CollectorError::new(reason, format!("docker socket: {e}"))
}

impl DockerApi for UnixSocketApi {
    fn get(&self, path: &str) -> Result<Value, CollectorError> {
        let mut s = UnixStream::connect(&self.socket).map_err(|e| io_err(&e))?;
        s.set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| io_err(&e))?;
        s.set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| io_err(&e))?;
        // HTTP/1.0: the daemon closes after the body and never chunks it.
        write!(
            s,
            "GET {path} HTTP/1.0\r\nHost: docker\r\nUser-Agent: rtop\r\n\r\n"
        )
        .map_err(|e| io_err(&e))?;
        let mut body = Vec::new();
        s.take(MAX_RESPONSE as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| io_err(&e))?;
        if body.len() > MAX_RESPONSE {
            return Err(CollectorError::new(
                Unavailable::InvalidData,
                "docker response too large",
            ));
        }
        parse_http_json(&body)
    }
}

/// Splits an HTTP/1.x response and decodes its JSON body.
pub fn parse_http_json(resp: &[u8]) -> Result<Value, CollectorError> {
    let bad = |what: &str| CollectorError::new(Unavailable::InvalidData, format!("docker: {what}"));
    let split = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| bad("no header terminator"))?;
    let head = std::str::from_utf8(&resp[..split]).map_err(|_| bad("non-UTF-8 headers"))?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("no status"))?;
    if status != 200 {
        return Err(CollectorError::new(
            if status == 403 {
                Unavailable::PermissionDenied
            } else {
                Unavailable::InvalidData
            },
            format!("docker: HTTP {status}"),
        ));
    }
    serde_json::from_slice(&resp[split + 4..]).map_err(|_| bad("invalid JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn http_responses_are_validated() {
        assert_eq!(
            parse_http_json(b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n[1]")
                .unwrap(),
            serde_json::json!([1])
        );
        assert_eq!(
            parse_http_json(b"HTTP/1.0 403 Forbidden\r\n\r\n{}")
                .unwrap_err()
                .reason,
            Unavailable::PermissionDenied
        );
        assert_eq!(
            parse_http_json(b"HTTP/1.0 500 Oops\r\n\r\n{}")
                .unwrap_err()
                .reason,
            Unavailable::InvalidData
        );
        assert!(parse_http_json(b"garbage").is_err());
        assert!(parse_http_json(b"HTTP/1.0 200 OK\r\n\r\n{bad").is_err());
    }

    /// Serves one request on a fresh socket with `reply`, then closes.
    fn serve_once(name: &str, reply: impl FnOnce() -> Vec<u8> + Send + 'static) -> String {
        let path = std::env::temp_dir().join(format!("rtop-docker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            // The whole request: closing with part of it unread resets the connection.
            let (mut request, mut byte) = (Vec::new(), [0u8; 1]);
            while !request.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                request.push(byte[0]);
            }
            // The client may stop reading an oversized reply early.
            let _ = conn.write_all(&reply());
        });
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn the_socket_client_decodes_replies_and_refuses_oversized_ones() {
        let ok = serve_once("ok", || b"HTTP/1.0 200 OK\r\n\r\n{\"a\":1}".to_vec());
        assert_eq!(
            UnixSocketApi::new(ok).get("/info").unwrap(),
            json!({"a": 1})
        );
        let huge = serve_once("huge", || {
            let mut reply = b"HTTP/1.0 200 OK\r\n\r\n".to_vec();
            reply.resize(MAX_RESPONSE + 4096, b' ');
            reply
        });
        let e = UnixSocketApi::new(huge).get("/info").unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::InvalidData, "docker response too large")
        );
    }
}
