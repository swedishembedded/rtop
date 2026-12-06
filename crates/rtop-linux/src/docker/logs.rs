// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! A container's log as the Engine API sends it, split into lines.
//!
//! Without a terminal, the daemon multiplexes stdout and stderr in frames
//! of an 8-byte header (stream, three zero bytes, big-endian length) and a
//! payload that may hold several lines or part of one; with a terminal it is
//! one raw stream. Decoding is pure and bounded: a frame that claims more
//! than there is ends the log there, and a line is cut at [`MAX_LOG_LINE`]
//! bytes. The text is decoded lossily and still has to be sanitised before
//! it reaches a terminal.

/// Bytes kept of one line.
pub const MAX_LOG_LINE: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub stream: LogStream,
    pub text: String,
}

/// The lines of `body`; `tty` when the container has a terminal.
pub fn decode_logs(body: &[u8], tty: bool) -> Vec<LogLine> {
    let mut out = Vec::new();
    // Bytes of an unfinished line per stream.
    let mut pending: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    if tty {
        push(&mut out, &mut pending[0], body, LogStream::Stdout);
    } else {
        let mut rest = body;
        while let Some((head, tail)) = rest.split_first_chunk::<8>() {
            let size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
            let (stream, slot) = match head[0] {
                2 => (LogStream::Stderr, 1),
                _ => (LogStream::Stdout, 0),
            };
            let Some(payload) = tail.get(..size) else {
                break;
            };
            push(&mut out, &mut pending[slot], payload, stream);
            rest = tail.get(size..).unwrap_or_default();
        }
    }
    for (slot, stream) in [(0, LogStream::Stdout), (1, LogStream::Stderr)] {
        if !pending[slot].is_empty() {
            out.push(line(&pending[slot], stream));
        }
    }
    out
}

/// Adds the complete lines of `bytes` (after what `pending` holds) to
/// `out`, keeping an unfinished last line in `pending`.
fn push(out: &mut Vec<LogLine>, pending: &mut Vec<u8>, bytes: &[u8], stream: LogStream) {
    let mut parts = bytes.split(|b| *b == b'\n').peekable();
    while let Some(part) = parts.next() {
        if pending.len() < MAX_LOG_LINE {
            let room = MAX_LOG_LINE - pending.len();
            pending.extend_from_slice(part.get(..room).unwrap_or(part));
        }
        if parts.peek().is_some() {
            out.push(line(pending, stream));
            pending.clear();
        }
    }
}

fn line(bytes: &[u8], stream: LogStream) -> LogLine {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    LogLine {
        stream,
        text: String::from_utf8_lossy(bytes).into_owned(),
    }
}
