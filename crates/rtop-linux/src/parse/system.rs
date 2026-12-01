// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! System-wide procfs files: `/proc/stat`, `/proc/loadavg`, `/proc/uptime`,
//! `/proc/pressure/*`, and CPU list syntax.

/// Jiffies spent in each CPU state (`/proc/stat` cpu lines).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
    /// Already included in `user`; never add it again.
    pub guest: u64,
    /// Already included in `nice`.
    pub guest_nice: u64,
}

impl CpuTimes {
    /// Time doing work. iowait is idle time (the CPU was free to run
    /// something else) and guest time is already inside user/nice.
    /// Ticks spent working (saturating: the counters are untrusted text).
    pub fn busy(&self) -> u64 {
        [self.nice, self.system, self.irq, self.softirq, self.steal]
            .into_iter()
            .fold(self.user, u64::saturating_add)
    }

    pub fn total(&self) -> u64 {
        self.busy()
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcStat {
    pub total: Option<CpuTimes>,
    /// `(cpu index, times)`; indices may be sparse (offline CPUs omitted).
    pub cpus: Vec<(u32, CpuTimes)>,
    pub context_switches: Option<u64>,
    pub interrupts: Option<u64>,
    pub forks: Option<u64>,
    pub procs_running: Option<u64>,
    pub procs_blocked: Option<u64>,
    pub boot_time: Option<u64>,
}

fn cpu_times(fields: &mut std::str::SplitWhitespace<'_>) -> Option<CpuTimes> {
    let v: Vec<u64> = fields.map_while(|f| f.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    let g = |i: usize| v.get(i).copied().unwrap_or(0);
    Some(CpuTimes {
        user: g(0),
        nice: g(1),
        system: g(2),
        idle: g(3),
        iowait: g(4),
        irq: g(5),
        softirq: g(6),
        steal: g(7),
        guest: g(8),
        guest_nice: g(9),
    })
}

pub fn proc_stat(text: &str) -> ProcStat {
    let mut out = ProcStat::default();
    for line in text.lines() {
        let mut f = line.split_whitespace();
        let Some(key) = f.next() else { continue };
        let first_num =
            |f: &mut std::str::SplitWhitespace<'_>| f.next().and_then(|v| v.parse().ok());
        match key {
            "cpu" => out.total = cpu_times(&mut f),
            k if k.starts_with("cpu") => {
                if let (Ok(idx), Some(t)) = (k[3..].parse::<u32>(), cpu_times(&mut f)) {
                    out.cpus.push((idx, t));
                }
            }
            "ctxt" => out.context_switches = first_num(&mut f),
            "intr" => out.interrupts = first_num(&mut f),
            "processes" => out.forks = first_num(&mut f),
            "procs_running" => out.procs_running = first_num(&mut f),
            "procs_blocked" => out.procs_blocked = first_num(&mut f),
            "btime" => out.boot_time = first_num(&mut f),
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadAvg {
    pub one: f64,
    pub five: f64,
    pub fifteen: f64,
    pub runnable: u64,
    pub tasks: u64,
}

/// A finite, non-negative decimal (load averages, seconds).
fn amount(s: Option<&str>) -> Option<f64> {
    s?.parse().ok().filter(|v: &f64| v.is_finite() && *v >= 0.0)
}

pub fn loadavg(text: &str) -> Option<LoadAvg> {
    let mut f = text.split_whitespace();
    let one = amount(f.next())?;
    let five = amount(f.next())?;
    let fifteen = amount(f.next())?;
    let (r, t) = f.next()?.split_once('/')?;
    Some(LoadAvg {
        one,
        five,
        fifteen,
        runnable: r.parse().ok()?,
        tasks: t.parse().ok()?,
    })
}

/// `(uptime seconds, aggregate idle seconds)`.
pub fn uptime(text: &str) -> Option<(f64, f64)> {
    let mut f = text.split_whitespace();
    Some((amount(f.next())?, amount(f.next())?))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PressureLine {
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    /// Cumulative stall time in microseconds.
    pub total_us: u64,
}

/// PSI `some`/`full` lines. `full` is absent for CPU on older kernels and
/// for the system-wide CPU file it may be present but always zero.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pressure {
    pub some: Option<PressureLine>,
    pub full: Option<PressureLine>,
}

pub fn pressure(text: &str) -> Pressure {
    let mut p = Pressure::default();
    for line in text.lines() {
        let mut f = line.split_whitespace();
        let kind = f.next();
        let mut l = PressureLine {
            avg10: f64::NAN,
            avg60: f64::NAN,
            avg300: f64::NAN,
            total_us: 0,
        };
        let mut seen = 0;
        for kv in f {
            let Some((k, v)) = kv.split_once('=') else {
                continue;
            };
            let parsed = match k {
                "avg10" => v.parse().map(|x| l.avg10 = x).is_ok(),
                "avg60" => v.parse().map(|x| l.avg60 = x).is_ok(),
                "avg300" => v.parse().map(|x| l.avg300 = x).is_ok(),
                "total" => v.parse().map(|x| l.total_us = x).is_ok(),
                _ => false,
            };
            if parsed {
                seen += 1;
            }
        }
        let valid = seen == 4
            && [l.avg10, l.avg60, l.avg300]
                .iter()
                .all(|v| v.is_finite() && (0.0..=100.0).contains(v));
        match kind {
            Some("some") if valid => p.some = Some(l),
            Some("full") if valid => p.full = Some(l),
            _ => {}
        }
    }
    p
}

/// Parses kernel CPU list syntax (`0-3,8,10-11`). Bounded so a corrupt
/// range cannot allocate unboundedly.
pub fn cpu_list(text: &str) -> Option<Vec<u32>> {
    const MAX_CPUS: u32 = 1 << 16;
    let mut out = Vec::new();
    for part in text.trim().split(',').filter(|s| !s.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
                if a > b || b >= MAX_CPUS {
                    return None;
                }
                out.extend(a..=b);
            }
            None => {
                let v: u32 = part.parse().ok()?;
                if v >= MAX_CPUS {
                    return None;
                }
                out.push(v);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_and_uptime_are_finite_and_non_negative() {
        assert!(loadavg("0.50 0.40 0.30 1/200 999\n").is_some());
        for bad in ["nan 0 0 1/2", "inf 0 0 1/2", "-1 0 0 1/2"] {
            assert_eq!(loadavg(bad), None, "{bad}");
        }
        assert_eq!(uptime("12.5 40.0\n"), Some((12.5, 40.0)));
        assert_eq!(uptime("-1 4"), None);
    }

    #[test]
    fn huge_cpu_times_saturate_instead_of_overflowing() {
        let t = proc_stat("cpu 18446744073709551615 1 0 7\n").total.unwrap();
        assert_eq!((t.busy(), t.total()), (u64::MAX, u64::MAX));
    }
    use proptest::prelude::*;

    const STAT: &str = "cpu  100 5 50 1000 20 3 2 1 7 0\ncpu0 50 2 25 500 10 1 1 0 3 0\ncpu3 50 3 25 500 10 2 1 1 4 0\nintr 12345 1 2 3\nctxt 999\nbtime 1700000000\nprocesses 4242\nprocs_running 3\nprocs_blocked 1\nsoftirq 1 2 3\n";

    #[test]
    fn proc_stat_handles_sparse_cpus_and_excludes_guest() {
        let s = proc_stat(STAT);
        let t = s.total.unwrap();
        assert_eq!(t.busy(), 100 + 5 + 50 + 3 + 2 + 1);
        assert_eq!(t.total(), t.busy() + 1000 + 20);
        assert_eq!(s.cpus.iter().map(|c| c.0).collect::<Vec<_>>(), [0, 3]);
        assert_eq!(
            (s.context_switches, s.interrupts, s.forks),
            (Some(999), Some(12345), Some(4242))
        );
        assert_eq!((s.procs_running, s.procs_blocked), (Some(3), Some(1)));
    }

    #[test]
    fn old_kernels_with_four_cpu_fields_parse() {
        let s = proc_stat("cpu 1 2 3 4\n");
        assert_eq!(s.total.unwrap().iowait, 0);
    }

    #[test]
    fn pressure_tolerates_missing_full_and_rejects_garbage() {
        let p = pressure("some avg10=1.50 avg60=0.20 avg300=0.00 total=12345\n");
        assert_eq!(p.some.unwrap().total_us, 12345);
        assert!(p.full.is_none());
        let bad = pressure(
            "some avg10=nan avg60=0 avg300=0 total=1\nfull avg10=200 avg60=0 avg300=0 total=1\n",
        );
        assert!(bad.some.is_none() && bad.full.is_none());
    }

    #[test]
    fn loadavg_and_cpu_lists() {
        assert_eq!(loadavg("4.02 3.10 2.00 3/1234 5678\n").unwrap().tasks, 1234);
        assert_eq!(cpu_list("0-2,5\n"), Some(vec![0, 1, 2, 5]));
        assert_eq!(cpu_list(""), Some(vec![]));
        assert_eq!(cpu_list("3-1"), None);
        assert_eq!(cpu_list("0-4294967295"), None);
    }

    proptest! {
        #[test]
        fn parsers_never_panic(s in "\\PC*") {
            let _ = proc_stat(&s);
            let _ = loadavg(&s);
            let _ = pressure(&s);
            let _ = cpu_list(&s);
            let _ = uptime(&s);
        }
    }

    #[test]
    fn cpu_times_weigh_busy_and_idle_states_separately() {
        // One distinct bit per state so every term is identified.
        let t = CpuTimes {
            user: 1,
            nice: 2,
            system: 4,
            idle: 8,
            iowait: 16,
            irq: 32,
            softirq: 64,
            steal: 128,
            guest: 256,
            guest_nice: 512,
        };
        assert_eq!(t.busy(), 1 + 2 + 4 + 32 + 64 + 128);
        assert_eq!(t.total(), t.busy() + 8 + 16);
        assert_eq!(CpuTimes::default().total(), 0);
    }

    #[test]
    fn cpu_lines_map_every_column() {
        let s = proc_stat("cpu 1 2 3 4 5 6 7 8 9 10\ncpu7 11 12 13 14 15 16 17 18 19 20\n");
        let want = |b: u64| CpuTimes {
            user: b,
            nice: b + 1,
            system: b + 2,
            idle: b + 3,
            iowait: b + 4,
            irq: b + 5,
            softirq: b + 6,
            steal: b + 7,
            guest: b + 8,
            guest_nice: b + 9,
        };
        assert_eq!(s.total, Some(want(1)));
        assert_eq!(s.cpus, [(7, want(11))]);
    }

    #[test]
    fn cpu_lines_fill_missing_columns_with_zero_and_stop_at_garbage() {
        let s = proc_stat(
            "cpu 1 2 3 4\ncpu0 1 2 3 4 5 6\ncpu1 1 2 3 4 5 x 7 8\ncpu2 1 2 3 4 5 6 7 8 9 10 11 12\n",
        );
        assert_eq!(s.total.unwrap().guest, 0);
        let c: Vec<_> = s
            .cpus
            .iter()
            .map(|(i, t)| (*i, t.irq, t.softirq, t.guest_nice))
            .collect();
        assert_eq!(c, [(0, 6, 0, 0), (1, 0, 0, 0), (2, 6, 7, 10)]);
    }

    #[test]
    fn cpu_lines_with_too_few_or_bad_columns_are_dropped() {
        let s = proc_stat("cpu 1 2 3\ncpu0 1 2 3\ncpu1 x 2 3 4\ncpu2\ncpu 1 2 3 4\n");
        assert_eq!(s.total.map(|t| t.idle), Some(4));
        assert!(s.cpus.is_empty());
        // A later bad total line replaces an earlier good one.
        assert_eq!(proc_stat("cpu 1 2 3 4\ncpu 1 2\n").total, None);
    }

    #[test]
    fn cpu_indices_must_be_unsigned_integers() {
        let line = |k: &str| format!("{k} 1 2 3 4\n");
        let ok = proc_stat(&[line("cpu0"), line("cpu12"), line("cpu4294967295")].concat());
        assert_eq!(
            ok.cpus.iter().map(|c| c.0).collect::<Vec<_>>(),
            [0, 12, u32::MAX]
        );
        for k in [
            "cpux",
            "cpu-1",
            "cpu1x",
            "cpu4294967296",
            "cpu_0",
            "cpuinfo",
            "cpué",
        ] {
            assert!(proc_stat(&line(k)).cpus.is_empty(), "{k}");
        }
        assert!(proc_stat(&line("CPU0")).cpus.is_empty());
        assert!(proc_stat(&line("xcpu0")).cpus.is_empty());
        assert_eq!(proc_stat(&line("cpu")).cpus, []);
    }

    #[test]
    fn proc_stat_scalars_take_the_first_number_only() {
        let s = proc_stat(
            "ctxt 1\nintr 2 3 4\nprocesses 5\nprocs_running 6\nprocs_blocked 7\nbtime 8\nsoftirq 9 9\nunknown 10\n",
        );
        assert_eq!(
            (s.context_switches, s.interrupts, s.forks),
            (Some(1), Some(2), Some(5))
        );
        assert_eq!(
            (s.procs_running, s.procs_blocked, s.boot_time),
            (Some(6), Some(7), Some(8))
        );
        for key in [
            "ctxt",
            "intr",
            "processes",
            "procs_running",
            "procs_blocked",
            "btime",
        ] {
            for bad in ["", " x", " -1", " 18446744073709551616"] {
                let s = proc_stat(&format!("{key}{bad}\n"));
                assert_eq!(
                    (
                        s.context_switches,
                        s.interrupts,
                        s.forks,
                        s.procs_running,
                        s.procs_blocked,
                        s.boot_time
                    ),
                    (None, None, None, None, None, None),
                    "{key}{bad}"
                );
            }
        }
        assert_eq!(proc_stat(""), ProcStat::default());
        assert_eq!(proc_stat("\n  \n\t\n"), ProcStat::default());
    }

    #[test]
    fn loadavg_maps_every_field() {
        let l = loadavg("0.25 1.50 15.75 2/345 6789\n").unwrap();
        assert_eq!(
            l,
            LoadAvg {
                one: 0.25,
                five: 1.5,
                fifteen: 15.75,
                runnable: 2,
                tasks: 345
            }
        );
    }

    #[test]
    fn loadavg_rejects_each_unreadable_field() {
        for text in [
            "",
            "1.0",
            "1.0 2.0",
            "1.0 2.0 3.0",
            "x 2.0 3.0 1/2",
            "1.0 x 3.0 1/2",
            "1.0 2.0 x 1/2",
            "1.0 2.0 3.0 12",
            "1.0 2.0 3.0 x/2",
            "1.0 2.0 3.0 1/x",
            "1.0 2.0 3.0 -1/2",
            "1.0 2.0 3.0 1/18446744073709551616",
            "1.0 2.0 3.0 /2",
            "1.0 2.0 3.0 1/",
        ] {
            assert_eq!(loadavg(text), None, "{text:?}");
        }
    }

    #[test]
    fn uptime_reads_two_seconds_values() {
        assert_eq!(
            uptime("350735.47 234388.90\n"),
            Some((350_735.47, 234_388.9))
        );
        assert_eq!(uptime("1 2 3"), Some((1.0, 2.0)));
        for text in ["", "1", "1 x", "x 2", "x", "\n"] {
            assert_eq!(uptime(text), None, "{text:?}");
        }
    }

    fn line(avg10: &str, avg60: &str, avg300: &str, total: &str) -> String {
        format!("avg10={avg10} avg60={avg60} avg300={avg300} total={total}")
    }

    #[test]
    fn pressure_maps_some_and_full_lines() {
        let p = pressure(&format!(
            "some {}\nfull {}\n",
            line("1.5", "2.5", "3.5", "400"),
            line("5.5", "6.5", "7.5", "800")
        ));
        let want = |a, b, c, t| {
            Some(PressureLine {
                avg10: a,
                avg60: b,
                avg300: c,
                total_us: t,
            })
        };
        assert_eq!(p.some, want(1.5, 2.5, 3.5, 400));
        assert_eq!(p.full, want(5.5, 6.5, 7.5, 800));
        let swapped = pressure(&format!(
            "full {}\nsome {}\n",
            line("0", "0", "0", "1"),
            line("0", "0", "0", "2")
        ));
        assert_eq!(
            (
                swapped.some.unwrap().total_us,
                swapped.full.unwrap().total_us
            ),
            (2, 1)
        );
        assert_eq!(pressure(""), Pressure::default());
    }

    #[test]
    fn pressure_accepts_the_inclusive_percentage_range() {
        for v in ["0", "0.00", "100", "100.00", "99.99"] {
            let p = pressure(&format!("some {}", line(v, v, v, "0")));
            assert!(p.some.is_some(), "{v}");
        }
        for v in ["-0.01", "100.01", "nan", "inf", "-inf", "x", ""] {
            for (a, b, c) in [(v, "0", "0"), ("0", v, "0"), ("0", "0", v)] {
                let p = pressure(&format!("some {}", line(a, b, c, "0")));
                assert!(p.some.is_none(), "{a} {b} {c}");
            }
        }
        for total in ["x", "-1", "1.5", "", "18446744073709551616"] {
            assert!(
                pressure(&format!("some {}", line("0", "0", "0", total)))
                    .some
                    .is_none(),
                "{total}"
            );
        }
        let max = pressure(&format!(
            "some {}",
            line("0", "0", "0", "18446744073709551615")
        ));
        assert_eq!(max.some.unwrap().total_us, u64::MAX);
    }

    #[test]
    fn pressure_needs_each_of_the_four_fields_exactly_once() {
        let ok = line("1", "2", "3", "4");
        assert!(pressure(&format!("some {ok}")).some.is_some());
        for missing in ["avg10=1", "avg60=2", "avg300=3", "total=4"] {
            let partial = ok.replace(missing, "");
            assert!(
                pressure(&format!("some {partial}")).some.is_none(),
                "{missing}"
            );
        }
        // A repeated key cannot stand in for a missing one.
        let dup = "avg10=1 avg10=1 avg60=2 total=4";
        assert!(pressure(&format!("some {dup}")).some.is_none());
        // Unknown keys and bare words neither count nor invalidate.
        let extra = format!("some bare {ok} unknown=7 flag=");
        assert_eq!(pressure(&extra).some.unwrap().avg300, 3.0);
    }

    #[test]
    fn pressure_ignores_other_lines_and_keeps_the_last_valid_one() {
        let good = line("1", "1", "1", "1");
        let newer = line("2", "2", "2", "2");
        let bad = line("x", "1", "1", "1");
        let p = pressure(&format!(
            "cpu {good}\nSOME {good}\n\nsome\nsome {good}\nsome {newer}\nsome {bad}\n"
        ));
        assert_eq!(p.some.unwrap().avg10, 2.0);
        assert!(p.full.is_none());
        assert_eq!(
            pressure(&format!("full {good}\n")).full.unwrap().total_us,
            1
        );
    }

    #[test]
    fn cpu_list_expands_ranges_and_singles() {
        for (text, want) in [
            ("0-3,8,10-11", vec![0, 1, 2, 3, 8, 10, 11]),
            ("7", vec![7]),
            ("3-3", vec![3]),
            ("0-0,5-5", vec![0, 5]),
            ("1,,2,", vec![1, 2]),
            (",", vec![]),
            ("  4-5 \n", vec![4, 5]),
            ("\n", vec![]),
            ("2,0", vec![2, 0]),
        ] {
            assert_eq!(cpu_list(text), Some(want), "{text:?}");
        }
    }

    #[test]
    fn cpu_list_is_bounded_at_65536_cpus() {
        assert_eq!(cpu_list("65535"), Some(vec![65_535]));
        assert_eq!(cpu_list("0-65535").map(|v| v.len()), Some(65_536));
        assert_eq!(cpu_list("65535-65535"), Some(vec![65_535]));
        for text in [
            "65536",
            "0-65536",
            "65536-65536",
            "4294967295",
            "0-4294967295",
            "4294967296",
        ] {
            assert_eq!(cpu_list(text), None, "{text}");
        }
    }

    #[test]
    fn cpu_list_rejects_malformed_syntax() {
        for text in [
            "x", "1-", "-1", "1-x", "x-1", "3-2", "1-2-3", "1, 2", "1 -2", "+", "1;2", "1.5", "-",
            "--",
        ] {
            assert_eq!(cpu_list(text), None, "{text:?}");
        }
    }
}
