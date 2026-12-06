// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The Engine API transport against byte streams and a scripted daemon on a
//! real Unix socket.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

const ID: &str = "4c1d9e8f2a7b3c6d5e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d";

#[test]
fn only_a_local_unix_socket_is_an_endpoint() {
    let default = Endpoint::from_docker_host(None).unwrap();
    assert_eq!(default.socket(), "/var/run/docker.sock");
    assert_eq!(Endpoint::from_docker_host(Some("")).unwrap(), default);
    let rootless = Endpoint::from_docker_host(Some("unix:///run/user/1000/docker.sock")).unwrap();
    assert_eq!(rootless.socket(), "/run/user/1000/docker.sock");
    assert_eq!(rootless.url(), "unix:///run/user/1000/docker.sock");
    // Another daemon is refused with the reason, never replaced by the local one.
    for host in [
        "tcp://10.0.0.5:2376",
        "ssh://user@host",
        "npipe:////./pipe/docker_engine",
        "fd://",
        "unix://",
        "unix://relative.sock",
        "/var/run/docker.sock",
    ] {
        let e = Endpoint::from_docker_host(Some(host)).unwrap_err();
        assert!(e.contains("DOCKER_HOST"), "{host}: {e}");
    }
}

#[test]
fn a_shell_is_an_argument_vector_for_the_observed_endpoint_and_the_full_id() {
    let e = Endpoint::from_docker_host(Some("unix:///run/user/1000/docker.sock")).unwrap();
    let id = ContainerId::new(ID).unwrap();
    assert_eq!(
        shell_command(&e, &id),
        [
            "docker",
            "--host",
            "unix:///run/user/1000/docker.sock",
            "exec",
            "-it",
            ID,
            "sh"
        ]
    );
}

#[test]
fn compose_runs_on_a_named_file_against_the_observed_endpoint() {
    let dir = std::env::temp_dir().join(format!("rtop-compose-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("compose.yaml");
    std::fs::write(&file, "services: {}\n").unwrap();
    let named = ComposeFile::new(&file).unwrap();
    let e = Endpoint::from_docker_host(None).unwrap();
    assert_eq!(
        compose_command(&e, &named, ComposeAction::Up),
        [
            "docker",
            "--host",
            "unix:///var/run/docker.sock",
            "compose",
            "--file",
            &file.canonicalize().unwrap().display().to_string(),
            "up",
            "--detach"
        ]
    );
    assert!(
        ComposeFile::new(&dir)
            .unwrap_err()
            .contains("not a regular file")
    );
    assert!(ComposeFile::new(&dir.join("missing.yaml")).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn requests_name_only_what_they_are_for() {
    let id = ContainerId::new(ID).unwrap();
    assert_eq!(ReadRequest::Ping.path(), "/_ping");
    assert_eq!(ReadRequest::Containers.path(), "/containers/json?all=1");
    assert_eq!(
        ReadRequest::InspectContainer(id).path(),
        format!("/containers/{ID}/json")
    );
    let events = ReadRequest::Events {
        since: 10,
        until: 12,
    }
    .path();
    assert!(
        events.starts_with("/events?since=10&until=12&filters="),
        "{events}"
    );
    assert!(
        !events.contains(['"', '{', ' ']),
        "query values are encoded: {events}"
    );
    // An id is the full hexadecimal id: nothing else reaches a path.
    for bad in [
        "",
        "abc",
        "../../../info",
        &format!("{ID}/../x"),
        &ID.replace('4', "z"),
    ] {
        assert_eq!(ContainerId::new(bad), None, "{bad}");
    }
    assert_eq!(ContainerId::new(&ID.to_uppercase()).unwrap().as_str(), ID);
}

fn parse(bytes: &[u8]) -> Result<Response, DockerError> {
    read_response(&mut &bytes[..], LIMITS)
}

const LIMITS: Limits = Limits {
    headers: 1024,
    body: 64,
};

#[test]
fn responses_are_read_by_content_length_chunks_or_to_the_end() {
    let r =
        parse(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nApi-Version: 1.45\r\n\r\nhello trailing")
            .unwrap();
    assert_eq!((r.status, r.body.as_slice()), (200, &b"hello"[..]));
    assert_eq!(r.header("api-version"), Some("1.45"));
    let r = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Trailer: y\r\n\r\n").unwrap();
    assert_eq!(r.body, b"Wikipedia");
    let r = parse(b"HTTP/1.0 200 OK\r\n\r\n[1,2]").unwrap();
    assert_eq!(r.body, b"[1,2]");
    // Bare line feeds, as some proxies send them.
    let r = parse(b"HTTP/1.1 204 No Content\nContent-Length: 0\n\n").unwrap();
    assert_eq!((r.status, r.body.len()), (204, 0));
}

#[test]
fn malformed_and_oversized_responses_are_refused() {
    use DockerError::{Protocol, TooLarge};
    for (bytes, want) in [
        (&b"garbage\r\n\r\n"[..], Protocol("malformed status line")),
        (
            b"HTTP/1.1 abc OK\r\n\r\n",
            Protocol("malformed status line"),
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhi",
            Protocol("truncated body"),
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
            Protocol("malformed content length"),
        ),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\n", TooLarge),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            Protocol("malformed chunk"),
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\n",
            Protocol("malformed chunk"),
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n41\r\n",
            TooLarge,
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab",
            Protocol("truncated body"),
        ),
        (
            b"HTTP/1.1 200 OK\r\nNo-Colon\r\n\r\n",
            Protocol("malformed header"),
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Le",
            Protocol("truncated headers"),
        ),
    ] {
        assert_eq!(
            parse(bytes).unwrap_err(),
            want,
            "{}",
            String::from_utf8_lossy(bytes)
        );
    }
    let long_header = format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(2000));
    assert_eq!(
        parse(long_header.as_bytes()).unwrap_err(),
        DockerError::TooLarge
    );
    let long_body = format!("HTTP/1.0 200 OK\r\n\r\n{}", "a".repeat(65));
    assert_eq!(
        parse(long_body.as_bytes()).unwrap_err(),
        DockerError::TooLarge
    );
}

/// A daemon on a fresh socket answering each request with the next reply.
struct Daemon {
    path: PathBuf,
    requests: std::sync::mpsc::Receiver<String>,
}

impl Daemon {
    fn start(name: &str, replies: Vec<Vec<u8>>) -> Daemon {
        let path = std::env::temp_dir().join(format!("rtop-dockerd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut conn, _) = listener.accept().unwrap();
                let (mut request, mut byte) = (Vec::new(), [0u8; 1]);
                while !request.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                    request.push(byte[0]);
                }
                let _ = tx.send(String::from_utf8_lossy(&request).into_owned());
                let _ = conn.write_all(&reply);
            }
        });
        Daemon { path, requests }
    }

    fn client(&self, timeout: Duration) -> DockerClient {
        let host = format!("unix://{}", self.path.display());
        DockerClient::new(Endpoint::from_docker_host(Some(&host)).unwrap()).with_timeout(timeout)
    }

    fn request_line(&self) -> String {
        let r = self.requests.recv_timeout(Duration::from_secs(5)).unwrap();
        r.lines().next().unwrap_or_default().to_owned()
    }
}

fn reply(status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn ping(version: &str) -> Vec<u8> {
    reply("200 OK", &format!("Api-Version: {version}\r\n"), "OK")
}

#[test]
fn the_client_negotiates_the_api_version_once_and_uses_it() {
    let d = Daemon::start(
        "negotiate",
        vec![
            ping("1.45"),
            reply("200 OK", "", "[]"),
            reply("200 OK", "", "{}"),
        ],
    );
    let c = d.client(Duration::from_secs(2));
    assert_eq!(c.read(&ReadRequest::Containers).unwrap(), b"[]");
    assert_eq!(d.request_line(), "GET /_ping HTTP/1.1");
    assert_eq!(
        d.request_line(),
        "GET /v1.45/containers/json?all=1 HTTP/1.1"
    );
    c.read(&ReadRequest::Info).unwrap();
    assert_eq!(d.request_line(), "GET /v1.45/info HTTP/1.1");
    // A daemon newer than rtop is spoken to in rtop's newest version.
    let d = Daemon::start("newer", vec![ping("1.99"), reply("200 OK", "", "{}")]);
    d.client(Duration::from_secs(2))
        .read(&ReadRequest::Version)
        .unwrap();
    d.request_line();
    assert_eq!(
        d.request_line(),
        format!("GET /v{MAX_API}/version HTTP/1.1")
    );
}

#[test]
fn errors_say_what_went_wrong() {
    let d = Daemon::start(
        "errors",
        vec![
            ping("1.30"),
            ping("1.45"),
            reply("404 Not Found", "", r#"{"message":"No such container"}"#),
            reply(
                "403 Forbidden",
                "",
                r#"{"message":"authorization denied by plugin"}"#,
            ),
        ],
    );
    let c = d.client(Duration::from_secs(2));
    assert_eq!(
        c.read(&ReadRequest::Info).unwrap_err(),
        DockerError::UnsupportedVersion("1.30".into())
    );
    let id = ContainerId::new(ID).unwrap();
    assert_eq!(
        c.read(&ReadRequest::InspectContainer(id)).unwrap_err(),
        DockerError::Status {
            code: 404,
            message: "No such container".into()
        }
    );
    assert_eq!(
        c.read(&ReadRequest::Info).unwrap_err(),
        DockerError::PermissionDenied("authorization denied by plugin".into())
    );
    let gone = DockerClient::new(
        Endpoint::from_docker_host(Some("unix:///nonexistent/docker.sock")).unwrap(),
    );
    assert!(matches!(
        gone.read(&ReadRequest::Ping),
        Err(DockerError::Unreachable(_))
    ));
}

#[test]
fn a_stalled_daemon_never_holds_a_request_past_its_deadline() {
    // Headers, then nothing: a drip of bytes must not extend the deadline either.
    let path = std::env::temp_dir().join(format!("rtop-dockerd-stall-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\n");
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(40));
            if conn.write_all(b"X-Drip: 1\r\n").is_err() {
                break;
            }
        }
    });
    let host = format!("unix://{}", path.display());
    let c = DockerClient::new(Endpoint::from_docker_host(Some(&host)).unwrap())
        .with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert_eq!(
        c.read(&ReadRequest::Ping).unwrap_err(),
        DockerError::TimedOut
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}

mod properties {
    use super::*;
    use proptest::collection::vec;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn any_bytes_give_a_response_within_limits_or_an_error(data in vec(any::<u8>(), 0..2048)) {
            if let Ok(r) = parse(&data) {
                prop_assert!(r.body.len() <= LIMITS.body);
            }
        }

        #[test]
        fn any_log_decodes_into_lines_no_longer_than_the_cap(data in vec(any::<u8>(), 0..4096), tty: bool) {
            // Lossy decoding may widen an invalid byte to three.
            for l in decode_logs(&data, tty) {
                prop_assert!(l.text.len() <= 3 * MAX_LOG_LINE);
            }
        }

        #[test]
        fn a_body_reads_back_however_it_is_chunked(
            body in vec(any::<u8>(), 0..64),
            cuts in vec(1usize..16, 0..8),
        ) {
            let mut wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            let mut rest = &body[..];
            for cut in cuts.into_iter().chain(std::iter::repeat(16)) {
                if rest.is_empty() {
                    break;
                }
                let (chunk, tail) = rest.split_at(cut.min(rest.len()));
                wire.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                wire.extend_from_slice(chunk);
                wire.extend_from_slice(b"\r\n");
                rest = tail;
            }
            wire.extend_from_slice(b"0\r\n\r\n");
            prop_assert_eq!(parse(&wire).unwrap().body, body);
        }
    }
}

#[test]
fn control_requests_change_one_container_and_say_whether_it_changed() {
    let id = || ContainerId::new(ID).unwrap();
    for (request, line) in [
        (
            ControlRequest::Start(id()),
            format!("POST /v1.45/containers/{ID}/start HTTP/1.1"),
        ),
        (
            ControlRequest::Stop(id()),
            format!("POST /v1.45/containers/{ID}/stop?t=10 HTTP/1.1"),
        ),
        (
            ControlRequest::Restart(id()),
            format!("POST /v1.45/containers/{ID}/restart?t=10 HTTP/1.1"),
        ),
        (
            ControlRequest::Pause(id()),
            format!("POST /v1.45/containers/{ID}/pause HTTP/1.1"),
        ),
        (
            ControlRequest::Unpause(id()),
            format!("POST /v1.45/containers/{ID}/unpause HTTP/1.1"),
        ),
        (
            ControlRequest::Kill(id()),
            format!("POST /v1.45/containers/{ID}/kill HTTP/1.1"),
        ),
        // Only a stopped container is removed: never forced, its volumes kept.
        (
            ControlRequest::Remove(id()),
            format!("DELETE /v1.45/containers/{ID} HTTP/1.1"),
        ),
    ] {
        let d = Daemon::start(
            "control",
            vec![ping("1.45"), reply("204 No Content", "", "")],
        );
        assert_eq!(
            d.client(Duration::from_secs(2)).control(&request),
            Ok(Change::Done)
        );
        d.request_line();
        assert_eq!(d.request_line(), line);
    }
    // Already in the asked state.
    let d = Daemon::start(
        "unchanged",
        vec![ping("1.45"), reply("304 Not Modified", "", "")],
    );
    let c = d.client(Duration::from_secs(2));
    assert_eq!(
        c.control(&ControlRequest::Start(id())),
        Ok(Change::Unchanged)
    );
    // A refusal is an error with the daemon's message.
    let d = Daemon::start(
        "conflict",
        vec![
            ping("1.45"),
            reply("409 Conflict", "", r#"{"message":"container is running"}"#),
        ],
    );
    assert_eq!(
        d.client(Duration::from_secs(2))
            .control(&ControlRequest::Remove(id())),
        Err(DockerError::Status {
            code: 409,
            message: "container is running".into()
        })
    );
}

fn frame(stream: u8, text: &str) -> Vec<u8> {
    let mut f = vec![stream, 0, 0, 0];
    f.extend_from_slice(&(text.len() as u32).to_be_bytes());
    f.extend_from_slice(text.as_bytes());
    f
}

#[test]
fn logs_are_split_into_lines_by_the_stream_they_came_on() {
    let id = ContainerId::new(ID).unwrap();
    assert_eq!(
        ReadRequest::Logs { id, tail: 200 }.path(),
        format!("/containers/{ID}/logs?stdout=1&stderr=1&tail=200")
    );
    // Multiplexed: frames may hold several lines, or part of one.
    let mut body = frame(1, "listening on :8080\nready\n");
    body.extend(frame(2, "warning: slow "));
    body.extend(frame(2, "query\n"));
    body.extend(frame(1, "no newline at the end"));
    let lines = decode_logs(&body, false);
    let got: Vec<(LogStream, &str)> = lines.iter().map(|l| (l.stream, l.text.as_str())).collect();
    assert_eq!(
        got,
        [
            (LogStream::Stdout, "listening on :8080"),
            (LogStream::Stdout, "ready"),
            (LogStream::Stderr, "warning: slow query"),
            (LogStream::Stdout, "no newline at the end"),
        ]
    );
    // A terminal container's log is one raw stream.
    let raw = decode_logs(b"a\r\nb\n", true);
    assert_eq!(
        raw.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    // A frame claiming more than there is ends the log there; an overlong line is cut.
    let mut bad = frame(1, "ok\n");
    bad.extend([1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(decode_logs(&bad, false).len(), 1);
    let long = decode_logs(&frame(1, &"x".repeat(MAX_LOG_LINE * 2)), false);
    assert_eq!(long[0].text.len(), MAX_LOG_LINE);
}

#[test]
fn an_unused_image_or_volume_is_removed_by_its_own_name_never_forced() {
    let image = ImageId::new(&format!("sha256:{ID}")).unwrap();
    assert_eq!(ImageId::new(ID).unwrap(), image);
    let volume = VolumeName::new("db-data").unwrap();
    for bad in ["", "../x", "a b", "-flag"] {
        assert_eq!(VolumeName::new(bad), None, "{bad}");
    }
    assert_eq!(ImageId::new("sha256:short"), None);
    assert_eq!(
        ControlRequest::RemoveImage(image).route(),
        ("DELETE", format!("/images/sha256:{ID}"))
    );
    assert_eq!(
        ControlRequest::RemoveVolume(volume).route(),
        ("DELETE", "/volumes/db-data".to_owned())
    );
}

#[test]
fn a_stop_is_given_longer_than_the_daemon_waits_before_killing() {
    let id = ContainerId::new(ID).unwrap();
    for r in [
        ControlRequest::Stop(id.clone()),
        ControlRequest::Restart(id.clone()),
    ] {
        assert!(r.grace() > Duration::from_secs(STOP_SECONDS), "{r:?}");
    }
    assert_eq!(ControlRequest::Kill(id).grace(), Duration::ZERO);
}
