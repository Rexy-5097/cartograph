//! Client URLs whose target is not a path on this service: network-path
//! references (`//host/path`, #176) and page-relative references with no path
//! at all (`?page=2`, `#top`, `''`, #219).
//!
//! Both used to canonicalise to an ordinary local path and be joined to a
//! route the request never reaches. Every test here asserts a refusal, or
//! that a neighbouring form which *is* a local path still matches.

use cartograph_parser::model::{
    HttpCallObservation, HttpMethodHint, RequestContext, RouteDeclarationStyle, RouteObservation,
    SourceLanguage, Span, TemplatePart, UrlObservation,
};
use cartograph_resolver::{
    CanonicalRoute, MatchResult, MatchStatus, NormalizationNote, NormalizationStatus, RouteIndex,
    Segment, UnsupportedReason, match_client, normalize_client_call, normalize_route_declaration,
};

fn span() -> Span {
    Span {
        start_line: 1,
        start_column: 1,
        end_line: 1,
        end_column: 2,
    }
}

fn declaration(path: &str, style: RouteDeclarationStyle, handler: &str) -> CanonicalRoute {
    normalize_route_declaration(
        &RouteObservation {
            receiver: None,
            style,
            methods: vec![HttpMethodHint::Get],
            path: UrlObservation::Literal {
                value: path.to_owned(),
            },
            handler: Some(handler.to_owned()),
            span: span(),
        },
        "api/routes.py",
        SourceLanguage::Python,
    )
}

/// Every local route a wrongly rooted call could land on: the root, a static
/// path, and an all-parameter prefix that accepts any first segment.
fn backend() -> RouteIndex {
    RouteIndex::build([
        declaration("", RouteDeclarationStyle::UrlConfEntry, "views.index"),
        declaration("/orders", RouteDeclarationStyle::VerbDecorator, "orders"),
        declaration(
            "/{tenant}/orders",
            RouteDeclarationStyle::VerbDecorator,
            "tenant_orders",
        ),
    ])
}

fn observe(url: UrlObservation, context: Option<RequestContext>) -> CanonicalRoute {
    normalize_client_call(
        &HttpCallObservation {
            request_context: context,
            enclosing: None,
            caller: None,
            callee: "fetch".into(),
            method_hint: Some(HttpMethodHint::Get),
            url,
            span: span(),
        },
        "web/client.ts",
        SourceLanguage::TypeScript,
    )
}

fn literal(url: &str) -> CanonicalRoute {
    observe(
        UrlObservation::Literal {
            value: url.to_owned(),
        },
        None,
    )
}

fn template(parts: Vec<TemplatePart>) -> CanonicalRoute {
    observe(UrlObservation::Template { parts }, None)
}

fn text(value: &str) -> TemplatePart {
    TemplatePart::Text {
        value: value.to_owned(),
    }
}

fn expr(source: &str) -> TemplatePart {
    TemplatePart::Expression {
        source: source.to_owned(),
        span: span(),
    }
}

fn statics(route: &CanonicalRoute) -> Vec<String> {
    route
        .path
        .segments
        .iter()
        .map(|s| match s {
            Segment::Static { value } => value.clone(),
            Segment::Dynamic { source } => format!("<{source}>"),
            other => format!("{other:?}"),
        })
        .collect()
}

fn assert_refused(result: &MatchResult, reason: UnsupportedReason, url: &str) {
    assert_eq!(result.status, MatchStatus::Unsupported, "{url}: {result:?}");
    assert_eq!(result.unsupported_reason, Some(reason), "{url}");
    assert!(result.accepted().is_none(), "{url}");
    assert!(result.candidates.is_empty(), "{url}: {result:?}");
}

// ── #176: network-path references name another host ────────────────

#[test]
fn the_issue_176_reproduction_is_refused_as_another_host() {
    let client = literal("//two.example/orders");
    assert_eq!(client.path.scheme, None);
    assert_eq!(client.path.authority.as_deref(), Some("two.example"));
    assert_eq!(statics(&client), ["orders"]);
    assert!(
        client
            .notes
            .contains(&NormalizationNote::AuthoritySeparated)
    );
    assert_eq!(client.to_string(), "GET //two.example/orders");

    let result = match_client(&client, &backend());
    assert_refused(
        &result,
        UnsupportedReason::ClientTargetsAbsoluteHost,
        "//two.example/orders",
    );
}

#[test]
fn every_slash_spelling_of_a_network_path_is_refused() {
    // A browser resolving against an http(s) page reads `\` as `/` and skips
    // any run of them before the host (WHATWG URL, "special authority ignore
    // slashes" state).
    for url in [
        "//two.example/orders",
        "///two.example/orders",
        "/\\two.example/orders",
        "\\/two.example/orders",
        "\\\\two.example/orders",
        "//two.example",
        "//two.example?page=2",
        "//two.example#top",
        "//localhost:8000/orders",
    ] {
        let client = literal(url);
        assert!(client.path.authority.is_some(), "{url}: {client:?}");
        assert_refused(
            &match_client(&client, &backend()),
            UnsupportedReason::ClientTargetsAbsoluteHost,
            url,
        );
    }
}

#[test]
fn a_network_path_keeps_its_host_out_of_the_path() {
    let client = literal("//localhost:8000/api/orders/?page=2#top");
    assert_eq!(client.path.authority.as_deref(), Some("localhost:8000"));
    assert_eq!(statics(&client), ["api", "orders"]);
    assert!(client.path.trailing_slash);
    assert_eq!(client.path.query.as_deref(), Some("page=2"));
    assert_eq!(client.path.fragment.as_deref(), Some("top"));
}

#[test]
fn a_templated_network_path_is_refused_and_names_its_host_expression() {
    let client = template(vec![text("//"), expr("host"), text("/orders/"), expr("id")]);
    assert_eq!(client.path.authority.as_deref(), Some("${host}"));
    // The path's own substitution keeps its own source: the host's
    // substitution is not shifted onto it.
    assert_eq!(statics(&client), ["orders", "<id>"]);
    assert!(!client.to_string().contains('\u{0}'), "{client}");
    assert_refused(
        &match_client(&client, &backend()),
        UnsupportedReason::ClientTargetsAbsoluteHost,
        "//${host}/orders/${id}",
    );
}

#[test]
fn an_absolute_templated_host_keeps_substitutions_aligned() {
    let client = template(vec![
        text("https://"),
        expr("host"),
        text("/orders/"),
        expr("id"),
    ]);
    assert_eq!(client.path.authority.as_deref(), Some("${host}"));
    assert_eq!(statics(&client), ["orders", "<id>"]);
    assert_eq!(
        match_client(&client, &backend()).unsupported_reason,
        Some(UnsupportedReason::ClientTargetsAbsoluteHost)
    );
}

#[test]
fn a_rooted_path_with_an_interior_double_slash_is_still_local() {
    // Only a *leading* pair of slashes introduces a host.
    let client = literal("/api//orders");
    assert_eq!(client.path.authority, None);
    assert_eq!(statics(&client), ["api", "orders"]);
    assert!(
        client
            .notes
            .contains(&NormalizationNote::EmptySegmentsDropped)
    );
}

#[test]
fn a_route_declaration_with_leading_slashes_is_not_a_host() {
    // A declaration is a path a router serves, never a URL to another host.
    let route = declaration("//orders", RouteDeclarationStyle::VerbDecorator, "orders");
    assert_eq!(route.path.authority, None);
    assert_eq!(statics(&route), ["orders"]);
}

#[test]
fn a_rooted_local_path_still_matches() {
    let result = match_client(&literal("/orders"), &backend());
    assert!(result.accepted().is_some(), "{result:?}");
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("orders")
    );
}

#[test]
fn an_axios_base_with_a_network_path_stays_refused() {
    let client = observe(
        UrlObservation::Literal {
            value: "//two.example/orders".into(),
        },
        Some(RequestContext::AxiosBase("/api".into())),
    );
    // Axios sends a network-path URL to its own host, not under the base:
    // it keeps that host, and is refused for it (#218).
    assert_eq!(client.path.authority.as_deref(), Some("two.example"));
    assert_eq!(
        match_client(&client, &backend()).unsupported_reason,
        Some(UnsupportedReason::ClientTargetsAbsoluteHost)
    );
}

// ── #219: a URL with no path resolves against the issuing page ──────

#[test]
fn the_issue_219_reproduction_is_refused_rather_than_rooted() {
    let client = literal("?page=2");
    assert_eq!(client.status, NormalizationStatus::Unsupported);
    assert!(client.notes.contains(&NormalizationNote::QuerySeparated));
    assert_eq!(client.path.query.as_deref(), Some("page=2"));

    let result = match_client(&client, &backend());
    assert_refused(
        &result,
        UnsupportedReason::ClientPathNotCanonical,
        "?page=2",
    );
}

#[test]
fn every_pathless_page_relative_url_is_refused() {
    for url in ["", "?", "#", "?page=2", "#top", "?a=1#b", "#a?b"] {
        let client = literal(url);
        assert_eq!(client.status, NormalizationStatus::Unsupported, "{url:?}");
        assert_refused(
            &match_client(&client, &backend()),
            UnsupportedReason::ClientPathNotCanonical,
            url,
        );
    }
}

#[test]
fn a_templated_query_only_url_is_refused() {
    let client = template(vec![text("?page="), expr("next")]);
    assert_eq!(client.status, NormalizationStatus::Unsupported);
    assert_refused(
        &match_client(&client, &backend()),
        UnsupportedReason::ClientPathNotCanonical,
        "?page=${next}",
    );
}

#[test]
fn a_query_on_the_root_path_still_matches_the_root_route() {
    for url in ["/", "/?page=2", "/#top"] {
        let result = match_client(&literal(url), &backend());
        assert!(result.accepted().is_some(), "{url}: {result:?}");
        assert_eq!(
            result.candidates[0].route.provenance.handler.as_deref(),
            Some("views.index"),
            "{url}"
        );
    }
}

#[test]
fn an_empty_route_declaration_is_still_the_root() {
    // `path("", views.index)` is Django's root route, not a page-relative
    // reference: only client URLs depend on the page that issues them.
    let route = declaration("", RouteDeclarationStyle::UrlConfEntry, "views.index");
    assert_eq!(route.status, NormalizationStatus::Exact);
    assert!(route.path.segments.is_empty());
}

#[test]
fn an_axios_base_gives_a_query_only_url_its_path() {
    // axios composes `/api` and `?page=2` into `/api/?page=2`: the base, not
    // the page, supplies the path.
    let client = observe(
        UrlObservation::Literal {
            value: "?page=2".into(),
        },
        Some(RequestContext::AxiosBase("/api".into())),
    );
    assert_ne!(
        client.status,
        NormalizationStatus::Unsupported,
        "{client:?}"
    );
    assert_eq!(statics(&client), ["api"]);
}

// ── Dot segments: resolved by the client before the request is sent ──

#[test]
fn a_page_relative_dot_url_is_not_bound_to_a_parameter_route() {
    // `./orders` used to canonicalise to `/./orders` and strong-match
    // `/{tenant}/orders` with `.` bound to `{tenant}`.
    let client = literal("./orders");
    assert_eq!(client.status, NormalizationStatus::Unsupported);
    assert_refused(
        &match_client(&client, &backend()),
        UnsupportedReason::ClientPathNotCanonical,
        "./orders",
    );
}

#[test]
fn every_dot_segment_spelling_is_refused() {
    for url in [
        "./orders",
        "../orders",
        "../orders/",
        "./?x=1",
        "./",
        ".",
        "..",
        "/./orders",
        "/a/../orders",
        "/orders/.",
        "%2e/orders",
        "%2E%2E/orders",
        ".%2e/orders",
        "..\\orders",
    ] {
        let client = literal(url);
        assert_eq!(client.status, NormalizationStatus::Unsupported, "{url:?}");
        assert_refused(
            &match_client(&client, &backend()),
            UnsupportedReason::ClientPathNotCanonical,
            url,
        );
    }
}

#[test]
fn a_templated_dot_segment_is_refused() {
    let client = template(vec![text("../"), expr("tenant"), text("/orders")]);
    assert_eq!(client.status, NormalizationStatus::Unsupported);
    assert_refused(
        &match_client(&client, &backend()),
        UnsupportedReason::ClientPathNotCanonical,
        "../${tenant}/orders",
    );
}

#[test]
fn dot_segments_keep_the_refusal_of_a_host_or_an_unknown_prefix() {
    assert_refused(
        &match_client(&literal("https://two.example/./orders"), &backend()),
        UnsupportedReason::ClientTargetsAbsoluteHost,
        "https://two.example/./orders",
    );
    assert_refused(
        &match_client(&literal("//two.example/../orders"), &backend()),
        UnsupportedReason::ClientTargetsAbsoluteHost,
        "//two.example/../orders",
    );
    assert_refused(
        &match_client(
            &template(vec![expr("BASE"), text("/../orders")]),
            &backend(),
        ),
        UnsupportedReason::ClientPrefixUnresolved,
        "${BASE}/../orders",
    );
}

#[test]
fn a_segment_that_only_contains_dots_still_matches() {
    // `.well-known`, `v1.2` and `...` are names, not dot segments.
    let routes = RouteIndex::build([
        declaration(
            "/.well-known/x",
            RouteDeclarationStyle::VerbDecorator,
            "well_known",
        ),
        declaration("/v1.2/orders", RouteDeclarationStyle::VerbDecorator, "v12"),
        declaration("/.../orders", RouteDeclarationStyle::VerbDecorator, "dots"),
    ]);
    for url in ["/.well-known/x", "/v1.2/orders", "/.../orders"] {
        let client = literal(url);
        assert_eq!(client.status, NormalizationStatus::Exact, "{url}");
        assert!(match_client(&client, &routes).accepted().is_some(), "{url}");
    }
}

#[test]
fn a_route_declaration_with_a_dot_segment_is_not_refused() {
    // Only a client resolves dot segments before sending; a declaration is
    // what its router serves.
    let route = declaration("/./orders", RouteDeclarationStyle::VerbDecorator, "o");
    assert_eq!(route.status, NormalizationStatus::Exact);
}
