// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! One request per connection to the daemon's socket, each within its
//! deadline.

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::http::{Limits, Response, read_response};
use super::{ControlRequest, DockerError, Endpoint, ReadRequest};

/// The oldest API rtop speaks (Docker Engine 20.10).
pub const MIN_API: &str = "1.41";
/// The newest API rtop speaks; a newer daemon is addressed in this one.
pub const MAX_API: &str = "1.47";
const HEADERS: usize = 64 << 10;
/// A refusal's message is read this far.
const ERROR_BODY: usize = 64 << 10;

/// Reads from a Docker daemon. Collectors depend on this, not on a socket,
/// so they run against a simulated daemon.
pub trait DockerRead: Send + Sync + std::fmt::Debug {
    /// The body of the daemon's reply to `request`.
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError>;
}

/// What a change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Done,
    /// The container already was as asked (started, stopped, ...).
    Unchanged,
}

/// Changes a container. Separate from [`DockerRead`], so only code given a
/// controller can change anything.
pub trait DockerControl: Send + Sync + std::fmt::Debug {
    fn control(&self, request: &ControlRequest) -> Result<Change, DockerError>;
}

#[derive(Debug)]
pub struct DockerClient {
    endpoint: Endpoint,
    timeout: Duration,
    /// The negotiated API version; forgotten when the daemon goes away, so a
    /// restarted (perhaps upgraded) daemon is asked again.
    version: Mutex<Option<String>>,
}

impl DockerClient {
    pub fn new(endpoint: Endpoint) -> Self {
        DockerClient {
            endpoint,
            timeout: Duration::from_secs(2),
            version: Mutex::new(None),
        }
    }

    /// Each request's deadline, counted from its start.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    fn version(&self) -> Result<String, DockerError> {
        if let Some(v) = self.version.lock().map_err(|_| poisoned())?.clone() {
            return Ok(v);
        }
        let pong = self.exchange(
            "GET",
            "/_ping",
            ReadRequest::Ping.body_limit(),
            self.timeout,
        )?;
        let daemon = pong.header("api-version").unwrap_or(MIN_API).to_owned();
        let parsed =
            parse_version(&daemon).ok_or(DockerError::Protocol("malformed API version"))?;
        if parsed < parse_version(MIN_API).unwrap_or_default() {
            return Err(DockerError::UnsupportedVersion(daemon));
        }
        let newest = parse_version(MAX_API).unwrap_or_default();
        let chosen = if parsed > newest {
            MAX_API.to_owned()
        } else {
            daemon
        };
        *self.version.lock().map_err(|_| poisoned())? = Some(chosen.clone());
        Ok(chosen)
    }

    /// One request on a fresh connection; a reply that is not 2xx is an error.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: usize,
        timeout: Duration,
    ) -> Result<Response, DockerError> {
        let until = Instant::now() + timeout;
        let mut conn =
            UnixStream::connect(self.endpoint.socket()).map_err(|e| connect_error(&e))?;
        conn.set_write_timeout(Some(timeout))
            .map_err(|e| io_error(&e))?;
        // One write: a request split over several writes may arrive in parts.
        let request = format!(
            "{method} {path} HTTP/1.1\r\nContent-Length: 0\r\nHost: docker\r\nUser-Agent: rtop\r\nConnection: close\r\n\r\n"
        );
        conn.write_all(request.as_bytes())
            .map_err(|e| io_error(&e))?;
        let limits = Limits {
            headers: HEADERS,
            body: body.max(ERROR_BODY),
        };
        let r = read_response(&mut Deadline { conn: &conn, until }, limits)?;
        match r.status {
            200..=299 | 304 if r.body.len() <= body => Ok(r),
            200..=299 | 304 => Err(DockerError::TooLarge),
            401 | 403 => Err(DockerError::PermissionDenied(message(&r))),
            code => Err(DockerError::Status {
                code,
                message: message(&r),
            }),
        }
    }
}

impl DockerRead for DockerClient {
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError> {
        let path = match request {
            ReadRequest::Ping => request.path(),
            _ => format!("/v{}{}", self.version()?, request.path()),
        };
        let result = self.exchange("GET", &path, request.body_limit(), self.timeout);
        if matches!(
            result,
            Err(DockerError::Unreachable(_) | DockerError::TimedOut)
        ) && let Ok(mut v) = self.version.lock()
        {
            *v = None;
        }
        result.map(|r| r.body)
    }
}

impl DockerControl for DockerClient {
    fn control(&self, request: &ControlRequest) -> Result<Change, DockerError> {
        let (method, route) = request.route();
        let path = format!("/v{}{route}", self.version()?);
        let r = self.exchange(method, &path, ERROR_BODY, self.timeout + request.grace())?;
        Ok(match r.status {
            304 => Change::Unchanged,
            _ => Change::Done,
        })
    }
}

/// Reads from the connection only until the request's deadline: each read
/// waits at most for what is left of it.
struct Deadline<'c> {
    conn: &'c UnixStream,
    until: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::from(ErrorKind::TimedOut));
        }
        self.conn.set_read_timeout(Some(left))?;
        (&mut &*self.conn).read(buf)
    }
}

/// `major.minor`.
fn parse_version(v: &str) -> Option<(u32, u32)> {
    let (major, minor) = v.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The daemon's `{"message": "..."}`, or the status alone; at most 200
/// characters, never the body verbatim beyond that.
fn message(r: &Response) -> String {
    let body = String::from_utf8_lossy(&r.body);
    let text = body
        .split_once("\"message\":")
        .and_then(|(_, rest)| rest.trim_start().strip_prefix('"'))
        .and_then(|rest| rest.split_once('"'))
        .map_or_else(|| format!("status {}", r.status), |(m, _)| m.to_owned());
    text.chars().take(200).collect()
}

fn connect_error(e: &io::Error) -> DockerError {
    match e.kind() {
        ErrorKind::PermissionDenied => DockerError::PermissionDenied(e.to_string()),
        _ => DockerError::Unreachable(e.to_string()),
    }
}

fn io_error(e: &io::Error) -> DockerError {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => DockerError::TimedOut,
        _ => DockerError::Unreachable(e.to_string()),
    }
}

fn poisoned() -> DockerError {
    DockerError::Protocol("client state poisoned")
}
