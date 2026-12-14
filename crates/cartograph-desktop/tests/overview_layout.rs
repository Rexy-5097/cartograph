//! R-5 of the Architecture Overview (ADR-0025, proposed): the session's
//! geometry and initial cut, on real analyses.
//!
//! The geometry's invariants are tested exhaustively on synthetic trees in
//! `cartograph-graph/tests/overview_layout.rs`, and the initial-cut policy in
//! `cartograph-pipeline/tests/initial_cut.rs`. This file checks what the
//! session adds: the layout is computed once per analysis and no cut moves
//! it (I6), it covers exactly the analysis's groups and nodes, and the
//! initial cut is a cut the session serves, of the size it reports.
//!
//! `real_datasets_layout_and_initial_cut` is ignored by default. It runs the
//! same checks over real repositories named in `CARTOGRAPH_OVERVIEW_DATASETS`
//! (separated by `;`) and prints the figures and timings R-5's report
//! records. Run it in release for the timings.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cartograph_desktop::error::{DesktopError, DesktopErrorKind};
use cartograph_desktop::evidence::{AnalysisId, AnalysisSession};
use cartograph_desktop::overview::{
    CutRequest, Endpoint, InitialCut, InitialCutParams, OverviewLayout, OverviewParams, PathClass,
    TestFilter,
};
use cartograph_desktop::repository::validate;
use cartograph_desktop::session::{AnalysisOptions, analyze_with};
use cartograph_graph::aggregate::Grouping;
use cartograph_graph::layout::overview::overview;
use cartograph_pipeline::overview::{GroupKind, OverviewIndex};
use cartograph_pipeline::test_path::TestClass;

// ---------------------------------------------------------------------------
// Fixture

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-r5-layout")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fixture = Self { root };
        fixture.write("pyproject.toml", "[project]\nname = 'shop'\n");
        fixture.write("setup_root.py", "def configure():\n    return 1\n");
        fixture.write("api/pyproject.toml", "[project]\nname = 'api'\n");
        fixture.write(
            "api/shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
        );
        fixture.write(
            "api/shop/views.py",
            "from fastapi import APIRouter\nfrom shop.models import Order\n\nrouter = APIRouter()\n\n\n@router.get('/api/orders/')\ndef list_orders():\n    return Order.objects.all()\n",
        );
        fixture.write(
            "api/tests/test_orders.py",
            "from shop.models import Order\n\n\ndef test_orders():\n    return Order.objects.filter(id=1)\n",
        );
        fixture.write("web/package.json", "{}\n");
        fixture.write(
            "web/src/api.ts",
            "export function loadOrders() {\n  return fetch('/api/orders/');\n}\n",
        );
        fixture.write("admin/package.json", "{}\n");
        fixture.write("admin/index.ts", "export const unused = 1;\n");
        fixture
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, contents).expect("write");
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn session_for(path: &Path, overview: bool) -> AnalysisSession {
    let repository = validate(path).expect("validates");
    let options = AnalysisOptions {
        report: false,
        overview,
    };
    let (_, _, session) =
        analyze_with(&repository, AnalysisId::first(), options).expect("analyses");
    session
}

fn index(session: &AnalysisSession) -> &OverviewIndex {
    session.overview().expect("built")
}

// ---------------------------------------------------------------------------
// Checks

/// The geometry computed directly from the graph layer, as a caller with no
/// session would: the grouping and the keys read from the tree.
fn fresh_layout(session: &AnalysisSession) -> OverviewLayout {
    let index = index(session);
    let (grouping, keys) = prepare(index);
    overview(
        session.graph(),
        &grouping,
        &keys,
        &OverviewParams::default(),
    )
    .expect("lays out")
}

fn prepare(index: &OverviewIndex) -> (Grouping, Vec<String>) {
    let grouping = Grouping::new(
        index.groups.iter().map(|g| g.parent).collect(),
        index.nodes.iter().map(|n| {
            let class = match n.test {
                TestClass::Test => PathClass::Test,
                TestClass::NonTest => PathClass::NonTest,
                TestClass::Unknown => PathClass::Unknown,
            };
            (n.id, n.group, class)
        }),
    )
    .expect("the tree is a grouping");
    let keys = index.groups.iter().map(|g| g.id.clone()).collect();
    (grouping, keys)
}

/// Every float of the geometry, as bits, in order.
fn bits(layout: &OverviewLayout) -> Vec<u64> {
    let mut out = vec![layout.extent.to_bits()];
    for r in &layout.regions {
        out.extend([r.x.to_bits(), r.y.to_bits(), r.r.to_bits()]);
    }
    for s in &layout.symbols {
        out.extend([
            s.id.as_u64(),
            u64::try_from(s.group).expect("fits"),
            s.x.to_bits(),
            s.y.to_bits(),
        ]);
    }
    out
}

/// What the geometry must satisfy on a real tree: it covers exactly the
/// tree's groups and nodes, children lie inside parents (I2), siblings do
/// not overlap (I3), every value is finite and within the extent (I4).
/// Returns the smallest containment slack and sibling clearance seen.
fn check_geometry(index: &OverviewIndex, layout: &OverviewLayout) -> (f64, f64) {
    assert_eq!(layout.regions.len(), index.groups.len());
    assert_eq!(layout.symbols.len(), index.nodes.len());
    assert!(layout.extent.is_finite() && layout.extent > 0.0);
    let root = layout.regions[0];
    assert_eq!((root.x, root.y), (0.0, 0.0));
    assert_eq!(root.r.to_bits(), layout.extent.to_bits());

    let mut slack = f64::INFINITY;
    let mut clearance = f64::INFINITY;
    for g in &index.groups {
        let c = layout.regions[g.index];
        assert!(c.x.is_finite() && c.y.is_finite() && c.r.is_finite() && c.r > 0.0);
        if let Some(p) = g.parent {
            let p = layout.regions[p];
            let gap = p.r - (c.x - p.x).hypot(c.y - p.y) - c.r;
            assert!(gap >= 0.0, "{} leaves its parent", g.id);
            slack = slack.min(gap);
        }
        for (i, &a) in g.children.iter().enumerate() {
            for &b in &g.children[i + 1..] {
                let (a, b) = (layout.regions[a], layout.regions[b]);
                let gap = (a.x - b.x).hypot(a.y - b.y) - a.r - b.r;
                assert!(gap >= 0.0, "children of {} overlap", g.id);
                clearance = clearance.min(gap);
            }
        }
    }
    for (node, point) in index.nodes.iter().zip(&layout.symbols) {
        assert_eq!(point.id, node.id, "symbols sorted by node id, as the tree");
        assert_eq!(point.group, node.group, "a symbol lies in its leaf group");
        let leaf = layout.regions[node.group];
        assert!(point.x.is_finite() && point.y.is_finite());
        assert!((point.x - leaf.x).hypot(point.y - leaf.y) <= leaf.r);
        assert!(point.x.hypot(point.y) <= layout.extent);
    }
    (slack, clearance)
}

/// The initial cut is a cut the session serves, its size is the session's
/// count, nothing on it is synthetic, and no repository child is hidden.
fn check_initial_cut(session: &AnalysisSession, cut: &InitialCut) {
    let index = index(session);
    let id = session.id();
    let request = CutRequest::Expanded(cut.expanded.clone());
    assert_eq!(
        session.overview_cut_size(id, &request).expect("counts"),
        cut.elements
    );
    let result = session
        .overview_cut(id, &request, TestFilter::Include)
        .expect("a valid cut");
    assert_eq!(result.elements.len(), cut.elements);
    for element in &result.elements {
        match element {
            Endpoint::Group { id } => assert!(index.group(id).is_some(), "{id} is synthetic"),
            Endpoint::Symbol { id } => assert!(index.node(*id).is_some()),
        }
    }
    // AC10: every repository child is displayed or expanded.
    for &child in &index.root().children {
        let shown = cut.expanded.contains(&child)
            || result
                .elements
                .iter()
                .any(|e| matches!(e, Endpoint::Group { id } if *id == index.groups[child].id));
        assert!(shown, "{} hidden", index.groups[child].id);
    }
}

// ---------------------------------------------------------------------------
// Tests

#[test]
fn the_layout_is_computed_once_and_no_cut_moves_it() {
    let fixture = Fixture::new("once");
    let session = session_for(fixture.path(), true);
    let id = session.id();
    let first: *const OverviewLayout = session.overview_layout(id).expect("lays out");
    let before = bits(session.overview_layout(id).expect("cached"));

    // Many cuts, the initial cut among them, then the layout again.
    let index = index(&session);
    let initial = session
        .overview_initial_cut(id, InitialCutParams::default())
        .expect("a cut");
    let mut requests = vec![
        CutRequest::Expanded(Vec::new()),
        CutRequest::Expanded(initial.expanded.clone()),
        CutRequest::ExpandAll,
    ];
    for g in &index.groups {
        if g.parent == Some(0) {
            requests.push(CutRequest::Expanded(vec![g.index]));
        }
    }
    for request in &requests {
        for tests in [TestFilter::Exclude, TestFilter::Include] {
            session.overview_cut(id, request, tests).expect("cut");
        }
    }
    let again: *const OverviewLayout = session.overview_layout(id).expect("cached");
    assert!(std::ptr::eq(first, again), "the same layout, not a new one");
    assert_eq!(bits(session.overview_layout(id).expect("cached")), before);

    // And it is exactly what the graph layer computes from the tree.
    assert_eq!(bits(&fresh_layout(&session)), before);
    // A second analysis of the same repository lays out identically.
    assert_eq!(
        bits(
            session_for(fixture.path(), true)
                .overview_layout(id)
                .expect("lays out")
        ),
        before
    );
}

#[test]
fn the_layout_covers_the_analysis_and_keeps_its_invariants() {
    let fixture = Fixture::new("cover");
    let session = session_for(fixture.path(), true);
    let index = index(&session);
    let layout = session.overview_layout(session.id()).expect("lays out");
    check_geometry(index, layout);
    assert_eq!(layout.symbols.len(), session.graph().node_count());
    for g in &index.groups {
        assert!(layout.region(g.index).is_some());
    }
    for node in &index.nodes {
        assert_eq!(layout.symbol(node.id).map(|s| s.group), Some(node.group));
    }
}

#[test]
fn the_initial_cut_is_a_cut_the_session_serves() {
    let fixture = Fixture::new("initial");
    let session = session_for(fixture.path(), true);
    let id = session.id();
    let index = index(&session);
    for budget in [0, 1, 2, 3, 4, 6, 10, 30] {
        for child_threshold in [0, 1, 2, 12] {
            let p = InitialCutParams {
                budget,
                child_threshold,
            };
            let cut = session.overview_initial_cut(id, p).expect("a cut");
            assert_eq!(cut, index.initial_cut(p), "the session adds nothing");
            assert_eq!(cut.floor, index.root().children.len());
            check_initial_cut(&session, &cut);
        }
    }
    // The small fixture fits the provisional budget whole.
    let cut = session
        .overview_initial_cut(id, InitialCutParams::default())
        .expect("a cut");
    assert_eq!(cut.step, cartograph_desktop::overview::InitialCutStep::Full);
}

#[test]
fn layout_and_initial_cut_are_refused_like_a_cut() {
    let fixture = Fixture::new("refused");
    let session = session_for(fixture.path(), true);
    let stale = session.id().next();
    let kind = |e: DesktopError| e.kind;
    assert_eq!(
        kind(session.overview_layout(stale).expect_err("stale")),
        DesktopErrorKind::StaleSelection
    );
    assert_eq!(
        kind(
            session
                .overview_initial_cut(stale, InitialCutParams::default())
                .expect_err("stale")
        ),
        DesktopErrorKind::StaleSelection
    );

    let without = session_for(fixture.path(), false);
    let id = without.id();
    assert_eq!(
        kind(without.overview_layout(id).expect_err("no overview")),
        DesktopErrorKind::NoOverview
    );
    assert_eq!(
        kind(
            without
                .overview_initial_cut(id, InitialCutParams::default())
                .expect_err("no overview")
        ),
        DesktopErrorKind::NoOverview
    );
}

// ---------------------------------------------------------------------------
// Real datasets (opt-in).

/// The median of `runs` timings of `f`.
fn median(runs: usize, mut f: impl FnMut()) -> Duration {
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let started = Instant::now();
            f();
            started.elapsed()
        })
        .collect();
    times.sort_unstable();
    times[runs / 2]
}

#[test]
#[ignore = "needs real repositories; set CARTOGRAPH_OVERVIEW_DATASETS"]
#[allow(clippy::too_many_lines, clippy::format_push_string)]
fn real_datasets_layout_and_initial_cut() {
    let Ok(list) = std::env::var("CARTOGRAPH_OVERVIEW_DATASETS") else {
        return;
    };
    for path in list.split(';').filter(|p| !p.is_empty()) {
        let started = Instant::now();
        let session = session_for(Path::new(path), true);
        let analysed = started.elapsed();
        let id = session.id();
        let index = index(&session);
        let graph = session.graph();

        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        for g in &index.groups {
            *kinds.entry(format!("{:?}", g.kind)).or_default() += 1;
        }
        let depth = index.groups.iter().map(|g| g.depth).max().unwrap_or(0);
        let hollow = index.groups.iter().filter(|g| g.is_hollow()).count();
        let structural = index.groups.iter().filter(|g| g.structural).count();
        let widest = index
            .groups
            .iter()
            .max_by_key(|g| (g.children.len(), std::cmp::Reverse(g.index)))
            .map(|g| (g.id.clone(), g.children.len()));
        let largest_leaf = index
            .groups
            .iter()
            .filter(|g| matches!(g.kind, GroupKind::File | GroupKind::Unlocated))
            .max_by_key(|g| (g.counts.revealed, std::cmp::Reverse(g.index)))
            .map(|g| (g.id.clone(), g.counts.revealed));
        println!(
            "\n== {path}\n   analysis {analysed:.1?} (not layout time)\n   nodes {} edges {} \
             groups {} {kinds:?}\n   symbols {} top-level items (floor) {} max depth {depth} \
             hollow projects {hollow} structural folders {structural}\n   widest {widest:?} \
             largest leaf {largest_leaf:?}",
            graph.node_count(),
            graph.edge_count(),
            index.groups.len(),
            index.nodes.len(),
            index.floor(),
        );

        // Timings, each phase alone, median of several runs.
        let runs = 7;
        let prep = median(runs, || {
            std::hint::black_box(prepare(index));
        });
        let (grouping, keys) = prepare(index);
        let params = OverviewParams::default();
        let geometry = median(runs, || {
            std::hint::black_box(overview(graph, &grouping, &keys, &params).expect("lays out"));
        });
        let cut_time = median(runs, || {
            std::hint::black_box(index.initial_cut(InitialCutParams::default()));
        });
        let started = Instant::now();
        let layout = session.overview_layout(id).expect("lays out");
        let session_first = started.elapsed();
        let started = Instant::now();
        let again = session.overview_layout(id).expect("cached");
        let session_cached = started.elapsed();
        assert!(std::ptr::eq(layout, again));
        let bytes = std::mem::size_of_val(layout.regions.as_slice())
            + std::mem::size_of_val(layout.symbols.as_slice());
        println!(
            "   prep (grouping + keys) {prep:.2?}  geometry {geometry:.2?}  initial cut \
             {cut_time:.2?}  session first call {session_first:.2?}  cached {session_cached:.2?}\n   \
             layout heap ~{:.1} KiB (regions {} x {} B, symbols {} x {} B)",
            usize_to_f64(bytes) / 1024.0,
            layout.regions.len(),
            std::mem::size_of::<cartograph_desktop::overview::Region>(),
            layout.symbols.len(),
            std::mem::size_of::<cartograph_desktop::overview::SymbolPoint>(),
        );

        // Invariants, and determinism against a fresh computation.
        let (slack, clearance) = check_geometry(index, layout);
        assert_eq!(bits(layout), bits(&fresh_layout(&session)));
        println!(
            "   extent {:.3}  min containment slack {slack:.4}  min sibling clearance \
             {clearance:.4}  invariants I1-I6 hold",
            layout.extent
        );

        // The initial cut under the provisional values, then a sweep.
        let cut = session
            .overview_initial_cut(id, InitialCutParams::default())
            .expect("a cut");
        check_initial_cut(&session, &cut);
        println!(
            "   initial cut (N {}, K {}): step {:?} elements {} floor {} over budget {} \
             auto-expanded {} {:?}",
            cut.budget,
            cut.child_threshold,
            cut.step,
            cut.elements,
            cut.floor,
            cut.over_budget,
            cut.auto_expanded.len(),
            cut.auto_expanded
                .iter()
                .map(|&g| index.groups[g].id.as_str())
                .collect::<Vec<_>>()
        );
        let mut table = String::from("   sweep (elements/step/auto) N\\K:");
        let ks = [4, 8, 12, 16, 24];
        for k in ks {
            table.push_str(&format!(" {k:>11}"));
        }
        for n in [15, 20, 25, 30, 40, 60] {
            table.push_str(&format!("\n   {n:>30}:"));
            for k in ks {
                let c = index.initial_cut(InitialCutParams {
                    budget: n,
                    child_threshold: k,
                });
                check_initial_cut(&session, &c);
                let step = match c.step {
                    cartograph_desktop::overview::InitialCutStep::Full => "F",
                    cartograph_desktop::overview::InitialCutStep::OverBudget => "O",
                    cartograph_desktop::overview::InitialCutStep::Structural => "S",
                    cartograph_desktop::overview::InitialCutStep::Fallback => "B",
                };
                table.push_str(&format!(
                    " {:>11}",
                    format!("{}/{step}/{}", c.elements, c.auto_expanded.len())
                ));
            }
        }
        println!("{table}");

        // The element-cap analysis: what each kind of request returns.
        let expand_all = session
            .overview_cut_size(id, &CutRequest::ExpandAll)
            .expect("counts");
        let top_level_with_code = index
            .root()
            .children
            .iter()
            .filter(|&&c| index.groups[c].counts.parts.total > 0)
            .count();
        println!(
            "   cap analysis: floor {} (with code {top_level_with_code}) initial {} expandAll {}",
            index.floor(),
            cut.elements,
            expand_all
        );
    }
}

#[allow(clippy::cast_precision_loss, reason = "a printed size")]
const fn usize_to_f64(n: usize) -> f64 {
    n as f64
}
