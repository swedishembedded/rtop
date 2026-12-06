// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Stable identities for graph entities, edges and collectors.
//!
//! An [`EntityId`] is `"<kind>:<key>"`, where the key is chosen so that a
//! recycled kernel number never aliases an earlier entity: processes are
//! keyed by PID *and* start time, sockets by inode within a network
//! namespace, and so on. Ids are reference-counted strings so they can be
//! held in several indexes cheaply.

use std::fmt;
use std::sync::Arc;

/// Name of the collector that produced an observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CollectorId(pub &'static str);

impl CollectorId {
    pub fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for CollectorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some($name::$variant),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum!(
    /// Kind of a graph node.
    EntityKind {
        Host => "host",
        CpuPackage => "cpu_package",
        CpuCore => "cpu_core",
        LogicalCpu => "cpu",
        NumaNode => "numa_node",
        Process => "process",
        Thread => "thread",
        Cgroup => "cgroup",
        Container => "container",
        Service => "service",
        ContainerEngine => "container_engine",
        ContainerImage => "container_image",
        ContainerNetwork => "container_network",
        ContainerMount => "container_mount",
        ComposeProject => "compose_project",
        ComposeService => "compose_service",
        NetNamespace => "net_namespace",
        Interface => "interface",
        Socket => "socket",
        RemoteEndpoint => "remote_endpoint",
        Mount => "mount",
        Volume => "volume",
        BlockDevice => "block_device",
        PciDevice => "pci_device",
        MemoryController => "memory_controller",
        MemoryModule => "memory_module",
        RdmaDevice => "rdma_device",
        RdmaPort => "rdma_port",
        Gpu => "gpu",
        GpuClient => "gpu_client",
        Sensor => "sensor",
        Battery => "battery",
        PowerSupply => "power_supply",
        FirewallRule => "firewall_rule",
        Collector => "collector",
        ClusterNode => "cluster_node",
    }
);

string_enum!(
    /// Kind of a graph edge (relationship).
    EdgeKind {
        Contains => "contains",
        ParentOf => "parent_of",
        HasThread => "has_thread",
        MemberOf => "member_of",
        RunsOn => "runs_on",
        OwnsSocket => "owns_socket",
        ConnectedTo => "connected_to",
        CommunicatesWith => "communicates_with",
        ListensOn => "listens_on",
        MountedAt => "mounted_at",
        BackedBy => "backed_by",
        UsesGpu => "uses_gpu",
        ObservedOn => "observed_on",
        Measures => "measures",
        AccountedTo => "accounted_to",
        InstanceOf => "instance_of",
    }
);

string_enum!(
    /// How strongly a relationship is established.
    Evidence {
        KernelConfirmed => "kernel_confirmed",
        SocketPeerConfirmed => "socket_peer_confirmed",
        EndpointMatched => "endpoint_matched",
        ConntrackCorrelated => "conntrack_correlated",
        // A container runtime's daemon says so; the kernel was not asked.
        RuntimeReported => "runtime_reported",
        Inferred => "inferred",
        Unresolved => "unresolved",
    }
);

string_enum!(
    /// A container runtime, recognised from cgroup paths or spoken to over its API.
    ContainerRuntime {
        Docker => "docker",
        Podman => "podman",
        Containerd => "containerd",
        CriO => "cri-o",
    }
);

string_enum!(
    /// Which engine of a runtime a container belongs to. Only this host's
    /// engine is observed; another engine needs a scope of its own so that
    /// its ids never alias local ones.
    EngineScope {
        Local => "local",
    }
);

/// Stable, collision-free identity of a graph node: `"<kind>:<key>"`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(Arc<str>);

impl EntityId {
    pub fn new(kind: EntityKind, key: impl fmt::Display) -> Self {
        EntityId(Arc::from(format!("{}:{}", kind.as_str(), key)))
    }

    /// Parses an id previously produced by [`EntityId::new`].
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, key) = s.split_once(':')?;
        EntityKind::parse(kind)?;
        if key.is_empty() {
            return None;
        }
        Some(EntityId(Arc::from(s)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn kind(&self) -> Option<EntityKind> {
        self.0
            .split_once(':')
            .and_then(|(k, _)| EntityKind::parse(k))
    }

    /// The part after `<kind>:`.
    pub fn key(&self) -> &str {
        self.0.split_once(':').map_or("", |(_, k)| k)
    }

    /// Smallest possible id; used as a range bound.
    pub fn min() -> Self {
        EntityId(Arc::from(""))
    }

    /// Prefix shared by every id of `kind`.
    pub fn kind_prefix(kind: EntityKind) -> String {
        format!("{}:", kind.as_str())
    }

    /// The key as shown where room is short: a container's 12-digit id
    /// prefix, every other key whole. Never used to find an entity.
    pub fn short_key(&self) -> &str {
        match container_key(self) {
            Some((_, _, native)) => &native[..SHORT_CONTAINER_ID],
            None => self.key(),
        }
    }

    pub fn host() -> Self {
        EntityId::new(EntityKind::Host, "local")
    }

    pub fn process(identity: &ProcessIdentity) -> Self {
        EntityId::new(
            EntityKind::Process,
            format_args!("{}:{}", identity.pid, identity.start_time_ticks),
        )
    }
}

// Ord/Eq/Hash derive from the inner `str`, so borrowing as `str` is
// consistent and allows prefix range queries without allocating ids.
impl std::borrow::Borrow<str> for EntityId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", &*self.0)
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identity of an edge: at most one edge of a kind between two entities.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EdgeKey {
    pub kind: EdgeKind,
    pub source: EntityId,
    pub target: EntityId,
}

/// Identity of a process that survives PID reuse.
///
/// Two processes with the same PID differ in `start_time_ticks` (field 22 of
/// `/proc/PID/stat`, in clock ticks since boot). Combined with the boot id it
/// is unique for the lifetime of the machine's current boot and
/// distinguishable across reboots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub start_time_ticks: u64,
}

impl ProcessIdentity {
    pub fn entity_id(&self) -> EntityId {
        EntityId::process(self)
    }

    /// Recovers the identity from a process [`EntityId`].
    pub fn from_entity_id(id: &EntityId) -> Option<Self> {
        if id.kind()? != EntityKind::Process {
            return None;
        }
        let (pid, start) = id.key().split_once(':')?;
        Some(ProcessIdentity {
            pid: pid.parse().ok()?,
            start_time_ticks: start.parse().ok()?,
        })
    }
}

const CONTAINER_ID_LEN: usize = 64;
const SHORT_CONTAINER_ID: usize = 12;

/// A container's identity: its runtime, the engine it belongs to and the
/// runtime's full 64-digit hexadecimal id. Never a prefix and never a name,
/// so two containers can never share one, and an action captured for one
/// can never reach another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContainerIdentity {
    pub runtime: ContainerRuntime,
    pub scope: EngineScope,
    native_id: String,
}

impl ContainerIdentity {
    /// `None` unless `native_id` is exactly 64 hexadecimal digits.
    pub fn new(runtime: ContainerRuntime, scope: EngineScope, native_id: &str) -> Option<Self> {
        let full =
            native_id.len() == CONTAINER_ID_LEN && native_id.bytes().all(|b| b.is_ascii_hexdigit());
        full.then(|| ContainerIdentity {
            runtime,
            scope,
            native_id: native_id.to_ascii_lowercase(),
        })
    }

    pub fn native_id(&self) -> &str {
        &self.native_id
    }

    /// The prefix runtimes show; display only.
    pub fn short_id(&self) -> &str {
        &self.native_id[..SHORT_CONTAINER_ID]
    }

    /// `container:<runtime>:<scope>:<full id>`.
    pub fn entity_id(&self) -> EntityId {
        let key = format_args!("{}:{}:{}", self.runtime, self.scope, self.native_id);
        EntityId::new(EntityKind::Container, key)
    }

    /// Recovers the identity from a container [`EntityId`].
    pub fn from_entity_id(id: &EntityId) -> Option<Self> {
        let (runtime, scope, native) = container_key(id)?;
        ContainerIdentity::new(runtime, scope, native)
    }
}

fn is_full_id(native_id: &str) -> bool {
    native_id.len() == CONTAINER_ID_LEN && native_id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The parts of a container id's key, without allocating.
fn container_key(id: &EntityId) -> Option<(ContainerRuntime, EngineScope, &str)> {
    if id.kind()? != EntityKind::Container {
        return None;
    }
    let mut parts = id.key().splitn(3, ':');
    let runtime = ContainerRuntime::parse(parts.next()?)?;
    let scope = EngineScope::parse(parts.next()?)?;
    let native = parts.next().filter(|n| is_full_id(n))?;
    Some((runtime, scope, native))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_id_round_trips_and_distinguishes_pid_reuse() {
        let a = ProcessIdentity {
            pid: 42,
            start_time_ticks: 100,
        };
        let b = ProcessIdentity {
            pid: 42,
            start_time_ticks: 900,
        };
        assert_ne!(a.entity_id(), b.entity_id());
        assert_eq!(ProcessIdentity::from_entity_id(&a.entity_id()), Some(a));
        assert_eq!(a.entity_id().kind(), Some(EntityKind::Process));
    }

    #[test]
    fn containers_are_identified_by_runtime_engine_and_full_id_never_a_prefix() {
        let full = "4c1d9e8f2a7b3c6d5e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d";
        let docker =
            ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, full).unwrap();
        let id = docker.entity_id();
        assert_eq!(id.to_string(), format!("container:docker:local:{full}"));
        assert_eq!(ContainerIdentity::from_entity_id(&id), Some(docker.clone()));
        assert_eq!(docker.native_id(), full);
        // Only what is shown is shortened.
        assert_eq!(
            (docker.short_id(), id.short_key()),
            ("4c1d9e8f2a7b", "4c1d9e8f2a7b")
        );
        // Ids sharing a prefix, or the same id under another runtime, are other containers.
        let sibling = format!("{}0", &full[..63]);
        let other = ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, &sibling);
        assert_ne!(other.unwrap().entity_id(), id);
        let podman = ContainerIdentity::new(ContainerRuntime::Podman, EngineScope::Local, full);
        assert_ne!(podman.unwrap().entity_id(), id);
        // Upper-case hex is the same container.
        let upper = full.to_ascii_uppercase();
        let same = ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, &upper);
        assert_eq!(same, Some(docker));
        for bad in [
            "",
            &full[..12],
            &format!("{full}0"),
            &full.replace('4', "g"),
            "web",
        ] {
            let c = ContainerIdentity::new(ContainerRuntime::Docker, EngineScope::Local, bad);
            assert_eq!(c, None, "{bad}");
        }
        for key in [
            "container:docker:local",
            "container:rkt:local:x",
            "container:docker:remote:x",
            "process:docker:local:x",
            &format!("container:docker:local:{}", &full[..12]),
        ] {
            let id = EntityId::parse(key).unwrap();
            assert_eq!(ContainerIdentity::from_entity_id(&id), None, "{key}");
        }
        // Every other id shows its whole key.
        assert_eq!(EntityId::new(EntityKind::Volume, "db").short_key(), "db");
    }

    #[test]
    fn parse_rejects_unknown_kinds_and_empty_keys() {
        assert!(EntityId::parse("bogus:1").is_none());
        assert!(EntityId::parse("process:").is_none());
        assert!(EntityId::parse("socket:net1:5").is_some());
    }

    #[test]
    fn from_entity_id_rejects_non_process_and_malformed_keys() {
        let socket = EntityId::parse("socket:net1:5").unwrap();
        assert_eq!(ProcessIdentity::from_entity_id(&socket), None);
        for key in ["process:12", "process:x:1", "process:1:y", "process:-1:1"] {
            let id = EntityId::parse(key).unwrap();
            assert_eq!(ProcessIdentity::from_entity_id(&id), None, "{key}");
        }
        let id = EntityId::parse("process:12:34").unwrap();
        assert_eq!(
            ProcessIdentity::from_entity_id(&id),
            Some(ProcessIdentity {
                pid: 12,
                start_time_ticks: 34
            })
        );
    }

    #[test]
    fn ids_display_and_borrow_as_their_text() {
        use std::borrow::Borrow;
        let id = EntityId::new(EntityKind::Process, "1:2");
        assert_eq!(id.to_string(), "process:1:2");
        assert_eq!(format!("{id:?}"), "\"process:1:2\"");
        assert_eq!(Borrow::<str>::borrow(&id), "process:1:2");
        assert_eq!(EntityId::kind_prefix(EntityKind::Socket), "socket:");
        assert_eq!(id.key(), "1:2");
        let c = CollectorId("sockets");
        assert_eq!((c.as_str(), c.to_string().as_str()), ("sockets", "sockets"));
    }
}
