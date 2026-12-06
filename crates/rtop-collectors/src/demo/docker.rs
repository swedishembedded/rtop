// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's Docker Engine: an invented Compose project of three
//! containers, their images (and one nothing uses), volumes (and one no
//! container mounts) and networks, as the Engine API reports them.

use rtop_linux::docker::{DockerError, DockerRead, ReadRequest};
use serde_json::{Value, json};

use super::{DOCKER_API, DOCKER_PG, DOCKER_REDIS};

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

/// Docker Engine API answers for the demo machine.
#[derive(Debug)]
pub struct DemoDocker;

impl DockerRead for DemoDocker {
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError> {
        // The same events whatever the window: the collector logs each once.
        if let ReadRequest::Events { .. } = request {
            return Ok(events().into_bytes());
        }
        answer(request)
            .map(|v| v.to_string().into_bytes())
            .ok_or(DockerError::Status {
                code: 404,
                message: "not in the demo".into(),
            })
    }
}

fn answer(request: &ReadRequest) -> Option<Value> {
    Some(match request {
        ReadRequest::Events { .. } => return None,
        ReadRequest::Ping => json!("OK"),
        ReadRequest::Version => {
            json!({"Version": "27.3.1", "ApiVersion": "1.47", "Os": "linux", "Arch": "amd64"})
        }
        ReadRequest::Info => json!({
            "ContainersRunning": 3, "ContainersPaused": 0, "ContainersStopped": 0, "Images": 4,
            "Driver": "overlay2", "CgroupDriver": "systemd",
            "SecurityOptions": ["name=seccomp,profile=builtin", "name=cgroupns"],
        }),
        ReadRequest::Containers => Value::Array(CONTAINERS.iter().map(listed).collect()),
        ReadRequest::InspectContainer(c) => {
            let found = CONTAINERS.iter().find(|x| x.id == c.as_str())?;
            let mut state = json!({"Pid": found.pid, "Status": "running"});
            if let Some(h) = found.health {
                state["Health"] = json!({"Status": h});
            }
            json!({"State": state, "RestartCount": 0})
        }
        ReadRequest::Images => images(),
        ReadRequest::Volumes => {
            let volume = |name: &str| {
                json!({"Name": name, "Driver": "local", "Scope": "local",
                       "Mountpoint": format!("/var/lib/docker/volumes/{name}/_data"),
                       "Labels": {"com.docker.compose.project": PROJECT}})
            };
            json!({"Volumes": [volume("db-data"), volume("redis-data"), volume("old-cache")]})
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
fn events() -> String {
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

fn listed(c: &Container) -> Value {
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
        "ImageID": format!("sha256:{}", c.image.1), "State": "running", "Status": "Up 3 hours",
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
