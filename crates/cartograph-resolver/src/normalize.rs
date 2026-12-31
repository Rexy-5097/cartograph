//! The normalisation pipeline.
//!
//! ```text
//! observation → split off scheme/authority/query/fragment
//!             → tokenise path
//!             → classify each segment
//!             → canonical route (+ notes)
//! ```
//!
//! Deterministic and total: every observation produces a result, and one that
//! cannot be canonicalised safely says so via
//! [`NormalizationStatus::Unsupported`] rather than guessing.
//!
//! # The rule that shapes every decision here
//!
//! **Only syntax declares a parameter.** `/orders/123` keeps `123` as a static
//! segment; `/users/alice` keeps `alice`. A segment becomes a parameter only
//! when the source wrote `:id`, `{id}`, `<id>` or `<int:id>` — never because
//! its value looks like an identifier. Inferring otherwise would fabricate
//! structure, and every later stage would inherit the fabrication.

use cartograph_parser::model::{
    HttpCallObservation, HttpMethodHint, RequestContext, RouteDeclarationStyle, RouteObservation,
    SourceLanguage, Span, TemplatePart, UrlObservation,
};

use crate::canonical::{
    CanonicalPath, CanonicalRoute, Methods, NormalizationNote, NormalizationStatus,
    ObservationKind, RouteProvenance, Segment,
};
use crate::dispatch::Dispatch;

/// Canonicalises a backend route declaration.
///
/// Produces a canonical form for **this declaration alone**. It is not
/// compared with anything.
#[must_use]
pub fn normalize_route_declaration(
    observation: &RouteObservation,
    file: &str,
    language: SourceLanguage,
) -> CanonicalRoute {
    // A regex URL conf is never interpreted as structured path syntax.
    let regex_route = observation.style == RouteDeclarationStyle::UrlConfEntry
        && looks_like_regex(&observation.path);

    let provenance = RouteProvenance {
        kind: ObservationKind::RouteDeclaration,
        language,
        file: file.to_owned(),
        span: observation.span,
        raw_path: raw_text(&observation.path),
        handler: observation.handler.clone(),
        // A route declaration is not inside a client function.
        enclosing: None,
    };
    let methods = Methods::from_hints(&observation.methods);

    if regex_route {
        return unsupported(
            provenance,
            methods,
            NormalizationNote::RegexNotInterpreted,
            observation.span,
        );
    }
    canonicalize(
        &observation.path,
        methods,
        provenance,
        ParameterSyntax::Declared,
    )
}

/// Canonicalises a client call site's URL.
///
/// Client URLs carry *values*, not declarations, so route-parameter syntax is
/// not recognised in them: a literal `/orders/:id` fetched by a client is a
/// literal path containing a colon, not a declared parameter. Template
/// substitutions become [`Segment::Dynamic`].
#[must_use]
pub fn normalize_client_call(
    observation: &HttpCallObservation,
    file: &str,
    language: SourceLanguage,
) -> CanonicalRoute {
    let provenance = RouteProvenance {
        kind: ObservationKind::ClientCall,
        language,
        file: file.to_owned(),
        span: observation.span,
        raw_path: raw_text(&observation.url),
        handler: None,
        // What the graph calls it: two classes may each have a `load` (#301).
        enclosing: observation
            .caller
            .clone()
            .or_else(|| observation.enclosing.clone()),
    };
    let methods = observation
        .method_hint
        .map_or(Methods::Unknown, |m| Methods::from_hints(&[m]));

    let composed;
    let url = match &observation.request_context {
        Some(RequestContext::AxiosBase(base) | RequestContext::ClientBase(base)) => {
            composed = match axios_url(base, &observation.url) {
                Some(url) => url,
                None => {
                    return on_unresolved_base(
                        &observation.url,
                        methods,
                        provenance,
                        unresolved_note(observation),
                    );
                }
            };
            &composed
        }
        Some(
            RequestContext::AxiosBaseUnresolved
            | RequestContext::ClientBaseUnresolved
            | RequestContext::WrapperRebases,
        ) => {
            return on_unresolved_base(
                &observation.url,
                methods,
                provenance,
                unresolved_note(observation),
            );
        }
        _ => &observation.url,
    };
    let mut route = canonicalize(url, methods, provenance, ParameterSyntax::Literal);
    if language != SourceLanguage::Python && is_relative_to_the_page(url, &route) {
        route.status = NormalizationStatus::Unsupported;
    }
    if matches!(
        observation.request_context,
        Some(cartograph_parser::model::RequestContext::FetchWithoutMethod)
    ) {
        route.notes.push(NormalizationNote::FetchWithoutMethod);
    }
    if matches!(
        observation.request_context,
        Some(RequestContext::AxiosBase(_))
    ) {
        route.notes.push(NormalizationNote::AxiosBaseComposed);
    }
    if matches!(
        observation.request_context,
        Some(RequestContext::ClientBase(_))
    ) {
        route.notes.push(NormalizationNote::ClientBaseComposed);
    }
    if observation.request_context == Some(RequestContext::SenderUnknown) {
        route.notes.push(NormalizationNote::SenderUnknown);
    }
    route
}

/// Whose base is not known: axios's, another client's, or the project's own.
fn unresolved_note(observation: &HttpCallObservation) -> NormalizationNote {
    match observation.request_context {
        Some(RequestContext::ClientBase(_) | RequestContext::ClientBaseUnresolved) => {
            NormalizationNote::ClientBaseUnresolved
        }
        Some(RequestContext::WrapperRebases) => NormalizationNote::WrapperRebases,
        _ => NormalizationNote::AxiosBaseUnresolved,
    }
}

/// A request whose client's base is not known, or does not compose with what
/// the call wrote, keeps the path it wrote behind an unknown prefix (#218).
///
/// The path was written; only what precedes it is unknown. So it reads as
/// `${baseURL}/api/orders` would — `/{*}/api/orders`, partial — and is refused
/// for its unknown prefix, as `normalize` and `match` both say. Emptying it
/// printed `GET /`, a path the code never wrote, and named the wrong refusal.
/// A URL that is itself not canonical (an expression, no path, a dot
/// segment), names its own host, or already starts unknown keeps its own
/// reading: no prefix is added to it.
fn on_unresolved_base(
    url: &UrlObservation,
    methods: Methods,
    provenance: RouteProvenance,
    note: NormalizationNote,
) -> CanonicalRoute {
    let mut route = canonicalize(url, methods, provenance, ParameterSyntax::Literal);
    if route.status != NormalizationStatus::Unsupported
        && route.path.authority.is_none()
        && !route
            .notes
            .contains(&NormalizationNote::TemplatePrefixUnknown)
    {
        route.path.segments.insert(
            0,
            Segment::Dynamic {
                source: "baseURL".to_owned(),
            },
        );
        route.status = NormalizationStatus::Partial;
    }
    route.notes.push(note);
    route
}

fn axios_url(base: &str, url: &UrlObservation) -> Option<UrlObservation> {
    let mut joined = url.clone();
    let head = match &mut joined {
        UrlObservation::Literal { value } => value,
        UrlObservation::Template { parts } => {
            let TemplatePart::Text { value } = parts.first_mut()? else {
                return None;
            };
            value
        }
        UrlObservation::Dynamic { .. } => return None,
    };
    // The root: nothing the call wrote changes where the path starts.
    if base.is_empty() && !head.starts_with(['/', '\\']) {
        head.insert(0, '/');
        return Some(joined);
    }
    if head.starts_with("//")
        || head.contains([':', '\\'])
        || head.split('/').any(|s| matches!(s, "." | ".."))
    {
        return None;
    }
    *head = format!(
        "{}/{}",
        base.trim_end_matches('/'),
        head.trim_start_matches('/')
    );
    Some(joined)
}

/// Whether route-parameter syntax should be recognised in a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParameterSyntax {
    /// A route declaration: `:id`, `{id}`, `<int:id>` declare parameters.
    Declared,
    /// A client URL: those forms are literal text, because a client supplies
    /// values rather than declaring what it accepts.
    Literal,
}

fn canonicalize(
    url: &UrlObservation,
    methods: Methods,
    provenance: RouteProvenance,
    syntax: ParameterSyntax,
) -> CanonicalRoute {
    let span = provenance.span;
    match url {
        UrlObservation::Literal { value } => {
            let (path, mut notes) = parse_path(value, syntax);
            let status = if syntax == ParameterSyntax::Literal
                && (has_no_path(value) || has_unresolved_dot_segment(&path))
            {
                NormalizationStatus::Unsupported
            } else if path.segments.iter().any(Segment::is_variable)
                && syntax == ParameterSyntax::Literal
            {
                NormalizationStatus::Partial
            } else {
                NormalizationStatus::Exact
            };
            notes.dedup();
            CanonicalRoute {
                path,
                methods,
                status,
                notes,
                provenance,
                dispatch: Dispatch::default(),
            }
        }
        UrlObservation::Template { parts } => {
            canonicalize_template(parts, methods, provenance, syntax)
        }
        UrlObservation::Dynamic { .. } => unsupported(
            provenance,
            methods,
            NormalizationNote::DynamicPathNotInterpreted,
            span,
        ),
    }
}

/// Canonicalises a template by walking its parts, keeping substitutions
/// unevaluated.
///
/// The text between substitutions is tokenised normally; each substitution
/// becomes exactly one [`Segment::Dynamic`] when it occupies a whole segment.
/// A substitution glued to adjacent text (`` /v{ver}/orders ``) makes that
/// segment's value unknown, so the whole segment becomes `Dynamic` — a partial
/// result, never an invented value.
/// Stands in for a substitution while the assembled path is tokenised, so
/// slash handling lives in exactly one place. A NUL cannot occur in real
/// source text, so it can never collide with a genuine segment.
const PLACEHOLDER: char = '\u{0}';

fn canonicalize_template(
    parts: &[TemplatePart],
    methods: Methods,
    provenance: RouteProvenance,
    syntax: ParameterSyntax,
) -> CanonicalRoute {
    let mut notes = vec![NormalizationNote::TemplateSubstitutionUnresolved];

    // A leading substitution means the path's own prefix is unknown — the
    // result describes a suffix. `${BASE}/orders` is not `/orders`.
    if matches!(parts.first(), Some(TemplatePart::Expression { .. })) {
        notes.push(NormalizationNote::TemplatePrefixUnknown);
    }

    // Build a placeholder-bearing string, then tokenise once.
    let mut assembled = String::new();
    let mut expressions: Vec<String> = Vec::new();
    for part in parts {
        match part {
            TemplatePart::Text { value } => assembled.push_str(value),
            TemplatePart::Expression { source, .. } => {
                assembled.push(PLACEHOLDER);
                expressions.push(source.clone());
            }
        }
    }

    let (mut path, parse_notes) = parse_path(&assembled, syntax);
    notes.extend(parse_notes);

    let mut next = expressions.into_iter();
    // A substitution in the host precedes the path's in source order. Name it
    // as written, and consume it here, so each path segment below keeps the
    // source of its own substitution rather than the host's.
    if let Some(authority) = path.authority.as_mut() {
        if authority.contains(PLACEHOLDER) {
            let mut named = String::with_capacity(authority.len());
            for c in authority.chars() {
                if c == PLACEHOLDER {
                    named.push_str("${");
                    named.push_str(&next.next().unwrap_or_default());
                    named.push('}');
                } else {
                    named.push(c);
                }
            }
            *authority = named;
        }
    }

    // Any segment containing a placeholder has an unknown value.
    for segment in &mut path.segments {
        if let Segment::Static { value } = segment {
            let count = value.matches(PLACEHOLDER).count();
            if count > 0 {
                let sources: Vec<String> = (0..count).filter_map(|_| next.next()).collect();
                *segment = Segment::Dynamic {
                    source: sources.join(", "),
                };
            }
        }
    }

    notes.dedup();
    // An unknown prefix keeps its own refusal: what the dots climb out of is
    // not known either way.
    let status = if syntax == ParameterSyntax::Literal
        && (has_no_path(&assembled)
            || (!notes.contains(&NormalizationNote::TemplatePrefixUnknown)
                && has_unresolved_dot_segment(&path)))
    {
        NormalizationStatus::Unsupported
    } else {
        NormalizationStatus::Partial
    };
    CanonicalRoute {
        path,
        methods,
        status,
        notes,
        provenance,
        dispatch: Dispatch::default(),
    }
}

/// Whether a client URL has no path at all: empty, or only a query or a
/// fragment (`''`, `?page=2`, `#top`).
///
/// Such a URL is resolved against the page that issues it — `?page=2` from
/// `/orders/` requests `/orders/?page=2` — and which page that is, is not in
/// the source. Splitting off the query leaves zero segments, which is the
/// root path `/`, so without this check the call would be joined to a root
/// route it never reaches (#219). It is refused instead. A route
/// declaration's empty path is the router's root and is never asked this.
fn has_no_path(raw: &str) -> bool {
    raw.split(['?', '#']).next() == Some("")
}

/// Whether a client URL on this service has a `.` or `..` segment that the
/// client would resolve before sending it.
///
/// `./orders` and `../orders` resolve against the page that issues them, and
/// `/a/../orders` to `/orders`; compared as written, the dots were a segment
/// that a route such as `/{tenant}/orders` bound to its parameter. They are
/// refused rather than resolved, as a query-only URL is. A URL naming a host
/// keeps its own refusal, `ClientTargetsAbsoluteHost`.
fn has_unresolved_dot_segment(path: &CanonicalPath) -> bool {
    path.authority.is_none() && path.has_dot_segment()
}

/// Whether a client URL is written without a leading `/`: `orders`,
/// `api/orders/${id}`.
///
/// It resolves against the page that issues it, as `./orders` does: from
/// `/shop/cart` it requests `/shop/orders`. Read as `/orders` it was joined to
/// a route the call reaches only from a page at the root (#265). Asked once
/// the client's base is in front, and not when that base is unknown: `orders`
/// on an instance with a `baseURL` is a path below it.
///
/// Python has no page. `requests` sends no such URL, and an in-process client
/// (Starlette's `TestClient`, Flask's) serves it from the root, so there it is
/// read as `/orders`.
fn is_relative_to_the_page(url: &UrlObservation, route: &CanonicalRoute) -> bool {
    let head = match url {
        UrlObservation::Literal { value } => value,
        // An unknown prefix has its own refusal. An empty text decides
        // nothing: what follows it does.
        UrlObservation::Template { parts } => {
            let written = parts
                .iter()
                .find(|p| !matches!(p, TemplatePart::Text { value } if value.is_empty()));
            match written {
                Some(TemplatePart::Text { value }) => value,
                _ => return false,
            }
        }
        UrlObservation::Dynamic { .. } => return false,
    };
    route.path.authority.is_none() && !head.starts_with('/')
}

/// Splits a raw path into its canonical parts.
fn parse_path(raw: &str, syntax: ParameterSyntax) -> (CanonicalPath, Vec<NormalizationNote>) {
    let mut notes = Vec::new();
    let mut rest = raw;

    // Scheme and authority, if this is an absolute URL.
    let (scheme, authority) = match split_authority(rest) {
        Some((scheme, authority, remainder)) => {
            notes.push(NormalizationNote::AuthoritySeparated);
            rest = remainder;
            (Some(scheme), Some(authority))
        }
        None => match split_network_path(rest).filter(|_| syntax == ParameterSyntax::Literal) {
            Some((authority, remainder)) => {
                notes.push(NormalizationNote::AuthoritySeparated);
                rest = remainder;
                (None, Some(authority))
            }
            None => (None, None),
        },
    };

    // Fragment, then query — in that order, since a fragment may contain `?`.
    let fragment = match rest.split_once('#') {
        Some((before, frag)) => {
            notes.push(NormalizationNote::FragmentSeparated);
            rest = before;
            Some(frag.to_owned())
        }
        None => None,
    };
    let query = match rest.split_once('?') {
        Some((before, q)) => {
            notes.push(NormalizationNote::QuerySeparated);
            rest = before;
            Some(q.to_owned())
        }
        None => None,
    };

    let trailing_slash = rest.len() > 1 && rest.ends_with('/');

    let raw_segments: Vec<&str> = rest.split('/').collect();
    let non_empty: Vec<&str> = raw_segments
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect();
    // `split` on a path with a leading and/or trailing slash always yields
    // empty edge elements; only *interior* empties indicate `//`.
    let interior_empties = raw_segments
        .iter()
        .enumerate()
        .filter(|(i, s)| s.is_empty() && *i != 0 && *i != raw_segments.len() - 1)
        .count();
    if interior_empties > 0 {
        notes.push(NormalizationNote::EmptySegmentsDropped);
    }

    let segments = non_empty
        .into_iter()
        .map(|s| classify_segment(s, syntax))
        .collect();

    (
        CanonicalPath {
            segments,
            trailing_slash,
            scheme,
            authority,
            query,
            fragment,
        },
        notes,
    )
}

/// Splits `scheme://authority/rest`, if present.
fn split_authority(raw: &str) -> Option<(String, String, &str)> {
    let (scheme, after) = raw.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return None;
    }
    let (authority, rest) = match after.find('/') {
        Some(i) => (&after[..i], &after[i..]),
        None => (after, ""),
    };
    Some((scheme.to_ascii_lowercase(), authority.to_owned(), rest))
}

/// Splits a network-path reference, `//authority/rest`, if present.
///
/// A client URL that begins with two slashes keeps the issuing page's scheme
/// but names its own host: from `https://app.example/`, `//two.example/orders`
/// requests `https://two.example/orders` (RFC 3986 §4.2). Read as a path, the
/// host became a first segment that a parameter route such as
/// `/{tenant}/orders` accepted (#176). Against an http(s) page a browser
/// reads `\` as `/` and skips any run of them before the host (WHATWG URL),
/// so `///host`, `/\host` and `\\host` name a host too.
///
/// Only client URLs are read this way: a route declaration is a path its own
/// router serves, never a reference to another host.
fn split_network_path(raw: &str) -> Option<(String, &str)> {
    let is_slash = |c: char| c == '/' || c == '\\';
    let mut leading = raw.chars();
    if !(leading.next().is_some_and(is_slash) && leading.next().is_some_and(is_slash)) {
        return None;
    }
    let after = raw.trim_start_matches(is_slash);
    let end = after.find(['/', '\\', '?', '#']).unwrap_or(after.len());
    Some((after[..end].to_owned(), &after[end..]))
}

/// Classifies one segment.
///
/// Percent-encoding is preserved rather than decoded: `%2F` is an encoded
/// slash, and decoding it would invent a segment boundary that the source did
/// not contain.
fn classify_segment(segment: &str, syntax: ParameterSyntax) -> Segment {
    if syntax == ParameterSyntax::Literal {
        // A client URL supplies values; parameter syntax in it is just text.
        return Segment::Static {
            value: segment.to_owned(),
        };
    }

    // `*` / `**` catch-alls.
    if segment == "*" || segment == "**" {
        return Segment::Wildcard { name: None };
    }

    // `{id}` — FastAPI, and `{id:path}` for catch-alls.
    if let Some(inner) = strip_pair(segment, '{', '}') {
        let (name, constraint) = split_converter(inner, ConverterOrder::NameFirst);
        if constraint.as_deref() == Some("path") {
            return Segment::Wildcard { name: name.clone() };
        }
        return Segment::Parameter { name, constraint };
    }

    // `<id>`, `<int:id>`, `<path:rest>` — Flask and Django converters.
    if let Some(inner) = strip_pair(segment, '<', '>') {
        let (name, constraint) = split_converter(inner, ConverterOrder::ConverterFirst);
        if constraint.as_deref() == Some("path") {
            return Segment::Wildcard { name: name.clone() };
        }
        return Segment::Parameter { name, constraint };
    }

    // `:id` — Express and friends. A bare `:` is not a parameter.
    if let Some(name) = segment.strip_prefix(':') {
        if !name.is_empty() {
            return Segment::Parameter {
                name: Some(name.to_owned()),
                constraint: None,
            };
        }
    }

    Segment::Static {
        value: segment.to_owned(),
    }
}

/// Which side of `converter:name` the converter sits on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConverterOrder {
    /// `{name:converter}` — FastAPI/Starlette.
    NameFirst,
    /// `<converter:name>` — Flask/Django.
    ConverterFirst,
}

fn split_converter(inner: &str, order: ConverterOrder) -> (Option<String>, Option<String>) {
    let named = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    match inner.split_once(':') {
        Some((left, right)) => match order {
            ConverterOrder::NameFirst => (named(left), named(right)),
            ConverterOrder::ConverterFirst => (named(right), named(left)),
        },
        None => (named(inner), None),
    }
}

fn strip_pair(segment: &str, open: char, close: char) -> Option<&str> {
    segment
        .strip_prefix(open)
        .and_then(|s| s.strip_suffix(close))
}

/// Does a Django URL-conf pattern look like a regular expression?
///
/// Deliberately generous: anything carrying regex metacharacters is treated as
/// regex and left uninterpreted. Building a regex-to-route compiler is out of
/// scope, and a wrong structural reading of a pattern is worse than none.
fn looks_like_regex(url: &UrlObservation) -> bool {
    let text = match url {
        UrlObservation::Literal { value } => value.as_str(),
        _ => return false,
    };
    text.contains(['^', '$', '\\', '[', ']', '+', '?', '(', ')'])
}

fn unsupported(
    provenance: RouteProvenance,
    methods: Methods,
    note: NormalizationNote,
    _span: Span,
) -> CanonicalRoute {
    CanonicalRoute {
        path: CanonicalPath {
            segments: Vec::new(),
            trailing_slash: false,
            scheme: None,
            authority: None,
            query: None,
            fragment: None,
        },
        methods,
        status: NormalizationStatus::Unsupported,
        notes: vec![note],
        provenance,
        dispatch: Dispatch::default(),
    }
}

fn raw_text(url: &UrlObservation) -> String {
    match url {
        UrlObservation::Literal { value } => value.clone(),
        UrlObservation::Dynamic { source } => source.clone(),
        UrlObservation::Template { parts } => parts
            .iter()
            .map(|p| match p {
                TemplatePart::Text { value } => value.clone(),
                TemplatePart::Expression { source, .. } => format!("${{{source}}}"),
            })
            .collect(),
    }
}

/// Normalises a method name to a hint, or `None` when it names no known method.
///
/// Case-insensitive: `get`, `GET` and `Get` are the same method. An unknown
/// name yields `None` rather than a default (RULE 009).
#[must_use]
pub fn normalize_method(name: &str) -> Option<HttpMethodHint> {
    HttpMethodHint::from_name(name)
}
