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
    TooManyEntries, WithinError, aggregate_within, is_test_involved,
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

// ---------------------------------------------------------------------------
// R-6: the bounded aggregation API (`aggregate_within`, ADR-0025 proposed).
//
// `aggregate()` and `aggregate_within()` share one loop, so comparing them
// with each other cannot catch a change to that loop. Test 51 therefore pins
// `aggregate()` itself to fingerprints captured from the untouched R-4
// implementation (commit c386d93), and the differential tests also run the
// naive oracle above.

/// 64-bit FNV-1a, so the golden table needs no dependency.
fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// A denser random repository than [`random_spec`]: more nodes and edges per
/// group, so cuts carry many entries of every sort.
fn dense_spec(rng: &mut Lcg) -> Spec {
    let groups = 4 + rng.below(10);
    let mut parents = vec![None];
    for g in 1..groups {
        parents.push(Some(rng.below(g)));
    }
    let node_count = 20 + rng.below(40);
    let nodes = (0..node_count)
        .map(|i| {
            let class = PathClass::ALL[rng.below(3)];
            let file = (class != PathClass::Unknown).then(|| format!("d{}.py", rng.below(7)));
            (format!("n{i}"), rng.below(groups), class, file)
        })
        .collect();
    let edges = (0..300 + rng.below(500))
        .map(|_| EdgeDef {
            from: format!("n{}", rng.below(node_count)),
            to: format!("n{}", rng.below(node_count)),
            kind: KINDS[rng.below(KINDS.len())],
            confidence: VALUES[rng.below(VALUES.len())],
            provenance: PROVENANCES[rng.below(PROVENANCES.len())],
            file: format!("d{}.py", rng.below(6)),
            line: 1 + u32::try_from(rng.below(40)).expect("fits"),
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

/// Every group with a parent: the expand-all cut, closed by construction.
fn all_groups(parents: &[Option<usize>]) -> Vec<usize> {
    (1..parents.len()).collect()
}

/// The golden cases: a label and, per case, the fingerprint of `aggregate()`'s
/// `Debug` output over three cuts and both filters.
fn golden_digests() -> Vec<(String, u64)> {
    use std::fmt::Write as _;
    let mut out = Vec::new();
    let mut digest = |label: String, spec: &Spec, cuts: &[Vec<usize>]| {
        let built = spec.build();
        let mut text = String::new();
        for cut_list in cuts {
            let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
            for filter in [TestFilter::Include, TestFilter::Exclude] {
                let result = aggregate::aggregate(&built.graph, &built.grouping, &cut, filter);
                writeln!(text, "{cut_list:?} {filter:?} {result:?}").expect("a String accepts");
            }
        }
        out.push((label, fnv1a(&text)));
    };
    let fixture = fixture();
    digest(
        "fixture".to_owned(),
        &fixture,
        &[
            vec![],
            vec![A],
            vec![A, A_PY],
            vec![WEB, X_TS, X_TEST],
            vec![A, A_PY, B_PY, WEB, X_TS, X_TEST, TESTS, T_PY],
            all_groups(&fixture.parents),
        ],
    );
    for seed in 0..48_u64 {
        let mut rng = Lcg(0x6011_d000 + seed);
        let spec = random_spec(&mut rng);
        let cuts = [
            vec![],
            random_cut(&spec.parents, &mut rng),
            all_groups(&spec.parents),
        ];
        digest(format!("random {seed}"), &spec, &cuts);
    }
    for seed in 0..12_u64 {
        let mut rng = Lcg(0xde75_e000 + seed);
        let spec = dense_spec(&mut rng);
        let cuts = [
            vec![],
            random_cut(&spec.parents, &mut rng),
            all_groups(&spec.parents),
        ];
        digest(format!("dense {seed}"), &spec, &cuts);
    }
    // The refusal: a graph node the grouping does not hold.
    let built = fixture.build();
    let partial = Grouping::new(
        vec![None, Some(0)],
        [(built.ids["a1"], 1, PathClass::NonTest)],
    )
    .expect("grouping");
    let cut = Cut::new(&partial, []).expect("cut");
    let refused = aggregate::aggregate(&built.graph, &partial, &cut, TestFilter::Include);
    out.push(("unmapped".to_owned(), fnv1a(&format!("{refused:?}"))));
    out
}

/// `aggregate()`'s fingerprints, captured from commit c386d93 (before R-6)
/// with Rust 1.97.1, the pinned toolchain. Each covers three cuts under both
/// filters. **Never regenerate these to make a change pass:** a mismatch means
/// `aggregate()`'s output changed.
const GOLDEN: &[(&str, u64)] = &[
    ("fixture", 0xa63f_bcb9_e67c_3ec0),
    ("random 0", 0x4c9f_8702_d3ac_5357),
    ("random 1", 0x4683_9c36_066c_f37c),
    ("random 2", 0x664c_c682_3b96_59cf),
    ("random 3", 0x1a2c_1a2a_12a7_24ac),
    ("random 4", 0x65f5_702c_bd8b_50e8),
    ("random 5", 0xa6d9_c4be_57a1_d89b),
    ("random 6", 0xf8a0_d1e3_6292_873f),
    ("random 7", 0x48f3_8426_f308_4e8c),
    ("random 8", 0x74e1_8cc1_bac6_f689),
    ("random 9", 0xe14c_40ed_49b2_7d9f),
    ("random 10", 0xdf33_5538_a795_cc5c),
    ("random 11", 0x4101_cb90_36dc_62e7),
    ("random 12", 0xb1e0_3cb6_3e9d_b3b4),
    ("random 13", 0x9689_c3cb_d689_fa13),
    ("random 14", 0x8ba5_3708_6079_5dd6),
    ("random 15", 0x8cc0_00fc_9d93_d087),
    ("random 16", 0x1460_7b07_dfd7_e96e),
    ("random 17", 0x081c_7fa6_476f_834b),
    ("random 18", 0x590a_60eb_8554_2784),
    ("random 19", 0x1d1d_d7e1_08ad_5b71),
    ("random 20", 0x6760_f8cc_97a6_f108),
    ("random 21", 0x1b61_73d3_50bf_66e4),
    ("random 22", 0x072a_4c5c_5678_e0d5),
    ("random 23", 0x0f82_a41b_2f69_d3ff),
    ("random 24", 0xec2c_b431_6816_cbf4),
    ("random 25", 0x291f_2f9f_0fde_88bd),
    ("random 26", 0x40a8_53a5_d3d6_ac67),
    ("random 27", 0xbc7c_d225_55e1_ffce),
    ("random 28", 0x5608_6ec6_a60a_1ca1),
    ("random 29", 0x9ea6_9b63_6ddb_4453),
    ("random 30", 0x1316_5533_5d1e_9e07),
    ("random 31", 0x581f_6250_3be8_cb9c),
    ("random 32", 0xe7c1_8753_ce44_f5a6),
    ("random 33", 0xf764_fb64_2059_ad51),
    ("random 34", 0x5f7a_5bdf_a156_98d5),
    ("random 35", 0xc711_8048_e439_2886),
    ("random 36", 0x20f1_d1e9_8da3_a3ac),
    ("random 37", 0xafe0_275d_db5e_73ac),
    ("random 38", 0x370d_b8a4_e314_fb14),
    ("random 39", 0x20c0_634d_ff3d_7fbe),
    ("random 40", 0x1fe3_8a28_5962_65d5),
    ("random 41", 0xe847_4088_17c4_1930),
    ("random 42", 0x95f9_7ef5_b545_d466),
    ("random 43", 0x8ccf_142a_e5f7_05a0),
    ("random 44", 0x6b45_ffdb_c896_9c82),
    ("random 45", 0x69d1_d982_3d51_afd8),
    ("random 46", 0xa0c8_b9cf_63f3_7bd1),
    ("random 47", 0x5555_e3ae_f60b_f64c),
    ("dense 0", 0x7e76_cf39_666e_dac3),
    ("dense 1", 0x9e82_b573_8eb8_bb39),
    ("dense 2", 0x78ed_559a_2607_2254),
    ("dense 3", 0xfed1_1515_5a42_ec91),
    ("dense 4", 0x8383_f4c0_586f_2662),
    ("dense 5", 0x947f_9ea8_c457_cda0),
    ("dense 6", 0x7988_68a3_3d5f_89bf),
    ("dense 7", 0xf1f1_1de5_f022_ba87),
    ("dense 8", 0xb3bb_bc85_2276_c2f4),
    ("dense 9", 0xc618_7719_e579_fd0a),
    ("dense 10", 0x11c2_b817_51d3_2884),
    ("dense 11", 0x31f3_b2aa_f86f_feaa),
    ("unmapped", 0x7962_5c31_863d_4374),
];

/// Test 51: R-4's tests above are unmodified, and `aggregate()` still
/// produces exactly the output it produced at c386d93.
#[test]
fn aggregate_is_unchanged_by_the_shared_loop() {
    let digests = golden_digests();
    assert_eq!(digests.len(), GOLDEN.len(), "the golden case list changed");
    for ((label, hash), (golden_label, golden_hash)) in digests.iter().zip(GOLDEN) {
        assert_eq!(label, golden_label, "the golden case order changed");
        assert_eq!(
            *hash, *golden_hash,
            "aggregate() output for {label} differs from c386d93"
        );
    }
}

fn entries(result: &Aggregation) -> usize {
    result.aggregates.len() + result.hidden_relationships.len() + result.internal.len()
}

fn too_many(limit: usize) -> WithinError {
    WithinError::TooManyEntries(TooManyEntries {
        at_least: limit + 1,
        limit,
    })
}

/// Random repositories with seeds, for tests 33–37 and 52.
fn random_cases(seed: u64, count: u64) -> impl Iterator<Item = (u64, Spec, Vec<Vec<usize>>)> {
    (0..count).map(move |i| {
        let mut rng = Lcg(seed + i);
        let spec = if i % 4 == 3 {
            dense_spec(&mut rng)
        } else {
            random_spec(&mut rng)
        };
        let cuts = vec![
            vec![],
            random_cut(&spec.parents, &mut rng),
            random_cut(&spec.parents, &mut rng),
            all_groups(&spec.parents),
        ];
        (seed + i, spec, cuts)
    })
}

/// Test 33: an accepted result is exactly `aggregate()`'s, under both filters.
#[test]
fn aggregate_within_equals_aggregate_when_accepted() {
    for (seed, spec, cuts) in random_cases(0x3300_0000, 60) {
        let built = spec.build();
        for cut_list in &cuts {
            let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
            for filter in [TestFilter::Include, TestFilter::Exclude] {
                let full = aggregate::aggregate(&built.graph, &built.grouping, &cut, filter)
                    .expect("aggregates");
                let total = entries(&full);
                for limit in [total, total + 1, usize::MAX] {
                    let within =
                        aggregate_within(&built.graph, &built.grouping, &cut, filter, limit);
                    assert_eq!(
                        within.as_ref(),
                        Ok(&full),
                        "seed {seed}, cut {cut_list:?}, {filter:?}, limit {limit}"
                    );
                }
            }
        }
    }
}

/// Test 34: the boundary is exact, and a refusal reports `limit + 1`.
#[test]
fn aggregate_within_refuses_exactly_above_the_limit() {
    for (seed, spec, cuts) in random_cases(0x3400_0000, 40) {
        let built = spec.build();
        for cut_list in &cuts {
            let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
            for filter in [TestFilter::Include, TestFilter::Exclude] {
                let total = entries(
                    &aggregate::aggregate(&built.graph, &built.grouping, &cut, filter)
                        .expect("aggregates"),
                );
                let mut limits: Vec<usize> = if total <= 120 {
                    (0..=total + 1).collect()
                } else {
                    vec![
                        0,
                        1,
                        total / 3,
                        total / 2,
                        total - 2,
                        total - 1,
                        total,
                        total + 1,
                    ]
                };
                limits.push(usize::MAX);
                for limit in limits {
                    let within =
                        aggregate_within(&built.graph, &built.grouping, &cut, filter, limit);
                    if limit >= total {
                        assert!(
                            within.is_ok(),
                            "seed {seed}: {total} entries within {limit}"
                        );
                    } else {
                        assert_eq!(within, Err(too_many(limit)), "seed {seed}, {total} entries");
                    }
                }
            }
        }
    }
}

/// The cut's entry count, and the accept/refuse decision at every limit
/// near it and at a few far from it. Test 34 sweeps every limit; this
/// samples, so the order and filter tests stay fast on the dense specs.
fn decisions(built: &Built, cut_list: &[usize], filter: TestFilter) -> (usize, Vec<bool>) {
    let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
    let total = entries(
        &aggregate::aggregate(&built.graph, &built.grouping, &cut, filter).expect("aggregates"),
    );
    let limits = [
        0,
        1,
        total / 2,
        total.saturating_sub(1),
        total,
        total + 1,
        usize::MAX,
    ];
    let decided = limits
        .iter()
        .map(|&limit| aggregate_within(&built.graph, &built.grouping, &cut, filter, limit).is_ok())
        .collect();
    (total, decided)
}

/// Test 35: insertion order changes no decision.
#[test]
fn aggregate_within_decision_ignores_edge_order() {
    for (seed, spec, cuts) in random_cases(0x3500_0000, 30) {
        let built = spec.build();
        let mut rng = Lcg(seed ^ 0x5eed);
        let mut nodes: Vec<usize> = (0..spec.nodes.len()).collect();
        let mut edges: Vec<usize> = (0..spec.edges.len()).collect();
        rng.shuffle(&mut nodes);
        rng.shuffle(&mut edges);
        let shuffled = spec.build_in(&nodes, &edges);
        for cut_list in &cuts {
            for filter in [TestFilter::Include, TestFilter::Exclude] {
                assert_eq!(
                    decisions(&built, cut_list, filter),
                    decisions(&shuffled, cut_list, filter),
                    "seed {seed}, cut {cut_list:?}, {filter:?}"
                );
            }
        }
    }
}

/// Test 36: a defect is reported exactly as `aggregate()` reports it, even
/// when it lies after the point where counting stops.
#[test]
fn aggregate_within_reports_defects_like_aggregate() {
    // Ten distinct keys first (n0 → n1 … n0 → n10), then one edge from a
    // node the grouping does not hold, last in edge order.
    let class = PathClass::NonTest;
    let mut spec = Spec {
        parents: vec![None],
        nodes: (0..=11)
            .map(|i| (format!("n{i}"), 0, class, Some(format!("f{i}.py"))))
            .collect(),
        edges: (1..=10)
            .map(|i| {
                edge(
                    "n0",
                    &format!("n{i}"),
                    EdgeKind::Call,
                    0.9,
                    Provenance::LspSymbolResolution,
                    "f0.py",
                    1,
                )
            })
            .collect(),
    };
    spec.edges.push(edge(
        "n11",
        "n0",
        EdgeKind::Call,
        0.9,
        Provenance::LspSymbolResolution,
        "f11.py",
        1,
    ));
    let built = spec.build();
    // The grouping holds every node but n11.
    let held = Grouping::new(
        vec![None],
        (0..=10).map(|i| (built.ids[&format!("n{i}")], 0, class)),
    )
    .expect("grouping");
    // Expand the root: every node is its own symbol, so each edge is a key.
    let cut = Cut::new(&held, []).expect("cut");
    let expected = aggregate::aggregate(&built.graph, &held, &cut, TestFilter::Include)
        .expect_err("n11 is unmapped");
    assert_eq!(expected, AggregateError::UnmappedNode(built.ids["n11"]));
    for limit in [0, 1, 5, 9, 10, 11, usize::MAX] {
        for filter in [TestFilter::Include, TestFilter::Exclude] {
            assert_eq!(
                aggregate_within(&built.graph, &held, &cut, filter, limit),
                Err(WithinError::Aggregate(expected.clone())),
                "limit {limit}, {filter:?}"
            );
        }
    }

    // The same defect first in edge order is reported the same way.
    let mut first = spec.clone();
    first.edges.rotate_right(1);
    let built = first.build();
    let held = Grouping::new(
        vec![None],
        (0..=10).map(|i| (built.ids[&format!("n{i}")], 0, class)),
    )
    .expect("grouping");
    let cut = Cut::new(&held, []).expect("cut");
    let expected = aggregate::aggregate(&built.graph, &held, &cut, TestFilter::Include)
        .expect_err("n11 is unmapped");
    for limit in [0, 3, usize::MAX] {
        assert_eq!(
            aggregate_within(&built.graph, &held, &cut, TestFilter::Include, limit),
            Err(WithinError::Aggregate(expected.clone()))
        );
    }

    // Groupings and cuts are refused by their constructors, before either
    // function runs, exactly as before R-6.
    let fixture = fixture().build();
    assert_eq!(
        Cut::new(&fixture.grouping, [A_PY, 99]),
        Err(AggregateError::UnknownGroup(99))
    );
    assert_eq!(
        Cut::new(&fixture.grouping, [T_PY, A_PY]),
        Err(AggregateError::NotClosed(A_PY))
    );
    assert!(matches!(
        Grouping::new(vec![None, None], []),
        Err(AggregateError::MalformedGrouping(_))
    ));
    let n = NodeId::from_raw(0);
    assert_eq!(
        Grouping::new(vec![None], [(n, 0, class), (n, 0, class)]).err(),
        Some(AggregateError::DuplicateNode(n))
    );
}

/// Test 37: the filter changes visibility, never the entry count.
#[test]
fn aggregate_within_ignores_the_test_filter() {
    for (seed, spec, cuts) in random_cases(0x3700_0000, 40) {
        let built = spec.build();
        for cut_list in &cuts {
            let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
            let count = |filter| {
                entries(
                    &aggregate::aggregate(&built.graph, &built.grouping, &cut, filter)
                        .expect("aggregates"),
                )
            };
            assert_eq!(
                count(TestFilter::Include),
                count(TestFilter::Exclude),
                "seed {seed}"
            );
            assert_eq!(
                decisions(&built, cut_list, TestFilter::Include),
                decisions(&built, cut_list, TestFilter::Exclude),
                "seed {seed}, cut {cut_list:?}"
            );
        }
    }
}

/// Test 38: counting stops at the first entry beyond the limit, wherever it
/// falls, and updates to an existing entry are never charged, so a refusal
/// never holds more than `limit` entries. (The workspace forbids `unsafe`, so
/// no counting allocator is installed here; the peak-memory side of this
/// test was measured outside the repository.)
#[test]
fn a_refusal_never_builds_the_oversized_result() {
    let class = PathClass::NonTest;
    let lsp = Provenance::LspSymbolResolution;
    // n0 → n1 … n0 → n20 are twenty keys; then 2,000 parallel edges onto the
    // first key, which add members but no entry.
    let mut spec = Spec {
        parents: vec![None],
        nodes: (0..=20)
            .map(|i| (format!("n{i}"), 0, class, Some(format!("f{i}.py"))))
            .collect(),
        edges: (1..=20)
            .map(|i| edge("n0", &format!("n{i}"), EdgeKind::Call, 0.9, lsp, "f0.py", 1))
            .collect(),
    };
    for line in 0..2_000 {
        spec.edges.push(edge(
            "n0",
            "n1",
            EdgeKind::Call,
            0.9,
            lsp,
            "f0.py",
            2 + line,
        ));
    }
    let built = spec.build();
    let cut = Cut::new(&built.grouping, []).expect("cut");
    for limit in 0..20 {
        assert_eq!(
            aggregate_within(
                &built.graph,
                &built.grouping,
                &cut,
                TestFilter::Include,
                limit
            ),
            Err(too_many(limit))
        );
    }
    let accepted = aggregate_within(&built.graph, &built.grouping, &cut, TestFilter::Include, 20)
        .expect("20 entries fit");
    assert_eq!(entries(&accepted), 20);
    assert_eq!(
        accepted.aggregates[0].count, 2_001,
        "updates are never charged"
    );

    // The adversarial order: the twentieth key is the very last edge, after
    // every parallel edge. It is still refused at exactly 19 + 1.
    let mut late = spec.clone();
    let last_key = late.edges.remove(19);
    late.edges.push(last_key);
    let built = late.build();
    let cut = Cut::new(&built.grouping, []).expect("cut");
    assert_eq!(
        aggregate_within(&built.graph, &built.grouping, &cut, TestFilter::Include, 19),
        Err(too_many(19))
    );
}

/// Test 52: the differential test, also against the independent naive
/// oracle (`check`), so the shared loop is not only compared with itself.
#[test]
fn aggregate_within_agrees_with_aggregate_differentially() {
    let mut cases = 0;
    for (seed, spec, cuts) in random_cases(0x5200_0000, 120) {
        let built = spec.build();
        let mut rng = Lcg(seed ^ 0x52);
        for cut_list in &cuts {
            let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
            for filter in [TestFilter::Include, TestFilter::Exclude] {
                cases += 1;
                let oracle = check(&spec, &built, cut_list, filter);
                let total = entries(&oracle);
                let accepted = aggregate_within(&built.graph, &built.grouping, &cut, filter, total);
                assert_eq!(accepted.as_ref(), Ok(&oracle), "seed {seed}, {filter:?}");
                if total > 0 {
                    assert_eq!(
                        aggregate_within(&built.graph, &built.grouping, &cut, filter, total - 1),
                        Err(too_many(total - 1)),
                        "seed {seed}, {filter:?}"
                    );
                }
                let probe = rng.below(total + 2);
                let result = aggregate_within(&built.graph, &built.grouping, &cut, filter, probe);
                if probe >= total {
                    assert_eq!(result.as_ref(), Ok(&oracle));
                } else {
                    assert_eq!(result, Err(too_many(probe)));
                }
            }
        }
    }
    assert_eq!(cases, 120 * 4 * 2);
}

/// Test 53: the count is aggregates + hidden relationships + internal entries,
/// and a cut made only of hidden, or only of internal, entries is limited the
/// same way.
#[test]
fn the_count_is_aggregates_plus_hidden_plus_internal() {
    let lsp = Provenance::LspSymbolResolution;
    // Hidden only: every edge is test-involved, so under `exclude` every key
    // is a hidden relationship and nothing is drawable.
    let hidden = Spec {
        parents: vec![None, Some(0), Some(0), Some(0)],
        nodes: vec![
            (
                "t1".to_owned(),
                1,
                PathClass::Test,
                Some("t/a.py".to_owned()),
            ),
            (
                "t2".to_owned(),
                2,
                PathClass::Test,
                Some("t/b.py".to_owned()),
            ),
            (
                "t3".to_owned(),
                3,
                PathClass::Test,
                Some("t/c.py".to_owned()),
            ),
        ],
        edges: vec![
            edge("t1", "t2", EdgeKind::Call, 0.9, lsp, "t/a.py", 1),
            edge("t2", "t3", EdgeKind::Call, 0.9, lsp, "t/b.py", 1),
            edge("t3", "t1", EdgeKind::Import, 0.9, lsp, "t/c.py", 1),
        ],
    }
    .build();
    let cut = Cut::new(&hidden.grouping, []).expect("cut");
    let full = aggregate::aggregate(&hidden.graph, &hidden.grouping, &cut, TestFilter::Exclude)
        .expect("aggregates");
    assert!(full.aggregates.is_empty() && full.internal.is_empty());
    assert_eq!(full.hidden_relationships.len(), 3);
    let at = |limit| {
        aggregate_within(
            &hidden.graph,
            &hidden.grouping,
            &cut,
            TestFilter::Exclude,
            limit,
        )
    };
    assert_eq!(at(3).as_ref(), Ok(&full));
    assert_eq!(at(2), Err(too_many(2)));

    // Internal only: every edge stays inside one collapsed group.
    let internal = Spec {
        parents: vec![None, Some(0)],
        nodes: vec![
            (
                "a".to_owned(),
                1,
                PathClass::NonTest,
                Some("g/a.py".to_owned()),
            ),
            (
                "b".to_owned(),
                1,
                PathClass::Test,
                Some("g/b.py".to_owned()),
            ),
        ],
        edges: vec![
            edge("a", "b", EdgeKind::Call, 0.9, lsp, "g/a.py", 1),
            edge("b", "a", EdgeKind::Import, 0.9, lsp, "g/b.py", 1),
            edge("a", "a", EdgeKind::HttpCall, 0.9, lsp, "g/a.py", 2),
        ],
    }
    .build();
    let cut = Cut::new(&internal.grouping, []).expect("cut");
    for filter in [TestFilter::Include, TestFilter::Exclude] {
        let full = aggregate::aggregate(&internal.graph, &internal.grouping, &cut, filter)
            .expect("aggregates");
        assert!(full.aggregates.is_empty() && full.hidden_relationships.is_empty());
        assert_eq!(full.internal.len(), 3, "one entry per kind, {filter:?}");
        let at = |limit| aggregate_within(&internal.graph, &internal.grouping, &cut, filter, limit);
        assert_eq!(at(3).as_ref(), Ok(&full));
        assert_eq!(at(2), Err(too_many(2)));
    }

    // Mixed: on random cuts the boundary sits at exactly the sum of the three.
    for (seed, spec, cuts) in random_cases(0x5300_0000, 30) {
        let built = spec.build();
        for cut_list in &cuts {
            let cut = Cut::new(&built.grouping, cut_list.iter().copied()).expect("closed");
            for filter in [TestFilter::Include, TestFilter::Exclude] {
                let full = aggregate::aggregate(&built.graph, &built.grouping, &cut, filter)
                    .expect("aggregates");
                let sum =
                    full.aggregates.len() + full.hidden_relationships.len() + full.internal.len();
                assert!(aggregate_within(&built.graph, &built.grouping, &cut, filter, sum).is_ok());
                if sum > 0 {
                    assert_eq!(
                        aggregate_within(&built.graph, &built.grouping, &cut, filter, sum - 1),
                        Err(too_many(sum - 1)),
                        "seed {seed}"
                    );
                }
            }
        }
    }
}
