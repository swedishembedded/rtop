// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for trustworthy host-wide
// throughput figures for its clients. If your team needs expertise in Linux
// performance monitoring then you can procure our services by sending an
// email to info@swedishembedded.com.

//! Host totals of paired rates (read and write, receive and transmit).

use rtop_core::{Metric, Unavailable};

/// The host-wide sum of a pair of per-device rates.
///
/// A device adds to the total only when both of its rates are known, so the
/// two sums always cover the same devices. Until one device has contributed
/// the total is pending, never a measured zero.
#[derive(Debug, Default)]
pub struct PairTotal {
    sums: [f64; 2],
    any: bool,
}

impl PairTotal {
    pub fn add(&mut self, first: &Metric, second: &Metric) {
        if let (Some(a), Some(b)) = (first.as_f64(), second.as_f64()) {
            self.sums[0] += a;
            self.sums[1] += b;
            self.any = true;
        }
    }

    pub fn metrics(&self) -> [Metric; 2] {
        self.sums.map(|v| {
            if self.any {
                Metric::f64(v)
            } else {
                Metric::unavailable(Unavailable::Pending)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_counts_only_when_both_rates_are_known() {
        let mut t = PairTotal::default();
        assert_eq!(t.metrics(), [Metric::unavailable(Unavailable::Pending); 2]);
        t.add(
            &Metric::f64(1.0),
            &Metric::unavailable(Unavailable::Pending),
        );
        t.add(
            &Metric::unavailable(Unavailable::CounterReset),
            &Metric::f64(5.0),
        );
        assert_eq!(t.metrics(), [Metric::unavailable(Unavailable::Pending); 2]);
        t.add(&Metric::f64(2.0), &Metric::f64(3.0));
        t.add(&Metric::f64(0.5), &Metric::f64(0.25));
        assert_eq!(t.metrics(), [Metric::f64(2.5), Metric::f64(3.25)]);
    }
}
