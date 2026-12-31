//! A route whose path is not read, and the requests it may take (issue #323).
//!
//! `re_path(r"^api/orders/(?:stats|summary)/$", …)` in front of
//! `path("api/orders/<str:number>/", …)` serves `/api/orders/stats/`. Such a
//! route is no candidate, since what it serves is not known, but linking the
//! request to the one behind it would be wrong. So the last question before a
//! link is whether one of these takes the request first.
//!
//! One unread route must not take the links of a whole project away. Where it is
//! not certain that it takes the request, it counts only when what is written of
//! its path says as much of the request as the route that would be linked does.

use crate::canonical::{CanonicalRoute, Segment};
use crate::dispatch::Written;
use crate::matching::{Candidate, MatchReason, PathCompatibility, methods_of};
use crate::pattern::{self, Pattern};

/// Values an unknown part of a request may have: an id, a year, a word, a
/// code, a slug, and the ids of `MongoDB` and `uuid`.
const PROBES: [&str; 7] = [
    "1",
    "2024",
    "abc",
    "ABC",
    "a-b-1",
    "5f0a1b2c3d4e5f6071829304",
    "123e4567-e89b-12d3-a456-426614174000",
];

/// A route whose path is not read.
#[derive(Debug)]
pub(crate) struct UnreadRoute {
    route: CanonicalRoute,
    /// What it is served under.
    mount: String,
    /// The pattern, when it is one that can be tested.
    pattern: Option<Pattern>,
    /// The text every path it serves starts with.
    lead: String,
}

impl UnreadRoute {
    /// `None` for a route that is read.
    pub(crate) fn of(route: &CanonicalRoute) -> Option<Self> {
        let unread = route.dispatch.unread.as_ref()?;
        let (pattern, lead) = match &unread.written {
            Written::Regex(regex) => (Pattern::read(regex), pattern::lead(regex)),
            Written::Partly(lead) => (None, lead.clone()),
        };
        let mount = rooted(&unread.mount);
        Some(Self {
            lead: rooted(&format!("{}{lead}", unread.mount)),
            route: route.clone(),
            mount,
            pattern,
        })
    }

    /// Whether it serves `path`; `None` when that is not known.
    fn takes(&self, path: &str) -> Option<bool> {
        match (&self.pattern, path.strip_prefix(&self.mount)) {
            (_, None) => Some(false),
            (Some(pattern), Some(rest)) => pattern.fits(rest),
            (None, Some(_)) => None,
        }
    }
}

/// `path` with one slash in front, as a request has it.
fn rooted(path: &str) -> String {
    format!("/{}", path.trim_start_matches('/'))
}

/// The unread route that may take the request before `best` does.
pub(crate) fn taken_by<'r>(
    client: &CanonicalRoute,
    best: &Candidate,
    unread: &'r [UnreadRoute],
) -> Option<&'r CanonicalRoute> {
    if unread.is_empty() {
        return None;
    }
    let paths = paths_of(client, best);
    unread
        .iter()
        .find(|other| may_take(client, best, other, &paths))
        .map(|other| &other.route)
}

fn may_take(
    client: &CanonicalRoute,
    best: &Candidate,
    other: &UnreadRoute,
    paths: &[String],
) -> bool {
    let (ours, theirs) = (&best.route, &other.route);
    // Every path it serves starts with the lead, and that is quickly said.
    if !paths.iter().any(|path| path.starts_with(&other.lead))
        || theirs.dispatch.in_tests && !ours.dispatch.in_tests
        || methods_of(client, theirs).is_none()
        // Its own prefix is only a default, and may put it elsewhere (#328).
        || !theirs.dispatch.prefix_defaults.is_empty() && !best.rests_on_a_default()
        || same_handler(ours, theirs)
    {
        return false;
    }
    let order = match (&ours.dispatch.place, &theirs.dispatch.place) {
        (Some(ours), Some(theirs)) if ours.is_apart_from(theirs) => return false,
        (Some(ours), Some(theirs)) => ours.is_before(theirs),
        _ => None,
    };
    if order == Some(true) {
        return false;
    }
    let answers: Vec<_> = paths.iter().map(|path| other.takes(path)).collect();
    if answers.contains(&Some(true)) {
        order == Some(false) || says_as_much(client, best, &other.lead)
    } else {
        answers.contains(&None) && says_as_much(client, best, &other.lead)
    }
}

/// Whether the two end at the same function, so that it does not matter which
/// of them is taken.
fn same_handler(ours: &CanonicalRoute, theirs: &CanonicalRoute) -> bool {
    ours.provenance.handler.is_some()
        && ours.provenance.handler == theirs.provenance.handler
        && ours.provenance.file == theirs.provenance.file
}

/// Whether `lead` says as much of the request as `best` does: it covers at
/// least the segments written in both, and what follows it is no number, which
/// a parameter is far likelier to be meant for.
fn says_as_much(client: &CanonicalRoute, best: &Candidate, lead: &str) -> bool {
    let bound = matches!(
        best.path,
        PathCompatibility::ParameterBound | PathCompatibility::WildcardSuffix
    );
    let Some(path) = written(client).filter(|_| bound) else {
        return false;
    };
    let Some(rest) = path.strip_prefix(lead) else {
        return false;
    };
    let covered = lead.matches('/').count() - 1;
    let agree = |reason: &&MatchReason| matches!(reason, MatchReason::StaticSegmentsAgree(_));
    covered >= best.reasons.iter().filter(agree).count()
        && !rest.bytes().any(|b| b.is_ascii_digit())
}

/// The path of a request that is written in full.
fn written(client: &CanonicalRoute) -> Option<String> {
    let known = client.path.segments.iter().all(Segment::is_static);
    known.then(|| path_with(client, ""))
}

/// The paths the request may be for: as it is sent and, since Django adds a
/// slash that is missing, with the one of the route it would be linked to. One
/// for each probe when a part of it is not known.
fn paths_of(client: &CanonicalRoute, best: &Candidate) -> Vec<String> {
    let mut paths: Vec<String> = match written(client) {
        Some(path) => vec![path],
        None => PROBES
            .iter()
            .map(|probe| path_with(client, probe))
            .collect(),
    };
    if best.route.path.trailing_slash && !client.path.trailing_slash {
        let slashed: Vec<_> = paths.iter().map(|path| format!("{path}/")).collect();
        paths.extend(slashed);
    }
    paths
}

/// The path of the request with `value` for each part that is not known.
fn path_with(client: &CanonicalRoute, value: &str) -> String {
    let mut path = String::new();
    for segment in &client.path.segments {
        path.push('/');
        path.push_str(match segment {
            Segment::Static { value } => value,
            _ => value,
        });
    }
    if client.path.trailing_slash || path.is_empty() {
        path.push('/');
    }
    path
}
