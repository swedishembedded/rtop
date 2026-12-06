// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's Docker Engine: an invented Compose project of three
//! containers, their images (and one nothing uses), volumes (and one no
//! container mounts) and networks, as the Engine API reports them.
//!
//! It acts as an engine does: stopping or killing a container ends its
//! processes and its cgroup, starting it brings them back, pausing and
//! removing change what it reports, and each action is an event. Nothing
//! leaves the simulated machine.

use std::collections::BTreeMap;
use std::sync::Arc;

use rtop_linux::docker::{
    Change, ControlRequest, DockerControl, DockerError, DockerRead, ReadRequest,
};
use serde_json::{Value, json};

use super::{DOCKER_API, DOCKER_PG, DOCKER_REDIS, DemoMachine, procs, scope};

const PROJECT: &str = "example";
const IMAGE_PG: &str = "5e1c0f3a9b8d7c6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e";
const IMAGE_REDIS: &str = "7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b1c0d9e8f7a6b";
const IMAGE_API: &str = "3c2b1a0f9e8d7c6b5a4f3e2d1c0b9a8f7e6d5c4b3a2f1e0d9c8b7a6f5e4d3c2b";
const IMAGE_OLD_API: &str = "9f8e7d6c5b4a3f2e1d0c9b8a7f6e5d4c3b2a1f0e9d8c7b6a5f4e3d2c1b0a9f8e";
const NET_BRIDGE: &str = "0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c";
const NET_HOST: &str = "1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d";
const NET_APP: &str = "2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e";

struct Container {
    id: &'static str,
    name: &'static str,
    service: &'static str,
    image: (&'static str, &'static str),
    pid: u32,
    /// (type, volume name, source, destination)
    mounts: &'static [(&'static str, &'static str, &'static str, &'static str)],
    health: Option<&'static str>,
    ip: &'static str,
    /// (host port, container port)
    ports: &'static [(u16, u16)],
}

const CONTAINERS: [Container; 3] = [
    Container {
        id: DOCKER_PG,
        name: "postgres-db",
        service: "db",
        image: ("postgres:17", IMAGE_PG),
        pid: 1230,
        mounts: &[
            (
                "volume",
                "db-data",
                "/var/lib/docker/volumes/db-data/_data",
                "/var/lib/postgresql/data",
            ),
            ("bind", "", "/srv/backup", "/backup"),
        ],
        health: Some("healthy"),
        ip: "172.20.0.2",
        ports: &[],
    },
    Container {
        id: DOCKER_REDIS,
        name: "redis-cache",
        service: "cache",
        image: ("redis:7-alpine", IMAGE_REDIS),
        pid: 1320,
        mounts: &[(
            "volume",
            "redis-data",
            "/var/lib/docker/volumes/redis-data/_data",
            "/data",
        )],
        health: None,
        ip: "172.20.0.3",
        ports: &[],
    },
    Container {
        id: DOCKER_API,
        name: "api",
        service: "api",
        image: ("example/api:1.4.2", IMAGE_API),
        pid: 1420,
        mounts: &[("tmpfs", "", "", "/tmp")],
        health: Some("healthy"),
        ip: "172.20.0.4",
        ports: &[(8080, 8080)],
    },
];

/// A container's lifecycle on the demo engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    Running,
    Paused,
    Exited(u8),
    Removed,
}

/// What the demo engine's actions did.
#[derive(Debug, Default)]
pub(super) struct Engine {
    lives: BTreeMap<&'static str, Life>,
    /// Images (content ids) and volumes removed.
    removed: Vec<String>,
    /// Events the actions caused, as the Engine API sends them.
    events: Vec<String>,
}

impl Engine {
    fn life(&self, id: &str) -> Life {
        self.lives.get(id).copied().unwrap_or(Life::Running)
    }

    /// Whether the cgroup at `path` exists: a stopped container has none.
    pub(super) fn has_cgroup(&self, path: &str) -> bool {
        CONTAINERS
            .iter()
            .filter(|c| path == scope(c.id))
            .all(|c| matches!(self.life(c.id), Life::Running | Life::Paused))
    }
}

/// The demo machine's Docker Engine.
#[derive(Debug)]
pub struct DemoDocker(DemoMachine);

impl DemoMachine {
    /// The machine's Docker Engine, for reading and for acting.
    pub fn docker(&self) -> Arc<DemoDocker> {
        Arc::new(DemoDocker(self.clone()))
    }
}

impl DockerRead for DemoDocker {
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError> {
        let s = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        // The history, then what actions did; the collector logs each once.
        if let ReadRequest::Events { .. } = request {
            let mut lines = vec![history()];
            lines.extend(s.docker.events.iter().cloned());
            return Ok(lines.join("\n").into_bytes());
        }
        if let ReadRequest::Logs { id, .. } = request {
            let c = CONTAINERS.iter().find(|c| c.id == id.as_str());
            return c.map(|c| log(c, s.t)).ok_or(DockerError::Status {
                code: 404,
                message: "No such container".into(),
            });
        }
        answer(request, &s.docker)
            .map(|v| v.to_string().into_bytes())
            .ok_or(DockerError::Status {
                code: 404,
                message: "No such container".into(),
            })
    }
}

impl DemoDocker {
    /// Removes an image or volume, as the engine does: refused while a
    /// container (running or not) uses it.
    fn remove(&self, what: &str, kind: &str) -> Result<Change, DockerError> {
        let mut s = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        let used = CONTAINERS
            .iter()
            .filter(|c| s.docker.life(c.id) != Life::Removed)
            .any(|c| {
                what.ends_with(c.image.1) || c.mounts.iter().any(|m| m.0 == "volume" && m.1 == what)
            });
        let known = images_and_volumes().contains(&what.trim_start_matches("sha256:"));
        if !known || s.docker.removed.iter().any(|r| r == what) {
            return Err(DockerError::Status {
                code: 404,
                message: format!("No such {kind}"),
            });
        }
        if used {
            return Err(DockerError::Status {
                code: 409,
                message: format!("the {kind} is in use by a container"),
            });
        }
        s.docker.removed.push(what.to_owned());
        let nano = 1_767_225_700_000_000_000u64 + s.docker.events.len() as u64 * 1_000_000;
        let action = if kind == "image" { "delete" } else { "destroy" };
        let event = json!({"Type": kind, "Action": action, "timeNano": nano, "Actor": {"ID": what, "Attributes": {"name": what}}});
        s.docker.events.push(event.to_string());
        Ok(Change::Done)
    }
}

/// The content ids of the demo images and the names of its volumes.
fn images_and_volumes() -> [&'static str; 7] {
    [
        IMAGE_PG,
        IMAGE_REDIS,
        IMAGE_API,
        IMAGE_OLD_API,
        "db-data",
        "redis-data",
        "old-cache",
    ]
}

impl DockerControl for DemoDocker {
    fn control(&self, request: &ControlRequest) -> Result<Change, DockerError> {
        use ControlRequest as R;
        let id = match request {
            R::Start(id)
            | R::Stop(id)
            | R::Restart(id)
            | R::Pause(id)
            | R::Unpause(id)
            | R::Kill(id)
            | R::Remove(id) => id,
            R::RemoveImage(image) => return self.remove(image.as_str(), "image"),
            R::RemoveVolume(volume) => return self.remove(volume.as_str(), "volume"),
        };
        let gone = || DockerError::Status {
            code: 404,
            message: "No such container".into(),
        };
        let c = CONTAINERS
            .iter()
            .find(|c| c.id == id.as_str())
            .ok_or_else(gone)?;
        let mut s = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        let now = s.docker.life(c.id);
        let (next, action) = match (request, now) {
            (_, Life::Removed) => return Err(gone()),
            (R::Remove(_), Life::Exited(_)) => (Life::Removed, "destroy"),
            (R::Remove(_), _) => {
                return Err(DockerError::Status {
                    code: 409,
                    message: "cannot remove a running container: stop it first".into(),
                });
            }
            (R::Start(_), Life::Exited(_)) => (Life::Running, "start"),
            (R::Restart(_), _) => (Life::Running, "restart"),
            (R::Stop(_), Life::Running | Life::Paused) => (Life::Exited(0), "die"),
            (R::Kill(_), Life::Running | Life::Paused) => (Life::Exited(137), "die"),
            (R::Pause(_), Life::Running) => (Life::Paused, "pause"),
            (R::Unpause(_), Life::Paused) => (Life::Running, "unpause"),
            _ => return Ok(Change::Unchanged),
        };
        s.docker.lives.insert(c.id, next);
        let exit = match next {
            Life::Exited(code) => code.to_string(),
            _ => String::new(),
        };
        let nano = 1_767_225_700_000_000_000u64 + s.docker.events.len() as u64 * 1_000_000;
        let event = json!({"Type": "container", "Action": action, "timeNano": nano,
                           "Actor": {"ID": c.id, "Attributes": {"name": c.name, "exitCode": exit}}});
        s.docker.events.push(event.to_string());
        // Its processes end with it, and come back with it.
        let mine = |p: &super::Proc| p.cgroup == scope(c.id);
        match next {
            Life::Exited(_) => {
                let pids: Vec<u32> = s.procs.iter().filter(|p| mine(p)).map(|p| p.pid).collect();
                drop(s);
                pids.into_iter().for_each(|p| self.0.kill(p));
            }
            Life::Running => {
                let missing: Vec<super::Proc> = procs()
                    .into_iter()
                    .filter(|p| mine(p) && !s.procs.iter().any(|q| q.pid == p.pid))
                    .collect();
                s.procs.extend(missing);
            }
            Life::Paused | Life::Removed => {}
        }
        Ok(Change::Done)
    }
}

fn answer(request: &ReadRequest, engine: &Engine) -> Option<Value> {
    Some(match request {
        // Answered as raw bytes in `read`.
        ReadRequest::Events { .. } | ReadRequest::Logs { .. } => return None,
        ReadRequest::Ping => json!("OK"),
        ReadRequest::Version => {
            json!({"Version": "27.3.1", "ApiVersion": "1.47", "Os": "linux", "Arch": "amd64"})
        }
        ReadRequest::Info => json!({
            "ContainersRunning": 3, "ContainersPaused": 0, "ContainersStopped": 0, "Images": 4,
            "Driver": "overlay2", "CgroupDriver": "systemd",
            "SecurityOptions": ["name=seccomp,profile=builtin", "name=cgroupns"],
        }),
        ReadRequest::Containers => Value::Array(
            CONTAINERS
                .iter()
                .filter(|c| engine.life(c.id) != Life::Removed)
                .map(|c| listed(c, engine.life(c.id)))
                .collect(),
        ),
        ReadRequest::InspectContainer(c) => {
            let found = CONTAINERS.iter().find(|x| x.id == c.as_str())?;
            let life = engine.life(found.id);
            let (status, pid) = match life {
                Life::Removed => return None,
                Life::Exited(_) => ("exited", 0),
                Life::Paused => ("paused", found.pid),
                Life::Running => ("running", found.pid),
            };
            let health = found.health.filter(|_| life == Life::Running);
            let state = match health {
                Some(h) => json!({"Pid": pid, "Status": status, "Health": {"Status": h}}),
                None => json!({"Pid": pid, "Status": status}),
            };
            json!({"State": state, "RestartCount": 0})
        }
        ReadRequest::Images => {
            let kept = |i: &&Value| !engine.removed.iter().any(|r| i["Id"] == r.as_str());
            Value::Array(images().as_array()?.iter().filter(kept).cloned().collect())
        }
        ReadRequest::Volumes => {
            let volume = |name: &str| {
                json!({"Name": name, "Driver": "local", "Scope": "local",
                       "Mountpoint": format!("/var/lib/docker/volumes/{name}/_data"),
                       "Labels": {"com.docker.compose.project": PROJECT}})
            };
            let kept = ["db-data", "redis-data", "old-cache"]
                .into_iter()
                .filter(|v| !engine.removed.iter().any(|r| r == v));
            json!({"Volumes": kept.map(volume).collect::<Vec<_>>()})
        }
        ReadRequest::Networks => json!([
            network(
                "bridge",
                NET_BRIDGE,
                "bridge",
                "172.17.0.0/16",
                Some("docker0")
            ),
            network("host", NET_HOST, "host", "", None),
            network(
                "example_default",
                NET_APP,
                "bridge",
                "172.20.0.0/16",
                Some("br-2d3e4f5a6b7c")
            ),
        ]),
    })
}

/// The demo engine's recent history, as newline-separated JSON.
/// What a demo container has written lately, multiplexed as the Engine API
/// sends it: a line a second of demo time, and an occasional warning.
fn log(c: &Container, t: f64) -> Vec<u8> {
    let mut body = Vec::new();
    let now = t as u64;
    // A minute of history before the demo began, and a line a second since.
    for s in now.saturating_sub(30)..now + 60 {
        let (stream, text) = match s % 7 {
            0 => (
                2u8,
                format!("warn: {} slow request ({} ms)\n", c.service, 200 + s % 300),
            ),
            _ => (
                1u8,
                format!("{} handled request {s} in {} ms\n", c.service, 3 + s % 17),
            ),
        };
        body.extend([stream, 0, 0, 0]);
        body.extend((text.len() as u32).to_be_bytes());
        body.extend(text.as_bytes());
    }
    body
}

fn history() -> String {
    let at = |i: u64| 1_767_225_600_000_000_000u64 + i * 1_000_000_000;
    let lines: Vec<String> = [
        json!({"Type": "image", "Action": "pull", "Actor": {"ID": "example/api:1.4.2", "Attributes": {"name": "example/api:1.4.2"}}, "timeNano": at(0)}),
        json!({"Type": "container", "Action": "die", "Actor": {"ID": DOCKER_API, "Attributes": {"name": "api", "exitCode": "137"}}, "timeNano": at(1)}),
        json!({"Type": "container", "Action": "start", "Actor": {"ID": DOCKER_API, "Attributes": {"name": "api"}}, "timeNano": at(2)}),
        json!({"Type": "container", "Action": "health_status: healthy", "Actor": {"ID": DOCKER_API, "Attributes": {"name": "api"}}, "timeNano": at(3)}),
    ]
    .iter()
    .map(Value::to_string)
    .collect();
    lines.join("\n")
}

fn listed(c: &Container, life: Life) -> Value {
    let (state, status) = match life {
        Life::Running => ("running", "Up 3 hours".to_owned()),
        Life::Paused => ("paused", "Up 3 hours (Paused)".to_owned()),
        Life::Exited(code) => ("exited", format!("Exited ({code}) just now")),
        Life::Removed => ("removed", String::new()),
    };
    let mounts: Vec<Value> = c
        .mounts
        .iter()
        .map(|(ty, n, src, dst)| json!({"Type": ty, "Name": n, "Source": src, "Destination": dst, "RW": true}))
        .collect();
    let ports: Vec<Value> = c
        .ports
        .iter()
        .map(|(public, private)| json!({"IP": "0.0.0.0", "PublicPort": public, "PrivatePort": private, "Type": "tcp"}))
        .collect();
    json!({
        "Id": c.id, "Names": [format!("/{}", c.name)], "Image": c.image.0,
        "ImageID": format!("sha256:{}", c.image.1), "State": state, "Status": status,
        "Labels": {"com.docker.compose.project": PROJECT, "com.docker.compose.service": c.service,
                   "com.docker.compose.container-number": "1"},
        "Ports": ports, "Mounts": mounts,
        "NetworkSettings": {"Networks": {"example_default": {"NetworkID": NET_APP, "IPAddress": c.ip}}},
    })
}

fn images() -> Value {
    let image = |tag: &str, id: &str, size: u64| json!({"Id": format!("sha256:{id}"), "RepoTags": [tag], "Created": 1_767_225_600u64, "Size": size});
    json!([
        image("postgres:17", IMAGE_PG, 453_000_000),
        image("redis:7-alpine", IMAGE_REDIS, 41_000_000),
        image("example/api:1.4.2", IMAGE_API, 182_000_000),
        image("example/api:1.3.0", IMAGE_OLD_API, 179_000_000),
    ])
}

fn network(name: &str, id: &str, driver: &str, subnet: &str, bridge: Option<&str>) -> Value {
    let config = match subnet {
        "" => json!([]),
        s => json!([{"Subnet": s}]),
    };
    let options = bridge.map_or(json!({}), |b| json!({"com.docker.network.bridge.name": b}));
    json!({"Name": name, "Id": id, "Driver": driver, "Scope": "local", "Internal": false,
           "IPAM": {"Config": config}, "Options": options})
}
