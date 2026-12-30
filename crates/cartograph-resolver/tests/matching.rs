//! Matching rules, and the cases where matching must refuse.
//!
//! The rule tests pin behaviour; the false-positive tests are the ones that
//! protect the product's credibility. A resolver that connects everything is
//! worthless, so most of what follows asserts that no edge is produced.

use cartograph_parser::model::{
    HttpCallObservation, HttpMethodHint, RouteDeclarationStyle, RouteObservation, SourceLanguage,
    Span, TemplatePart, UrlObservation,
};
use cartograph_resolver::{
    MatchResult, MatchStatus, MethodCompatibility, PathCompatibility, RouteIndex,
    UnsupportedReason, match_client, normalize_client_call, normalize_route_declaration, priors,
};

fn span() -> Span {
    Span {
        start_line: 34,
        start_column: 5,
        end_line: 34,
        end_column: 40,
    }
}

/// Builds a backend index from `(path, methods, handler)` triples.
fn backend(routes: &[(&str, &[HttpMethodHint], &str)]) -> RouteIndex {
    RouteIndex::build(routes.iter().map(|(path, methods, handler)| {
        normalize_route_declaration(
            &RouteObservation {
                receiver: None,
                style: RouteDeclarationStyle::VerbDecorator,
                methods: methods.to_vec(),
                path: UrlObservation::Literal {
                    value: (*path).to_owned(),
                },
                handler: Some((*handler).to_owned()),
                span: span(),
            },
            "api/routes.py",
            SourceLanguage::Python,
        )
    }))
}

fn client(url: &str, method: Option<HttpMethodHint>) -> HttpCallObservation {
    HttpCallObservation {
        request_context: None,
        enclosing: None,
        caller: None,
        callee: "axios.post".into(),
        method_hint: method,
        url: UrlObservation::Literal {
            value: url.to_owned(),
        },
        span: span(),
    }
}

fn go(url: &str, method: Option<HttpMethodHint>, index: &RouteIndex) -> MatchResult {
    let canonical = normalize_client_call(
        &client(url, method),
        "web/src/api.ts",
        SourceLanguage::TypeScript,
    );
    match_client(&canonical, index)
}

const POST: Option<HttpMethodHint> = Some(HttpMethodHint::Post);
const GET: Option<HttpMethodHint> = Some(HttpMethodHint::Get);

// ── Method rules ────────────────────────────────────────────────────

#[test]
fn identical_methods_are_exactly_compatible() {
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    let result = go("/orders", POST, &index);
    assert_eq!(result.status, MatchStatus::Exact);
    assert_eq!(result.candidates[0].method, MethodCompatibility::Exact);
}

#[test]
fn a_client_method_outside_the_declared_set_is_rejected() {
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    let result = go("/orders", GET, &index);
    assert_eq!(result.status, MatchStatus::NoMatch);
    assert!(
        result.candidates.is_empty(),
        "an incompatible method is not a weak candidate, it is not a candidate"
    );
}

#[test]
fn a_client_method_within_a_declared_set_matches() {
    let index = backend(&[(
        "/orders",
        &[HttpMethodHint::Get, HttpMethodHint::Post],
        "orders",
    )]);
    assert_eq!(go("/orders", POST, &index).status, MatchStatus::Exact);
    assert_eq!(go("/orders", GET, &index).status, MatchStatus::Exact);
    assert_eq!(
        go("/orders", Some(HttpMethodHint::Delete), &index).status,
        MatchStatus::NoMatch
    );
}

#[test]
fn an_undeclared_client_method_is_a_candidate_but_never_exact() {
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    let result = go("/orders", None, &index);

    assert_eq!(result.status, MatchStatus::Strong);
    assert_eq!(
        result.candidates[0].method,
        MethodCompatibility::ClientUnknown
    );
    assert!(
        result.candidates[0].confidence.get() < priors::EXACT_ROUTE_AND_METHOD.get(),
        "an undeclared method must weaken the claim"
    );
}

#[test]
fn an_undeclared_route_method_is_a_candidate_but_never_exact() {
    // Flask's `@app.route("/x")` declares no method.
    let index = backend(&[("/orders", &[], "orders")]);
    let result = go("/orders", POST, &index);

    assert_eq!(result.status, MatchStatus::Strong);
    assert_eq!(
        result.candidates[0].method,
        MethodCompatibility::ServerUnknown
    );
    assert!(result.candidates[0].confidence.get() < priors::EXACT_ROUTE_AND_METHOD.get());
}

#[test]
fn neither_side_declaring_a_method_is_still_not_exact() {
    let index = backend(&[("/orders", &[], "orders")]);
    let result = go("/orders", None, &index);
    assert_eq!(result.status, MatchStatus::Strong);
    assert_eq!(
        result.candidates[0].method,
        MethodCompatibility::BothUnknown
    );
}

#[test]
fn an_undeclared_method_is_never_read_as_get() {
    // If a missing method were defaulted to GET, this would be NoMatch.
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    assert_eq!(
        go("/orders", None, &index).status,
        MatchStatus::Strong,
        "an undeclared method excludes nothing; defaulting it to GET would invent a fact"
    );
}

// ── Path rules ──────────────────────────────────────────────────────

#[test]
fn every_static_segment_must_be_equal() {
    let index = backend(&[("/api/v1/orders", &[HttpMethodHint::Post], "create")]);
    assert_eq!(
        go("/api/v1/orders", POST, &index).status,
        MatchStatus::Exact
    );
    for miss in ["/api/v2/orders", "/api/v1/invoices", "/apiv1/orders"] {
        assert_eq!(
            go(miss, POST, &index).status,
            MatchStatus::NoMatch,
            "{miss} must not match"
        );
    }
}

#[test]
fn segment_counts_must_agree_when_there_is_no_wildcard() {
    let index = backend(&[("/orders/{id}", &[HttpMethodHint::Post], "replace")]);
    assert_eq!(go("/orders", POST, &index).status, MatchStatus::NoMatch);
    assert_eq!(
        go("/orders/1/items", POST, &index).status,
        MatchStatus::NoMatch
    );
    assert_eq!(go("/orders/1", POST, &index).status, MatchStatus::Strong);
}

#[test]
fn a_concrete_value_binds_a_declared_parameter() {
    let index = backend(&[("/orders/{id}", &[HttpMethodHint::Post], "replace")]);
    let result = go("/orders/123", POST, &index);
    assert_eq!(result.candidates[0].path, PathCompatibility::ParameterBound);
    assert_eq!(result.candidates[0].confidence, priors::PARAMETER_BOUND);
}

#[test]
fn several_parameters_bind_position_by_position() {
    let index = backend(&[("/orders/{id}/items/{item}", &[HttpMethodHint::Post], "item")]);
    assert_eq!(
        go("/orders/1/items/9", POST, &index).status,
        MatchStatus::Strong
    );
    assert_eq!(
        go("/orders/1/products/9", POST, &index).status,
        MatchStatus::NoMatch,
        "an interleaved static segment must still match exactly"
    );
}

#[test]
fn an_unknown_client_value_aligns_with_a_parameter_but_stays_undetermined() {
    let index = backend(&[("/orders/{id}", &[HttpMethodHint::Post], "replace")]);
    let canonical = normalize_client_call(
        &HttpCallObservation {
            request_context: None,
            enclosing: None,
            caller: None,
            callee: "axios.post".into(),
            method_hint: POST,
            url: UrlObservation::Template {
                parts: vec![
                    TemplatePart::Text {
                        value: "/orders/".into(),
                    },
                    TemplatePart::Expression {
                        source: "orderId".into(),
                        span: span(),
                    },
                ],
            },
            span: span(),
        },
        "web/src/api.ts",
        SourceLanguage::TypeScript,
    );
    let result = match_client(&canonical, &index);

    assert_eq!(result.status, MatchStatus::Strong);
    assert_eq!(
        result.candidates[0].path,
        PathCompatibility::VariableAligned
    );
    assert_eq!(result.candidates[0].confidence, priors::VARIABLE_ALIGNED);
    assert!(
        result.candidates[0].confidence.get() < priors::PARAMETER_BOUND.get(),
        "an unknown value is weaker evidence than a concrete one"
    );
}

// ── Wildcards ───────────────────────────────────────────────────────

#[test]
fn a_trailing_wildcard_consumes_remaining_segments() {
    let index = backend(&[("/files/{rest:path}", &[HttpMethodHint::Get], "serve")]);
    let result = go("/files/a/b/c", GET, &index);
    assert_eq!(result.candidates[0].path, PathCompatibility::WildcardSuffix);
    assert_eq!(result.candidates[0].confidence, priors::WILDCARD_SUFFIX);
}

#[test]
fn a_wildcard_requires_at_least_one_segment_to_consume() {
    let index = backend(&[("/files/{rest:path}", &[HttpMethodHint::Get], "serve")]);
    assert_eq!(
        go("/files", GET, &index).status,
        MatchStatus::NoMatch,
        "a wildcard is not optional"
    );
}

#[test]
fn a_wildcard_does_not_ignore_the_prefix_before_it() {
    let index = backend(&[("/files/{rest:path}", &[HttpMethodHint::Get], "serve")]);
    assert_eq!(go("/assets/a/b", GET, &index).status, MatchStatus::NoMatch);
}

#[test]
fn a_wildcard_match_is_the_weakest_accepted_evidence() {
    assert!(priors::WILDCARD_SUFFIX.get() < priors::VARIABLE_ALIGNED.get());
    assert!(priors::VARIABLE_ALIGNED.get() < priors::PARAMETER_BOUND.get());
    assert!(priors::PARAMETER_BOUND.get() < priors::EXACT_ROUTE_AND_METHOD.get());
}

// ── Ambiguity ───────────────────────────────────────────────────────

#[test]
fn equally_plausible_routes_are_ambiguous_and_expose_no_accepted_candidate() {
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Post], "by_id"),
        ("/orders/{slug}", &[HttpMethodHint::Post], "by_slug"),
    ]);
    let result = go("/orders/123", POST, &index);

    assert_eq!(result.status, MatchStatus::Ambiguous);
    assert_eq!(result.candidates.len(), 2);
    assert!(result.accepted().is_none());
}

#[test]
fn a_stronger_candidate_wins_outright_over_a_weaker_one() {
    // A literal route and a parameterised route both accept /orders/latest,
    // but the literal is determined and the parameter is not.
    let index = backend(&[
        ("/orders/latest", &[HttpMethodHint::Get], "latest"),
        ("/orders/{id}", &[HttpMethodHint::Get], "by_id"),
    ]);
    let result = go("/orders/latest", GET, &index);

    assert_eq!(result.status, MatchStatus::Exact);
    assert_eq!(
        result.candidates.len(),
        2,
        "the weaker candidate is retained"
    );
    assert_eq!(
        result
            .accepted()
            .unwrap()
            .route
            .provenance
            .handler
            .as_deref(),
        Some("latest")
    );
}

#[test]
fn nested_routes_of_different_lengths_do_not_compete() {
    let index = backend(&[
        ("/orders", &[HttpMethodHint::Post], "create"),
        ("/orders/{id}", &[HttpMethodHint::Post], "replace"),
        ("/orders/{id}/submit", &[HttpMethodHint::Post], "submit"),
    ]);
    assert_eq!(go("/orders", POST, &index).status, MatchStatus::Exact);
    assert_eq!(go("/orders/1", POST, &index).status, MatchStatus::Strong);
    assert_eq!(
        go("/orders/1/submit", POST, &index).status,
        MatchStatus::Strong
    );
}

// ── FALSE-POSITIVE DEFENCE ──────────────────────────────────────────

#[test]
fn identical_endpoints_in_unrelated_services_are_ambiguous_not_joined() {
    // Two services in one monorepo both expose POST /health. Cartograph has no
    // evidence about which one a client reaches.
    let index = RouteIndex::build(
        [
            ("billing/routes.py", "billing_health"),
            ("shipping/routes.py", "shipping_health"),
        ]
        .iter()
        .map(|(file, handler)| {
            normalize_route_declaration(
                &RouteObservation {
                    receiver: None,
                    style: RouteDeclarationStyle::VerbDecorator,
                    methods: vec![HttpMethodHint::Post],
                    path: UrlObservation::Literal {
                        value: "/health".into(),
                    },
                    handler: Some((*handler).to_owned()),
                    span: span(),
                },
                file,
                SourceLanguage::Python,
            )
        }),
    );

    let result = go("/health", POST, &index);
    assert_eq!(
        result.status,
        MatchStatus::Ambiguous,
        "picking a service without evidence is exactly the failure mode this milestone must avoid"
    );
}

#[test]
fn an_absolute_url_to_another_host_is_refused() {
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    let result = go("https://api.stripe.com/orders", POST, &index);

    assert_eq!(result.status, MatchStatus::Unsupported);
    assert_eq!(
        result.unsupported_reason,
        Some(UnsupportedReason::ClientTargetsAbsoluteHost),
        "a third-party call must not be joined to a local route"
    );
    assert!(result.accepted().is_none());
}

#[test]
fn an_unresolved_client_prefix_is_refused_rather_than_suffix_matched() {
    let index = backend(&[("/orders/{id}", &[HttpMethodHint::Post], "replace")]);
    let canonical = normalize_client_call(
        &HttpCallObservation {
            request_context: None,
            enclosing: None,
            caller: None,
            callee: "axios.post".into(),
            method_hint: POST,
            url: UrlObservation::Template {
                parts: vec![
                    TemplatePart::Expression {
                        source: "BASE".into(),
                        span: span(),
                    },
                    TemplatePart::Text {
                        value: "/orders/".into(),
                    },
                    TemplatePart::Expression {
                        source: "id".into(),
                        span: span(),
                    },
                ],
            },
            span: span(),
        },
        "web/src/api.ts",
        SourceLanguage::TypeScript,
    );
    let result = match_client(&canonical, &index);

    assert_eq!(result.status, MatchStatus::Unsupported);
    assert_eq!(
        result.unsupported_reason,
        Some(UnsupportedReason::ClientPrefixUnresolved),
        "the prefix's segment count is unknown, so no alignment is safe until M05"
    );
}

#[test]
fn a_client_path_that_could_not_be_canonicalised_is_refused() {
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    let canonical = normalize_client_call(
        &HttpCallObservation {
            request_context: None,
            enclosing: None,
            caller: None,
            callee: "requests.post".into(),
            method_hint: POST,
            url: UrlObservation::Dynamic {
                source: "url".into(),
            },
            span: span(),
        },
        "api/client.py",
        SourceLanguage::Python,
    );
    let result = match_client(&canonical, &index);

    assert_eq!(result.status, MatchStatus::Unsupported);
    assert_eq!(
        result.unsupported_reason,
        Some(UnsupportedReason::ClientPathNotCanonical)
    );
}

#[test]
fn an_unsupported_route_is_never_indexed() {
    let index = RouteIndex::build([normalize_route_declaration(
        &RouteObservation {
            receiver: None,
            style: RouteDeclarationStyle::UrlConfEntry,
            methods: Vec::new(),
            path: UrlObservation::Literal {
                value: r"^orders/(\d+)$".into(),
            },
            handler: Some("views.detail".into()),
            span: span(),
        },
        "api/urls.py",
        SourceLanguage::Python,
    )]);

    assert!(
        index.is_empty(),
        "an uninterpreted regex offers nothing to match"
    );
    assert_eq!(go("/orders/1", POST, &index).status, MatchStatus::NoMatch);
}

#[test]
fn a_client_call_is_never_indexed_as_a_backend_route() {
    // Feeding client observations into the route index would let two client
    // calls "match" each other.
    let index = RouteIndex::build([normalize_client_call(
        &client("/orders", POST),
        "web/src/api.ts",
        SourceLanguage::TypeScript,
    )]);
    assert!(
        index.is_empty(),
        "only route declarations may be candidates"
    );
}

#[test]
fn a_query_string_difference_does_not_create_a_path_mismatch() {
    // Query is metadata, not path structure (M03), so it neither breaks nor
    // creates a match.
    let index = backend(&[("/orders", &[HttpMethodHint::Post], "create")]);
    assert_eq!(
        go("/orders?expand=items", POST, &index).status,
        MatchStatus::Exact
    );
}

#[test]
fn a_numeric_looking_route_segment_is_still_a_literal() {
    // The route declares a literal `2024`, not a parameter, so only that exact
    // value reaches it.
    let index = backend(&[("/reports/2024", &[HttpMethodHint::Get], "report_2024")]);
    assert_eq!(go("/reports/2024", GET, &index).status, MatchStatus::Exact);
    assert_eq!(
        go("/reports/2025", GET, &index).status,
        MatchStatus::NoMatch
    );
}

/// Possible, never an edge. This test pinned `Strong` until 2026-11-01, which
/// contradicted this module's own rule that an unanswered question is not a
/// weak match (F-013); the candidate and its evidence are unchanged.
#[test]
fn an_unknown_client_value_against_a_literal_is_possible_but_never_an_edge() {
    let index = backend(&[("/orders/latest", &[HttpMethodHint::Get], "latest")]);
    let canonical = normalize_client_call(
        &HttpCallObservation {
            request_context: None,
            enclosing: None,
            caller: None,
            callee: "axios.get".into(),
            method_hint: GET,
            url: UrlObservation::Template {
                parts: vec![
                    TemplatePart::Text {
                        value: "/orders/".into(),
                    },
                    TemplatePart::Expression {
                        source: "which".into(),
                        span: span(),
                    },
                ],
            },
            span: span(),
        },
        "web/src/api.ts",
        SourceLanguage::TypeScript,
    );
    let result = match_client(&canonical, &index);

    assert_eq!(result.status, MatchStatus::Ambiguous);
    assert!(!result.status.is_accepted());
    assert_eq!(
        result.candidates[0].path,
        PathCompatibility::VariableAligned
    );
    assert!(
        result.candidates[0].confidence.get() < priors::EXACT_ROUTE_AND_METHOD.get(),
        "the value was never verified to be `latest`"
    );
}

#[test]
fn an_empty_backend_matches_nothing() {
    let index = backend(&[]);
    assert!(index.is_empty());
    assert_eq!(go("/orders", POST, &index).status, MatchStatus::NoMatch);
}

// ── Determinism ─────────────────────────────────────────────────────

#[test]
fn matching_is_deterministic_including_candidate_order() {
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Post], "a"),
        ("/orders/latest", &[HttpMethodHint::Post], "b"),
        ("/orders/{slug}", &[HttpMethodHint::Post], "c"),
    ]);
    let first = go("/orders/latest", POST, &index);
    let second = go("/orders/latest", POST, &index);

    assert_eq!(first.status, second.status);
    let names = |r: &MatchResult| -> Vec<String> {
        r.candidates
            .iter()
            .map(|c| c.route.provenance.handler.clone().unwrap_or_default())
            .collect()
    };
    assert_eq!(names(&first), names(&second));
}

#[test]
fn candidate_order_does_not_depend_on_declaration_order() {
    let forward = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Post], "a"),
        ("/orders/latest", &[HttpMethodHint::Post], "b"),
    ]);
    let reversed = backend(&[
        ("/orders/latest", &[HttpMethodHint::Post], "b"),
        ("/orders/{id}", &[HttpMethodHint::Post], "a"),
    ]);
    assert_eq!(
        go("/orders/latest", POST, &forward)
            .accepted()
            .unwrap()
            .route
            .provenance
            .handler,
        go("/orders/latest", POST, &reversed)
            .accepted()
            .unwrap()
            .route
            .provenance
            .handler
    );
}

// ── Indexing ────────────────────────────────────────────────────────

#[test]
fn the_index_reports_what_it_holds() {
    let index = backend(&[
        ("/a", &[HttpMethodHint::Get], "a"),
        ("/b/{id}", &[HttpMethodHint::Get], "b"),
    ]);
    assert_eq!(index.len(), 2);
    assert!(!index.is_empty());
}

#[test]
fn indexing_does_not_change_results_at_scale() {
    // A large backend must produce the same answer as a small one for the same
    // route: candidate generation is an optimisation, not a semantic filter.
    let mut routes: Vec<(String, Vec<HttpMethodHint>, String)> = (0..500)
        .map(|i| {
            (
                format!("/api/resource{i}/{{id}}"),
                vec![HttpMethodHint::Get],
                format!("h{i}"),
            )
        })
        .collect();
    routes.push((
        "/api/orders/{id}".into(),
        vec![HttpMethodHint::Post],
        "create".into(),
    ));

    let index = RouteIndex::build(routes.iter().map(|(p, m, h)| {
        normalize_route_declaration(
            &RouteObservation {
                receiver: None,
                style: RouteDeclarationStyle::VerbDecorator,
                methods: m.clone(),
                path: UrlObservation::Literal { value: p.clone() },
                handler: Some(h.clone()),
                span: span(),
            },
            "api/routes.py",
            SourceLanguage::Python,
        )
    }));

    let result = go("/api/orders/7", POST, &index);
    assert_eq!(result.status, MatchStatus::Strong);
    assert_eq!(
        result
            .accepted()
            .unwrap()
            .route
            .provenance
            .handler
            .as_deref(),
        Some("create")
    );
}

// ── Discriminating evidence ─────────────────────────────────────────
//
// Both cases below were found by running the matcher over real repositories,
// not by reasoning about it. They are the strongest argument for why real
// corpora belong in the loop.

#[test]
fn a_bare_catch_all_route_does_not_swallow_unrelated_calls() {
    // Found in pallets/flask: one test module declares a catch-all, and it was
    // matching client calls from every other module in the repository.
    let index = backend(&[("/{path:path}", &[], "catch_all")]);
    let result = go("/auth/login", POST, &index);

    assert_eq!(
        result.status,
        MatchStatus::Ambiguous,
        "a route that accepts every path is not evidence about any one call"
    );
    assert!(result.accepted().is_none(), "and so it produces no edge");
    assert!(
        !result.candidates.is_empty(),
        "the candidate is still visible for inspection"
    );
    assert!(!result.candidates[0].discriminating);
}

#[test]
fn a_single_parameter_route_does_not_capture_every_one_segment_call() {
    // Found in pallets/flask: `GET /user_id` matched `GET /{name}` declared in
    // an unrelated test module.
    let index = backend(&[("/{name}", &[HttpMethodHint::Get], "index")]);
    let result = go("/user_id", GET, &index);

    assert_eq!(result.status, MatchStatus::Ambiguous);
    assert!(result.accepted().is_none());
}

#[test]
fn one_shared_static_segment_is_enough_to_discriminate() {
    let index = backend(&[("/api/{name}", &[HttpMethodHint::Get], "index")]);
    let result = go("/api/user_id", GET, &index);

    assert_eq!(result.status, MatchStatus::Strong);
    assert!(result.candidates[0].discriminating);
}

#[test]
fn a_wildcard_still_matches_when_its_prefix_is_static() {
    let index = backend(&[("/files/{rest:path}", &[HttpMethodHint::Get], "serve")]);
    let result = go("/files/a/b", GET, &index);

    assert_eq!(result.status, MatchStatus::Strong);
    assert!(
        result.candidates[0].discriminating,
        "the `files` prefix is what makes the wildcard meaningful"
    );
}

#[test]
fn the_root_path_matches_only_the_root_route() {
    let index = backend(&[("/", &[HttpMethodHint::Get], "root")]);
    let result = go("/", GET, &index);
    assert_eq!(
        result.status,
        MatchStatus::Exact,
        "an empty path is discriminating by equality"
    );
    assert_eq!(go("/orders", GET, &index).status, MatchStatus::NoMatch);
}

// ── F-013: an unknown client value against a server literal ─────────
//
// Recovery programme, 2026-11-01. The 2026-10-30 assessment's corpus held 21
// accepted matches whose best candidate needed an unknown client segment to
// equal a server literal. Read against source, the unknown was a loop
// variable, a test parameter, an enum-typed field or a prefix constant: right
// by chance at best. Paperless-ngx's `f"/api/{endpoint}/"` over
// `correspondents`, `tags` and `document_types` matched `/api/token/`. Such a
// candidate stays visible, but it is never an edge.

/// A client URL written as `/api/${x}/`: text, with `${name}` marking an
/// expression whose value the analysis does not know.
fn templated(url: &str, method: Option<HttpMethodHint>) -> MatchResultInput {
    let mut parts = Vec::new();
    let mut rest = url;
    while let Some(start) = rest.find("${") {
        if start > 0 {
            parts.push(TemplatePart::Text {
                value: rest[..start].to_owned(),
            });
        }
        let end = rest[start..].find('}').expect("closed") + start;
        parts.push(TemplatePart::Expression {
            source: rest[start + 2..end].to_owned(),
            span: span(),
        });
        rest = &rest[end + 1..];
    }
    if !rest.is_empty() {
        parts.push(TemplatePart::Text {
            value: rest.to_owned(),
        });
    }
    MatchResultInput(HttpCallObservation {
        request_context: None,
        enclosing: None,
        caller: None,
        callee: "axios.request".into(),
        method_hint: method,
        url: UrlObservation::Template { parts },
        span: span(),
    })
}

struct MatchResultInput(HttpCallObservation);

impl MatchResultInput {
    fn against(&self, index: &RouteIndex) -> MatchResult {
        let canonical =
            normalize_client_call(&self.0, "web/src/api.ts", SourceLanguage::TypeScript);
        match_client(&canonical, index)
    }
}

fn unverified(result: &MatchResult) -> bool {
    result.candidates.iter().any(|c| {
        c.reasons.iter().any(|r| {
            matches!(
                r,
                cartograph_resolver::MatchReason::UnknownValueAgainstLiteral(_)
            )
        })
    })
}

/// Paperless-ngx `e240c89`, `src/documents/tests/test_api_documents.py:3444`.
#[test]
fn an_unknown_segment_never_becomes_a_server_literal() {
    let index = backend(&[("/api/token/", &[], "PaperlessObtainAuthTokenView")]);
    let result = templated("/api/${endpoint}/", POST).against(&index);

    assert!(!result.status.is_accepted(), "{result:?}");
    assert_eq!(result.status, MatchStatus::Ambiguous);
    assert_eq!(
        result.candidates.len(),
        1,
        "the candidate is kept for review"
    );
    assert!(unverified(&result));
}

/// Plane `b98e1de`, `apps/web/services/integrations/github.service.ts:29`:
/// the unknown workspace slug lands on `file-assets`, and route parameters
/// absorb `importers` and `github`.
#[test]
fn a_crossed_alignment_is_not_an_edge() {
    let index = backend(&[(
        "/api/workspaces/file-assets/{workspace_id}/{asset_key}/",
        &[],
        "FileAssetEndpoint",
    )]);
    let result = templated("/api/workspaces/${slug}/importers/github/", GET).against(&index);

    assert!(!result.status.is_accepted(), "{result:?}");
    assert!(unverified(&result));
}

/// The literal can sit anywhere, and every unverified position counts.
#[test]
fn an_unknown_segment_in_the_middle_against_a_literal_is_not_an_edge() {
    let index = backend(&[("/api/v2/items", &[HttpMethodHint::Get], "items_v2")]);
    let result = templated("/api/${version}/items", GET).against(&index);
    assert!(!result.status.is_accepted(), "{result:?}");
}

/// What must still match: an unknown value into a declared parameter is
/// exactly what the parameter accepts.
#[test]
fn an_unknown_segment_into_a_parameter_is_still_an_edge() {
    let index = backend(&[("/orders/{id}", &[HttpMethodHint::Get], "read")]);
    let result = templated("/orders/${orderId}", GET).against(&index);
    assert_eq!(result.status, MatchStatus::Strong);
    assert!(!unverified(&result));
}

/// Plane's issue attachments: unknowns into parameters and one static
/// literal shared, all aligned — still an edge.
#[test]
fn unknowns_into_parameters_around_shared_literals_are_still_an_edge() {
    let index = backend(&[(
        "/api/workspaces/{slug}/projects/{project_id}/issues/{issue_id}/",
        &[HttpMethodHint::Get],
        "issue",
    )]);
    let result = templated("/api/workspaces/${ws}/projects/${p}/issues/${i}/", GET).against(&index);
    assert_eq!(result.status, MatchStatus::Strong);
}

/// A parameter route and a literal route both fit an unknown segment, so
/// which one serves the call is undetermined either way.
#[test]
fn a_parameter_and_a_literal_competing_for_an_unknown_are_ambiguous() {
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Get], "read"),
        ("/orders/latest", &[HttpMethodHint::Get], "latest"),
    ]);
    let result = templated("/orders/${which}", GET).against(&index);
    assert_eq!(result.status, MatchStatus::Ambiguous);
    assert_eq!(result.candidates.len(), 2);
}

/// A literal client value still reaches its literal route and nothing else.
#[test]
fn a_known_literal_still_reaches_its_literal_route_exactly() {
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Get], "read"),
        ("/orders/latest", &[HttpMethodHint::Get], "latest"),
    ]);
    let result = go("/orders/latest", GET, &index);
    assert_eq!(result.status, MatchStatus::Exact);
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("latest")
    );
}

#[test]
fn a_different_literal_or_length_or_method_still_matches_nothing() {
    let index = backend(&[("/api/token/", &[HttpMethodHint::Post], "token")]);
    assert_eq!(go("/api/tags/", POST, &index).status, MatchStatus::NoMatch);
    assert_eq!(
        templated("/api/${x}/extra/", POST).against(&index).status,
        MatchStatus::NoMatch
    );
    assert_eq!(
        templated("/api/${x}/", GET).against(&index).status,
        MatchStatus::NoMatch,
        "a declared method that differs excludes the route outright"
    );
}

/// A trailing-slash difference is recorded, and does not by itself refuse.
#[test]
fn a_trailing_slash_difference_on_a_parameter_route_is_still_an_edge() {
    let index = backend(&[("/orders/{id}/", &[HttpMethodHint::Get], "read")]);
    let result = templated("/orders/${id}", GET).against(&index);
    assert_eq!(result.status, MatchStatus::Strong);
}

/// Composed prefixes do not change the rule: under `/api/v1` the unknown
/// still meets a literal.
#[test]
fn a_composed_prefix_does_not_license_an_unknown_against_a_literal() {
    let index = backend(&[("/api/v1/images/upload", &[HttpMethodHint::Post], "upload")]);
    let result = templated("/api/v1/images/${route}", POST).against(&index);
    assert!(!result.status.is_accepted(), "{result:?}");
}

// ── F-016: path specificity decides before method evidence ──────────
//
// Recovery programme, 2026-11-01. A static route with no declared method
// scored 0.98 × 0.8 = 0.784 and lost to a parameter route with a declared
// method at 0.9, so `GET /orders/latest` was joined to `/orders/<order_id>`.
// Flask serves it with the static rule. No framework dispatches on whether a
// method was written down.

/// Flask blueprint: `@bp.route("/orders/latest")` (no methods) beside
/// `@bp.route("/orders/<order_id>", methods=["GET"])`.
#[test]
fn an_exact_static_route_outranks_a_parameter_route_whatever_the_methods_declare() {
    let index = backend(&[
        ("/orders/latest", &[], "latest_order"),
        ("/orders/{order_id}", &[HttpMethodHint::Get], "read_order"),
    ]);
    let result = go("/orders/latest", GET, &index);
    assert!(result.status.is_accepted(), "{result:?}");
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("latest_order"),
        "{result:?}"
    );
    assert_eq!(
        result.status,
        MatchStatus::Strong,
        "the method is still undeclared"
    );
}

/// The parameter route still serves every other value.
#[test]
fn a_parameter_route_still_serves_values_the_static_route_does_not() {
    let index = backend(&[
        ("/orders/latest", &[], "latest_order"),
        ("/orders/{order_id}", &[HttpMethodHint::Get], "read_order"),
    ]);
    let result = go("/orders/42", GET, &index);
    assert_eq!(result.status, MatchStatus::Strong);
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("read_order")
    );
}

/// Two exact static routes differing only in method evidence stay a
/// method question: the declared one is the better-evidenced, as before.
#[test]
fn among_equally_specific_routes_method_evidence_still_ranks() {
    let index = backend(&[
        ("/orders", &[], "any_orders"),
        ("/orders", &[HttpMethodHint::Get], "get_orders"),
    ]);
    let result = go("/orders", GET, &index);
    assert_eq!(result.status, MatchStatus::Exact);
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("get_orders")
    );
}

#[test]
fn audit_bare_fetch_cannot_post_and_dynamic_method_stays_unknown() {
    let mut parser = cartograph_parser::Analyzer::new().expect("parser");
    let file = parser
        .analyze_source(
            "web.ts",
            r#"
        fetch("/orders");
        fetch("/orders", { headers: {} });
        fetch("/orders", { method: "POST" });
        fetch("/orders", { method: variable });
        fetch("/orders", { ...options });
        function shadow(fetch: any) { fetch("/orders"); }
    "#,
        )
        .expect("parse");
    let calls: Vec<_> = file
        .http_calls
        .iter()
        .map(|c| normalize_client_call(c, "web.ts", file.language))
        .collect();
    let post = backend(&[("/orders", &[HttpMethodHint::Post], "post")]);
    let get = backend(&[("/orders", &[HttpMethodHint::Get], "get")]);
    for c in &calls[..2] {
        assert!(!c.methods.is_known());
        assert_eq!(match_client(c, &post).status, MatchStatus::NoMatch);
        assert_eq!(match_client(c, &get).status, MatchStatus::Strong);
    }
    assert_eq!(match_client(&calls[2], &post).status, MatchStatus::Exact);
    for c in &calls[3..] {
        assert!(!c.methods.is_known());
        assert!(
            !c.notes
                .contains(&cartograph_resolver::NormalizationNote::FetchWithoutMethod)
        );
    }
}

#[test]
fn audit_axios_base_does_not_link_to_an_unprefixed_handler() {
    let mut parser = cartograph_parser::Analyzer::new().expect("parser");
    let file = parser
        .analyze_source(
            "web.ts",
            r#"
        import ax from "axios";
        function load(){ return api.get("/orders"); }
        const api = ax.create({baseURL:"/v2/"});
        api.get("orders");
        const other = ax.create({baseURL: config});
        other.get("/orders");
        api.get("/orders", {baseURL:"/v1"});
        api.get("https://external.example/orders");
        function shadow(api:any){ api.get("/orders"); }
        const unknown = ax.create({baseURL:"/v2",...opts});
        unknown.get("/orders");
    "#,
        )
        .expect("parse");
    let index = backend(&[
        ("/orders", &[HttpMethodHint::Get], "root"),
        ("/v2/orders", &[HttpMethodHint::Get], "versioned"),
    ]);
    let calls: Vec<_> = file
        .http_calls
        .iter()
        .map(|c| match_client(&normalize_client_call(c, "web.ts", file.language), &index))
        .collect();
    assert_eq!(calls.len(), 7);
    for c in &calls[..2] {
        assert_eq!(
            c.accepted().unwrap().route.provenance.handler.as_deref(),
            Some("versioned")
        );
    }
    for c in &calls[2..] {
        assert_eq!(c.status, MatchStatus::Unsupported);
    }
}

// ── Converters ──────────────────────────────────────────────────────

/// An `int` converter matches digits only, in Django (`[0-9]+`), Starlette
/// (`[0-9]+`) and Flask (`\d+`). `InvenTree`'s tests call
/// `/api/part/sale-price/`, a path its own `moved_path` helper serves; once
/// `<int:pk>/` was composed under `api/part/`, the literal `sale-price` was
/// bound to `pk` and drew a false edge to `PartDetail` (issue #122 review).
/// A call only `int` routes could serve, with a literal that holds no digit,
/// is no match, and keeps no candidate.
#[test]
fn a_call_only_int_routes_could_serve_with_a_digit_free_literal_is_no_match() {
    for route in ["/api/part/<int:pk>/", "/api/part/{pk:int}"] {
        let index = backend(&[(route, &[HttpMethodHint::Get], "detail")]);
        let refused = go("/api/part/sale-price/", GET, &index);
        assert_eq!(refused.status, MatchStatus::NoMatch, "{route}: {refused:?}");
        assert!(refused.candidates.is_empty(), "{route}: {refused:?}");
        let bound = go("/api/part/10000/", GET, &index);
        assert_eq!(bound.status, MatchStatus::Strong, "{route}: {bound:?}");
    }
    // Only a literal with no digit is judged. Leading zeros are digits;
    // `5.json` is DRF's `format_suffix_patterns` variant, which the index
    // does not hold; `2024-05` faces `<int:year>-<int:month>`, a segment of
    // two converters read as one `int`. Each keeps the result it had.
    let index = backend(&[("/api/part/<int:pk>/", &[HttpMethodHint::Get], "detail")]);
    for literal in ["007", "5.json", "2024-05", "%31"] {
        let result = go(&format!("/api/part/{literal}/"), GET, &index);
        assert_eq!(result.status, MatchStatus::Strong, "{literal}: {result:?}");
    }
    // Every other converter is preserved, not interpreted, including an `int`
    // with arguments.
    for route in ["/api/part/<slug:pk>/", "/api/part/<int(signed=True):pk>/"] {
        let index = backend(&[(route, &[HttpMethodHint::Get], "detail")]);
        assert_eq!(
            go("/api/part/sale-price/", GET, &index).status,
            MatchStatus::Strong,
            "{route}"
        );
    }
}

/// Generated API clients (openapi-fetch, openapi-typescript-codegen, hey-api,
/// zodios) send the path template and fill it in at run time, so `{id}` and
/// `:id` are placeholders for a value, not literals the converter refuses.
#[test]
fn an_int_converter_still_binds_a_path_template_placeholder() {
    let index = backend(&[("/api/orders/<int:pk>/", &[HttpMethodHint::Get], "detail")]);
    for client in [
        "/api/orders/{id}/",
        "/api/orders/:id/",
        "/api/orders/<id>/",
        "/api/orders/{}/",
        "/api/orders/{id}.json/",
    ] {
        let result = go(client, GET, &index);
        assert_eq!(result.status, MatchStatus::Strong, "{client}: {result:?}");
    }
    // Beside a `slug` route the placeholder fits both, as before.
    let index = backend(&[
        ("/api/items/<int:pk>/", &[HttpMethodHint::Get], "by_id"),
        ("/api/items/<slug:slug>/", &[HttpMethodHint::Get], "by_slug"),
    ]);
    assert_eq!(
        go("/api/items/{id}/", GET, &index).status,
        MatchStatus::Ambiguous
    );
}

/// A route whose converter does not take the literal is no rival of one that
/// does (#343).
#[test]
fn a_literal_goes_to_the_route_whose_converter_takes_it() {
    const GETS: &[HttpMethodHint] = &[HttpMethodHint::Get];
    for (converted, plain) in [
        ("/users/<int:pk>/", "/users/<slug:name>/"),
        ("/users/<uuid:pk>/", "/users/<str:name>/"),
        ("/users/{pk:int}/", "/users/{name}/"),
    ] {
        for order in [
            [(converted, "by_id"), (plain, "by_name")],
            [(plain, "by_name"), (converted, "by_id")],
        ] {
            let index = backend(&order.map(|(path, handler)| (path, GETS, handler)));
            let result = go("/users/me/", GET, &index);
            assert_eq!(handler(&result), Some("by_name"), "{order:?}: {result:?}");
            assert_eq!(
                go("/users/{id}/", GET, &index).status,
                MatchStatus::Ambiguous
            );
        }
    }
    // Two that take it still tie.
    let index = backend(&[
        ("/users/<int:pk>/", GETS, "by_id"),
        ("/users/<slug:name>/", GETS, "by_name"),
        ("/users/<slug:code>/", GETS, "by_code"),
    ]);
    let result = go("/users/me/", GET, &index);
    assert_eq!(
        (result.status, result.candidates.len()),
        (MatchStatus::Ambiguous, 2)
    );
}

#[test]
fn a_word_is_no_uuid() {
    let index = backend(&[("/users/<uuid:pk>/", &[HttpMethodHint::Get], "detail")]);
    assert_eq!(go("/users/me/", GET, &index).status, MatchStatus::NoMatch);
    // Whatever may be one, stand for one, or test that it is none.
    for url in [
        "/users/123e4567-e89b-12d3-a456-426614174000/",
        "/users/abcdefab-cdef-abcd-efab-cdefabcdefab/",
        "/users/abc-123/",
        "/users/{id}/",
    ] {
        assert_eq!(go(url, GET, &index).status, MatchStatus::Strong, "{url}");
    }
}

/// A route that ends in a wildcard takes what no other route does, and others
/// than those in the index among them, so it is not promoted: the call is
/// undecided between it and the `int` route rather than joined to either.
#[test]
fn the_int_rule_does_not_promote_a_wildcard() {
    // `<int:pk>/` outranks the `<path:>` route on specificity and was joined
    // to `report` before; the call is now ambiguous between them.
    let index = backend(&[
        ("/files/<int:pk>/", &[HttpMethodHint::Get], "by_id"),
        ("/files/<path:rest>", &[HttpMethodHint::Get], "serve"),
    ]);
    let result = go("/files/report/", GET, &index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("by_id")
    );
    // A literal the converter accepts is joined as before.
    assert_eq!(
        go("/files/12/", GET, &index).status,
        MatchStatus::Strong,
        "/files/12/"
    );
}

// ── Trailing-slash twins (#200) ─────────────────────────────────────
//
// FastAPI, Django and Flask dispatch `/api/items/` to a route declared with
// the slash and `/api/items` to one declared without it, so when a backend
// declares both forms the client's own slash decides between them. Only
// routes that differ by nothing but the slash are separated this way.

fn handler(result: &MatchResult) -> Option<&str> {
    result
        .accepted()
        .and_then(|c| c.route.provenance.handler.as_deref())
}

#[test]
fn a_trailing_slash_selects_between_routes_that_differ_only_by_it() {
    let index = backend(&[
        ("/api/items", &[HttpMethodHint::Get], "no_slash"),
        ("/api/items/", &[HttpMethodHint::Get], "slash"),
    ]);
    let result = go("/api/items", GET, &index);
    assert_eq!(result.status, MatchStatus::Exact, "{result:?}");
    assert_eq!(handler(&result), Some("no_slash"));
    assert_eq!(result.candidates.len(), 2, "the twin stays visible");

    let result = go("/api/items/", GET, &index);
    assert_eq!(result.status, MatchStatus::Exact, "{result:?}");
    assert_eq!(handler(&result), Some("slash"));
    assert_eq!(result.candidates.len(), 2, "the twin stays visible");
}

/// The decision does not depend on which form was declared first.
#[test]
fn a_trailing_slash_decides_whatever_the_declaration_order() {
    let index = backend(&[
        ("/api/items/", &[HttpMethodHint::Post], "slash"),
        ("/api/items", &[HttpMethodHint::Post], "no_slash"),
    ]);
    assert_eq!(handler(&go("/api/items", POST, &index)), Some("no_slash"));
    assert_eq!(handler(&go("/api/items/", POST, &index)), Some("slash"));
}

#[test]
fn a_trailing_slash_selects_between_parameter_routes_too() {
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Get], "no_slash"),
        ("/orders/{id}/", &[HttpMethodHint::Get], "slash"),
    ]);
    let result = go("/orders/5/", GET, &index);
    assert_eq!(result.status, MatchStatus::Strong, "{result:?}");
    assert_eq!(handler(&result), Some("slash"));
    let result = templated("/orders/${id}", GET).against(&index);
    assert_eq!(result.status, MatchStatus::Strong, "{result:?}");
    assert_eq!(handler(&result), Some("no_slash"));
}

/// Routes that differ by more than the slash — here their declared methods —
/// are not separated by it: a client with no declared method stays undecided.
#[test]
fn a_trailing_slash_does_not_separate_routes_that_differ_otherwise() {
    let index = backend(&[
        ("/api/items", &[HttpMethodHint::Post], "create"),
        ("/api/items/", &[HttpMethodHint::Get], "list"),
    ]);
    let result = go("/api/items/", None, &index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert!(result.accepted().is_none());

    // Different parameter names are a different declaration, too.
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Get], "by_id"),
        ("/orders/{pk}/", &[HttpMethodHint::Get], "by_pk"),
    ]);
    let result = go("/orders/5/", GET, &index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
}

/// When the client's slash matches none of the tied routes, today's tie
/// stands; a slash-matching twin removes only its own twin from the tie.
#[test]
fn a_trailing_slash_never_breaks_a_tie_it_does_not_match() {
    let index = backend(&[
        ("/api/items", &[HttpMethodHint::Get], "first"),
        ("/api/items", &[HttpMethodHint::Get], "second"),
        ("/api/items/", &[HttpMethodHint::Get], "slash"),
    ]);
    let result = go("/api/items", GET, &index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert_eq!(result.candidates.len(), 3);
    let result = go("/api/items/", GET, &index);
    assert_eq!(result.status, MatchStatus::Exact, "{result:?}");
    assert_eq!(handler(&result), Some("slash"));

    // Only slash-less routes: the slash-terminated call ties as before.
    let index = backend(&[
        ("/api/items", &[HttpMethodHint::Get], "first"),
        ("/api/items", &[HttpMethodHint::Get], "second"),
    ]);
    let result = go("/api/items/", GET, &index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
}

/// The slash only orders candidates that already exist; it never creates
/// one, and it never licenses an unknown value against a literal.
#[test]
fn a_trailing_slash_never_turns_a_refusal_into_an_edge() {
    let index = backend(&[
        ("/api/items", &[HttpMethodHint::Get], "no_slash"),
        ("/api/items/", &[HttpMethodHint::Get], "slash"),
    ]);
    assert_eq!(go("/api/other/", GET, &index).status, MatchStatus::NoMatch);
    assert_eq!(go("/api/items/", POST, &index).status, MatchStatus::NoMatch);
    let result = templated("/api/${kind}/", GET).against(&index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert!(result.accepted().is_none());
}

/// Twins declared in different files may belong to different services: the
/// slash is no evidence about which one a client reaches.
#[test]
fn a_trailing_slash_does_not_choose_between_files() {
    let index = RouteIndex::build(
        [
            ("billing/routes.py", "/api/items", "billing"),
            ("shipping/routes.py", "/api/items/", "shipping"),
        ]
        .iter()
        .map(|(file, path, handler)| {
            normalize_route_declaration(
                &RouteObservation {
                    receiver: None,
                    style: RouteDeclarationStyle::VerbDecorator,
                    methods: vec![HttpMethodHint::Get],
                    path: UrlObservation::Literal {
                        value: (*path).into(),
                    },
                    handler: Some((*handler).to_owned()),
                    span: span(),
                },
                file,
                SourceLanguage::Python,
            )
        }),
    );
    for url in ["/api/items", "/api/items/"] {
        let result = go(url, GET, &index);
        assert_eq!(result.status, MatchStatus::Ambiguous, "{url}: {result:?}");
    }
}

// ── Why a result is ambiguous (#220) ────────────────────────────────

#[test]
fn an_ambiguous_result_names_its_actual_reason() {
    use cartograph_resolver::matching::AmbiguityReason;

    // One candidate, reached only through an unknown value: not a tie.
    let index = backend(&[("/api/orders", &[HttpMethodHint::Get], "list")]);
    let result = templated("/api/${q}", None).against(&index);
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert_eq!(result.candidates.len(), 1);
    assert_eq!(
        result.ambiguity(),
        Some(AmbiguityReason::UnknownValueAgainstLiteral)
    );

    // A route of variable positions only.
    let index = backend(&[("/{name}", &[HttpMethodHint::Get], "any")]);
    assert_eq!(
        go("/user_id", GET, &index).ambiguity(),
        Some(AmbiguityReason::NoDiscriminatingStaticSegment)
    );

    // A real tie counts only the tied candidates, not weaker ones beside them.
    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Post], "by_id"),
        ("/orders/{slug}", &[HttpMethodHint::Post], "by_slug"),
        ("/orders/<path:rest>", &[HttpMethodHint::Post], "rest"),
    ]);
    let result = go("/orders/123", POST, &index);
    assert_eq!(result.candidates.len(), 3, "{result:?}");
    assert_eq!(result.ambiguity(), Some(AmbiguityReason::Tied(2)));

    // A route set aside by its trailing-slash twin is not counted.
    let index = backend(&[
        ("/api/items", &[HttpMethodHint::Get], "first"),
        ("/api/items", &[HttpMethodHint::Get], "second"),
        ("/api/items/", &[HttpMethodHint::Get], "slash"),
    ]);
    let result = go("/api/items", GET, &index);
    assert_eq!(result.ambiguity(), Some(AmbiguityReason::Tied(2)));

    // The `int` converter refusing a literal while a rival remains.
    let index = backend(&[
        ("/files/<int:pk>/", &[HttpMethodHint::Get], "by_id"),
        ("/files/<path:rest>", &[HttpMethodHint::Get], "serve"),
    ]);
    assert_eq!(
        go("/files/report/", GET, &index).ambiguity(),
        Some(AmbiguityReason::IntConverterRefusesLiteral)
    );

    // Only an ambiguous result has an ambiguity reason.
    let index = backend(&[("/api/orders", &[HttpMethodHint::Get], "list")]);
    assert_eq!(go("/api/orders", GET, &index).ambiguity(), None);
}

/// `ambiguity()` restates the rules `match_client` classified by, so the two
/// must not drift: every ambiguous result names a reason, every other none.
/// The routes and calls are those of the matching tests above.
#[test]
fn every_ambiguous_result_names_a_reason_and_no_other_does() {
    use cartograph_resolver::matching::AmbiguityReason;

    let index = backend(&[
        ("/orders/{id}", &[HttpMethodHint::Post], "by_id"),
        ("/orders/{slug}", &[HttpMethodHint::Post], "by_slug"),
        ("/orders/latest", &[], "latest"),
        ("/orders/<path:rest>", &[HttpMethodHint::Post], "rest"),
        ("/{name}", &[HttpMethodHint::Get], "any"),
        ("/{path...}", &[], "catch_all"),
        ("/api/orders", &[HttpMethodHint::Get], "list"),
        ("/api/items", &[HttpMethodHint::Get], "first"),
        ("/api/items", &[HttpMethodHint::Get], "second"),
        ("/api/items/", &[HttpMethodHint::Get], "slash"),
        ("/api/token/", &[HttpMethodHint::Post], "token"),
        ("/api/{kind}/", &[HttpMethodHint::Post], "kind"),
        ("/files/<int:pk>/", &[HttpMethodHint::Get], "by_id"),
        ("/files/<path:rest>", &[HttpMethodHint::Get], "serve"),
        ("/", &[HttpMethodHint::Get], "root"),
    ]);
    let literals = [
        "/orders/123",
        "/orders/latest",
        "/orders/a/b",
        "/user_id",
        "/api/orders",
        "/api/items",
        "/api/items/",
        "/api/token/",
        "/api/other/",
        "/files/report/",
        "/files/12/",
        "/",
        "/nowhere/at/all",
    ];
    let templates = [
        "/api/${q}",
        "/api/${x}/",
        "/orders/${id}",
        "/files/${id}/",
        "/${a}/${b}",
    ];
    let mut results = Vec::new();
    for method in [GET, POST, None] {
        for url in literals {
            results.push((url, go(url, method, &index)));
        }
        for url in templates {
            results.push((url, templated(url, method).against(&index)));
        }
    }

    let mut seen = Vec::new();
    for (url, result) in &results {
        match result.ambiguity() {
            Some(reason) => {
                assert_eq!(result.status, MatchStatus::Ambiguous, "{url}: {result:?}");
                if let AmbiguityReason::Tied(n) = reason {
                    assert!(n >= 2 && n <= result.candidates.len(), "{url}: {n}");
                }
                seen.push(std::mem::discriminant(&reason));
            }
            None => assert_ne!(result.status, MatchStatus::Ambiguous, "{url}: {result:?}"),
        }
    }
    // Every reason is exercised, so none can drift unobserved.
    for reason in [
        AmbiguityReason::NoDiscriminatingStaticSegment,
        AmbiguityReason::UnknownValueAgainstLiteral,
        AmbiguityReason::Tied(2),
        AmbiguityReason::IntConverterRefusesLiteral,
    ] {
        assert!(
            seen.contains(&std::mem::discriminant(&reason)),
            "{reason:?} never occurred"
        );
    }
}
