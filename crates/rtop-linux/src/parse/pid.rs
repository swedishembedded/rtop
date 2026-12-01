// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Per-process files under `/proc/PID/`.

use super::{find_key, key_values};

/// Fields of `/proc/PID/stat` that rtop uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidStat {
    pub pid: u32,
    /// Raw task name bytes; may contain spaces, parentheses and newlines.
    pub comm: Vec<u8>,
    pub state: u8,
    pub ppid: u32,
    pub pgrp: i32,
    pub session: i32,
    pub tty_nr: i32,
    pub minflt: u64,
    pub majflt: u64,
    pub utime: u64,
    pub stime: u64,
    pub priority: i64,
    pub nice: i64,
    pub num_threads: u64,
    /// Clock ticks since boot; with `pid` it identifies the process.
    pub starttime: u64,
    pub vsize: u64,
    /// Resident pages.
    pub rss_pages: u64,
    pub processor: Option<u32>,
    /// Aggregated block I/O delay in clock ticks (field 42).
    pub delayacct_blkio_ticks: Option<u64>,
}

/// Parses `/proc/PID/stat`. The command name is delimited by the *last*
/// `)` because the name itself may contain `)`.
pub fn stat(buf: &[u8]) -> Option<PidStat> {
    let open = buf.iter().position(|&b| b == b'(')?;
    let close = buf.iter().rposition(|&b| b == b')')?;
    let pid = std::str::from_utf8(&buf[..open])
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let comm = buf.get(open + 1..close)?.to_vec();
    let rest = std::str::from_utf8(buf.get(close + 1..)?).ok()?;
    let f: Vec<&str> = rest.split_whitespace().collect();
    // Field `i` as numbered in proc(5); f[0] is field 3 (state).
    fn field<T: std::str::FromStr>(f: &[&str], i: usize) -> Option<T> {
        f.get(i - 3)?.parse().ok()
    }
    Some(PidStat {
        pid,
        comm,
        state: *f.first()?.as_bytes().first()?,
        ppid: field(&f, 4)?,
        pgrp: field(&f, 5)?,
        session: field(&f, 6)?,
        tty_nr: field(&f, 7)?,
        minflt: field(&f, 10)?,
        majflt: field(&f, 12)?,
        utime: field(&f, 14)?,
        stime: field(&f, 15)?,
        priority: field(&f, 18)?,
        nice: field(&f, 19)?,
        num_threads: field(&f, 20)?,
        starttime: field(&f, 22)?,
        vsize: field(&f, 23)?,
        // Also read as signed: a negative count is no pages.
        rss_pages: field(&f, 24).or_else(|| field::<i64>(&f, 24).map(|v| v.max(0) as u64))?,
        processor: field(&f, 39),
        delayacct_blkio_ticks: field(&f, 42),
    })
}

/// Human description of a process state letter.
pub fn state_name(state: u8) -> &'static str {
    match state {
        b'R' => "running",
        b'S' => "sleeping",
        b'D' => "disk_sleep",
        b'Z' => "zombie",
        b'T' => "stopped",
        b't' => "tracing_stop",
        b'X' | b'x' => "dead",
        b'I' => "idle",
        b'P' => "parked",
        b'W' => "waking",
        b'K' => "wakekill",
        _ => "unknown",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PidStatus {
    pub real_uid: Option<u32>,
    pub effective_uid: Option<u32>,
    pub threads: Option<u64>,
    pub vm_rss: Option<u64>,
    pub rss_anon: Option<u64>,
    pub rss_file: Option<u64>,
    pub rss_shmem: Option<u64>,
    pub vm_swap: Option<u64>,
    pub voluntary_ctxt_switches: Option<u64>,
    pub nonvoluntary_ctxt_switches: Option<u64>,
    /// Innermost namespace PID (`NSpid` last element).
    pub ns_pid: Option<u32>,
}

pub fn status(text: &str) -> PidStatus {
    let mut st = PidStatus::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k {
            "Uid" => {
                let mut ids = v.split_whitespace().map(|x| x.parse().ok());
                st.real_uid = ids.next().flatten();
                st.effective_uid = ids.next().flatten();
            }
            "NSpid" => st.ns_pid = v.split_whitespace().last().and_then(|x| x.parse().ok()),
            _ => {}
        }
    }
    for (k, v) in key_values(text) {
        match k {
            "Threads" => st.threads = Some(v),
            "VmRSS" => st.vm_rss = Some(v),
            "RssAnon" => st.rss_anon = Some(v),
            "RssFile" => st.rss_file = Some(v),
            "RssShmem" => st.rss_shmem = Some(v),
            "VmSwap" => st.vm_swap = Some(v),
            "voluntary_ctxt_switches" => st.voluntary_ctxt_switches = Some(v),
            "nonvoluntary_ctxt_switches" => st.nonvoluntary_ctxt_switches = Some(v),
            _ => {}
        }
    }
    st
}

/// NUL-separated arguments joined with spaces. Empty for kernel threads.
pub fn cmdline(buf: &[u8]) -> String {
    let trimmed = buf.strip_suffix(&[0]).unwrap_or(buf);
    let parts: Vec<String> = trimmed
        .split(|&b| b == 0)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    parts.join(" ")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PidIo {
    pub rchar: u64,
    pub wchar: u64,
    pub syscr: u64,
    pub syscw: u64,
    /// Bytes fetched from the storage layer.
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub cancelled_write_bytes: u64,
}

pub fn io(text: &str) -> Option<PidIo> {
    Some(PidIo {
        rchar: find_key(text, "rchar")?,
        wchar: find_key(text, "wchar")?,
        syscr: find_key(text, "syscr")?,
        syscw: find_key(text, "syscw")?,
        read_bytes: find_key(text, "read_bytes")?,
        write_bytes: find_key(text, "write_bytes")?,
        cancelled_write_bytes: find_key(text, "cancelled_write_bytes").unwrap_or(0),
    })
}

/// cgroup v2 path from `/proc/PID/cgroup` (`0::/path`).
pub fn cgroup_v2_path(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|l| l.strip_prefix("0::"))
        .map(str::trim)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SmapsRollup {
    pub rss: Option<u64>,
    pub pss: Option<u64>,
    pub pss_anon: Option<u64>,
    pub pss_file: Option<u64>,
    pub shared: Option<u64>,
    pub private: Option<u64>,
    pub swap: Option<u64>,
    pub swap_pss: Option<u64>,
}

pub fn smaps_rollup(text: &str) -> SmapsRollup {
    let mut r = SmapsRollup::default();
    let (mut sc, mut sd, mut pc, mut pd) = (None, None, None, None);
    for (k, v) in key_values(text) {
        match k {
            "Rss" => r.rss = Some(v),
            "Pss" => r.pss = Some(v),
            "Pss_Anon" => r.pss_anon = Some(v),
            "Pss_File" => r.pss_file = Some(v),
            "Shared_Clean" => sc = Some(v),
            "Shared_Dirty" => sd = Some(v),
            "Private_Clean" => pc = Some(v),
            "Private_Dirty" => pd = Some(v),
            "Swap" => r.swap = Some(v),
            "SwapPss" => r.swap_pss = Some(v),
            _ => {}
        }
    }
    r.shared = sc.zip(sd).map(|(a, b)| a.saturating_add(b));
    r.private = pc.zip(pd).map(|(a, b)| a.saturating_add(b));
    r
}

/// What a `/proc/PID/fd/N` link points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FdTarget {
    Socket(u64),
    Pipe(u64),
    AnonInode(String),
    Path(String),
}

pub fn fd_target(link: &str) -> FdTarget {
    let bracketed = |prefix: &str| {
        link.strip_prefix(prefix)
            .and_then(|r| r.strip_suffix(']'))
            .and_then(|n| n.parse().ok())
    };
    if let Some(ino) = bracketed("socket:[") {
        FdTarget::Socket(ino)
    } else if let Some(ino) = bracketed("pipe:[") {
        FdTarget::Pipe(ino)
    } else if let Some(kind) = link.strip_prefix("anon_inode:") {
        FdTarget::AnonInode(kind.to_owned())
    } else {
        FdTarget::Path(link.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_rollup_values_saturate_instead_of_overflowing() {
        let big = "Shared_Clean: 9007199254740992 kB\nShared_Dirty: 9007199254740992 kB\nPrivate_Clean: 9007199254740992 kB\nPrivate_Dirty: 9007199254740992 kB\n";
        let r = smaps_rollup(big);
        assert_eq!((r.shared, r.private), (Some(u64::MAX), Some(u64::MAX)));
    }
    use proptest::prelude::*;

    fn line(comm: &str) -> String {
        format!(
            "1234 ({comm}) S 1 1234 1234 0 -1 4194560 500 0 7 0 120 30 0 0 20 0 4 0 98765 1048576 256 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 3 0 0 11 0 0\n"
        )
    }

    #[test]
    fn stat_handles_hostile_names() {
        for name in ["chrome", "a b", "evil) R 9 9", "(paren)", "new\nline", ""] {
            let s = stat(line(name).as_bytes()).unwrap_or_else(|| panic!("{name:?}"));
            assert_eq!(s.comm, name.as_bytes());
            assert_eq!(
                (s.pid, s.state, s.ppid, s.utime, s.stime),
                (1234, b'S', 1, 120, 30)
            );
            assert_eq!(
                (s.num_threads, s.starttime, s.rss_pages, s.processor),
                (4, 98765, 256, Some(3))
            );
            assert_eq!(s.delayacct_blkio_ticks, Some(11));
        }
    }

    #[test]
    fn truncated_stat_is_rejected() {
        assert!(stat(b"1234 (x) S 1 2").is_none());
        assert!(stat(b"garbage").is_none());
        // A closing parenthesis before the opening one is no command name
        // (it would also be part of the PID).
        assert!(
            stat(b"1234 ) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 (").is_none()
        );
    }

    #[test]
    fn status_and_io() {
        let st = status(
            "Name:\tx\nUid:\t1000\t1001\t1000\t1000\nThreads:\t7\nVmRSS:\t  2048 kB\nVmSwap:\t0 kB\nNSpid:\t400\t5\n",
        );
        assert_eq!(
            (
                st.real_uid,
                st.effective_uid,
                st.threads,
                st.vm_rss,
                st.vm_swap
            ),
            (Some(1000), Some(1001), Some(7), Some(2 << 20), Some(0))
        );
        assert_eq!(st.ns_pid, Some(5));
        let io = io("rchar: 1\nwchar: 2\nsyscr: 3\nsyscw: 4\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n").unwrap();
        assert_eq!((io.read_bytes, io.write_bytes), (4096, 8192));
        assert!(super::io("rchar: 1\n").is_none());
    }

    #[test]
    fn cmdline_and_fd_targets() {
        assert_eq!(cmdline(b"/bin/sh\0-c\0\0echo hi\0"), "/bin/sh -c  echo hi");
        assert_eq!(cmdline(b""), "");
        assert_eq!(fd_target("socket:[4242]"), FdTarget::Socket(4242));
        assert_eq!(fd_target("pipe:[7]"), FdTarget::Pipe(7));
        assert_eq!(fd_target("/dev/null"), FdTarget::Path("/dev/null".into()));
        assert_eq!(
            cgroup_v2_path("0::/user.slice/app.scope\n"),
            Some("/user.slice/app.scope")
        );
    }

    proptest! {
        #[test]
        fn pid_parsers_never_panic(b in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = stat(&b);
            let _ = cmdline(&b);
            let s = String::from_utf8_lossy(&b);
            let _ = status(&s);
            let _ = io(&s);
            let _ = smaps_rollup(&s);
            let _ = fd_target(&s);
        }
    }

    /// A `/proc/PID/stat` line where field `n` (3..=52) holds `n * 10`,
    /// except the state, with `overrides` applied by field number.
    fn numbered_stat(fields: usize, overrides: &[(usize, &str)]) -> String {
        let rest: Vec<String> = (3..=fields)
            .map(|n| {
                overrides.iter().find(|(f, _)| *f == n).map_or_else(
                    || {
                        if n == 3 {
                            "R".to_owned()
                        } else {
                            (n * 10).to_string()
                        }
                    },
                    |(_, v)| (*v).to_owned(),
                )
            })
            .collect();
        format!("42 (name) {}\n", rest.join(" "))
    }

    #[test]
    fn stat_maps_every_field_by_its_kernel_number() {
        let s = stat(numbered_stat(52, &[]).as_bytes()).unwrap();
        assert_eq!(s.pid, 42);
        assert_eq!(s.comm, b"name");
        assert_eq!(s.state, b'R');
        assert_eq!((s.ppid, s.pgrp, s.session, s.tty_nr), (40, 50, 60, 70));
        assert_eq!((s.minflt, s.majflt, s.utime, s.stime), (100, 120, 140, 150));
        assert_eq!((s.priority, s.nice, s.num_threads), (180, 190, 200));
        assert_eq!((s.starttime, s.vsize, s.rss_pages), (220, 230, 240));
        assert_eq!(
            (s.processor, s.delayacct_blkio_ticks),
            (Some(390), Some(420))
        );
    }

    #[test]
    fn stat_accepts_signed_values_where_the_kernel_prints_them() {
        let s = stat(
            numbered_stat(
                52,
                &[(5, "-1"), (6, "-2"), (7, "-3"), (18, "-100"), (19, "-20")],
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!((s.pgrp, s.session, s.tty_nr), (-1, -2, -3));
        assert_eq!((s.priority, s.nice), (-100, -20));
        // A negative resident count is clamped, not rejected.
        let s = stat(numbered_stat(52, &[(24, "-7")]).as_bytes()).unwrap();
        assert_eq!(s.rss_pages, 0);
    }

    #[test]
    fn stat_optional_trailing_fields_are_none_when_absent_or_invalid() {
        let short = stat(numbered_stat(24, &[]).as_bytes()).unwrap();
        assert_eq!((short.processor, short.delayacct_blkio_ticks), (None, None));
        let mid = stat(numbered_stat(41, &[]).as_bytes()).unwrap();
        assert_eq!(
            (mid.processor, mid.delayacct_blkio_ticks),
            (Some(390), None)
        );
        let bad = stat(numbered_stat(52, &[(39, "4294967296"), (42, "x")]).as_bytes()).unwrap();
        assert_eq!((bad.processor, bad.delayacct_blkio_ticks), (None, None));
        let neg = stat(numbered_stat(52, &[(39, "-1")]).as_bytes()).unwrap();
        assert_eq!(neg.processor, None);
        // Unused fields may hold anything.
        let junk = stat(numbered_stat(52, &[(8, "x"), (9, "y"), (25, "z")]).as_bytes());
        assert!(junk.is_some());
    }

    #[test]
    fn stat_rejects_each_unreadable_mandatory_field() {
        for field in [4, 5, 6, 7, 10, 12, 14, 15, 18, 19, 20, 22, 23, 24] {
            for bad in ["x", "1.5"] {
                let text = numbered_stat(52, &[(field, bad)]);
                assert!(stat(text.as_bytes()).is_none(), "field {field} {bad:?}");
            }
            assert!(
                stat(numbered_stat(field - 1, &[]).as_bytes()).is_none(),
                "{field}"
            );
        }
        for (field, over) in [
            (4, "4294967296"),
            (5, "2147483648"),
            (6, "-2147483649"),
            (7, "2147483648"),
        ] {
            assert!(
                stat(numbered_stat(52, &[(field, over)]).as_bytes()).is_none(),
                "{field}"
            );
        }
        assert!(
            stat(numbered_stat(52, &[(4, "4294967295"), (5, "2147483647")]).as_bytes()).is_some()
        );
    }

    #[test]
    fn stat_rejects_unframed_or_non_utf8_input() {
        let tail = numbered_stat(52, &[]);
        let tail = tail.split_once(") ").unwrap().1;
        for buf in [
            b"".to_vec(),
            b"(".to_vec(),
            b")".to_vec(),
            b")(".to_vec(),
            b"42 name) R 1".to_vec(),
            b"42 (name R 1".to_vec(),
            format!("x (name) {tail}").into_bytes(),
            format!("-1 (name) {tail}").into_bytes(),
            format!(" (name) {tail}").into_bytes(),
            format!("4294967296 (name) {tail}").into_bytes(),
            b"42 (name)".to_vec(),
            b"42 (name) ".to_vec(),
            [b"42\xff (name) ".as_slice(), tail.as_bytes()].concat(),
            [b"42 (name) ".as_slice(), b"\xff ", tail.as_bytes()].concat(),
        ] {
            assert!(stat(&buf).is_none(), "{:?}", String::from_utf8_lossy(&buf));
        }
    }

    #[test]
    fn stat_keeps_raw_comm_bytes_and_tolerates_whitespace_around_pid() {
        let tail = numbered_stat(52, &[]);
        let tail = tail.split_once(") ").unwrap().1;
        let buf = [b" 42 (".as_slice(), b"\xff\xfe (", b") ", tail.as_bytes()].concat();
        let s = stat(&buf).unwrap();
        assert_eq!((s.pid, s.comm.as_slice()), (42, b"\xff\xfe (".as_slice()));
        let big = [
            b"1 (".as_slice(),
            &vec![b'a'; 1 << 16],
            b") ",
            tail.as_bytes(),
        ]
        .concat();
        assert_eq!(stat(&big).unwrap().comm.len(), 1 << 16);
    }

    #[test]
    fn state_letters_have_names() {
        for (state, name) in [
            (b'R', "running"),
            (b'S', "sleeping"),
            (b'D', "disk_sleep"),
            (b'Z', "zombie"),
            (b'T', "stopped"),
            (b't', "tracing_stop"),
            (b'X', "dead"),
            (b'x', "dead"),
            (b'I', "idle"),
            (b'P', "parked"),
            (b'W', "waking"),
            (b'K', "wakekill"),
            (b'r', "unknown"),
            (b'?', "unknown"),
            (0, "unknown"),
        ] {
            assert_eq!(state_name(state), name, "{}", state as char);
        }
    }

    #[test]
    fn status_maps_every_counter() {
        let st = status(
            "Name:\tx\nUid:\t10\t11\t12\t13\nThreads:\t2\nVmRSS:\t3 kB\nRssAnon:\t4 kB\nRssFile:\t5 kB\nRssShmem:\t6 kB\nVmSwap:\t7 kB\nvoluntary_ctxt_switches:\t8\nnonvoluntary_ctxt_switches:\t9\nNSpid:\t100\t200\t300\n",
        );
        assert_eq!(
            st,
            PidStatus {
                real_uid: Some(10),
                effective_uid: Some(11),
                threads: Some(2),
                vm_rss: Some(3 << 10),
                rss_anon: Some(4 << 10),
                rss_file: Some(5 << 10),
                rss_shmem: Some(6 << 10),
                vm_swap: Some(7 << 10),
                voluntary_ctxt_switches: Some(8),
                nonvoluntary_ctxt_switches: Some(9),
                ns_pid: Some(300),
            }
        );
        assert_eq!(status(""), PidStatus::default());
    }

    #[test]
    fn status_leaves_unreadable_fields_unset_independently() {
        for (text, real, effective) in [
            ("Uid:\t5\n", Some(5), None),
            ("Uid:\t5 6\n", Some(5), Some(6)),
            ("Uid:\tx 6\n", None, Some(6)),
            ("Uid:\t5 x\n", Some(5), None),
            ("Uid:\t-1 6\n", None, Some(6)),
            ("Uid:\t\n", None, None),
            ("Uid:\n", None, None),
            ("Uid 5 6\n", None, None),
            ("uid:\t5 6\n", None, None),
        ] {
            let st = status(text);
            assert_eq!(
                (st.real_uid, st.effective_uid),
                (real, effective),
                "{text:?}"
            );
        }
        for (text, ns) in [
            ("NSpid:\t7\n", Some(7)),
            ("NSpid:\tx\n", None),
            ("NSpid:\t\n", None),
            ("NSpid:\t1 x\n", None),
        ] {
            assert_eq!(status(text).ns_pid, ns, "{text:?}");
        }
        let huge = format!("VmRSS:\t{} kB\nThreads:\tx\nVmSwap:\tx\n", u64::MAX);
        let st = status(&huge);
        assert_eq!((st.vm_rss, st.threads, st.vm_swap), (None, None, None));
        // The last occurrence of a key wins.
        assert_eq!(status("Threads:\t1\nThreads:\t2\n").threads, Some(2));
    }

    #[test]
    fn io_needs_six_counters_and_defaults_the_seventh() {
        let full = "rchar: 1\nwchar: 2\nsyscr: 3\nsyscw: 4\nread_bytes: 5\nwrite_bytes: 6\ncancelled_write_bytes: 7\n";
        let want = PidIo {
            rchar: 1,
            wchar: 2,
            syscr: 3,
            syscw: 4,
            read_bytes: 5,
            write_bytes: 6,
            cancelled_write_bytes: 7,
        };
        assert_eq!(io(full), Some(want));
        let without_cancelled = full.replace("cancelled_write_bytes: 7\n", "");
        assert_eq!(
            io(&without_cancelled),
            Some(PidIo {
                cancelled_write_bytes: 0,
                ..want
            })
        );
        for key in [
            "rchar",
            "wchar",
            "syscr",
            "syscw",
            "read_bytes",
            "write_bytes",
        ] {
            let missing: String = full
                .lines()
                .filter(|l| !l.starts_with(&format!("{key}:")))
                .map(|l| format!("{l}\n"))
                .collect();
            assert_eq!(io(&missing), None, "{key}");
            let garbled = full.replace(&format!("{key}: "), &format!("{key}: x"));
            assert_eq!(io(&garbled), None, "{key}");
        }
        assert_eq!(io(""), None);
    }

    #[test]
    fn cmdline_joins_arguments_with_spaces() {
        for (raw, want) in [
            (&b""[..], ""),
            (b"\0", ""),
            (b"\0\0", " "),
            (b"sh", "sh"),
            (b"sh\0", "sh"),
            (b"sh\0-c\0echo hi\0", "sh -c echo hi"),
            (b"a\0\0b", "a  b"),
            (b"a\0b\0\0", "a b "),
            (b"\xff\xfe\0ok", "\u{fffd}\u{fffd} ok"),
            ("é\0ü".as_bytes(), "é ü"),
        ] {
            assert_eq!(cmdline(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn cgroup_v2_path_ignores_v1_hierarchies() {
        for (text, want) in [
            ("0::/user.slice/app.scope\n", Some("/user.slice/app.scope")),
            ("0::/\n", Some("/")),
            ("0::\n", Some("")),
            ("0::/x  \n", Some("/x")),
            ("0::/a b\n", Some("/a b")),
            ("12:cpu,cpuacct:/old\n0::/new\n", Some("/new")),
            ("0::/first\n0::/second\n", Some("/first")),
            ("1:name=systemd:/old\n", None),
            ("10::/not-v2\n", None),
            ("0:cpu:/x\n", None),
            ("  0::/x\n", None),
            ("", None),
        ] {
            assert_eq!(cgroup_v2_path(text), want, "{text:?}");
        }
    }

    #[test]
    fn smaps_rollup_maps_keys_and_sums_pairs() {
        let r = smaps_rollup(
            "Rss: 1 kB\nPss: 2 kB\nPss_Anon: 3 kB\nPss_File: 4 kB\nShared_Clean: 5 kB\nShared_Dirty: 6 kB\nPrivate_Clean: 7 kB\nPrivate_Dirty: 8 kB\nSwap: 9 kB\nSwapPss: 10 kB\nReferenced: 11 kB\n",
        );
        assert_eq!(
            r,
            SmapsRollup {
                rss: Some(1 << 10),
                pss: Some(2 << 10),
                pss_anon: Some(3 << 10),
                pss_file: Some(4 << 10),
                shared: Some(11 << 10),
                private: Some(15 << 10),
                swap: Some(9 << 10),
                swap_pss: Some(10 << 10),
            }
        );
        assert_eq!(smaps_rollup(""), SmapsRollup::default());
    }

    #[test]
    fn smaps_rollup_sums_need_both_halves() {
        for (text, shared, private) in [
            ("Shared_Clean: 1 kB\n", None, None),
            ("Shared_Dirty: 1 kB\n", None, None),
            ("Private_Clean: 1 kB\n", None, None),
            ("Private_Dirty: 1 kB\n", None, None),
            ("Shared_Clean: 1 kB\nPrivate_Dirty: 2 kB\n", None, None),
            ("Shared_Clean: 1 kB\nShared_Dirty: x kB\n", None, None),
            (
                "Shared_Clean: 1\nShared_Dirty: 2\nPrivate_Clean: 4\n",
                Some(3),
                None,
            ),
        ] {
            let r = smaps_rollup(text);
            assert_eq!((r.shared, r.private), (shared, private), "{text:?}");
        }
    }

    #[test]
    fn fd_targets_are_classified_by_link_text() {
        for (link, want) in [
            ("socket:[4242]", FdTarget::Socket(4242)),
            ("pipe:[7]", FdTarget::Pipe(7)),
            ("socket:[0]", FdTarget::Socket(0)),
            (
                "anon_inode:[eventfd]",
                FdTarget::AnonInode("[eventfd]".into()),
            ),
            ("anon_inode:inotify", FdTarget::AnonInode("inotify".into())),
            ("anon_inode:", FdTarget::AnonInode(String::new())),
            ("/dev/null", FdTarget::Path("/dev/null".into())),
            (
                "/tmp/x (deleted)",
                FdTarget::Path("/tmp/x (deleted)".into()),
            ),
            ("", FdTarget::Path(String::new())),
            ("socket:[abc]", FdTarget::Path("socket:[abc]".into())),
            ("socket:[1", FdTarget::Path("socket:[1".into())),
            ("socket:[]", FdTarget::Path("socket:[]".into())),
            ("socket:[-1]", FdTarget::Path("socket:[-1]".into())),
            (
                "socket:[18446744073709551616]",
                FdTarget::Path("socket:[18446744073709551616]".into()),
            ),
            ("pipe:[x]", FdTarget::Path("pipe:[x]".into())),
            ("pipe:7]", FdTarget::Path("pipe:7]".into())),
            ("xsocket:[1]", FdTarget::Path("xsocket:[1]".into())),
            ("socket:[1]x", FdTarget::Path("socket:[1]x".into())),
        ] {
            assert_eq!(fd_target(link), want, "{link:?}");
        }
    }
}
