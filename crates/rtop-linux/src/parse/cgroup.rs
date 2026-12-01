// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! cgroup v2 interface files.

/// A limit file such as `memory.max`: `max` means unlimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Unlimited,
    Bytes(u64),
}

pub fn limit(text: &str) -> Option<Limit> {
    match text.trim() {
        "max" => Some(Limit::Unlimited),
        v => v.parse().ok().map(Limit::Bytes),
    }
}

/// `cpu.max`: `"<quota|max> <period>"` → CPUs worth of quota.
pub fn cpu_max(text: &str) -> Option<Option<f64>> {
    let mut f = text.split_whitespace();
    let quota = f.next()?;
    // The kernel writes whole microseconds.
    let period: u64 = f.next().unwrap_or("100000").parse().ok()?;
    if quota == "max" {
        return Some(None);
    }
    let q: u64 = quota.parse().ok()?;
    (period > 0).then(|| Some(q as f64 / period as f64))
}

/// One device line of `io.stat`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IoStat {
    pub major: u32,
    pub minor: u32,
    pub rbytes: u64,
    pub wbytes: u64,
    pub rios: u64,
    pub wios: u64,
}

pub fn io_stat(text: &str) -> Vec<IoStat> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let (maj, min) = f.next()?.split_once(':')?;
            let mut s = IoStat {
                major: maj.parse().ok()?,
                minor: min.parse().ok()?,
                ..Default::default()
            };
            for kv in f {
                let Some((k, v)) = kv.split_once('=') else {
                    continue;
                };
                let Ok(v) = v.parse() else { continue };
                match k {
                    "rbytes" => s.rbytes = v,
                    "wbytes" => s.wbytes = v,
                    "rios" => s.rios = v,
                    "wios" => s.wios = v,
                    _ => {}
                }
            }
            Some(s)
        })
        .collect()
}

/// Recognises container runtimes in a cgroup path and returns
/// `(runtime, container id)`.
pub fn container_from_path(path: &str) -> Option<(&'static str, String)> {
    let leaf = path.rsplit('/').next()?;
    let hex64 = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    for (prefix, runtime) in [
        ("docker-", "docker"),
        ("libpod-", "podman"),
        ("cri-containerd-", "containerd"),
        ("crio-", "cri-o"),
    ] {
        if let Some(rest) = leaf.strip_prefix(prefix) {
            let id = rest.strip_suffix(".scope").unwrap_or(rest);
            if hex64(id) {
                return Some((runtime, id.to_owned()));
            }
        }
    }
    // cgroupfs driver: /docker/<id>
    let mut parts = path.rsplit('/');
    let id = parts.next()?;
    if parts.next() == Some("docker") && hex64(id) {
        return Some(("docker", id.to_owned()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cpu_quota_is_whole_microseconds() {
        assert_eq!(cpu_max("50000 100000\n"), Some(Some(0.5)));
        for bad in ["50000 nan", "-5 100000", "1.5 100000", "50000 0"] {
            assert_eq!(cpu_max(bad), None, "{bad}");
        }
    }

    #[test]
    fn limits_and_quota() {
        assert_eq!(limit("max\n"), Some(Limit::Unlimited));
        assert_eq!(limit("1024"), Some(Limit::Bytes(1024)));
        assert_eq!(limit("junk"), None);
        assert_eq!(cpu_max("max 100000"), Some(None));
        assert_eq!(cpu_max("50000 100000"), Some(Some(0.5)));
        assert_eq!(cpu_max("1 0"), None);
    }

    #[test]
    fn io_stat_lines() {
        let s = io_stat("8:0 rbytes=4096 wbytes=8192 rios=1 wios=2 dbytes=0 dios=0\n");
        assert_eq!((s[0].major, s[0].rbytes, s[0].wios), (8, 4096, 2));
    }

    #[test]
    fn container_ids() {
        let id = "a".repeat(64);
        assert_eq!(
            container_from_path(&format!("/system.slice/docker-{id}.scope")),
            Some(("docker", id.clone()))
        );
        assert_eq!(
            container_from_path(&format!("/docker/{id}")),
            Some(("docker", id.clone()))
        );
        assert_eq!(
            container_from_path(&format!("/machine.slice/libpod-{id}.scope")),
            Some(("podman", id))
        );
        assert_eq!(container_from_path("/user.slice/docker-short.scope"), None);
    }

    #[test]
    fn limit_accepts_only_max_or_a_u64() {
        for (text, want) in [
            ("max", Some(Limit::Unlimited)),
            (" max \n", Some(Limit::Unlimited)),
            ("0\n", Some(Limit::Bytes(0))),
            ("18446744073709551615", Some(Limit::Bytes(u64::MAX))),
            ("18446744073709551616", None),
            ("-1", None),
            ("", None),
            ("   \n", None),
            ("MAX", None),
            ("max 5", None),
            ("1.5", None),
        ] {
            assert_eq!(limit(text), want, "{text:?}");
        }
    }

    #[test]
    fn cpu_max_is_quota_over_period() {
        for (text, want) in [
            ("200000 100000\n", Some(Some(2.0))),
            ("50000 200000", Some(Some(0.25))),
            // A missing period defaults to the kernel's 100 ms.
            ("50000", Some(Some(0.5))),
            ("0 100000", Some(Some(0.0))),
            ("max", Some(None)),
            ("max 100000", Some(None)),
            ("max 0", Some(None)),
            ("", None),
            ("  \n", None),
            ("abc 100000", None),
            ("50000 abc", None),
            ("max abc", None),
            ("50000 0", None),
            ("50000 -100000", None),
        ] {
            assert_eq!(cpu_max(text), want, "{text:?}");
        }
    }

    #[test]
    fn io_stat_reads_every_device_line_and_ignores_noise() {
        let t = "8:0 rbytes=11 wbytes=22 rios=33 wios=44 dbytes=55 dios=66\n\
                 \n\
                 259:1 wios=9 rbytes=7\n\
                 nodevice rbytes=1\n\
                 x:0 rbytes=1\n\
                 8:y rbytes=1\n\
                 8:2 rbytes=bad wbytes=5 stray rios=-1\n\
                 99999999999:0 rbytes=1\n\
                 12:3\n";
        let want = |major, minor, rbytes, wbytes, rios, wios| IoStat {
            major,
            minor,
            rbytes,
            wbytes,
            rios,
            wios,
        };
        assert_eq!(
            io_stat(t),
            [
                want(8, 0, 11, 22, 33, 44),
                want(259, 1, 7, 0, 0, 9),
                want(8, 2, 0, 5, 0, 0),
                want(12, 3, 0, 0, 0, 0),
            ]
        );
        assert!(io_stat("").is_empty());
    }

    const ID: &str = "0123456789abcdefABCDEF0123456789abcdef0123456789abcdefABCDEF0123";

    #[test]
    fn container_runtimes_are_recognised_by_unit_prefix() {
        assert_eq!(ID.len(), 64);
        for (prefix, runtime) in [
            ("docker-", "docker"),
            ("libpod-", "podman"),
            ("cri-containerd-", "containerd"),
            ("crio-", "cri-o"),
        ] {
            for suffix in [".scope", ""] {
                let path = format!("/kubepods.slice/{prefix}{ID}{suffix}");
                assert_eq!(
                    container_from_path(&path),
                    Some((runtime, ID.to_owned())),
                    "{path}"
                );
            }
        }
        // The unit is the last component only.
        assert_eq!(
            container_from_path(&format!("docker-{ID}.scope"))
                .unwrap()
                .0,
            "docker"
        );
    }

    #[test]
    fn container_ids_must_be_exactly_64_hex_digits() {
        let short = &ID[..63];
        let long = format!("{ID}0");
        let non_hex = format!("{}g", &ID[..63]);
        for id in [short, long.as_str(), non_hex.as_str(), ""] {
            for path in [
                format!("/x.slice/docker-{id}.scope"),
                format!("/x.slice/docker-{id}"),
                format!("/docker/{id}"),
            ] {
                assert_eq!(container_from_path(&path), None, "{path}");
            }
        }
        for path in [
            format!("/x.slice/docker-{ID}.service"),
            format!("/x.slice/mydocker-{ID}.scope"),
            format!("/x.slice/{ID}.scope"),
            format!("/containers/{ID}"),
            format!("/{ID}"),
            ID.to_owned(),
            String::new(),
            "/".to_owned(),
        ] {
            assert_eq!(container_from_path(&path), None, "{path}");
        }
    }

    #[test]
    fn cgroupfs_driver_layout_is_docker_only() {
        assert_eq!(
            container_from_path(&format!("/docker/{ID}")),
            Some(("docker", ID.to_owned()))
        );
        assert_eq!(
            container_from_path(&format!("docker/{ID}")),
            Some(("docker", ID.to_owned()))
        );
        // A prefixed unit with an invalid id falls through to the
        // cgroupfs layout, which also needs a valid id.
        assert_eq!(container_from_path(&format!("/docker/docker-{ID}x")), None);
        assert_eq!(
            container_from_path(&format!("/docker/docker-{ID}")),
            Some(("docker", ID.to_owned()))
        );
    }
}
