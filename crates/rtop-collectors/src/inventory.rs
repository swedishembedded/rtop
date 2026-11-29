// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Kernel interfaces present on a machine that no collector reads yet, so a
//! run on new hardware shows what it does not cover. Only directory names are
//! read: no attribute of these interfaces is opened.

use rtop_linux::fs::KernelFs;

/// Class and bus directories whose entries are resources rtop does not
/// measure. An interface leaves this list when a collector reads it.
const UNCOLLECTED: [&str; 13] = [
    "/sys/class/infiniband",
    "/sys/class/fpga_manager",
    "/sys/class/fpga_region",
    "/sys/bus/dfl/devices",
    "/sys/bus/cxl/devices",
    "/sys/class/devfreq",
    "/sys/class/remoteproc",
    "/sys/class/video4linux",
    "/sys/class/dma",
    "/sys/class/uio",
    "/sys/devices/system/edac/mc",
    "/sys/class/watchdog",
    "/sys/bus/iio/devices",
];

/// Entries an interface lists at most.
const MAX_ENTRIES: usize = 64;

/// `(interface, entry names)` of every uncollected interface that has any.
pub fn uncollected(fs: &dyn KernelFs) -> Vec<(&'static str, Vec<String>)> {
    UNCOLLECTED
        .into_iter()
        .filter_map(|interface| {
            let mut entries = fs.read_dir(interface).ok()?;
            // Attribute files of the directory itself are not resources.
            entries.retain(|e| !["power", "subsystem", "uevent"].contains(&e.as_str()));
            entries.sort();
            entries.truncate(MAX_ENTRIES);
            let entries: Vec<String> = entries
                .iter()
                .map(|e| rtop_core::text::sanitize(e).into_owned())
                .collect();
            (!entries.is_empty()).then_some((interface, entries))
        })
        .collect()
}
