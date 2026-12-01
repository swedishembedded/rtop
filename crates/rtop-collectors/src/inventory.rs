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

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_linux::MemoryKernelFs;

    #[test]
    fn interfaces_with_entries_are_listed_without_their_attribute_files() {
        let fs = MemoryKernelFs::new();
        fs.dir("/sys/class/watchdog/watchdog0")
            .dir("/sys/class/watchdog/power")
            .dir("/sys/class/watchdog/subsystem")
            .file("/sys/class/watchdog/uevent", "")
            .dir("/sys/class/dma/dma1chan0")
            .dir("/sys/class/dma/dma0chan0")
            .dir("/sys/class/uio/power")
            .dir("/sys/class/remoteproc/rproc\x1b[31m0");
        let listed = uncollected(&fs);
        let names: Vec<_> = listed.iter().map(|(i, e)| (*i, e.clone())).collect();
        assert_eq!(
            names,
            [
                ("/sys/class/remoteproc", vec!["rproc\\x1b[31m0".to_owned()]),
                (
                    "/sys/class/dma",
                    vec!["dma0chan0".to_owned(), "dma1chan0".to_owned()]
                ),
                ("/sys/class/watchdog", vec!["watchdog0".to_owned()]),
            ],
            "an interface holding only attribute files is not listed; control characters are escaped"
        );
    }

    #[test]
    fn a_long_interface_is_cut_to_its_bound() {
        let fs = MemoryKernelFs::new();
        for i in 0..MAX_ENTRIES + 10 {
            fs.dir(&format!("/sys/class/devfreq/dev{i:03}"));
        }
        let listed = uncollected(&fs);
        assert_eq!(listed.len(), 1);
        let entries = &listed[0].1;
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0], "dev000");
        assert_eq!(
            entries[MAX_ENTRIES - 1],
            format!("dev{:03}", MAX_ENTRIES - 1)
        );
    }

    #[test]
    fn a_machine_with_none_of_them_lists_nothing() {
        assert!(uncollected(&MemoryKernelFs::new()).is_empty());
    }
}
