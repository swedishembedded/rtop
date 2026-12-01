// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! `/proc/net/dev`, `/proc/net/{tcp,udp,raw}{,6}`, `/proc/net/unix` and
//! `/proc/net/snmp`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetDev {
    pub name: String,
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub rx_errors: u64,
    pub rx_dropped: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
    pub tx_errors: u64,
    pub tx_dropped: u64,
}

pub fn net_dev(text: &str) -> Vec<NetDev> {
    text.lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let f: Vec<u64> = rest
                .split_whitespace()
                .map_while(|v| v.parse().ok())
                .collect();
            if f.len() < 16 {
                return None;
            }
            Some(NetDev {
                name: name.trim().to_owned(),
                rx_bytes: f[0],
                rx_packets: f[1],
                rx_errors: f[2],
                rx_dropped: f[3],
                tx_bytes: f[8],
                tx_packets: f[9],
                tx_errors: f[10],
                tx_dropped: f[11],
            })
        })
        .collect()
}

/// TCP states as numbered by the kernel (`include/net/tcp_states.h`).
pub fn tcp_state_name(state: u8) -> &'static str {
    match state {
        1 => "established",
        2 => "syn_sent",
        3 => "syn_recv",
        4 => "fin_wait1",
        5 => "fin_wait2",
        6 => "time_wait",
        7 => "close",
        8 => "close_wait",
        9 => "last_ack",
        10 => "listen",
        11 => "closing",
        12 => "new_syn_recv",
        _ => "unknown",
    }
}

/// One row of a `/proc/net/{tcp,udp,raw}{,6}` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InetRow {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub state: u8,
    pub tx_queue: u64,
    pub rx_queue: u64,
    pub uid: u32,
    pub inode: u64,
}

fn hex_addr(s: &str) -> Option<SocketAddr> {
    let (a, p) = s.split_once(':')?;
    // from_str_radix would also take a sign.
    if !(a.bytes().chain(p.bytes())).all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let port = u16::from_str_radix(p, 16).ok()?;
    // The kernel prints each 32-bit word in host byte order.
    let ip = match a.len() {
        8 => IpAddr::V4(Ipv4Addr::from(
            u32::from_str_radix(a, 16).ok()?.to_ne_bytes(),
        )),
        32 => {
            let mut bytes = [0u8; 16];
            for (i, chunk) in bytes.chunks_mut(4).enumerate() {
                let w = u32::from_str_radix(a.get(i * 8..i * 8 + 8)?, 16).ok()?;
                chunk.copy_from_slice(&w.to_ne_bytes());
            }
            IpAddr::V6(Ipv6Addr::from(bytes))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

pub fn inet_table(text: &str) -> Vec<InetRow> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 {
                return None;
            }
            let (tx, rx) = f[4].split_once(':')?;
            Some(InetRow {
                local: hex_addr(f[1])?,
                remote: hex_addr(f[2])?,
                state: u8::from_str_radix(f[3], 16).ok()?,
                tx_queue: u64::from_str_radix(tx, 16).ok()?,
                rx_queue: u64::from_str_radix(rx, 16).ok()?,
                uid: f[7].parse().ok()?,
                inode: f[9].parse().ok()?,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnixRow {
    pub inode: u64,
    /// SOCK_STREAM=1, SOCK_DGRAM=2, SOCK_SEQPACKET=5.
    pub sock_type: u16,
    /// SS_UNCONNECTED=1, SS_CONNECTING=2, SS_CONNECTED=3, SS_DISCONNECTING=4.
    pub state: u8,
    pub listening: bool,
    /// Filesystem path, `@name` for abstract sockets, empty when unnamed.
    pub path: String,
}

pub fn unix_table(text: &str) -> Vec<UnixRow> {
    const SO_ACCEPTCON: u32 = 1 << 16;
    text.lines()
        .skip(1)
        .filter_map(|line| {
            // Seven padded fields, then the path, which may hold spaces.
            let mut rest = line.trim_start();
            let mut f = [""; 7];
            for field in &mut f {
                let (word, tail) = rest.split_once(' ').unwrap_or((rest, ""));
                (*field, rest) = (word, tail.trim_start());
            }
            let flags = u32::from_str_radix(f[3], 16).ok()?;
            Some(UnixRow {
                sock_type: u16::from_str_radix(f[4], 16).ok()?,
                state: u8::from_str_radix(f[5], 16).ok()?,
                inode: f[6].parse().ok()?,
                listening: flags & SO_ACCEPTCON != 0,
                path: rest.trim().to_owned(),
            })
        })
        .collect()
}

pub fn unix_type_name(t: u16) -> &'static str {
    match t {
        1 => "stream",
        2 => "dgram",
        5 => "seqpacket",
        _ => "unknown",
    }
}

/// `/proc/net/snmp` / `netstat`: header/value line pairs per protocol.
/// Returns `(protocol, field, value)`; mismatched pairs are skipped.
pub fn snmp(text: &str) -> Vec<(String, String, i64)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for pair in lines.chunks(2) {
        let [h, v] = pair else { continue };
        let (Some((hp, hf)), Some((vp, vf))) = (h.split_once(':'), v.split_once(':')) else {
            continue;
        };
        if hp != vp {
            continue;
        }
        let names: Vec<&str> = hf.split_whitespace().collect();
        let vals: Vec<&str> = vf.split_whitespace().collect();
        if names.len() != vals.len() {
            continue;
        }
        for (n, v) in names.iter().zip(vals) {
            if let Ok(v) = v.parse() {
                out.push((hp.to_owned(), (*n).to_owned(), v));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_hex_field_is_not_an_address() {
        let t = "sl local rem st\n0: +0000001:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 1 1\n";
        assert!(inet_table(t).is_empty());
    }

    #[test]
    fn unix_rows_with_padded_inodes_and_paths_with_spaces_parse() {
        // The kernel prints the inode as %5lu: a short one is padded.
        let t = "Num RefCount Protocol Flags Type St Inode Path\n\
                 0000000000000000: 00000002 00000000 00010000 0001 01  1234 /run/x.sock\n\
                 0000000000000000: 00000002 00000000 00000000 0001 03 56789 /tmp/a b.sock\n\
                 0000000000000000: 00000002 00000000 00000000 0002 01   777\n";
        let rows = unix_table(t);
        let got: Vec<(u64, &str, bool)> = rows
            .iter()
            .map(|r| (r.inode, r.path.as_str(), r.listening))
            .collect();
        assert_eq!(
            got,
            [
                (1234, "/run/x.sock", true),
                (56789, "/tmp/a b.sock", false),
                (777, "", false)
            ]
        );
    }
    use proptest::prelude::*;

    #[test]
    fn net_dev_parses_names_with_unusual_characters() {
        let t = "Inter-|   Receive\n face |bytes\n    lo: 100 2 0 0 0 0 0 0 100 2 0 0 0 0 0 0\nwlp0s20f3: 5000 10 1 2 0 0 0 0 7000 9 3 4 0 0 0 0\n";
        let d = net_dev(t);
        assert_eq!(d.len(), 2);
        assert_eq!(
            (
                d[1].name.as_str(),
                d[1].rx_bytes,
                d[1].tx_bytes,
                d[1].tx_dropped
            ),
            ("wlp0s20f3", 5000, 7000, 4)
        );
    }

    #[test]
    fn inet_tables_decode_v4_and_v6() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 4242 1 0\n";
        let r = &inet_table(v4)[0];
        assert_eq!(r.local, "127.0.0.1:5432".parse().unwrap());
        assert_eq!((r.state, r.uid, r.inode), (10, 999, 4242));
        let v6 = "hdr\n   0: 00000000000000000000000001000000:0016 00000000000000000000000000000000:0000 0A 00000000:00000001 00:00000000 00000000     0        0 77 1 0\n";
        let r6 = &inet_table(v6)[0];
        assert_eq!(r6.local, "[::1]:22".parse().unwrap());
        assert_eq!(r6.rx_queue, 1);
    }

    #[test]
    fn unix_table_paths_and_listening() {
        let t = "Num       RefCount Protocol Flags    Type St Inode Path\n0000000000000000: 00000002 00000000 00010000 0001 01 1234 /run/docker.sock\n0000000000000000: 00000003 00000000 00000000 0001 03 1235\n0000000000000000: 00000002 00000000 00000000 0002 01 99 @/tmp/.X11 with space\n";
        let u = unix_table(t);
        assert!(u[0].listening && u[0].path == "/run/docker.sock");
        assert_eq!((u[1].state, u[1].path.as_str()), (3, ""));
        assert_eq!(u[2].path, "@/tmp/.X11 with space");
    }

    #[test]
    fn snmp_pairs() {
        let t = "Tcp: RtoMin ActiveOpens RetransSegs\nTcp: 200 10 7\nUdp: InDatagrams\nUdp: 5 6\n";
        let s = snmp(t);
        assert_eq!(
            s,
            vec![
                ("Tcp".into(), "RtoMin".into(), 200),
                ("Tcp".into(), "ActiveOpens".into(), 10),
                ("Tcp".into(), "RetransSegs".into(), 7)
            ]
        );
    }

    proptest! {
        #[test]
        fn never_panic(s in "\\PC*") {
            let _ = net_dev(&s);
            let _ = inet_table(&s);
            let _ = unix_table(&s);
            let _ = snmp(&s);
        }
    }

    fn counters(n: usize) -> String {
        (1..=n).map(|i| i.to_string()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn net_dev_maps_receive_and_transmit_columns() {
        let d = &net_dev(&format!("eth0: {}\n", counters(16)))[0];
        assert_eq!(
            [
                d.rx_bytes,
                d.rx_packets,
                d.rx_errors,
                d.rx_dropped,
                d.tx_bytes,
                d.tx_packets,
                d.tx_errors,
                d.tx_dropped
            ],
            [1, 2, 3, 4, 9, 10, 11, 12]
        );
        assert_eq!(d.name, "eth0");
    }

    #[test]
    fn net_dev_tolerates_padding_extra_columns_and_bad_lines() {
        // Long names run into the first counter; no separating space.
        let run_together = &net_dev(&format!("veth0123456789:{}\n", counters(16)))[0];
        assert_eq!(
            (run_together.name.as_str(), run_together.rx_bytes),
            ("veth0123456789", 1)
        );
        let extra = net_dev(&format!("  lo: {} 99\n", counters(17)));
        assert_eq!((extra[0].name.as_str(), extra[0].tx_dropped), ("lo", 12));
        let t = format!(
            "hdr: not numbers\neth0: {}\nno colon {}\neth1: {} x 16\neth2: {}\n: {}\n",
            counters(15),
            counters(16),
            counters(15),
            counters(16),
            counters(16)
        );
        let names: Vec<_> = net_dev(&t).into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["eth2", ""]);
        assert!(net_dev("").is_empty());
        // A counter beyond u64 ends the numeric run, leaving too few columns.
        assert!(net_dev(&format!("eth0: {} 18446744073709551616", counters(15))).is_empty());
    }

    #[test]
    fn tcp_states_follow_the_kernel_numbering() {
        let names = [
            "unknown",
            "established",
            "syn_sent",
            "syn_recv",
            "fin_wait1",
            "fin_wait2",
            "time_wait",
            "close",
            "close_wait",
            "last_ack",
            "listen",
            "closing",
            "new_syn_recv",
            "unknown",
        ];
        for (state, name) in names.iter().enumerate() {
            assert_eq!(tcp_state_name(state as u8), *name, "{state}");
        }
        assert_eq!(tcp_state_name(255), "unknown");
    }

    const INET_HEADER: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    fn inet_row(
        local: &str,
        remote: &str,
        st: &str,
        queues: &str,
        uid: &str,
        inode: &str,
    ) -> String {
        format!("   0: {local} {remote} {st} {queues} 00:00000000 00000000 {uid} 0 {inode} 1 0\n")
    }

    #[test]
    fn inet_rows_map_every_field() {
        let t = format!(
            "{INET_HEADER}{}",
            inet_row(
                "0100007F:1538",
                "0200A8C0:01BB",
                "01",
                "0000001F:000000A0",
                "1000",
                "424242"
            )
        );
        let r = &inet_table(&t)[0];
        assert_eq!(r.local, "127.0.0.1:5432".parse().unwrap());
        assert_eq!(r.remote, "192.168.0.2:443".parse().unwrap());
        assert_eq!((r.state, r.tx_queue, r.rx_queue), (1, 0x1f, 0xa0));
        assert_eq!((r.uid, r.inode), (1000, 424_242));
    }

    #[test]
    fn inet_v6_words_are_decoded_independently() {
        let local = "B80D0120000000000000000001000000";
        let remote = "00000000000000000000000000000000";
        let t = format!(
            "{INET_HEADER}{}",
            inet_row(
                &format!("{local}:01BB"),
                &format!("{remote}:0000"),
                "0A",
                "0:0",
                "0",
                "1"
            )
        );
        // Only little-endian hosts print words this way.
        let r = &inet_table(&t)[0];
        assert_eq!(r.local, "[2001:db8::1]:443".parse().unwrap());
        assert!(r.remote.ip().is_unspecified());
    }

    #[test]
    fn inet_table_skips_the_header_and_bad_rows() {
        let ok = inet_row("0100007F:0050", "00000000:0000", "0A", "0:0", "0", "5");
        let bad_rows = [
            // too few columns
            "   0: 0100007F:0050 00000000:0000 0A 0:0 00:0 0 0 0\n".to_owned(),
            inet_row("0100007F", "00000000:0000", "0A", "0:0", "0", "5"),
            inet_row("0100007F:0050", "00000000", "0A", "0:0", "0", "5"),
            inet_row("0100007:0050", "00000000:0000", "0A", "0:0", "0", "5"),
            inet_row("0100007F00:0050", "00000000:0000", "0A", "0:0", "0", "5"),
            inet_row("0100007G:0050", "00000000:0000", "0A", "0:0", "0", "5"),
            inet_row("0100007F:10000", "00000000:0000", "0A", "0:0", "0", "5"),
            inet_row("0100007F:zz", "00000000:0000", "0A", "0:0", "0", "5"),
            inet_row(
                &format!("{}:0050", "0".repeat(31)),
                "00000000:0000",
                "0A",
                "0:0",
                "0",
                "5",
            ),
            inet_row(
                &format!("{}G:0050", "0".repeat(31)),
                "00000000:0000",
                "0A",
                "0:0",
                "0",
                "5",
            ),
            inet_row("0100007F:0050", "00000000:0000", "100", "0:0", "0", "5"),
            inet_row("0100007F:0050", "00000000:0000", "xx", "0:0", "0", "5"),
            inet_row("0100007F:0050", "00000000:0000", "0A", "00", "0", "5"),
            inet_row("0100007F:0050", "00000000:0000", "0A", "x:0", "0", "5"),
            inet_row("0100007F:0050", "00000000:0000", "0A", "0:x", "0", "5"),
            inet_row("0100007F:0050", "00000000:0000", "0A", "0:0", "-1", "5"),
            inet_row(
                "0100007F:0050",
                "00000000:0000",
                "0A",
                "0:0",
                "4294967296",
                "5",
            ),
            inet_row("0100007F:0050", "00000000:0000", "0A", "0:0", "0", "x"),
            // 33 bytes of non-ASCII: a word boundary falls inside a character.
            inet_row(
                &format!("0{}0:0050", "é".repeat(15)),
                "00000000:0000",
                "0A",
                "0:0",
                "0",
                "5",
            ),
        ];
        for bad in &bad_rows {
            let t = format!("{INET_HEADER}{bad}{ok}");
            assert_eq!(inet_table(&t).len(), 1, "{bad:?}");
        }
        // Ten columns end at the inode; trailing columns are optional.
        let minimal = "   0: 0100007F:0050 00000000:0000 0A 0:0 00:0 0 0 0 5\n";
        assert_eq!(inet_table(&format!("{INET_HEADER}{minimal}"))[0].inode, 5);
        // The first line is always a header, even when it looks like a row.
        assert!(inet_table(&ok).is_empty());
        assert!(inet_table("").is_empty());
        assert_eq!(inet_table(&format!("{INET_HEADER}\n\n{ok}")).len(), 1);
    }

    const UNIX_HEADER: &str = "Num       RefCount Protocol Flags    Type St Inode Path\n";

    #[test]
    fn unix_rows_map_every_field() {
        let t = format!(
            "{UNIX_HEADER}0000000000000000: 00000002 00000000 00010000 0005 03 77777 /run/x.sock\n"
        );
        assert_eq!(
            unix_table(&t),
            [UnixRow {
                inode: 77_777,
                sock_type: 5,
                state: 3,
                listening: true,
                path: "/run/x.sock".into()
            }]
        );
    }

    #[test]
    fn unix_listening_is_the_accept_connection_flag() {
        for (flags, listening) in [
            ("00010000", true),
            ("00010001", true),
            ("FFFFFFFF", true),
            ("00000000", false),
            ("00000001", false),
            ("00008000", false),
            ("0000FFFF", false),
            ("00020000", false),
            ("FFFEFFFF", false),
        ] {
            let t = format!("{UNIX_HEADER}0: 00000002 00000000 {flags} 0001 01 12345\n");
            assert_eq!(unix_table(&t)[0].listening, listening, "{flags}");
        }
    }

    #[test]
    fn unix_paths_keep_inner_spaces_and_drop_padding() {
        for (tail, path) in [
            ("", ""),
            (" ", ""),
            ("   ", ""),
            (" /a b/c d", "/a b/c d"),
            (" /tmp/x  ", "/tmp/x"),
            ("  /tmp/x", "/tmp/x"),
            (" @abstract", "@abstract"),
        ] {
            let t = format!("{UNIX_HEADER}0: 00000002 00000000 00000000 0001 01 12345{tail}\n");
            let u = unix_table(&t);
            assert_eq!(u.len(), 1, "{tail:?}");
            assert_eq!(u[0].path, path, "{tail:?}");
        }
    }

    #[test]
    fn unix_table_skips_the_header_and_bad_rows() {
        let ok = "0: 00000002 00000000 00000000 0001 01 12345 /x\n";
        for bad in [
            "0: 00000002 00000000 00000000 0001 01\n",
            "0: 00000002 00000000 zz 0001 01 12345\n",
            "0: 00000002 00000000 100000000 0001 01 12345\n",
            "0: 00000002 00000000 00000000 zz 01 12345\n",
            "0: 00000002 00000000 00000000 10000 01 12345\n",
            "0: 00000002 00000000 00000000 0001 zz 12345\n",
            "0: 00000002 00000000 00000000 0001 100 12345\n",
            "0: 00000002 00000000 00000000 0001 01 x\n",
            "0: 00000002 00000000 00000000 0001 01 -1\n",
            "\n",
        ] {
            let t = format!("{UNIX_HEADER}{bad}{ok}");
            assert_eq!(unix_table(&t).len(), 1, "{bad:?}");
        }
        assert!(unix_table(ok).is_empty());
        assert!(unix_table("").is_empty());
    }

    #[test]
    fn unix_types_are_named() {
        for (t, name) in [
            (1, "stream"),
            (2, "dgram"),
            (5, "seqpacket"),
            (0, "unknown"),
            (3, "unknown"),
            (4, "unknown"),
            (6, "unknown"),
            (u16::MAX, "unknown"),
        ] {
            assert_eq!(unix_type_name(t), name, "{t}");
        }
    }

    #[test]
    fn snmp_keeps_signed_values_and_skips_unusable_pairs() {
        let t = "Ip: Forwarding DefaultTTL\n\
                 Ip: 1 64\n\
                 Tcp: MaxConn RtoMin\n\
                 Tcp: -1 200\n\
                 Udp: InDatagrams\n\
                 Tcp: 5\n\
                 Icmp: InMsgs OutMsgs\n\
                 Icmp: 3\n\
                 Raw: A B\n\
                 Raw: 7 x\n\
                 NoColon here\n\
                 NoColon 1\n\
                 Big: V W\n\
                 Big: 9223372036854775808 9223372036854775807\n\
                 Dangling: A\n";
        let got = snmp(t);
        let want: Vec<(String, String, i64)> = [
            ("Ip", "Forwarding", 1),
            ("Ip", "DefaultTTL", 64),
            ("Tcp", "MaxConn", -1),
            ("Tcp", "RtoMin", 200),
            ("Raw", "A", 7),
            ("Big", "W", i64::MAX),
        ]
        .map(|(p, f, v)| (p.to_owned(), f.to_owned(), v))
        .into();
        assert_eq!(got, want);
        assert!(snmp("").is_empty());
        assert!(snmp("Tcp: A\n").is_empty());
    }
}
