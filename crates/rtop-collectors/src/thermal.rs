// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for keeping hardware within its
// thermal limits for its clients. If your team needs expertise in Linux
// thermal management then you can procure our services by sending an email
// to info@swedishembedded.com.

//! The kernel's thermal framework: zones with their temperatures and trip
//! points, and the cooling devices that throttle hardware to keep them
//! below those points.
//!
//! A zone's critical trip is its critical threshold (as a hwmon sensor's
//! is), so the near-critical insight covers zones too. A cooling device is a
//! sensor whose value is how hard it throttles now (0 is not at all) against
//! the most it can; one that throttles a PCIe link names the function, and
//! is `observed_on` it.

use rtop_core::{
    EdgeKind, EdgeUpdate, EntityId, EntityKind, Evidence, GraphPatch, Metric, NodeUpdate,
};
use rtop_linux::fs::{KernelFs, KernelFsExt};

use crate::sensors::sorted_dir;

/// Zones (without a hwmon twin) and cooling devices.
pub fn thermal(fs: &dyn KernelFs, patch: &mut GraphPatch) {
    zones(fs, patch);
    cooling(fs, patch);
}

fn zones(fs: &dyn KernelFs, patch: &mut GraphPatch) {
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
        trips(fs, &base, &mut n);
        patch.node(n);
    }
}

/// The temperatures of a zone's trip points, by type, in °C.
fn trips(fs: &dyn KernelFs, base: &str, n: &mut NodeUpdate) {
    for i in 0..16 {
        let Ok(ty) = fs.read_attr(&format!("{base}/trip_point_{i}_type")) else {
            break;
        };
        let key = match ty.as_str() {
            "critical" => "critical",
            "hot" => "trip_hot_celsius",
            "passive" => "trip_passive_celsius",
            _ => continue,
        };
        if let Ok(t) = fs
            .read_i64(&format!("{base}/trip_point_{i}_temp"))
            .map(|t| t as f64 / 1000.0)
            && t > 0.0
        {
            n.push_metric(key, Metric::f64(t));
        }
    }
}

fn cooling(fs: &dyn KernelFs, patch: &mut GraphPatch) {
    for d in sorted_dir(fs, "/sys/class/thermal")
        .iter()
        .filter(|d| d.starts_with("cooling_device"))
    {
        let base = format!("/sys/class/thermal/{d}");
        let ty = fs
            .read_attr(&format!("{base}/type"))
            .unwrap_or_else(|_| d.clone());
        let id = EntityId::new(EntityKind::Sensor, format_args!("thermal/{d}"));
        let mut n = NodeUpdate::new(EntityKind::Sensor, id.clone())
            .authoritative()
            .text("name", &ty)
            .text("chip", "thermal")
            .text("label", &ty)
            .attr("sensor_kind", "cooling")
            .attr("unit", "state");
        for (key, file) in [("value", "cur_state"), ("max_cooling_state", "max_state")] {
            if let Ok(v) = fs.read_i64(&format!("{base}/{file}")) {
                n.push_metric(key, Metric::i64(v));
            }
        }
        patch.node(n);
        // `PCIe_Port_Link_Speed_0000:00:06.0` throttles that function's link.
        let pci = ty
            .rsplit('_')
            .next()
            .filter(|a| a.len() == 12 && a.as_bytes()[4] == b':');
        if let Some(address) = pci {
            patch.edge(EdgeUpdate::new(
                EdgeKind::ObservedOn,
                id,
                crate::pci::device_id(address),
                Evidence::KernelConfirmed,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_core::{CollectorId, SystemGraph, Timestamp};
    use rtop_linux::MemoryKernelFs;

    #[test]
    fn zones_have_their_trip_points_and_cooling_devices_their_state() {
        let fs = MemoryKernelFs::new();
        let z = "/sys/class/thermal/thermal_zone0";
        fs.file(&format!("{z}/type"), "acpitz\n");
        fs.file(&format!("{z}/temp"), "78000\n");
        for (i, ty, t) in [
            (0, "critical", "105000"),
            (1, "passive", "95000"),
            (2, "active", "60000"),
        ] {
            fs.file(&format!("{z}/trip_point_{i}_type"), format!("{ty}\n"));
            fs.file(&format!("{z}/trip_point_{i}_temp"), format!("{t}\n"));
        }
        let c = "/sys/class/thermal/cooling_device0";
        fs.file(&format!("{c}/type"), "PCIe_Port_Link_Speed_0000:00:06.0\n");
        fs.file(&format!("{c}/cur_state"), "1\n");
        fs.file(&format!("{c}/max_state"), "3\n");
        fs.file("/sys/class/thermal/cooling_device1/type", "Processor\n");
        fs.file("/sys/class/thermal/cooling_device1/cur_state", "0\n");
        let mut p = GraphPatch::new(CollectorId("t"), 1, Timestamp::ZERO);
        thermal(&fs, &mut p);
        let mut g = SystemGraph::default();
        g.apply(p);
        let zone = g
            .node(&EntityId::new(EntityKind::Sensor, "thermal/thermal_zone0"))
            .unwrap();
        assert_eq!(
            (
                zone.f64("value"),
                zone.f64("critical"),
                zone.f64("trip_passive_celsius"),
                zone.metric("trip_hot_celsius")
            ),
            (Some(78.0), Some(105.0), Some(95.0), None)
        );
        let link = EntityId::new(EntityKind::Sensor, "thermal/cooling_device0");
        let cd = g.node(&link).unwrap();
        assert_eq!(
            (
                cd.text("sensor_kind"),
                cd.f64("value"),
                cd.f64("max_cooling_state")
            ),
            (Some("cooling"), Some(1.0), Some(3.0))
        );
        let on: Vec<_> = g
            .edges_of(EdgeKind::ObservedOn)
            .map(|e| (e.key.source.clone(), e.key.target.clone()))
            .collect();
        assert_eq!(on, [(link, crate::pci::device_id("0000:00:06.0"))]);
    }
}
