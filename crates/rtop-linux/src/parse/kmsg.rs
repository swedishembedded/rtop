// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! `/dev/kmsg` records, classification of security-relevant kernel
//! messages, and the hardware a hardware error report names.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsgRecord {
    /// Syslog priority (0 = emergency ... 7 = debug).
    pub level: u8,
    pub sequence: u64,
    /// Microseconds since boot (CLOCK_MONOTONIC based).
    pub timestamp_us: u64,
    pub message: String,
}

/// Parses one record: `prio,seq,ts_usec,flags[,...];message\n[ continuation]`.
pub fn record(raw: &str) -> Option<KmsgRecord> {
    let (header, rest) = raw.split_once(';')?;
    let mut f = header.split(',');
    let prio: u32 = f.next()?.parse().ok()?;
    let sequence = f.next()?.parse().ok()?;
    let timestamp_us = f.next()?.parse().ok()?;
    let message = rest.lines().next().unwrap_or("").to_owned();
    Some(KmsgRecord {
        level: (prio & 7) as u8,
        sequence,
        timestamp_us,
        message,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelEventKind {
    AppArmorDenied,
    SelinuxDenied,
    SeccompViolation,
    OomKill,
    Segfault,
    FirewallLog,
    AuditOther,
    HardwareError,
}

impl KernelEventKind {
    pub fn describe(self) -> &'static str {
        match self {
            KernelEventKind::AppArmorDenied => "AppArmor access denied",
            KernelEventKind::SelinuxDenied => "SELinux access denied",
            KernelEventKind::SeccompViolation => "Seccomp filter violation",
            KernelEventKind::OomKill => "Out-of-memory kill",
            KernelEventKind::Segfault => "Segmentation fault",
            KernelEventKind::FirewallLog => "Firewall log match",
            KernelEventKind::AuditOther => "Audit event",
            KernelEventKind::HardwareError => "Hardware error",
        }
    }

    pub fn is_security(self) -> bool {
        matches!(
            self,
            KernelEventKind::AppArmorDenied
                | KernelEventKind::SelinuxDenied
                | KernelEventKind::SeccompViolation
                | KernelEventKind::FirewallLog
                | KernelEventKind::AuditOther
        )
    }
}

/// Which messages are which events: the first row whose every fragment the
/// message contains decides.
const RULES: &[(&[&str], KernelEventKind)] = {
    use KernelEventKind::*;
    &[
        (&["apparmor=\"DENIED\""], AppArmorDenied),
        (&["avc:  denied"], SelinuxDenied),
        (&["avc: denied"], SelinuxDenied),
        (&["type=1326"], SeccompViolation),
        (&["audit", "seccomp"], SeccompViolation),
        (&["Out of memory: Killed process"], OomKill),
        (&["oom-kill:"], OomKill),
        (&[" segfault at "], Segfault),
        (&[" IN=", " OUT=", " PROTO="], FirewallLog),
        (&["Machine check"], HardwareError),
        // The kernel's HW_ERR prefix: machine checks, APEI/GHES reports.
        (&["[Hardware Error]"], HardwareError),
        (&["EDAC", "error"], HardwareError),
        (&["AER:"], HardwareError),
        (&["PCIe Bus Error"], HardwareError),
    ]
};

/// The hardware a hardware error report is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HardwareSource {
    /// A PCI function, by its `dddd:bb:dd.f` address.
    Pci(String),
    /// An EDAC memory controller, by its number (`mc<n>` in sysfs).
    MemoryController(u32),
    /// A logical CPU that took a machine check.
    Cpu(u32),
}

/// What a hardware error report names: the PCI function a PCIe error came
/// from (for a root port's AER report, the source after `received:`), the
/// memory controller of an EDAC report, or the CPU of a machine check.
pub fn hardware_source(message: &str) -> Option<HardwareSource> {
    if let Some(rest) = message.strip_prefix("EDAC MC") {
        let (n, _) = rest.split_once(':')?;
        return n.parse().ok().map(HardwareSource::MemoryController);
    }
    if message.starts_with("mce:") {
        let (_, rest) = message.split_once(" CPU ")?;
        let (n, _) = rest.split_once(':')?;
        return n.parse().ok().map(HardwareSource::Cpu);
    }
    let pci = |s: &str| is_pci_address(s).then(|| HardwareSource::Pci(s.to_owned()));
    if let Some((_, source)) = message.split_once("error received: ") {
        return pci(source.split_whitespace().next()?);
    }
    // `<driver> <address>: AER: …` or `<driver> <address>: PCIe Bus Error: …`.
    let (prefix, _) = message.split_once(": ")?;
    pci(prefix.rsplit(' ').next()?)
}

/// Whether a hardware error report says the error was corrected (no data
/// was lost): AER's `Corrected` and EDAC's `CE`. Anything else may have
/// lost data.
pub fn hardware_corrected(message: &str) -> bool {
    message.contains("AER: Corrected")
        || message.contains("AER: Multiple Corrected")
        || message.contains("severity=Corrected")
        || (message.starts_with("EDAC MC") && message.contains(" CE "))
}

/// `dddd:bb:dd.f`, hexadecimal.
fn is_pci_address(s: &str) -> bool {
    let shape: Vec<usize> = s.split([':', '.']).map(str::len).collect();
    shape == [4, 2, 2, 1]
        && s.chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
}

/// Classifies a kernel message; `None` for ordinary log noise.
pub fn classify(message: &str) -> Option<KernelEventKind> {
    RULES
        .iter()
        .find(|(all, _)| all.iter().all(|f| message.contains(f)))
        .map(|&(_, kind)| kind)
        .or_else(|| {
            message
                .starts_with("audit:")
                .then_some(KernelEventKind::AuditOther)
        })
}

/// Extracts `pid=N` (audit records) or `Killed process N` (OOM).
pub fn subject_pid(message: &str) -> Option<u32> {
    let digits = |s: &str| {
        s.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok()
    };
    if let Some(i) = message.find("Killed process ") {
        return digits(&message[i + 15..]);
    }
    message
        .split(' ')
        .find_map(|w| w.strip_prefix("pid="))
        .and_then(digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_records_and_classifies() {
        let r = record("4,1234,5678901,-;audit: type=1400 apparmor=\"DENIED\" operation=\"open\" pid=4242 comm=\"cat\"\n SUBSYSTEM=x").unwrap();
        assert_eq!((r.level, r.sequence, r.timestamp_us), (4, 1234, 5_678_901));
        assert_eq!(classify(&r.message), Some(KernelEventKind::AppArmorDenied));
        assert_eq!(subject_pid(&r.message), Some(4242));
        assert_eq!(
            subject_pid("Out of memory: Killed process 77 (java)"),
            Some(77)
        );
        assert_eq!(
            classify("[UFW BLOCK] IN=wlan0 OUT= MAC=x SRC=1.2.3.4 PROTO=TCP"),
            Some(KernelEventKind::FirewallLog)
        );
        assert_eq!(classify("usb 1-1: new device"), None);
        assert!(record("garbage").is_none());
    }

    #[test]
    fn record_fields_and_priority_mask() {
        for (raw, level, seq, ts, msg) in [
            ("6,1,2,-;hello", 6, 1, 2, "hello"),
            // Facility bits are masked off: 30 = facility 3, level 6.
            ("30,5,6,-;daemon", 6, 5, 6, "daemon"),
            ("8,0,0,-;kern", 0, 0, 0, "kern"),
            (
                "7,18446744073709551615,18446744073709551615,c;m",
                7,
                u64::MAX,
                u64::MAX,
                "m",
            ),
            // The flags field may be absent; extra header fields are fine.
            ("4,7,9;no flags", 4, 7, 9, "no flags"),
            ("4,7,9,-,caller=T1;extra", 4, 7, 9, "extra"),
            ("4,7,9,-;a;b", 4, 7, 9, "a;b"),
            ("4,7,9,-;", 4, 7, 9, ""),
            ("4,7,9,-;\n SUBSYSTEM=x", 4, 7, 9, ""),
            ("4,7,9,-;first\r\nsecond", 4, 7, 9, "first"),
            ("4,7,9,-;multi\nline\n", 4, 7, 9, "multi"),
        ] {
            let r = record(raw).unwrap_or_else(|| panic!("{raw:?}"));
            assert_eq!(
                (r.level, r.sequence, r.timestamp_us, r.message.as_str()),
                (level, seq, ts, msg),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn record_rejects_malformed_headers() {
        for raw in [
            "",
            ";",
            "no semicolon",
            "4,1,2,-",
            ";msg",
            "4;msg",
            "4,1;msg",
            "x,1,2,-;m",
            "4,x,2,-;m",
            "4,1,x,-;m",
            "-1,1,2,-;m",
            "4,-1,2,-;m",
            "4,1,-2,-;m",
            "4294967296,1,2,-;m",
            "4,18446744073709551616,2,-;m",
            "4,1,18446744073709551616,-;m",
            " 4,1,2,-;m",
        ] {
            assert_eq!(record(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn event_kinds_describe_themselves_and_know_their_class() {
        use KernelEventKind::*;
        for (kind, text, security) in [
            (AppArmorDenied, "AppArmor access denied", true),
            (SelinuxDenied, "SELinux access denied", true),
            (SeccompViolation, "Seccomp filter violation", true),
            (OomKill, "Out-of-memory kill", false),
            (Segfault, "Segmentation fault", false),
            (FirewallLog, "Firewall log match", true),
            (AuditOther, "Audit event", true),
            (HardwareError, "Hardware error", false),
        ] {
            assert_eq!(kind.describe(), text);
            assert_eq!(kind.is_security(), security, "{kind:?}");
        }
    }

    #[test]
    fn classify_recognises_every_kind_by_each_alternative() {
        use KernelEventKind::*;
        for (message, want) in [
            (
                "audit: apparmor=\"DENIED\" operation=\"open\"",
                Some(AppArmorDenied),
            ),
            ("avc:  denied  { read } for pid=1", Some(SelinuxDenied)),
            ("avc: denied { read } for pid=1", Some(SelinuxDenied)),
            ("avc: granted { read }", None),
            (
                "audit: type=1326 audit(1.2:3): syscall=1",
                Some(SeccompViolation),
            ),
            ("audit(1.2:3): seccomp tid=4 sig=31", Some(SeccompViolation)),
            ("seccomp filter loaded", None),
            ("auditing is off", None),
            ("Out of memory: Killed process 5 (x)", Some(OomKill)),
            ("oom-kill:constraint=CONSTRAINT_NONE", Some(OomKill)),
            ("Out of memory: no victim", None),
            ("a.out[5]: segfault at 0 ip 1 sp 2 error 4", Some(Segfault)),
            ("segfault at 0", None),
            ("[x] IN=eth0 OUT= SRC=1.2.3.4 PROTO=TCP", Some(FirewallLog)),
            ("[x] IN=eth0 OUT=", None),
            ("[x] IN=eth0 PROTO=TCP", None),
            ("[x] OUT=eth1 PROTO=TCP", None),
            ("IN=eth0 OUT= PROTO=TCP", None),
            (
                "mce: [Hardware Error]: Machine check events logged",
                Some(HardwareError),
            ),
            ("EDAC MC0: 1 CE memory read error", Some(HardwareError)),
            ("EDAC MC0: ready", None),
            ("disk error on sda", None),
            (
                "pcieport 0000:00:1c.0: AER: Corrected error received",
                Some(HardwareError),
            ),
            ("audit: initializing netlink subsys", Some(AuditOther)),
            (" audit: not at the start", None),
            ("", None),
            ("usb 1-1: new device", None),
        ] {
            assert_eq!(classify(message), want, "{message:?}");
        }
    }

    #[test]
    fn classify_prefers_the_earlier_category() {
        use KernelEventKind::*;
        for (message, want) in [
            ("audit: apparmor=\"DENIED\" avc: denied", AppArmorDenied),
            ("avc: denied type=1326", SelinuxDenied),
            ("audit: type=1326 oom-kill:", SeccompViolation),
            ("oom-kill: segfault at x IN= OUT= PROTO=", OomKill),
            ("x segfault at 0 IN= OUT= PROTO=", Segfault),
            ("audit: IN= OUT= PROTO= Machine check", FirewallLog),
            ("audit: Machine check", HardwareError),
        ] {
            assert_eq!(classify(message), Some(want), "{message:?}");
        }
    }

    #[test]
    fn subject_pid_reads_oom_and_audit_forms() {
        for (message, want) in [
            (
                "Out of memory: Killed process 77 (java) total-vm:1kB",
                Some(77),
            ),
            ("Killed process 4294967295", Some(u32::MAX)),
            ("Killed process 4294967296", None),
            ("Killed process x pid=5", None),
            ("Killed process ", None),
            ("Killed process", None),
            ("audit: pid=4242 comm=\"cat\"", Some(4242)),
            ("pid=1", Some(1)),
            ("pid=12abc", Some(12)),
            ("pid=", None),
            ("pid=abc", None),
            ("ppid=5 tpid=6", None),
            ("pid=-3", None),
            ("pid=4294967296", None),
            ("", None),
            ("no pid here", None),
            ("é Killed process 9 é", Some(9)),
        ] {
            assert_eq!(subject_pid(message), want, "{message:?}");
        }
    }

    #[test]
    fn a_hardware_error_names_the_pci_function_controller_or_cpu_it_concerns() {
        use HardwareSource::*;
        for (message, want) in [
            // The root port reports; the source after "received:" erred.
            (
                "pcieport 0000:00:1c.0: AER: Corrected error received: 0000:05:00.0",
                Some(Pci("0000:05:00.0".into())),
            ),
            (
                "nvme 0000:04:00.0: PCIe Bus Error: severity=Corrected, type=Physical Layer, (Receiver ID)",
                Some(Pci("0000:04:00.0".into())),
            ),
            (
                "pcieport 0000:00:1c.0: AER: Multiple Uncorrected (Fatal) error received: 0000:00:1c.0",
                Some(Pci("0000:00:1c.0".into())),
            ),
            (
                "EDAC MC1: 1 CE memory read error on CPU_SrcID#0_Ha#0_Chan#1_DIMM#0",
                Some(MemoryController(1)),
            ),
            (
                "mce: [Hardware Error]: CPU 3: Machine Check: 0 Bank 5: be00000000800400",
                Some(Cpu(3)),
            ),
            ("mce: [Hardware Error]: Machine check events logged", None),
            ("pcieport 0000:zz:1c.0: AER: Corrected error received", None),
            ("EDAC MCx: error", None),
        ] {
            assert_eq!(hardware_source(message), want, "{message}");
        }
        for (message, corrected) in [
            (
                "pcieport 0000:00:1c.0: AER: Corrected error received: 0000:05:00.0",
                true,
            ),
            (
                "nvme 0000:04:00.0: PCIe Bus Error: severity=Corrected, type=Physical Layer",
                true,
            ),
            ("EDAC MC1: 1 CE memory read error on DIMM#0", true),
            ("EDAC MC1: 1 UE memory read error on DIMM#0", false),
            (
                "pcieport 0000:00:1c.0: AER: Uncorrected (Fatal) error received: 0000:05:00.0",
                false,
            ),
            (
                "mce: [Hardware Error]: CPU 3: Machine Check: 0 Bank 5: be00",
                false,
            ),
        ] {
            assert_eq!(hardware_corrected(message), corrected, "{message}");
        }
        for message in [
            "nvme 0000:04:00.0: PCIe Bus Error: severity=Corrected",
            "mce: [Hardware Error]: CPU 3: Machine Check: 0 Bank 5: be00",
            "{1}[Hardware Error]: Hardware error from APEI Generic Hardware Error Source: 0",
        ] {
            assert_eq!(
                classify(message),
                Some(KernelEventKind::HardwareError),
                "{message}"
            );
        }
    }
}
