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
use cartograph_resolver::canonical::{CanonicalPath, Segment};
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
        // A request to a class-based view is one to its methods.
        let holders: HashSet<(&str, &str)> = named
            .iter()
            .filter(|(kind, ..)| *kind == NodeKind::Function)
            .filter_map(|(_, name, file)| Some((name.rsplit_once('.')?.0, *file)))
            .collect();
        self.refused_where(|endpoint| {
            let (name, file) = (endpoint.name.as_str(), endpoint.file.as_str());
            named.contains(&(endpoint.kind, name, file))
                || (endpoint.kind == NodeKind::Class && holders.contains(&(name, file)))
        })
    }

    /// Said beside an empty blast radius when requests were refused and none of
    /// them is known to fit: how many there are. `None` for a target no request
    /// goes to.
    #[must_use]
    pub fn refused_elsewhere(&self, target: NodeId) -> Option<String> {
        let file = self.graph.node(target)?.location()?.file();
        let mut read = self.read_files.iter();
        let read = read.find(|read| read.path == file)?;
        let refused = self.totals.refused();
        (refused > 0 && read.family() == "py").then(|| {
            if refused == 1 {
                "1 request in this project was refused, and is not known to fit it".to_owned()
            } else {
                format!(
                    "{refused} requests in this project were refused, and none is known to fit it"
                )
            }
        })
    }

    /// The routes that a request with no match may be one to, because they are
    /// served behind a prefix that was not read (#328): the end of the request is
    /// what is known of the path the route is served at, which is the path each
    /// is given with. Empty for any other decision.
    #[must_use]
    pub fn may_be_behind_a_prefix(&self, result: &MatchResult) -> Vec<CanonicalRoute> {
        if result.status != MatchStatus::NoMatch {
            return Vec::new();
        }
        let excluded = self.test_exclusion.is_some();
        let from_test = is_test(&result.client.provenance.file);
        let routes = self.endpoints.iter().map(|endpoint| &endpoint.route);
        routes
            .filter_map(|route| Some((route, &route.dispatch.prefix_unread.as_ref()?.path)))
            .filter(|(route, _)| !(excluded && is_test(&route.provenance.file)))
            // The application sends nothing to what only a test serves.
            .filter(|(route, _)| from_test || !route.dispatch.in_tests)
            // A prefix makes the path longer and never shorter.
            .filter(|(_, path)| result.client.path.segments.len() >= path.segments.len())
            .filter(|(route, path)| may_reach_at(result, route, path))
            .map(|(route, path)| CanonicalRoute {
                path: path.clone(),
                ..route.clone()
            })
            .collect()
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
        self.refused_among(|_| true, asked)
    }

    /// [`Self::refused_where`], of the requests `written` accepts.
    pub(crate) fn refused_among(
        &self,
        written: impl Fn(&MatchResult) -> bool,
        asked: impl Fn(&Endpoint) -> bool,
    ) -> Vec<Refused> {
        let mut requests = self
            .results
            .iter()
            .filter(|result| written(result))
            .peekable();
        if requests.peek().is_none() {
            return Vec::new();
        }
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
        let refused = requests.filter_map(|result| {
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
    may_reach_at(result, route, &route.path)
}

/// [`may_reach_route`], for a route that is served at `path`.
fn may_reach_at(result: &MatchResult, route: &CanonicalRoute, path: &CanonicalPath) -> bool {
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
    let behind_a_prefix = route.notes.contains(&NormalizationNote::MountPrefixUnknown);
    // What is known of the path, and whether that is all of it.
    let (known, whole) = match result.unsupported_reason {
        // Nothing is known before the first segment that is written.
        Some(UnsupportedReason::ClientPrefixUnresolved) => {
            let start = segments.iter().position(Segment::is_static);
            (start.map_or(&[][..], |start| &segments[start..]), false)
        }
        Some(UnsupportedReason::ClientTargetsAbsoluteHost) => {
            let host = client.path.authority.as_deref();
            if !host.is_some_and(is_near) {
                return false;
            }
            (segments, true)
        }
        // `fetch('api/orders')`, below the page that sends it.
        Some(UnsupportedReason::ClientPathNotCanonical) => (below_the_page(client), false),
        // The route is served behind a prefix that is not known.
        None if behind_a_prefix => (segments, false),
        _ => return false,
    };
    fits(known, &path.segments, whole, behind_a_prefix)
}

/// The segments of a path that is relative to the page, without the dots it
/// starts with; none for a path that is not, or that goes up further on.
fn below_the_page(client: &CanonicalRoute) -> &[Segment] {
    let raw = &client.provenance.raw_path;
    if raw.is_empty()
        || raw.starts_with(['/', '?', '#'])
        || client
            .notes
            .contains(&NormalizationNote::DynamicPathNotInterpreted)
    {
        return &[];
    }
    let is_dots = |segment: &Segment| matches!(segment, Segment::Static { value } if value == "." || value == "..");
    let segments = client.path.segments.as_slice();
    let start = segments.iter().position(|segment| !is_dots(segment));
    let written = start.map_or(&[][..], |start| &segments[start..]);
    if written.iter().any(is_dots) {
        return &[];
    }
    written
}

/// Whether a host may be this repository's own service: the machine itself, a
/// private address, or a name no public server has. A request to any other is
/// more likely to a third party's, and none of the user's own routes.
fn is_near(authority: &str) -> bool {
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.starts_with('[') {
        return host.starts_with("[::1]");
    }
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    let numbers: Vec<u8> = host
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    if let [a, b, _, _] = numbers.as_slice() {
        return matches!((a, b), (0 | 10 | 127, _) | (192, 168) | (172, 16..=31));
    }
    let end = host.rsplit('.').next().unwrap_or_default();
    // `backend:8000`, a container's name; `api.localhost`, `shop.test`.
    !host.contains('.') || matches!(end, "localhost" | "local" | "test" | "internal" | "lan")
}

/// Whether what is known of a request's path fits the end of a route's, or all
/// of it when `whole`, with a segment written in both. A route `behind` a
/// prefix that is not known may be served at a longer path than its own.
fn fits(known: &[Segment], served: &[Segment], whole: bool, behind: bool) -> bool {
    // Each pair agrees, and one is the same text.
    let agree = |known: &[Segment], served: &[Segment]| {
        let mut shared = false;
        let agrees = known.iter().zip(served).all(|pair| match pair {
            (Segment::Static { value: one }, Segment::Static { value: other }) => {
                shared |= one == other;
                one == other
            }
            (_, Segment::Wildcard { .. }) | (Segment::Wildcard { .. }, _) => false,
            _ => true,
        });
        agrees && shared
    };
    if let Some((Segment::Wildcard { .. }, fixed)) = served.split_last() {
        // `/files/{path...}` takes any segments after `files`, at least one.
        let starts = if whole { 0..1 } else { 0..fixed.len() };
        return starts.into_iter().any(|start| {
            let fixed = fixed.get(start..).unwrap_or_default();
            known.len() > fixed.len() && agree(&known[..fixed.len()], fixed)
        });
    }
    let shorter = known.len().min(served.len());
    if (known.len() > served.len() && !behind) || (whole && known.len() < served.len()) {
        return false;
    }
    agree(
        &known[known.len() - shorter..],
        &served[served.len() - shorter..],
    )
}
