//! Turning an accepted match into a graph edge.
//!
//! This is the first place in Cartograph permitted to assert a semantic
//! cross-stack relationship, and the last stage of the resolver pipeline:
//!
//! ```text
//! extraction → canonicalisation → matching → classification → EDGE
//! ```
//!
//! # Edges are built only from accepted matches
//!
//! [`MatchStatus::is_accepted`](crate::matching::MatchStatus::is_accepted) gates
//! every edge. An ambiguous result produces no edge no matter how strong its
//! candidates look, because the question of *which* route was reached is
//! unanswered — and an edge is an answer.
//!
//! # Every edge explains itself
//!
//! The domain model already refuses an edge without confidence, provenance,
//! evidence and a source location. This module supplies all four from the
//! match that produced it, so a reader can reconstruct the decision:
//!
//! ```text
//! POST /api/orders → create_order  0.98  route-matcher
//!   client   web/src/CheckoutButton.tsx:34   POST /api/orders
//!   backend  api/orders.py:12                POST /api/orders
//!   because  exact method; every path segment static and equal
//! ```

use std::fmt::Write as _;

use cartograph_core::{CommitId, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};

use crate::canonical::{CanonicalRoute, ObservationKind};
use crate::handlers::{HandlerDeclaration, HandlerIndex};
use crate::matching::{Candidate, MatchReason, MatchResult, MethodCompatibility};

/// Adds the edge for an accepted match, creating its endpoint nodes.
///
/// Returns `Ok(None)` when the result was not accepted — that is the ordinary
/// outcome for ambiguous, unmatched and unsupported results, not an error.
///
/// # Node choices
///
/// - **Source**: the function the call sits inside, as a
///   [`NodeKind::Function`] located in the client file, when the extractor
///   recorded the call's enclosing scope. A generated client wraps each
///   request in a function that components call, and naming it keeps that
///   wrapper on the path. A call at module scope has no enclosing function;
///   its source is a [`NodeKind::File`] for the client file. Either way the
///   precise call site is the edge's own `location`, which is exactly how the
///   specification writes a client endpoint (`CheckoutButton.tsx:34`).
/// - **Target**: a [`NodeKind::Function`] named after the route's handler when
///   M02 extracted one — the handler is the decorated function, read
///   syntactically, not inferred. When no handler is available the target is a
///   [`NodeKind::Route`] named by its canonical form, and the limitation is
///   visible in the graph rather than papered over.
///
/// # Errors
///
/// Returns [`GraphError`] if the graph rejects an endpoint, which cannot
/// happen for nodes created here and is propagated rather than ignored.
pub fn add_edge_for_match(
    graph: &mut ArchitectureGraph,
    result: &MatchResult,
    commit: Option<CommitId>,
) -> Result<Option<cartograph_core::EdgeId>, GraphError> {
    add_edge_for_match_with(graph, result, commit, &HandlerIndex::default())
}

/// [`add_edge_for_match`], with URL-conf handler references resolved to their
/// declarations.
///
/// A decorator route's handler is in the file that declares the route. A
/// Django URL-conf entry's handler is a *reference* (`views.list_orders`) to a
/// function declared elsewhere. Where `handlers` resolved the reference, the
/// target node is that declaration — the same node the handler's model
/// accesses start from — so the chain from a request to a table is connected
/// (T-002). Where it did not, the target is what it has always been.
///
/// # Errors
///
/// As [`add_edge_for_match`].
pub fn add_edge_for_match_with(
    graph: &mut ArchitectureGraph,
    result: &MatchResult,
    commit: Option<CommitId>,
    handlers: &HandlerIndex,
) -> Result<Option<cartograph_core::EdgeId>, GraphError> {
    let Some(candidate) = result.accepted() else {
        return Ok(None);
    };
    debug_assert_eq!(result.client.provenance.kind, ObservationKind::ClientCall);

    let provenance = &candidate.route.provenance;
    let declaration = handlers.declaration_for(provenance);
    let refused = declaration.is_none() && handlers.is_refused_for(provenance);

    let source = client_node(graph, result)?;
    let target = backend_node(graph, candidate, declaration, refused)?;

    let id = graph.add_http_edge(
        EdgeSpec {
            source,
            target,
            kind: EdgeKind::HttpCall,
            confidence: candidate.confidence,
            // Deterministic static matching produced this, so the provenance is
            // the route matcher. Not LSP: no language server was consulted. Not
            // model inference: no model was consulted, and none ever will be
            // (RULE 007).
            provenance: Provenance::RouteMatcher,
            evidence: evidence_with_declaration(result, candidate, declaration),
            // The claim was observed at the client call site.
            location: client_location(result)?,
            commit,
        },
        result.client.to_string(),
        candidate.route.to_string(),
        candidate.route.dispatch.prefix_defaults.clone(),
    )?;
    Ok(Some(id))
}

fn client_node(graph: &mut ArchitectureGraph, result: &MatchResult) -> Result<NodeId, GraphError> {
    let provenance = &result.client.provenance;
    let file = &provenance.file;

    // The function the call sits inside, when the extractor found one. A
    // generated client wraps every request in a function that components
    // import and call, and naming it keeps the wrapper on the path instead of
    // attributing the request to a whole file. This is no longer a guess:
    // M01/M02 record the enclosing scope of a call site.
    //
    // A call at module scope still yields a File node, which is what every
    // client observation produced before M07's remediation.
    let (kind, name, line) = provenance.enclosing.as_ref().map_or_else(
        || (NodeKind::File, file.clone(), 1),
        |function| {
            (
                NodeKind::Function,
                function.clone(),
                provenance.span.start_line,
            )
        },
    );
    let location = SourceLocation::new(file.clone(), line).ok();
    graph
        .node_for(kind, name, location)
        .map_err(|_| GraphError::UnknownNode {
            id: NodeId::from_raw(u64::MAX),
        })
}

/// The node a request to `route` ends at: its kind, its name and the file that
/// declares it. The one an edge to the route would be given.
#[must_use]
pub fn served_by(route: &CanonicalRoute, handlers: &HandlerIndex) -> (NodeKind, String, String) {
    let provenance = &route.provenance;
    let itself = || (NodeKind::Route, route.to_string(), provenance.file.clone());
    let Some(handler) = &provenance.handler else {
        return itself();
    };
    if let Some(declared) = handlers.declaration_for(provenance) {
        return (declared.kind, declared.name.clone(), declared.file.clone());
    }
    if handlers.is_refused_for(provenance) {
        return itself();
    }
    (NodeKind::Function, handler.clone(), provenance.file.clone())
}

fn backend_node(
    graph: &mut ArchitectureGraph,
    candidate: &Candidate,
    declaration: Option<&HandlerDeclaration>,
    refused: bool,
) -> Result<NodeId, GraphError> {
    let provenance = &candidate.route.provenance;

    // A URL-conf reference that did not resolve names no declaration. Its
    // edge ends at the route, which can share an identity with nothing else
    // (second review, S-01).
    if refused {
        let location =
            SourceLocation::new(provenance.file.clone(), provenance.span.start_line).ok();
        return graph
            .node_for(NodeKind::Route, candidate.route.to_string(), location)
            .map_err(|_| GraphError::UnknownNode {
                id: NodeId::from_raw(u64::MAX),
            });
    }

    // A URL-conf reference that resolved: the node is the declaration, in the
    // file that declares it. Identity is `(kind, name, file)`, so this is the
    // node the handler's model accesses already start from.
    if let Some(declaration) = declaration {
        let location = SourceLocation::new(declaration.file.clone(), declaration.line).ok();
        return graph
            .node_for(declaration.kind, declaration.name.clone(), location)
            .map_err(|_| GraphError::UnknownNode {
                id: NodeId::from_raw(u64::MAX),
            });
    }

    // The route declaration's own position: for a decorator, the decorator's
    // line. `show_declarations` moves a function to its `def` when the graph
    // is complete; a route stays here.
    let location = SourceLocation::new(provenance.file.clone(), provenance.span.start_line).ok();

    let (kind, name) = match &provenance.handler {
        Some(handler) => (NodeKind::Function, handler.clone()),
        None => (NodeKind::Route, candidate.route.to_string()),
    };
    graph
        .node_for(kind, name, location)
        .map_err(|_| GraphError::UnknownNode {
            id: NodeId::from_raw(u64::MAX),
        })
}

fn client_location(result: &MatchResult) -> Result<SourceLocation, GraphError> {
    let provenance = &result.client.provenance;
    SourceLocation::new(provenance.file.clone(), provenance.span.start_line)
        .or_else(|_| SourceLocation::new(provenance.file.clone(), 1))
        .map_err(|_| GraphError::UnknownNode {
            id: NodeId::from_raw(u64::MAX),
        })
}

/// Builds the human-readable case for an edge.
///
/// Written to be read by someone asking why two things are connected, so it
/// names both sides, both canonical forms, and the rules that fired. It never
/// contains source text — only paths, positions and canonical routes
/// (RULE 015).
///
/// # Panics
///
/// Cannot panic in practice: the fallback literal is non-empty, which is the
/// only condition [`Evidence::new`] rejects.
#[must_use]
pub fn evidence_for(result: &MatchResult, candidate: &Candidate) -> Evidence {
    let client = &result.client;
    let backend = &candidate.route;

    let mut summary = format!(
        "{} matched {} at {}:{}",
        client, backend, backend.provenance.file, backend.provenance.span.start_line
    );
    if let Some(handler) = &backend.provenance.handler {
        let _ = write!(summary, " ({handler})");
    }
    summary.push_str("; ");
    summary.push_str(&describe(&candidate.reasons, candidate.method));
    if client
        .notes
        .contains(&crate::NormalizationNote::AxiosBaseComposed)
    {
        summary.push_str("; local Axios baseURL composed with request path");
    }
    if client
        .notes
        .contains(&crate::NormalizationNote::ClientBaseComposed)
    {
        summary.push_str("; client base URL composed with request path");
    }

    if client
        .notes
        .contains(&crate::NormalizationNote::EnumUrlBuilder)
    {
        summary.push_str("; string enum resolved through guarded URL helper");
    }
    for (at, default) in backend.dispatch.prefix_defaults.iter().enumerate() {
        summary.push_str(if at == 0 { "; " } else { " and " });
        let _ = write!(summary, "{default}");
    }
    // Evidence rejects an empty summary, and the format above cannot be empty.
    Evidence::new(summary)
        .unwrap_or_else(|_| Evidence::new("route matched").expect("non-empty literal"))
}

/// [`evidence_for`], naming where the handler is declared when the route's
/// own reference to it was resolved.
fn evidence_with_declaration(
    result: &MatchResult,
    candidate: &Candidate,
    declaration: Option<&HandlerDeclaration>,
) -> Evidence {
    let evidence = evidence_for(result, candidate);
    let Some(declaration) = declaration else {
        return evidence;
    };
    let summary = format!(
        "{}; handler `{}` declared at {}:{}, reached through {}",
        evidence.as_str(),
        declaration.name,
        declaration.file,
        declaration.line,
        declaration.route
    );
    Evidence::new(summary).unwrap_or(evidence)
}

/// Renders match reasons as a sentence.
fn describe(reasons: &[MatchReason], method: MethodCompatibility) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut static_positions = 0;
    let mut bound = Vec::new();
    let mut unknown = Vec::new();
    let mut unverified = Vec::new();

    for reason in reasons {
        match reason {
            MatchReason::MethodExact => parts.push("exact HTTP method".into()),
            MatchReason::MethodUndeclared(_) => parts.push(match method {
                MethodCompatibility::ClientUnknown => "client declared no method".into(),
                MethodCompatibility::ServerUnknown => "route declared no method".into(),
                _ => "neither side declared a method".into(),
            }),
            MatchReason::StaticPathExact => {
                parts.push("every path segment static and equal".into());
            }
            MatchReason::StaticSegmentsAgree(_) => static_positions += 1,
            MatchReason::ParameterBoundToLiteral(i) => bound.push(*i),
            MatchReason::ClientValueUnknown(i) => unknown.push(*i),
            MatchReason::UnknownValueAgainstLiteral(i) => unverified.push(*i),
            MatchReason::WildcardConsumedSuffix(n) => {
                parts.push(format!("route wildcard consumed {n} trailing segment(s)"));
            }
            // Told in full after the others, with what the default is.
            MatchReason::PrefixIsADefault => {}
            MatchReason::DeclaredFirst => {
                parts.push("declared before the other routes that fit".into());
            }
            MatchReason::TrailingSlashDiffers => parts.push("trailing slash differs".into()),
            MatchReason::NoDiscriminatingStaticSegment => {
                parts.push("no shared static segment".into());
            }
        }
    }

    if static_positions > 0 {
        parts.push(format!("{static_positions} static segment(s) equal"));
    }
    if !bound.is_empty() {
        parts.push(format!(
            "declared parameter(s) at position(s) {} bound to concrete values",
            join(&bound)
        ));
    }
    if !unknown.is_empty() {
        parts.push(format!(
            "client value(s) at position(s) {} not determined",
            join(&unknown)
        ));
    }
    if !unverified.is_empty() {
        parts.push(format!(
            "client value(s) at position(s) {} compared against literal segment(s), unverified",
            join(&unverified)
        ));
    }
    parts.join("; ")
}

fn join(positions: &[usize]) -> String {
    positions
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}
