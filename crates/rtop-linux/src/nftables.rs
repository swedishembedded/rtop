// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Read-only nftables rule counters over `NETLINK_NETFILTER`.
//!
//! rtop only *reads* the ruleset (`NFT_MSG_GETRULE` dump). It never adds
//! counters, enables `nftrace`, resets counters (`GETRULE_RESET` is never
//! sent) or changes rules. Rules without a `counter` expression are reported
//! as uninstrumented, never as zero hits. Dumping the ruleset requires
//! `CAP_NET_ADMIN` in the network namespace; without it the provider reports
//! permission denied.

use std::time::Duration;

use crate::fs::KernelError;
use crate::netlink::{self, attr, attrs, each, string, u32_be, u64_be};

const NFNL_SUBSYS_NFTABLES: u16 = 10;
const NFT_MSG_GETRULE: u16 = 7;
const NFTA_RULE_TABLE: u16 = 1;
const NFTA_RULE_CHAIN: u16 = 2;
const NFTA_RULE_HANDLE: u16 = 3;
const NFTA_RULE_EXPRESSIONS: u16 = 4;
const NFTA_RULE_USERDATA: u16 = 7;
const NFTA_LIST_ELEM: u16 = 1;
const NFTA_EXPR_NAME: u16 = 1;
const NFTA_EXPR_DATA: u16 = 2;
const NFTA_COUNTER_BYTES: u16 = 1;
const NFTA_COUNTER_PACKETS: u16 = 2;
const NFTA_IMMEDIATE_DATA: u16 = 2;
const NFTA_DATA_VERDICT: u16 = 2;
const NFTA_VERDICT_CODE: u16 = 1;
const NFTA_VERDICT_CHAIN: u16 = 2;
/// libnftnl user-data TLV type of the rule comment.
const NFTNL_UDATA_RULE_COMMENT: u8 = 0;

/// The `nf_tables` message type of a rule dump.
pub const RULE_MSG_TYPE: u16 = (NFNL_SUBSYS_NFTABLES << 8) | NFT_MSG_GETRULE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Address family name (`inet`, `ip`, `ip6`, `arp`, `bridge`, `netdev`).
    pub family: &'static str,
    pub table: String,
    pub chain: String,
    pub handle: u64,
    /// `Some((packets, bytes))` when the rule has a counter expression.
    pub counter: Option<(u64, u64)>,
    /// Final verdict (`accept`, `drop`, `jump <chain>`, ...), when explicit.
    pub verdict: Option<String>,
    pub comment: Option<String>,
}

pub fn family_name(f: u8) -> &'static str {
    match f {
        1 => "inet",
        2 => "ip",
        3 => "arp",
        5 => "netdev",
        7 => "bridge",
        10 => "ip6",
        _ => "unknown",
    }
}

fn verdict_name(code: i32, chain: Option<String>) -> String {
    match (code, chain) {
        (0, _) => "drop".into(),
        (1, _) => "accept".into(),
        (2, _) => "stolen".into(),
        (3, _) => "queue".into(),
        (4, _) => "repeat".into(),
        (-1, _) => "continue".into(),
        (-2, _) => "break".into(),
        (-3, Some(c)) => format!("jump {c}"),
        (-4, Some(c)) => format!("goto {c}"),
        (-5, _) => "return".into(),
        (c, _) => format!("verdict {c}"),
    }
}

/// Decodes one `NFT_MSG_NEWRULE` payload (`nfgenmsg` + attributes).
/// Public for fuzzing; never panics on arbitrary input.
pub fn decode_rule(m: &[u8]) -> Option<Rule> {
    let family = *m.first()?;
    let mut r = Rule {
        family: family_name(family),
        table: String::new(),
        chain: String::new(),
        handle: 0,
        counter: None,
        verdict: None,
        comment: None,
    };
    let mut have_handle = false;
    for (ty, p) in attrs(m.get(4..)?) {
        match ty {
            NFTA_RULE_TABLE => r.table = string(p),
            NFTA_RULE_CHAIN => r.chain = string(p),
            NFTA_RULE_HANDLE => {
                r.handle = u64_be(p)?;
                have_handle = true;
            }
            NFTA_RULE_EXPRESSIONS => each(p, NFTA_LIST_ELEM).for_each(|e| expression(e, &mut r)),
            NFTA_RULE_USERDATA => {
                if let Some(c) = comment(p) {
                    r.comment = Some(c);
                }
            }
            _ => {}
        }
    }
    (have_handle && !r.table.is_empty()).then_some(r)
}

/// Records what `r` needs of one expression: a counter's packets and
/// bytes, an immediate verdict.
fn expression(e: &[u8], r: &mut Rule) {
    let data = attr(e, NFTA_EXPR_DATA).unwrap_or_default();
    match attr(e, NFTA_EXPR_NAME).map(string).as_deref() {
        Some("counter") => {
            let packets = attr(data, NFTA_COUNTER_PACKETS).and_then(u64_be);
            if let (Some(p), Some(b)) = (packets, attr(data, NFTA_COUNTER_BYTES).and_then(u64_be)) {
                r.counter = Some((p, b));
            }
        }
        Some("immediate") => {
            let verdicts = each(data, NFTA_IMMEDIATE_DATA).flat_map(|d| each(d, NFTA_DATA_VERDICT));
            for v in verdicts {
                if let Some(code) = attr(v, NFTA_VERDICT_CODE).and_then(u32_be) {
                    let chain = attr(v, NFTA_VERDICT_CHAIN).map(string);
                    r.verdict = Some(verdict_name(code as i32, chain));
                }
            }
        }
        _ => {}
    }
}

/// The last comment in libnftnl rule user data (TLVs: type u8, length u8,
/// value).
fn comment(mut u: &[u8]) -> Option<String> {
    let mut found = None;
    while let [t, l, rest @ ..] = u {
        let Some(v) = rest.get(..usize::from(*l)) else {
            break;
        };
        if *t == NFTNL_UDATA_RULE_COMMENT {
            found = Some(string(v));
        }
        u = &rest[v.len()..];
    }
    found
}

/// Source of firewall rules.
pub trait FirewallSource: Send + Sync + std::fmt::Debug {
    fn rules(&self) -> Result<Vec<Rule>, KernelError>;
}

/// The live kernel's nftables ruleset.
#[derive(Debug)]
pub struct Nftables {
    timeout: Duration,
}

impl Default for Nftables {
    fn default() -> Self {
        Nftables {
            timeout: Duration::from_secs(2),
        }
    }
}

impl FirewallSource for Nftables {
    fn rules(&self) -> Result<Vec<Rule>, KernelError> {
        let sock = netlink::Socket::open(libc::NETLINK_NETFILTER, self.timeout)?;
        // nfgenmsg: AF_UNSPEC (all families), NFNETLINK_V0, res_id 0.
        let req = [0u8, 0, 0, 0];
        let mut out = Vec::new();
        sock.dump(RULE_MSG_TYPE, &req, |m| out.extend(decode_rule(m)))?;
        Ok(out)
    }
}

/// No firewall information (simulated systems without one).
#[derive(Debug)]
pub struct NoFirewall;

impl FirewallSource for NoFirewall {
    fn rules(&self) -> Result<Vec<Rule>, KernelError> {
        Err(KernelError::Unsupported)
    }
}

/// One netlink attribute, padded, marked nested when it holds attributes.
fn nla(ty: u16, payload: &[u8], nested: bool) -> Vec<u8> {
    let len = 4 + payload.len();
    let mut v = Vec::with_capacity((len + 3) & !3);
    v.extend_from_slice(&(len as u16).to_ne_bytes());
    v.extend_from_slice(&(ty | if nested { 0x8000 } else { 0 }).to_ne_bytes());
    v.extend_from_slice(payload);
    v.resize((len + 3) & !3, 0);
    v
}

/// A NUL-terminated string attribute payload.
fn cstr(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b
}

/// Encodes a rule the way the kernel does; used by tests and the demo
/// machine to produce realistic messages.
pub fn encode_rule(r: &Rule) -> Vec<u8> {
    let attr = nla;
    let family = match r.family {
        "inet" => 1,
        "ip" => 2,
        "arp" => 3,
        "netdev" => 5,
        "bridge" => 7,
        "ip6" => 10,
        _ => 0,
    };
    let mut m = vec![family, 0, 0, 0];
    m.extend(attr(NFTA_RULE_TABLE, &cstr(&r.table), false));
    m.extend(attr(NFTA_RULE_CHAIN, &cstr(&r.chain), false));
    m.extend(attr(NFTA_RULE_HANDLE, &r.handle.to_be_bytes(), false));
    let mut exprs = Vec::new();
    if let Some((p, b)) = r.counter {
        let mut data = attr(NFTA_COUNTER_BYTES, &b.to_be_bytes(), false);
        data.extend(attr(NFTA_COUNTER_PACKETS, &p.to_be_bytes(), false));
        let mut e = attr(NFTA_EXPR_NAME, &cstr("counter"), false);
        e.extend(attr(NFTA_EXPR_DATA, &data, true));
        exprs.extend(attr(NFTA_LIST_ELEM, &e, true));
    }
    if let Some(v) = &r.verdict {
        let code: i32 = match v.as_str() {
            "drop" => 0,
            "accept" => 1,
            "return" => -5,
            _ => -1,
        };
        let verdict = attr(NFTA_VERDICT_CODE, &(code as u32).to_be_bytes(), false);
        let data = attr(NFTA_DATA_VERDICT, &verdict, true);
        let imm = attr(NFTA_IMMEDIATE_DATA, &data, true);
        let mut e = attr(NFTA_EXPR_NAME, &cstr("immediate"), false);
        e.extend(attr(NFTA_EXPR_DATA, &imm, true));
        exprs.extend(attr(NFTA_LIST_ELEM, &e, true));
    }
    m.extend(attr(NFTA_RULE_EXPRESSIONS, &exprs, true));
    if let Some(c) = &r.comment {
        let mut u = vec![NFTNL_UDATA_RULE_COMMENT, (c.len() + 1) as u8];
        u.extend(cstr(c));
        m.extend(attr(NFTA_RULE_USERDATA, &u, false));
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn rule(counter: Option<(u64, u64)>, verdict: Option<&str>, comment: Option<&str>) -> Rule {
        Rule {
            family: "inet",
            table: "filter".into(),
            chain: "input".into(),
            handle: 42,
            counter,
            verdict: verdict.map(Into::into),
            comment: comment.map(Into::into),
        }
    }

    #[test]
    fn rules_round_trip_through_kernel_encoding() {
        for r in [
            rule(
                Some((284_302, 18_293_760)),
                Some("accept"),
                Some("established"),
            ),
            rule(None, Some("drop"), None),
            rule(Some((0, 0)), None, None),
        ] {
            assert_eq!(decode_rule(&encode_rule(&r)), Some(r));
        }
    }

    /// A rule message from raw attributes: what the encoder never writes.
    fn message(attrs: &[Vec<u8>]) -> Vec<u8> {
        [vec![1, 0, 0, 0], attrs.concat()].concat()
    }

    fn table() -> Vec<u8> {
        nla(NFTA_RULE_TABLE, &cstr("filter"), false)
    }

    fn handle() -> Vec<u8> {
        nla(NFTA_RULE_HANDLE, &7u64.to_be_bytes(), false)
    }

    fn expression(name: &str, data: &[Vec<u8>]) -> Vec<u8> {
        let e = [
            nla(NFTA_EXPR_NAME, &cstr(name), false),
            nla(NFTA_EXPR_DATA, &data.concat(), true),
        ];
        let list = nla(NFTA_LIST_ELEM, &e.concat(), true);
        nla(NFTA_RULE_EXPRESSIONS, &list, true)
    }

    fn verdict(code: i32, chain: Option<&str>) -> Vec<u8> {
        let mut v = nla(NFTA_VERDICT_CODE, &(code as u32).to_be_bytes(), false);
        v.extend(chain.map_or_else(Vec::new, |c| nla(NFTA_VERDICT_CHAIN, &cstr(c), false)));
        let data = nla(NFTA_DATA_VERDICT, &v, true);
        nla(NFTA_IMMEDIATE_DATA, &data, true)
    }

    #[test]
    fn a_rule_is_identified_by_its_table_and_handle() {
        assert!(decode_rule(&message(&[table(), handle()])).is_some());
        assert_eq!(decode_rule(&message(&[table()])), None);
        assert_eq!(decode_rule(&message(&[handle()])), None);
        let truncated_handle = nla(NFTA_RULE_HANDLE, &[0, 7], false);
        assert_eq!(decode_rule(&message(&[table(), truncated_handle])), None);
    }

    #[test]
    fn incomplete_counters_and_verdicts_are_not_guessed() {
        let decode = |e: Vec<u8>| decode_rule(&message(&[table(), handle(), e])).unwrap();
        let bytes = nla(NFTA_COUNTER_BYTES, &9u64.to_be_bytes(), false);
        let packets = nla(NFTA_COUNTER_PACKETS, &3u64.to_be_bytes(), false);
        assert_eq!(
            decode(expression("counter", std::slice::from_ref(&bytes))).counter,
            None
        );
        assert_eq!(
            decode(expression("counter", std::slice::from_ref(&packets))).counter,
            None
        );
        assert_eq!(
            decode(expression("counter", &[bytes, packets])).counter,
            Some((3, 9))
        );
        let no_code = {
            let v = nla(NFTA_VERDICT_CHAIN, &cstr("log"), false);
            nla(NFTA_IMMEDIATE_DATA, &nla(NFTA_DATA_VERDICT, &v, true), true)
        };
        assert_eq!(decode(expression("immediate", &[no_code])).verdict, None);
        let jump = decode(expression("immediate", &[verdict(-3, Some("log"))]));
        assert_eq!(jump.verdict.as_deref(), Some("jump log"));
        // A jump that names no chain is reported by its code.
        let bare = decode(expression("immediate", &[verdict(-3, None)]));
        assert_eq!(bare.verdict.as_deref(), Some("verdict -3"));
        // Other expressions say nothing about hits or verdicts.
        let meta = decode(expression("meta", &[verdict(1, None)]));
        assert_eq!((meta.counter, meta.verdict), (None, None));
    }

    #[test]
    fn the_comment_is_the_comment_entry_of_the_user_data() {
        let decode = |u: &[u8]| {
            let data = nla(NFTA_RULE_USERDATA, u, false);
            decode_rule(&message(&[table(), handle(), data]))
                .unwrap()
                .comment
        };
        assert_eq!(decode(&[1, 3, b'x', b'y', 0]), None, "another entry type");
        assert_eq!(
            decode(&[1, 2, b'x', 0, 0, 3, b'o', b'k', 0]).as_deref(),
            Some("ok")
        );
        assert_eq!(
            decode(&[0, 9, b's', b's', b'h']),
            None,
            "entry longer than the data"
        );
        assert_eq!(
            [
                "drop", "accept", "stolen", "queue", "repeat", "continue", "break", "return"
            ],
            [0, 1, 2, 3, 4, -1, -2, -5].map(|c| verdict_name(c, None))
        );
        assert_eq!(verdict_name(-4, Some("out".into())), "goto out");
        assert_eq!(
            [1, 2, 3, 5, 7, 10, 4].map(family_name),
            ["inet", "ip", "arp", "netdev", "bridge", "ip6", "unknown"]
        );
    }

    #[test]
    fn rule_without_counter_has_no_hit_count() {
        assert_eq!(
            decode_rule(&encode_rule(&rule(None, Some("drop"), None)))
                .unwrap()
                .counter,
            None
        );
    }

    #[test]
    fn live_dump_returns_rules_or_is_refused_for_lack_of_privilege() {
        // Without CAP_NET_ADMIN the kernel refuses; any other error is a bug.
        if let Some(rules) = crate::netlink::live(Nftables::default().rules()) {
            assert!(rules.iter().all(|r| !r.table.is_empty()));
        }
    }

    proptest! {
        #[test]
        fn decoder_never_panics(b in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = decode_rule(&b);
        }
    }
}
