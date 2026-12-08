//! R-5 of the Architecture Overview (ADR-0025, proposed): the hierarchical
//! geometry and its invariants I1–I6 (13.1 §5.2).
//!
//! Every invariant is checked on the emitted `f64` values with **zero
//! tolerance** (`≤`, tangency allowed), as the module's numerical policy
//! states. The construction's margins are checked separately, so a change
//! that eats into them fails here before rounding could ever matter.

#![allow(
    clippy::float_cmp,
    reason = "the layout promises bit-identical output; exact comparison is the test"
)]

use std::collections::BTreeMap;

use cartograph_core::{
    Confidence, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation,
};
use cartograph_graph::aggregate::{self, Cut, Element, Grouping, PathClass, TestFilter};
use cartograph_graph::layout::overview::{
    MAX_LENGTH, OverviewLayout, OverviewLayoutError, OverviewParams, overview,
};
use cartograph_graph::layout::{LayoutParams, layout};
use cartograph_graph::{ArchitectureGraph, EdgeSpec};
use cartograph_testkit::fixed_clock;

// ---------------------------------------------------------------------------
// Fixtures

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next()).expect("fits") % n
    }
}

/// A tree by keys, and nodes by name in a group. Insertion orders are
/// chosen at build time, so one tree can be built many ways.
#[derive(Clone)]
struct Tree {
    /// (key, parent key); the first is the root, with no parent.
    groups: Vec<(String, Option<String>)>,
    /// (name, group key, located)
    nodes: Vec<(String, String, bool)>,
    /// (from name, to name)
    edges: Vec<(String, String)>,
}

struct Built {
    graph: ArchitectureGraph,
    grouping: Grouping,
    keys: Vec<String>,
    names: BTreeMap<NodeId, String>,
}

impl Tree {
    fn new() -> Self {
        Self {
            groups: vec![("/".to_owned(), None)],
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    fn group(&mut self, key: &str, parent: &str) -> &mut Self {
        self.groups.push((key.to_owned(), Some(parent.to_owned())));
        self
    }

    fn nodes(&mut self, group: &str, count: usize) -> &mut Self {
        for i in 0..count {
            self.nodes
                .push((format!("{group}#{i}"), group.to_owned(), true));
        }
        self
    }

    fn build(&self) -> Built {
        let groups: Vec<usize> = (0..self.groups.len()).collect();
        let nodes: Vec<usize> = (0..self.nodes.len()).collect();
        let edges: Vec<usize> = (0..self.edges.len()).collect();
        self.build_in(&groups, &nodes, &edges)
    }

    /// Builds with groups, nodes and edges inserted in the given orders. The
    /// group order must keep every parent before its children.
    fn build_in(&self, group_order: &[usize], node_order: &[usize], edge_order: &[usize]) -> Built {
        let position: BTreeMap<&str, usize> = group_order
            .iter()
            .enumerate()
            .map(|(at, &g)| (self.groups[g].0.as_str(), at))
            .collect();
        let parents: Vec<Option<usize>> = group_order
            .iter()
            .map(|&g| self.groups[g].1.as_ref().map(|p| position[p.as_str()]))
            .collect();
        let keys: Vec<String> = group_order
            .iter()
            .map(|&g| self.groups[g].0.clone())
            .collect();

        let mut graph = ArchitectureGraph::with_clock(fixed_clock);
        let mut ids = BTreeMap::new();
        let mut names = BTreeMap::new();
        let mut leaves = Vec::new();
        for &i in node_order {
            let (name, group, located) = &self.nodes[i];
            let location = located.then(|| {
                SourceLocation::new(format!("{}.py", group.trim_start_matches('/')), 1)
                    .expect("location")
            });
            let kind = if *located {
                NodeKind::Function
            } else {
                NodeKind::Table
            };
            let id = graph.add_node(kind, name.clone(), location).expect("node");
            ids.insert(name.clone(), id);
            names.insert(id, name.clone());
            leaves.push((id, position[group.as_str()], PathClass::NonTest));
        }
        for &i in edge_order {
            let (from, to) = &self.edges[i];
            graph
                .add_edge(EdgeSpec {
                    source: ids[from],
                    target: ids[to],
                    kind: EdgeKind::Call,
                    confidence: Confidence::new(0.9).expect("confidence"),
                    provenance: Provenance::LspSymbolResolution,
                    evidence: Evidence::new("call").expect("evidence"),
                    location: SourceLocation::new("a.py", 1).expect("location"),
                    commit: None,
                })
                .expect("edge");
        }
        Built {
            graph,
            grouping: Grouping::new(parents, leaves).expect("grouping"),
            keys,
            names,
        }
    }
}

fn lay(built: &Built) -> OverviewLayout {
    overview(
        &built.graph,
        &built.grouping,
        &built.keys,
        &OverviewParams::default(),
    )
    .expect("lays out")
}

fn dist(ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    ((ax - bx) * (ax - bx) + (ay - by) * (ay - by)).sqrt()
}

/// The smallest margins one layout showed.
#[derive(Debug, Clone, Copy)]
struct Margins {
    /// Parent radius minus a child's reach.
    slack: f64,
    /// Gap between sibling regions.
    clearance: f64,
    /// Owning group's radius minus a symbol's distance from its centre.
    symbol_inset: f64,
    /// A symbol's distance beyond the boundary of a child region of its
    /// owning group.
    symbol_clearance: f64,
}

/// The margins the construction guarantees (module docs, "Numerical
/// policy"), each as a lower bound with a 1e-9 relative allowance for
/// rounding:
///
/// - child inside parent by `padding`;
/// - siblings `0.75 · gap` apart (inflated by `gap/2` each, overlap
///   tolerance `0.25 · gap`);
/// - a group's own symbol inside it by `0.5 · spacing + padding` (the
///   spiral's outermost point is `0.5 · spacing` inside its disc, the disc is
///   inside the enclosure, the radius adds `padding`);
/// - a group's own symbol outside each of its child regions by
///   `0.5 · spacing + 0.75 · gap` (the disc's rim plus the sibling clearance
///   between the disc and the child).
fn guaranteed(p: &OverviewParams) -> Margins {
    let allow = 1.0 - 1e-9;
    Margins {
        slack: p.padding * allow,
        clearance: 0.75 * p.gap * allow,
        symbol_inset: (0.5 * p.spacing + p.padding) * allow,
        symbol_clearance: (0.5 * p.spacing + 0.75 * p.gap) * allow,
    }
}

/// I2, I3 and I4 with zero tolerance, plus the construction's margins.
/// Returns the smallest parent slack and sibling clearance seen.
fn check(built: &Built, layout: &OverviewLayout) -> (f64, f64) {
    let m = margins(built, layout);
    (m.slack, m.clearance)
}

/// `check`, returning every margin.
#[allow(clippy::too_many_lines)]
fn margins(built: &Built, layout: &OverviewLayout) -> Margins {
    let p = layout.params;
    let grouping = &built.grouping;
    let groups = grouping.group_count();
    assert_eq!(layout.regions.len(), groups);
    assert_eq!(layout.symbols.len(), built.graph.node_count());
    assert!(layout.symbols.windows(2).all(|w| w[0].id < w[1].id));

    // I4: finite and bounded.
    assert!(layout.extent.is_finite() && layout.extent >= p.min_radius);
    for r in &layout.regions {
        assert!(r.x.is_finite() && r.y.is_finite() && r.r.is_finite());
        assert!(r.r >= p.min_radius);
        assert!(r.x.abs() + r.r <= layout.extent && r.y.abs() + r.r <= layout.extent);
    }
    let root = layout.regions[0];
    assert_eq!((root.x, root.y, root.r), (0.0, 0.0, layout.extent));

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); groups];
    let mut min_slack = f64::INFINITY;
    for g in 1..groups {
        let parent = grouping.parent(g).expect("parent");
        children[parent].push(g);
        let (c, q) = (layout.regions[g], layout.regions[parent]);
        let reach = dist(c.x, c.y, q.x, q.y) + c.r;
        // I2: containment, exact.
        assert!(
            reach <= q.r,
            "group {g} escapes {parent}: {reach} > {}",
            q.r
        );
        min_slack = min_slack.min(q.r - reach);
    }

    // I3: siblings, exact.
    let mut min_clearance = f64::INFINITY;
    for list in &children {
        for (i, &a) in list.iter().enumerate() {
            for &b in &list[i + 1..] {
                let (ra, rb) = (layout.regions[a], layout.regions[b]);
                let clearance = dist(ra.x, ra.y, rb.x, rb.y) - ra.r - rb.r;
                assert!(
                    clearance >= 0.0,
                    "siblings {a} and {b} overlap by {clearance}"
                );
                min_clearance = min_clearance.min(clearance);
            }
        }
    }

    // Symbols: inside their owning group (`Grouping::leaf`), outside every
    // child region of that group, bounded. Zero tolerance first.
    let mut min_inset = f64::INFINITY;
    let mut min_symbol_clearance = f64::INFINITY;
    for s in &layout.symbols {
        assert!(s.x.is_finite() && s.y.is_finite());
        assert!(s.x.abs() <= layout.extent && s.y.abs() <= layout.extent);
        let (leaf, _) = grouping.leaf(s.id).expect("placed");
        assert_eq!(leaf, s.group);
        let own = layout.regions[leaf];
        let d = dist(s.x, s.y, own.x, own.y);
        assert!(d <= own.r, "symbol {} outside its group", s.id);
        min_inset = min_inset.min(own.r - d);
        for &c in &children[leaf] {
            let child = layout.regions[c];
            let beyond = dist(s.x, s.y, child.x, child.y) - child.r;
            assert!(beyond > 0.0, "symbol {} lies inside child group {c}", s.id);
            min_symbol_clearance = min_symbol_clearance.min(beyond);
        }
    }

    // The construction's margins, far above rounding.
    let bound = guaranteed(&p);
    if min_slack.is_finite() {
        assert!(min_slack >= bound.slack, "slack {min_slack} below padding");
    }
    if min_clearance.is_finite() {
        assert!(
            min_clearance >= bound.clearance,
            "clearance {min_clearance} below 0.75 gap"
        );
    }
    if min_inset.is_finite() {
        assert!(
            min_inset >= bound.symbol_inset,
            "symbol inset {min_inset} below 0.5 spacing + padding"
        );
    }
    if min_symbol_clearance.is_finite() {
        assert!(
            min_symbol_clearance >= bound.symbol_clearance,
            "symbol clearance {min_symbol_clearance} below 0.5 spacing + 0.75 gap"
        );
    }
    Margins {
        slack: min_slack,
        clearance: min_clearance,
        symbol_inset: min_inset,
        symbol_clearance: min_symbol_clearance,
    }
}

/// The layout by content: region bits by key, point bits by node name.
fn canonical(
    built: &Built,
    layout: &OverviewLayout,
) -> (BTreeMap<String, [u64; 3]>, BTreeMap<String, [u64; 2]>) {
    let regions = built
        .keys
        .iter()
        .zip(&layout.regions)
        .map(|(k, r)| (k.clone(), [r.x.to_bits(), r.y.to_bits(), r.r.to_bits()]))
        .collect();
    let points = layout
        .symbols
        .iter()
        .map(|s| (built.names[&s.id].clone(), [s.x.to_bits(), s.y.to_bits()]))
        .collect();
    (regions, points)
}

/// A random tree: groups under random earlier groups, nodes in random
/// groups (any group, so containers own symbols too), some unlocated, and
/// sizes from empty to large.
fn random_tree(rng: &mut Lcg, groups: usize, nodes: usize) -> Tree {
    let mut tree = Tree::new();
    for g in 1..groups {
        let parent = tree.groups[rng.below(g)].0.clone();
        tree.group(&format!("{parent}/g{g}").replace("//", "/"), &parent);
    }
    for i in 0..nodes {
        // Skew: half the nodes into a few groups, to make sizes uneven.
        let g = if rng.below(2) == 0 {
            rng.below(groups.min(3))
        } else {
            rng.below(groups)
        };
        let key = tree.groups[g].0.clone();
        let located = rng.below(10) != 0;
        tree.nodes.push((format!("n{i}"), key, located));
    }
    for _ in 0..nodes {
        if nodes > 1 {
            let a = rng.below(nodes);
            let b = rng.below(nodes);
            tree.edges.push((format!("n{a}"), format!("n{b}")));
        }
    }
    tree
}

/// A random insertion order that keeps parents before children.
fn shuffled_groups(tree: &Tree, rng: &mut Lcg) -> Vec<usize> {
    let mut order = vec![0];
    let mut ready: Vec<usize> = Vec::new();
    let children_of = |key: &str| -> Vec<usize> {
        tree.groups
            .iter()
            .enumerate()
            .filter(|(_, (_, p))| p.as_deref() == Some(key))
            .map(|(i, _)| i)
            .collect()
    };
    ready.extend(children_of(&tree.groups[0].0));
    while !ready.is_empty() {
        let g = ready.swap_remove(rng.below(ready.len()));
        order.push(g);
        ready.extend(children_of(&tree.groups[g].0));
    }
    order
}

fn shuffled(n: usize, rng: &mut Lcg) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        v.swap(i, rng.below(i + 1));
    }
    v
}

// ---------------------------------------------------------------------------
// Edge cases

#[test]
fn an_empty_repository_is_one_minimal_region() {
    let built = Tree::new().build();
    let layout = lay(&built);
    assert_eq!(layout.regions.len(), 1);
    assert!(layout.symbols.is_empty());
    assert_eq!(layout.extent, OverviewParams::default().min_radius);
    check(&built, &layout);
}

#[test]
fn one_symbol_sits_at_its_groups_centre() {
    let mut tree = Tree::new();
    tree.group("/a.py", "/").nodes("/a.py", 1);
    let built = tree.build();
    let layout = lay(&built);
    check(&built, &layout);
    let s = layout.symbols[0];
    let region = layout.regions[1];
    assert_eq!((s.x, s.y), (region.x, region.y));
}

#[test]
fn one_file_and_one_project_nest() {
    let mut tree = Tree::new();
    tree.group("/app", "/")
        .group("/app/main.py", "/app")
        .nodes("/app/main.py", 40);
    let built = tree.build();
    let layout = lay(&built);
    check(&built, &layout);
    // A single child is centred in its parent.
    assert_eq!((layout.regions[1].x, layout.regions[1].y), (0.0, 0.0));
}

#[test]
fn deep_nesting_needs_no_recursion() {
    let mut tree = Tree::new();
    let mut parent = "/".to_owned();
    for depth in 0..2_000 {
        let key = format!("{parent}/d{depth}").replace("//", "/");
        tree.group(&key, &parent);
        parent = key;
    }
    tree.nodes(&parent, 5);
    let built = tree.build();
    let layout = lay(&built);
    check(&built, &layout);
    // 2,000 levels of padding, and still bounded.
    assert!(layout.extent < 2_000.0 * 0.5 + 10.0);
}

#[test]
fn many_sibling_folders_pack_without_overlap() {
    let mut tree = Tree::new();
    for i in 0..1_500 {
        let key = format!("/f{i:04}");
        tree.group(&key, "/").nodes(&key, 1 + i % 7);
    }
    let built = tree.build();
    let layout = lay(&built);
    let (_, clearance) = check(&built, &layout);
    assert!(clearance >= 0.75 * 0.5 * (1.0 - 1e-9));
}

#[test]
fn a_single_folder_with_many_files_and_a_file_with_many_symbols() {
    let mut tree = Tree::new();
    tree.group("/src", "/");
    for i in 0..800 {
        let key = format!("/src/m{i:03}.py");
        tree.group(&key, "/src").nodes(&key, i % 5);
    }
    tree.group("/big.py", "/").nodes("/big.py", 20_000);
    let built = tree.build();
    let layout = lay(&built);
    check(&built, &layout);
    // A 20,000-symbol disc: radius about 0.6·√20,000 ≈ 85 units, not 20,000.
    let big = layout.regions[built.keys.iter().position(|k| k == "/big.py").expect("big")];
    assert!(big.r < 100.0, "{}", big.r);
}

#[test]
fn hollow_projects_and_structural_folders_keep_a_minimal_region() {
    // A structural folder of hollow projects, beside a real one.
    let mut tree = Tree::new();
    tree.group("/shared", "/");
    for i in 0..14 {
        tree.group(&format!("/shared/p{i:02}"), "/shared");
    }
    tree.group("/core", "/")
        .group("/core/a.py", "/core")
        .nodes("/core/a.py", 30);
    let built = tree.build();
    let layout = lay(&built);
    check(&built, &layout);
    let min = OverviewParams::default().min_radius;
    for (k, r) in built.keys.iter().zip(&layout.regions) {
        if k.starts_with("/shared/p") {
            assert_eq!(r.r, min, "{k}: a hollow project has the minimal region");
        }
    }
}

#[test]
fn unlocated_symbols_and_containers_owning_symbols_beside_children() {
    let mut tree = Tree::new();
    tree.group("/pkg", "/")
        .group("/pkg/a.py", "/pkg")
        .group("<table>", "/");
    tree.nodes("/pkg/a.py", 12).nodes("/pkg", 9);
    for i in 0..6 {
        tree.nodes
            .push((format!("t{i}"), "<table>".to_owned(), false));
    }
    let built = tree.build();
    let layout = lay(&built);
    // `check` asserts /pkg's own symbols lie outside its child /pkg/a.py.
    check(&built, &layout);
}

#[test]
fn very_uneven_children_pack_cleanly() {
    let mut tree = Tree::new();
    tree.group("/huge", "/").nodes("/huge", 30_000);
    for i in 0..300 {
        let key = format!("/tiny{i:03}");
        tree.group(&key, "/").nodes(&key, usize::from(i % 3 == 0));
    }
    let built = tree.build();
    check(&built, &lay(&built));
}

#[test]
fn inconsistent_inputs_are_refused() {
    let mut tree = Tree::new();
    tree.group("/a.py", "/").nodes("/a.py", 2);
    let built = tree.build();
    let params = OverviewParams::default();
    assert_eq!(
        overview(&built.graph, &built.grouping, &built.keys[..1], &params),
        Err(OverviewLayoutError::KeyCount { groups: 2, keys: 1 })
    );
    let dup = vec!["/".to_owned(), "/".to_owned()];
    assert_eq!(
        overview(&built.graph, &built.grouping, &dup, &params),
        Err(OverviewLayoutError::DuplicateKey("/".to_owned()))
    );
    // A grouping that leaves a graph node out.
    let partial = Grouping::new(
        vec![None, Some(0)],
        [(NodeId::from_raw(0), 1, PathClass::NonTest)],
    )
    .expect("grouping");
    assert_eq!(
        overview(&built.graph, &partial, &built.keys, &params),
        Err(OverviewLayoutError::UnplacedNode(NodeId::from_raw(1)))
    );
    // A grouping naming a node the graph lacks.
    let stranger = Grouping::new(
        vec![None, Some(0)],
        [
            (NodeId::from_raw(0), 1, PathClass::NonTest),
            (NodeId::from_raw(1), 1, PathClass::NonTest),
            (NodeId::from_raw(7), 1, PathClass::NonTest),
        ],
    )
    .expect("grouping");
    assert_eq!(
        overview(&built.graph, &stranger, &built.keys, &params),
        Err(OverviewLayoutError::UnknownNode(NodeId::from_raw(7)))
    );
    for bad in [
        OverviewParams {
            spacing: f64::NAN,
            ..params
        },
        OverviewParams { gap: 0.0, ..params },
        OverviewParams {
            padding: -0.5,
            ..params
        },
        OverviewParams {
            min_radius: MAX_LENGTH * 2.0,
            ..params
        },
    ] {
        assert!(matches!(
            overview(&built.graph, &built.grouping, &built.keys, &bad),
            Err(OverviewLayoutError::InvalidParameter(_))
        ));
    }
}

#[test]
fn other_parameters_scale_the_geometry_and_keep_every_invariant() {
    let mut rng = Lcg(0x0000_5ca1);
    let tree = random_tree(&mut rng, 60, 400);
    let built = tree.build();
    for params in [
        OverviewParams {
            spacing: 10.0,
            gap: 5.0,
            padding: 5.0,
            min_radius: 10.0,
        },
        OverviewParams {
            spacing: 0.01,
            gap: 0.001,
            padding: 0.002,
            min_radius: 0.01,
        },
        OverviewParams {
            spacing: 1.0,
            gap: 0.001,
            padding: 0.001,
            min_radius: 0.5,
        },
    ] {
        let layout = overview(&built.graph, &built.grouping, &built.keys, &params).expect("ok");
        check(&built, &layout);
    }
}

// ---------------------------------------------------------------------------
// Properties

#[test]
fn random_trees_satisfy_every_invariant() {
    let mut rng = Lcg(0x0005_1a70);
    let mut checked = 0;
    for case in 0..120 {
        let groups = 1 + rng.below(if case % 10 == 0 { 400 } else { 60 });
        let nodes = rng.below(if case % 10 == 0 { 3_000 } else { 300 });
        let tree = random_tree(&mut rng, groups, nodes);
        let built = tree.build();
        check(&built, &lay(&built));
        checked += 1;
    }
    assert_eq!(checked, 120);
}

#[test]
fn repeated_and_shuffled_builds_are_bit_identical() {
    let mut rng = Lcg(0x00b1_7b17);
    for _ in 0..40 {
        let groups = 1 + rng.below(80);
        let nodes = rng.below(500);
        let tree = random_tree(&mut rng, groups, nodes);
        let reference = tree.build();
        let expected = lay(&reference);

        // I1: the same input twice.
        let again = lay(&reference);
        assert_eq!(
            canonical(&reference, &again),
            canonical(&reference, &expected)
        );
        assert_eq!(again, expected);

        // I5: groups, nodes and edges inserted in other orders.
        let order = shuffled_groups(&tree, &mut rng);
        let nodes_order = shuffled(tree.nodes.len(), &mut rng);
        let edges_order = shuffled(tree.edges.len(), &mut rng);
        let other = tree.build_in(&order, &nodes_order, &edges_order);
        let result = lay(&other);
        check(&other, &result);
        assert_eq!(canonical(&other, &result), canonical(&reference, &expected));
        assert_eq!(result.extent.to_bits(), expected.extent.to_bits());
    }
}

#[test]
fn no_cut_moves_anything() {
    // I6: the layout takes no cut. Any number of cuts read the same regions
    // and points, and laying out again after them changes nothing.
    let mut rng = Lcg(0x000c_0c07);
    let tree = random_tree(&mut rng, 50, 400);
    let built = tree.build();
    let layout = lay(&built);
    let before = canonical(&built, &layout);
    for _ in 0..20 {
        let mut expanded = Vec::new();
        for g in 1..built.grouping.group_count() {
            let parent = built.grouping.parent(g).expect("parent");
            if (parent == 0 || expanded.contains(&parent)) && rng.below(2) == 0 {
                expanded.push(g);
            }
        }
        let cut = Cut::new(&built.grouping, expanded).expect("closed");
        let result = aggregate::aggregate(&built.graph, &built.grouping, &cut, TestFilter::Include)
            .expect("ok");
        for element in &result.elements {
            match *element {
                Element::Group(g) => assert!(layout.region(g).is_some()),
                Element::Symbol(id) => assert!(layout.symbol(id).is_some()),
            }
        }
    }
    assert_eq!(canonical(&built, &lay(&built)), before);
}

#[test]
fn the_flat_layout_is_untouched_by_the_overview() {
    // The flat layout of a graph is the same before and after an overview
    // layout of it: the two share nothing but the graph.
    let mut rng = Lcg(0x0000_f1a7);
    let tree = random_tree(&mut rng, 30, 200);
    let built = tree.build();
    let before = layout(&built.graph, &LayoutParams::default());
    let _ = lay(&built);
    assert_eq!(layout(&built.graph, &LayoutParams::default()), before);
}

// ---------------------------------------------------------------------------
// R-5.1: semantic symbol keys, deterministic refusals, derived clearances

/// One node for the semantic-key tests: a label (the test's own stable name
/// for it, used to compare layouts across constructions) and every field.
#[derive(Clone, Copy)]
struct Spec {
    label: &'static str,
    kind: NodeKind,
    name: &'static str,
    /// (file, line, column)
    at: Option<(&'static str, u32, Option<u32>)>,
    /// Index into the test's key list; 0 is the root.
    group: usize,
}

const fn located(
    label: &'static str,
    name: &'static str,
    file: &'static str,
    line: u32,
    column: Option<u32>,
    group: usize,
) -> Spec {
    Spec {
        label,
        kind: NodeKind::Function,
        name,
        at: Some((file, line, column)),
        group,
    }
}

/// Builds the groups (every key but the root is a child of the root) and
/// nodes in the given insertion orders. `group_order` lists key indices,
/// root first.
fn build_specs(
    keys: &[&str],
    specs: &[Spec],
    group_order: &[usize],
    node_order: &[usize],
) -> Built {
    assert_eq!(group_order.first(), Some(&0), "the root comes first");
    let position: BTreeMap<usize, usize> = group_order
        .iter()
        .enumerate()
        .map(|(at, &k)| (k, at))
        .collect();
    let parents = group_order.iter().map(|&k| (k != 0).then_some(0)).collect();
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let mut names = BTreeMap::new();
    let mut leaves = Vec::new();
    for &i in node_order {
        let s = specs[i];
        let location = s.at.map(|(file, line, column)| {
            let l = SourceLocation::new(file, line).expect("location");
            match column {
                Some(c) => l.with_column(c).expect("column"),
                None => l,
            }
        });
        let id = graph.add_node(s.kind, s.name, location).expect("node");
        names.insert(id, s.label.to_owned());
        leaves.push((id, position[&s.group], PathClass::NonTest));
    }
    Built {
        graph,
        grouping: Grouping::new(parents, leaves).expect("grouping"),
        keys: group_order.iter().map(|&k| keys[k].to_owned()).collect(),
        names,
    }
}

/// Every permutation of `0..n`, in lexicographic order.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut p: Vec<usize> = (0..n).collect();
    loop {
        out.push(p.clone());
        let Some(i) = (1..n).rev().find(|&i| p[i - 1] < p[i]) else {
            return out;
        };
        let j = (i..n)
            .rev()
            .find(|&j| p[i - 1] < p[j])
            .expect("a successor");
        p.swap(i - 1, j);
        p[i..].reverse();
    }
}

/// Lays the specs out in every given node order (and a shuffled group order
/// alongside each), checks every invariant, and asserts the layouts agree
/// by content: region bits by key, point bits by label.
fn assert_order_independent(keys: &[&str], specs: &[Spec], orders: &[Vec<usize>]) {
    let groups: Vec<usize> = (0..keys.len()).collect();
    let reference = build_specs(keys, specs, &groups, &orders[0]);
    let expected = canonical(&reference, &lay(&reference));
    let mut rng = Lcg(0x0005_0051);
    for order in orders {
        let mut group_order = vec![0];
        group_order.extend(
            shuffled(keys.len() - 1, &mut rng)
                .into_iter()
                .map(|k| k + 1),
        );
        let built = build_specs(keys, specs, &group_order, order);
        let layout = lay(&built);
        check(&built, &layout);
        assert_eq!(canonical(&built, &layout), expected);
    }
}

/// The flat layout's formatted identity, reproduced here only to show which
/// inputs it could not tell apart.
fn flat_string(s: &Spec) -> String {
    let location = s.at.map_or_else(
        || "-".to_owned(),
        |(file, line, _)| format!("{file}:{line}"),
    );
    format!("{:?}|{}|{}", s.kind, s.name, location)
}

const COLUMNS: [Spec; 4] = [
    located("no column", "f", "a.py", 3, None, 1),
    located("column 1", "f", "a.py", 3, Some(1), 1),
    located("column 2", "f", "a.py", 3, Some(2), 1),
    located("column 9", "f", "a.py", 3, Some(9), 1),
];

const DELIMITERS: [Spec; 4] = [
    located("name x|y", "x|y", "z", 1, None, 1),
    located("file y|z", "x", "y|z", 1, None, 1),
    located("name m|n", "m|n", "o", 2, Some(4), 1),
    located("file n|o", "m", "n|o", 2, Some(4), 1),
];

#[test]
fn nodes_differing_only_by_column_keep_their_places_in_every_insertion_order() {
    // The flat layout's string ignores the column: all four collide there.
    assert!(
        COLUMNS
            .iter()
            .all(|s| flat_string(s) == flat_string(&COLUMNS[0]))
    );
    assert_order_independent(&["/", "/a.py"], &COLUMNS, &permutations(COLUMNS.len()));
}

#[test]
fn old_delimiter_collisions_keep_their_places_in_every_insertion_order() {
    // Two pairs that one `|`-joined string could not tell apart.
    assert_eq!(flat_string(&DELIMITERS[0]), flat_string(&DELIMITERS[1]));
    assert_eq!(flat_string(&DELIMITERS[2]), flat_string(&DELIMITERS[3]));
    assert_order_independent(
        &["/", "/mixed"],
        &DELIMITERS,
        &permutations(DELIMITERS.len()),
    );
}

#[test]
fn several_colliding_pairs_in_one_leaf_beside_other_groups() {
    // Every collision above in one owning group, beside a second group with
    // ordinary nodes, under 60 random node orders and group orders.
    let mut specs: Vec<Spec> = COLUMNS.iter().chain(&DELIMITERS).copied().collect();
    specs.extend([
        located("other a", "a", "b.py", 1, None, 2),
        located("other b", "b", "b.py", 1, None, 2),
        Spec {
            label: "table t",
            kind: NodeKind::Table,
            name: "t",
            at: None,
            group: 1,
        },
    ]);
    let mut rng = Lcg(0x00c0_111d);
    let orders: Vec<Vec<usize>> = (0..60).map(|_| shuffled(specs.len(), &mut rng)).collect();
    assert_order_independent(&["/", "/mixed", "/b.py"], &specs, &orders);
}

#[test]
fn identical_complete_keys_are_refused_deterministically() {
    use cartograph_core::identity::identity_parts;
    let twin = located("twin", "dup", "a.py", 5, Some(2), 1);
    let specs = [
        twin,
        Spec {
            label: "twin 2",
            ..twin
        },
    ];
    let expected = Err(OverviewLayoutError::DuplicateSymbol {
        group: "/a".to_owned(),
        identity: identity_parts(NodeKind::Function, "dup", Some("a.py")).into_string(),
        line: Some(5),
        column: Some(2),
    });
    for order in permutations(2) {
        let built = build_specs(&["/", "/a"], &specs, &[0, 1], &order);
        assert_eq!(
            overview(
                &built.graph,
                &built.grouping,
                &built.keys,
                &OverviewParams::default()
            ),
            expected
        );
    }

    // Several duplicated keys in several groups: always the smallest by
    // (group key, semantic key), whatever the orders and hash iteration.
    let keys = ["/", "/b", "/a"];
    let specs = [
        located("b1", "b1", "b.py", 1, None, 1),
        located("b1'", "b1", "b.py", 1, None, 1),
        located("zz", "zz", "a.py", 9, None, 2),
        located("zz'", "zz", "a.py", 9, None, 2),
        located("aa", "aa", "a.py", 7, Some(3), 2),
        located("aa'", "aa", "a.py", 7, Some(3), 2),
        located("ok", "ok", "a.py", 1, None, 2),
    ];
    let expected = Err(OverviewLayoutError::DuplicateSymbol {
        group: "/a".to_owned(),
        identity: identity_parts(NodeKind::Function, "aa", Some("a.py")).into_string(),
        line: Some(7),
        column: Some(3),
    });
    let mut rng = Lcg(0x0d0b_1e5e);
    for _ in 0..50 {
        let nodes = shuffled(specs.len(), &mut rng);
        let groups = if rng.below(2) == 0 {
            [0, 1, 2]
        } else {
            [0, 2, 1]
        };
        let built = build_specs(&keys, &specs, &groups, &nodes);
        assert_eq!(
            overview(
                &built.graph,
                &built.grouping,
                &built.keys,
                &OverviewParams::default()
            ),
            expected
        );
    }
}

#[test]
fn identical_nodes_in_different_groups_are_told_apart_by_their_group() {
    // The owning group is a stable distinguishing attribute: no refusal, and
    // no dependence on insertion order.
    let specs = [
        located("in a", "same", "x.py", 1, None, 1),
        located("in b", "same", "x.py", 1, None, 2),
        located("in a 2", "other", "x.py", 2, None, 1),
    ];
    assert_order_independent(&["/", "/a", "/b"], &specs, &permutations(specs.len()));
}

#[test]
fn every_refusal_names_the_smallest_culprit() {
    let mut tree = Tree::new();
    tree.group("/a.py", "/").nodes("/a.py", 2);
    let built = tree.build();
    let params = OverviewParams::default();

    // Several duplicated group keys, in several orders: the smallest.
    for keys in [
        ["/", "/b", "/a", "/b", "/a"],
        ["/", "/a", "/b", "/a", "/b"],
        ["/", "/b", "/b", "/a", "/a"],
    ] {
        let grouping = Grouping::new(
            vec![None, Some(0), Some(0), Some(0), Some(0)],
            [
                (NodeId::from_raw(0), 1, PathClass::NonTest),
                (NodeId::from_raw(1), 1, PathClass::NonTest),
            ],
        )
        .expect("grouping");
        let keys: Vec<String> = keys.iter().map(|&k| k.to_owned()).collect();
        assert_eq!(
            overview(&built.graph, &grouping, &keys, &params),
            Err(OverviewLayoutError::DuplicateKey("/a".to_owned()))
        );
    }

    // Several unknown nodes: the smallest, though the grouping iterates a
    // hash map whose order changes from one map to the next.
    for _ in 0..50 {
        let stranger = Grouping::new(
            vec![None, Some(0)],
            [0, 1, 9, 7, 8, 12].map(|raw| (NodeId::from_raw(raw), 1, PathClass::NonTest)),
        )
        .expect("grouping");
        assert_eq!(
            overview(&built.graph, &stranger, &built.keys, &params),
            Err(OverviewLayoutError::UnknownNode(NodeId::from_raw(7)))
        );
    }
}

#[test]
fn own_symbols_keep_the_derived_clearance_from_child_regions() {
    // Groups that own symbols beside children of every size, under several
    // parameter sets; `margins` asserts every bound of `guaranteed`, and this
    // test reports how close the construction comes to each.
    let mut tree = Tree::new();
    tree.group("/pkg", "/").nodes("/pkg", 400);
    for (i, size) in [0_usize, 1, 2, 5, 30, 300, 3_000].iter().enumerate() {
        let key = format!("/pkg/c{i}");
        tree.group(&key, "/pkg").nodes(&key, *size);
    }
    tree.group("/pkg/c6/deep", "/pkg/c6")
        .nodes("/pkg/c6/deep", 50);
    tree.nodes("/", 7);
    tree.group("/solo", "/").nodes("/solo", 1);
    tree.group("/solo/hollow", "/solo");
    let built = tree.build();
    for params in [
        OverviewParams::default(),
        OverviewParams {
            spacing: 3.0,
            gap: 0.1,
            padding: 2.0,
            min_radius: 0.5,
        },
        OverviewParams {
            spacing: 0.25,
            gap: 4.0,
            padding: 0.01,
            min_radius: 7.0,
        },
    ] {
        let layout = overview(&built.graph, &built.grouping, &built.keys, &params).expect("ok");
        let seen = margins(&built, &layout);
        let bound = guaranteed(&params);
        println!(
            "spacing {} gap {} padding {}: symbol clearance {:.6} (bound {:.6}), symbol inset {:.6} (bound {:.6}), slack {:.6}, sibling clearance {:.6}",
            params.spacing,
            params.gap,
            params.padding,
            seen.symbol_clearance,
            bound.symbol_clearance,
            seen.symbol_inset,
            bound.symbol_inset,
            seen.slack,
            seen.clearance
        );
        assert!(seen.symbol_clearance.is_finite(), "the case is exercised");
        assert!(seen.symbol_clearance >= bound.symbol_clearance);
        assert!(seen.symbol_inset >= bound.symbol_inset);
        assert!(seen.slack >= bound.slack && seen.clearance >= bound.clearance);
    }
}

#[test]
fn an_own_disc_packs_before_a_child_of_exactly_equal_radius() {
    // One own symbol: a disc of radius 0.5 · spacing (the spiral's first
    // point is its centre). A hollow child: radius max(padding, min_radius).
    // With min_radius = 0.5 and padding 0.25 they are bit-equal, and the
    // documented order puts the disc first, whatever the child's key or
    // insertion order: disc on the left, child on the right.
    let params = OverviewParams {
        spacing: 1.0,
        gap: 0.5,
        padding: 0.25,
        min_radius: 0.5,
    };
    for child in ["/p/!", "/p/z"] {
        for node_first in [true, false] {
            let mut tree = Tree::new();
            tree.group("/p", "/");
            if node_first {
                tree.nodes("/p", 1).group(child, "/p");
            } else {
                tree.group(child, "/p").nodes("/p", 1);
            }
            let built = tree.build();
            let layout = overview(&built.graph, &built.grouping, &built.keys, &params).expect("ok");
            check(&built, &layout);
            let at = |key: &str| built.keys.iter().position(|k| k == key).expect("key");
            let (p, c) = (layout.regions[at("/p")], layout.regions[at(child)]);
            let symbol = layout.symbols[0];
            assert_eq!(c.r, 0.5, "the child's radius equals the disc's");
            // Inflated radii 0.75 each, first at −0.75, second at +0.75, and
            // the enclosure centre between them.
            assert_eq!((p.x, p.y), (0.0, 0.0));
            assert_eq!(
                (symbol.x, symbol.y),
                (-0.75, 0.0),
                "the disc is placed first"
            );
            assert_eq!((c.x, c.y), (0.75, 0.0));
        }
    }
}
