// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The host entity: identity, uptime and load.

use std::time::Duration;

use rtop_core::{CollectorId, EntityId, EntityKind, Metric, NodeUpdate, Unavailable};
use rtop_linux::fs::KernelFsExt;
use rtop_linux::parse::system;

use crate::{Collector, CollectorError, Descriptor, Env, Isolation, SMALL, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("host");

#[derive(Debug)]
pub struct HostCollector {
    env: Env,
}

impl HostCollector {
    pub fn new(env: Env) -> Self {
        HostCollector { env }
    }
}

impl Collector for HostCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(2),
            isolation: Isolation::Fast,
            essential: true,
            nice: 0,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let fs = &self.env.fs;
        let load = fs
            .read_string("/proc/loadavg", SMALL)
            .map_err(|e| CollectorError::from_kernel("/proc/loadavg", &e))?;
        let load = system::loadavg(&load)
            .ok_or_else(|| CollectorError::new(Unavailable::InvalidData, "/proc/loadavg"))?;
        let mut n = NodeUpdate::new(EntityKind::Host, EntityId::host())
            .metric("load_1", Metric::f64(load.one))
            .metric("load_5", Metric::f64(load.five))
            .metric("load_15", Metric::f64(load.fifteen))
            .metric("tasks_runnable", Metric::u64(load.runnable))
            .metric("tasks_total", Metric::u64(load.tasks));
        let up = fs
            .read_string("/proc/uptime", SMALL)
            .ok()
            .and_then(|u| system::uptime(&u));
        n.push_metric(
            "uptime_seconds",
            up.map_or(Metric::unavailable(Unavailable::Unsupported), |u| {
                Metric::f64(u.0)
            }),
        );
        for (key, path) in [
            ("hostname", "/proc/sys/kernel/hostname"),
            ("kernel", "/proc/sys/kernel/osrelease"),
            ("boot_id", "/proc/sys/kernel/random/boot_id"),
        ] {
            if let Ok(v) = fs.read_attr(path) {
                n = n.text(key, v.trim());
            }
        }
        if let Ok(os) = fs.read_string("/etc/os-release", SMALL)
            && let Some(pretty) = os.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))
        {
            n = n.text("os", pretty.trim_matches('"'));
        }
        let mut patch = ctx.patch(ID);
        patch.node(n);
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::{host, na, sample, try_sample};
    use rtop_linux::{KernelError, MemoryKernelFs};
    use std::sync::Arc;

    const LOADAVG: &str = "0.52 0.41 0.30 3/412 9999\n";

    fn collector(fs: MemoryKernelFs) -> HostCollector {
        HostCollector::new(Env::simulated(Arc::new(fs), Arc::default()))
    }

    #[test]
    fn identity_load_and_uptime_are_published() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/loadavg", LOADAVG)
            .file("/proc/uptime", "3600.25 7000.50\n")
            .file("/proc/sys/kernel/hostname", "demo-host\n")
            .file("/proc/sys/kernel/osrelease", "6.8.0-demo\n")
            .file("/proc/sys/kernel/random/boot_id", "0123-4567\n")
            .file(
                "/etc/os-release",
                "NAME=\"Demo\"\nPRETTY_NAME=\"Demo Linux 1.0\"\nID=demo\n",
            );
        let g = sample(&mut collector(fs), 1);
        let h = host(&g);
        assert_eq!(
            [
                h.f64("load_1"),
                h.f64("load_5"),
                h.f64("load_15"),
                h.f64("tasks_runnable"),
                h.f64("tasks_total"),
                h.f64("uptime_seconds"),
            ],
            [
                Some(0.52),
                Some(0.41),
                Some(0.30),
                Some(3.0),
                Some(412.0),
                Some(3600.25)
            ]
        );
        assert_eq!(
            [
                h.text("hostname"),
                h.text("kernel"),
                h.text("boot_id"),
                h.text("os")
            ],
            [
                Some("demo-host"),
                Some("6.8.0-demo"),
                Some("0123-4567"),
                Some("Demo Linux 1.0")
            ]
        );
    }

    #[test]
    fn what_the_kernel_does_not_say_is_left_out_or_unavailable() {
        let fs = MemoryKernelFs::new();
        fs.file("/proc/loadavg", LOADAVG)
            .file("/proc/uptime", "garbage\n")
            .file("/proc/sys/kernel/hostname", "demo-host\n")
            .file("/etc/os-release", "NAME=Demo\nID=demo\n");
        let g = sample(&mut collector(fs), 1);
        let h = host(&g);
        assert_eq!(
            h.metric("uptime_seconds").copied(),
            na(Unavailable::Unsupported)
        );
        assert_eq!(h.text("hostname"), Some("demo-host"));
        assert_eq!(
            [h.text("kernel"), h.text("boot_id"), h.text("os")],
            [None; 3],
            "no file, no value; no PRETTY_NAME, no os"
        );
        let fs = MemoryKernelFs::new();
        fs.file("/proc/loadavg", LOADAVG);
        let g = sample(&mut collector(fs), 1);
        assert_eq!(
            host(&g).metric("uptime_seconds").copied(),
            na(Unavailable::Unsupported)
        );
        assert_eq!(host(&g).text("os"), None, "no os-release at all");
    }

    #[test]
    fn the_load_average_is_required() {
        let fs = MemoryKernelFs::new();
        fs.fail("/proc/loadavg", KernelError::PermissionDenied);
        let e = try_sample(&mut collector(fs), 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
        let fs = MemoryKernelFs::new();
        fs.file("/proc/loadavg", "not a load average\n");
        let e = try_sample(&mut collector(fs), 1).unwrap_err();
        assert_eq!(
            (e.reason, e.detail.as_str()),
            (Unavailable::InvalidData, "/proc/loadavg")
        );
    }
}
