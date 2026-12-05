// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! An HTTP/1.x response, read within limits.
//!
//! Bodies are delimited by `Content-Length`, by chunked transfer coding, or
//! by the end of the connection. Header and body sizes are bounded before
//! anything is buffered past them, so a hostile or broken daemon cannot make
//! rtop allocate without bound. The reader is pure over [`Read`], so it is
//! tested and fuzzed without a socket.

use std::io::{ErrorKind, Read};

use super::DockerError;

/// How much of a response may be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Status line and headers together.
    pub headers: usize,
    pub body: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Header names in lower case, in order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// The first header called `name` (lower case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Bytes read so far and not yet consumed.
struct Input<'r, R: Read> {
    r: &'r mut R,
    buf: Vec<u8>,
    start: usize,
}

impl<R: Read> Input<'_, R> {
    fn pending(&self) -> &[u8] {
        self.buf.get(self.start..).unwrap_or_default()
    }

    /// Reads more; `false` at the end of the stream.
    fn more(&mut self) -> Result<bool, DockerError> {
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        let mut chunk = [0u8; 8192];
        loop {
            match self.r.read(&mut chunk) {
                Ok(n) => {
                    self.buf
                        .extend_from_slice(chunk.get(..n).unwrap_or_default());
                    return Ok(n > 0);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(DockerError::TimedOut);
                }
                Err(e) => return Err(DockerError::Unreachable(e.to_string())),
            }
        }
    }

    /// The next line without its line ending; longer than `max` is too large.
    fn line(&mut self, max: usize, truncated: &'static str) -> Result<String, DockerError> {
        loop {
            let pending = self.pending();
            if let Some(end) = pending.iter().position(|b| *b == b'\n') {
                if end > max {
                    return Err(DockerError::TooLarge);
                }
                let line = pending.get(..end).unwrap_or_default();
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                let text = String::from_utf8_lossy(line).into_owned();
                self.start += end + 1;
                return Ok(text);
            }
            if pending.len() > max {
                return Err(DockerError::TooLarge);
            }
            if !self.more()? {
                return Err(DockerError::Protocol(truncated));
            }
        }
    }

    fn take(&mut self, n: usize, out: &mut Vec<u8>) -> Result<(), DockerError> {
        while self.pending().len() < n {
            if !self.more()? {
                return Err(DockerError::Protocol("truncated body"));
            }
        }
        out.extend_from_slice(self.pending().get(..n).unwrap_or_default());
        self.start += n;
        Ok(())
    }

    fn until_end(&mut self, max: usize, out: &mut Vec<u8>) -> Result<(), DockerError> {
        loop {
            if out.len() + self.pending().len() > max {
                return Err(DockerError::TooLarge);
            }
            out.extend_from_slice(self.pending());
            self.start = self.buf.len();
            if !self.more()? {
                return Ok(());
            }
        }
    }
}

/// Reads one response from `r`.
pub fn read_response(r: &mut impl Read, limits: Limits) -> Result<Response, DockerError> {
    let mut input = Input {
        r,
        buf: Vec::new(),
        start: 0,
    };
    let mut budget = limits.headers;
    let mut next_line = |input: &mut Input<'_, _>| {
        let line = input.line(budget, "truncated headers")?;
        budget = budget.saturating_sub(line.len() + 2);
        Ok::<_, DockerError>(line)
    };
    let status = status_code(&next_line(&mut input)?)?;
    let mut headers = Vec::new();
    loop {
        let line = next_line(&mut input)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(DockerError::Protocol("malformed header"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    let mut response = Response {
        status,
        headers,
        body: Vec::new(),
    };
    let chunked = response
        .header("transfer-encoding")
        .is_some_and(|t| t.eq_ignore_ascii_case("chunked"));
    if chunked {
        response.body = chunks(&mut input, limits.body)?;
    } else if let Some(length) = response.header("content-length") {
        let length: usize = length
            .parse()
            .map_err(|_| DockerError::Protocol("malformed content length"))?;
        if length > limits.body {
            return Err(DockerError::TooLarge);
        }
        input.take(length, &mut response.body)?;
    } else {
        input.until_end(limits.body, &mut response.body)?;
    }
    Ok(response)
}

/// `HTTP/1.x <code> <reason>`.
fn status_code(line: &str) -> Result<u16, DockerError> {
    let mut parts = line.split_whitespace();
    let version = parts.next().filter(|v| v.starts_with("HTTP/1."));
    version
        .and(parts.next())
        .and_then(|c| c.parse().ok())
        .ok_or(DockerError::Protocol("malformed status line"))
}

/// A chunked body: hexadecimal sizes (extensions ignored), each chunk ended
/// by a line ending, a zero chunk, then trailers up to an empty line.
fn chunks<R: Read>(input: &mut Input<'_, R>, max: usize) -> Result<Vec<u8>, DockerError> {
    const LINE: usize = 1024;
    let mut body = Vec::new();
    loop {
        let line = input.line(LINE, "truncated body")?;
        let size = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16)
            .map_err(|_| DockerError::Protocol("malformed chunk"))?;
        if size == 0 {
            while !input.line(LINE, "truncated body")?.is_empty() {}
            return Ok(body);
        }
        if body.len().saturating_add(size) > max {
            return Err(DockerError::TooLarge);
        }
        input.take(size, &mut body)?;
        if !input.line(LINE, "truncated body")?.is_empty() {
            return Err(DockerError::Protocol("malformed chunk"));
        }
    }
}
