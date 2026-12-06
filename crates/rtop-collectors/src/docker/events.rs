// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Docker lifecycle events in rtop's event log.
//!
//! Each sample asks the daemon for the events since the previous one up to
//! now, a bounded window whose reply ends, so no stream is held open. The
//! log starts when rtop does: nothing from before is replayed. Events are
//! occurrences, not state: they go into the graph's bounded event log, each
//! once (an event is known by its nanosecond time), and are hints that the
//! container they concern should be looked at again, never the source of its
//! state, which the container list and inspection remain. At most
//! [`MAX_EVENTS`] are logged per sample; any beyond are counted, not lost
//! silently. Noisy actions (exec, attach, resize, mounts) are left out.

use std::collections::HashMap;

use rtop_core::{CollectorId, EntityId, EventCategory, Severity, TelemetryEvent, Timestamp};
use rtop_linux::docker::{DockerRead, ReadRequest};
use serde_json::Value;

use super::inventory::{image_id, network_id, volume_id};
use super::{container_id, s};
use crate::CollectorError;

pub const MAX_EVENTS: usize = 256;

/// Where the log stands: the end of the last window asked for, and the
/// newest event logged.
#[derive(Debug, Default)]
pub(super) struct EventLog {
    until: Option<i64>,
    newest: u64,
}

/// What one poll gave.
#[derive(Debug, Default)]
pub(super) struct Polled {
    pub events: Vec<TelemetryEvent>,
    /// Full ids of the containers the events concern.
    pub containers: Vec<String>,
    pub dropped: usize,
}

impl EventLog {
    /// The events in the window from the last poll to `now` (Unix seconds);
    /// `names` gives the containers' names for events that only carry ids.
    pub fn poll(
        &mut self,
        daemon: &dyn DockerRead,
        source: CollectorId,
        (now, at): (i64, Timestamp),
        names: &HashMap<&str, &str>,
    ) -> Result<Polled, CollectorError> {
        let Some(since) = self.until.replace(now) else {
            return Ok(Polled::default());
        };
        if since >= now {
            self.until = Some(since);
            return Ok(Polled::default());
        }
        let body = daemon
            .read(&ReadRequest::Events { since, until: now })
            .map_err(|e| {
                // Ask for the same window again next time.
                self.until = Some(since);
                CollectorError::new(rtop_core::Unavailable::Unsupported, e.to_string())
            })?;
        let text = String::from_utf8_lossy(&body);
        let mut polled = Polled::default();
        for e in text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        {
            let nano = e.get("timeNano").and_then(Value::as_u64).unwrap_or(0);
            if nano <= self.newest {
                continue;
            }
            self.newest = nano;
            let Some((severity, message, subjects)) = describe(&e, names) else {
                continue;
            };
            if polled.events.len() == MAX_EVENTS {
                polled.dropped += 1;
                continue;
            }
            let mut ev =
                TelemetryEvent::new(at, severity, EventCategory::Workload, source, &message);
            ev.wall_time = Some(nano as f64 / 1e9);
            polled.containers.extend(
                e.get("Actor")
                    .and_then(|a| s(a, "ID"))
                    .filter(|_| s(&e, "Type") == Some("container"))
                    .map(str::to_owned),
            );
            ev.subjects = subjects;
            polled.events.push(ev);
        }
        Ok(polled)
    }
}

/// What an event says, how much it matters, and what it is about; `None`
/// for actions left out.
fn describe(e: &Value, names: &HashMap<&str, &str>) -> Option<(Severity, String, Vec<EntityId>)> {
    let actor = e.get("Actor")?;
    let id = s(actor, "ID").unwrap_or("");
    let attrs = actor.get("Attributes");
    let attr = |k| attrs.and_then(|a| s(a, k));
    let name = attr("name").unwrap_or(id);
    let action = s(e, "Action")?;
    use Severity::Info;
    let (severity, text, subjects) = match (s(e, "Type")?, action) {
        ("container", a) => {
            let (severity, what) = container_action(a, attr("exitCode"), attr("signal"))?;
            (
                severity,
                format!("container {name} {what}"),
                container_id(id).into_iter().collect(),
            )
        }
        ("image", "pull") => (Info, format!("image {name} pulled"), vec![]),
        ("image", "delete") => (
            Info,
            format!("image {name} deleted"),
            image_id(id).into_iter().collect(),
        ),
        ("network", a @ ("connect" | "disconnect")) => {
            let c = attr("container").unwrap_or("");
            let who = names.get(c).copied().unwrap_or(c);
            let subjects = network_id(id).into_iter().chain(container_id(c)).collect();
            (Info, format!("network {name}: {who} {a}ed"), subjects)
        }
        ("volume", a @ ("create" | "destroy")) => {
            let what = if a == "create" { "created" } else { "removed" };
            (
                Info,
                format!("volume {name} {what}"),
                volume_id(id).into_iter().collect(),
            )
        }
        _ => return None,
    };
    Some((severity, text, subjects))
}

fn container_action(
    action: &str,
    exit: Option<&str>,
    signal: Option<&str>,
) -> Option<(Severity, String)> {
    use Severity::{Critical, Info, Warning};
    Some(match action {
        "create" => (Info, "created".into()),
        "start" => (Info, "started".into()),
        "stop" => (Info, "stopped".into()),
        "restart" => (Info, "restarted".into()),
        "pause" => (Info, "paused".into()),
        "unpause" => (Info, "unpaused".into()),
        "destroy" => (Info, "removed".into()),
        "kill" => (Info, format!("got signal {}", signal.unwrap_or("?"))),
        "die" => match exit {
            Some("0") | None => (Info, "exited".into()),
            Some(code) => (Warning, format!("exited with code {code}")),
        },
        "oom" => (Critical, "ran out of memory".into()),
        "health_status: unhealthy" => (Warning, "is unhealthy".into()),
        "health_status: healthy" => (Info, "is healthy".into()),
        _ => return None,
    })
}
