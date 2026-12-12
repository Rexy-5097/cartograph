//! The Architecture Overview's hierarchical geometry (**experimental**, R-5):
//! its cost as the tree grows and changes shape.
//!
//! Measured apart: **prep**, building the [`Grouping`] the geometry reads
//! (what the session does from its retained tree), and **geometry**, the
//! packing itself. Analysis is not measured here; nor is the initial cut,
//! which is a tree walk in the pipeline and timed by the desktop's real
//! dataset probe.
//!
//! The geometry reads the hierarchy and each node's identity, never an edge,
//! so the graphs here have no edges.
//!
//! Shapes: a realistic spread (10k nodes), the brief's wide tree (50k nodes
//! in 5k folders), a single folder of 10k files, a single file of 50k
//! symbols (the flat layout's quadratic worst case, linear here), a scaling
//! series, a single-leaf series that isolates the symbol path, and uneven
//! sibling sets: the packing's own adversarial case (`uneven`), where the
//! cost is quadratic in the sibling count.

#![allow(missing_docs)]

use cartograph_core::{NodeKind, SourceLocation};
use cartograph_graph::ArchitectureGraph;
use cartograph_graph::aggregate::{Grouping, PathClass};
use cartograph_graph::layout::overview::{OverviewParams, overview};
use cartograph_testkit::fixed_clock;
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};

/// A repository of `nodes` functions: node `i` is in folder `i % folders`,
/// file `(i / folders) % files` of that folder. Groups are the root, every
/// folder, then every file that holds a node.
struct Synthetic {
    graph: ArchitectureGraph,
    parents: Vec<Option<usize>>,
    leaves: Vec<(cartograph_core::NodeId, usize, PathClass)>,
    keys: Vec<String>,
}

fn synthetic(nodes: usize, folders: usize, files: usize) -> Synthetic {
    let mut parents = vec![None];
    let mut keys = vec!["/".to_owned()];
    for d in 0..folders {
        parents.push(Some(0));
        keys.push(format!("/pkg{d}"));
    }
    let mut file_group = std::collections::HashMap::new();
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let mut leaves = Vec::with_capacity(nodes);
    for i in 0..nodes {
        let (d, f) = (i % folders, (i / folders) % files);
        let group = *file_group.entry((d, f)).or_insert_with(|| {
            parents.push(Some(1 + d));
            keys.push(format!("/pkg{d}/module{f}.py"));
            parents.len() - 1
        });
        let location =
            SourceLocation::new(format!("pkg{d}/module{f}.py"), 1).expect("valid location");
        let id = graph
            .add_node(NodeKind::Function, format!("symbol_{i}"), Some(location))
            .expect("valid node");
        leaves.push((id, group, PathClass::NonTest));
    }
    Synthetic {
        graph,
        parents,
        leaves,
        keys,
    }
}

impl Synthetic {
    fn grouping(&self) -> Grouping {
        Grouping::new(self.parents.clone(), self.leaves.iter().copied()).expect("a grouping")
    }
}

fn shapes(c: &mut Criterion) {
    let mut group = c.benchmark_group("overview_layout");
    group.sample_size(10);
    let params = OverviewParams::default();
    for (name, nodes, folders, files) in [
        ("realistic_10k", 10_000, 100, 10),
        ("wide_50k_5k_folders", 50_000, 5_000, 2),
        ("one_folder_10k_files", 50_000, 1, 10_000),
        ("one_file_50k", 50_000, 1, 1),
    ] {
        let s = synthetic(nodes, folders, files);
        group.bench_function(BenchmarkId::new("prep", name), |b| {
            b.iter(|| s.grouping());
        });
        let grouping = s.grouping();
        group.bench_function(BenchmarkId::new("geometry", name), |b| {
            b.iter(|| overview(&s.graph, &grouping, &s.keys, &params).expect("lays out"));
        });
    }
    group.finish();
}

fn scaling(c: &mut Criterion) {
    let mut group = c.benchmark_group("overview_layout_scaling");
    group.sample_size(10);
    let params = OverviewParams::default();
    for nodes in [1_000_usize, 10_000, 50_000, 100_000] {
        let s = synthetic(nodes, (nodes / 100).max(1), 10);
        let grouping = s.grouping();
        group.bench_with_input(BenchmarkId::from_parameter(nodes), &nodes, |b, _| {
            b.iter(|| overview(&s.graph, &grouping, &s.keys, &params).expect("lays out"));
        });
    }
    group.finish();
}

/// One leaf of `nodes` symbols: no packing to speak of, so this isolates
/// the symbol path (identity keys, their sort, the spiral). Compared with
/// [`scaling`], it attributes any growth beyond linear.
fn symbols(c: &mut Criterion) {
    let mut group = c.benchmark_group("overview_layout_one_leaf");
    group.sample_size(10);
    let params = OverviewParams::default();
    for nodes in [1_000_usize, 10_000, 50_000, 100_000] {
        let s = synthetic(nodes, 1, 1);
        let grouping = s.grouping();
        group.bench_with_input(BenchmarkId::from_parameter(nodes), &nodes, |b, _| {
            b.iter(|| overview(&s.graph, &grouping, &s.keys, &params).expect("lays out"));
        });
    }
    group.finish();
}

/// One group of `siblings` hollow children (radius `min_radius`), beside
/// one leaf of `large` symbols when `large > 0`. Returns the graph, the
/// grouping and the keys.
fn siblings_beside(large: usize, siblings: usize) -> (ArchitectureGraph, Grouping, Vec<String>) {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let mut parents = vec![None];
    let mut keys = vec!["/".to_owned()];
    let mut leaves = Vec::with_capacity(large);
    if large > 0 {
        parents.push(Some(0));
        keys.push("/large".to_owned());
        for i in 0..large {
            let location = SourceLocation::new("large.py", u32::try_from(i + 1).expect("fits"))
                .expect("valid location");
            let id = graph
                .add_node(NodeKind::Function, format!("symbol_{i}"), Some(location))
                .expect("valid node");
            leaves.push((id, 1, PathClass::NonTest));
        }
    }
    for i in 0..siblings {
        parents.push(Some(0));
        keys.push(format!("/hollow{i:05}"));
    }
    let grouping = Grouping::new(parents, leaves).expect("a grouping");
    (graph, grouping, keys)
}

/// Uneven sibling sets: the packing's adversarial case, measured beside
/// equal siblings of the same count.
///
/// The front chain grows to about min(c, 2.5 × large radius ÷ small radius)
/// when small siblings ring a large one, so the packing is O(c × L):
///
/// - `ringed_giant`: one 10,000-symbol leaf at `spacing = 40` (radius about
///   2,420) beside c hollow siblings of radius 1. The ring holds about 6,000,
///   so every sibling stays on the chain (L = c, no retries): quadratic.
/// - `large_leaf`: a 30,000-symbol leaf at the default spacing (radius about
///   104) beside c hollow siblings. The ring holds about 510, so L stops
///   there: the realistic shape of a huge file among many small ones.
/// - `equal`: c hollow siblings and nothing else, at `spacing = 40`. The
///   retry-heavy pattern: about 0.9 retries per placement, L about c^0.6.
/// - `*_alone`: the large leaf with no siblings, the constant to subtract.
fn uneven(c: &mut Criterion) {
    let mut group = c.benchmark_group("overview_layout_uneven");
    group.sample_size(10);
    let wide = OverviewParams {
        spacing: 40.0,
        ..OverviewParams::default()
    };
    let default = OverviewParams::default();
    let run = |group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
               name: &str,
               size: usize,
               shape: &(ArchitectureGraph, Grouping, Vec<String>),
               params: &OverviewParams| {
        let (graph, grouping, keys) = shape;
        group.bench_with_input(BenchmarkId::new(name, size), &size, |b, _| {
            b.iter(|| overview(graph, grouping, keys, params).expect("lays out"));
        });
    };
    run(
        &mut group,
        "ringed_giant_alone",
        0,
        &siblings_beside(10_000, 0),
        &wide,
    );
    run(
        &mut group,
        "large_leaf_alone",
        0,
        &siblings_beside(30_000, 0),
        &default,
    );
    for siblings in [500_usize, 1_000, 2_000, 5_000] {
        run(
            &mut group,
            "ringed_giant",
            siblings,
            &siblings_beside(10_000, siblings),
            &wide,
        );
        run(
            &mut group,
            "large_leaf",
            siblings,
            &siblings_beside(30_000, siblings),
            &default,
        );
        run(
            &mut group,
            "equal",
            siblings,
            &siblings_beside(0, siblings),
            &wide,
        );
    }
    group.finish();
}

criterion_group!(benches, shapes, scaling, symbols, uneven);
criterion_main!(benches);
