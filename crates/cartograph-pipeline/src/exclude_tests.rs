//! `--exclude-tests`: the analysis without what test code asserts (#164).
//!
//! # The rule is the existing one
//!
//! A path is test code when [`crate::test_path::classify`] says
//! [`TestClass::Test`]: the rule `path-test/1`, the one Rust definition the
//! Architecture Overview and the Explorer's test filter already use. No second
//! definition is written here, so the CLI and the Explorer cannot disagree
//! about which file is a test.
//!
//! The rule is a **naming convention**, read from the path alone. A test file
//! outside it — Django's `tests.py`, a `fixtures/` folder — is not test code
//! to this filter, and what it asserts is still counted. Nothing here infers
//! that a file is production code; it only recognises the names the rule
//! names.
//!
//! # What is left out, precisely
//!
//! - **Every edge whose source is in a test path**: the source node's file is
//!   classified [`TestClass::Test`]. An HTTP call made by a test, an ORM access
//!   made from a test, a call from a test into a client wrapper, a model
//!   declared in a test file and the table it maps to.
//! - **Every node left with no edge by that.** The graph holds the artefacts
//!   that take part in a relationship, so an artefact whose only relationships
//!   came from tests is not in it, exactly as a symbol the resolver connected
//!   to nothing never is. See [`ArchitectureGraph::remove_edges`].
//! - **The match decision for every client call observed in a test path**, so
//!   `match` does not list an accepted match whose edge is gone, and the
//!   counts of those decisions with it.
//! - **Every ORM access observed in a test path**, from the ORM layer's list.
//!
//! Only the **source** decides. An edge *into* a test path from production
//! code is kept: a route declared in a test file (rare) still receives the
//! production calls that match it when no route of the application does, and
//! only the edges leaving that file go.
//! A node with no file, such as a table, is [`TestClass::Unknown`] and never
//! test code, so an edge from one is kept.
//!
//! Declarations are not edges and are not filtered: files, symbols, routes,
//! routers and ORM models are counted as read.

use std::collections::HashSet;
use std::hash::BuildHasher;

use cartograph_core::{EdgeId, EdgeKind};
use cartograph_graph::ArchitectureGraph;
use serde::Serialize;

use crate::test_path::{self, TEST_PATH_RULE, TestClass};

/// What `--exclude-tests` left out of one analysis.
///
/// Carried on [`crate::pipeline::Analysis::test_exclusion`], and present only
/// when the filter ran: an analysis that excluded nothing because nothing
/// matched reports zeros, which is a different answer from "not asked".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestExclusion {
    /// The rule that decided, [`TEST_PATH_RULE`], so a count can always be
    /// traced to the rule that produced it.
    pub rule: &'static str,
    /// Edges left out, of every kind.
    pub edges: usize,
    /// Of those, `HttpCall` edges.
    pub http_call_edges: usize,
    /// Of those, `Call` edges into a function that issues a request.
    pub client_call_edges: usize,
    /// Of those, `OrmAccess` and `Queries` edges.
    pub orm_edges: usize,
    /// Nodes left out because every edge they had was left out.
    pub nodes: usize,
    /// Client HTTP calls in test paths whose match decisions were left out.
    pub client_calls: usize,
}

impl TestExclusion {
    /// Nothing left out yet.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            rule: TEST_PATH_RULE,
            edges: 0,
            http_call_edges: 0,
            client_call_edges: 0,
            orm_edges: 0,
            nodes: 0,
            client_calls: 0,
        }
    }
}

/// Whether `file` is test code under [`TEST_PATH_RULE`].
#[must_use]
pub fn is_test(file: &str) -> bool {
    test_path::classify(Some(file)) == TestClass::Test
}

/// Removes every edge whose source node is in a test path, and every node
/// left with no edge, counting what went.
///
/// `client_call_edges` names the `Call` edges that count as client-wrapper
/// calls, so they can be told apart from the other `Call` edges the graph
/// holds; the edges themselves carry no such mark.
pub fn exclude_test_sources<S: BuildHasher>(
    graph: &mut ArchitectureGraph,
    client_call_edges: &HashSet<EdgeId, S>,
    exclusion: &mut TestExclusion,
) {
    let dropped: Vec<EdgeId> = graph
        .edges()
        .filter(|edge| {
            graph
                .node(edge.source())
                .and_then(cartograph_core::Node::location)
                .is_some_and(|location| is_test(location.file()))
        })
        .map(|edge| {
            exclusion.edges += 1;
            match edge.kind() {
                EdgeKind::HttpCall => exclusion.http_call_edges += 1,
                EdgeKind::OrmAccess | EdgeKind::Queries => exclusion.orm_edges += 1,
                _ => {}
            }
            if client_call_edges.contains(&edge.id()) {
                exclusion.client_call_edges += 1;
            }
            edge.id()
        })
        .collect();
    exclusion.nodes += graph.remove_edges(&dropped);
}
