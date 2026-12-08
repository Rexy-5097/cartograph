//! R-4 of the Architecture Overview (ADR-0025, proposed): aggregate
//! relationships over a cut, their conservation, the test filter, the
//! confidence histogram and the member query.
//!
//! The hand-worked fixture's expectations are worked out on paper, not read
//! off the implementation. The property tests compare every random cut with
//! a second, deliberately naive resolution written here, so a shared bug in
//! the resolver cannot pass both.

#![allow(
    clippy::float_cmp,
    reason = "confidence is read off edges and compared exactly; see ADR-0018"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cartograph_core::{
    Confidence, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation,
};
use cartograph_graph::aggregate::{
    self, AggregateError, Aggregation, ClassMatrix, Cut, Element, Grouping, PathClass, TestFilter,
    is_test_involved,
};
use cartograph_graph::{ArchitectureGraph, EdgeSpec};
use cartograph_testkit::fixed_clock;

// ---------------------------------------------------------------------------
// A small deterministic generator, so random cases need no dependency.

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

    fn coin(&mut self) -> bool {
        self.next() & 1 == 1
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

// ---------------------------------------------------------------------------
// A fixture: named groups, named nodes, and edges described by names, so the
// same fixture can be built in any insertion order.

#[derive(Clone)]
struct EdgeDef {
    from: String,
    to: String,
    kind: EdgeKind,
    confidence: f32,
    provenance: Provenance,
    file: String,
    line: u32,
    column: Option<u32>,
}

#[derive(Clone)]
struct Spec {
    /// `parents[i]` is group `i`'s parent.
    parents: Vec<Option<usize>>,
    /// Node name, leaf group, class, file (none for an unlocated node).
    nodes: Vec<(String, usize, PathClass, Option<String>)>,
    edges: Vec<EdgeDef>,
}

struct Built {
    graph: ArchitectureGraph,
    grouping: Grouping,
    ids: BTreeMap<String, NodeId>,
    names: HashMap<NodeId, String>,
}

impl Spec {
    /// Builds the graph, inserting nodes and edges in the given orders.
    fn build_in(&self, node_order: &[usize], edge_order: &[usize]) -> Built {
        let mut graph = ArchitectureGraph::with_clock(fixed_clock);
        let mut ids = BTreeMap::new();
        let mut names = HashMap::new();
        for &i in node_order {
            let (name, _, _, file) = &self.nodes[i];
            let location = file
                .as_ref()
                .map(|f| SourceLocation::new(f.clone(), 1).expect("location"));
            let kind = if file.is_some() {
                NodeKind::Function
            } else {
                NodeKind::Table
            };
            let id = graph.add_node(kind, name.clone(), location).expect("node");
            ids.insert(name.clone(), id);
            names.insert(id, name.clone());
        }
        for &i in edge_order {
            let e = &self.edges[i];
            let mut location = SourceLocation::new(e.file.clone(), e.line).expect("location");
            if let Some(c) = e.column {
                location = location.with_column(c).expect("column");
            }
            graph
                .add_edge(EdgeSpec {
                    source: ids[&e.from],
                    target: ids[&e.to],
                    kind: e.kind,
                    confidence: Confidence::new(e.confidence).expect("confidence"),
                    provenance: e.provenance,
                    evidence: Evidence::new(format!("edge {i}")).expect("evidence"),
                    location,
                    commit: None,
                })
                .expect("edge");
        }
        let grouping = Grouping::new(
            self.parents.clone(),
            self.nodes
                .iter()
                .map(|(name, leaf, class, _)| (ids[name], *leaf, *class)),
        )
        .expect("grouping");
        Built {
            graph,
            grouping,
            ids,
            names,
        }
    }

    fn build(&self) -> Built {
        let nodes: Vec<usize> = (0..self.nodes.len()).collect();
        let edges: Vec<usize> = (0..self.edges.len()).collect();
        self.build_in(&nodes, &edges)
    }
}

#[allow(clippy::too_many_arguments)]
fn edge(
    from: &str,
    to: &str,
    kind: EdgeKind,
    confidence: f32,
    provenance: Provenance,
    file: &str,
    line: u32,
) -> EdgeDef {
    EdgeDef {
        from: from.to_owned(),
        to: to.to_owned(),
        kind,
        confidence,
        provenance,
        file: file.to_owned(),
        line,
        column: None,
    }
}

// ---------------------------------------------------------------------------
// The hand-worked fixture.
//
//   0  /                      repository
//   1  /api                   a1, a2 in a.py; b1 in b.py
//   2  /api/a.py
//   3  /api/b.py
//   4  /web                   x1 in x.ts; xt in x.test.ts (test)
//   5  /web/x.ts
//   6  /tests                 t1 in t.py (test)
//   7  /tests/t.py
//   8  <Table>                tbl (unknown)
//   9  /web/x.test.ts

const A: usize = 1;
const A_PY: usize = 2;
const B_PY: usize = 3;
const WEB: usize = 4;
const X_TS: usize = 5;
const TESTS: usize = 6;
const T_PY: usize = 7;
const TABLE: usize = 8;
const X_TEST: usize = 9;

fn fixture() -> Spec {
    use EdgeKind::{Call, HttpCall, Import, OrmAccess, Queries};
    use PathClass::{NonTest, Test, Unknown};
    use Provenance::{
        LspSymbolResolution as Lsp, OrmResolution as Orm, RouteMatcher as Route,
        StaticImportResolution as Static,
    };
    let node = |name: &str, leaf, class, file: Option<&str>| {
        (name.to_owned(), leaf, class, file.map(str::to_owned))
    };
    Spec {
        parents: vec![
            None,
            Some(0),
            Some(A),
            Some(A),
            Some(0),
            Some(WEB),
            Some(0),
            Some(TESTS),
            Some(0),
            Some(WEB),
        ],
        nodes: vec![
            node("a1", A_PY, NonTest, Some("api/a.py")),
            node("a2", A_PY, NonTest, Some("api/a.py")),
            node("b1", B_PY, NonTest, Some("api/b.py")),
            node("x1", X_TS, NonTest, Some("web/x.ts")),
            node("xt", X_TEST, Test, Some("web/x.test.ts")),
            node("t1", T_PY, Test, Some("tests/t.py")),
            node("tbl", TABLE, Unknown, None),
        ],
        edges: vec![
            // Two parallel calls a1 → b1 with different confidences.
            edge("a1", "b1", Call, 0.9, Lsp, "api/a.py", 3),
            edge("a1", "b1", Call, 0.7, Lsp, "api/a.py", 4),
            // A self-call, internal under every cut.
            edge("a1", "a1", Call, 0.9, Lsp, "api/a.py", 5),
            // The reverse direction.
            edge("b1", "a1", Call, 0.9, Lsp, "api/b.py", 2),
            // An import: kinds are never merged with Call.
            edge("a1", "b1", Import, 1.0, Static, "api/a.py", 1),
            // The web calls the api twice; a test in the web calls it once.
            edge("x1", "a1", HttpCall, 0.8, Route, "web/x.ts", 7),
            edge("x1", "a2", HttpCall, 0.6, Route, "web/x.ts", 9),
            edge("xt", "a1", HttpCall, 0.8, Route, "web/x.test.ts", 2),
            // A test calls the api and the web: every member test-involved.
            edge("t1", "a1", Call, 0.9, Lsp, "tests/t.py", 4),
            edge("t1", "x1", HttpCall, 0.8, Route, "tests/t.py", 6),
            // The api reads a table: non-test → unknown, not test-involved.
            edge("a2", "tbl", OrmAccess, 0.7, Orm, "api/a.py", 8),
            // A test reads it too: test → unknown, test-involved.
            edge("t1", "tbl", Queries, 0.7, Orm, "tests/t.py", 9),
        ],
    }
}

fn find(
    result: &Aggregation,
    kind: EdgeKind,
    from: Element,
    to: Element,
) -> Option<&aggregate::Aggregate> {
    result
        .aggregates
        .iter()
        .find(|a| a.kind == kind && a.from == from && a.to == to)
}

fn kind_summary(result: &Aggregation, kind: EdgeKind) -> aggregate::KindSummary {
    *result
        .per_kind
        .iter()
        .find(|k| k.kind == kind)
        .expect("kind present")
}

#[test]
#[allow(clippy::too_many_lines)]
fn the_initial_cut_aggregates_by_kind_and_direction_and_hides_test_only_keys() {
    let built = fixture().build();
    let cut = Cut::new(&built.grouping, []).expect("cut");
    let result =
        aggregate::aggregate(&built.graph, &built.grouping, &cut, TestFilter::Exclude).expect("ok");

    assert_eq!(
        result.elements,
        vec![
            Element::Group(A),
            Element::Group(WEB),
            Element::Group(TESTS),
            Element::Group(TABLE)
        ]
    );

    // R4 and the mixed key: two visible web → api calls, one hidden.
    let http = find(
        &result,
        EdgeKind::HttpCall,
        Element::Group(WEB),
        Element::Group(A),
    )
    .expect("web → api");
    assert_eq!((http.count, http.hidden, http.test_involved), (2, 1, 1));
    assert_eq!(http.classes.get(PathClass::NonTest, PathClass::NonTest), 2);
    assert_eq!(
        http.hidden_classes.get(PathClass::Test, PathClass::NonTest),
        1
    );
    assert_eq!(
        (
            http.distinct_sources,
            http.distinct_targets,
            http.distinct_pairs
        ),
        (1, 2, 2),
        "distinct figures count visible members only"
    );
    assert!(!http.direct);
    // R8: one bucket per (provenance, value), value descending.
    let buckets: Vec<(Provenance, f32, usize)> = http
        .confidence
        .iter()
        .map(|c| (c.provenance, c.value, c.count))
        .collect();
    assert_eq!(
        buckets,
        vec![
            (Provenance::RouteMatcher, 0.8, 1),
            (Provenance::RouteMatcher, 0.6, 1)
        ]
    );
    assert!(http.confidence.iter().all(|c| c.deterministic));

    // R1/R10 under the filter: a key whose every member is test-involved is
    // not drawable. It is listed as hidden, and it has no count to draw.
    assert!(
        find(
            &result,
            EdgeKind::Call,
            Element::Group(TESTS),
            Element::Group(A)
        )
        .is_none()
    );
    let hidden: Vec<(EdgeKind, Element, Element, usize)> = result
        .hidden_relationships
        .iter()
        .map(|h| (h.kind, h.from, h.to, h.hidden))
        .collect();
    assert_eq!(
        hidden,
        vec![
            (EdgeKind::Call, Element::Group(TESTS), Element::Group(A), 1),
            (
                EdgeKind::HttpCall,
                Element::Group(TESTS),
                Element::Group(WEB),
                1
            ),
            (
                EdgeKind::Queries,
                Element::Group(TESTS),
                Element::Group(TABLE),
                1
            ),
        ]
    );
    let queries = &result.hidden_relationships[2];
    assert_eq!(
        queries
            .hidden_classes
            .get(PathClass::Test, PathClass::Unknown),
        1
    );

    // Unknown → non-test and non-test → unknown are not test-involved.
    let orm = find(
        &result,
        EdgeKind::OrmAccess,
        Element::Group(A),
        Element::Group(TABLE),
    )
    .expect("api → table");
    assert_eq!((orm.count, orm.hidden, orm.test_involved), (1, 0, 0));
    assert_eq!(orm.classes.get(PathClass::NonTest, PathClass::Unknown), 1);
    assert!(
        !orm.confidence[0].deterministic,
        "ORM resolution is a prior"
    );

    // R5: inside /api, the calls and the import are internal, per kind.
    let internal: Vec<(Element, EdgeKind, usize)> = result
        .internal
        .iter()
        .map(|i| (i.element, i.kind, i.count))
        .collect();
    assert_eq!(
        internal,
        vec![
            (Element::Group(A), EdgeKind::Call, 4),
            (Element::Group(A), EdgeKind::Import, 1),
        ]
    );
    assert!(
        result.aggregates.iter().all(|a| a.from != a.to),
        "no self-loops"
    );

    // R6: per-kind conservation.
    let call = kind_summary(&result, EdgeKind::Call);
    assert_eq!(
        (
            call.total,
            call.test_involved,
            call.excluded,
            call.aggregated,
            call.internal
        ),
        (5, 1, 1, 0, 4)
    );
    let http = kind_summary(&result, EdgeKind::HttpCall);
    assert_eq!(
        (
            http.total,
            http.test_involved,
            http.excluded,
            http.aggregated,
            http.internal
        ),
        (4, 2, 2, 2, 0)
    );
    let total: usize = result.per_kind.iter().map(|k| k.total).sum();
    assert_eq!(total, built.graph.edge_count());
}

#[test]
fn including_tests_turns_hidden_relationships_into_ordinary_aggregates() {
    let built = fixture().build();
    let cut = Cut::new(&built.grouping, []).expect("cut");
    let result =
        aggregate::aggregate(&built.graph, &built.grouping, &cut, TestFilter::Include).expect("ok");
    assert!(result.hidden_relationships.is_empty());
    assert!(result.per_kind.iter().all(|k| k.excluded == 0));

    let http = find(
        &result,
        EdgeKind::HttpCall,
        Element::Group(WEB),
        Element::Group(A),
    )
    .expect("web → api");
    assert_eq!((http.count, http.hidden, http.test_involved), (3, 0, 1));
    assert_eq!(http.hidden_classes.total(), 0);
    assert_eq!(http.classes.test_involved(), 1);
    assert_eq!(http.confidence[0].count, 2, "both 0.8 edges share a bucket");

    let tests = find(
        &result,
        EdgeKind::Call,
        Element::Group(TESTS),
        Element::Group(A),
    )
    .expect("tests → api, drawable with tests included");
    assert_eq!((tests.count, tests.test_involved), (1, 1));
}

#[test]
fn all_four_endpoint_combinations_resolve_and_only_symbol_pairs_are_direct() {
    let built = fixture().build();
    let a1 = Element::Symbol(built.ids["a1"]);
    let a2 = Element::Symbol(built.ids["a2"]);
    let b1 = Element::Symbol(built.ids["b1"]);

    // /api and a.py expanded: a1, a2 are symbols; b.py is a group.
    let cut = Cut::new(&built.grouping, [A, A_PY]).expect("cut");
    let result =
        aggregate::aggregate(&built.graph, &built.grouping, &cut, TestFilter::Exclude).expect("ok");
    assert_eq!(
        result.elements,
        vec![
            Element::Group(B_PY),
            Element::Group(WEB),
            Element::Group(TESTS),
            Element::Group(TABLE),
            a1,
            a2
        ],
        "groups by index before symbols by NodeId"
    );
    // symbol → group, with parallel edges counted.
    let calls = find(&result, EdgeKind::Call, a1, Element::Group(B_PY)).expect("a1 → b.py");
    assert_eq!(
        (calls.count, calls.distinct_pairs, calls.direct),
        (2, 1, false)
    );
    // group → symbol.
    assert_eq!(
        find(&result, EdgeKind::Call, Element::Group(B_PY), a1).map(|a| a.count),
        Some(1)
    );
    // The two web calls now land on different symbols.
    assert!(find(&result, EdgeKind::HttpCall, Element::Group(WEB), a1).is_some());
    assert!(find(&result, EdgeKind::HttpCall, Element::Group(WEB), a2).is_some());
    // A symbol's self-call is internal to the symbol, never a loop.
    assert!(
        result
            .internal
            .iter()
            .any(|i| i.element == a1 && i.kind == EdgeKind::Call && i.count == 1)
    );

    // Both files expanded: symbol → symbol is direct.
    let cut = Cut::new(&built.grouping, [A, A_PY, B_PY]).expect("cut");
    let result =
        aggregate::aggregate(&built.graph, &built.grouping, &cut, TestFilter::Exclude).expect("ok");
    let direct = find(&result, EdgeKind::Call, a1, b1).expect("a1 → b1");
    assert!(direct.direct);
    assert_eq!(direct.count, 2);
    assert_eq!(
        direct
            .confidence
            .iter()
            .map(|c| c.value)
            .collect::<Vec<_>>(),
        vec![0.9, 0.7]
    );
    // group → group still occurs beside them.
    assert!(find(&result, EdgeKind::OrmAccess, a2, Element::Group(TABLE)).is_some());
}

#[test]
fn expand_all_shows_every_node_as_a_symbol() {
    let built = fixture().build();
    let cut = Cut::all(&built.grouping);
    let result =
        aggregate::aggregate(&built.graph, &built.grouping, &cut, TestFilter::Include).expect("ok");
    let mut symbols: Vec<NodeId> = built.ids.values().copied().collect();
    symbols.sort_unstable();
    assert_eq!(
        result.elements,
        symbols.into_iter().map(Element::Symbol).collect::<Vec<_>>()
    );
    assert!(result.aggregates.iter().all(|a| a.direct));
    assert_eq!(aggregate::element_count(&built.grouping, &cut), 7);
}

#[test]
fn cuts_and_groupings_are_validated_before_anything_is_computed() {
    let built = fixture().build();
    // Unknown first, even when a non-closed index is also listed.
    assert_eq!(
        Cut::new(&built.grouping, [A_PY, 99]),
        Err(AggregateError::UnknownGroup(99))
    );
    // The smallest index whose parent is not expanded.
    assert_eq!(
        Cut::new(&built.grouping, [T_PY, A_PY]),
        Err(AggregateError::NotClosed(A_PY))
    );
    // Duplicates and order do not matter.
    assert_eq!(
        Cut::new(&built.grouping, [A_PY, A, A]),
        Cut::new(&built.grouping, [A, A_PY])
    );

    let class = PathClass::NonTest;
    let n = NodeId::from_raw(0);
    assert!(matches!(
        Grouping::new(vec![Some(0)], []),
        Err(AggregateError::MalformedGrouping(_))
    ));
    assert!(matches!(
        Grouping::new(vec![None, Some(2), Some(0)], []),
        Err(AggregateError::MalformedGrouping(_))
    ));
    assert!(matches!(
        Grouping::new(vec![None, None], []),
        Err(AggregateError::MalformedGrouping(_))
    ));
    assert!(matches!(
        Grouping::new(vec![None], [(n, 1, class)]),
        Err(AggregateError::MalformedGrouping(_))
    ));
    assert_eq!(
        Grouping::new(vec![None], [(n, 0, class), (n, 0, class)]).err(),
        Some(AggregateError::DuplicateNode(n))
    );

    // A graph node the grouping does not hold is refused, not dropped.
    let partial = Grouping::new(vec![None, Some(0)], [(built.ids["a1"], 1, class)]).expect("ok");
    let cut = Cut::new(&partial, []).expect("cut");
    assert!(matches!(
        aggregate::aggregate(&built.graph, &partial, &cut, TestFilter::Include),
        Err(AggregateError::UnmappedNode(_))
    ));
}

#[test]
fn members_are_the_aggregated_edges_in_the_total_order() {
    let mut spec = fixture();
    // Two members at one location with different columns, and one with
    // none, which orders as column 0.
    spec.edges.push(EdgeDef {
        column: Some(9),
        ..edge(
            "x1",
            "a2",
            EdgeKind::HttpCall,
            0.8,
            Provenance::RouteMatcher,
            "web/x.ts",
            7,
        )
    });
    spec.edges.push(EdgeDef {
        column: Some(2),
        ..edge(
            "x1",
            "a2",
            EdgeKind::HttpCall,
            0.8,
            Provenance::RouteMatcher,
            "web/x.ts",
            7,
        )
    });
    let built = spec.build();
    let from = Element::Group(WEB);
    let to = Element::Group(A);

    let visible = aggregate::members(
        &built.graph,
        &built.grouping,
        EdgeKind::HttpCall,
        from,
        to,
        TestFilter::Exclude,
    )
    .expect("members");
    let order: Vec<(String, u32, Option<u32>)> = visible
        .iter()
        .map(|m| {
            let l = m.edge.location();
            (l.file().to_owned(), l.line(), l.column())
        })
        .collect();
    assert_eq!(
        order,
        vec![
            ("web/x.ts".to_owned(), 7, None),
            ("web/x.ts".to_owned(), 7, Some(2)),
            ("web/x.ts".to_owned(), 7, Some(9)),
            ("web/x.ts".to_owned(), 9, None),
        ]
    );
    assert!(visible.iter().all(|m| !involved(m.source, m.target)));

    let all = aggregate::members(
        &built.graph,
        &built.grouping,
        EdgeKind::HttpCall,
        from,
        to,
        TestFilter::Include,
    )
    .expect("members");
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].edge.location().file(), "web/x.test.ts");
    assert_eq!(
        (all[0].source, all[0].target),
        (PathClass::Test, PathClass::NonTest)
    );

    // A hidden relationship's evidence is reached with tests included.
    let hidden = aggregate::members(
        &built.graph,
        &built.grouping,
        EdgeKind::Call,
        Element::Group(TESTS),
        Element::Group(A),
        TestFilter::Include,
    )
    .expect("members");
    assert_eq!(hidden.len(), 1);

    // The key does not depend on a cut: any two disjoint elements.
    let deep = aggregate::members(
        &built.graph,
        &built.grouping,
        EdgeKind::Call,
        Element::Symbol(built.ids["a1"]),
        Element::Group(B_PY),
        TestFilter::Exclude,
    )
    .expect("members");
    assert_eq!(deep.len(), 2);
}

#[test]
fn overlapping_and_unknown_member_keys_are_refused() {
    let built = fixture().build();
    let a1 = Element::Symbol(built.ids["a1"]);
    let q = |from, to| {
        aggregate::members(
            &built.graph,
            &built.grouping,
            EdgeKind::Call,
            from,
            to,
            TestFilter::Include,
        )
        .map(|m| m.len())
    };
    let overlap = Err(AggregateError::OverlappingEndpoints);
    assert_eq!(q(Element::Group(A), Element::Group(A)), overlap);
    assert_eq!(q(Element::Group(A), Element::Group(A_PY)), overlap);
    assert_eq!(q(Element::Group(A_PY), Element::Group(A)), overlap);
    assert_eq!(q(Element::Group(0), Element::Group(WEB)), overlap);
    assert_eq!(q(Element::Group(A), a1), overlap);
    assert_eq!(q(a1, Element::Group(A_PY)), overlap);
    assert_eq!(q(a1, a1), overlap);
    assert_eq!(
        q(Element::Group(42), a1),
        Err(AggregateError::UnknownGroup(42))
    );
    let stranger = NodeId::from_raw(9_999);
    assert_eq!(
        q(a1, Element::Symbol(stranger)),
        Err(AggregateError::UnmappedNode(stranger))
    );
    // Siblings and cousins are fine.
    assert_eq!(q(Element::Group(B_PY), a1), Ok(1));
    assert_eq!(q(Element::Group(TESTS), Element::Group(A)), Ok(1));
}

#[test]
fn the_class_matrix_always_has_nine_buckets_and_five_are_test_involved() {
    let mut m = ClassMatrix::default();
    for (s, t) in ClassMatrix::pairs() {
        m.add(s, t);
    }
    assert_eq!(m.total(), 9);
    assert_eq!(m.test_involved(), 5);
    for (s, t) in ClassMatrix::pairs() {
        assert_eq!(is_test_involved(s, t), involved(s, t), "{s:?} > {t:?}");
    }
    assert!(is_test_involved(PathClass::Unknown, PathClass::Test));
    assert!(!is_test_involved(PathClass::Unknown, PathClass::NonTest));
    assert!(!is_test_involved(PathClass::Unknown, PathClass::Unknown));

    let json = serde_json::to_value(ClassMatrix::default()).expect("serialises");
    let keys: Vec<&str> = json
        .as_object()
        .expect("a map")
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected = vec![
        "test>test",
        "test>non-test",
        "test>unknown",
        "non-test>test",
        "non-test>non-test",
        "non-test>unknown",
        "unknown>test",
        "unknown>non-test",
        "unknown>unknown",
    ];
    expected.sort_unstable();
    let mut keys = keys;
    keys.sort_unstable();
    assert_eq!(keys, expected);
    assert!(json.as_object().expect("map").values().all(|v| v == 0));
}

// ---------------------------------------------------------------------------
// Property tests over random groupings, graphs and cuts.

const KINDS: [EdgeKind; 4] = [
    EdgeKind::Call,
    EdgeKind::Import,
    EdgeKind::HttpCall,
    EdgeKind::OrmAccess,
];
const PROVENANCES: [Provenance; 3] = [
    Provenance::LspSymbolResolution,
    Provenance::RouteMatcher,
    Provenance::OrmResolution,
];
const VALUES: [f32; 4] = [1.0, 0.9, 0.7, 0.35];

fn random_spec(rng: &mut Lcg) -> Spec {
    let groups = 2 + rng.below(18);
    let mut parents = vec![None];
    for g in 1..groups {
        parents.push(Some(rng.below(g)));
    }
    let node_count = 1 + rng.below(30);
    let nodes = (0..node_count)
        .map(|i| {
            let class = PathClass::ALL[rng.below(3)];
            let file = (class != PathClass::Unknown).then(|| format!("f{}.py", rng.below(5)));
            (format!("n{i}"), rng.below(groups), class, file)
        })
        .collect();
    let edge_count = rng.below(80);
    let edges = (0..edge_count)
        .map(|_| EdgeDef {
            from: format!("n{}", rng.below(node_count)),
            to: format!("n{}", rng.below(node_count)),
            kind: KINDS[rng.below(KINDS.len())],
            confidence: VALUES[rng.below(VALUES.len())],
            provenance: PROVENANCES[rng.below(PROVENANCES.len())],
            file: format!("f{}.py", rng.below(4)),
            line: 1 + u32::try_from(rng.below(6)).expect("fits"),
            column: rng
                .coin()
                .then(|| 1 + u32::try_from(rng.below(3)).expect("fits")),
        })
        .collect();
    Spec {
        parents,
        nodes,
        edges,
    }
}

/// A random cut closed under ancestors: each child of an expanded group is
/// expanded with probability one half.
fn random_cut(parents: &[Option<usize>], rng: &mut Lcg) -> Vec<usize> {
    let mut on = vec![false; parents.len()];
    on[0] = true;
    for g in 1..parents.len() {
        if on[parents[g].expect("parent")] && rng.coin() {
            on[g] = true;
        }
    }
    (1..parents.len()).filter(|&g| on[g]).collect()
}

/// The naive resolution: walk up from the node's leaf to find the displayed
/// ancestor, independently of the implementation's table.
fn naive_element(spec: &Spec, expanded: &[bool], leaf: usize, node: NodeId) -> Element {
    if expanded[leaf] {
        return Element::Symbol(node);
    }
    let mut g = leaf;
    loop {
        let p = spec.parents[g].expect("the root is expanded");
        if expanded[p] {
            return Element::Group(g);
        }
        g = p;
    }
}

/// The oracle's own definition of test-involved (D1), written out rather
/// than borrowed from the implementation: either endpoint is `test`.
fn involved(source: PathClass, target: PathClass) -> bool {
    source == PathClass::Test || target == PathClass::Test
}

type NaiveKey = (EdgeKind, Element, Element);

#[derive(Default, Debug, PartialEq, Eq)]
struct NaiveCounts {
    visible: usize,
    hidden: usize,
}

fn naive(
    spec: &Spec,
    built: &Built,
    expanded: &[bool],
    filter: TestFilter,
) -> (
    HashMap<NaiveKey, NaiveCounts>,
    HashMap<(Element, EdgeKind), NaiveCounts>,
) {
    let leaf: HashMap<&str, (usize, PathClass)> = spec
        .nodes
        .iter()
        .map(|(n, l, c, _)| (n.as_str(), (*l, *c)))
        .collect();
    let mut keys: HashMap<NaiveKey, NaiveCounts> = HashMap::new();
    let mut inside: HashMap<(Element, EdgeKind), NaiveCounts> = HashMap::new();
    for e in built.graph.edges() {
        let s = &built.names[&e.source()];
        let t = &built.names[&e.target()];
        let (sl, sc) = leaf[s.as_str()];
        let (tl, tc) = leaf[t.as_str()];
        let from = naive_element(spec, expanded, sl, e.source());
        let to = naive_element(spec, expanded, tl, e.target());
        let entry = if from == to {
            inside.entry((from, e.kind())).or_default()
        } else {
            keys.entry((e.kind(), from, to)).or_default()
        };
        if filter == TestFilter::Exclude && involved(sc, tc) {
            entry.hidden += 1;
        } else {
            entry.visible += 1;
        }
    }
    (keys, inside)
}

/// Every equation of 13.1 §3.3 for one cut, and a comparison with the naive
/// resolution.
#[allow(clippy::too_many_lines)]
fn check(spec: &Spec, built: &Built, cut_list: &[usize], filter: TestFilter) -> Aggregation {
    let grouping = &built.grouping;
    let cut = Cut::new(grouping, cut_list.iter().copied()).expect("closed");
    let result = aggregate::aggregate(&built.graph, grouping, &cut, filter).expect("aggregates");
    let mut expanded = vec![false; spec.parents.len()];
    expanded[0] = true;
    for &g in cut_list {
        expanded[g] = true;
    }

    // Elements: sorted, distinct, sized as the cheap count says, and every
    // node in exactly one.
    assert!(result.elements.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(
        result.elements.len(),
        aggregate::element_count(grouping, &cut)
    );
    let shown: BTreeSet<Element> = result.elements.iter().copied().collect();
    for (name, leaf, _, _) in &spec.nodes {
        let id = built.ids[name];
        let element = naive_element(spec, &expanded, *leaf, id);
        assert!(
            shown.contains(&element),
            "{name} resolves to a displayed element"
        );
        let mut holders = 0;
        for el in &result.elements {
            let holds = match *el {
                Element::Symbol(n) => n == id,
                Element::Group(g) => grouping.within(*leaf, g) && !expanded[*leaf],
            };
            holders += usize::from(holds);
        }
        assert_eq!(holders, 1, "{name} is shown by exactly one element");
    }

    // The naive resolution agrees on every key and every internal entry.
    let (keys, inside) = naive(spec, built, &expanded, filter);
    let mut seen: HashMap<NaiveKey, NaiveCounts> = HashMap::new();
    for a in &result.aggregates {
        seen.insert(
            (a.kind, a.from, a.to),
            NaiveCounts {
                visible: a.count,
                hidden: a.hidden,
            },
        );
    }
    for h in &result.hidden_relationships {
        let previous = seen.insert(
            (h.kind, h.from, h.to),
            NaiveCounts {
                visible: 0,
                hidden: h.hidden,
            },
        );
        assert!(
            previous.is_none(),
            "a key is drawable or hidden, never both"
        );
    }
    assert_eq!(seen, keys);
    let seen_inside: HashMap<(Element, EdgeKind), NaiveCounts> = result
        .internal
        .iter()
        .map(|i| {
            (
                (i.element, i.kind),
                NaiveCounts {
                    visible: i.count,
                    hidden: i.hidden,
                },
            )
        })
        .collect();
    assert_eq!(seen_inside, inside);

    // A1–A6 per aggregate.
    for a in &result.aggregates {
        assert!(
            a.count >= 1,
            "A1: a drawable aggregate has a visible member"
        );
        assert_ne!(a.from, a.to, "R5: never a self-loop");
        assert!(shown.contains(&a.from) && shown.contains(&a.to));
        assert_eq!(a.classes.total(), a.count, "A2");
        assert_eq!(a.hidden_classes.total(), a.hidden, "A2");
        match filter {
            TestFilter::Exclude => {
                assert_eq!(a.hidden, a.test_involved, "A3");
                assert_eq!(a.classes.test_involved(), 0, "A3");
            }
            TestFilter::Include => {
                assert_eq!(a.hidden, 0, "A3");
                assert_eq!(a.classes.test_involved(), a.test_involved, "A3");
            }
        }
        let confidence: usize = a.confidence.iter().map(|c| c.count).sum();
        assert_eq!(confidence, a.count, "A4: the histogram sums to count");
        for w in a.confidence.windows(2) {
            let order = w[0]
                .provenance
                .to_string()
                .cmp(&w[1].provenance.to_string())
                .then_with(|| w[1].value.total_cmp(&w[0].value));
            assert_eq!(order, std::cmp::Ordering::Less, "A4: sorted, no duplicates");
        }
        for c in &a.confidence {
            assert_eq!(c.deterministic, c.provenance.is_deterministic());
            assert!(VALUES.contains(&c.value), "values are read off edges");
        }
        assert!(a.distinct_sources <= a.distinct_pairs && a.distinct_targets <= a.distinct_pairs);
        assert!(a.distinct_pairs <= a.count);
        assert!(a.distinct_pairs <= a.distinct_sources * a.distinct_targets);
        assert_eq!(
            a.direct,
            matches!((a.from, a.to), (Element::Symbol(_), Element::Symbol(_))),
            "A6"
        );
        // A5: the members query returns exactly these edges.
        let members = aggregate::members(&built.graph, grouping, a.kind, a.from, a.to, filter)
            .expect("members");
        assert_eq!(members.len(), a.count, "A5");
        let all = aggregate::members(
            &built.graph,
            grouping,
            a.kind,
            a.from,
            a.to,
            TestFilter::Include,
        )
        .expect("members");
        assert_eq!(all.len(), a.count + a.hidden, "A5 with tests included");
    }
    for h in &result.hidden_relationships {
        assert_eq!(
            filter,
            TestFilter::Exclude,
            "nothing is hidden when included"
        );
        assert!(h.hidden >= 1);
        assert_eq!(h.hidden_classes.total(), h.hidden);
        assert_eq!(h.hidden_classes.test_involved(), h.hidden);
        let visible = aggregate::members(
            &built.graph,
            grouping,
            h.kind,
            h.from,
            h.to,
            TestFilter::Exclude,
        )
        .expect("members");
        assert!(visible.is_empty());
        let all = aggregate::members(
            &built.graph,
            grouping,
            h.kind,
            h.from,
            h.to,
            TestFilter::Include,
        )
        .expect("members");
        assert_eq!(all.len(), h.hidden);
    }
    for i in &result.internal {
        assert_eq!(i.classes.total(), i.count);
        assert_eq!(i.hidden_classes.total(), i.hidden);
    }

    // K1–K6 per kind.
    let total: usize = result.per_kind.iter().map(|k| k.total).sum();
    assert_eq!(total, built.graph.edge_count(), "K6");
    for k in &result.per_kind {
        assert_eq!(k.total, k.excluded + k.aggregated + k.internal, "K1");
        let aggregated: usize = result
            .aggregates
            .iter()
            .filter(|a| a.kind == k.kind)
            .map(|a| a.count)
            .sum();
        assert_eq!(aggregated, k.aggregated, "K2");
        let internal: usize = result
            .internal
            .iter()
            .filter(|i| i.kind == k.kind)
            .map(|i| i.count)
            .sum();
        assert_eq!(internal, k.internal, "K3");
        let hidden: usize = result
            .aggregates
            .iter()
            .filter(|a| a.kind == k.kind)
            .map(|a| a.hidden)
            .chain(
                result
                    .hidden_relationships
                    .iter()
                    .filter(|h| h.kind == k.kind)
                    .map(|h| h.hidden),
            )
            .chain(
                result
                    .internal
                    .iter()
                    .filter(|i| i.kind == k.kind)
                    .map(|i| i.hidden),
            )
            .sum();
        assert_eq!(hidden, k.excluded, "K4");
        match filter {
            TestFilter::Exclude => assert_eq!(k.excluded, k.test_involved, "K5"),
            TestFilter::Include => assert_eq!(k.excluded, 0, "K5"),
        }
    }

    // Ordering: aggregates and hidden relationships by (kind, from, to).
    let key = |kind: EdgeKind, from: Element, to: Element| {
        (cartograph_graph::diff::edge_kind_token(kind), from, to)
    };
    assert!(
        result
            .aggregates
            .windows(2)
            .all(|w| key(w[0].kind, w[0].from, w[0].to) < key(w[1].kind, w[1].from, w[1].to))
    );
    assert!(
        result
            .hidden_relationships
            .windows(2)
            .all(|w| key(w[0].kind, w[0].from, w[0].to) < key(w[1].kind, w[1].from, w[1].to))
    );
    result
}

#[test]
fn random_cuts_conserve_every_edge_and_agree_with_a_naive_resolution() {
    let mut rng = Lcg(0x5eed_0004);
    let mut cuts_checked = 0;
    for _ in 0..60 {
        let spec = random_spec(&mut rng);
        let built = spec.build();
        let mut cuts = vec![Vec::new(), (1..spec.parents.len()).collect::<Vec<_>>()];
        for _ in 0..6 {
            cuts.push(random_cut(&spec.parents, &mut rng));
        }
        let mut involved: Option<Vec<(EdgeKind, usize)>> = None;
        for cut in &cuts {
            for filter in [TestFilter::Exclude, TestFilter::Include] {
                let result = check(&spec, &built, cut, filter);
                // The test-involved totals depend on neither cut nor filter.
                let now: Vec<(EdgeKind, usize)> = result
                    .per_kind
                    .iter()
                    .map(|k| (k.kind, k.test_involved))
                    .collect();
                assert_eq!(*involved.get_or_insert_with(|| now.clone()), now);
                cuts_checked += 1;
            }
        }
        // `Cut::all` is the same as listing every group.
        let all = aggregate::aggregate(
            &built.graph,
            &built.grouping,
            &Cut::all(&built.grouping),
            TestFilter::Exclude,
        )
        .expect("ok");
        let listed = check(
            &spec,
            &built,
            &(1..spec.parents.len()).collect::<Vec<_>>(),
            TestFilter::Exclude,
        );
        assert_eq!(all, listed);
    }
    assert_eq!(cuts_checked, 60 * 8 * 2);
}

#[test]
fn members_pages_partition_the_key_in_a_strict_total_order() {
    let mut rng = Lcg(0x0b5e_55ed);
    for _ in 0..40 {
        let spec = random_spec(&mut rng);
        let built = spec.build();
        let cut = random_cut(&spec.parents, &mut rng);
        let result = check(&spec, &built, &cut, TestFilter::Include);
        let mut every_edge: BTreeSet<cartograph_core::EdgeId> = BTreeSet::new();
        for a in &result.aggregates {
            let members = aggregate::members(
                &built.graph,
                &built.grouping,
                a.kind,
                a.from,
                a.to,
                TestFilter::Include,
            )
            .expect("members");
            let keys: Vec<_> = members
                .iter()
                .map(|m| {
                    let l = m.edge.location();
                    let target_file = built
                        .graph
                        .node(m.edge.target())
                        .and_then(|n| n.location())
                        .map(|l| l.file().to_owned());
                    (
                        l.file().to_owned(),
                        l.line(),
                        l.column().unwrap_or(0),
                        target_file,
                        m.edge.target(),
                        m.edge.id(),
                    )
                })
                .collect();
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "strictly increasing");
            for m in &members {
                assert!(every_edge.insert(m.edge.id()), "an edge is in one key only");
                assert_eq!(m.edge.kind(), a.kind);
            }
        }
        let internal: usize = result.internal.iter().map(|i| i.count).sum();
        assert_eq!(every_edge.len() + internal, built.graph.edge_count());
    }
}

/// The aggregation, with node ids replaced by names, so two graphs built in
/// different orders can be compared.
fn by_name(built: &Built, result: &Aggregation) -> Vec<String> {
    let name = |e: Element| match e {
        Element::Group(g) => format!("g{g}"),
        Element::Symbol(n) => format!("s:{}", built.names[&n]),
    };
    let mut out: Vec<String> = result
        .aggregates
        .iter()
        .map(|a| {
            format!(
                "{:?} {}→{} count={} hidden={} involved={} classes={:?} hidden_classes={:?} \
                 distinct=({},{},{}) confidence={:?} direct={}",
                a.kind,
                name(a.from),
                name(a.to),
                a.count,
                a.hidden,
                a.test_involved,
                a.classes,
                a.hidden_classes,
                a.distinct_sources,
                a.distinct_targets,
                a.distinct_pairs,
                a.confidence,
                a.direct
            )
        })
        .chain(result.hidden_relationships.iter().map(|h| {
            format!(
                "hidden {:?} {}→{} {} {:?}",
                h.kind,
                name(h.from),
                name(h.to),
                h.hidden,
                h.hidden_classes
            )
        }))
        .chain(result.internal.iter().map(|i| {
            format!(
                "internal {} {:?} {} {}",
                name(i.element),
                i.kind,
                i.count,
                i.hidden
            )
        }))
        .chain(result.per_kind.iter().map(|k| format!("{k:?}")))
        .collect();
    out.sort();
    out
}

#[test]
fn shuffled_insertion_changes_nothing_but_the_arbitrary_ids() {
    let mut rng = Lcg(0x5417_f1ed);
    for _ in 0..30 {
        let spec = random_spec(&mut rng);
        let reference = spec.build();
        let cut = random_cut(&spec.parents, &mut rng);
        let filter = if rng.coin() {
            TestFilter::Exclude
        } else {
            TestFilter::Include
        };
        let cut_of = |b: &Built| Cut::new(&b.grouping, cut.iter().copied()).expect("cut");
        let expected = aggregate::aggregate(
            &reference.graph,
            &reference.grouping,
            &cut_of(&reference),
            filter,
        )
        .expect("ok");

        // The same input twice: equal, whatever each run's hash order.
        let again = aggregate::aggregate(
            &reference.graph,
            &reference.grouping,
            &cut_of(&reference),
            filter,
        )
        .expect("ok");
        assert_eq!(again, expected);

        // Edges inserted in another order: node ids are unchanged, so the
        // result is identical, order included.
        let nodes: Vec<usize> = (0..spec.nodes.len()).collect();
        let mut edges: Vec<usize> = (0..spec.edges.len()).collect();
        rng.shuffle(&mut edges);
        let reordered = spec.build_in(&nodes, &edges);
        let result = aggregate::aggregate(
            &reordered.graph,
            &reordered.grouping,
            &cut_of(&reordered),
            filter,
        )
        .expect("ok");
        assert_eq!(result, expected, "edge insertion order is invisible");

        // Members, by everything but the arbitrary edge id.
        for a in &expected.aggregates {
            let read = |b: &Built| -> Vec<(String, u32, Option<u32>, NodeId)> {
                aggregate::members(&b.graph, &b.grouping, a.kind, a.from, a.to, filter)
                    .expect("members")
                    .iter()
                    .map(|m| {
                        let l = m.edge.location();
                        (l.file().to_owned(), l.line(), l.column(), m.edge.target())
                    })
                    .collect()
            };
            assert_eq!(read(&reordered), read(&reference));
        }

        // Nodes inserted in another order too: ids change, names do not.
        let mut nodes = nodes;
        rng.shuffle(&mut nodes);
        let shuffled = spec.build_in(&nodes, &edges);
        let result = aggregate::aggregate(
            &shuffled.graph,
            &shuffled.grouping,
            &cut_of(&shuffled),
            filter,
        )
        .expect("ok");
        assert_eq!(by_name(&shuffled, &result), by_name(&reference, &expected));
        // Groups carry no node id, so group-only keys keep their order.
        let group_keys = |r: &Aggregation| -> Vec<(EdgeKind, Element, Element)> {
            r.aggregates
                .iter()
                .filter(|a| matches!((a.from, a.to), (Element::Group(_), Element::Group(_))))
                .map(|a| (a.kind, a.from, a.to))
                .collect()
        };
        assert_eq!(group_keys(&result), group_keys(&expected));
    }
}
