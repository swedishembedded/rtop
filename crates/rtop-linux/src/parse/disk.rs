// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! `/proc/diskstats` and `/proc/self/mountinfo`.

/// One `/proc/diskstats` line. Sector counts are in 512-byte units
/// regardless of the device's physical sector size. Discard and flush
/// fields exist only on newer kernels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskStat {
    pub major: u32,
    pub minor: u32,
    pub name: String,
    pub reads: u64,
    pub reads_merged: u64,
    pub sectors_read: u64,
    pub read_ms: u64,
    pub writes: u64,
    pub writes_merged: u64,
    pub sectors_written: u64,
    pub write_ms: u64,
    pub in_flight: u64,
    pub io_ms: u64,
    pub weighted_io_ms: u64,
    pub discards: Option<u64>,
    pub sectors_discarded: Option<u64>,
    pub discard_ms: Option<u64>,
    pub flushes: Option<u64>,
    pub flush_ms: Option<u64>,
}

pub fn diskstats(text: &str) -> Vec<DiskStat> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 14 {
                return None;
            }
            let n = |i: usize| -> Option<u64> { f.get(i)?.parse().ok() };
            Some(DiskStat {
                major: f[0].parse().ok()?,
                minor: f[1].parse().ok()?,
                name: f[2].to_owned(),
                reads: n(3)?,
                reads_merged: n(4)?,
                sectors_read: n(5)?,
                read_ms: n(6)?,
                writes: n(7)?,
                writes_merged: n(8)?,
                sectors_written: n(9)?,
                write_ms: n(10)?,
                in_flight: n(11)?,
                io_ms: n(12)?,
                weighted_io_ms: n(13)?,
                discards: n(14),
                sectors_discarded: n(16),
                discard_ms: n(17),
                flushes: n(18),
                flush_ms: n(19),
            })
        })
        .collect()
}

/// Whether a block device name is a partition or virtual device that
/// would double-count I/O if summed with its parent.
pub fn is_aggregate_device(name: &str) -> bool {
    !(name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountInfo {
    pub mount_id: u32,
    pub parent_id: u32,
    pub major: u32,
    pub minor: u32,
    /// Root of the mount within its filesystem (differs for bind mounts).
    pub root: String,
    pub mount_point: String,
    pub options: String,
    pub fs_type: String,
    pub source: String,
}

/// Undoes the octal escaping mountinfo applies to space, tab, newline and
/// backslash.
pub fn unescape_octal(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = (b[i + 1] - b'0') as u32 * 64
                + (b[i + 2] - b'0') as u32 * 8
                + (b[i + 3] - b'0') as u32;
            if let Ok(byte) = u8::try_from(v) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn mountinfo(text: &str) -> Vec<MountInfo> {
    text.lines()
        .filter_map(|line| {
            let (pre, post) = line.split_once(" - ")?;
            let f: Vec<&str> = pre.split(' ').collect();
            let p: Vec<&str> = post.split(' ').collect();
            if f.len() < 6 || p.len() < 2 {
                return None;
            }
            let (maj, min) = f[2].split_once(':')?;
            Some(MountInfo {
                mount_id: f[0].parse().ok()?,
                parent_id: f[1].parse().ok()?,
                major: maj.parse().ok()?,
                minor: min.parse().ok()?,
                root: unescape_octal(f[3]),
                mount_point: unescape_octal(f[4]),
                options: f[5].to_owned(),
                fs_type: p[0].to_owned(),
                source: unescape_octal(p[1]),
            })
        })
        .collect()
}

/// Pseudo filesystems whose capacity is meaningless for storage monitoring.
pub fn is_pseudo_fs(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "proc"
            | "sysfs"
            | "devtmpfs"
            | "devpts"
            | "cgroup"
            | "cgroup2"
            | "securityfs"
            | "debugfs"
            | "tracefs"
            | "pstore"
            | "bpf"
            | "mqueue"
            | "hugetlbfs"
            | "configfs"
            | "fusectl"
            | "binfmt_misc"
            | "autofs"
            | "rpc_pipefs"
            | "nsfs"
            | "efivarfs"
            | "ramfs"
            | "selinuxfs"
    )
}

/// Filesystems whose `statvfs` can block indefinitely on a dead server.
pub fn is_remote_fs(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "sshfs"
            | "fuse.sshfs"
            | "9p"
            | "ceph"
            | "glusterfs"
            | "fuse.glusterfs"
            | "afs"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn diskstats_old_and_new_formats() {
        let t = "   8       0 sda 100 2 800 50 200 3 1600 70 1 90 120\n 259 0 nvme0n1 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17\n";
        let d = diskstats(t);
        assert_eq!(d.len(), 2);
        assert_eq!(
            (d[0].name.as_str(), d[0].sectors_read, d[0].discards),
            ("sda", 800, None)
        );
        assert_eq!(
            (d[1].discards, d[1].flushes, d[1].flush_ms),
            (Some(12), Some(16), Some(17))
        );
    }

    #[test]
    fn mountinfo_with_optional_fields_and_escapes() {
        let t = "36 35 98:0 /mnt1 /mnt\\040with\\040space rw,noatime master:1 shared:2 - ext3 /dev/root rw,errors=continue\n25 1 0:22 / /proc rw - proc proc rw\n";
        let m = mountinfo(t);
        assert_eq!(m[0].mount_point, "/mnt with space");
        assert_eq!(
            (m[0].major, m[0].minor, m[0].fs_type.as_str()),
            (98, 0, "ext3")
        );
        assert_eq!(m[0].root, "/mnt1");
        assert!(is_pseudo_fs(&m[1].fs_type));
    }

    proptest! {
        #[test]
        fn never_panic(s in "\\PC*") {
            let _ = diskstats(&s);
            let _ = mountinfo(&s);
            let _ = unescape_octal(&s);
        }
    }

    /// A diskstats line whose field `i` (0-based) holds `i * 10`, except the
    /// device name.
    fn stats_line(fields: usize) -> String {
        (0..fields)
            .map(|i| {
                if i == 2 {
                    "dev".to_owned()
                } else {
                    (i * 10).to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn diskstats_maps_every_column() {
        let d = &diskstats(&stats_line(20))[0];
        assert_eq!((d.major, d.minor, d.name.as_str()), (0, 10, "dev"));
        assert_eq!(
            [
                d.reads,
                d.reads_merged,
                d.sectors_read,
                d.read_ms,
                d.writes,
                d.writes_merged,
                d.sectors_written,
                d.write_ms,
                d.in_flight,
                d.io_ms,
                d.weighted_io_ms,
            ],
            [30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130]
        );
        // Column 15 (discards merged) is not kept.
        assert_eq!(
            (
                d.discards,
                d.sectors_discarded,
                d.discard_ms,
                d.flushes,
                d.flush_ms
            ),
            (Some(140), Some(160), Some(170), Some(180), Some(190))
        );
    }

    #[test]
    fn diskstats_optional_columns_follow_kernel_generations() {
        // 14 fields: pre-4.18. 18: with discards. 20: with flushes.
        let old = &diskstats(&stats_line(14))[0];
        assert_eq!((old.discards, old.flushes), (None, None));
        let mid = &diskstats(&stats_line(18))[0];
        assert_eq!(
            (
                mid.discards,
                mid.sectors_discarded,
                mid.discard_ms,
                mid.flushes
            ),
            (Some(140), Some(160), Some(170), None)
        );
        let new = &diskstats(&stats_line(19))[0];
        assert_eq!(
            (new.discard_ms, new.flushes, new.flush_ms),
            (Some(170), Some(180), None)
        );
        let extra = &diskstats(&format!("{} 1 2 3", stats_line(20)))[0];
        assert_eq!(extra.flush_ms, Some(190));
        // A garbled optional column costs only that column.
        let bad = stats_line(20).replace("140", "x");
        let d = &diskstats(&bad)[0];
        assert_eq!((d.discards, d.sectors_discarded), (None, Some(160)));
    }

    #[test]
    fn diskstats_drops_lines_with_unreadable_mandatory_columns() {
        assert!(diskstats(&stats_line(13)).is_empty());
        assert!(diskstats("").is_empty());
        assert!(diskstats("\n  \n").is_empty());
        for col in [0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13] {
            let mut f: Vec<String> = stats_line(20).split(' ').map(str::to_owned).collect();
            f[col] = "x".into();
            assert!(diskstats(&f.join(" ")).is_empty(), "column {col}");
            f[col] = "-1".into();
            assert!(diskstats(&f.join(" ")).is_empty(), "column {col}");
        }
        // Several lines: one bad line does not hide its neighbours.
        let t = format!("{}\nbroken\n{}\n", stats_line(14), stats_line(15));
        assert_eq!(diskstats(&t).len(), 2);
    }

    #[test]
    fn aggregate_devices_exclude_virtual_block_devices() {
        for name in [
            "sda", "sda1", "nvme0n1", "vda", "dm-0", "md0", "xvdb", "", "lo", "ra",
        ] {
            assert!(is_aggregate_device(name), "{name:?}");
        }
        for name in ["loop0", "loop", "ram0", "ram", "zram0", "zram"] {
            assert!(!is_aggregate_device(name), "{name:?}");
        }
        // Only a prefix counts.
        assert!(is_aggregate_device("sloop0"));
        assert!(is_aggregate_device("dram0"));
    }

    #[test]
    fn octal_escapes_decode_to_bytes() {
        for (raw, want) in [
            ("", ""),
            ("plain", "plain"),
            ("a\\040b", "a b"),
            ("\\040", " "),
            ("\\011\\012", "\t\n"),
            ("\\134", "\\"),
            ("\\101\\110\\111", "AHI"),
            ("\\000x", "\0x"),
            ("\\303\\251", "é"),
            ("é\\040é", "é é"),
            ("\\377", "\u{fffd}"),
            // Not escapes: kept verbatim.
            ("\\", "\\"),
            ("a\\", "a\\"),
            ("\\0", "\\0"),
            ("\\04", "\\04"),
            ("\\0x0", "\\0x0"),
            ("\\089", "\\089"),
            ("\\/00", "\\/00"),
            ("\\400", "\\400"),
            ("\\777", "\\777"),
            ("\\\\040", "\\ "),
        ] {
            assert_eq!(unescape_octal(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn mountinfo_maps_every_field() {
        let t = "101 77 8:17 /sub\\040dir /mnt/a\\011b rw,relatime shared:3 master:2 - ext4 /dev/disk\\040x rw,errors=remount-ro\n";
        assert_eq!(
            mountinfo(t),
            [MountInfo {
                mount_id: 101,
                parent_id: 77,
                major: 8,
                minor: 17,
                root: "/sub dir".into(),
                mount_point: "/mnt/a\tb".into(),
                options: "rw,relatime".into(),
                fs_type: "ext4".into(),
                source: "/dev/disk x".into(),
            }]
        );
        let none = "25 1 0:22 / /proc rw - proc proc rw\n";
        assert_eq!(mountinfo(none)[0].options, "rw");
        // The super options after the source are not needed.
        let bare = &mountinfo("25 1 0:22 / /proc rw - proc proc\n")[0];
        assert_eq!(
            (bare.fs_type.as_str(), bare.source.as_str()),
            ("proc", "proc")
        );
    }

    #[test]
    fn mountinfo_drops_malformed_lines_only() {
        let good = "25 1 0:22 / /proc rw - proc proc rw";
        for bad in [
            "",
            "no separator at all",
            "25 1 0:22 / /proc - proc proc rw",
            "25 1 0:22 / /proc rw - proc",
            "25 1 0:22 / /proc rw -proc proc rw",
            "25 1 022 / /proc rw - proc proc rw",
            "x 1 0:22 / /proc rw - proc proc rw",
            "25 x 0:22 / /proc rw - proc proc rw",
            "25 1 x:22 / /proc rw - proc proc rw",
            "25 1 0:x / /proc rw - proc proc rw",
            "4294967296 1 0:22 / /proc rw - proc proc rw",
        ] {
            let t = format!("{bad}\n{good}\n");
            assert_eq!(mountinfo(&t).len(), 1, "{bad:?}");
            assert_eq!(mountinfo(bad).len(), 0, "{bad:?}");
        }
        assert!(mountinfo("").is_empty());
    }

    #[test]
    fn pseudo_and_remote_filesystems_are_told_apart() {
        for fs in [
            "proc",
            "sysfs",
            "devtmpfs",
            "devpts",
            "cgroup",
            "cgroup2",
            "securityfs",
            "debugfs",
            "tracefs",
            "pstore",
            "bpf",
            "mqueue",
            "hugetlbfs",
            "configfs",
            "fusectl",
            "binfmt_misc",
            "autofs",
            "rpc_pipefs",
            "nsfs",
            "efivarfs",
            "ramfs",
            "selinuxfs",
        ] {
            assert!(is_pseudo_fs(fs), "{fs}");
            assert!(!is_remote_fs(fs), "{fs}");
        }
        for fs in [
            "nfs",
            "nfs4",
            "cifs",
            "smb3",
            "sshfs",
            "fuse.sshfs",
            "9p",
            "ceph",
            "glusterfs",
            "fuse.glusterfs",
            "afs",
        ] {
            assert!(is_remote_fs(fs), "{fs}");
            assert!(!is_pseudo_fs(fs), "{fs}");
        }
        for fs in [
            "ext4", "xfs", "btrfs", "tmpfs", "overlay", "vfat", "fuse", "", "PROC", "proc ",
        ] {
            assert!(!is_pseudo_fs(fs) && !is_remote_fs(fs), "{fs:?}");
        }
    }
}
