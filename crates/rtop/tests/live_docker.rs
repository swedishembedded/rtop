// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for managing containerised
// workloads safely from operator tools for its clients. If your team needs
// expertise in container runtimes and their APIs then you can procure our
// services by sending an email to info@swedishembedded.com.

//! Against a real Docker daemon (`make test/docker`; ignored otherwise).
//!
//! Only the container this test creates, under a unique name, is touched,
//! and it is removed however the test ends. Its image must already be
//! present (`RTOP_TEST_IMAGE`, default `alpine:3.24`): nothing is pulled.

use std::process::{Command, Output};
use std::time::{Duration, Instant};

use rtop_actions::{
    CleanupTarget, DockerWorkloads, Unused, WorkloadAction, WorkloadController, WorkloadOutcome,
    WorkloadTarget,
};
use rtop_core::{ContainerIdentity, ContainerRuntime, EngineScope};
use rtop_linux::docker::{DockerClient, Endpoint, LogStream};
use serde_json::Value;

fn docker(args: &[&str]) -> Output {
    Command::new("docker")
        .args(args)
        .output()
        .expect("the docker command")
}

/// The test's own container, removed when dropped.
struct Disposable {
    name: String,
    id: String,
}

impl Disposable {
    /// A running container named after `test`, so tests running at once
    /// never share one.
    fn start(test: &str) -> Disposable {
        let image = std::env::var("RTOP_TEST_IMAGE").unwrap_or_else(|_| "alpine:3.24".into());
        let name = format!("rtop-live-{test}-{}", std::process::id());
        // A listener on 5000 in its own network namespace, for the
        // connection check; busybox nc in the default image.
        let script = "echo hello from rtop; echo oops >&2; nc -l -p 5000 & exec sleep 300";
        let out = docker(&[
            "run",
            "-d",
            "--pull=never",
            "--name",
            &name,
            "--label",
            "rtop.test=live",
            &image,
            "sh",
            "-c",
            script,
        ]);
        assert!(
            out.status.success(),
            "docker run: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        Disposable { name, id }
    }

    /// The daemon's own word on the container's state; `None` once it is gone.
    fn state(&self) -> Option<String> {
        let out = docker(&["inspect", "--format", "{{.State.Status}}", &self.id]);
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

impl Drop for Disposable {
    fn drop(&mut self) {
        let _ = docker(&["rm", "-f", &self.name]);
    }
}

fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "{what} never happened");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
#[ignore = "needs a Docker daemon and a local image (make test/docker)"]
fn a_real_container_is_observed_its_log_read_and_its_lifecycle_managed() {
    let c = Disposable::start("lifecycle");
    let identity =
        ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, &c.id).unwrap();
    let endpoint =
        Endpoint::from_docker_host(std::env::var("DOCKER_HOST").ok().as_deref()).unwrap();
    let client = std::sync::Arc::new(DockerClient::new(endpoint));

    // Observed: rtop's document has it, running, with its image and init process.
    let out = Command::new(env!("CARGO_BIN_EXE_rtop"))
        .args(["--stats", "--json", "--no-cluster", "--interval", "1s"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
    let entity = identity.entity_id().to_string();
    let node = doc["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == entity.as_str());
    let node = node.unwrap_or_else(|| panic!("{entity} not in the document"));
    assert_eq!(
        (node["name"].as_str(), node["state"].as_str()),
        (Some(c.name.as_str()), Some("running"))
    );
    let edges = doc["edges"].as_array().unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e["kind"] == "instance_of" && e["source"] == entity.as_str())
    );
    // Its connections: the listener in its own network namespace, when rtop
    // can see the daemon's processes (a daemon in another PID namespace, as
    // in a container, names PIDs that do not exist here and is not trusted).
    let pid = docker(&["inspect", "--format", "{{.State.Pid}}", &c.id]);
    let pid = String::from_utf8_lossy(&pid.stdout).trim().to_owned();
    if std::path::Path::new(&format!("/proc/{pid}")).exists() {
        // The listener starts with the container: sample until rtop sees it.
        let mut found = Err(String::from("never sampled"));
        for _ in 0..10 {
            let out = Command::new(env!("CARGO_BIN_EXE_rtop"))
                .args(["--stats", "--json", "--no-cluster", "--interval", "1s"])
                .output()
                .unwrap();
            let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
            found = listener(&doc, &entity, 5000);
            if found.is_ok() {
                break;
            }
        }
        if let Err(why) = found {
            panic!("the listener on 5000: {why}");
        }
    } else {
        eprintln!("connections not checked: the daemon's PID {pid} is in another PID namespace");
    }

    // Its log, stdout and stderr apart.
    let mut lines = Vec::new();
    eventually("both log lines", || {
        lines = rtop_collectors::docker::logs::logs(client.as_ref(), &identity).unwrap();
        lines.len() >= 2
    });
    assert!(
        lines
            .iter()
            .any(|l| l.stream == LogStream::Stdout && l.text == "hello from rtop"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.stream == LogStream::Stderr && l.text == "oops"),
        "{lines:?}"
    );

    // Managed, by its full identity, each step confirmed by the daemon itself.
    let w = DockerWorkloads::new(client.clone(), client.clone());
    let target = WorkloadTarget {
        entity: identity.entity_id(),
        container: identity.clone(),
        name: c.name.clone(),
    };
    let act = |a| w.act(&target, a);
    assert!(
        matches!(act(WorkloadAction::Remove), WorkloadOutcome::Refused(_)),
        "a running container is not removed"
    );
    for (action, state) in [
        (WorkloadAction::Pause, "paused"),
        (WorkloadAction::Unpause, "running"),
        (WorkloadAction::Stop, "exited"),
        (WorkloadAction::Start, "running"),
        (WorkloadAction::Kill, "exited"),
    ] {
        assert_eq!(act(action), WorkloadOutcome::Done, "{action:?}");
        eventually(state, || c.state().as_deref() == Some(state));
    }
    assert_eq!(
        act(WorkloadAction::Stop),
        WorkloadOutcome::Unchanged,
        "already stopped"
    );
    assert_eq!(act(WorkloadAction::Remove), WorkloadOutcome::Done);
    assert_eq!(c.state(), None, "removed");
    assert_eq!(act(WorkloadAction::Start), WorkloadOutcome::Gone);
}

/// A volume of this test's own, removed when dropped.
struct ScratchVolume(String);

impl Drop for ScratchVolume {
    fn drop(&mut self) {
        let _ = docker(&["rm", "-f", &format!("{}-user", self.0)]);
        let _ = docker(&["volume", "rm", "-f", &self.0]);
    }
}

#[test]
#[ignore = "needs a Docker daemon and a local image (make test/docker)"]
fn a_real_volume_is_removed_only_once_no_container_uses_it() {
    let name = format!("rtop-live-volume-{}", std::process::id());
    let volume = ScratchVolume(name.clone());
    assert!(docker(&["volume", "create", &name]).status.success());
    let image = std::env::var("RTOP_TEST_IMAGE").unwrap_or_else(|_| "alpine:3.24".into());
    let user = format!("{name}-user");
    let mount = format!("{name}:/data");
    assert!(
        docker(&[
            "create",
            "--pull=never",
            "--name",
            &user,
            "-v",
            &mount,
            &image,
            "true"
        ])
        .status
        .success()
    );
    let endpoint =
        Endpoint::from_docker_host(std::env::var("DOCKER_HOST").ok().as_deref()).unwrap();
    let client = std::sync::Arc::new(DockerClient::new(endpoint));
    let w = DockerWorkloads::new(client.clone(), client);
    let target = CleanupTarget {
        entity: rtop_core::EntityId::host(),
        what: Unused::Volume(name.clone()),
        name: name.clone(),
    };
    assert_eq!(
        w.remove_unused(&target),
        WorkloadOutcome::Refused(format!("container {user} uses it"))
    );
    assert!(
        docker(&["volume", "inspect", &name]).status.success(),
        "still there"
    );
    assert!(docker(&["rm", &user]).status.success());
    assert_eq!(w.remove_unused(&target), WorkloadOutcome::Done);
    assert!(
        !docker(&["volume", "inspect", &name]).status.success(),
        "removed"
    );
    drop(volume);
}

/// A Compose project of this test's own, taken down when dropped.
struct ScratchProject(std::path::PathBuf);

impl Drop for ScratchProject {
    fn drop(&mut self) {
        let file = self.0.join("compose.yaml");
        let _ = Command::new("docker")
            .args(["compose", "--file"])
            .arg(&file)
            .arg("down")
            .output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "needs a Docker daemon with Compose and a local image (make test/docker)"]
fn a_named_compose_project_is_brought_up_and_down() {
    use rtop_actions::{ComposeController, DockerCompose};
    use rtop_linux::docker::{ComposeAction, ComposeFile};
    let image = std::env::var("RTOP_TEST_IMAGE").unwrap_or_else(|_| "alpine:3.24".into());
    let name = format!("rtop-live-compose-{}", std::process::id());
    let dir = std::env::temp_dir().join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    let scratch = ScratchProject(dir.clone());
    let file = dir.join("compose.yaml");
    std::fs::write(
        &file,
        format!("name: {name}\nservices:\n  sleeper:\n    image: {image}\n    pull_policy: never\n    command: [\"sleep\", \"300\"]\n"),
    )
    .unwrap();
    let endpoint =
        Endpoint::from_docker_host(std::env::var("DOCKER_HOST").ok().as_deref()).unwrap();
    let compose = DockerCompose::new(endpoint);
    let project = compose.resolve(ComposeFile::new(&file).unwrap()).unwrap();
    assert_eq!(project.name, name);
    let running = || {
        let filter = format!("label=com.docker.compose.project={name}");
        let out = docker(&["ps", "--quiet", "--filter", &filter]);
        String::from_utf8_lossy(&out.stdout).lines().count()
    };
    assert_eq!(
        compose.run(&project, ComposeAction::Up),
        WorkloadOutcome::Done
    );
    assert_eq!(running(), 1);
    assert_eq!(
        compose.run(&project, ComposeAction::Down),
        WorkloadOutcome::Done
    );
    assert_eq!(running(), 0);
    drop(scratch);
}

/// An authorization plugin's answer in front of the real daemon: reads are
/// forwarded, anything else is refused with the 403 Docker returns when a
/// plugin denies a request. Serves until the test ends.
fn authorization_proxy(upstream: String, socket: &std::path::Path) {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        for mut client in listener.incoming().map_while(Result::ok) {
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && client.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            if head.starts_with(b"GET ") {
                let mut daemon = UnixStream::connect(&upstream).unwrap();
                daemon.write_all(&head).unwrap();
                let _ = std::io::copy(&mut daemon, &mut client);
            } else {
                let body = r#"{"message":"authorization denied by plugin rtop-test-authz: control is not allowed"}"#;
                let _ = write!(
                    client,
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        }
    });
}

#[test]
#[ignore = "needs a Docker daemon and a local image (make test/docker)"]
fn a_daemon_that_denies_control_is_reported_and_still_observed() {
    let c = Disposable::start("authz");
    let identity =
        ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, &c.id).unwrap();
    let real = Endpoint::from_docker_host(std::env::var("DOCKER_HOST").ok().as_deref()).unwrap();
    let dir = std::env::temp_dir().join(format!("rtop-live-authz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("docker.sock");
    authorization_proxy(real.socket().to_owned(), &socket);
    let host = format!("unix://{}", socket.display());
    let client = std::sync::Arc::new(DockerClient::new(
        Endpoint::from_docker_host(Some(&host)).unwrap(),
    ));
    let w = DockerWorkloads::new(client.clone(), client.clone());
    let target = WorkloadTarget {
        entity: identity.entity_id(),
        container: identity.clone(),
        name: c.name.clone(),
    };
    let outcome = w.act(&target, WorkloadAction::Stop);
    assert!(
        matches!(&outcome, WorkloadOutcome::PermissionDenied(why) if why.contains("authorization denied by plugin rtop-test-authz")),
        "{outcome:?}"
    );
    assert_eq!(c.state().as_deref(), Some("running"), "nothing was done");
    // Reads are still allowed: the container is observed through the same
    // daemon, with its log.
    let out = Command::new(env!("CARGO_BIN_EXE_rtop"))
        .args(["--stats", "--json", "--no-cluster", "--interval", "1s"])
        .env("DOCKER_HOST", &host)
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
    let entity = identity.entity_id().to_string();
    assert!(
        doc["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == entity.as_str()),
        "{entity} observed through the authorizing daemon"
    );
    let lines = rtop_collectors::docker::logs::logs(client.as_ref(), &identity).unwrap();
    assert!(!lines.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether `doc` has the container `entity` in a network namespace that
/// contains a socket listening on `port`.
fn listener(doc: &Value, entity: &str, port: u16) -> Result<(), String> {
    let edges = doc["edges"].as_array().ok_or("no edges")?;
    let nodes = doc["nodes"].as_array().ok_or("no nodes")?;
    let ns = edges
        .iter()
        .find(|e| {
            e["kind"] == "member_of"
                && e["source"] == entity
                && e["target"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("net_namespace:"))
        })
        .and_then(|e| e["target"].as_str())
        .ok_or("no network namespace")?;
    let suffix = format!(":{port}");
    let listening = edges
        .iter()
        .filter(|e| e["kind"] == "contains" && e["source"] == ns)
        .any(|e| {
            nodes.iter().any(|n| {
                n["id"] == e["target"]
                    && n["state"] == "listen"
                    && n["local_address"]
                        .as_str()
                        .is_some_and(|a| a.ends_with(&suffix))
            })
        });
    listening
        .then_some(())
        .ok_or_else(|| format!("no socket listening on {port} in {ns}"))
}
