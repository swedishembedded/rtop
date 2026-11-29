// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for measuring integrated GPU load,
// clocks and throttling on Linux for its clients. If your team needs
// expertise in GPU observability then you can procure our services by sending
// an email to info@swedishembedded.com.

//! Intel GPUs driven by `i915`: per-GT load, clocks and throttle reasons,
//! engines, and for integrated parts the package they share.
//!
//! Load is derived from RC6, the GT's idle state: the share of the interval a
//! GT was not in it. It covers every user of the GPU and needs no privilege,
//! but counts a powered GT as busy, so it is published as an estimate.

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{Metric, NodeUpdate, Timestamp, Unavailable, Value};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use super::{package, pci};
use crate::rapl;

/// Metric keys of one GT.
struct Gt {
    dir: &'static str,
    awake: &'static str,
    /// `(metric, sysfs file)`.
    clocks: [(&'static str, &'static str); 9],
}

macro_rules! gt {
    ($gt:literal) => {
        Gt {
            dir: $gt,
            awake: concat!($gt, "_awake_percent"),
            clocks: [
                (concat!($gt, "_frequency_mhz"), "rps_act_freq_mhz"),
                (concat!($gt, "_requested_frequency_mhz"), "rps_cur_freq_mhz"),
                (concat!($gt, "_punit_frequency_mhz"), "punit_req_freq_mhz"),
                (concat!($gt, "_min_frequency_mhz"), "rps_min_freq_mhz"),
                (concat!($gt, "_max_frequency_mhz"), "rps_max_freq_mhz"),
                (concat!($gt, "_boost_frequency_mhz"), "rps_boost_freq_mhz"),
                (concat!($gt, "_rp0_frequency_mhz"), "rps_RP0_freq_mhz"),
                (concat!($gt, "_rp1_frequency_mhz"), "rps_RP1_freq_mhz"),
                (concat!($gt, "_rpn_frequency_mhz"), "rps_RPn_freq_mhz"),
            ],
        }
    };
}

const GTS: [Gt; 2] = [gt!("gt0"), gt!("gt1")];

/// Engine classes of `drm_i915_gem_engine_class`, as fdinfo names them.
const CLASSES: [&str; 5] = ["render", "copy", "video", "video-enhance", "compute"];

/// What a client scan can add up for this device.
#[derive(Debug, Default)]
pub struct Engines {
    /// Class and the number of engines of it.
    pub classes: Vec<(&'static str, u64)>,
}

pub fn sample(
    fs: &dyn KernelFs,
    n: &mut NodeUpdate,
    d: &pci::Device,
    card: &str,
    domains: &[rapl::Domain],
    rates: &mut RateTracker<(String, String)>,
    now: Timestamp,
) -> Engines {
    let base = format!("/sys/class/drm/{card}");
    for (key, file) in [
        ("frequency_mhz", "gt_act_freq_mhz"),
        ("frequency_requested_mhz", "gt_cur_freq_mhz"),
        ("frequency_min_mhz", "gt_min_freq_mhz"),
        ("frequency_max_mhz", "gt_max_freq_mhz"),
        ("frequency_boost_mhz", "gt_boost_freq_mhz"),
    ] {
        if let Ok(v) = fs.read_u64(&format!("{base}/{file}")) {
            n.push_metric(key, Metric::f64(v as f64));
        }
    }

    let mut busiest: Option<f64> = None;
    let mut pending = false;
    let mut reasons = Vec::new();
    let mut throttle_seen = false;
    for gt in &GTS {
        let dir = format!("{base}/gt/{}", gt.dir);
        let Ok(mut files) = fs.read_dir(&dir) else {
            continue;
        };
        files.sort();
        if let Ok(ms) = fs.read_u64(&format!("{dir}/rc6_residency_ms")) {
            let key = (d.pci.clone(), gt.awake.into());
            // Milliseconds idle per second; a tenth of that is the idle share.
            let awake = match rates.observe(key, ms, now, CounterWidth::Bits64) {
                Ok(idle) => {
                    let awake = (100.0 - idle / 10.0).clamp(0.0, 100.0);
                    busiest = Some(busiest.map_or(awake, |b| b.max(awake)));
                    Metric::Estimated(Value::F64(awake))
                }
                Err(e) => {
                    pending = true;
                    Metric::unavailable(e.into())
                }
            };
            n.push_metric(gt.awake, awake);
        }
        for (key, file) in gt.clocks {
            if let Ok(v) = fs.read_u64(&format!("{dir}/{file}")) {
                n.push_metric(key, Metric::f64(v as f64));
            }
        }
        for file in &files {
            let Some(reason) = file.strip_prefix("throttle_reason_") else {
                continue;
            };
            throttle_seen = true;
            // `status` only says that some other reason is set.
            if reason != "status" && fs.read_u64(&format!("{dir}/{file}")) == Ok(1) {
                reasons.push(format!("{}_{reason}", gt.dir));
            }
        }
    }
    n.push_metric(
        "gpu_usage_percent",
        match busiest {
            Some(b) => Metric::Estimated(Value::F64(b)),
            None => Metric::unavailable(if pending {
                Unavailable::Pending
            } else {
                Unavailable::NotMeasurable
            }),
        },
    );
    if throttle_seen {
        n.push_attr(
            "clock_event_reasons",
            if reasons.is_empty() {
                "none".to_owned()
            } else {
                reasons.join(",")
            },
        );
    }
    let engines = engines(fs, n, &base);
    if d.integrated() {
        package::sample(fs, n, &d.pci, domains, rates, now);
        // RAPL's "uncore" domain meters the integrated graphics.
        if let Some(domain) = domains.iter().find(|d| d.name == "uncore") {
            let key = (d.pci.clone(), "uncore_energy".into());
            n.push_metric("power_w", rapl::power(fs, domain, rates, key, now));
        }
    }
    engines
}

/// The engine list and capabilities of `…/cardN/engine`.
fn engines(fs: &dyn KernelFs, n: &mut NodeUpdate, base: &str) -> Engines {
    let mut names = fs.read_dir(&format!("{base}/engine")).unwrap_or_default();
    names.sort();
    let mut capabilities = Vec::new();
    let mut count = [0u64; CLASSES.len()];
    for e in &names {
        let attr = |f: &str| fs.read_attr(&format!("{base}/engine/{e}/{f}")).ok();
        if let Some(class) = attr("class").and_then(|c| c.parse::<usize>().ok())
            && let Some(c) = count.get_mut(class)
        {
            *c += 1;
        }
        if let Some(c) = attr("capabilities").filter(|c| !c.is_empty()) {
            capabilities.push(format!("{e}: {c}"));
        }
    }
    if !names.is_empty() {
        n.push_attr(
            "engines",
            rtop_core::text::sanitize(&names.join(" ")).into_owned(),
        );
    }
    if !capabilities.is_empty() {
        n.push_attr(
            "engine_capabilities",
            rtop_core::text::sanitize(&capabilities.join("; ")).into_owned(),
        );
    }
    Engines {
        classes: CLASSES
            .into_iter()
            .zip(count)
            .filter(|(_, c)| *c > 0)
            .collect(),
    }
}
