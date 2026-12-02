// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Hardware sensors (hwmon, thermal zones), RAPL power and batteries.
//!
//! hwmon numbering is not stable and says nothing about what a sensor
//! measures; entities are keyed by chip name plus attribute and labelled
//! with the driver's own label. Units follow the hwmon ABI: millidegrees,
//! millivolts, milliamps, microwatts, microjoules. Battery energy (µWh) and
//! charge (µAh) are different quantities and are never mixed.

use std::collections::HashMap;
use std::time::Duration;

use rtop_core::counter::RateTracker;
use rtop_core::{
    CollectorId, EdgeKind, EntityId, EntityKind, GraphPatch, Metric, NodeUpdate, Scope, Timestamp,
    Unavailable,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use crate::rapl;
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("sensors");
/// Passes between rediscoveries of hwmon chips and their static attributes.
const DISCOVERY_REFRESH: u32 = 30;

/// Static description of one hwmon input.
#[derive(Debug, Clone)]
struct SensorSpec {
    id: EntityId,
    input: String,
    alarm: Option<String>,
    chip_key: String,
    label: String,
    kind: &'static str,
    unit: &'static str,
    scale: f64,
    max: Option<f64>,
    crit: Option<f64>,
    min: Option<f64>,
    /// Last read took over SLOW_READ (an NVMe admin command, an embedded
    /// controller transaction): refresh only every SLOW_EVERY passes.
    slow: bool,
    last: Option<Result<f64, Unavailable>>,
}

const SLOW_READ: std::time::Duration = std::time::Duration::from_millis(1);
const SLOW_EVERY: u32 = 5;

fn discover_hwmon(fs: &dyn KernelFs) -> Vec<SensorSpec> {
    let mut out = Vec::new();
    let mut chip_names: HashMap<String, u32> = HashMap::new();
    for hw in sorted_dir(fs, "/sys/class/hwmon") {
        let base = format!("/sys/class/hwmon/{hw}");
        let chip = fs
            .read_attr(&format!("{base}/name"))
            .unwrap_or_else(|_| hw.clone());
        // Two chips with the same driver name get distinct keys.
        let seq = chip_names.entry(chip.clone()).or_insert(0);
        let chip_key = if *seq == 0 {
            chip.clone()
        } else {
            format!("{chip}#{seq}")
        };
        *seq += 1;
        let attrs = sorted_dir(fs, &base);
        for stem in attrs.iter().filter_map(|a| a.strip_suffix("_input")) {
            if out.len() >= MAX_SENSORS {
                return out;
            }
            out.extend(sensor(fs, &base, &chip_key, &attrs, stem));
        }
    }
    out
}
const MAX_SENSORS: usize = 4096;

/// What an hwmon input class measures: kind, unit and the scale of its
/// raw value.
const CLASSES: [(&str, &str, &str, f64); 7] = [
    ("temp", "temperature", "celsius", 1e-3),
    ("fan", "fan", "rpm", 1.0),
    ("in", "voltage", "volts", 1e-3),
    ("curr", "current", "amperes", 1e-3),
    ("power", "power", "watts", 1e-6),
    ("humidity", "humidity", "percent", 1e-3),
    ("freq", "frequency", "hertz", 1.0),
];

/// The sensor whose input is `<stem>_input` in the chip at `base`, unless
/// its class is not one rtop reads.
fn sensor(
    fs: &dyn KernelFs,
    base: &str,
    chip_key: &str,
    attrs: &[String],
    stem: &str,
) -> Option<SensorSpec> {
    let class = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let &(_, kind, unit, scale) = CLASSES.iter().find(|(c, ..)| *c == class)?;
    let has = |suffix: &str| attrs.iter().any(|a| a == &format!("{stem}_{suffix}"));
    let threshold = |suffix: &str| {
        has(suffix)
            .then(|| {
                fs.read_i64(&format!("{base}/{stem}_{suffix}"))
                    .ok()
                    .map(|v| v as f64 * scale)
            })
            .flatten()
    };
    Some(SensorSpec {
        id: EntityId::new(EntityKind::Sensor, format_args!("{chip_key}/{stem}")),
        input: format!("{base}/{stem}_input"),
        alarm: has("alarm").then(|| format!("{base}/{stem}_alarm")),
        label: if has("label") {
            fs.read_attr(&format!("{base}/{stem}_label"))
                .unwrap_or_else(|_| stem.to_owned())
        } else {
            stem.to_owned()
        },
        chip_key: chip_key.to_owned(),
        kind,
        unit,
        scale,
        max: threshold("max"),
        crit: threshold("crit"),
        min: threshold("min"),
        slow: false,
        last: None,
    })
}

#[derive(Debug)]
pub struct SensorCollector {
    env: Env,
    rates: RateTracker<String>,
    specs: Vec<SensorSpec>,
    specs_age: u32,
}

impl SensorCollector {
    pub fn new(env: Env) -> Self {
        SensorCollector {
            env,
            rates: RateTracker::new(),
            specs: Vec::new(),
            specs_age: 0,
        }
    }
}

fn sorted_dir(fs: &dyn KernelFs, path: &str) -> Vec<String> {
    let mut v = fs.read_dir(path).unwrap_or_default();
    v.sort_by_key(|s| (s.len(), s.clone()));
    v
}

impl Collector for SensorCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(4),
            isolation: Isolation::MayBlock,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::Sensor))
            .complete(Scope::Nodes(EntityKind::Battery))
            .complete(Scope::Nodes(EntityKind::PowerSupply))
            .complete(Scope::Edges(EdgeKind::Measures));
        self.rates.begin();
        let hottest = self.hwmon(&mut patch);
        thermal_zones(self.env.fs.as_ref(), &mut patch);
        let package_power = self.rapl(&mut patch, ctx.now);
        self.rates.sweep();
        let on_battery = power_supplies(self.env.fs.as_ref(), &mut patch);
        let mut h = NodeUpdate::new(EntityKind::Host, EntityId::host());
        if let Some((t, label)) = hottest {
            h = h
                .metric("temperature_max_celsius", Metric::f64(t))
                .text("hottest_sensor", &label);
        }
        if let Some(p) = package_power {
            h = h.metric("cpu_package_power_w", Metric::f64(p));
        }
        if let Some(b) = on_battery {
            h = h.attr("on_battery", b);
        }
        patch.node(h);
        Ok(Sample {
            patch,
            degraded: None,
        })
    }
}

impl SensorCollector {
    /// Every hwmon sensor; the hottest temperature and its name.
    ///
    /// Sensor names, labels and thresholds are static: they are discovered
    /// every DISCOVERY_REFRESH passes; each sample then reads only the live
    /// `*_input` (and alarm) attributes.
    fn hwmon(&mut self, patch: &mut GraphPatch) -> Option<(f64, String)> {
        let (fs, clock) = (self.env.fs.clone(), self.env.clock.clone());
        let fs = fs.as_ref();
        if self.specs_age == 0 || self.specs_age >= DISCOVERY_REFRESH {
            self.specs = discover_hwmon(fs);
            self.specs_age = 0;
        }
        self.specs_age += 1;
        let pass = self.specs_age;
        let mut hottest: Option<(f64, String)> = None;
        for sp in &mut self.specs {
            let name = format!("{} {}", sp.chip_key, sp.label);
            let mut n = NodeUpdate::new(EntityKind::Sensor, sp.id.clone())
                .text("name", &name)
                .text("chip", &sp.chip_key)
                .text("label", &sp.label)
                .attr("sensor_kind", sp.kind)
                .attr("unit", sp.unit);
            let value = match (&sp.last, sp.slow && !pass.is_multiple_of(SLOW_EVERY)) {
                (Some(last), true) => *last,
                _ => {
                    let started = clock.now();
                    let v = fs
                        .read_i64(&sp.input)
                        .map(|v| v as f64 * sp.scale)
                        .map_err(|e| crate::unavailable_from(&e));
                    sp.slow = clock.now().saturating_since(started) > SLOW_READ;
                    sp.last = Some(v);
                    v
                }
            };
            n.push_metric("value", value.map_or_else(Metric::unavailable, Metric::f64));
            for (key, v) in [("max", sp.max), ("critical", sp.crit), ("min", sp.min)] {
                if let Some(v) = v {
                    n.push_metric(key, Metric::f64(v));
                }
            }
            if let Some(a) = sp.alarm.as_ref().and_then(|path| fs.read_u64(path).ok()) {
                n = n.attr("alarm", a != 0);
            }
            if let (Ok(v), "temperature") = (value, sp.kind)
                && hottest.as_ref().is_none_or(|(h, _)| v > *h)
            {
                hottest = Some((v, name));
            }
            patch.node(n);
        }
        hottest
    }

    /// RAPL energy counters as average power over the sample interval; the
    /// processor's power, summed over its primary packages.
    fn rapl(&mut self, patch: &mut GraphPatch, now: Timestamp) -> Option<f64> {
        let fs = self.env.fs.as_ref();
        let mut package_power = None;
        for domain in &rapl::domains(fs) {
            let id = EntityId::new(EntityKind::Sensor, format_args!("rapl/{}", domain.zone));
            let m = rapl::power(fs, domain, &mut self.rates, domain.zone.clone(), now);
            if domain.is_primary_package() {
                package_power = m.as_f64().map(|p| package_power.unwrap_or(0.0) + p);
            }
            let mut n = NodeUpdate::new(EntityKind::Sensor, id)
                .text("name", &format!("RAPL {} ({})", domain.name, domain.zone))
                .text("chip", "rapl")
                .text("label", &domain.name)
                .attr("sensor_kind", "power")
                .attr("unit", "watts");
            n.push_metric("value", m);
            patch.node(n);
        }
        package_power
    }
}

/// Thermal zones without a hwmon device of their own (those are hwmon
/// sensors already; reading them twice doubles a slow ACPI/EC query).
fn thermal_zones(fs: &dyn KernelFs, patch: &mut GraphPatch) {
    let zones = sorted_dir(fs, "/sys/class/thermal");
    for z in zones.iter().filter(|z| z.starts_with("thermal_zone")) {
        let base = format!("/sys/class/thermal/{z}");
        if sorted_dir(fs, &base).iter().any(|e| e.starts_with("hwmon")) {
            continue;
        }
        let ty = fs
            .read_attr(&format!("{base}/type"))
            .unwrap_or_else(|_| z.clone());
        let id = EntityId::new(EntityKind::Sensor, format_args!("thermal/{z}"));
        let mut n = NodeUpdate::new(EntityKind::Sensor, id)
            .text("name", &ty)
            .text("chip", "thermal")
            .text("label", &ty)
            .attr("sensor_kind", "temperature")
            .attr("unit", "celsius");
        let temp = fs.read_i64(&format!("{base}/temp"));
        n.push_metric(
            "value",
            temp.map_or_else(
                |e| Metric::unavailable(crate::unavailable_from(&e)),
                |v| Metric::f64(v as f64 / 1000.0),
            ),
        );
        patch.node(n);
    }
}

/// Batteries and mains or USB supplies; whether the last battery seen is
/// discharging.
fn power_supplies(fs: &dyn KernelFs, patch: &mut GraphPatch) -> Option<bool> {
    let mut on_battery = None;
    for ps in sorted_dir(fs, "/sys/class/power_supply") {
        let base = format!("/sys/class/power_supply/{ps}");
        let ty = fs.read_attr(&format!("{base}/type")).unwrap_or_default();
        if ty == "Battery" {
            let (node, discharging) = battery(fs, &base, &ps);
            patch.node(node);
            on_battery = Some(discharging);
        } else if ty == "Mains" || ty == "USB" {
            let mut n = NodeUpdate::new(
                EntityKind::PowerSupply,
                EntityId::new(EntityKind::PowerSupply, &ps),
            )
            .text("name", &ps)
            .attr("supply_type", ty);
            if let Ok(o) = fs.read_i64(&format!("{base}/online")) {
                n = n.attr("online", o == 1);
            }
            patch.node(n);
        }
    }
    on_battery
}

/// A battery: charge, energy, power, health and time left; whether it is
/// discharging.
fn battery(fs: &dyn KernelFs, base: &str, ps: &str) -> (NodeUpdate, bool) {
    let num = |f: &str| fs.read_i64(&format!("{base}/{f}")).ok();
    let mut n = NodeUpdate::new(EntityKind::Battery, EntityId::new(EntityKind::Battery, ps))
        .text("name", ps);
    for (attr, key) in [
        ("status", "status"),
        ("manufacturer", "manufacturer"),
        ("model_name", "model"),
        ("technology", "technology"),
        ("capacity_level", "capacity_level"),
    ] {
        if let Ok(v) = fs.read_attr(&format!("{base}/{attr}")) {
            n = n.text(key, v.trim());
        }
    }
    let status = fs.read_attr(&format!("{base}/status")).unwrap_or_default();
    let opt = |v: Option<f64>| v.map_or(Metric::unavailable(Unavailable::Unsupported), Metric::f64);
    for (key, file, scale) in [
        ("capacity_percent", "capacity", 1.0),
        ("energy_now_wh", "energy_now", 1e-6),
        ("energy_full_wh", "energy_full", 1e-6),
        ("energy_full_design_wh", "energy_full_design", 1e-6),
        ("charge_now_ah", "charge_now", 1e-6),
        ("charge_full_ah", "charge_full", 1e-6),
        ("voltage_v", "voltage_now", 1e-6),
        ("current_a", "current_now", 1e-6),
        ("cycle_count", "cycle_count", 1.0),
    ] {
        n.push_metric(key, opt(num(file).map(|v| v as f64 * scale)));
    }
    // Power: reported directly, or V*I. Health: full / design.
    let power = num("power_now").map(|p| p as f64 * 1e-6).or_else(|| {
        num("voltage_now")
            .zip(num("current_now"))
            .map(|(v, i)| (v as f64 * 1e-6) * (i as f64 * 1e-6).abs())
    });
    n.push_metric("power_w", opt(power));
    let health = num("energy_full")
        .zip(num("energy_full_design"))
        .or_else(|| num("charge_full").zip(num("charge_full_design")))
        .filter(|(_, d)| *d > 0)
        .map(|(f, d)| 100.0 * f as f64 / d as f64);
    n.push_metric("health_percent", opt(health));
    // Remaining time from like quantities only (Wh / W or Ah / A).
    let discharging = status == "Discharging";
    let remaining = discharging
        .then(|| {
            num("energy_now")
                .zip(power.map(|p| p / 1e-6))
                .map(|(e, p)| e as f64 / p)
                .or_else(|| {
                    num("charge_now")
                        .zip(num("current_now"))
                        .map(|(c, i)| c as f64 / (i as f64).abs())
                })
        })
        .flatten();
    n.push_metric(
        "time_remaining_seconds",
        remaining
            .filter(|r| r.is_finite() && *r > 0.0)
            .map_or(Metric::unavailable(Unavailable::NotMeasurable), |h| {
                Metric::f64(h * 3600.0)
            }),
    );
    (n, discharging)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{Node, SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;
    use std::sync::Arc;

    fn sample(c: &mut SensorCollector, secs: u64) -> SystemGraph {
        let s = c
            .sample(&SampleContext {
                now: Timestamp::from_millis(secs * 1000),
                sequence: secs,
            })
            .unwrap();
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        g
    }

    fn sensor<'g>(g: &'g SystemGraph, id: &str) -> &'g Node {
        g.node(&EntityId::new(EntityKind::Sensor, id)).unwrap()
    }

    #[test]
    fn hwmon_inputs_become_sensors_with_their_thresholds() {
        let fs = MemoryKernelFs::new();
        let hw = "/sys/class/hwmon";
        for (chip, dir) in [
            ("coretemp", "hwmon0"),
            ("coretemp", "hwmon1"),
            ("nct6798", "hwmon2"),
        ] {
            fs.file(&format!("{hw}/{dir}/name"), format!("{chip}\n"));
        }
        fs.file(&format!("{hw}/hwmon0/temp1_input"), "45000\n");
        fs.file(&format!("{hw}/hwmon0/temp1_label"), "Package id 0\n");
        fs.file(&format!("{hw}/hwmon0/temp1_max"), "80000\n");
        fs.file(&format!("{hw}/hwmon0/temp1_crit"), "100000\n");
        fs.file(&format!("{hw}/hwmon0/temp1_crit_alarm"), "0\n");
        fs.file(&format!("{hw}/hwmon0/temp1_alarm"), "1\n");
        fs.file(&format!("{hw}/hwmon1/temp1_input"), "61000\n");
        fs.file(&format!("{hw}/hwmon2/fan1_input"), "1200\n");
        fs.file(&format!("{hw}/hwmon2/fan1_min"), "300\n");
        fs.file(&format!("{hw}/hwmon2/in0_input"), "1100\n");
        fs.file(&format!("{hw}/hwmon2/power1_input"), "5000000\n");
        fs.file(&format!("{hw}/hwmon2/intrusion0_input"), "0\n");
        fs.fail(
            &format!("{hw}/hwmon2/curr1_input"),
            rtop_linux::KernelError::PermissionDenied,
        );
        // A thermal zone with its own hwmon device is that hwmon sensor.
        fs.file("/sys/class/thermal/thermal_zone0/type", "acpitz\n");
        fs.file("/sys/class/thermal/thermal_zone0/temp", "50321\n");
        fs.file("/sys/class/thermal/thermal_zone1/temp", "99000\n");
        fs.dir("/sys/class/thermal/thermal_zone1/hwmon3");
        fs.file("/sys/class/thermal/cooling_device0/type", "fan\n");
        let mut c = SensorCollector::new(Env::simulated(Arc::new(fs), Arc::default()));
        let g = sample(&mut c, 1);
        let pkg = sensor(&g, "coretemp/temp1");
        assert_eq!(pkg.text("name"), Some("coretemp Package id 0"));
        assert_eq!(
            (pkg.f64("value"), pkg.f64("max"), pkg.f64("critical")),
            (Some(45.0), Some(80.0), Some(100.0))
        );
        assert_eq!(pkg.attr("alarm"), Some(&rtop_core::Attr::Bool(true)));
        // The second chip of one driver gets its own key.
        assert_eq!(sensor(&g, "coretemp#1/temp1").text("label"), Some("temp1"));
        let fan = sensor(&g, "nct6798/fan1");
        assert_eq!(
            (fan.text("unit"), fan.f64("value"), fan.f64("min")),
            (Some("rpm"), Some(1200.0), Some(300.0))
        );
        assert_eq!(sensor(&g, "nct6798/in0").f64("value"), Some(1.1));
        assert_eq!(sensor(&g, "nct6798/power1").f64("value"), Some(5.0));
        assert!(
            g.node(&EntityId::new(EntityKind::Sensor, "nct6798/intrusion0"))
                .is_none()
        );
        assert_eq!(
            sensor(&g, "nct6798/curr1").metric("value").copied(),
            Some(Metric::unavailable(Unavailable::PermissionDenied))
        );
        let zone = sensor(&g, "thermal/thermal_zone0");
        assert_eq!(zone.text("name"), Some("acpitz"));
        assert_eq!(zone.f64("value"), Some(50.321), "millidegrees");
        assert!(
            g.node(&EntityId::new(EntityKind::Sensor, "thermal/thermal_zone1"))
                .is_none()
        );
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(h.f64("temperature_max_celsius"), Some(61.0));
        assert_eq!(h.text("hottest_sensor"), Some("coretemp#1 temp1"));
        assert_eq!(h.attr("on_battery"), None);
    }

    #[test]
    fn of_equally_hot_sensors_the_first_is_named_hottest() {
        let fs = MemoryKernelFs::new();
        fs.file("/sys/class/hwmon/hwmon0/name", "chip\n");
        for t in ["temp1", "temp2"] {
            fs.file(&format!("/sys/class/hwmon/hwmon0/{t}_input"), "70000\n");
        }
        let mut c = SensorCollector::new(Env::simulated(Arc::new(fs), Arc::default()));
        let g = sample(&mut c, 1);
        let h = g.node(&EntityId::host()).unwrap();
        assert_eq!(h.text("hottest_sensor"), Some("chip temp1"));
    }

    #[test]
    fn discovery_is_bounded_and_repeated_every_thirty_passes() {
        let fs = Arc::new(MemoryKernelFs::new());
        for chip in 0..MAX_SENSORS / 100 + 1 {
            for i in 0..100 {
                let input = format!("/sys/class/hwmon/hwmon{chip}/temp{i}_input");
                fs.file(&input, "1000\n");
            }
        }
        let mut c = SensorCollector::new(Env::simulated(fs.clone(), Arc::default()));
        let count = |g: &SystemGraph| g.nodes_of(EntityKind::Sensor).count();
        assert_eq!(count(&sample(&mut c, 1)), MAX_SENSORS);

        let fs = Arc::new(MemoryKernelFs::new());
        fs.file("/sys/class/hwmon/hwmon0/name", "chip\n");
        fs.file("/sys/class/hwmon/hwmon0/temp1_input", "1000\n");
        let mut c = SensorCollector::new(Env::simulated(fs.clone(), Arc::default()));
        assert_eq!(count(&sample(&mut c, 1)), 1);
        fs.file("/sys/class/hwmon/hwmon0/temp2_input", "2000\n");
        for pass in 2..=u64::from(DISCOVERY_REFRESH) {
            assert_eq!(count(&sample(&mut c, pass)), 1, "pass {pass}");
        }
        let pass = u64::from(DISCOVERY_REFRESH) + 1;
        assert_eq!(count(&sample(&mut c, pass)), 2);
    }

    #[test]
    fn a_slow_sensor_is_read_every_fifth_pass() {
        let fs = MemoryKernelFs::new();
        fs.file("/sys/class/hwmon/hwmon0/name", "nvme\n");
        fs.slow(
            "/sys/class/hwmon/hwmon0/temp1_input",
            Duration::from_millis(5),
            "40000\n",
        );
        let fs = Arc::new(fs);
        let mut c = SensorCollector::new(Env::simulated(fs.clone(), Arc::default()));
        let value = |g: &SystemGraph| sensor(g, "nvme/temp1").f64("value");
        assert_eq!(value(&sample(&mut c, 1)), Some(40.0));
        fs.slow(
            "/sys/class/hwmon/hwmon0/temp1_input",
            Duration::from_millis(5),
            "41000\n",
        );
        // Passes 2, 3 and 4 show the last value; pass 5 reads again.
        for pass in 2..=4 {
            assert_eq!(value(&sample(&mut c, pass)), Some(40.0), "pass {pass}");
        }
        assert_eq!(value(&sample(&mut c, 5)), Some(41.0));
    }

    /// A clock that moves on by `step` every time it is read.
    #[derive(Debug)]
    struct Stepping {
        ms: std::sync::atomic::AtomicU64,
        step: u64,
    }

    impl rtop_core::Clock for Stepping {
        fn now(&self) -> rtop_core::Timestamp {
            let ms = self
                .ms
                .fetch_add(self.step, std::sync::atomic::Ordering::Relaxed);
            rtop_core::Timestamp::from_millis(ms + self.step)
        }
    }

    #[test]
    fn a_read_taking_exactly_the_slow_threshold_is_not_slow() {
        let fs = MemoryKernelFs::new();
        fs.file("/sys/class/hwmon/hwmon0/name", "nvme\n");
        fs.file("/sys/class/hwmon/hwmon0/temp1_input", "40000\n");
        let fs = Arc::new(fs);
        let mut env = Env::simulated(fs.clone(), Arc::default());
        env.clock = Arc::new(Stepping {
            ms: 0.into(),
            step: SLOW_READ.as_millis() as u64,
        });
        let mut c = SensorCollector::new(env);
        sample(&mut c, 1);
        fs.file("/sys/class/hwmon/hwmon0/temp1_input", "41000\n");
        // Read again on the next pass: it was not slow.
        let g = sample(&mut c, 2);
        assert_eq!(sensor(&g, "nvme/temp1").f64("value"), Some(41.0));
    }

    #[test]
    fn batteries_and_mains_report_charge_power_health_and_time_left() {
        let fs = MemoryKernelFs::new();
        let ps = "/sys/class/power_supply";
        for (f, v) in [
            ("type", "Battery"),
            ("status", "Discharging"),
            ("manufacturer", "Demo"),
            ("capacity", "80"),
            ("energy_now", "40000000"),
            ("energy_full", "45000000"),
            ("energy_full_design", "50000000"),
            ("power_now", "10000000"),
            ("cycle_count", "120"),
        ] {
            fs.file(&format!("{ps}/BAT0/{f}"), format!("{v}\n"));
        }
        // A charge-reporting battery: power from V*I, health from charge.
        for (f, v) in [
            ("type", "Battery"),
            ("status", "Charging"),
            ("charge_now", "2000000"),
            ("charge_full", "3000000"),
            ("charge_full_design", "4000000"),
            ("voltage_now", "12000000"),
            ("current_now", "-500000"),
        ] {
            fs.file(&format!("{ps}/BAT1/{f}"), format!("{v}\n"));
        }
        // Discharging with nothing left, or with no draw: no time to report.
        for (bat, energy, power) in [("BAT2", "0", "10000000"), ("BAT3", "1000000", "0")] {
            for (f, v) in [
                ("type", "Battery"),
                ("status", "Discharging"),
                ("energy_now", energy),
                ("power_now", power),
            ] {
                fs.file(&format!("{ps}/{bat}/{f}"), format!("{v}\n"));
            }
        }
        fs.file(&format!("{ps}/AC/type"), "Mains\n");
        fs.file(&format!("{ps}/AC/online"), "0\n");
        // A USB supply that does not say whether it is online; a supply of
        // another kind is not listed.
        fs.file(&format!("{ps}/usb0/type"), "USB\n");
        fs.file(&format!("{ps}/ups0/type"), "UPS\n");
        fs.file(&format!("{ps}/hid-mouse/type"), "Battery\n");
        let mut c = SensorCollector::new(Env::simulated(Arc::new(fs), Arc::default()));
        let g = sample(&mut c, 1);
        let bat = |n: &str| g.node(&EntityId::new(EntityKind::Battery, n)).unwrap();
        let b0 = bat("BAT0");
        assert_eq!(
            (b0.text("status"), b0.text("manufacturer")),
            (Some("Discharging"), Some("Demo"))
        );
        assert_eq!(
            (
                b0.f64("capacity_percent"),
                b0.f64("energy_now_wh"),
                b0.f64("power_w")
            ),
            (Some(80.0), Some(40.0), Some(10.0))
        );
        assert_eq!(
            (b0.f64("health_percent"), b0.f64("time_remaining_seconds")),
            (Some(90.0), Some(14400.0))
        );
        assert_eq!(b0.f64("cycle_count"), Some(120.0));
        let b1 = bat("BAT1");
        assert_eq!(
            (b1.f64("power_w"), b1.f64("health_percent")),
            (Some(6.0), Some(75.0))
        );
        for b in ["BAT1", "BAT2", "BAT3"] {
            assert_eq!(
                bat(b).metric("time_remaining_seconds").copied(),
                Some(Metric::unavailable(Unavailable::NotMeasurable)),
                "{b}"
            );
        }
        assert_eq!(
            b1.metric("energy_now_wh").copied(),
            Some(Metric::unavailable(Unavailable::Unsupported))
        );
        let ac = g
            .node(&EntityId::new(EntityKind::PowerSupply, "AC"))
            .unwrap();
        assert_eq!(
            (ac.text("supply_type"), ac.attr("online")),
            (Some("Mains"), Some(&rtop_core::Attr::Bool(false)))
        );
        let usb = g
            .node(&EntityId::new(EntityKind::PowerSupply, "usb0"))
            .unwrap();
        assert_eq!(
            (usb.text("supply_type"), usb.attr("online")),
            (Some("USB"), None)
        );
        assert!(
            g.node(&EntityId::new(EntityKind::PowerSupply, "ups0"))
                .is_none()
        );
        // The last battery seen decides: the mouse's has no status.
        assert_eq!(
            g.node(&EntityId::host()).unwrap().attr("on_battery"),
            Some(&rtop_core::Attr::Bool(false))
        );
    }

    #[test]
    fn package_power_sums_the_primary_rapl_packages() {
        let fs = Arc::new(MemoryKernelFs::new());
        let pc = "/sys/class/powercap";
        for (zone, name) in [
            ("intel-rapl:0", "package-0"),
            ("intel-rapl:1", "package-1"),
            ("intel-rapl:0:0", "core"),
            ("intel-rapl-mmio:0", "package-0"),
        ] {
            fs.file(&format!("{pc}/{zone}/name"), format!("{name}\n"));
            fs.file(&format!("{pc}/{zone}/energy_uj"), "1000000\n");
        }
        let mut c = SensorCollector::new(Env::simulated(fs.clone(), Arc::default()));
        let g = sample(&mut c, 1);
        assert_eq!(
            sensor(&g, "rapl/intel-rapl:0").metric("value").copied(),
            Some(Metric::unavailable(Unavailable::Pending))
        );
        assert_eq!(
            g.node(&EntityId::host())
                .unwrap()
                .f64("cpu_package_power_w"),
            None
        );
        for zone in [
            "intel-rapl:0",
            "intel-rapl:1",
            "intel-rapl:0:0",
            "intel-rapl-mmio:0",
        ] {
            fs.file(&format!("{pc}/{zone}/energy_uj"), "21000000\n");
        }
        let g = sample(&mut c, 3);
        assert_eq!(
            sensor(&g, "rapl/intel-rapl:0:0").text("name"),
            Some("RAPL core (intel-rapl:0:0)")
        );
        assert_eq!(
            sensor(&g, "rapl/intel-rapl-mmio:0").f64("value"),
            Some(10.0)
        );
        assert_eq!(
            g.node(&EntityId::host())
                .unwrap()
                .f64("cpu_package_power_w"),
            Some(20.0)
        );
    }
}
