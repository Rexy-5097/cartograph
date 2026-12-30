//! The route that takes a request because it is declared first (issue #343).
//!
//! `@app.get("/users/{user_id}")` in front of `@app.get("/users/me")` serves
//! `/users/me` in `FastAPI`, and `path("users/<str:name>/", …)` in front of
//! `path("users/me/", …)` serves it in Django. By its path alone the second is
//! the better match, which is how Flask chooses, so the order decides only where
//! it is known and the first route is certain to take the request.

use cartograph_parser::model::HttpMethodHint;

use crate::canonical::{CanonicalRoute, Methods, NormalizationNote, Segment};
use crate::dispatch::Choice;
use crate::matching::{Candidate, MatchReason, MethodCompatibility, PathCompatibility};

/// Puts the route that takes the request first in front of `candidates`, which
/// are ranked, and says whether there is one. The others then have no part in
/// the answer.
pub(crate) fn put_in_front(client: &CanonicalRoute, candidates: &mut [Candidate]) -> bool {
    if candidates.len() < 2 || !is_written_out(client) {
        return false;
    }
    let first = (0..candidates.len())
        .filter(|&at| takes(client, &candidates[at]))
        .find(|&at| {
            let others = candidates.iter().enumerate().filter(|(i, _)| *i != at);
            others.map(|(_, other)| other).all(|other| {
                is_before(&candidates[at], other) && !is_the_same(&candidates[at], other)
            })
        });
    let Some(first) = first else { return false };
    candidates[..=first].rotate_right(1);
    candidates[0].reasons.push(MatchReason::DeclaredFirst);
    true
}

/// Whether each part of the path is known, and none stands for a value that is
/// filled in later, as `{id}` does in a generated client.
fn is_written_out(client: &CanonicalRoute) -> bool {
    client.path.segments.iter().all(|segment| match segment {
        Segment::Static { value } => !value.contains(['{', '<']) && !value.starts_with(':'),
        _ => false,
    })
}

fn is_before(one: &Candidate, other: &Candidate) -> bool {
    match (&one.route.dispatch.place, &other.route.dispatch.place) {
        (Some(one), Some(other)) => one.is_before(other) == Some(true),
        _ => false,
    }
}

/// Whether the two are declared for the same paths. Of two such routes one is
/// never reached, so they are likelier the two branches of an `if`.
pub(crate) fn is_the_same(one: &Candidate, other: &Candidate) -> bool {
    let (one, other) = (&one.route.path.segments, &other.route.path.segments);
    one.len() == other.len()
        && one.iter().zip(other).all(|pair| match pair {
            (
                Segment::Parameter { constraint: a, .. },
                Segment::Parameter { constraint: b, .. },
            ) => a == b,
            (Segment::Wildcard { .. }, Segment::Wildcard { .. }) => true,
            (one, other) => one == other,
        })
}

/// Whether `candidate` is certain to take the request when it is asked, by a
/// parameter or a wildcard. A route in `if settings.DEBUG:` may not be there.
fn takes(client: &CanonicalRoute, candidate: &Candidate) -> bool {
    let route = &candidate.route;
    let wildcard = candidate.path == PathCompatibility::WildcardSuffix;
    let by_method = match route.dispatch.place.as_ref().map(|place| place.choice) {
        Some(Choice::FirstPath) => true,
        Some(Choice::FirstDeclared) => {
            candidate.method == MethodCompatibility::Exact || is_a_get(client, candidate)
        }
        _ => false,
    };
    let slash = route.path.trailing_slash == client.path.trailing_slash
        || wildcard && !route.path.trailing_slash;
    let parameters = client.path.segments.iter().zip(&route.path.segments);
    by_method
        && slash
        && !route.dispatch.is_conditional
        && (wildcard || candidate.path == PathCompatibility::ParameterBound)
        && parameters.into_iter().all(|pair| match pair {
            (Segment::Static { value }, Segment::Parameter { constraint, .. }) => {
                accepts(constraint.as_deref(), value)
            }
            _ => true,
        })
}

/// Whether the request is a `fetch` given only an address, which can only send
/// `GET`, and the route states that it serves it.
fn is_a_get(client: &CanonicalRoute, candidate: &Candidate) -> bool {
    let methods = &candidate.route.methods;
    client
        .notes
        .contains(&NormalizationNote::FetchWithoutMethod)
        && matches!(methods, Methods::Declared(served) if served.contains(&HttpMethodHint::Get))
}

/// Whether a converter is certain to accept `value`.
fn accepts(converter: Option<&str>, value: &str) -> bool {
    let all = |is: fn(&u8) -> bool| !value.is_empty() && value.as_bytes().iter().all(is);
    match converter {
        None | Some("str" | "string") => !value.is_empty(),
        Some("int") => all(u8::is_ascii_digit),
        Some("slug") => all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        _ => false,
    }
}
