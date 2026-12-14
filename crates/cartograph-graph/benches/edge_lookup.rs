//! Looking an edge up by its id.
//!
//! `ArchitectureGraph::edge` is called once per reached artefact when
//! `cartograph blast` renders its text table, and once per edge when an
//! evidence bundle is built. This measures 1,000 lookups spread across a hub
//! graph (every edge points into one node, the shape a blast radius over a
//! shared table has) at three sizes, so a change to how lookup works has a
//! before and an after.
//!
//! No number produced here is published as a product claim. See
//! `docs/benchmarks/README.md`.

// `criterion_group!` expands to an undocumented public function, which the
// workspace-wide `missing_docs` lint rejects; relaxed here as in the other
// benches.
#![allow(missing_docs)]

use std::hint::black_box;

use cartograph_core::{EdgeId, EdgeKind, Evidence, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec};
use cartograph_testkit::fixed_clock;
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};

/// The number of lookups in one measured sweep.
const LOOKUPS: usize = 1_000;

/// `edges` handlers, each with one `OrmAccess` edge into a single table.
fn hub(edges: usize) -> (ArchitectureGraph, Vec<EdgeId>) {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let location = SourceLocation::new("app/routes.py", 1).expect("relative path");
    let table = graph
        .add_node(NodeKind::Table, "orders", None)
        .expect("valid node");
    let ids = (0..edges)
        .map(|i| {
            let handler = graph
                .add_node(
                    NodeKind::Function,
                    format!("handler_{i}"),
                    Some(location.clone()),
                )
                .expect("valid node");
            graph
                .add_edge(EdgeSpec {
                    source: handler,
                    target: table,
                    kind: EdgeKind::OrmAccess,
                    confidence: Provenance::OrmResolution.prior_confidence(),
                    provenance: Provenance::OrmResolution,
                    evidence: Evidence::new("Order.query.all()").expect("non-empty"),
                    location: location.clone(),
                    commit: None,
                })
                .expect("both endpoints exist")
        })
        .collect();
    (graph, ids)
}

fn lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("edge_lookup");
    group.sample_size(20);

    for size in [1_000_usize, 10_000, 50_000] {
        let (graph, ids) = hub(size);
        // Evenly spread, so the sweep is not biased towards early edges.
        let wanted: Vec<EdgeId> = ids.iter().step_by(size / LOOKUPS).copied().collect();
        assert_eq!(wanted.len(), LOOKUPS);

        group.bench_with_input(BenchmarkId::from_parameter(size), &wanted, |b, wanted| {
            b.iter(|| {
                for id in wanted {
                    black_box(graph.edge(*id));
                }
            });
        });
    }

    group.finish();
}

criterion_group!(benches, lookup);
criterion_main!(benches);
