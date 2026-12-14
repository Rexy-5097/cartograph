//! R-4 of the Architecture Overview (ADR-0025, proposed): cuts, context
//! summaries, aggregate ids, member pages and their refusals, through the
//! session that real analyses produce.
//!
//! The graph-level rules (R1–R10, A1–A6, K1–K6) are tested exhaustively in
//! `cartograph-graph/tests/aggregate.rs`. This file checks what the session
//! adds: the tree's ids on the wire, the context summaries (C1–C4), the
//! evidence rows, the validation order and the D8 calibration status.
//!
//! `real_datasets_conserve_everything` is ignored by default. It runs the same
//! checks over real repositories named in `CARTOGRAPH_OVERVIEW_DATASETS`
//! (separated by `;`) and prints the figures R-4's report records.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use cartograph_core::{EdgeKind, NodeId};
use cartograph_desktop::error::DesktopErrorKind;
use cartograph_desktop::evidence::{AnalysisId, AnalysisSession};
use cartograph_desktop::overview::{
    AggregateKey, CutRequest, CutResult, Endpoint, MAX_MEMBERS_PAGE, PathClass, TestFilter,
    aggregate_id,
};
use cartograph_desktop::repository::validate;
use cartograph_desktop::session::{AnalysisOptions, analyze_with};
use cartograph_graph::aggregate::is_test_involved;
use cartograph_pipeline::overview::{ContextCounts, GroupIndex, GroupKind, OverviewIndex};

// ---------------------------------------------------------------------------
// Fixture

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-r4-cut")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fixture = Self { root };
        fixture.write("pyproject.toml", "[project]\nname = 'shop'\n");
        fixture.write("README.md", "residual, never read\n");
        fixture.write("setup_root.py", "def configure():\n    return 1\n");
        fixture.write("api/pyproject.toml", "[project]\nname = 'api'\n");
        fixture.write(
            "api/shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
        );
        fixture.write(
            "api/shop/views.py",
            "from fastapi import APIRouter\nfrom shop.models import Order\n\nrouter = APIRouter()\n\n\n@router.get('/api/orders/')\ndef list_orders():\n    return Order.objects.all()\n\n\n@router.get('/api/only-tests/')\ndef only_tests():\n    return []\n",
        );
        fixture.write("api/shop/loose.py", "def helper():\n    return 2\n");
        fixture.write(
            "api/tests/test_orders.py",
            "from shop.models import Order\n\n\ndef test_orders():\n    return Order.objects.filter(id=1)\n",
        );
        fixture.write("web/package.json", "{}\n");
        fixture.write(
            "web/src/api.ts",
            "export function loadOrders() {\n  return fetch('/api/orders/');\n}\nexport function loadMissing() {\n  return fetch('/api/missing/');\n}\n",
        );
        fixture.write(
            "web/src/api.test.ts",
            "export function probe() {\n  return fetch('/api/orders/');\n}\nexport function onlyTests() {\n  return fetch('/api/only-tests/');\n}\n",
        );
        fixture.write("web/src/broken.ts", "export function (\n");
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

const WITH_OVERVIEW: AnalysisOptions = AnalysisOptions {
    report: false,
    overview: true,
};

fn session_for(path: &Path) -> AnalysisSession {
    let repository = validate(path).expect("validates");
    let (_, _, session) =
        analyze_with(&repository, AnalysisId::first(), WITH_OVERVIEW).expect("analyses");
    session
}

fn overview(session: &AnalysisSession) -> &OverviewIndex {
    session.overview().expect("built")
}

/// `group` and every ancestor below the root: a closed cut showing its
/// children.
fn closed(index: &OverviewIndex, group: GroupIndex) -> Vec<GroupIndex> {
    let mut out = Vec::new();
    let mut at = Some(group);
    while let Some(g) = at {
        if g != 0 {
            out.push(g);
        }
        at = index.groups[g].parent;
    }
    out
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// Each child of an expanded group is expanded with probability `1 / odds`.
fn random_cut(index: &OverviewIndex, rng: &mut Lcg, odds: u64) -> Vec<GroupIndex> {
    let mut on = vec![false; index.groups.len()];
    on[0] = true;
    for g in &index.groups[1..] {
        let parent = g.parent.expect("parent");
        if on[parent] && rng.next() % odds == 0 {
            on[g.index] = true;
        }
    }
    (1..on.len()).filter(|&g| on[g]).collect()
}

// ---------------------------------------------------------------------------
// The checks every cut must pass.

#[derive(Debug, Default, Clone, Copy)]
struct Figures {
    elements: usize,
    groups: usize,
    symbols: usize,
    contexts: usize,
    aggregates: usize,
    hidden_relationships: usize,
    internal: usize,
    members_checked: usize,
}

/// C1–C4 and the session-level conservation for one cut. `members_cap`
/// bounds how many keys have their pages read.
#[allow(clippy::too_many_lines)]
fn check_cut(
    session: &AnalysisSession,
    request: &CutRequest,
    tests: TestFilter,
    members_cap: usize,
) -> (CutResult, Figures) {
    let index = overview(session);
    let id = session.id();
    let result = session.overview_cut(id, request, tests).expect("valid cut");
    let mut figures = Figures {
        elements: result.elements.len(),
        contexts: result.contexts.len(),
        aggregates: result.aggregates.len(),
        hidden_relationships: result.hidden_relationships.len(),
        internal: result.summary.internal.len(),
        ..Figures::default()
    };
    assert_eq!(
        session.overview_cut_size(id, request).expect("sized"),
        result.elements.len(),
        "the cheap count is the real count"
    );

    let expanded: BTreeSet<GroupIndex> = result
        .expanded
        .iter()
        .copied()
        .chain(std::iter::once(0))
        .collect();

    // C3: nodes are shown by displayed groups or as symbols, never twice and
    // never as context.
    let mut parts = 0;
    let mut sum = ContextCounts::default();
    for element in &result.elements {
        match element {
            Endpoint::Group { id } => {
                let group = index.group(id).expect("a tree group");
                assert!(
                    !expanded.contains(&group.index),
                    "displayed means collapsed"
                );
                assert!(
                    group.parent.is_some_and(|p| expanded.contains(&p)),
                    "displayed means its parent is expanded"
                );
                parts += group.counts.parts.total;
                sum.absorb(&ContextCounts::of_subtree(&group.counts));
                figures.groups += 1;
            }
            Endpoint::Symbol { id } => {
                let node = index.node(*id).expect("a placed node");
                assert!(
                    expanded.contains(&node.group),
                    "a symbol's file is expanded"
                );
                parts += 1;
                figures.symbols += 1;
            }
        }
    }
    assert_eq!(parts, session.graph().node_count(), "C3");

    // C1, C2, C4: contexts.
    let mut seen = BTreeSet::new();
    for context in &result.contexts {
        let group = index.group(&context.group).expect("a tree group");
        assert!(
            expanded.contains(&group.index),
            "a context is an expanded group"
        );
        assert!(seen.insert(group.index), "one context per group");
        assert!(!context.group.starts_with('<'), "no unlocated context");
        assert!(!group.context.is_empty(), "an empty context is not listed");
        let c = &group.context;
        // The wire carries the tree's figures unchanged.
        assert_eq!(context.files_read.total, c.files_read.total);
        assert_eq!(context.files_read.test, c.files_read.test);
        assert_eq!(context.files_failed.total, c.files_failed.total);
        assert_eq!(context.diagnostics.total, c.diagnostics.total);
        assert_eq!(context.requests.exact.total, c.requests.exact.total);
        assert_eq!(context.requests.no_match.total, c.requests.no_match.total);
        assert_eq!(context.languages.ts, c.languages.ts);
        match group.kind {
            GroupKind::File => assert!(c.files_read.total <= 1, "C4: a file holds itself"),
            GroupKind::Repository | GroupKind::Project | GroupKind::Folder => {
                assert_eq!(
                    c.files_read, group.counts.residual_files_read,
                    "C4: residual"
                );
                assert_eq!(c.requests.total().total, 0, "requests live on files");
                assert_eq!(c.diagnostics.total, 0, "diagnostics live on files");
            }
            GroupKind::Unlocated => panic!("an unlocated group holds no context"),
        }
        sum.absorb(c);
    }
    // Every expanded group that holds anything has its context listed.
    for &g in &expanded {
        assert_eq!(
            seen.contains(&g),
            !index.groups[g].context.is_empty(),
            "context listed iff non-empty"
        );
    }
    // C1: displayed subtrees plus contexts are the repository, figure by
    // figure: every read file, request and diagnostic exactly once.
    assert_eq!(sum, ContextCounts::of_subtree(&index.root().counts), "C1");
    assert!(
        result
            .contexts
            .iter()
            .all(|c| !result.elements.contains(&Endpoint::Group {
                id: c.group.clone()
            }))
    );

    // Session-level conservation and ids.
    let total: usize = result.summary.per_kind.iter().map(|k| k.total).sum();
    assert_eq!(total, session.graph().edge_count(), "K6");
    for k in &result.summary.per_kind {
        assert_eq!(k.total, k.excluded + k.aggregated + k.internal, "K1");
    }
    let mut ids = BTreeSet::new();
    for a in &result.aggregates {
        assert_eq!(a.id, aggregate_id(a.kind, &a.from, &a.to));
        assert!(ids.insert(a.id.clone()), "aggregate ids are unique");
        assert!(result.elements.contains(&a.from) && result.elements.contains(&a.to));
    }
    for h in &result.hidden_relationships {
        assert_eq!(tests, TestFilter::Exclude);
        assert_eq!(h.id, aggregate_id(h.kind, &h.from, &h.to));
        assert!(
            ids.insert(h.id.clone()),
            "hidden and visible ids never collide"
        );
    }

    // Members: pages of rows identical to the single-edge lookup.
    for a in result.aggregates.iter().take(members_cap) {
        let key = AggregateKey {
            kind: a.kind,
            from: a.from.clone(),
            to: a.to.clone(),
        };
        let rows = all_rows(session, &key, tests);
        assert_eq!(rows.len(), a.count, "A5");
        for row in &rows {
            assert_eq!(
                row.record,
                session.evidence(id, row.record.edge).expect("evidence"),
                "a member row is the evidence record"
            );
            assert_eq!(
                row.record.calibrated,
                cartograph_core::confidence::CALIBRATED
            );
            if tests == TestFilter::Exclude {
                assert!(!is_test_involved(row.source_test, row.target_test));
            }
        }
        if a.hidden > 0 {
            assert_eq!(
                all_rows(session, &key, TestFilter::Include).len(),
                a.count + a.hidden
            );
        }
        figures.members_checked += 1;
    }
    for h in result.hidden_relationships.iter().take(members_cap) {
        let key = AggregateKey {
            kind: h.kind,
            from: h.from.clone(),
            to: h.to.clone(),
        };
        assert!(all_rows(session, &key, TestFilter::Exclude).is_empty());
        let rows = all_rows(session, &key, TestFilter::Include);
        assert_eq!(rows.len(), h.hidden);
        assert!(
            rows.iter()
                .all(|r| is_test_involved(r.source_test, r.target_test))
        );
        figures.members_checked += 1;
    }
    (result, figures)
}

/// Every row behind a key, read page by page at the largest page size.
fn all_rows(
    session: &AnalysisSession,
    key: &AggregateKey,
    tests: TestFilter,
) -> Vec<cartograph_desktop::overview::MemberRow> {
    let id = session.id();
    let mut rows = Vec::new();
    let mut offset = 0;
    loop {
        let page = session
            .overview_members(id, key, tests, offset, MAX_MEMBERS_PAGE)
            .expect("a valid page");
        assert_eq!(page.offset, offset);
        assert!(page.rows.len() <= MAX_MEMBERS_PAGE);
        let done = page.rows.is_empty() || offset + page.rows.len() >= page.total;
        offset += page.rows.len();
        rows.extend(page.rows);
        if done {
            assert_eq!(rows.len(), page.total);
            return rows;
        }
    }
}

// ---------------------------------------------------------------------------
// Fixture tests.

#[test]
fn every_kind_of_cut_conserves_nodes_edges_and_context() {
    let fixture = Fixture::new("cuts");
    let session = session_for(fixture.path());
    let index = overview(&session);

    let api = index.group("/api").expect("api").index;
    let shop = index.group("/api/shop").expect("folder").index;
    let views = index.file_group("api/shop/views.py").expect("file");
    let mut cuts = vec![
        CutRequest::Expanded(Vec::new()),
        CutRequest::Expanded(vec![api]),
        CutRequest::Expanded(closed(index, shop)),
        CutRequest::Expanded(closed(index, views)),
        CutRequest::ExpandAll,
    ];
    let mut rng = Lcg(0x0c07_0004);
    for _ in 0..40 {
        cuts.push(CutRequest::Expanded(random_cut(index, &mut rng, 2)));
    }
    for cut in &cuts {
        for tests in [TestFilter::Exclude, TestFilter::Include] {
            check_cut(&session, cut, tests, usize::MAX);
        }
    }

    // The initial cut: the repository's residual is its context.
    let (initial, _) = check_cut(
        &session,
        &CutRequest::Expanded(Vec::new()),
        TestFilter::Exclude,
        usize::MAX,
    );
    let root = initial
        .contexts
        .iter()
        .find(|c| c.group == "/")
        .expect("the root holds setup_root.py directly");
    assert_eq!(root.files_read.total, 1);

    // The file cut: views.py's own requests and nothing else.
    let (file_cut, _) = check_cut(
        &session,
        &CutRequest::Expanded(closed(index, views)),
        TestFilter::Exclude,
        usize::MAX,
    );
    assert!(
        file_cut
            .contexts
            .iter()
            .any(|c| c.group == "/api/shop/views.py")
    );
    assert!(
        file_cut
            .elements
            .iter()
            .any(|e| matches!(e, Endpoint::Symbol { .. }))
    );

    // expandAll: every element a symbol, every group expanded.
    let (all, figures) = check_cut(&session, &CutRequest::ExpandAll, TestFilter::Include, 0);
    assert!(all.expand_all);
    assert_eq!(all.expanded, (0..index.groups.len()).collect::<Vec<_>>());
    assert_eq!(figures.symbols, session.graph().node_count());
    assert!(all.aggregates.iter().all(|a| a.direct));
}

#[test]
fn every_group_context_is_its_figures_minus_its_childrens() {
    let fixture = Fixture::new("context");
    let session = session_for(fixture.path());
    let index = overview(&session);
    for group in &index.groups {
        let mut rebuilt = group.context;
        for &child in &group.children {
            rebuilt.absorb(&ContextCounts::of_subtree(&index.groups[child].counts));
        }
        assert_eq!(
            rebuilt,
            ContextCounts::of_subtree(&group.counts),
            "{}: context + children = subtree",
            group.id
        );
    }
    let failed: usize = index
        .groups
        .iter()
        .map(|g| g.context.files_failed.total)
        .sum();
    assert_eq!(
        failed,
        index.root().counts.coverage.files_failed.total,
        "each failed file is held by exactly one context"
    );
}

#[test]
fn hidden_relationships_and_mixed_aggregates_on_a_real_analysis() {
    let fixture = Fixture::new("hidden");
    let session = session_for(fixture.path());
    let id = session.id();
    let index = overview(&session);
    let web = index.group("/web").expect("web").index;
    let src = index.group("/web/src").expect("src").index;
    let cut = CutRequest::Expanded(vec![web, src]);

    let excluded = session
        .overview_cut(id, &cut, TestFilter::Exclude)
        .expect("cut");
    let included = session
        .overview_cut(id, &cut, TestFilter::Include)
        .expect("cut");
    assert!(included.hidden_relationships.is_empty());

    // The test client's calls are test-involved; with tests excluded they
    // are counted as hidden, never dropped.
    let hidden_total: usize = excluded
        .aggregates
        .iter()
        .map(|a| a.hidden)
        .chain(excluded.hidden_relationships.iter().map(|h| h.hidden))
        .chain(excluded.summary.internal.iter().map(|i| i.hidden))
        .sum();
    let involved: usize = excluded
        .summary
        .per_kind
        .iter()
        .map(|k| k.test_involved)
        .sum();
    assert!(involved > 0, "the fixture has test-involved relationships");
    assert_eq!(hidden_total, involved);

    // A hidden relationship's id is the id the key has with tests included.
    for h in &excluded.hidden_relationships {
        let shown = included
            .aggregates
            .iter()
            .find(|a| a.id == h.id)
            .expect("drawable with tests included");
        assert_eq!(shown.count, h.hidden);
        assert_eq!(shown.test_involved, h.hidden);
    }
    // Every aggregate id survives a filter change, with the same key.
    for a in &excluded.aggregates {
        let same = included
            .aggregates
            .iter()
            .find(|b| b.id == a.id)
            .expect("still drawable");
        assert_eq!(same.count, a.count + a.hidden);
    }
    assert!(
        excluded
            .hidden_relationships
            .iter()
            .any(|h| h.kind == EdgeKind::HttpCall),
        "the test-only route is a hidden relationship: {:?}",
        excluded.hidden_relationships
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn the_wire_shape_is_the_specifications() {
    let fixture = Fixture::new("wire");
    let session = session_for(fixture.path());
    let id = session.id();
    let index = overview(&session);
    let web = index.group("/web").expect("web").index;
    let src = index.group("/web/src").expect("src").index;
    let result = session
        .overview_cut(
            id,
            &CutRequest::Expanded(vec![src, web, web]),
            TestFilter::Exclude,
        )
        .expect("cut");
    assert_eq!(
        result.expanded,
        vec![web.min(src), web.max(src)],
        "sorted, deduplicated"
    );

    let json = serde_json::to_value(&result).expect("serialises");
    let keys = |v: &serde_json::Value| -> Vec<String> {
        let mut k: Vec<String> = v.as_object().expect("object").keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(&json),
        [
            "aggregates",
            "analysis",
            "contexts",
            "elements",
            "expandAll",
            "expanded",
            "hiddenRelationships",
            "summary",
            "tests"
        ]
    );
    assert_eq!(json["tests"], "exclude");
    assert_eq!(keys(&json["summary"]), ["internal", "perKind"]);

    let aggregate = &json["aggregates"][0];
    assert_eq!(
        keys(aggregate),
        [
            "classes",
            "confidence",
            "count",
            "direct",
            "distinctPairs",
            "distinctSources",
            "distinctTargets",
            "from",
            "hidden",
            "hiddenClasses",
            "id",
            "kind",
            "testInvolved",
            "to"
        ]
    );
    assert_eq!(keys(&aggregate["classes"]).len(), 9);
    assert_eq!(
        keys(&aggregate["confidence"][0]),
        ["count", "deterministic", "provenance", "value"],
        "a histogram bucket; no average anywhere"
    );

    let hidden = json["hiddenRelationships"]
        .as_array()
        .expect("array")
        .first()
        .expect("the fixture has one");
    assert_eq!(
        keys(hidden),
        [
            "from",
            "hidden",
            "hiddenClasses",
            "id",
            "kind",
            "reason",
            "to"
        ],
        "no count, confidence or direct: nothing to draw"
    );
    assert_eq!(hidden["reason"], "test-filter");
    assert_eq!(keys(&hidden["hiddenClasses"]).len(), 9);

    let group = serde_json::to_value(Endpoint::Group { id: "/web".into() }).expect("json");
    assert_eq!(group, serde_json::json!({"type": "group", "id": "/web"}));
    let symbol = serde_json::to_value(Endpoint::Symbol {
        id: NodeId::from_raw(7),
    })
    .expect("json");
    assert_eq!(symbol, serde_json::json!({"type": "symbol", "id": 7}));

    let context = json["contexts"][0].clone();
    assert_eq!(
        keys(&context),
        [
            "diagnostics",
            "filesFailed",
            "filesRead",
            "filesWithDiagnostics",
            "filesWithParts",
            "group",
            "languages",
            "requests"
        ],
        "no node or edge count: a context is never an element"
    );
    assert_eq!(
        keys(&context["requests"]),
        ["ambiguous", "exact", "no-match", "strong", "unsupported"]
    );

    // A member row is the evidence record plus the two classes.
    let a = &result.aggregates[0];
    let page = session
        .overview_members(
            id,
            &AggregateKey {
                kind: a.kind,
                from: a.from.clone(),
                to: a.to.clone(),
            },
            TestFilter::Exclude,
            0,
            1,
        )
        .expect("page");
    let page_json = serde_json::to_value(&page).expect("json");
    assert_eq!(
        keys(&page_json),
        [
            "analysis", "key", "limit", "offset", "rows", "tests", "total"
        ]
    );
    let row = &page_json["rows"][0];
    assert_eq!(row["calibrated"], false);
    assert!(row.get("sourceTest").is_some() && row.get("targetTest").is_some());
    assert_eq!(
        serde_json::to_value(PathClass::NonTest).expect("json"),
        "non-test"
    );
}

#[test]
fn aggregate_ids_are_deterministic_and_escape_separators() {
    let group = |id: &str| Endpoint::Group { id: id.to_owned() };
    let symbol = Endpoint::Symbol {
        id: NodeId::from_raw(42),
    };
    assert_eq!(
        aggregate_id(EdgeKind::HttpCall, &group("/web"), &group("/api")),
        "http-call|g/web|g/api"
    );
    assert_eq!(
        aggregate_id(EdgeKind::Call, &group("/a|b 100%"), &symbol),
        "call|g/a%7Cb%20100%25|n42"
    );
    assert_eq!(
        aggregate_id(EdgeKind::OrmAccess, &symbol, &group("<Table>")),
        "orm-access|n42|g%3CTable%3E"
    );
    // A group and a symbol can never share an encoding.
    assert_ne!(
        aggregate_id(EdgeKind::Call, &group("42"), &symbol),
        aggregate_id(EdgeKind::Call, &symbol, &symbol)
    );

    // Two analyses of the same repository give the same ids.
    let fixture = Fixture::new("ids");
    let first = session_for(fixture.path());
    let second = session_for(fixture.path());
    let cut = CutRequest::Expanded(Vec::new());
    let ids = |s: &AnalysisSession| -> Vec<String> {
        s.overview_cut(s.id(), &cut, TestFilter::Exclude)
            .expect("cut")
            .aggregates
            .into_iter()
            .map(|a| a.id)
            .collect()
    };
    assert_eq!(ids(&first), ids(&second));
}

#[test]
#[allow(clippy::too_many_lines)]
fn requests_are_refused_in_the_specified_order() {
    let fixture = Fixture::new("errors");
    let session = session_for(fixture.path());
    let id = session.id();
    let stale = id.next();
    let index = overview(&session);
    let shop = index.group("/api/shop").expect("folder").index;
    let api = index.group("/api").expect("api").index;
    let kind = |r: Result<CutResult, cartograph_desktop::error::DesktopError>| {
        r.expect_err("refused").kind
    };

    // Cuts: stale, then unknown, then not closed.
    let bad = CutRequest::Expanded(vec![shop, 10_000]);
    assert_eq!(
        kind(session.overview_cut(stale, &bad, TestFilter::Exclude)),
        DesktopErrorKind::StaleSelection
    );
    assert_eq!(
        kind(session.overview_cut(id, &bad, TestFilter::Exclude)),
        DesktopErrorKind::UnknownGroup
    );
    assert_eq!(
        kind(session.overview_cut(id, &CutRequest::Expanded(vec![shop]), TestFilter::Exclude)),
        DesktopErrorKind::InvalidCut
    );
    assert_eq!(
        session
            .overview_cut_size(id, &CutRequest::Expanded(vec![shop]))
            .expect_err("refused")
            .kind,
        DesktopErrorKind::InvalidCut
    );

    // No overview: the analysis did not opt in.
    let repository = validate(fixture.path()).expect("validates");
    let (_, _, plain) = analyze_with(
        &repository,
        AnalysisId::first(),
        AnalysisOptions {
            report: false,
            overview: false,
        },
    )
    .expect("analyses");
    assert_eq!(
        kind(plain.overview_cut(plain.id(), &CutRequest::ExpandAll, TestFilter::Exclude)),
        DesktopErrorKind::NoOverview
    );

    // Members: stale, then the key, then the limit, then the offset.
    let web = Endpoint::Group { id: "/web".into() };
    let api_end = Endpoint::Group { id: "/api".into() };
    let key = |from: &Endpoint, to: &Endpoint| AggregateKey {
        kind: EdgeKind::HttpCall,
        from: from.clone(),
        to: to.clone(),
    };
    let members = |analysis, k: &AggregateKey, offset, limit| {
        session
            .overview_members(analysis, k, TestFilter::Exclude, offset, limit)
            .map(|p| p.total)
            .map_err(|e| e.kind)
    };
    let missing = Endpoint::Group {
        id: "/nowhere".into(),
    };
    let ghost = Endpoint::Symbol {
        id: NodeId::from_raw(1_000_000),
    };
    assert_eq!(
        members(stale, &key(&missing, &api_end), 0, 0),
        Err(DesktopErrorKind::StaleSelection)
    );
    assert_eq!(
        members(id, &key(&missing, &api_end), 0, 0),
        Err(DesktopErrorKind::UnknownGroup)
    );
    assert_eq!(
        members(id, &key(&web, &ghost), 0, 0),
        Err(DesktopErrorKind::UnknownNode)
    );
    let inner = Endpoint::Group {
        id: index.groups[shop].id.clone(),
    };
    assert_eq!(
        members(id, &key(&api_end, &inner), 0, 0),
        Err(DesktopErrorKind::InvalidMembersQuery),
        "overlap is a key error, reported before the limit"
    );
    assert_eq!(
        members(id, &key(&api_end, &api_end), 0, 10),
        Err(DesktopErrorKind::InvalidMembersQuery)
    );
    assert_eq!(
        members(id, &key(&web, &api_end), 0, 0),
        Err(DesktopErrorKind::InvalidMembersQuery)
    );
    assert_eq!(
        members(id, &key(&web, &api_end), 0, MAX_MEMBERS_PAGE + 1),
        Err(DesktopErrorKind::InvalidMembersQuery),
        "refused, never clamped"
    );
    let total = members(id, &key(&web, &api_end), 0, 1).expect("valid");
    assert!(total > 0);
    assert_eq!(
        members(id, &key(&web, &api_end), total, 1),
        Ok(total),
        "an offset at the end is an empty last page"
    );
    assert_eq!(
        members(id, &key(&web, &api_end), total + 1, 1),
        Err(DesktopErrorKind::InvalidMembersQuery)
    );
    let _ = api;
}

#[test]
fn member_pages_tile_the_key_exactly_once() {
    let fixture = Fixture::new("pages");
    let session = session_for(fixture.path());
    let id = session.id();
    let result = session
        .overview_cut(id, &CutRequest::Expanded(Vec::new()), TestFilter::Include)
        .expect("cut");
    for a in &result.aggregates {
        let key = AggregateKey {
            kind: a.kind,
            from: a.from.clone(),
            to: a.to.clone(),
        };
        let whole = all_rows(&session, &key, TestFilter::Include);
        // Pages of one row each give the same sequence.
        let mut one_by_one = Vec::new();
        for offset in 0..whole.len() {
            let page = session
                .overview_members(id, &key, TestFilter::Include, offset, 1)
                .expect("page");
            assert_eq!(page.total, whole.len());
            one_by_one.extend(page.rows);
        }
        assert_eq!(one_by_one, whole);
        let edges: BTreeSet<_> = whole.iter().map(|r| r.record.edge).collect();
        assert_eq!(edges.len(), whole.len(), "no edge twice");
    }
}

#[test]
fn the_new_error_kinds_serialise_under_their_agreed_names() {
    for (kind, expected) in [
        (DesktopErrorKind::NoOverview, "\"noOverview\""),
        (DesktopErrorKind::UnknownGroup, "\"unknownGroup\""),
        (DesktopErrorKind::InvalidCut, "\"invalidCut\""),
        (
            DesktopErrorKind::InvalidMembersQuery,
            "\"invalidMembersQuery\"",
        ),
    ] {
        assert_eq!(serde_json::to_string(&kind).expect("serialises"), expected);
    }
}

/// D8: one calibration status. No production source states it as a literal;
/// every consumer reads `cartograph_core::confidence::CALIBRATED`.
#[test]
fn calibration_is_stated_in_exactly_one_place() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .to_path_buf();
    let mut offenders = Vec::new();
    let mut readers = 0;
    let mut stack = vec![crates];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("readable") {
            let path = entry.expect("entry").path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if !matches!(name, "tests" | "benches" | "target" | "fixtures") {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs")
                || !path.components().any(|c| c.as_os_str() == "src")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("utf-8");
            // Unit tests in the same file may assert on the value.
            let production = text.split("#[cfg(test)]").next().unwrap_or("");
            for literal in ["calibrated: false", "calibrated: true"] {
                if production.contains(literal) {
                    offenders.push(format!("{}: {literal}", path.display()));
                }
            }
            readers += production.matches("confidence::CALIBRATED").count();
        }
    }
    assert!(offenders.is_empty(), "calibration literals: {offenders:?}");
    assert!(
        readers >= 3,
        "evidence, BLAST and the CLI read the constant"
    );
    const { assert!(!cartograph_core::confidence::CALIBRATED) };
}

// ---------------------------------------------------------------------------
// Real datasets (opt-in).

#[test]
#[ignore = "needs real repositories; set CARTOGRAPH_OVERVIEW_DATASETS"]
#[allow(clippy::too_many_lines)]
fn real_datasets_conserve_everything() {
    let Ok(list) = std::env::var("CARTOGRAPH_OVERVIEW_DATASETS") else {
        return;
    };
    for path in list.split(';').filter(|p| !p.is_empty()) {
        let started = Instant::now();
        let session = session_for(Path::new(path));
        let analysed = started.elapsed();
        let index = overview(&session);
        let graph = session.graph();
        println!(
            "\n== {path}\n   nodes {} edges {} groups {} (analysis {:.1?})",
            graph.node_count(),
            graph.edge_count(),
            index.groups.len(),
            analysed
        );

        let initial = CutRequest::Expanded(Vec::new());
        let largest_project = index
            .groups
            .iter()
            .filter(|g| g.kind == GroupKind::Project)
            .max_by_key(|g| g.counts.parts.total)
            .map(|g| g.index);
        let mut cuts: Vec<(String, CutRequest)> = vec![("initial".into(), initial)];
        if let Some(p) = largest_project {
            cuts.push((
                format!("project {}", index.groups[p].id),
                CutRequest::Expanded(closed(index, p)),
            ));
        }
        let folder = index
            .groups
            .iter()
            .filter(|g| g.kind == GroupKind::Folder)
            .max_by_key(|g| g.counts.parts.total)
            .map(|g| g.index);
        if let Some(f) = folder {
            cuts.push((
                format!("folder {}", index.groups[f].id),
                CutRequest::Expanded(closed(index, f)),
            ));
        }
        let file = index
            .groups
            .iter()
            .filter(|g| g.kind == GroupKind::File)
            .max_by_key(|g| g.counts.parts.total)
            .map(|g| g.index);
        if let Some(f) = file {
            cuts.push((
                format!("file {}", index.groups[f].id),
                CutRequest::Expanded(closed(index, f)),
            ));
        }
        cuts.push(("expandAll".into(), CutRequest::ExpandAll));
        let mut rng = Lcg(0x0da7_a5e7);
        for i in 0..8 {
            cuts.push((
                format!("random {i}"),
                CutRequest::Expanded(random_cut(index, &mut rng, 3)),
            ));
        }

        for (name, cut) in &cuts {
            for tests in [TestFilter::Exclude, TestFilter::Include] {
                let started = Instant::now();
                let result = session.overview_cut(session.id(), cut, tests).expect("cut");
                let cut_time = started.elapsed();
                drop(result);
                let (result, f) = check_cut(&session, cut, tests, 40);
                let involved: usize = result
                    .summary
                    .per_kind
                    .iter()
                    .map(|k| k.test_involved)
                    .sum();
                let excluded: usize = result.summary.per_kind.iter().map(|k| k.excluded).sum();
                let aggregated: usize = result.summary.per_kind.iter().map(|k| k.aggregated).sum();
                let internal: usize = result.summary.per_kind.iter().map(|k| k.internal).sum();
                // The nine buckets, over aggregates, internal entries and
                // hidden members: every edge in exactly one bucket.
                let mut buckets: std::collections::BTreeMap<String, usize> =
                    std::collections::BTreeMap::new();
                let mut add = |m: &cartograph_graph::aggregate::ClassMatrix| {
                    for (k, v) in serde_json::to_value(m)
                        .expect("json")
                        .as_object()
                        .expect("map")
                    {
                        *buckets.entry(k.clone()).or_default() +=
                            usize::try_from(v.as_u64().expect("n")).expect("fits");
                    }
                };
                let mut visible = 0;
                for a in &result.aggregates {
                    add(&a.classes);
                    add(&a.hidden_classes);
                    visible += a.classes.total();
                }
                for h in &result.hidden_relationships {
                    add(&h.hidden_classes);
                }
                for i in &result.summary.internal {
                    add(&i.classes);
                    add(&i.hidden_classes);
                }
                assert_eq!(visible, aggregated, "visible buckets sum to aggregated");
                let bucket_sum: usize = buckets.values().sum();
                assert_eq!(
                    bucket_sum,
                    graph.edge_count(),
                    "nine buckets cover every edge"
                );
                let test_buckets: usize = buckets
                    .iter()
                    .filter(|(k, _)| k.split('>').any(|c| c == "test"))
                    .map(|(_, v)| v)
                    .sum();
                assert_eq!(test_buckets, involved, "five buckets are test-involved");
                println!(
                    "   {name:<40} {tests:?}: el {} (g {} s {}) ctx {} agg {} hidden-rel {} int {} \
                     | total {} involved {} excluded {} aggregated {} internal {} \
                     | members checked {} | cut {:.1?}
      buckets {buckets:?}",
                    f.elements,
                    f.groups,
                    f.symbols,
                    f.contexts,
                    f.aggregates,
                    f.hidden_relationships,
                    f.internal,
                    graph.edge_count(),
                    involved,
                    excluded,
                    aggregated,
                    internal,
                    f.members_checked,
                    cut_time
                );
            }
        }
    }
}
