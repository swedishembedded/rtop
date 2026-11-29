// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The capability document (`rtop --capabilities`): for every resource, each
//! measurement it has with its status, the interfaces present that nothing
//! collects, and how every collector fared. A projection of the same graph as
//! `--stats`, so the two cannot disagree.

use rtop_core::{EntityKind, Metric, SystemGraph};

use crate::{Doc, SCHEMA_VERSION, collectors_doc};

/// Identifying attributes shown with each resource, where it has them.
const IDENTITY: [&str; 5] = ["name", "class", "driver", "provider", "pci_address"];

/// Kinds that are activity on the machine, not parts of it.
fn is_resource(kind: EntityKind) -> bool {
    !matches!(kind, EntityKind::Process | EntityKind::Socket)
}

fn status(m: &Metric) -> &'static str {
    match m {
        Metric::Valid(_) => "available",
        Metric::Estimated(_) => "estimated",
        Metric::Unavailable(reason) => reason.as_str(),
    }
}

/// `describe` gives a metric key its meaning; `uncollected` lists interfaces
/// with entries nothing reads.
pub fn capabilities(
    g: &SystemGraph,
    describe: &dyn Fn(&str) -> Option<&'static str>,
    uncollected: &[(&str, Vec<String>)],
) -> Doc {
    let resources = g
        .nodes()
        .filter(|n| is_resource(n.kind) && !n.metrics.is_empty())
        .map(|n| {
            let mut m = vec![
                ("id".to_owned(), Doc::str(n.id.as_str())),
                ("kind".to_owned(), Doc::str(n.kind.as_str())),
            ];
            for key in IDENTITY {
                if let Some(v) = n.text(key) {
                    m.push((key.to_owned(), Doc::str(v)));
                }
            }
            let measured = n
                .metrics
                .iter()
                .map(|(key, e)| {
                    let mut c = vec![("status".to_owned(), Doc::str(status(&e.metric)))];
                    if let Some(d) = describe(key) {
                        c.push(("description".to_owned(), Doc::str(d)));
                    }
                    ((*key).to_owned(), Doc::Map(c))
                })
                .collect();
            m.push(("capabilities".to_owned(), Doc::Map(measured)));
            Doc::Map(m)
        })
        .collect();
    let uncollected = uncollected
        .iter()
        .map(|(interface, entries)| {
            Doc::Map(vec![
                ("interface".to_owned(), Doc::str(interface)),
                ("status".to_owned(), Doc::str("unimplemented")),
                (
                    "entries".to_owned(),
                    Doc::List(entries.iter().map(|e| Doc::str(e)).collect()),
                ),
            ])
        })
        .collect();
    Doc::Map(vec![
        ("schema_version".to_owned(), Doc::UInt(SCHEMA_VERSION)),
        ("resources".to_owned(), Doc::List(resources)),
        ("unimplemented".to_owned(), Doc::List(uncollected)),
        ("collectors".to_owned(), collectors_doc(g)),
    ])
}
