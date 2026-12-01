// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Mounted filesystems and their capacity.
//!
//! `statvfs()` on a remote filesystem whose server is gone blocks in the
//! kernel indefinitely, and no Rust timeout can interrupt it. Remote mounts
//! are therefore queried on helper threads with a deadline: a mount whose
//! previous query is still stuck is reported as timed out and never gets a
//! second thread, so at most one thread per dead mount is ever parked.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rtop_core::{
    CollectorId, EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, Metric, NodeUpdate, Scope,
    Unavailable,
};
use rtop_linux::fs::{FsUsage, KernelError, KernelFsExt};
use rtop_linux::parse::disk;

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, LARGE, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("filesystems");
const REMOTE_DEADLINE: Duration = Duration::from_millis(500);
const MAX_MOUNTS: usize = 4096;

#[derive(Debug)]
pub struct FilesystemCollector {
    env: Env,
    stuck: Arc<Mutex<HashSet<String>>>,
}

impl FilesystemCollector {
    pub fn new(env: Env) -> Self {
        FilesystemCollector {
            env,
            stuck: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    fn usage(&self, mount: &str, remote: bool) -> Result<FsUsage, Unavailable> {
        if !remote {
            return self
                .env
                .fs
                .statvfs(mount)
                .map_err(|e| crate::unavailable_from(&e));
        }
        if self
            .stuck
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(mount)
        {
            return Err(Unavailable::TimedOut);
        }
        let (tx, rx) = mpsc::channel();
        let (fs, m, stuck) = (self.env.fs.clone(), mount.to_owned(), self.stuck.clone());
        stuck
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(m.clone());
        let spawned = std::thread::Builder::new()
            .name("rtop-statvfs".into())
            .spawn(move || {
                let r = fs.statvfs(&m);
                stuck.lock().unwrap_or_else(|p| p.into_inner()).remove(&m);
                let _ = tx.send(r);
            });
        if spawned.is_err() {
            self.stuck
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(mount);
            return Err(Unavailable::TimedOut);
        }
        match rx.recv_timeout(REMOTE_DEADLINE) {
            Ok(r) => r.map_err(|e: KernelError| crate::unavailable_from(&e)),
            Err(_) => Err(Unavailable::TimedOut),
        }
    }
}

pub fn mount_id(mount_point: &str) -> EntityId {
    EntityId::new(EntityKind::Mount, mount_point)
}

impl Collector for FilesystemCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(5),
            timeout: Duration::from_secs(3),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = self.env.fs.clone();
        let text = fs
            .read_string("/proc/self/mountinfo", LARGE)
            .map_err(|e| CollectorError::from_kernel("/proc/self/mountinfo", &e))?;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Mount))
            .complete(Scope::Edges(EdgeKind::BackedBy));
        let mut seen = HashSet::new();
        let mut timed_out = 0;
        let mut devnames: HashMap<(u32, u32), Option<String>> = HashMap::new();
        for m in disk::mountinfo(&text)
            .into_iter()
            .filter(|m| !disk::is_pseudo_fs(&m.fs_type))
            .take(MAX_MOUNTS)
        {
            // Overmounted duplicates: keep the first (outermost listing order).
            if !seen.insert(m.mount_point.clone()) {
                continue;
            }
            let remote = disk::is_remote_fs(&m.fs_type);
            let id = mount_id(&m.mount_point);
            let mut n = NodeUpdate::new(EntityKind::Mount, id.clone())
                .text("name", &m.mount_point)
                .text("mount_point", &m.mount_point)
                .text("fs_type", &m.fs_type)
                .text("source", &m.source)
                .text("root", &m.root)
                .attr("read_only", m.options.split(',').any(|o| o == "ro"))
                .attr("remote", remote);
            match self.usage(&m.mount_point, remote) {
                Ok(u) => {
                    let used = u.total_bytes.saturating_sub(u.free_bytes);
                    n.push_metric("capacity_bytes", Metric::u64(u.total_bytes));
                    n.push_metric("used_bytes", Metric::u64(used));
                    n.push_metric("available_bytes", Metric::u64(u.available_bytes));
                    // As df: used / (used + available), reserved blocks excluded.
                    let denom = used + u.available_bytes;
                    n.push_metric(
                        "used_percent",
                        if denom == 0 {
                            Metric::unavailable(Unavailable::NotMeasurable)
                        } else {
                            Metric::f64(100.0 * used as f64 / denom as f64)
                        },
                    );
                    n.push_metric("inodes_total", Metric::u64(u.total_inodes));
                    n.push_metric("inodes_free", Metric::u64(u.free_inodes));
                }
                Err(reason) => {
                    if reason == Unavailable::TimedOut {
                        timed_out += 1;
                    }
                    for k in [
                        "capacity_bytes",
                        "used_bytes",
                        "available_bytes",
                        "used_percent",
                    ] {
                        n.push_metric(k, Metric::unavailable(reason));
                    }
                }
            }
            patch.node(n);
            if m.major != 0 {
                let name = devnames
                    .entry((m.major, m.minor))
                    .or_insert_with(|| {
                        fs.read_link(&format!("/sys/dev/block/{}:{}", m.major, m.minor))
                            .ok()
                            .and_then(|l| l.rsplit('/').next().map(str::to_owned))
                    })
                    .clone();
                if let Some(dev) = name {
                    patch.edge(EdgeUpdate::new(
                        EdgeKind::BackedBy,
                        id,
                        crate::storage::block_device_id(&dev),
                        Evidence::KernelConfirmed,
                    ));
                }
            }
        }
        let degraded = (timed_out > 0)
            .then(|| format!("{timed_out} remote filesystem(s) did not answer statvfs"));
        Ok(Sample { patch, degraded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::{na, sample_with_note, try_sample};
    use rtop_core::{Attr, Node, SystemGraph};
    use rtop_linux::memfs::{Gate, MemoryKernelFs};

    fn usage(total: u64, free: u64, available: u64) -> Result<FsUsage, KernelError> {
        Ok(FsUsage {
            total_bytes: total,
            free_bytes: free,
            available_bytes: available,
            total_inodes: 1000,
            free_inodes: 400,
        })
    }

    fn collector(fs: &Arc<MemoryKernelFs>) -> FilesystemCollector {
        FilesystemCollector::new(Env::simulated(fs.clone(), Arc::default()))
    }

    fn mount<'g>(g: &'g SystemGraph, point: &str) -> &'g Node {
        g.node(&mount_id(point))
            .unwrap_or_else(|| panic!("mount {point}"))
    }

    fn backing(g: &SystemGraph) -> Vec<(String, String)> {
        let mut v: Vec<_> = g
            .edges_of(EdgeKind::BackedBy)
            .map(|e| (e.key.source.to_string(), e.key.target.to_string()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn mounts_report_capacity_the_way_df_does() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/self/mountinfo",
            "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw,errors=remount-ro\n\
             23 22 0:5 / /proc rw - proc proc rw\n\
             24 22 0:21 / /sys rw - sysfs sysfs rw\n\
             30 22 8:2 /data /srv/my\\040data ro,noatime - ext4 /dev/sda2 rw\n",
        );
        // 1000 blocks, 300 free, of which only 200 are for ordinary users.
        fs.set_usage("/", usage(1000, 300, 200));
        fs.set_usage("/srv/my data", usage(500, 500, 500));
        let (g, note) = sample_with_note(&mut collector(&fs), 1);
        assert_eq!(note, None);
        assert_eq!(
            g.nodes_of(EntityKind::Mount).count(),
            2,
            "pseudo filesystems"
        );
        let root = mount(&g, "/");
        assert_eq!(
            [
                root.text("fs_type"),
                root.text("source"),
                root.text("root"),
                root.text("name")
            ],
            [Some("ext4"), Some("/dev/sda1"), Some("/"), Some("/")]
        );
        assert_eq!(
            [root.attr("read_only"), root.attr("remote")],
            [Some(&Attr::Bool(false)), Some(&Attr::Bool(false))],
            "errors=remount-ro belongs to the filesystem, not to this mount"
        );
        assert_eq!(
            [
                "capacity_bytes",
                "used_bytes",
                "available_bytes",
                "used_percent",
                "inodes_total",
                "inodes_free"
            ]
            .map(|k| root.f64(k)),
            [
                Some(1000.0),
                Some(700.0),
                Some(200.0),
                // used / (used + available): reserved blocks do not count.
                Some(100.0 * 700.0 / 900.0),
                Some(1000.0),
                Some(400.0)
            ]
        );
        let data = mount(&g, "/srv/my data");
        assert_eq!(data.attr("read_only"), Some(&Attr::Bool(true)));
        assert_eq!(data.text("root"), Some("/data"));
        assert_eq!(data.f64("used_percent"), Some(0.0));
    }

    #[test]
    fn an_empty_filesystem_has_no_percentage_and_a_failed_statvfs_has_its_reason() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/self/mountinfo",
            "22 1 0:30 / /empty rw - tmpfs tmpfs rw\n\
             23 1 0:31 / /locked rw - tmpfs tmpfs rw\n\
             24 1 0:32 / /unknown rw - tmpfs tmpfs rw\n",
        );
        fs.set_usage("/empty", usage(0, 0, 0));
        fs.set_usage("/locked", Err(KernelError::PermissionDenied));
        let (g, note) = sample_with_note(&mut collector(&fs), 1);
        assert_eq!(note, None, "only a timeout degrades the sample");
        let empty = mount(&g, "/empty");
        assert_eq!(empty.f64("capacity_bytes"), Some(0.0));
        assert_eq!(
            empty.metric("used_percent").copied(),
            na(Unavailable::NotMeasurable)
        );
        for (point, reason) in [
            ("/locked", Unavailable::PermissionDenied),
            ("/unknown", Unavailable::Unsupported),
        ] {
            let n = mount(&g, point);
            for key in [
                "capacity_bytes",
                "used_bytes",
                "available_bytes",
                "used_percent",
            ] {
                assert_eq!(n.metric(key).copied(), na(reason), "{point} {key}");
            }
            assert!(n.metric("inodes_total").is_none());
        }
    }

    #[test]
    fn a_mount_hidden_under_another_is_listed_once_by_its_outermost_entry() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/self/mountinfo",
            "22 1 8:1 / /mnt rw - ext4 /dev/sda1 rw\n\
             23 1 8:2 / /mnt rw - xfs /dev/sda2 rw\n",
        );
        let (g, _) = sample_with_note(&mut collector(&fs), 1);
        assert_eq!(g.nodes_of(EntityKind::Mount).count(), 1);
        assert_eq!(mount(&g, "/mnt").text("source"), Some("/dev/sda1"));
    }

    #[test]
    fn mounts_are_tied_to_the_block_device_they_live_on() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/self/mountinfo",
            "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
             23 22 8:1 /var /var rw - ext4 /dev/sda1 rw\n\
             24 22 0:40 / /tmp rw - tmpfs tmpfs rw\n\
             25 22 8:9 / /gone rw - ext4 /dev/sda9 rw\n",
        );
        fs.link(
            "/sys/dev/block/8:1",
            "../../devices/pci0000:00/0000:00:1f.2/ata1/host0/block/sda/sda1",
        );
        let (g, _) = sample_with_note(&mut collector(&fs), 1);
        assert_eq!(
            backing(&g),
            [
                ("mount:/".to_owned(), "block_device:sda1".to_owned()),
                ("mount:/var".to_owned(), "block_device:sda1".to_owned()),
            ],
            "no edge for an anonymous device or a device sysfs does not know"
        );
    }

    #[test]
    fn the_mount_table_is_required() {
        let fs = Arc::new(MemoryKernelFs::new());
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        fs.fail("/proc/self/mountinfo", KernelError::PermissionDenied);
        let e = try_sample(&mut collector(&fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
    }

    #[test]
    fn at_most_four_thousand_mounts_are_listed() {
        let fs = Arc::new(MemoryKernelFs::new());
        let mut table = String::new();
        for i in 0..MAX_MOUNTS + 5 {
            table += &format!("{} 1 0:{} / /m{i} rw - tmpfs tmpfs rw\n", 100 + i, 100 + i);
        }
        // Pseudo filesystems do not use up the bound.
        table.insert_str(0, "22 1 0:5 / /proc rw - proc proc rw\n");
        fs.file("/proc/self/mountinfo", table);
        let (g, _) = sample_with_note(&mut collector(&fs), 1);
        assert_eq!(g.nodes_of(EntityKind::Mount).count(), MAX_MOUNTS);
        assert!(
            g.node(&mount_id(&format!("/m{}", MAX_MOUNTS - 1)))
                .is_some()
        );
        assert!(g.node(&mount_id(&format!("/m{MAX_MOUNTS}"))).is_none());
    }

    #[test]
    fn a_remote_mount_answers_like_any_other_while_its_server_does() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/self/mountinfo",
            "22 1 0:50 / /mnt/nfs rw - nfs4 server.example:/export rw\n\
             23 1 0:51 / /mnt/denied rw - cifs //server.example/share rw\n",
        );
        fs.set_usage("/mnt/nfs", usage(100, 50, 40));
        fs.set_usage("/mnt/denied", Err(KernelError::PermissionDenied));
        let (g, note) = sample_with_note(&mut collector(&fs), 1);
        assert_eq!(note, None);
        assert_eq!(
            mount(&g, "/mnt/nfs").attr("remote"),
            Some(&Attr::Bool(true))
        );
        assert_eq!(mount(&g, "/mnt/nfs").f64("used_bytes"), Some(50.0));
        assert_eq!(
            mount(&g, "/mnt/denied").metric("capacity_bytes").copied(),
            na(Unavailable::PermissionDenied)
        );
    }

    /// Samples on a helper thread, so that a collector blocked on a hung
    /// server fails the test instead of hanging it.
    fn sample_unblocked(
        c: &Arc<Mutex<FilesystemCollector>>,
        secs: u64,
    ) -> (SystemGraph, Option<String>) {
        let (tx, rx) = mpsc::channel();
        let c = c.clone();
        std::thread::spawn(move || {
            let r = try_sample(&mut *c.lock().unwrap(), secs);
            let _ = tx.send(r);
        });
        let s = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the sample waited for the hung server")
            .unwrap();
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        (g, s.degraded)
    }

    #[test]
    fn a_hung_server_is_reported_once_per_sample_and_queried_again_when_it_answers() {
        let fs = Arc::new(MemoryKernelFs::new());
        fs.file(
            "/proc/self/mountinfo",
            "22 1 0:50 / /mnt/nfs rw - nfs4 server.example:/export rw\n\
             23 1 0:51 / /mnt/other rw - nfs4 server.example:/other rw\n",
        );
        fs.set_usage("/mnt/nfs", usage(100, 50, 40));
        fs.set_usage("/mnt/other", usage(100, 50, 40));
        let gate = Gate::new();
        fs.block_statvfs("/mnt/nfs", gate.clone());
        let c = Arc::new(Mutex::new(collector(&fs)));
        // The first query waits out its deadline; the next finds the helper
        // thread still parked and does not start another.
        for pass in 1..=2 {
            let (g, note) = sample_unblocked(&c, pass);
            assert_eq!(
                mount(&g, "/mnt/nfs").metric("used_percent").copied(),
                na(Unavailable::TimedOut),
                "pass {pass}"
            );
            assert_eq!(mount(&g, "/mnt/other").f64("used_bytes"), Some(50.0));
            assert_eq!(
                note.as_deref(),
                Some("1 remote filesystem(s) did not answer statvfs")
            );
        }
        gate.open();
        let mut answered = None;
        for pass in 3..200 {
            let (g, note) = sample_unblocked(&c, pass);
            if note.is_none() {
                answered = Some(mount(&g, "/mnt/nfs").f64("used_bytes"));
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(answered, Some(Some(50.0)));
    }
}
