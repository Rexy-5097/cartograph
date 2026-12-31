//! Cross-language route matching — the first semantic join.
//!
//! ```text
//! client canonical route ─┐
//!                         ├─► candidate generation ─► compatibility ─► classification
//! backend route index ────┘
//! ```
//!
//! M03 canonicalised each observation on its own. M04 is the first stage
//! permitted to relate *two* observations, and everything here exists to make
//! that relation defensible rather than plausible.
//!
//! # The rules that keep a match honest
//!
//! - **Static segments compare exactly.** `/orders/{id}` never matches
//!   `/users/{id}`.
//! - **Direction matters.** A server's declared parameter accepts a client's
//!   concrete value (`POST /api/orders/123` reaches `POST /api/orders/{id}`).
//!   The reverse — a client's *unknown* value landing on a server's *literal*
//!   segment — is possible but unverified, so it is never an edge.
//! - **A method is never invented.** An undeclared method stays undeclared and
//!   downgrades the result; it is not read as GET.
//! - **Ambiguity is reported, not resolved.** When several routes remain
//!   plausible, the answer is [`MatchStatus::Ambiguous`] and **no edge**.
//!   Picking a winner would be the single most damaging thing this module
//!   could do, because every downstream confidence number would inherit a
//!   guess.
//! - **Unresolvable inputs are refused.** An unknown template prefix
//!   (`` `${BASE}/orders` ``) means the path's own length is unknown, so no
//!   comparison is safe. That is [`MatchStatus::Unsupported`] until M05
//!   evaluates the constant. So is a call that would be `Exact` or `Strong`
//!   but whose best candidate is a route not known to be
//!   served where it is placed ([`UnsupportedReason::RoutePrefixUnknown`]), or
//!   stands behind a route that could not be read and may take the request
//!   first ([`UnsupportedReason::UnreadRouteMayServe`]), or
//!   that the front end answers itself, which [`front_end`](crate::front_end)
//!   decides on the result ([`UnsupportedReason::ServedByFrontEnd`]).
//!
//! # Not in this module
//!
//! No LSP, no symbol resolution, no constant propagation, no ORM, no language
//! model. Matching is deterministic: the same two observations always produce
//! the same result, and every result carries the reasons that produced it.

use std::collections::HashMap;

use cartograph_core::Confidence;
use cartograph_parser::model::HttpMethodHint;

use crate::canonical::{
    CanonicalRoute, Methods, NormalizationNote, NormalizationStatus, ObservationKind,
    RouteProvenance, Segment,
};
use crate::declared_first;
use crate::dispatch::{Allowed, is_named_as_a_test};
use crate::unread::{self, UnreadRoute};

/// How a client observation relates to the backend routes it was compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MatchStatus {
    /// Exactly one candidate, with an exactly-declared compatible method and a
    /// path whose every position is determined. The strongest claim M04 makes.
    Exact,
    /// Exactly one candidate, compatible but with something undetermined — an
    /// undeclared method, or a position whose value is unknown.
    Strong,
    /// The choice is not determined. **No edge is produced.** Several
    /// candidates remain equally plausible; or the best one shares no static
    /// segment with the client path and so accepts a whole class of requests;
    /// or the best one needs an unknown client value to equal a server literal.
    /// The candidate set is returned so a human, or a later milestone with
    /// more evidence, can decide.
    Ambiguous,
    /// No backend route is compatible.
    NoMatch,
    /// No edge can be built safely. The client observation could not be
    /// compared — an uncanonicalisable path, one whose prefix is unknown, or
    /// an absolute host — or the route it would be joined to is not known to
    /// be served where it is placed. [`MatchResult::unsupported_reason`] says
    /// which.
    Unsupported,
}

impl MatchStatus {
    /// Whether this status permits building a graph edge.
    ///
    /// Only [`Exact`](MatchStatus::Exact) and [`Strong`](MatchStatus::Strong)
    /// do. Ambiguity is not a weak match to be recorded with low confidence —
    /// it is an unanswered question, and answering it arbitrarily would make
    /// the graph untrustworthy.
    #[must_use]
    pub fn is_accepted(self) -> bool {
        matches!(self, Self::Exact | Self::Strong)
    }
}

/// How two method declarations relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MethodCompatibility {
    /// Both sides declared a method and they overlap.
    Exact,
    /// Both sides declared a method and they are disjoint. Disqualifying.
    Incompatible,
    /// The client did not declare a method; the server did.
    ClientUnknown,
    /// The server did not declare a method; the client did.
    ServerUnknown,
    /// Neither side declared a method.
    BothUnknown,
}

impl MethodCompatibility {
    fn of(client: &Methods, server: &Methods) -> Self {
        match (client.is_known(), server.is_known()) {
            (true, true) => {
                if client.compatible_with(server) {
                    Self::Exact
                } else {
                    Self::Incompatible
                }
            }
            (false, true) => Self::ClientUnknown,
            (true, false) => Self::ServerUnknown,
            (false, false) => Self::BothUnknown,
        }
    }

    /// Whether the pair can be a candidate at all.
    #[must_use]
    pub fn is_possible(self) -> bool {
        self != Self::Incompatible
    }
}

/// How two canonical paths relate, from client to server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PathCompatibility {
    /// Every position is static on both sides and equal. Nothing is left to
    /// assume.
    ExactStatic,
    /// Positions align and every server variable position receives a concrete
    /// client value — the `/api/orders/123` into `/api/orders/{id}` case.
    ParameterBound,
    /// Positions align, but at least one is unknown on the client side, so the
    /// path is compatible without being determined.
    VariableAligned,
    /// A trailing server wildcard consumes the client's remaining segments.
    WildcardSuffix,
    /// The paths cannot describe the same request.
    Incompatible,
}

impl PathCompatibility {
    #[must_use]
    fn is_possible(self) -> bool {
        self != Self::Incompatible
    }
}

/// A single reason contributing to a candidate's assessment.
///
/// Reasons are the raw material of the edge's evidence: together they answer
/// "why does Cartograph think these two things are connected?" without
/// requiring the reader to rerun the matcher.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MatchReason {
    /// Client and server declared overlapping methods.
    MethodExact,
    /// One side did not declare a method, so the match rests on the path alone.
    MethodUndeclared(MethodCompatibility),
    /// Every path position is static and equal.
    StaticPathExact,
    /// Static segments agree at every position where both sides have one.
    StaticSegmentsAgree(usize),
    /// A server parameter received a concrete client value.
    ParameterBoundToLiteral(usize),
    /// A position is unknown on the client side.
    ClientValueUnknown(usize),
    /// A client unknown value was compared against a server literal — possible
    /// but unverified.
    UnknownValueAgainstLiteral(usize),
    /// A trailing server wildcard consumed client segments.
    WildcardConsumedSuffix(usize),
    /// Client and server disagree about a trailing slash.
    TrailingSlashDiffers,
    /// The framework takes the first route that fits, and this one is declared
    /// before the others (#343).
    DeclaredFirst,
    /// No static segment is shared, so nothing distinguishes this route from
    /// any other of the same shape.
    NoDiscriminatingStaticSegment,
    /// The prefix the route is served under is the default of a setting, which a
    /// deployment may change (#328).
    PrefixIsADefault,
}

/// One backend route considered for a client observation.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// The backend route, canonicalised.
    pub route: CanonicalRoute,
    /// How the methods relate.
    pub method: MethodCompatibility,
    /// How the paths relate.
    pub path: PathCompatibility,
    /// Why this candidate was produced, in assessment order.
    pub reasons: Vec<MatchReason>,
    /// The uncalibrated prior for this candidate, from [`priors`].
    pub confidence: Confidence,
    /// Whether at least one static segment was matched.
    ///
    /// A route made entirely of variable positions — `/{name}`, or a bare
    /// catch-all `/{path...}` — accepts a whole class of paths, so aligning
    /// with it is not evidence about *this* client call. Such candidates are
    /// kept for inspection but never accepted; see [`MatchStatus::Ambiguous`].
    pub discriminating: bool,
}

impl Candidate {
    /// Whether the route is served there only as long as a setting keeps its
    /// default.
    #[must_use]
    pub fn rests_on_a_default(&self) -> bool {
        !self.route.dispatch.prefix_defaults.is_empty()
    }

    /// The prior for how it fits the request, which is what candidates are
    /// compared by. A default says nothing about that.
    fn evidence(&self) -> f32 {
        confidence_for(self.path, self.method).get()
    }
}

/// The outcome of matching one client observation.
#[derive(Debug, Clone)]
pub struct MatchResult {
    /// The client observation, canonicalised.
    pub client: CanonicalRoute,
    /// The classification.
    pub status: MatchStatus,
    /// Candidates, strongest first. Retained for every status — including
    /// [`MatchStatus::Ambiguous`], where they are the whole point.
    pub candidates: Vec<Candidate>,
    /// Why the result is [`MatchStatus::Unsupported`], when it is.
    pub unsupported_reason: Option<UnsupportedReason>,
    /// The route that may serve the request instead, for
    /// [`UnsupportedReason::UnreadRouteMayServe`].
    pub unread_route: Option<RouteProvenance>,
}

impl MatchResult {
    fn new(client: &CanonicalRoute, status: MatchStatus, candidates: Vec<Candidate>) -> Self {
        Self {
            client: client.clone(),
            status,
            candidates,
            unsupported_reason: None,
            unread_route: None,
        }
    }

    fn unsupported(
        client: &CanonicalRoute,
        candidates: Vec<Candidate>,
        reason: UnsupportedReason,
    ) -> Self {
        Self {
            unsupported_reason: Some(reason),
            ..Self::new(client, MatchStatus::Unsupported, candidates)
        }
    }

    /// The single accepted candidate, if this result produced one.
    ///
    /// `None` for ambiguous, unmatched and unsupported results — an edge may
    /// only ever be built from this.
    #[must_use]
    pub fn accepted(&self) -> Option<&Candidate> {
        if self.status.is_accepted() {
            self.candidates.first()
        } else {
            None
        }
    }

    /// Why this result is [`MatchStatus::Ambiguous`]; `None` for any other
    /// status.
    ///
    /// The rules are those that classified it, in the same order, so the text
    /// output can state the actual reason rather than call every ambiguous
    /// result a tie (#220).
    #[must_use]
    pub fn ambiguity(&self) -> Option<AmbiguityReason> {
        if self.status != MatchStatus::Ambiguous {
            return None;
        }
        let best = self.candidates.first()?;
        if !best.discriminating {
            return Some(AmbiguityReason::NoDiscriminatingStaticSegment);
        }
        if best
            .reasons
            .iter()
            .any(|r| matches!(r, MatchReason::UnknownValueAgainstLiteral(_)))
        {
            return Some(AmbiguityReason::UnknownValueAgainstLiteral);
        }
        if proved_rival_of_a_default(&self.candidates) {
            return Some(AmbiguityReason::ProvedRivalOfADefault);
        }
        let tied = tied_with_best(&self.client, &self.candidates);
        if tied > 1 {
            return Some(AmbiguityReason::Tied(tied));
        }
        converter_refuses(&self.client, &best.route)
            .then_some(AmbiguityReason::IntConverterRefusesLiteral)
    }
}

/// Why a result is [`MatchStatus::Ambiguous`], from [`MatchResult::ambiguity`].
///
/// Only some of these are a tie: the others are a best candidate the evidence
/// does not establish. Not part of the `--json` payload, which states the
/// candidates' reasons instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AmbiguityReason {
    /// The best candidate shares no static segment with the client path, so it
    /// accepts a whole class of requests.
    NoDiscriminatingStaticSegment,
    /// The best candidate needs an unknown client value to equal one of its
    /// literal segments.
    UnknownValueAgainstLiteral,
    /// The prefix of the best candidate is only the default of a setting, and
    /// a route whose prefix is fixed fits the request too (#328).
    ProvedRivalOfADefault,
    /// This many candidates, at least two, tie at the best rank.
    Tied(usize),
    /// The best candidate needs an `int` or `uuid` converter to accept a literal
    /// with no digit in it, and only a route that ends in a wildcard remains.
    IntConverterRefusesLiteral,
}

/// Why no edge can be built: the client observation could not be compared,
/// or the route it fits cannot be joined to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnsupportedReason {
    /// The client path could not be canonicalised (a dynamic expression, a
    /// regex). This includes a URL of which no text is determined — a
    /// variable, or a call this analysis does not follow (`apiUrl(endpoint)`):
    /// the whole URL is unknown, not only its prefix (#165). And a URL that
    /// resolves against the page that issues it: one with no path, with a dot
    /// segment, or with no leading `/` (#265).
    ClientPathNotCanonical,
    /// The client path's prefix is unknown, so its length is unknown and no
    /// alignment is safe: text after the unknown part is known — a template
    /// (`${BASE}/orders`), or a `+` chain whose leading identifier or property
    /// is unknown (`BASE + "/orders"`; `buildBase() + "/orders"` is
    /// [`Self::ClientPathNotCanonical`]). M05's constant propagation is what
    /// unlocks these. Also a written path sent on an axios base that is not
    /// known for the call (`NormalizationNote::AxiosBaseUnresolved`, #218),
    /// on another client's (`NormalizationNote::ClientBaseUnresolved`), or
    /// through the project's own client, which puts something before it
    /// (`NormalizationNote::WrapperRebases`, #316).
    ClientPrefixUnresolved,
    /// The client URL names an absolute host, so there is no evidence it
    /// addresses this repository's service rather than a third party.
    ClientTargetsAbsoluteHost,
    /// The best candidate, which the call would otherwise be joined to as
    /// `Exact` or `Strong`, is a Django URL-conf entry not known to be served
    /// where it is placed (`NormalizationNote::MountPrefixUnknown`). The
    /// candidates are kept as the evidence.
    RoutePrefixUnknown,
    /// The URL is in an object given to a function that nothing shows to send
    /// requests: `analytics.track({ url })`, `items.push({ url })`
    /// (`NormalizationNote::SenderUnknown`, #300). The candidates are kept as
    /// the evidence: were it a request, it could reach them.
    SenderUnknown,
    /// A route whose path was not read may take the request before the best
    /// candidate, which the call would otherwise be joined to (#323): a
    /// `re_path` in front of `path("orders/<str:number>/", …)`.
    /// [`MatchResult::unread_route`] says which.
    UnreadRouteMayServe,
    /// The front end's own framework serves the path, with the file that
    /// [`NormalizationNote::ServedByFrontEnd`] names (#325). Set by
    /// [`front_end`](crate::front_end), after matching. The candidates are kept
    /// as the evidence: that file may pass the request on to them.
    ServedByFrontEnd,
}

/// Uncalibrated starting priors for M04.
///
/// # These are priors, not measurements
///
/// They come from the specification's confidence ladder and have **not** been
/// calibrated against labelled data. An edge marked 0.98 is not yet known to be
/// correct 98% of the time; establishing that is M08, which fits these against
/// CrossStack-Bench and publishes a reliability diagram. No accuracy claim may
/// rest on them before then.
///
/// The ordering, however, is meaningful and enforced by test: more determined
/// evidence always outranks less.
pub mod priors {
    use cartograph_core::Confidence;

    /// Exact method, every path position static and equal.
    pub const EXACT_ROUTE_AND_METHOD: Confidence = Confidence::ROUTE_METHOD_EXACT;
    /// Exact method; server parameters bound to concrete client values.
    pub const PARAMETER_BOUND: Confidence = Confidence::STATIC_IMPORT;
    /// Exact method; at least one client position unknown.
    pub const VARIABLE_ALIGNED: Confidence = Confidence::CONSTANT_PROPAGATION;
    /// Exact method; matched only through a trailing wildcard.
    pub const WILDCARD_SUFFIX: Confidence = Confidence::PARTIAL_TEMPLATE_MATCH;

    /// Penalty applied when a method was not declared on one or both sides.
    ///
    /// A missing method genuinely weakens the claim: the paths may align while
    /// the request never reaches the handler. Expressed as a multiplier so the
    /// ordering above is preserved.
    pub const UNDECLARED_METHOD_FACTOR: f32 = 0.8;

    /// Penalty applied when the route's prefix is the default of a setting
    /// (#328, ADR-0026).
    ///
    /// Whether a deployment keeps the default is not known, and one half is a
    /// choice, not a measurement. It puts every such link below every link whose
    /// prefix is proved, and keeps the order among them. Several defaults count
    /// once: they are kept or changed together more often than not.
    pub const DEFAULT_PREFIX_FACTOR: f32 = 0.5;
}

/// A backend route set, indexed for candidate generation.
///
/// Comparing every client observation against every backend route is
/// quadratic, and real repositories have hundreds of each. Routes are bucketed
/// by segment count, which is the cheapest property that must agree for any
/// non-wildcard match; wildcard routes have variable length and are kept in a
/// separate list consulted for every query.
///
/// Method is deliberately *not* an index key: an undeclared method on either
/// side is compatible with everything, so indexing on it would drop valid
/// candidates.
#[derive(Debug, Default)]
pub struct RouteIndex {
    routes: Vec<CanonicalRoute>,
    by_arity: HashMap<usize, Vec<usize>>,
    wildcard: Vec<usize>,
    /// The routes whose path is not read. They are no candidates.
    unread: Vec<UnreadRoute>,
}

impl RouteIndex {
    /// Builds an index over backend route declarations.
    ///
    /// Observations that are not route declarations, and routes that could not
    /// be canonicalised, are skipped: neither can support a comparison. Of the
    /// latter it is kept that they are there, and what is known of their paths.
    #[must_use]
    pub fn build(routes: impl IntoIterator<Item = CanonicalRoute>) -> Self {
        let mut index = Self::default();
        for route in routes {
            index.unread.extend(UnreadRoute::of(&route));
            if route.provenance.kind != ObservationKind::RouteDeclaration
                || route.status == NormalizationStatus::Unsupported
            {
                continue;
            }
            let position = index.routes.len();
            if route
                .path
                .segments
                .iter()
                .any(|s| matches!(s, Segment::Wildcard { .. }))
            {
                index.wildcard.push(position);
            } else {
                index
                    .by_arity
                    .entry(route.path.arity())
                    .or_default()
                    .push(position);
            }
            index.routes.push(route);
        }
        index
    }

    /// How many routes are indexed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.routes.len()
    }

    /// The routes indexed, in the order they were given.
    pub fn routes(&self) -> impl Iterator<Item = &CanonicalRoute> {
        self.routes.iter()
    }

    /// Whether the index holds no routes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    /// Routes worth comparing against a client path of this length.
    fn candidates_for(&self, arity: usize) -> impl Iterator<Item = &CanonicalRoute> {
        let exact = self.by_arity.get(&arity).into_iter().flatten();
        // A trailing wildcard consumes one or more segments, so a wildcard
        // route can only match a strictly longer client path.
        let wildcard = self
            .wildcard
            .iter()
            .filter(move |&&i| self.routes[i].path.arity() <= arity);
        exact.chain(wildcard).map(move |&i| &self.routes[i])
    }
}

/// Matches one client observation against the indexed backend routes.
///
/// Deterministic: the same inputs always produce the same result, including
/// candidate order.
#[must_use]
pub fn match_client(client: &CanonicalRoute, index: &RouteIndex) -> MatchResult {
    if let Some(reason) = unsupported_reason(client) {
        return MatchResult::unsupported(client, Vec::new(), reason);
    }

    let mut candidates: Vec<Candidate> = index
        .candidates_for(client.path.arity())
        .filter_map(|route| assess(client, route))
        .collect();
    set_aside_routes_of_tests(client, &mut candidates);
    if leave_out_refused(client, &mut candidates) && candidates.is_empty() {
        return MatchResult::new(client, MatchStatus::NoMatch, candidates);
    }
    set_aside_endpoint_rules(&mut candidates);

    // Most specific path first, then strongest evidence; ties broken on the
    // route's own path so ordering cannot depend on index insertion order.
    // Specificity leads because that is what a router dispatches on: whether a
    // route declared its method says nothing about which route serves a path.
    // Within a tie, a route set aside by its trailing-slash twin follows the
    // twin, so the twin the client's slash selects is ranked first (#200).
    let shadowed: Vec<bool> = candidates
        .iter()
        .map(|candidate| shadowed_by_slash_twin(client, candidate, &candidates))
        .collect();
    let mut ranked: Vec<(bool, Candidate)> = shadowed.into_iter().zip(candidates).collect();
    ranked.sort_by(|(a_shadowed, a), (b_shadowed, b)| {
        specificity(b.path)
            .cmp(&specificity(a.path))
            .then_with(|| {
                b.evidence()
                    .partial_cmp(&a.evidence())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a_shadowed.cmp(b_shadowed))
            .then_with(|| a.route.path.to_string().cmp(&b.route.path.to_string()))
    });
    let mut candidates: Vec<Candidate> = ranked.into_iter().map(|(_, c)| c).collect();

    // Django and Starlette go by the order of declaration instead, where that
    // is known.
    let status = if declared_first::put_in_front(client, &mut candidates) {
        classify(client, &candidates[..1])
    } else {
        classify(client, &candidates)
    };
    // A setting may move the best route away, and what is then left to take the
    // request is a route that is certain to be there. Neither is known to serve
    // it (#328).
    if matches!(status, MatchStatus::Exact | MatchStatus::Strong)
        && proved_rival_of_a_default(&candidates)
    {
        return MatchResult::new(client, MatchStatus::Ambiguous, candidates);
    }
    // The route ranked first has a converter that refuses the literal, and all
    // that remains is a wildcard, which `leave_out_refused` does not promote.
    if matches!(status, MatchStatus::Exact | MatchStatus::Strong)
        && candidates
            .first()
            .is_some_and(|best| converter_refuses(client, &best.route))
    {
        return MatchResult::new(client, MatchStatus::Ambiguous, candidates);
    }
    // The URL is one a route serves, in a call that may only log it or link to
    // it (#300). Refused here rather than before the comparison, so one that
    // fits no route stays a plain `NoMatch`: whether it is sent matters to
    // nothing then.
    if status != MatchStatus::NoMatch && client.notes.contains(&NormalizationNote::SenderUnknown) {
        return MatchResult::unsupported(client, candidates, UnsupportedReason::SenderUnknown);
    }
    // A route not known to be served where it is placed (issue #122). It
    // stays a rival — a tie it causes is still `Ambiguous`, and when it ranks
    // first the route behind it is not promoted — but a request is never
    // joined to it. Refusing here, after classification, can only ever remove
    // an edge, never promote another candidate into one.
    if matches!(status, MatchStatus::Exact | MatchStatus::Strong)
        && candidates.first().is_some_and(|best| {
            best.route
                .notes
                .contains(&NormalizationNote::MountPrefixUnknown)
        })
    {
        return MatchResult::unsupported(client, candidates, UnsupportedReason::RoutePrefixUnknown);
    }
    // A route that was not read may take the request first (#323). Like the
    // refusals above, this can only remove an edge.
    let taken = candidates
        .first()
        .filter(|_| matches!(status, MatchStatus::Exact | MatchStatus::Strong))
        .and_then(|best| unread::taken_by(client, best, &index.unread));
    if let Some(route) = taken {
        return MatchResult {
            unread_route: Some(route.provenance.clone()),
            ..MatchResult::unsupported(client, candidates, UnsupportedReason::UnreadRouteMayServe)
        };
    }
    // Django has chosen the view by the path, and answers a method that the view
    // does not let through with an error. It does not try the next one.
    let refused = |best: &Candidate| {
        let allowed = best.route.dispatch.allowed.as_ref();
        allowed.is_some_and(|allowed| is_refused_by(client, allowed))
    };
    if matches!(status, MatchStatus::Exact | MatchStatus::Strong)
        && candidates.first().is_some_and(refused)
    {
        return MatchResult::new(client, MatchStatus::NoMatch, Vec::new());
    }
    MatchResult::new(client, status, candidates)
}

/// Leaves out the routes only tests declare, for a request the application
/// sends and one of its own routes takes (#343).
///
/// `@app.get("/users/me")` in `main.py` and again on the small application of
/// `tests/test_auth.py` are not two routes a page may reach. A route that
/// shares no written segment with the request takes everything and shows
/// nothing, so the last route of a single-page application sets none aside.
fn set_aside_routes_of_tests(client: &CanonicalRoute, candidates: &mut Vec<Candidate>) {
    let in_tests = |candidate: &Candidate| candidate.route.dispatch.in_tests;
    if candidates.iter().any(in_tests)
        && candidates.iter().any(|c| c.discriminating && !in_tests(c))
        && !is_named_as_a_test(&client.provenance.file)
    {
        candidates.retain(|candidate| !in_tests(candidate));
    }
}

/// Leaves out the rules that name an endpoint and no view, where another route
/// is declared for the same paths.
///
/// `app.add_url_rule("/", endpoint="index")` beside the blueprint's
/// `@bp.route("/")` gives the page a second name, for `url_for`, and
/// `add_url_rule("/orders/", "orders")` beside `/orders` a second form, so the
/// trailing slash does not count. Where no other route is for its path, such a
/// rule is a route like any other.
fn set_aside_endpoint_rules(candidates: &mut Vec<Candidate>) {
    let (rules, mut left): (Vec<_>, Vec<_>) = std::mem::take(candidates)
        .into_iter()
        .partition(|candidate| candidate.route.dispatch.names_no_view);
    let views = left.len();
    for rule in rules {
        let has_a_view = |view| declared_first::is_the_same(&rule, view);
        if !left[..views].iter().any(has_a_view) {
            left.push(rule);
        }
    }
    *candidates = left;
}

/// Leaves out the routes whose converter does not accept the request (#343),
/// and says whether there were any.
///
/// `/users/me/` is no `<int:pk>/`, so beside `<slug:name>/` it is the slug's. A
/// route that ends in a wildcard is not promoted in this way: it takes all that
/// no other route does, routes that are not seen among them.
fn leave_out_refused(client: &CanonicalRoute, candidates: &mut Vec<Candidate>) -> bool {
    let refused = |candidate: &Candidate| converter_refuses(client, &candidate.route);
    if !candidates.iter().any(refused) {
        return false;
    }
    let wildcard = |candidate: &Candidate| candidate.path == PathCompatibility::WildcardSuffix;
    let mut left = candidates.iter().filter(|c| !refused(c)).peekable();
    if left.peek().is_none() || !left.all(wildcard) {
        candidates.retain(|candidate| !refused(candidate));
    }
    true
}

/// Why this client observation cannot be compared at all.
fn unsupported_reason(client: &CanonicalRoute) -> Option<UnsupportedReason> {
    if client.status == NormalizationStatus::Unsupported {
        return Some(UnsupportedReason::ClientPathNotCanonical);
    }
    // An unknown leading substitution means the path's own length is unknown.
    // Aligning segments against it would be guessing how many segments the
    // prefix expands to. M05 resolves the constant; until then, refuse.
    if client
        .notes
        .contains(&NormalizationNote::TemplatePrefixUnknown)
    {
        return Some(UnsupportedReason::ClientPrefixUnresolved);
    }
    // A call to an absolute host is not evidence about this repository's
    // service. Matching it to a local route would assume a deployment topology
    // no observation supports.
    if client.path.authority.is_some() {
        return Some(UnsupportedReason::ClientTargetsAbsoluteHost);
    }
    // The path was written; the base it is sent on is not known (#218).
    if client.notes.iter().any(|note| {
        matches!(
            note,
            NormalizationNote::AxiosBaseUnresolved
                | NormalizationNote::ClientBaseUnresolved
                | NormalizationNote::WrapperRebases
        )
    }) {
        return Some(UnsupportedReason::ClientPrefixUnresolved);
    }
    None
}

/// How the methods of a request and a route relate; `None` when the route does
/// not serve the request's.
pub(crate) fn methods_of(
    client: &CanonicalRoute,
    route: &CanonicalRoute,
) -> Option<MethodCompatibility> {
    // An omitted Fetch init cannot send a POST. Keep the method undeclared
    // (including the confidence discount) and only exclude impossible routes.
    if client
        .notes
        .contains(&NormalizationNote::FetchWithoutMethod)
        && matches!(&route.methods, Methods::Declared(methods) if !methods.contains(&HttpMethodHint::Get))
    {
        return None;
    }
    let allowed = route.dispatch.allowed.as_ref();
    if allowed.is_some_and(|allowed| allowed.passes_on && is_refused_by(client, allowed)) {
        return None;
    }
    let method = MethodCompatibility::of(&client.methods, &route.methods);
    method.is_possible().then_some(method)
}

/// Whether a route that serves only `allowed` does not serve the request. A
/// method that is not known rules nothing out.
fn is_refused_by(client: &CanonicalRoute, allowed: &Allowed) -> bool {
    match &client.methods {
        Methods::Declared(sent) => sent.iter().all(|method| allowed.refuses(*method)),
        Methods::Unknown => {
            client
                .notes
                .contains(&NormalizationNote::FetchWithoutMethod)
                && allowed.refuses(HttpMethodHint::Get)
        }
    }
}

/// Assesses one client/route pair, or rejects it.
fn assess(client: &CanonicalRoute, route: &CanonicalRoute) -> Option<Candidate> {
    let method = methods_of(client, route)?;
    let (path, mut reasons, static_matches) = compare_paths(client, route);
    if !path.is_possible() {
        return None;
    }
    // The empty path is discriminating by equality: `/` matches only `/`.
    let discriminating = static_matches > 0 || route.path.arity() == 0;
    if !discriminating {
        reasons.push(MatchReason::NoDiscriminatingStaticSegment);
    }

    reasons.insert(
        0,
        match method {
            MethodCompatibility::Exact => MatchReason::MethodExact,
            other => MatchReason::MethodUndeclared(other),
        },
    );
    if client.path.trailing_slash != route.path.trailing_slash {
        reasons.push(MatchReason::TrailingSlashDiffers);
    }
    let mut confidence = confidence_for(path, method);
    if !route.dispatch.prefix_defaults.is_empty() {
        reasons.push(MatchReason::PrefixIsADefault);
        let lowered = Confidence::new(confidence.get() * priors::DEFAULT_PREFIX_FACTOR);
        confidence = lowered.unwrap_or(confidence);
    }

    Some(Candidate {
        route: route.clone(),
        method,
        path,
        reasons,
        confidence,
        discriminating,
    })
}

/// Whether `route` needs an `int` or `uuid` converter to accept a client literal
/// that holds no digit at all.
///
/// Django and Starlette match `int` against `[0-9]+` and Flask against `\d+`,
/// so none of them routes `/api/part/sale-price/` to `<int:pk>/`. Only a
/// literal with no ASCII digit is judged: `5.json` (a `format_suffix_patterns`
/// variant the index does not hold) and `2024-05` (a segment of two
/// converters, read as one) keep the result they had. So does a segment
/// shaped like a path-template placeholder (`{id}`, `:id`, `<id>`): generated
/// API clients send the template and fill it in at run time. A `uuid` has 32
/// digits or more, of which some are letters, so a shorter literal is refused
/// too, and by the same caution only one with no digit in it. Every other
/// converter is preserved, not interpreted.
fn converter_refuses(client: &CanonicalRoute, route: &CanonicalRoute) -> bool {
    client
        .path
        .segments
        .iter()
        .zip(&route.path.segments)
        .any(|pair| match pair {
            (
                Segment::Static { value },
                Segment::Parameter {
                    constraint: Some(converter),
                    ..
                },
            ) => match converter.as_str() {
                "int" => has_no_digit(value),
                "uuid" => has_no_digit(value) && value.len() < 32,
                _ => false,
            },
            _ => false,
        })
}

/// A literal segment that is not empty, with no ASCII digit in it and nothing
/// that may be a placeholder (`{`, `<`, or a leading `:`).
fn has_no_digit(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.bytes().any(|b| b.is_ascii_digit())
        && !segment.contains(['{', '<'])
        && !segment.starts_with(':')
}

/// Compares a client path against a server route path, client-to-server.
///
/// Returns the compatibility, the reasons, and how many static segments were
/// matched — the last being the discriminating evidence.
fn compare_paths(
    client: &CanonicalRoute,
    route: &CanonicalRoute,
) -> (PathCompatibility, Vec<MatchReason>, usize) {
    let client_segments = &client.path.segments;
    let route_segments = &route.path.segments;
    let mut reasons = Vec::new();

    // A trailing wildcard is the only way lengths may differ.
    let wildcard_tail = matches!(route_segments.last(), Some(Segment::Wildcard { .. }));
    if !wildcard_tail && client_segments.len() != route_segments.len() {
        return (PathCompatibility::Incompatible, reasons, 0);
    }
    if wildcard_tail && client_segments.len() < route_segments.len() {
        return (PathCompatibility::Incompatible, reasons, 0);
    }
    // A wildcard anywhere but the tail is not a shape M04 compares; refusing is
    // safer than inventing a rule for it.
    if route_segments
        .iter()
        .take(route_segments.len().saturating_sub(1))
        .any(|s| matches!(s, Segment::Wildcard { .. }))
    {
        return (PathCompatibility::Incompatible, reasons, 0);
    }

    let fixed = if wildcard_tail {
        route_segments.len() - 1
    } else {
        route_segments.len()
    };

    let mut all_static = true;
    let mut bound_parameters = false;
    let mut unknown_client_value = false;
    let mut static_matches = 0_usize;

    for i in 0..fixed {
        match (&client_segments[i], &route_segments[i]) {
            // Both literal: must be identical.
            (Segment::Static { value: c }, Segment::Static { value: s }) => {
                if c != s {
                    return (PathCompatibility::Incompatible, reasons, 0);
                }
                static_matches += 1;
                reasons.push(MatchReason::StaticSegmentsAgree(i));
            }
            // The canonical case: a concrete client value into a declared
            // server parameter.
            (Segment::Static { .. }, Segment::Parameter { .. }) => {
                all_static = false;
                bound_parameters = true;
                reasons.push(MatchReason::ParameterBoundToLiteral(i));
            }
            // An unknown client value into a declared parameter: aligned, but
            // the value itself is not determined.
            (Segment::Dynamic { .. }, Segment::Parameter { .. }) => {
                all_static = false;
                unknown_client_value = true;
                reasons.push(MatchReason::ClientValueUnknown(i));
            }
            // An unknown client value against a server literal. The value could
            // be that literal, or anything else. Possible, never verified.
            (Segment::Dynamic { .. }, Segment::Static { .. }) => {
                all_static = false;
                unknown_client_value = true;
                reasons.push(MatchReason::UnknownValueAgainstLiteral(i));
            }
            // A client cannot declare a parameter or a wildcard: M03 records
            // those only for route declarations. Anything else is a shape M04
            // has no rule for, so it is refused rather than assumed.
            _ => return (PathCompatibility::Incompatible, reasons, 0),
        }
    }

    if wildcard_tail {
        reasons.push(MatchReason::WildcardConsumedSuffix(
            client_segments.len() - fixed,
        ));
        return (PathCompatibility::WildcardSuffix, reasons, static_matches);
    }
    if all_static {
        reasons.clear();
        reasons.push(MatchReason::StaticPathExact);
        return (PathCompatibility::ExactStatic, reasons, static_matches);
    }
    if unknown_client_value {
        return (PathCompatibility::VariableAligned, reasons, static_matches);
    }
    debug_assert!(bound_parameters);
    (PathCompatibility::ParameterBound, reasons, static_matches)
}

/// The prior for a candidate, from its path and method evidence.
fn confidence_for(path: PathCompatibility, method: MethodCompatibility) -> Confidence {
    let base = match path {
        PathCompatibility::ExactStatic => priors::EXACT_ROUTE_AND_METHOD,
        PathCompatibility::ParameterBound => priors::PARAMETER_BOUND,
        PathCompatibility::VariableAligned => priors::VARIABLE_ALIGNED,
        // Incompatible candidates are filtered out before this point; if one
        // ever reached here it must not outrank real evidence, so it shares
        // the weakest prior.
        PathCompatibility::WildcardSuffix | PathCompatibility::Incompatible => {
            priors::WILDCARD_SUFFIX
        }
    };
    if method == MethodCompatibility::Exact {
        return base;
    }
    // Clamped into the unit interval by construction; the factor is < 1.
    Confidence::new(base.get() * priors::UNDECLARED_METHOD_FACTOR).unwrap_or(base)
}

/// Classifies a scored candidate set.
///
/// The ambiguity rule is deliberately blunt: if the strongest candidate does
/// not stand alone at its confidence, the answer is ambiguous. Separating two
/// equally-evidenced routes needs information M04 does not have, and choosing
/// between them on tie-break order would be arbitrary.
fn classify(client: &CanonicalRoute, candidates: &[Candidate]) -> MatchStatus {
    let Some(best) = candidates.first() else {
        return MatchStatus::NoMatch;
    };
    // A route sharing no static segment accepts a whole class of paths, so
    // aligning with it says nothing about this particular call. Real
    // repositories showed why this matters: a single bare catch-all route
    // otherwise becomes a magnet for every client call in the codebase, and a
    // single-segment `/{name}` route swallows every one-segment request.
    if !best.discriminating {
        return MatchStatus::Ambiguous;
    }
    // A candidate that needs an unknown client value to equal a server
    // literal is possible and never established. Being the only such route
    // the index holds is not evidence: the routes it cannot see are exactly
    // the alternatives. On the 2026-10-30 corpus every one of these accepted
    // matches rested on a loop variable, a test parameter or an enum-typed
    // field — Paperless-ngx's `f"/api/{endpoint}/"` over three endpoints
    // matched `/api/token/`. Kept as a candidate, never an edge.
    if best
        .reasons
        .iter()
        .any(|r| matches!(r, MatchReason::UnknownValueAgainstLiteral(_)))
    {
        return MatchStatus::Ambiguous;
    }
    if tied_with_best(client, candidates) > 1 {
        return MatchStatus::Ambiguous;
    }
    if best.path == PathCompatibility::ExactStatic
        && best.method == MethodCompatibility::Exact
        && !best.rests_on_a_default()
    {
        MatchStatus::Exact
    } else {
        MatchStatus::Strong
    }
}

/// Whether the best candidate is served there by a default only, and another is
/// proved to be (#328). One that shares no written segment takes everything and
/// shows nothing, and one whose prefix is not known proves nothing either.
fn proved_rival_of_a_default(candidates: &[Candidate]) -> bool {
    let Some((best, others)) = candidates.split_first() else {
        return false;
    };
    let unknown = NormalizationNote::MountPrefixUnknown;
    best.rests_on_a_default()
        && others.iter().any(|other| {
            other.discriminating
                && !other.rests_on_a_default()
                && !other.route.notes.contains(&unknown)
        })
}

/// How many candidates tie with the best one: equal specificity and equal
/// prior, not counting a route set aside by its trailing-slash twin. The best
/// candidate counts itself, so a lone candidate is `1`.
fn tied_with_best(client: &CanonicalRoute, candidates: &[Candidate]) -> usize {
    let Some(best) = candidates.first() else {
        return 0;
    };
    candidates
        .iter()
        .filter(|c| {
            specificity(c.path) == specificity(best.path)
                && (c.evidence() - best.evidence()).abs() < f32::EPSILON
                && !shadowed_by_slash_twin(client, c, candidates)
        })
        .count()
}

/// Whether `candidate` is set aside by its trailing-slash twin (#200): a
/// candidate declared in the same file, with the same methods and the same
/// segments, whose trailing slash agrees with the client's where this one's
/// does not.
///
/// Starlette, Django and Flask all dispatch `/api/items/` to a route declared
/// with the slash and `/api/items` to one declared without it, and stacking
/// `@router.get("")` on `@router.get("/")` is a common way to serve both. Only
/// routes that differ by nothing but the slash are separated this way: routes
/// in other files may belong to other services, and routes that differ in
/// method or parameter name are different declarations, so they still tie.
/// The slash never adds a candidate; it only orders two that already exist.
fn shadowed_by_slash_twin(
    client: &CanonicalRoute,
    candidate: &Candidate,
    candidates: &[Candidate],
) -> bool {
    candidate.route.path.trailing_slash != client.path.trailing_slash
        && candidates.iter().any(|twin| {
            twin.route.path.trailing_slash == client.path.trailing_slash
                && twin.route.path.segments == candidate.route.path.segments
                && twin.route.methods == candidate.route.methods
                && twin.route.provenance.file == candidate.route.provenance.file
        })
}

/// How specifically a path class pins the request, most specific highest.
///
/// A static path equal at every position beats a parameter that binds a
/// concrete value, which beats an alignment with an unknown value, which beats
/// a wildcard tail. Werkzeug ranks Flask rules this way, and it is the order in
/// which a developer must declare Starlette and Django routes for the static
/// one to be reachable at all. Where they are seen to be declared otherwise,
/// [`declared_first`] decides.
fn specificity(path: PathCompatibility) -> u8 {
    match path {
        PathCompatibility::ExactStatic => 4,
        PathCompatibility::ParameterBound => 3,
        PathCompatibility::VariableAligned => 2,
        PathCompatibility::WildcardSuffix => 1,
        PathCompatibility::Incompatible => 0,
    }
}
