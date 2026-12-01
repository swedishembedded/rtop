// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Pure parsers for kernel text interfaces.
//!
//! Every parser accepts arbitrary bytes without panicking, tolerates
//! additional fields added by newer kernels and reports missing mandatory
//! fields as `None`/errors rather than zeros.

pub mod cgroup;
pub mod disk;
pub mod kmsg;
pub mod net;
pub mod pid;
pub mod system;

/// Parses `key value [unit]` lines (meminfo, vmstat, cpu.stat, memory.stat,
/// status-like files) into `(key, value)` pairs. `kB` units are converted to
/// bytes. Lines whose value is not an integer are skipped.
pub fn key_values(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.lines().filter_map(|line| {
        let mut it = line.split_whitespace();
        let key = it.next()?.trim_end_matches(':');
        let value: u64 = it.next()?.parse().ok()?;
        let value = match it.next() {
            Some("kB") => value.checked_mul(1024)?,
            _ => value,
        };
        Some((key, value))
    })
}

/// Finds one key in [`key_values`] output.
pub fn find_key(text: &str, key: &str) -> Option<u64> {
    key_values(text).find(|(k, _)| *k == key).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_values_converts_kb_and_skips_garbage() {
        let t = "MemTotal:  100 kB\nHugePages_Total: 3\nbogus line here\nNoValue:\n";
        let v: Vec<_> = key_values(t).collect();
        assert_eq!(v, [("MemTotal", 102_400), ("HugePages_Total", 3)]);
    }

    #[test]
    fn key_values_units_and_separators() {
        let t = "A: 1\nB 2 kB\nC: 3 MB\nD: 4 kB extra\nE:\tf 5\n  Indented:   6\ncpu.stat_usec 7\n";
        let v: Vec<_> = key_values(t).collect();
        assert_eq!(
            v,
            [
                ("A", 1),
                ("B", 2048),
                ("C", 3),
                ("D", 4096),
                ("Indented", 6),
                ("cpu.stat_usec", 7),
            ]
        );
    }

    #[test]
    fn key_values_rejects_unrepresentable_values() {
        let kb_overflow = format!("Big: {} kB\n", u64::MAX / 1024 + 1);
        let kb_edge = format!("Edge: {} kB\n", u64::MAX / 1024);
        assert_eq!(key_values(&kb_overflow).count(), 0);
        assert_eq!(key_values(&kb_edge).count(), 1);
        for t in [
            "",
            "\n\n",
            "Neg: -1\n",
            "Frac: 1.5\n",
            "Huge: 18446744073709551616\n",
            "Word: abc\n",
            "NoValue:\n",
            "Only\n",
        ] {
            assert_eq!(key_values(t).count(), 0, "{t:?}");
        }
        let max = format!("Max: {}\n", u64::MAX);
        assert_eq!(key_values(&max).next(), Some(("Max", u64::MAX)));
    }

    #[test]
    fn find_key_returns_first_exact_match() {
        let t = "MemTotal: 10 kB\nMemTotalX: 5\nMemFree: 3\nMemFree: 4\n";
        assert_eq!(find_key(t, "MemTotal"), Some(10 * 1024));
        assert_eq!(find_key(t, "MemFree"), Some(3));
        assert_eq!(find_key(t, "Mem"), None);
        assert_eq!(find_key(t, "Absent"), None);
        assert_eq!(find_key("", "MemFree"), None);
    }
}
