// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Firewall rule activity from existing nftables counters.
//!
//! A rule becomes a `firewall_rule` entity with packet and byte totals and
//! rates. Rules without a counter are listed as uninstrumented with
//! unavailable metrics; rtop never adds counters to measure them. A rule
//! that is replaced gets a new handle, hence a new entity and baseline, so a
//! reload never produces a false spike.

use std::time::Duration;

use rtop_core::counter::{CounterWidth, RateTracker};
use rtop_core::{CollectorId, EntityId, EntityKind, Metric, NodeUpdate, Scope, Unavailable};
use rtop_linux::KernelError;

use crate::totals::PairTotal;
use crate::{Collector, CollectorError, Descriptor, Env, Isolation, Sample, SampleContext};

pub const ID: CollectorId = CollectorId("firewall");
const MAX_RULES: usize = 20_000;

#[derive(Debug)]
pub struct FirewallCollector {
    env: Env,
    rates: RateTracker<(String, bool)>,
}

impl FirewallCollector {
    pub fn new(env: Env) -> Self {
        FirewallCollector {
            env,
            rates: RateTracker::new(),
        }
    }
}

impl Collector for FirewallCollector {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: ID,
            interval: Duration::from_secs(2),
            timeout: Duration::from_secs(4),
            isolation: Isolation::Expensive,
            essential: false,
            nice: 5,
        }
    }

    fn sample(&mut self, ctx: &SampleContext) -> Result<Sample, CollectorError> {
        let rules = self.env.firewall.rules().map_err(|e| match e {
            KernelError::PermissionDenied => CollectorError::new(
                Unavailable::PermissionDenied,
                "reading nftables rules needs CAP_NET_ADMIN",
            ),
            other => CollectorError::from_kernel("nftables", &other),
        })?;
        let mut patch = ctx
            .patch(ID)
            .complete(Scope::Nodes(EntityKind::FirewallRule));
        // All packets and dropped packets per second.
        let (mut totals, mut counted) = (PairTotal::default(), 0u64);
        self.rates.begin();
        for r in rules.iter().take(MAX_RULES) {
            let key = format!("{}/{}/{}/{}", r.family, r.table, r.chain, r.handle);
            let verdict = r.verdict.clone().unwrap_or_else(|| "continue".into());
            let label = r
                .comment
                .clone()
                .unwrap_or_else(|| format!("{} {} #{}", r.table, r.chain, r.handle));
            let mut n = NodeUpdate::new(
                EntityKind::FirewallRule,
                EntityId::new(EntityKind::FirewallRule, &key),
            )
            .text("name", &label)
            .attr("family", r.family)
            .text("table", &r.table)
            .text("chain", &r.chain)
            .attr("handle", r.handle)
            .text("verdict", &verdict)
            .attr("instrumented", r.counter.is_some());
            match r.counter {
                Some((packets, bytes)) => {
                    counted += 1;
                    let p = self.rates.metric(
                        (key.clone(), false),
                        packets,
                        ctx.now,
                        CounterWidth::Bits64,
                    );
                    let b = self
                        .rates
                        .metric((key, true), bytes, ctx.now, CounterWidth::Bits64);
                    let dropped = if verdict == "drop" {
                        p
                    } else {
                        Metric::f64(0.0)
                    };
                    totals.add(&p, &dropped);
                    n.push_metric("packets_total", Metric::u64(packets));
                    n.push_metric("bytes_total", Metric::u64(bytes));
                    n.push_metric("packets_per_second", p);
                    n.push_metric("bytes_per_second", b);
                }
                None => {
                    // No counter: hits are unknown, not zero.
                    for k in [
                        "packets_total",
                        "bytes_total",
                        "packets_per_second",
                        "bytes_per_second",
                    ] {
                        n.push_metric(k, Metric::unavailable(Unavailable::NotMeasurable));
                    }
                }
            }
            patch.node(n);
        }
        self.rates.sweep();
        // Without a counted rule, traffic cannot be measured at all.
        let [pps, drop_pps] = match counted {
            0 => [Metric::unavailable(Unavailable::NotMeasurable); 2],
            _ => totals.metrics(),
        };
        patch.node(
            NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric("firewall_rules", Metric::u64(rules.len() as u64))
                .metric("firewall_counted_rules", Metric::u64(counted))
                .metric("firewall_packets_per_second", pps)
                .metric("firewall_drop_packets_per_second", drop_pps),
        );
        let degraded = (rules.len() > MAX_RULES)
            .then(|| format!("only the first {MAX_RULES} rules are tracked"));
        Ok(Sample { patch, degraded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support_tests::{host, na, sample, try_sample};
    use rtop_core::SystemGraph;
    use rtop_linux::nftables::{FirewallSource, Rule};
    use std::sync::{Arc, Mutex};

    /// A ruleset the test can change between samples.
    #[derive(Debug, Default)]
    struct FakeRules(Mutex<Option<Result<Vec<Rule>, KernelError>>>);

    impl FakeRules {
        fn set(&self, r: Result<Vec<Rule>, KernelError>) {
            *self.0.lock().unwrap() = Some(r);
        }
    }

    impl FirewallSource for FakeRules {
        fn rules(&self) -> Result<Vec<Rule>, KernelError> {
            self.0.lock().unwrap().clone().expect("rules were set")
        }
    }

    fn rule(handle: u64, counter: Option<(u64, u64)>, verdict: Option<&str>) -> Rule {
        Rule {
            family: "inet",
            table: "filter".into(),
            chain: "input".into(),
            handle,
            counter,
            verdict: verdict.map(str::to_owned),
            comment: None,
        }
    }

    fn setup(rules: Vec<Rule>) -> (Arc<FakeRules>, FirewallCollector) {
        let source = Arc::new(FakeRules::default());
        source.set(Ok(rules));
        let mut env = Env::simulated(Arc::new(rtop_linux::MemoryKernelFs::new()), Arc::default());
        env.firewall = source.clone();
        (source, FirewallCollector::new(env))
    }

    fn node<'g>(g: &'g SystemGraph, key: &str) -> &'g rtop_core::Node {
        g.node(&EntityId::new(EntityKind::FirewallRule, key))
            .unwrap_or_else(|| panic!("rule {key}"))
    }

    #[test]
    fn rules_become_entities_with_rates_and_host_totals() {
        let mut commented = rule(7, Some((1000, 100_000)), Some("drop"));
        commented.comment = Some("block scanners".into());
        let (source, mut c) = setup(vec![
            commented.clone(),
            rule(8, Some((500, 5000)), Some("accept")),
            rule(9, None, None),
        ]);
        let first = sample(&mut c, 1);
        let drop_rule = node(&first, "inet/filter/input/7");
        assert_eq!(
            drop_rule.metric("packets_per_second").copied(),
            na(Unavailable::Pending)
        );
        assert_eq!(drop_rule.f64("packets_total"), Some(1000.0));
        // Two seconds later: the drop rule saw 400 packets and 40 kB, the
        // accept rule 100 packets.
        commented.counter = Some((1400, 140_000));
        source.set(Ok(vec![
            commented,
            rule(8, Some((600, 5200)), Some("accept")),
            rule(9, None, None),
        ]));
        let g = sample(&mut c, 3);
        let r = node(&g, "inet/filter/input/7");
        assert_eq!(r.text("name"), Some("block scanners"));
        assert_eq!(
            [
                r.text("table"),
                r.text("chain"),
                r.text("verdict"),
                r.text("family")
            ],
            [Some("filter"), Some("input"), Some("drop"), Some("inet")]
        );
        assert_eq!(
            [
                r.f64("packets_per_second"),
                r.f64("bytes_per_second"),
                r.f64("bytes_total")
            ],
            [Some(200.0), Some(20_000.0), Some(140_000.0)]
        );
        assert_eq!(
            r.attr("instrumented"),
            Some(&rtop_core::Attr::Bool(true)),
            "a rule with a counter is instrumented"
        );
        let h = host(&g);
        assert_eq!(
            [
                h.f64("firewall_rules"),
                h.f64("firewall_counted_rules"),
                h.f64("firewall_packets_per_second"),
                h.f64("firewall_drop_packets_per_second"),
            ],
            [Some(3.0), Some(2.0), Some(250.0), Some(200.0)]
        );
    }

    #[test]
    fn a_rule_without_a_counter_is_listed_with_unknown_hits_never_zero() {
        let (_, mut c) = setup(vec![rule(9, None, None)]);
        let g = sample(&mut c, 1);
        let r = node(&g, "inet/filter/input/9");
        assert_eq!(r.text("name"), Some("filter input #9"));
        assert_eq!(r.text("verdict"), Some("continue"));
        assert_eq!(r.attr("instrumented"), Some(&rtop_core::Attr::Bool(false)));
        for key in [
            "packets_total",
            "bytes_total",
            "packets_per_second",
            "bytes_per_second",
        ] {
            assert_eq!(
                r.metric(key).copied(),
                na(Unavailable::NotMeasurable),
                "{key}"
            );
        }
        let h = host(&g);
        assert_eq!(
            [
                h.metric("firewall_packets_per_second").copied(),
                h.metric("firewall_drop_packets_per_second").copied()
            ],
            [na(Unavailable::NotMeasurable); 2]
        );
        assert_eq!(h.f64("firewall_counted_rules"), Some(0.0));
    }

    #[test]
    fn a_replaced_rule_starts_a_new_baseline_instead_of_a_spike_or_a_reset() {
        let (source, mut c) = setup(vec![rule(5, Some((9_000_000, 1)), Some("drop"))]);
        sample(&mut c, 1);
        source.set(Ok(vec![rule(6, Some((10, 1)), Some("drop"))]));
        let g = sample(&mut c, 2);
        assert!(
            g.node(&EntityId::new(
                EntityKind::FirewallRule,
                "inet/filter/input/5"
            ))
            .is_none(),
            "the old handle is gone"
        );
        assert_eq!(
            node(&g, "inet/filter/input/6")
                .metric("packets_per_second")
                .copied(),
            na(Unavailable::Pending)
        );
        // The same rule with a counter that went back (counters zeroed).
        source.set(Ok(vec![rule(6, Some((0, 0)), Some("drop"))]));
        let g = sample(&mut c, 3);
        assert_eq!(
            node(&g, "inet/filter/input/6")
                .metric("packets_per_second")
                .copied(),
            na(Unavailable::CounterReset)
        );
        // An unknown rate is not a zero in the host totals.
        assert_eq!(
            host(&g).metric("firewall_packets_per_second").copied(),
            na(Unavailable::Pending)
        );
    }

    #[test]
    fn host_totals_wait_for_a_known_rate() {
        let (_, mut c) = setup(vec![rule(5, Some((5, 5)), Some("drop"))]);
        let h = host(&sample(&mut c, 1)).clone();
        assert_eq!(
            [
                h.metric("firewall_packets_per_second").copied(),
                h.metric("firewall_drop_packets_per_second").copied()
            ],
            [na(Unavailable::Pending); 2]
        );
        assert_eq!(h.f64("firewall_counted_rules"), Some(1.0));
    }

    #[test]
    fn the_ruleset_is_required_and_a_denial_names_the_capability() {
        let (source, mut c) = setup(vec![]);
        source.set(Err(KernelError::PermissionDenied));
        let e = try_sample(&mut c, 1).unwrap_err();
        assert_eq!(e.reason, Unavailable::PermissionDenied);
        assert!(e.detail.contains("CAP_NET_ADMIN"), "{}", e.detail);
        source.set(Err(KernelError::Unsupported));
        let e = try_sample(&mut c, 2).unwrap_err();
        assert_eq!(e.reason, Unavailable::Unsupported);
        assert!(e.detail.starts_with("nftables:"), "{}", e.detail);
    }

    #[test]
    fn at_most_the_first_twenty_thousand_rules_are_tracked_and_the_rest_reported() {
        let many = |n: u64| (1..=n).map(|h| rule(h, None, None)).collect::<Vec<_>>();
        let (source, mut c) = setup(many(MAX_RULES as u64));
        let s = try_sample(&mut c, 1).unwrap();
        assert_eq!(s.degraded, None, "exactly the bound is not over it");
        source.set(Ok(many(MAX_RULES as u64 + 1)));
        let s = try_sample(&mut c, 2).unwrap();
        assert_eq!(
            s.degraded.as_deref(),
            Some("only the first 20000 rules are tracked")
        );
        let mut g = SystemGraph::default();
        g.apply(s.patch);
        assert_eq!(g.nodes_of(EntityKind::FirewallRule).count(), MAX_RULES);
        assert_eq!(
            host(&g).f64("firewall_rules"),
            Some(MAX_RULES as f64 + 1.0),
            "the host count is every rule, tracked or not"
        );
    }
}
