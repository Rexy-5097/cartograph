//! Integration tests for the architecture graph.
//!
//! These exercise the graph through its public API only. If a test here needs
//! a petgraph type to compile, the abstraction has leaked and ADR-0003 has been
//! violated — that is the point of testing from outside the crate.

use cartograph_core::{Confidence, EdgeKind, Evidence, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};
use cartograph_testkit::{cross_stack_chain, fixed_clock};

fn location(file: &str, line: u32) -> SourceLocation {
    SourceLocation::new(file, line).expect("repository-relative path")
}

fn evidence(text: &str) -> Evidence {
    Evidence::new(text).expect("non-empty evidence")
}

#[test]
fn a_new_graph_is_empty() {
    let graph = ArchitectureGraph::new();
    assert_eq!(graph.node_count(), 0);
    assert_eq!(graph.edge_count(), 0);
}

#[test]
fn nodes_are_retrievable_by_the_handle_they_were_given() {
    let mut graph = ArchitectureGraph::new();

    let handler = graph
        .add_node(
            NodeKind::Function,
            "create_order",
            Some(location("api/orders.py", 12)),
        )
        .expect("valid node");

    let node = graph.node(handler).expect("node was just added");
    assert_eq!(node.name(), "create_order");
    assert_eq!(node.kind(), NodeKind::Function);
    assert_eq!(
        node.location().map(ToString::to_string).as_deref(),
        Some("api/orders.py:12")
    );
    assert_eq!(graph.node_count(), 1);
}

#[test]
fn every_edge_carries_the_case_for_itself() {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);

    let button = graph
        .add_node(
            NodeKind::Function,
            "onSubmit",
            Some(location("web/src/CheckoutButton.tsx", 34)),
        )
        .expect("valid node");
    let handler = graph
        .add_node(
            NodeKind::Function,
            "create_order",
            Some(location("api/orders.py", 12)),
        )
        .expect("valid node");

    let id = graph
        .add_edge(EdgeSpec {
            source: button,
            target: handler,
            kind: EdgeKind::HttpCall,
            confidence: Confidence::new(0.94).expect("in the unit interval"),
            provenance: Provenance::RouteMatcher,
            evidence: evidence("POST /api/orders"),
            location: location("web/src/CheckoutButton.tsx", 34),
            commit: None,
        })
        .expect("both endpoints exist");

    let edge = graph.edge(id).expect("edge was just added");
    assert_eq!(edge.kind(), EdgeKind::HttpCall);
    assert_eq!(edge.confidence().to_string(), "0.94");
    assert_eq!(edge.provenance(), Provenance::RouteMatcher);
    assert_eq!(edge.evidence().as_str(), "POST /api/orders");
    assert_eq!(edge.location().to_string(), "web/src/CheckoutButton.tsx:34");
    assert_eq!(edge.commit(), None, "no Git integration until M07");
}

#[test]
fn an_edge_to_a_node_that_was_never_found_is_refused() {
    let mut graph = ArchitectureGraph::new();

    let known = graph
        .add_node(
            NodeKind::File,
            "app.ts",
            Some(location("web/src/app.ts", 1)),
        )
        .expect("valid node");

    // A handle this graph never issued. This is what an import that resolved
    // to nothing looks like by the time it reaches the graph.
    let never_added = cartograph_core::NodeId::from_raw(u64::MAX);

    let result = graph.add_edge(EdgeSpec {
        source: known,
        target: never_added,
        kind: EdgeKind::Import,
        confidence: Confidence::STATIC_IMPORT,
        provenance: Provenance::StaticImportResolution,
        evidence: evidence("import './elsewhere'"),
        location: location("web/src/app.ts", 1),
        commit: None,
    });

    assert!(
        matches!(result, Err(GraphError::UnknownNode { .. })),
        "an unresolved target must be refused, not invented as a placeholder"
    );
    assert_eq!(graph.edge_count(), 0);
}

#[test]
fn traversal_distinguishes_direction() {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);

    let checkout = graph
        .add_node(NodeKind::Function, "checkout", None)
        .expect("valid");
    let create_order = graph
        .add_node(NodeKind::Function, "create_order", None)
        .expect("valid");

    graph
        .add_edge(EdgeSpec {
            source: checkout,
            target: create_order,
            kind: EdgeKind::Call,
            confidence: Confidence::LSP_EXACT_SYMBOL,
            provenance: Provenance::LspSymbolResolution,
            evidence: evidence("create_order()"),
            location: location("api/orders.py", 30),
            commit: None,
        })
        .expect("both endpoints exist");

    assert_eq!(graph.edges_from(checkout).count(), 1);
    assert_eq!(graph.edges_to(checkout).count(), 0);
    assert_eq!(graph.edges_from(create_order).count(), 0);
    assert_eq!(
        graph.edges_to(create_order).count(),
        1,
        "edges_to is the primitive blast radius is built on"
    );
}

#[test]
fn traversal_from_an_unknown_node_is_empty_rather_than_a_panic() {
    let graph = ArchitectureGraph::new();
    let never_added = cartograph_core::NodeId::from_raw(999);

    assert_eq!(graph.edges_from(never_added).count(), 0);
    assert_eq!(graph.edges_to(never_added).count(), 0);
    assert!(graph.node(never_added).is_none());
}

#[test]
fn the_cross_stack_chain_survives_a_round_trip_through_the_graph() {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let chain = cross_stack_chain();

    // Add each distinct artefact once, in chain order.
    let mut handles = Vec::new();
    handles.push(
        graph
            .add_node(
                chain[0].source.kind(),
                chain[0].source.name(),
                chain[0].source.location().cloned(),
            )
            .expect("valid node"),
    );
    for hop in &chain {
        handles.push(
            graph
                .add_node(
                    hop.target.kind(),
                    hop.target.name(),
                    hop.target.location().cloned(),
                )
                .expect("valid node"),
        );
    }

    for (i, hop) in chain.iter().enumerate() {
        graph
            .add_edge(EdgeSpec {
                source: handles[i],
                target: handles[i + 1],
                kind: hop.edge.kind(),
                confidence: hop.edge.confidence(),
                provenance: hop.edge.provenance(),
                evidence: hop.edge.evidence().clone(),
                location: hop.edge.location().clone(),
                commit: hop.edge.commit().cloned(),
            })
            .expect("both endpoints exist");
    }

    assert_eq!(graph.node_count(), 5, "four hops touch five artefacts");
    assert_eq!(graph.edge_count(), 4);

    // Walk the chain the way `cartograph trace` eventually will.
    let mut current = handles[0];
    let mut walked = 0;
    while let Some(edge) = graph.edges_from(current).next() {
        walked += 1;
        current = edge.target();
    }
    assert_eq!(walked, 4, "the chain is walkable end to end");
    assert_eq!(
        graph.node(current).expect("terminal node").kind(),
        NodeKind::Table,
        "the chain ends at a database table"
    );
}

// ── Node identity (ADR-0011) ────────────────────────────────────────

#[test]
fn node_for_returns_the_same_node_for_the_same_artefact() {
    let mut graph = ArchitectureGraph::new();
    let first = graph
        .node_for(
            NodeKind::Function,
            "create_order",
            Some(location("api/orders.py", 12)),
        )
        .expect("valid node");
    let second = graph
        .node_for(
            NodeKind::Function,
            "create_order",
            Some(location("api/orders.py", 30)),
        )
        .expect("valid node");

    assert_eq!(
        first, second,
        "one artefact observed at two lines is one node; a decorator and its \
         `def` are the same handler"
    );
    assert_eq!(graph.node_count(), 1);
}

#[test]
fn node_for_keeps_same_named_artefacts_in_different_files_distinct() {
    let mut graph = ArchitectureGraph::new();
    let billing = graph
        .node_for(
            NodeKind::Class,
            "Order",
            Some(location("billing/models.py", 1)),
        )
        .unwrap();
    let shipping = graph
        .node_for(
            NodeKind::Class,
            "Order",
            Some(location("shipping/models.py", 1)),
        )
        .unwrap();

    assert_ne!(billing, shipping, "different modules, different artefacts");
    assert_eq!(graph.node_count(), 2);
}

#[test]
fn node_for_distinguishes_kinds() {
    let mut graph = ArchitectureGraph::new();
    let class = graph.node_for(NodeKind::Class, "Order", None).unwrap();
    let table = graph.node_for(NodeKind::Table, "Order", None).unwrap();
    assert_ne!(
        class, table,
        "a model and a table are not the same artefact"
    );
}

#[test]
fn add_node_still_creates_unconditionally() {
    // Callers that genuinely want a fresh node keep the old behaviour.
    let mut graph = ArchitectureGraph::new();
    let a = graph.add_node(NodeKind::File, "app.ts", None).unwrap();
    let b = graph.add_node(NodeKind::File, "app.ts", None).unwrap();
    assert_ne!(a, b);
    assert_eq!(graph.node_count(), 2);
}

#[test]
fn two_analyses_populating_one_graph_produce_a_connected_chain() {
    // The M06 defect, reduced: two builders describing one handler.
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let client = graph.node_for(NodeKind::File, "web/app.tsx", None).unwrap();
    let handler_from_router = graph
        .node_for(
            NodeKind::Function,
            "create_order",
            Some(location("api/orders.py", 8)),
        )
        .unwrap();
    let handler_from_orm = graph
        .node_for(
            NodeKind::Function,
            "create_order",
            Some(location("api/orders.py", 12)),
        )
        .unwrap();
    let model = graph.node_for(NodeKind::Class, "Order", None).unwrap();

    graph
        .add_edge(EdgeSpec {
            source: client,
            target: handler_from_router,
            kind: EdgeKind::HttpCall,
            confidence: Confidence::ROUTE_METHOD_EXACT,
            provenance: Provenance::RouteMatcher,
            evidence: evidence("POST /api/orders"),
            location: location("web/app.tsx", 3),
            commit: None,
        })
        .unwrap();
    graph
        .add_edge(EdgeSpec {
            source: handler_from_orm,
            target: model,
            kind: EdgeKind::OrmAccess,
            confidence: Confidence::CONSTANT_PROPAGATION,
            provenance: Provenance::OrmResolution,
            evidence: evidence("Order(...)"),
            location: location("api/orders.py", 12),
            commit: None,
        })
        .unwrap();

    // Walk it: the chain must not break at the handler.
    let mut current = client;
    let mut hops = 0;
    while let Some(edge) = graph.edges_from(current).next() {
        hops += 1;
        current = edge.target();
    }
    assert_eq!(hops, 2, "the chain is connected across both analyses");
    assert_eq!(graph.node(current).unwrap().name(), "Order");
}

/// An edge between `source` and `target`, distinguishable by `line`.
fn call(source: cartograph_core::NodeId, target: cartograph_core::NodeId, line: u32) -> EdgeSpec {
    EdgeSpec {
        source,
        target,
        kind: EdgeKind::Call,
        confidence: Confidence::LSP_EXACT_SYMBOL,
        provenance: Provenance::LspSymbolResolution,
        evidence: evidence("caller()"),
        location: location("web/src/app.ts", line),
        commit: None,
    }
}

#[test]
fn every_edge_is_found_by_its_own_id() {
    // Lookup must answer exactly what a scan of every edge answers, for every
    // id, including parallel edges that share both endpoints.
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let nodes: Vec<_> = (0..50)
        .map(|i| {
            graph
                .add_node(NodeKind::Function, format!("f{i}"), None)
                .expect("valid node")
        })
        .collect();
    let mut ids = Vec::new();
    for line in 1..=600_u32 {
        let source = nodes[line as usize % nodes.len()];
        let target = nodes[(line as usize * 7) % nodes.len()];
        ids.push(graph.add_edge(call(source, target, line)).expect("valid"));
    }
    assert_eq!(graph.edge_count(), 600);

    for id in ids {
        let found = graph.edge(id).expect("an issued id resolves");
        let scanned = graph
            .edges()
            .find(|edge| edge.id() == id)
            .expect("the scan finds it too");
        assert_eq!(found.id(), id);
        assert_eq!(found.source(), scanned.source());
        assert_eq!(found.target(), scanned.target());
        assert_eq!(found.location(), scanned.location());
    }
}

#[test]
fn an_id_this_graph_never_issued_finds_nothing() {
    let mut graph = ArchitectureGraph::new();
    assert!(graph.edge(cartograph_core::EdgeId::from_raw(0)).is_none());

    let a = graph.add_node(NodeKind::Function, "a", None).unwrap();
    let b = graph.add_node(NodeKind::Function, "b", None).unwrap();
    let first = graph.add_edge(call(a, b, 1)).unwrap();

    assert!(graph.edge(first).is_some());
    assert!(graph.edge(cartograph_core::EdgeId::from_raw(1)).is_none());
    assert!(
        graph
            .edge(cartograph_core::EdgeId::from_raw(u64::MAX))
            .is_none()
    );
}

#[test]
fn a_refused_edge_leaves_nothing_to_find() {
    let mut graph = ArchitectureGraph::new();
    let a = graph.add_node(NodeKind::Function, "a", None).unwrap();
    let never_added = cartograph_core::NodeId::from_raw(u64::MAX);

    assert!(graph.add_edge(call(a, never_added, 1)).is_err());
    assert_eq!(graph.edge_count(), 0);
    assert!(
        graph.edge(cartograph_core::EdgeId::from_raw(0)).is_none(),
        "a refusal must not leave an id behind"
    );

    // The next accepted edge takes the first id and is found by it.
    let b = graph.add_node(NodeKind::Function, "b", None).unwrap();
    let id = graph.add_edge(call(a, b, 2)).unwrap();
    assert_eq!(id, cartograph_core::EdgeId::from_raw(0));
    assert_eq!(graph.edge(id).map(|e| e.location().line()), Some(2));
}

// ── remove_edges (#164, `--exclude-tests`) ─────────────────────────────

fn call_edge(
    graph: &mut ArchitectureGraph,
    source: cartograph_core::NodeId,
    target: cartograph_core::NodeId,
    file: &str,
) -> cartograph_core::EdgeId {
    graph
        .add_edge(EdgeSpec {
            source,
            target,
            kind: EdgeKind::Call,
            confidence: Confidence::new(0.8).expect("in the unit interval"),
            provenance: Provenance::StaticImportResolution,
            evidence: evidence("a calls b"),
            location: location(file, 1),
            commit: None,
        })
        .expect("both endpoints exist")
}

/// A test calls a helper that production code also calls. Removing the
/// test's edge removes the test, which now takes part in nothing, and keeps
/// the helper, which still does.
#[test]
fn removing_edges_removes_only_the_nodes_it_left_with_none() {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let test = graph
        .node_for(
            NodeKind::Function,
            "test_a",
            Some(location("tests/t.py", 1)),
        )
        .expect("valid");
    let app = graph
        .node_for(NodeKind::Function, "view", Some(location("app/v.py", 1)))
        .expect("valid");
    let helper = graph
        .node_for(NodeKind::Function, "helper", Some(location("app/h.py", 1)))
        .expect("valid");
    // Never had an edge: not the removal's to decide.
    let lonely = graph
        .node_for(NodeKind::Function, "lonely", Some(location("app/l.py", 1)))
        .expect("valid");
    let from_test = call_edge(&mut graph, test, helper, "tests/t.py");
    let from_app = call_edge(&mut graph, app, helper, "app/v.py");

    let removed = graph.remove_edges(&[from_test]);

    assert_eq!(removed, 1);
    assert!(graph.node(test).is_none());
    assert!(graph.node(helper).is_some());
    assert!(graph.node(app).is_some());
    assert!(graph.node(lonely).is_some());
    assert!(graph.edge(from_test).is_none());
    assert_eq!(graph.edge_count(), 1);
    assert_eq!(graph.node_count(), 3);
    // What remains keeps its ids.
    let kept = graph.edge(from_app).expect("kept");
    assert_eq!((kept.source(), kept.target()), (app, helper));
    assert_eq!(graph.edges_to(helper).count(), 1);
    assert_eq!(graph.edges_from(test).count(), 0);
}

/// A removed node's identity goes with it, so a later `node_for` creates a
/// fresh node rather than returning a handle to nothing.
#[test]
fn a_removed_node_is_not_returned_by_identity_again() {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let test = graph
        .node_for(
            NodeKind::Function,
            "test_a",
            Some(location("tests/t.py", 1)),
        )
        .expect("valid");
    let helper = graph
        .node_for(NodeKind::Function, "helper", Some(location("app/h.py", 1)))
        .expect("valid");
    let edge = call_edge(&mut graph, test, helper, "tests/t.py");

    assert_eq!(graph.remove_edges(&[edge, edge]), 2);
    assert_eq!(graph.node_count(), 0);

    let again = graph
        .node_for(
            NodeKind::Function,
            "test_a",
            Some(location("tests/t.py", 1)),
        )
        .expect("valid");
    assert_ne!(again, test, "ids are never reused");
    assert!(graph.node(again).is_some());
}

#[test]
fn removing_an_unknown_edge_changes_nothing() {
    let mut graph = ArchitectureGraph::with_clock(fixed_clock);
    let a = graph
        .node_for(NodeKind::Function, "a", Some(location("app/a.py", 1)))
        .expect("valid");
    let b = graph
        .node_for(NodeKind::Function, "b", Some(location("app/b.py", 1)))
        .expect("valid");
    call_edge(&mut graph, a, b, "app/a.py");
    let (nodes, edges) = (graph.node_count(), graph.edge_count());
    assert_eq!(
        graph.remove_edges(&[cartograph_core::EdgeId::from_raw(u64::MAX)]),
        0
    );
    assert_eq!((graph.node_count(), graph.edge_count()), (nodes, edges));
}
