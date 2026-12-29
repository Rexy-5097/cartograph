//! Requests that were refused, by the endpoint they may reach (#317, #322).
//!
//! A refusal keeps a relationship out of the graph, so the graph alone says of
//! an endpoint whose every caller was refused that nothing reaches it. The
//! decisions know better: a request to `/{*}/api/orders`, on a base that is not
//! known, may well be one to `/api/orders`. This finds those, for the clients
//! that answer what depends on something and what a change removed.
//!
//! "May reach" is a reason to look, and no claim: what is known of the path
//! fits the route, and at least one segment written in both is the same.

use std::collections::HashSet;

use cartograph_core::{NodeId, NodeKind};
use cartograph_graph::blast::BlastRadius;
use cartograph_resolver::canonical::Segment;
use cartograph_resolver::{
    CanonicalRoute, HandlerIndex, MatchResult, MatchStatus, NormalizationNote, UnsupportedReason,
};
use serde::Serialize;

use crate::exclude_tests::is_test;
use crate::pipeline::Analysis;

/// A backend route, and the node an accepted request to it ends at.
#[derive(Debug, Clone)]
pub struct Endpoint {
    /// The route.
    pub route: CanonicalRoute,
    /// What the node is, its name and its file.
    pub kind: NodeKind,
    /// The name of the node.
    pub name: String,
    /// The file that declares it.
    pub file: String,
}

impl Endpoint {
    /// Where requests to `route` end.
    pub(crate) fn of(route: &CanonicalRoute, handlers: &HandlerIndex) -> Self {
        let (kind, name, file) = cartograph_resolver::edge::served_by(route, handlers);
        Self {
            route: route.clone(),
            kind,
            name,
            file,
        }
    }
}

/// A request that was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refused {
    /// The file it is written in, repository-relative.
    pub file: String,
    /// One-based line.
    pub line: u32,
    /// The function it is written in, `None` at module scope.
    #[serde(skip)]
    pub sent_by: Option<String>,
    /// The request, as far as it is known: `GET /{*}/api/orders`.
    pub observation: String,
    /// `ambiguous`, `no-match` or `unsupported`.
    pub status: &'static str,
    /// Why, when the resolver recorded a reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The handlers it may reach that were asked about, by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub may_reach: Vec<String>,
}

impl Refused {
    fn of(result: &MatchResult, status: &'static str, may_reach: Vec<String>) -> Self {
        let provenance = &result.client.provenance;
        Self {
            file: provenance.file.clone(),
            line: provenance.span.start_line,
            sent_by: provenance.enclosing.clone(),
            observation: result.client.to_string(),
            status,
            reason: result
                .unsupported_reason
                .map(|reason| format!("{reason:?}")),
            may_reach,
        }
    }

    /// `web/orders.ts:2  GET /{*}/api/orders  [unsupported, ClientPrefixUnresolved]`.
    #[must_use]
    pub fn describe(&self) -> String {
        let reason = self.reason.as_ref();
        format!(
            "{}:{}  {}  [{}{}]",
            self.file,
            self.line,
            self.observation,
            self.status,
            reason.map_or_else(String::new, |reason| format!(", {reason}"))
        )
    }
}

/// The word for a refusal, `None` for a decision that gave an edge.
#[must_use]
pub fn status_of(result: &MatchResult) -> Option<&'static str> {
    match result.status {
        MatchStatus::Ambiguous => Some("ambiguous"),
        MatchStatus::NoMatch => Some("no-match"),
        MatchStatus::Unsupported => Some("unsupported"),
        _ => None,
    }
}

impl Analysis {
    /// The refused requests that may reach the target of a blast radius or
    /// something in it: each may add a dependent that is not in the radius.
    #[must_use]
    pub fn refused_into(&self, target: NodeId, radius: &BlastRadius) -> Vec<Refused> {
        let nodes = std::iter::once(target).chain(radius.reached.iter().map(|entry| entry.node));
        let named: HashSet<(NodeKind, &str, &str)> = nodes
            .filter_map(|id| self.graph.node(id))
            .filter_map(|node| Some((node.kind(), node.name(), node.location()?.file())))
            .collect();
        self.refused_where(|endpoint| {
            named.contains(&(
                endpoint.kind,
                endpoint.name.as_str(),
                endpoint.file.as_str(),
            ))
        })
    }

    /// The refused requests written in the file that declares `node`, by line,
    /// at most `limit`. Not necessarily written in `node`.
    #[must_use]
    pub fn refused_beside(&self, node: NodeId, limit: usize) -> Vec<Refused> {
        let node = self.graph.node(node);
        let Some(file) = node.and_then(|node| Some(node.location()?.file())) else {
            return Vec::new();
        };
        let written = self.results.iter();
        let written = written.filter(|result| result.client.provenance.file == file);
        let mut refused: Vec<Refused> = written
            .filter_map(|result| Some(Refused::of(result, status_of(result)?, Vec::new())))
            .collect();
        refused.sort_by_key(|refused| refused.line);
        refused.truncate(limit);
        refused
    }

    /// The refused requests that may reach an endpoint `asked` accepts, in the
    /// order of the decisions.
    #[must_use]
    pub fn refused_where(&self, asked: impl Fn(&Endpoint) -> bool) -> Vec<Refused> {
        let excluded = self.test_exclusion.is_some();
        let endpoints: Vec<&Endpoint> = self
            .endpoints
            .iter()
            .filter(|endpoint| asked(endpoint))
            .filter(|endpoint| !(excluded && is_test(&endpoint.route.provenance.file)))
            .collect();
        if endpoints.is_empty() {
            return Vec::new();
        }
        let refused = self.results.iter().filter_map(|result| {
            let status = status_of(result)?;
            let mut may_reach: Vec<String> = Vec::new();
            for endpoint in &endpoints {
                if may_reach_route(result, &endpoint.route) && !may_reach.contains(&endpoint.name) {
                    may_reach.push(endpoint.name.clone());
                }
            }
            (!may_reach.is_empty()).then(|| Refused::of(result, status, may_reach))
        });
        refused.collect()
    }
}

/// Whether a refused request may be one to `route`.
fn may_reach_route(result: &MatchResult, route: &CanonicalRoute) -> bool {
    let same = |other: &CanonicalRoute| {
        other.provenance.file == route.provenance.file
            && other.provenance.span == route.provenance.span
    };
    let mut candidates = result.candidates.iter();
    if candidates.any(|candidate| candidate.discriminating && same(&candidate.route)) {
        return true;
    }
    let client = &result.client;
    if !client.methods.compatible_with(&route.methods) {
        return false;
    }
    let segments = client.path.segments.as_slice();
    let known = match result.unsupported_reason {
        // Nothing is known before the first segment that is written.
        Some(UnsupportedReason::ClientPrefixUnresolved) => {
            let start = segments.iter().position(Segment::is_static);
            start.map_or(&[][..], |start| &segments[start..])
        }
        Some(UnsupportedReason::ClientTargetsAbsoluteHost) => segments,
        // The route is served behind a prefix that is not known.
        None if route.notes.contains(&NormalizationNote::MountPrefixUnknown) => segments,
        _ => return false,
    };
    let served = route.path.segments.as_slice();
    let behind_a_prefix = route.notes.contains(&NormalizationNote::MountPrefixUnknown);
    let whole = result.unsupported_reason == Some(UnsupportedReason::ClientTargetsAbsoluteHost);
    if (known.len() > served.len() && !behind_a_prefix) || (whole && known.len() < served.len()) {
        return false;
    }
    let mut shared = false;
    let fits = known
        .iter()
        .rev()
        .zip(served.iter().rev())
        .all(|pair| match pair {
            (Segment::Static { value: one }, Segment::Static { value: other }) => {
                shared |= one == other;
                one == other
            }
            (_, Segment::Wildcard { .. }) | (Segment::Wildcard { .. }, _) => false,
            _ => true,
        });
    fits && shared
}
