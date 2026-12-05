// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's Docker Engine: its containers as the API reports them.

use rtop_linux::docker::{DockerError, DockerRead, ReadRequest};
use serde_json::{Value, json};

use super::{DOCKER_API, DOCKER_PG, DOCKER_REDIS};

/// Docker Engine API answers for the demo containers.
#[derive(Debug)]
pub struct DemoDocker;

impl DockerRead for DemoDocker {
    fn read(&self, request: &ReadRequest) -> Result<Vec<u8>, DockerError> {
        self.answer(request)
            .map(|v| v.to_string().into_bytes())
            .ok_or(DockerError::Status {
                code: 404,
                message: "not in the demo".into(),
            })
    }
}

impl DemoDocker {
    fn answer(&self, request: &ReadRequest) -> Option<Value> {
        let containers = [
            (
                DOCKER_PG,
                "postgres-db",
                "postgres:17",
                1230,
                vec![
                    (
                        "volume",
                        "db-data",
                        "/var/lib/docker/volumes/db-data/_data",
                        "/var/lib/postgresql/data",
                    ),
                    ("bind", "", "/srv/backup", "/backup"),
                ],
                Some("healthy"),
            ),
            (
                DOCKER_REDIS,
                "redis-cache",
                "redis:7-alpine",
                1320,
                vec![(
                    "volume",
                    "redis-data",
                    "/var/lib/docker/volumes/redis-data/_data",
                    "/data",
                )],
                None,
            ),
            (
                DOCKER_API,
                "api",
                "example/api:1.4.2",
                1420,
                vec![("tmpfs", "", "", "/tmp")],
                Some("healthy"),
            ),
        ];
        if *request == ReadRequest::Containers {
            return Some(Value::Array(
                containers
                    .iter()
                    .map(|(id, name, image, _, mounts, _)| {
                        json!({
                            "Id": id, "Names": [format!("/{name}")], "Image": image, "State": "running", "Status": "Up 3 hours",
                            "Mounts": mounts.iter().map(|(ty, n, src, dst)| json!({"Type": ty, "Name": n, "Source": src, "Destination": dst, "RW": true})).collect::<Vec<_>>()
                        })
                    })
                    .collect(),
            ));
        }
        for (id, _, _, pid, _, health) in &containers {
            if let ReadRequest::InspectContainer(c) = request
                && c.as_str() == *id
            {
                let mut state = json!({"Pid": pid, "Status": "running"});
                if let Some(h) = health {
                    state["Health"] = json!({"Status": h});
                }
                return Some(json!({"State": state, "RestartCount": 0}));
            }
        }
        None
    }
}
