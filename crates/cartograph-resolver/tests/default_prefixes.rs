//! Issue #328, ADR-0026: a route that is served at its path only as long as a
//! setting keeps its default. Such a link is weaker than any whose prefix is
//! proved, says what it rests on, and never wins over a route that is certain to
//! be there.

use cartograph_core::{DefaultKind, PrefixDefault};
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_resolver::dispatch::{Choice, Place, Step};
use cartograph_resolver::matching::AmbiguityReason;
use cartograph_resolver::{
    CanonicalRoute, MatchReason, MatchResult, MatchStatus, NormalizationNote, RouteIndex,
    UnsupportedReason, add_edge_for_match, match_client, normalize_client_call,
    normalize_route_declaration, priors,
};

fn default_of(setting: &str) -> PrefixDefault {
    PrefixDefault {
        setting: setting.to_owned(),
        value: "/api".to_owned(),
        file: "app/config.py".to_owned(),
        line: 18,
        kind: DefaultKind::Setting,
    }
}

/// The routes of a `FastAPI` application, by what is written behind `@app.`.
/// Those that start with `default ` are served under a default, and those with
/// `unknown ` under a prefix that is not known.
fn routes(written: &[&str]) -> Vec<CanonicalRoute> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let served = written.iter().enumerate().map(|(at, written)| {
        let (kind, decorator) = match written.split_once(' ') {
            Some((kind @ ("default" | "unknown"), rest)) => (kind, rest),
            _ => ("", *written),
        };
        let source = format!("@app.{decorator}\ndef handler_{at}(): ...\n");
        let file = analyzer
            .analyze_source("app/routes.py", &source)
            .expect("a source file");
        let mut route = normalize_route_declaration(&file.routes[0], &file.path, file.language);
        match kind {
            "default" => route.dispatch.prefix_defaults = vec![default_of("settings.API")],
            "unknown" => route.notes.push(NormalizationNote::MountPrefixUnknown),
            _ => {}
        }
        route
    });
    served.collect()
}

fn ask(call: &str, routes: Vec<CanonicalRoute>) -> MatchResult {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let source = format!("export const load = (id: string) => {call};\n");
    let file = analyzer
        .analyze_source("web/api.ts", &source)
        .expect("a source file");
    let client = normalize_client_call(&file.http_calls[0], &file.path, file.language);
    match_client(&client, &RouteIndex::build(routes))
}

fn is_near(found: f32, expected: f32) -> bool {
    (found - expected).abs() < 0.000_1
}

/// Every form, once proved and once by a default: the order among them is the
/// same, and the strongest default is below the weakest proved one.
#[test]
fn every_link_by_a_default_is_weaker_than_every_proved_one() {
    let forms = [
        ("get('/api/a')", "axios.get('/api/a')", 0.98),
        ("get('/api/a/{id}')", "axios.get('/api/a/7')", 0.90),
        ("get('/api/a/{id}')", "axios.get(`/api/a/${id}`)", 0.80),
        ("get('/api/a')", "fetch('/api/a')", 0.784),
        ("get('/api/a/{id}')", "fetch('/api/a/7')", 0.72),
        ("get('/api/{p:path}')", "axios.get('/api/a/7')", 0.65),
        ("get('/api/a/{id}')", "fetch(`/api/a/${id}`)", 0.64),
        ("get('/api/{p:path}')", "fetch('/api/a/7')", 0.52),
    ];
    let mut proved = Vec::new();
    let mut by_default = Vec::new();
    for (route, call, expected) in forms {
        let link = |route: &str| {
            let result = ask(call, routes(&[route]));
            let accepted = result.accepted().unwrap_or_else(|| panic!("{call}"));
            (accepted.confidence.get(), result.status)
        };
        let (confidence, _) = link(route);
        assert!(is_near(confidence, expected), "{call}: {confidence}");
        proved.push(confidence);

        let (confidence, status) = link(&format!("default {route}"));
        let lowered = expected * priors::DEFAULT_PREFIX_FACTOR;
        assert!(is_near(confidence, lowered), "{call}: {confidence}");
        assert_eq!(status, MatchStatus::Strong, "{call}: never exact");
        by_default.push(confidence);
    }
    let weakest = proved.iter().copied().fold(1.0, f32::min);
    assert!(by_default.iter().all(|confidence| *confidence < weakest));
}

#[test]
fn a_default_says_so_among_the_reasons_and_in_the_evidence() {
    let mut served = routes(&["default get('/api/a')"]);
    let client = "axios.get('/api/a')";
    let result = ask(client, served.clone());
    let accepted = result.accepted().expect("it is linked");
    assert!(accepted.rests_on_a_default());
    assert!(accepted.reasons.contains(&MatchReason::PrefixIsADefault));

    let mut graph = ArchitectureGraph::new();
    let id = add_edge_for_match(&mut graph, &result, None)
        .unwrap()
        .unwrap();
    let edge = graph.edge(id).unwrap();
    assert_eq!(edge.prefix_defaults(), [default_of("settings.API")]);
    assert_eq!(
        edge.evidence().as_str(),
        "GET /api/a matched GET /api/a at app/routes.py:1 (handler_0); exact HTTP method; every \
         path segment static and equal; the prefix \"/api\" is the default of settings.API in \
         app/config.py:18, which the environment may change"
    );

    // Two defaults are both named, and lower it once.
    let defaults = &mut served[0].dispatch.prefix_defaults;
    defaults.push(default_of("settings.OTHER"));
    let result = ask(client, served);
    assert!(is_near(result.candidates[0].confidence.get(), 0.49));
    let mut graph = ArchitectureGraph::new();
    let id = add_edge_for_match(&mut graph, &result, None)
        .unwrap()
        .unwrap();
    let evidence = graph.edge(id).unwrap().evidence().as_str().to_owned();
    assert!(evidence.contains("may change and the prefix"), "{evidence}");
}

/// What a request comes to when routes by a default and proved ones fit it.
#[test]
fn a_default_never_wins_over_a_route_that_is_certain_to_be_there() {
    use AmbiguityReason::{ProvedRivalOfADefault, Tied};
    let call = "axios.get('/api/a/me')";
    for (written, linked, ambiguity) in [
        // The proved one is the better match, wherever it is declared.
        (
            &["get('/api/a/me')", "default get('/api/a/{id}')"][..],
            Some("handler_0"),
            None,
        ),
        (
            &["default get('/api/a/{id}')", "get('/api/a/me')"],
            Some("handler_1"),
            None,
        ),
        // The one by a default is, but may not be there.
        (
            &["default get('/api/a/me')", "get('/api/a/{id}')"],
            None,
            Some(ProvedRivalOfADefault),
        ),
        (
            &["default get('/api/a/me')", "get('/api/{rest:path}')"],
            None,
            Some(ProvedRivalOfADefault),
        ),
        // Both fit as well.
        (
            &["default get('/api/a/me')", "get('/api/a/me')"],
            None,
            Some(ProvedRivalOfADefault),
        ),
        (
            &["get('/api/a/me')", "default get('/api/a/me')"],
            None,
            Some(Tied(2)),
        ),
        // Among themselves they are compared as any others are.
        (
            &["default get('/api/a/me')", "default get('/api/a/{id}')"],
            Some("handler_0"),
            None,
        ),
        // A page that takes everything shows nothing, and neither does a route
        // whose prefix is not known.
        (
            &["default get('/api/a/me')", "get('/{page:path}')"],
            Some("handler_0"),
            None,
        ),
        (
            &["default get('/api/a/me')", "unknown get('/api/a/{id}')"],
            Some("handler_0"),
            None,
        ),
        // Another method is no rival.
        (
            &["default get('/api/a/me')", "post('/api/a/me')"],
            Some("handler_0"),
            None,
        ),
    ] {
        let result = ask(call, routes(written));
        let accepted = result.accepted();
        let handler = accepted.and_then(|c| c.route.provenance.handler.as_deref());
        assert_eq!(handler, linked, "{written:?}");
        assert_eq!(result.ambiguity(), ambiguity, "{written:?}");
    }

    let result = ask(
        call,
        routes(&["unknown get('/api/a/me')", "default get('/api/a/{id}')"]),
    );
    assert_eq!(
        result.unsupported_reason,
        Some(UnsupportedReason::RoutePrefixUnknown)
    );
}

/// `FastAPI` asks the route that is declared first. When that is there by a
/// default only, the request may as well go on to the next.
#[test]
fn one_that_is_declared_first_by_a_default_does_not_decide_either() {
    let mut served = routes(&["default get('/api/a/{id}')", "get('/api/a/me')"]);
    for (line, route) in (1..).zip(&mut served) {
        let mut at = route.provenance.span;
        at.start_line = line;
        route.dispatch.place = Some(Place {
            choice: Choice::FirstDeclared,
            root: "app".to_owned(),
            is_application: true,
            steps: vec![Step {
                file: "app/main.py".to_owned(),
                scope: None,
                at,
                decorates: None,
            }],
        });
    }
    let call = "axios.get('/api/a/me')";
    let result = ask(call, served.clone());
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert_eq!(
        result.ambiguity(),
        Some(AmbiguityReason::ProvedRivalOfADefault)
    );

    served[0].dispatch.prefix_defaults.clear();
    let result = ask(call, served);
    let accepted = result.accepted().expect("the first takes it");
    assert_eq!(
        accepted.route.provenance.handler.as_deref(),
        Some("handler_0")
    );
}
