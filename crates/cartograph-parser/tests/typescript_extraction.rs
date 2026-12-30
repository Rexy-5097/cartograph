//! Integration tests for TypeScript/TSX extraction.
//!
//! Everything here goes through the crate's public API against the fixtures in
//! `tests/fixtures/`. Assertions are about Cartograph's fact model — symbol
//! kinds, export status, template structure — never about tree-sitter node
//! names, so a grammar upgrade that preserves behaviour cannot break them.

use std::path::PathBuf;

use cartograph_parser::diagnostics::DiagnosticKind;
use cartograph_parser::model::{
    Callee, ConcatPart, ExportStatus, FileAnalysis, HttpMethodHint, ParseStatus, SourceLanguage,
    StringFact, SymbolKind, TemplatePart, UrlObservation,
};
use cartograph_parser::{Analyzer, ParserError};

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn analyze(fixture: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_file(&fixtures_root(), fixture)
        .expect("fixture path is valid")
}

// ── Imports ─────────────────────────────────────────────────────────

#[test]
fn extracts_every_import_form() {
    let analysis = analyze("imports.ts");
    assert_eq!(analysis.status, ParseStatus::Complete);
    assert_eq!(analysis.imports.len(), 7);

    let default = &analysis.imports[0];
    assert_eq!(default.specifier, "./api");
    assert_eq!(default.default_name.as_deref(), Some("defaultExport"));

    let namespace = &analysis.imports[1];
    assert_eq!(namespace.specifier, "node:path");
    assert_eq!(namespace.namespace_name.as_deref(), Some("path"));

    let named_import = &analysis.imports[2];
    let imported: Vec<_> = named_import
        .named
        .iter()
        .map(|n| n.imported.as_str())
        .collect();
    assert_eq!(imported, ["one", "two"]);

    let aliased = &analysis.imports[3];
    assert_eq!(aliased.named[0].imported, "original");
    assert_eq!(aliased.named[0].local.as_deref(), Some("renamed"));

    let type_only = &analysis.imports[4];
    assert!(type_only.type_only, "`import type` is marked type-only");

    let mixed = &analysis.imports[5];
    assert_eq!(mixed.default_name.as_deref(), Some("mixed"));
    assert_eq!(mixed.named[0].imported, "named");

    let side_effect = &analysis.imports[6];
    assert_eq!(side_effect.specifier, "./side-effect");
    assert!(side_effect.default_name.is_none() && side_effect.named.is_empty());
}

#[test]
fn import_specifiers_are_not_duplicated_as_string_facts() {
    let analysis = analyze("imports.ts");
    assert!(
        analysis.strings.is_empty(),
        "specifier strings belong to their Import facts: {:?}",
        analysis.strings
    );
}

#[test]
fn imports_carry_one_based_locations() {
    let analysis = analyze("imports.ts");
    // Line 1 is the comment; the first import is line 2.
    assert_eq!(analysis.imports[0].span.start_line, 2);
    assert_eq!(analysis.imports[0].span.start_column, 1);
}

// ── Symbols ─────────────────────────────────────────────────────────

fn find<'a>(analysis: &'a FileAnalysis, name: &str) -> &'a cartograph_parser::model::Symbol {
    analysis
        .symbols
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("symbol `{name}` not extracted"))
}

#[test]
fn extracts_declarations_with_kind_export_and_asyncness() {
    let analysis = analyze("symbols.ts");
    assert_eq!(analysis.status, ParseStatus::Complete);

    assert_eq!(find(&analysis, "plain").kind, SymbolKind::Function);
    assert_eq!(find(&analysis, "plain").export, ExportStatus::Exported);
    assert!(!find(&analysis, "plain").is_async);

    assert!(find(&analysis, "fetchOrders").is_async);

    assert_eq!(find(&analysis, "Cart").kind, SymbolKind::Class);
    assert_eq!(find(&analysis, "Order").kind, SymbolKind::Interface);
    assert_eq!(find(&analysis, "OrderId").kind, SymbolKind::TypeAlias);
    assert_eq!(find(&analysis, "Status").kind, SymbolKind::Enum);
    assert_eq!(find(&analysis, "counter").kind, SymbolKind::Variable);
}

#[test]
fn methods_know_their_enclosing_class_and_nested_functions_their_host() {
    let analysis = analyze("symbols.ts");

    let add = find(&analysis, "add");
    assert_eq!(add.kind, SymbolKind::Method);
    assert_eq!(add.enclosing.as_deref(), Some("Cart"));

    let sync = find(&analysis, "sync");
    assert!(sync.is_async);
    assert_eq!(sync.enclosing.as_deref(), Some("Cart"));

    let nested = find(&analysis, "nested");
    assert_eq!(nested.enclosing.as_deref(), Some("inner_host"));

    assert_eq!(find(&analysis, "plain").enclosing, None);
}

#[test]
fn export_clause_and_export_default_identifier_mark_symbols_after_the_fact() {
    let analysis = analyze("symbols.ts");
    assert_eq!(
        find(&analysis, "BASE").export,
        ExportStatus::Exported,
        "`export {{ BASE }}` marks the earlier declaration"
    );
    assert_eq!(
        find(&analysis, "Hidden").export,
        ExportStatus::DefaultExported,
        "`export default Hidden` marks the earlier declaration"
    );
    assert_eq!(find(&analysis, "counter").export, ExportStatus::NotExported);
}

#[test]
fn anonymous_default_export_is_named_default() {
    let analysis = analyze("default_fn.ts");
    let symbol = find(&analysis, "default");
    assert_eq!(symbol.kind, SymbolKind::Function);
    assert_eq!(symbol.export, ExportStatus::DefaultExported);
}

// ── Calls ───────────────────────────────────────────────────────────

#[test]
fn extracts_identifier_member_chain_and_new_calls() {
    let analysis = analyze("calls.ts");
    let rendered: Vec<(String, bool)> = analysis
        .calls
        .iter()
        .map(|c| (c.callee.to_string(), c.is_new))
        .collect();

    assert!(rendered.contains(&("foo".into(), false)));
    assert!(rendered.contains(&("console.log".into(), false)));
    assert!(rendered.contains(&("a.b.c".into(), false)));
    assert!(rendered.contains(&("Foo".into(), true)), "new Foo(42)");
    assert!(rendered.contains(&("this_is_fine".into(), false)));
}

#[test]
fn call_argument_counts_are_recorded() {
    let analysis = analyze("calls.ts");
    let foo = analysis
        .calls
        .iter()
        .find(|c| c.callee.to_string() == "foo")
        .unwrap();
    assert_eq!(foo.argument_count, 2);

    let new_foo = analysis.calls.iter().find(|c| c.is_new).unwrap();
    assert_eq!(new_foo.argument_count, 1);
}

#[test]
fn unreliable_callees_are_skipped_not_guessed() {
    let analysis = analyze("calls.ts");
    for call in &analysis.calls {
        let rendered = call.callee.to_string();
        assert!(
            !rendered.contains('[') && !rendered.contains('('),
            "computed/IIFE callee leaked into facts: {rendered}"
        );
    }
    // The two skipped shapes reduce the total: 5 recorded, not 7.
    assert_eq!(analysis.calls.len(), 5);
}

#[test]
fn member_callee_preserves_the_object_chain() {
    let analysis = analyze("calls.ts");
    let chain = analysis
        .calls
        .iter()
        .find(|c| c.callee.to_string() == "a.b.c")
        .unwrap();
    match &chain.callee {
        Callee::Member { object, property } => {
            assert_eq!(object, &["a", "b"]);
            assert_eq!(property, "c");
        }
        other @ Callee::Identifier { .. } => panic!("expected member callee, got {other:?}"),
    }
}

// ── Strings ─────────────────────────────────────────────────────────

#[test]
fn extracts_literals_including_empty_and_escaped() {
    let analysis = analyze("strings.ts");
    let literals: Vec<&str> = analysis
        .strings
        .iter()
        .filter_map(|s| match s {
            StringFact::Literal { value, .. } => Some(value.as_str()),
            _ => None,
        })
        .collect();
    assert!(literals.contains(&"/api/v1"));
    assert!(literals.contains(&"hello world"));
    assert!(literals.contains(&""), "empty string is still a fact");
    assert!(
        literals.contains(&r"line\nbreak"),
        "escapes preserved as written, not interpreted: {literals:?}"
    );
}

#[test]
fn template_structure_is_preserved_not_resolved() {
    let analysis = analyze("strings.ts");
    let template = analysis
        .strings
        .iter()
        .find_map(|s| match s {
            StringFact::Template { parts, .. } if parts.len() > 1 => Some(parts),
            _ => None,
        })
        .expect("the BASE/orders template is extracted");

    // `${BASE}/orders/${orderId}` -> [Expr(BASE), Text(/orders/), Expr(orderId)]
    assert_eq!(template.len(), 3);
    match (&template[0], &template[1], &template[2]) {
        (
            TemplatePart::Expression { source: first, .. },
            TemplatePart::Text { value },
            TemplatePart::Expression { source: second, .. },
        ) => {
            assert_eq!(first, "BASE");
            assert_eq!(value, "/orders/");
            assert_eq!(second, "orderId");
        }
        other => panic!("template structure lost: {other:?}"),
    }
}

#[test]
fn substitution_free_template_is_a_single_text_part() {
    let analysis = analyze("strings.ts");
    let simple = analysis
        .strings
        .iter()
        .find_map(|s| match s {
            StringFact::Template { parts, .. } if parts.len() == 1 => Some(parts),
            _ => None,
        })
        .expect("`just text` template extracted");
    assert_eq!(
        simple[0],
        TemplatePart::Text {
            value: "just text".into()
        }
    );
}

#[test]
fn string_concatenation_is_flattened_with_operands_in_order() {
    let analysis = analyze("strings.ts");
    let concat = analysis
        .strings
        .iter()
        .find_map(|s| match s {
            StringFact::Concatenation { parts, .. } => Some(parts),
            _ => None,
        })
        .expect("\"pre\" + BASE + \"post\" extracted");

    assert_eq!(
        concat,
        &vec![
            ConcatPart::Literal {
                value: "pre".into()
            },
            ConcatPart::Expression {
                source: "BASE".into()
            },
            ConcatPart::Literal {
                value: "post".into()
            },
        ]
    );
}

#[test]
fn numeric_addition_is_not_a_concatenation_fact() {
    let analysis = analyze("strings.ts");
    let concats = analysis
        .strings
        .iter()
        .filter(|s| matches!(s, StringFact::Concatenation { .. }))
        .count();
    assert_eq!(concats, 1, "only the string-bearing chain is recorded");
}

// ── HTTP observations ───────────────────────────────────────────────

#[test]
fn observes_fetch_and_client_verbs_with_method_hints() {
    let analysis = analyze("http.ts");
    let by_callee: Vec<(String, Option<HttpMethodHint>)> = analysis
        .http_calls
        .iter()
        .map(|h| (h.callee.clone(), h.method_hint))
        .collect();

    assert!(
        by_callee.contains(&("fetch".into(), None)),
        "bare fetch: method unknown, NOT defaulted to GET"
    );
    assert!(
        by_callee.contains(&("fetch".into(), Some(HttpMethodHint::Post))),
        "options.method literal read"
    );
    assert!(by_callee.contains(&("axios.get".into(), Some(HttpMethodHint::Get))));
    assert!(by_callee.contains(&("axios.post".into(), Some(HttpMethodHint::Post))));
    assert!(by_callee.contains(&("client.get".into(), Some(HttpMethodHint::Get))));
}

#[test]
fn non_literal_method_option_stays_unknown() {
    let analysis = analyze("http.ts");
    let dynamic_method = analysis
        .http_calls
        .iter()
        .filter(|h| h.callee == "fetch")
        .filter(|h| h.method_hint.is_none())
        .count();
    // Both `fetch("/orders")` and the dynamicMethod variant: unknown, not guessed.
    assert_eq!(dynamic_method, 2);
}

#[test]
fn map_get_is_not_observed_but_pathlike_unknown_client_is() {
    let analysis = analyze("http.ts");
    assert!(
        !analysis.http_calls.iter().any(|h| h.callee == "routes.get"),
        "a Map lookup is not an HTTP call"
    );
    assert!(
        analysis.http_calls.iter().any(|h| h.callee == "widget.get"),
        "unknown object with a path-like argument is observed"
    );
    // ...but both remain in the ordinary call-site facts:
    assert!(
        analysis
            .calls
            .iter()
            .any(|c| c.callee.to_string() == "routes.get")
    );
}

#[test]
fn template_urls_stay_templates_in_observations() {
    let analysis = analyze("http.ts");
    let template_url = analysis
        .http_calls
        .iter()
        .find(|h| h.callee == "axios.post")
        .expect("axios.post observed");
    match &template_url.url {
        UrlObservation::Template { parts } => {
            assert!(
                parts.iter().any(
                    |p| matches!(p, TemplatePart::Expression { source, .. } if source == "BASE")
                ),
                "template expression structure preserved for M05"
            );
        }
        other => panic!("template URL must not be flattened or resolved: {other:?}"),
    }
}

// ── TSX ─────────────────────────────────────────────────────────────

#[test]
fn tsx_component_extracts_like_typescript() {
    let analysis = analyze("component.tsx");
    assert_eq!(analysis.language, SourceLanguage::Tsx);
    assert_eq!(analysis.status, ParseStatus::Complete);

    let component = find(&analysis, "CheckoutButton");
    assert_eq!(component.kind, SymbolKind::Function);
    assert_eq!(component.export, ExportStatus::Exported);

    let on_submit = find(&analysis, "onSubmit");
    assert!(on_submit.is_async);
    assert_eq!(on_submit.enclosing.as_deref(), Some("CheckoutButton"));

    assert!(analysis.imports.iter().any(|i| i.specifier == "react"));
    assert!(
        analysis.http_calls.iter().any(|h| h.callee == "axios.post"),
        "the HTTP observation inside the component is found"
    );
}

// ── Error tolerance ─────────────────────────────────────────────────

#[test]
fn malformed_file_still_yields_facts_from_valid_regions() {
    let analysis = analyze("malformed.ts");
    assert_eq!(analysis.status, ParseStatus::CompleteWithErrors);
    assert!(
        !analysis.diagnostics.is_empty(),
        "the broken region produces diagnostics"
    );
    assert!(
        analysis.imports.iter().any(|i| i.specifier == "./good"),
        "imports before the damage survive"
    );
    assert!(
        analysis.symbols.iter().any(|s| s.name == "fine"),
        "declarations before the damage survive"
    );
    assert!(
        analysis.strings.iter().any(|s| matches!(
            s,
            StringFact::Literal { value, .. } if value == "/still/extracted"
        )),
        "facts after the damage survive"
    );
}

#[test]
fn diagnostics_have_locations_and_carry_no_source_text() {
    let analysis = analyze("malformed.ts");
    for diagnostic in &analysis.diagnostics {
        assert!(
            !diagnostic.message.contains("broken(") && !diagnostic.message.contains("good"),
            "diagnostic message quotes source text: {}",
            diagnostic.message
        );
    }
    assert!(
        analysis.diagnostics.iter().any(|d| d.span.is_some()),
        "syntax diagnostics point at where the problem is"
    );
}

#[test]
fn non_utf8_file_fails_softly_with_a_diagnostic() {
    let analysis = analyze("invalid-utf8.ts");
    assert_eq!(analysis.status, ParseStatus::Failed);
    assert_eq!(analysis.diagnostics.len(), 1);
    assert_eq!(analysis.diagnostics[0].kind, DiagnosticKind::NotUtf8);
    assert!(analysis.symbols.is_empty());
}

#[test]
fn missing_file_fails_softly_rather_than_erroring() {
    let analysis = Analyzer::new()
        .unwrap()
        .analyze_file(&fixtures_root(), "does-not-exist.ts")
        .expect("a missing file is a diagnostic, not a ParserError");
    assert_eq!(analysis.status, ParseStatus::Failed);
    assert_eq!(analysis.diagnostics[0].kind, DiagnosticKind::Unreadable);
}

// ── API contract ────────────────────────────────────────────────────

#[test]
fn absolute_and_traversal_paths_are_refused() {
    let mut analyzer = Analyzer::new().unwrap();
    assert!(matches!(
        analyzer.analyze_source("/etc/passwd.ts", ""),
        Err(ParserError::InvalidPath(_))
    ));
    assert!(matches!(
        analyzer.analyze_source("../outside.ts", ""),
        Err(ParserError::InvalidPath(_))
    ));
}

#[test]
fn unsupported_extensions_are_refused_not_guessed() {
    let mut analyzer = Analyzer::new().unwrap();
    // `.py` became supported at M02, so the unsupported case now uses a
    // language no extractor claims. Guessing a grammar from unknown source
    // would fabricate facts.
    assert!(matches!(
        analyzer.analyze_source("main.go", "package main"),
        Err(ParserError::UnsupportedLanguage { .. })
    ));
    assert!(matches!(
        analyzer.analyze_source("README.md", "# hello"),
        Err(ParserError::UnsupportedLanguage { .. })
    ));
}

/// What the graph calls each declaration (#301) is not serialised either.
fn forget_names(analysis: &mut FileAnalysis) {
    for symbol in &mut analysis.symbols {
        symbol.qualified.clear();
        symbol.container = None;
    }
    for call in &mut analysis.http_calls {
        call.caller = None;
    }
}

#[test]
fn analysis_round_trips_through_json() {
    let mut analysis = analyze("component.tsx");
    let json = serde_json::to_string(&analysis).unwrap();
    let back: FileAnalysis = serde_json::from_str(&json).unwrap();
    // The axios facts (#175) are `#[serde(skip)]`: the resolver reads them,
    // and the `parse --json` shape is versioned, so they are not in the JSON
    // and come back empty. Every serialised field must still round-trip.
    analysis.axios = cartograph_parser::model::AxiosFacts::default();
    // Nor are the other clients' (#248).
    analysis.clients = cartograph_parser::clients::ClientFacts::default();
    // So are the facts a member call is followed by (#252).
    analysis.receivers = cartograph_parser::model::ReceiverFacts::default();
    // And those a described request is followed by (#300).
    analysis.handed_on = cartograph_parser::model::HandedOn::default();
    // And what a function does with a path it is given (#316).
    analysis.path_facts = cartograph_parser::model::PathFacts::default();
    // And what a request's URL is made of (#343).
    analysis.url_values = cartograph_parser::url_values::UrlValues::default();
    for call in &mut analysis.calls {
        call.local_binding = None;
    }
    forget_names(&mut analysis);
    assert_eq!(analysis, back);
}

// ── M07 regression: a server route declaration is not a client call ──

/// `PostHog`, `services/agent-proxy/src/hono/public-routes.ts:30` and two more.
///
/// `Express` and `Hono` declare routes with the same syntax a client uses to call
/// one. At M07 three such declarations in `PostHog`'s Node services produced
/// `HttpCall` edges to a Python `/_health` endpoint in an unrelated service.
#[test]
fn an_express_or_hono_route_declaration_is_not_an_http_call() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "services/proxy/src/routes.ts",
            r"
export function registerPublicRoutes(app) {
  app.get('/_health', (c) => c.json({ status: 'ok' }));
  app.post('/_reload', function (req, res) { res.end(); });
}
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "route declarations were recorded as client calls: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_known_client_passing_a_callback_is_still_a_request() {
    // Node's own `http.get(url, callback)` passes a function and is a real
    // request. The rule must not confuse it with a route registration.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/fetchData.ts",
            r"
http.get('/api/orders', (res) => { res.resume(); });
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 1, "{:?}", analysis.http_calls);
}

#[test]
fn an_ordinary_client_call_with_options_is_unaffected() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            r"
apiClient.post('/api/orders', { body: payload });
fetch('/api/items', { method: 'PUT' });
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 2, "{:?}", analysis.http_calls);
}

/// `PostHog`, `nodejs/src/common/api/router.ts:45`.
///
/// The M07 acceptance audit found one false positive in the whole corpus:
/// `app.get('/_metrics', getMetrics)`, an Express registration with a *named*
/// handler, matched to a Django view. A registration passes handlers —
/// written inline or referenced by name — and never request options.
#[test]
fn a_route_registered_with_a_named_handler_is_not_a_request() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "services/proxy/src/routes.ts",
            r"
app.get('/_metrics', getMetrics);
router.get('/items', handleItems);
app.get('/guarded', requireAuth, handleGuarded);
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "a named-handler registration became a request: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_request_passing_options_by_reference_is_unaffected_for_a_known_client() {
    // The boundary. A known HTTP client keeps its meaning whatever it is
    // passed, because `http.get(url, callback)` is a real Node request.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            r"
http.get('/api/orders', onResponse);
client.post('/api/orders', payload);
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 2, "{:?}", analysis.http_calls);
}

// ── M07 remediation: requests described by a configuration object ────

/// Airflow, `ui/openapi-gen/requests/services.gen.ts:3667`.
///
/// The shape every generated client in the M07 corpus uses, and the reason
/// only twelve of 1,458 `HttpCall` edges had a TypeScript client.
#[test]
fn a_request_configuration_object_is_an_http_observation() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "ui/openapi-gen/requests/services.gen.ts",
            r"
export class PoolService {
    public static postPool(data) {
        return __request(OpenAPI, {
            method: 'POST',
            url: '/api/v2/pools',
            body: data.requestBody,
        });
    }
}
",
        )
        .expect("fixture parses");

    assert_eq!(analysis.http_calls.len(), 1, "{:?}", analysis.http_calls);
    let call = &analysis.http_calls[0];
    assert_eq!(call.method_hint, Some(HttpMethodHint::Post));
    assert_eq!(
        call.url,
        UrlObservation::Literal {
            value: "/api/v2/pools".to_owned()
        }
    );
}

/// full-stack-fastapi, `frontend/src/client/sdk.gen.ts`.
///
/// A parenthesised callee the shape rules cannot name, whose URL is still
/// stated literally in the options object.
#[test]
fn a_configuration_object_is_read_whatever_the_callee_looks_like() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/client/sdk.gen.ts",
            r"
export class ItemsService {
    public static readItems(options) {
        return (options?.client ?? client).get({
            url: '/api/v1/items/',
            responseType: 'json',
        });
    }
}
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 1, "{:?}", analysis.http_calls);
    assert_eq!(
        analysis.http_calls[0].url,
        UrlObservation::Literal {
            value: "/api/v1/items/".to_owned()
        }
    );
    // The object states no `method`, but the callee spells one. `.get` is a
    // GET — written down, not inferred.
    assert_eq!(
        analysis.http_calls[0].method_hint,
        Some(HttpMethodHint::Get)
    );
}

/// Superset, `superset-frontend/src/**`.
#[test]
fn an_endpoint_property_is_read_like_a_url() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/actions.ts",
            r"
export function fetchCharts() {
  return SupersetClient.get({ endpoint: '/api/v1/chart/' });
}
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 1, "{:?}", analysis.http_calls);
    assert_eq!(
        analysis.http_calls[0].url,
        UrlObservation::Literal {
            value: "/api/v1/chart/".to_owned()
        }
    );
}

#[test]
fn a_routing_table_is_never_read_as_an_http_call() {
    // The false-positive class this rule is shaped around. React Router, Vue
    // Router and TanStack all describe screens with `{ path: "/orders" }`.
    // Accepting `path` as a URL key would turn a frontend's own route table
    // into outbound requests — more false positives than the rule finds true
    // ones.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/routes.tsx",
            r"
export const routes = [
  { path: '/orders', element: Orders },
  { path: '/orders/:id', element: OrderDetail },
];
createBrowserRouter([{ path: '/settings', element: Settings }]);
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "a routing table became HTTP calls: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_configuration_object_without_a_path_like_url_is_refused() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/config.ts",
            r"
configure({ url: baseUrl, method: 'POST' });
track({ url: 'analytics-event', name: 'click' });
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "a non-literal or non-path url became an observation: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_templated_configuration_url_keeps_its_unknown_parts() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/client.ts",
            "export function get(id) { return request({ method: 'GET', url: `/api/v2/pools/${id}` }); }\n",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 1, "{:?}", analysis.http_calls);
    assert!(
        matches!(analysis.http_calls[0].url, UrlObservation::Template { .. }),
        "an interpolated URL must stay a template: {:?}",
        analysis.http_calls[0].url
    );
}

// ── M07 acceptance: a handler is a handler however it is produced ────
//
// Three shapes of the same family, found one at a time on real repositories:
// an inline function (M07 remediation), a named reference (PR #12), and a
// factory call (this). Each was a server route registration matched to an
// unrelated Python endpoint. They are asserted together so the family cannot
// be closed a third of the way again.

/// The exact shape the M07 acceptance audit halted on.
///
/// `PostHog`, `nodejs/src/common/api/router.ts:43`. Matched to
/// `services/stripe-mock/src/stripe_mock/main.py:76` — a different service.
#[test]
fn a_factory_call_handler_is_not_an_http_request() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "nodejs/src/common/api/router.ts",
            r"
export function setupCommonRoutes(app, services) {
    app.get('/_health', buildGetHealth(services));
    app.get('/_ready', buildGetHealth(services));
    return app;
}
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "a factory-call route handler became a request: {:?}",
        analysis.http_calls
    );
}

#[test]
fn every_route_registration_shape_is_refused() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "services/proxy/src/routes.ts",
            r"
export function register(app, handlers, factory) {
    app.get('/a', (req, res) => res.end());
    app.post('/b', function (req, res) { res.end(); });
    app.get('/c', handler);
    app.get('/d', handlers.health);
    app.get('/e', buildHealthHandler());
    app.get('/f', buildHealthHandler(services));
    app.get('/g', factory.createHandler());
    app.get('/h', requireAuth, handleGuarded);
}
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "a route registration became a request: {:?}",
        analysis.http_calls
    );
}

/// The control the rule must not break.
///
/// Without this the fix could be "reject every call expression", which would
/// silence the false positive by deleting real requests too.
#[test]
fn a_known_http_client_still_makes_requests_whatever_it_is_passed() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            r"
http.get('/api/orders', callback);
http.get('/api/items', makeCallback());
http.get('/api/users', factory.makeCallback());
client.post('/api/orders', payload);
axios.get('/api/charts', buildOptions());
api.put('/api/pools', { body: payload });
",
        )
        .expect("fixture parses");
    assert_eq!(
        analysis.http_calls.len(),
        6,
        "a known client's requests were suppressed: {:?}",
        analysis.http_calls
    );
}

#[test]
fn an_unknown_receiver_passing_options_is_still_a_request() {
    // The other side of the boundary: options, not handlers. A request may be
    // made by any object, and an object literal argument is not a handler.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/service.ts",
            r"
svc.post('/api/orders', { body: payload });
svc.get('/api/orders');
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 2, "{:?}", analysis.http_calls);
}

#[test]
fn the_configuration_object_form_is_unaffected_by_the_handler_rule() {
    // Zulip's real frontend requests, which must survive every tightening.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "web/src/reload.ts",
            r"
void channel.get({ url: '/compatibility', success() { done(); } });
void channel.post({ url: '/emails/', data });
",
        )
        .expect("fixture parses");
    assert_eq!(analysis.http_calls.len(), 2, "{:?}", analysis.http_calls);
}

/// BUG-0008: a client is recognised by its import binding, not by its name.
///
/// CVAT's API layer (`cvat-core/src/server-proxy.ts`) imports axios as `Axios`
/// and builds every URL as `${backendAPI}/…`. Neither the name list nor the
/// literal-path rule accepted those calls, so 121 requests were never observed.
#[test]
fn a_receiver_bound_to_an_axios_import_makes_requests_whatever_its_name() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/server-proxy.ts",
            r"
import Axios from 'axios';
import * as ax from 'axios';
import { default as Http } from 'axios';
import config from './config';

export async function about(): Promise<void> {
    const { backendAPI } = config;
    await Axios.get(`${backendAPI}/server/about`);
}
export async function login(): Promise<void> {
    await ax.post(`${config.backendAPI}/auth/login`, {});
}
export async function remove(id: number): Promise<void> {
    await Http.delete(`${config.backendAPI}/tasks/${id}`);
}
",
        )
        .expect("fixture parses");
    let callees: Vec<String> = analysis
        .http_calls
        .iter()
        .map(|c| format!("{:?}", c.callee))
        .collect();
    assert_eq!(
        analysis.http_calls.len(),
        3,
        "a request through an axios import was not observed: {callees:?}"
    );
}

/// The controls: a binding decides, so a lookalike name with no axios import,
/// a type-only import, and an `Axios` from some other module are not clients,
/// and an expression-headed URL alone still does not make a request.
#[test]
fn a_lookalike_receiver_without_an_axios_binding_is_not_a_client() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/cache.ts",
            r"
import type AxiosType from 'axios';
import Axios from './axios-like';

const cache = new Map<string, string>();
export function lookups(key: string, AxiosType: Map<string, string>): void {
    cache.get(`${key}/children`);
    Axios.get(`${key}/children`);
    AxiosType.get(`${key}/children`);
}
",
        )
        .expect("fixture parses");
    assert!(
        analysis.http_calls.is_empty(),
        "a non-client lookup was observed as a request: {:?}",
        analysis.http_calls
    );
}

// ---- T-004: a function bound to a name encloses what its body does -------

/// The enclosing scope of the request on each line, by line number.
fn enclosing_by_line(path: &str, source: &str) -> Vec<(u32, Option<String>)> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer.analyze_source(path, source).expect("analyses");
    analysis
        .http_calls
        .iter()
        .map(|call| (call.span.start_line, call.enclosing.clone()))
        .collect()
}

/// A request on `line`, enclosed by the function called `name`.
fn at(line: u32, name: &str) -> (u32, Option<String>) {
    (line, Some(name.to_owned()))
}

#[test]
fn a_module_scope_arrow_function_encloses_its_requests() {
    let calls = enclosing_by_line(
        "src/api.ts",
        "export const loadOrders = () => fetch('/api/orders');
const saveOrder = async (order) => {
  return fetch('/api/orders', { method: 'POST' });
};
export { saveOrder };
export const removeOrder = async function (id) {
  return fetch('/api/orders/1', { method: 'DELETE' });
};
let patchOrder = function* () {
  yield fetch('/api/orders/2', { method: 'PATCH' });
};
",
    );
    // `let` may be reassigned, so only `const` names its function
    // (second review, S-11).
    assert_eq!(
        calls,
        vec![
            at(1, "loadOrders"),
            at(3, "saveOrder"),
            at(7, "removeOrder"),
            (10, None),
        ]
    );
}

#[test]
fn a_typed_or_asserted_arrow_function_is_still_that_function() {
    let calls = enclosing_by_line(
        "src/api.ts",
        "type Loader = () => Promise<Response>;
export const typed: Loader = () => fetch('/api/a');
export const asserted = (() => fetch('/api/b')) as Loader;
export const wrapped = ((() => fetch('/api/c')));
export const checked = (() => fetch('/api/d')) satisfies Loader;
",
    );
    assert_eq!(
        calls,
        vec![
            at(2, "typed"),
            at(3, "asserted"),
            at(4, "wrapped"),
            at(5, "checked"),
        ]
    );
}

#[test]
fn an_anonymous_default_export_encloses_its_requests_as_default() {
    assert_eq!(
        enclosing_by_line("src/a.ts", "export default () => fetch('/api/orders');\n"),
        vec![at(1, "default")]
    );
    assert_eq!(
        enclosing_by_line(
            "src/b.ts",
            "export default async function () {\n  return fetch('/api/orders');\n}\n"
        ),
        vec![at(2, "default")]
    );
}

#[test]
fn a_class_field_holding_a_function_stays_with_its_class() {
    // Review R-08: naming the field would give it the node of any module
    // function called `list`. The request stays attributed to the class.
    let calls = enclosing_by_line(
        "src/api.ts",
        "export class OrderApi {
  list = () => fetch('/api/orders');
  create(order) {
    return fetch('/api/orders', { method: 'POST' });
  }
}
",
    );
    assert_eq!(calls, vec![at(2, "OrderApi"), at(4, "create")]);
}

#[test]
fn a_function_inside_a_module_level_callback_is_not_a_module_function() {
    // Review R-07: inside `memo(() => { ... })` no named scope is open, but
    // `submit` is local to the callback. Naming it would create a file-level
    // `submit` that any `submit()` in the file appears to call.
    let calls = enclosing_by_line(
        "src/form.tsx",
        "export const Form = memo(() => {
  const submit = () => fetch('/api/a');
  return null;
});
describe('x', () => {
  const load = async () => fetch('/api/b');
});
",
    );
    assert_eq!(calls, vec![(2, None), (6, None)]);
}

#[test]
fn a_function_nested_in_a_named_function_keeps_its_host_as_the_scope() {
    // Unchanged behaviour: a local arrow function is part of its host.
    let calls = enclosing_by_line(
        "src/hooks.ts",
        "export function useOrders() {
  const inner = () => fetch('/api/orders');
  return inner();
}
export const useItems = () => {
  const load = async () => fetch('/api/items');
  return load;
};
",
    );
    assert_eq!(calls, vec![at(2, "useOrders"), at(6, "useItems")]);
}

#[test]
fn a_binding_that_is_not_itself_a_function_encloses_nothing() {
    // A value computed at module scope is not a function, and a function
    // handed to a wrapper call is not bound to the declared name: what
    // `debounce` returns is not known here. These stay at module scope rather
    // than being given a name that may be wrong. A function kept in an object
    // literal is not bound to the declared name either; its property key
    // names it (#166, below).
    let calls = enclosing_by_line(
        "src/misc.ts",
        "const response = fetch('/api/a');
export const debounced = debounce(() => fetch('/api/b'), 100);
",
    );
    assert_eq!(calls, vec![(1, None), (2, None)]);
}

// ---- #166: an object-literal property function is named by its key --------

#[test]
fn an_object_literal_property_function_encloses_its_requests() {
    // The issue's reproduction, and every way of writing the property: an
    // arrow function, a function expression, a method shorthand (named
    // before #166) and a quoted key that is an identifier.
    let calls = enclosing_by_line(
        "web/store.ts",
        r#"import axios from "axios";
export const store = {
  fetchIcons: async () => {
    const r = await axios.get("/icons/");
    return r.data;
  },
  saveIcon: async function (icon) {
    return axios.post("/icons/", icon);
  },
  removeIcon(id) {
    return axios.delete("/icons/1/");
  },
  "renameIcon": () => axios.patch("/icons/1/"),
  typed: (() => axios.get("/icons/typed/")) as Loader,
};
export function loadIcons() {
  return axios.get("/icons/");
}
"#,
    );
    assert_eq!(
        calls,
        vec![
            at(4, "fetchIcons"),
            at(8, "saveIcon"),
            at(11, "removeIcon"),
            at(13, "renameIcon"),
            at(14, "typed"),
            at(17, "loadIcons"),
        ]
    );
}

#[test]
fn a_zustand_store_method_is_named_by_its_key() {
    // InvenTree's `IconState.tsx`: the object is returned by an anonymous
    // callback handed to `create`, so no named scope is open around it. The
    // property is still a member reachable as `useIconState.getState()
    // .fetchIcons`, not a local like the `submit` of R-07.
    let calls = enclosing_by_line(
        "src/states/IconState.tsx",
        r#"import { create } from "zustand";
import { api } from "../App";
export const useIconState = create<IconState>()((set, get) => ({
  hasLoaded: false,
  fetchIcons: async () => {
    if (get().hasLoaded) return;
    await api.get("/api/icons/").then((response) => set({ packs: response.data }));
  },
}));
export const useOther = create((set) => ({ load: () => fetch("/api/other/") }));
"#,
    );
    assert_eq!(calls, vec![at(7, "fetchIcons"), at(10, "load")]);
}

#[test]
fn a_nested_object_property_function_is_named_by_its_own_key() {
    // The key whose value is the function names it, as a class method is
    // named `create`, not `OrderApi.create`: node names are never qualified.
    let calls = enclosing_by_line(
        "src/api.ts",
        "export const api = {
  orders: {
    list: () => fetch('/api/orders'),
    detail: { load: async () => fetch('/api/orders/1') },
  },
};
",
    );
    assert_eq!(calls, vec![at(3, "list"), at(4, "load")]);
}

#[test]
fn a_property_function_inside_a_named_function_keeps_its_host() {
    // As with a local `const f = () => …` (T-004), a named function already
    // encloses the request; the property does not replace its host.
    let calls = enclosing_by_line(
        "src/hooks.ts",
        "export function useOrders() {
  return { load: () => fetch('/api/orders') };
}
export const useItems = () => ({ load: async () => fetch('/api/items') });
export class OrderApi {
  defaults = { load: () => fetch('/api/defaults') };
}
",
    );
    assert_eq!(
        calls,
        vec![at(2, "useOrders"), at(4, "useItems"), at(6, "OrderApi")]
    );
}

#[test]
fn a_property_function_whose_key_names_no_identifier_stays_unnamed() {
    // A computed key's value is not known here, so naming it would be a
    // guess. A numeric key or a string that is not an identifier (a path,
    // say) is no name a function could be called by with `.`, and every
    // function node is named by an identifier; a node called `/api/c` would
    // read as a route. A function passed through a wrapper call is not the
    // property's value, as with `const f = debounce(…)`. All of these keep
    // the behaviour they had before #166.
    let calls = enclosing_by_line(
        "src/misc.ts",
        "const key = 'load';
export const a = { [key]: () => fetch('/api/a') };
export const b = { 0: () => fetch('/api/b') };
export const c = { '/api/c': () => fetch('/api/c') };
export const d = { 'load-d': () => fetch('/api/d') };
export const e = { load: debounce(() => fetch('/api/e'), 100) };
export const f = { ['load']: () => fetch('/api/f') };
",
    );
    assert_eq!(
        calls,
        vec![
            (2, None),
            (3, None),
            (4, None),
            (5, None),
            (6, None),
            (7, None)
        ]
    );
}

#[test]
fn a_property_sharing_a_module_functions_name_stays_unnamed() {
    // Review of #166: a function node is identified by kind, name and file,
    // so a property `fetchIcons` named beside a module function `fetchIcons`
    // credited the property's request to the function. The function keeps
    // its own request; the property's stays with the file.
    let calls = enclosing_by_line(
        "web/s.ts",
        "export function fetchIcons() { return fetch('/api/real'); }
export const b = { fetchIcons: () => fetch('/api/b-icons') };
export function save() { return 1; }
export const h = { save: () => fetch('/api/jsx', { method: 'POST' }) };
",
    );
    assert_eq!(calls, vec![at(1, "fetchIcons"), (2, None), (4, None)]);
}

#[test]
fn a_property_sharing_a_class_methods_name_stays_unnamed() {
    let calls = enclosing_by_line(
        "web/s.ts",
        "export class Api {
  load() { return fetch('/api/class'); }
}
export const store = { load: () => fetch('/api/store') };
",
    );
    assert_eq!(calls, vec![at(2, "load"), (4, None)]);
}

#[test]
fn a_property_sharing_an_import_or_variable_name_stays_unnamed() {
    // An imported `load`, or any binding called `refresh`, is a name the file
    // already uses for something else; a local counts too.
    let calls = enclosing_by_line(
        "web/s.ts",
        "import { load } from './api';
import * as refresh from './refresh';
export const a = { load: () => fetch('/api/a') };
export const b = { refresh: () => fetch('/api/b') };
export function host() { const { sync } = load(); return sync; }
export const c = { sync: () => fetch('/api/c') };
",
    );
    assert_eq!(calls, vec![(3, None), (4, None), (6, None)]);
}

#[test]
fn two_objects_sharing_a_key_leave_both_unnamed() {
    // Named, both would be one `fetchIcons` node that cannot say which made
    // which request. A unique key in the same file is still named.
    let calls = enclosing_by_line(
        "web/stores.ts",
        "export const icons = { fetchIcons: () => fetch('/icons/') };
export const backup = { fetchIcons: async () => fetch('/icons/backup/') };
export const other = create((set) => ({ fetchOther: async () => fetch('/other/') }));
",
    );
    assert_eq!(calls, vec![(1, None), (2, None), at(3, "fetchOther")]);
}

#[test]
fn an_object_literal_property_function_is_a_method_symbol() {
    // Recorded as the method shorthand is: a method, so no import or module
    // lookup takes it for a module binding, and its locals are not module
    // variables.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "web/store.ts",
            "export const store = {\n  fetchIcons: async () => {\n    const r = 1;\n    return fetch('/icons/');\n  },\n  sync: function () { return 1; },\n  count: 3,\n};\n",
        )
        .expect("analyses");
    let symbols: Vec<_> = analysis
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.kind, s.is_async, s.enclosing.clone()))
        .collect();
    assert_eq!(
        symbols,
        vec![
            ("store", SymbolKind::Variable, false, None),
            ("fetchIcons", SymbolKind::Method, true, None),
            ("sync", SymbolKind::Method, false, None),
        ]
    );
    assert_eq!(analysis.symbols[1].span.start_line, 2);
}

#[test]
fn an_arrow_function_binding_keeps_its_symbol_kind_and_scope() {
    // The symbol table is unchanged by T-004: the binding is still recorded
    // once, as a module-scope variable.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            "export const loadOrders = () => {\n  const inner = 1;\n  return fetch('/api/orders');\n};\n",
        )
        .expect("analyses");
    let symbols: Vec<_> = analysis
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.kind, s.enclosing.clone()))
        .collect();
    assert_eq!(symbols, vec![("loadOrders", SymbolKind::Variable, None)]);
}

// ---- T-006: axios called as a function ------------------------------------

#[test]
fn axios_called_as_a_function_is_a_request_whatever_its_name() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            "import axios from 'axios';
import Http from 'axios';
export function a() { return axios('/api/a'); }
export function b(base) { return Http(`${base}/b`, { method: 'post' }); }
export function c(url) { return axios(url, { method: 'DELETE' }); }
",
        )
        .expect("analyses");
    let calls: Vec<_> = analysis
        .http_calls
        .iter()
        .map(|call| (call.span.start_line, call.method_hint))
        .collect();
    assert_eq!(
        calls,
        vec![
            (3, None),
            (4, Some(HttpMethodHint::Post)),
            (5, Some(HttpMethodHint::Delete)),
        ]
    );
    assert!(matches!(
        analysis.http_calls[0].url,
        UrlObservation::Literal { .. }
    ));
}

#[test]
fn a_function_that_is_not_axios_is_not_a_request_because_it_takes_a_path() {
    // A wrapper, a same-named function from another module and a type-only
    // import are not axios, whatever their argument looks like.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            "import request from './request';
import type TypeOnly from 'axios';
import { get } from 'lodash';
export function a() { return request('/api/a'); }
export function b(t: TypeOnly) { return TypeOnly('/api/b'); }
export function c(o) { return get(o, '/api/c'); }
",
        )
        .expect("analyses");
    assert!(
        analysis.http_calls.is_empty(),
        "observed a non-axios call as a request: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_local_function_or_parameter_called_axios_is_not_the_library() {
    // Review R-11: nothing here imports axios.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/fmt.ts",
            "function axios(path) { return path.toUpperCase(); }
export function a() { return axios('/api/secret/'); }
export function b(axios) { return axios('/api/secret/'); }
",
        )
        .expect("analyses");
    assert!(
        analysis.http_calls.is_empty(),
        "observed a non-axios call as a request: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_parameter_or_local_named_axios_is_not_the_imported_library() {
    // Second review, S-12: the import binding is per file, so a parameter or
    // local of the same name was read as axios.
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            "import axios from 'axios';
export function viaParam(axios: (s: string) => string) { return axios('/api/a/'); }
export function viaLocal() {
  const axios = (s: string) => s;
  return axios('/api/b/');
}
export function viaDestructured({ axios }) { return axios('/api/c/'); }
export function real() { return axios('/api/d/'); }
export const realArrow = () => axios.get('/api/e/');
",
        )
        .expect("analyses");
    // `axios.get(...)` on any receiver *named* `axios` is a request by the
    // separate, documented name rule (`HTTP_CLIENT_OBJECTS`), shadowed or not.
    // What T-006 and S-12 govern is the import binding: lines 2, 5 and 7.
    let lines: Vec<u32> = analysis
        .http_calls
        .iter()
        .map(|c| c.span.start_line)
        .collect();
    assert_eq!(
        lines,
        vec![8, 9],
        "only the real axios calls: {:?}",
        analysis.http_calls
    );
}

#[test]
fn a_reassigned_top_level_let_does_not_name_its_function() {
    let calls = enclosing_by_line(
        "src/api.ts",
        "let load = () => fetch('/api/a/');
load = () => fetch('/api/secret/');
var other = () => fetch('/api/b/');
",
    );
    assert_eq!(calls, vec![(1, None), (2, None), (3, None)]);
}

fn request_lines(path: &str, src: &str) -> Vec<u32> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer.analyze_source(path, src).expect("analyses");
    analysis
        .http_calls
        .iter()
        .map(|c| c.span.start_line)
        .collect()
}

#[test]
fn a_default_value_or_a_type_that_mentions_axios_does_not_shadow_it() {
    // Third review, U-04: a default value and a type *use* the name; counting
    // them as a binding refused real requests.
    let lines = request_lines(
        "src/api.ts",
        "import Ax from 'axios';
export function a(c = Ax) { return Ax('/api/a/'); }
export function b(c = Ax.create()) { return Ax('/api/b/'); }
export const c = (k = Ax) => Ax('/api/c/');
export function d({ k = Ax }) { return Ax('/api/d/'); }
export function e(k: typeof Ax) { return Ax('/api/e/'); }
export function f() { const k: typeof Ax = Ax; return Ax('/api/f/'); }
export function g(k: ReturnType<typeof Ax>) { return Ax('/api/g/'); }
export function h() { const { data = Ax } = cfg; return Ax('/api/h/'); }
",
    );
    assert_eq!(lines, vec![2, 3, 4, 5, 6, 7, 8, 9]);
}

#[test]
fn every_rebinding_form_shadows_the_imported_axios() {
    // Third review, U-05: `for` targets, `switch` cases, `var` in a nested
    // block, a named function expression and a renamed destructuring.
    let lines = request_lines(
        "src/api.ts",
        "import Ax from 'axios';
export function a(xs) { for (const Ax of xs) { Ax('/api/secret/'); } }
export function b(xs) { for (const Ax in xs) { Ax('/api/secret/'); } }
export function c() { for (let Ax = mk(); ; ) { Ax('/api/secret/'); } }
export function d(k) { switch (k) { case 1: const Ax = mk(); Ax('/api/secret/'); } }
export function e() { if (ok) { var Ax = mk(); } return Ax('/api/secret/'); }
export const f = function Ax() { return Ax('/api/secret/'); };
export function g(cfg) { const { client: Ax } = cfg; return Ax('/api/secret/'); }
export function real() { return Ax('/api/real/'); }
",
    );
    assert_eq!(lines, vec![9]);
}

// ---- A call records the scope it sits in, by the rule requests use -------

/// `(line, callee name, enclosing scope)` for every call in `source`.
fn call_scopes(path: &str, source: &str) -> Vec<(u32, String, Option<String>)> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer.analyze_source(path, source).expect("analyses");
    analysis
        .calls
        .iter()
        .map(|call| {
            let name = match &call.callee {
                Callee::Identifier { name } => name.clone(),
                Callee::Member { property, .. } => property.clone(),
            };
            (call.span.start_line, name, call.enclosing.clone())
        })
        .collect()
}

#[test]
fn a_call_is_enclosed_only_by_a_scope_the_parser_names() {
    let scopes = call_scopes(
        "src/mixed.ts",
        r#"export const load = () => get();
export const data = get();
function outer() { get(); }
class Cart {
  add() { get(); }
}
test("x", async () => {
  const user = await get();
});
channel.post({ success(d) { get(); } });
"#,
    );
    let get = |line: u32| {
        scopes
            .iter()
            .find(|(l, name, _)| *l == line && name == "get")
            .map(|(_, _, scope)| scope.clone())
            .expect("a call to get on that line")
    };
    assert_eq!(get(1), Some("load".to_owned()), "a module function binding");
    assert_eq!(get(2), None, "`data` holds the call's result");
    assert_eq!(get(3), Some("outer".to_owned()));
    assert_eq!(get(5), Some("add".to_owned()));
    assert_eq!(
        get(8),
        None,
        "`user` holds the result, in an anonymous callback"
    );
    assert_eq!(
        get(10),
        Some("success".to_owned()),
        "an object-literal method"
    );
}

#[test]
fn every_request_and_its_call_site_share_one_scope() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/api.ts",
            r"export const a = () => fetch('/a');
export async function b() { return fetch('/b'); }
const c = await fetch('/c');
describe(() => { const d = fetch('/d'); });
export class S { static e() { return fetch('/e'); } }
",
        )
        .expect("analyses");
    assert_eq!(analysis.http_calls.len(), 5, "{:?}", analysis.http_calls);
    for request in &analysis.http_calls {
        let site = analysis
            .calls
            .iter()
            .find(|call| call.span == request.span)
            .expect("every request is a recorded call");
        assert_eq!(
            site.enclosing, request.enclosing,
            "line {}: a call and the request it is must agree on their scope",
            request.span.start_line
        );
    }
}

/// A call in a class body, a field initialiser say, is scoped to the class, as
/// a request written there always was. The class is not its caller: the
/// resolver takes a scope as the caller only where a callable of that name
/// holds the call.
#[test]
fn a_call_in_a_class_body_is_scoped_to_the_class() {
    let scopes = call_scopes(
        "src/cart.ts",
        r"export class Cart {
  pending = get();
  handler = () => get();
  add() { get(); }
}
",
    );
    let scope = |line: u32| {
        scopes
            .iter()
            .find(|(l, name, _)| *l == line && name == "get")
            .map(|(_, _, scope)| scope.clone())
            .expect("a call to get on that line")
    };
    assert_eq!(scope(2), Some("Cart".to_owned()), "a field initialiser");
    assert_eq!(
        scope(3),
        Some("Cart".to_owned()),
        "an arrow function in a field is anonymous"
    );
    assert_eq!(scope(4), Some("add".to_owned()));
}

// ── Where a request is (#168) ───────────────────────────────────────

/// `(line, column)` of each request in `source`, in source order.
fn request_positions(source: &str) -> Vec<(String, u32, u32)> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source("web/app.ts", source)
        .expect("analyses");
    analysis
        .http_calls
        .iter()
        .map(|h| (h.callee.clone(), h.span.start_line, h.span.start_column))
        .collect()
}

/// #168, and `InvenTree` `src/frontend/src/App.tsx:53`: a request written in
/// the formatted chain style was reported at the line its expression starts
/// (`axios`), not the line of the call (`.get(`).
#[test]
fn a_chained_request_is_located_at_its_method_name() {
    let positions = request_positions(
        r#"import axios from "axios";
export function load() {
  return axios
    .get("/icons/")
    .then((r) => r.data);
}
"#,
    );
    assert_eq!(positions, [("axios.get".to_owned(), 4, 6)]);
}

/// The same rule for every shape a member call takes: the request is where
/// its method name is. A chain that starts on an earlier line, behind
/// `await`, through a client object several properties deep, with type
/// arguments or with optional chaining all report that name's position.
#[test]
fn a_member_request_is_located_at_its_method_name_whatever_precedes_it() {
    let positions = request_positions(
        r#"import axios from "axios";
export async function a() {
  return await axios
    .post("/a/", {});
}
export function b() {
  return client.api.v2
    .get("/b/");
}
export function c() {
  return axios.get<Item[]>("/c/");
}
export function d() {
  return axios?.delete("/d/");
}
export function e() {
  return (options?.client ?? client)
    .get({ url: "/e/" });
}
"#,
    );
    assert_eq!(
        positions,
        [
            ("axios.post".to_owned(), 4, 6),
            ("client.api.v2.get".to_owned(), 8, 6),
            ("axios.get".to_owned(), 11, 16),
            ("axios.delete".to_owned(), 14, 17),
            ("get".to_owned(), 18, 6),
        ]
    );
}

/// A call whose callee is a plain name is already where its name is: the
/// arguments spreading over later lines do not move it, and neither does a
/// configuration object.
#[test]
fn a_named_request_stays_at_its_callee() {
    let positions = request_positions(
        r#"import axios from "axios";
export function a(url: string) {
  return fetch(
    "/a/"
  );
}
export function b() {
  return axios({
    method: "post",
    url: "/b/",
  });
}
"#,
    );
    assert_eq!(
        positions,
        [("fetch".to_owned(), 3, 10), ("axios".to_owned(), 8, 10)]
    );
}

/// The URL-builder fact is joined to its request by location, so moving the
/// request's location without the fact's would silently drop `InvenTree`'s
/// `apiUrl(ApiEndpoints.…)` resolution — for exactly the chained style.
#[test]
fn a_chained_url_builder_fact_stays_joined_to_its_request() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "src/App.tsx",
            r"export function end() {
  api
    .post(apiUrl(ApiEndpoints.system_internal_trace_end), {})
    .then(() => {});
}
",
        )
        .expect("analyses");
    assert_eq!(analysis.http_calls.len(), 1, "{:?}", analysis.http_calls);
    let request = &analysis.http_calls[0];
    assert_eq!(request.span.start_line, 3);
    let fact_span = analysis
        .url_facts
        .iter()
        .find_map(|fact| match fact {
            cartograph_parser::model::UrlFact::EnumArgument { span, .. } => Some(*span),
            _ => None,
        })
        .expect("the URL builder is recorded");
    assert_eq!(fact_span, request.span);
}

// ── #175: what decides an axios base beyond the file ────────────────

/// The instances a module binds and exports, the names it may unsettle, and
/// the binding each request goes through, for the resolver to follow across
/// modules. Another default and a write through a parameter's own name are
/// not unsettling; passing the instance is. A local instance unsettled here
/// has its requests unresolved here already, and records no creation base.
#[test]
fn axios_facts_record_instances_unsettled_names_and_request_receivers() {
    use cartograph_parser::model::{AxiosBinding, AxiosInstance, RequestContext};
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "web/http.ts",
            r"
import axios from 'axios';
import { shared } from './shared';
import * as ns from './ns';
export const api = axios.create({ baseURL: '/v1' });
const fixed = axios.create({ baseURL: '/v2' });
const passed = axios.create({ baseURL: '/v3' });
const client = shared;
export default fixed;
shared.defaults.baseURL = '/v3';
fixed.defaults.headers.common['X'] = 'y';
function rebase(instance: any) { instance.defaults.baseURL = '/v4'; }
rebase(passed);
if (flag) { api.defaults.baseURL = '/v5'; }
axios.interceptors.request.use(rewrite);
export const a = () => api.get('/orders');
export const b = () => fixed.get('/orders', { params });
export const c = () => client.get('/orders');
export const d = () => axios.get('/orders');
export const e = () => ns.api.get('/orders', { baseURL: '/x' });
",
        )
        .expect("parse");
    let facts = &analysis.axios;
    let instance = |name: &str, binding: AxiosBinding| AxiosInstance {
        name: name.to_owned(),
        binding,
    };
    let created = |base: Option<&str>| AxiosBinding::Created {
        base: base.map(str::to_owned),
        config: Vec::new(),
    };
    assert_eq!(
        facts.instances,
        [
            instance("api", created(None)),
            instance("fixed", created(Some("/v2"))),
            instance("passed", created(None)),
            instance(
                "client",
                AxiosBinding::Alias {
                    of: "shared".to_owned()
                }
            ),
            instance(
                "default",
                AxiosBinding::Exported {
                    of: "fixed".to_owned()
                }
            ),
        ]
    );
    let mut unsettled = facts.unsettled.clone();
    unsettled.sort();
    // A write through `shared` reaches its alias `client` too.
    assert_eq!(unsettled, ["api", "client", "passed", "shared"]);
    assert!(facts.library_unsettled);
    let requests: Vec<(&str, String, bool, bool)> = facts
        .requests
        .iter()
        .map(|r| {
            (
                r.receiver.as_str(),
                r.path.join("."),
                r.library_base,
                r.config_base,
            )
        })
        .collect();
    assert_eq!(
        requests,
        [
            ("api", "get".to_owned(), false, false),
            ("fixed", "get".to_owned(), false, false),
            ("client", "get".to_owned(), false, false),
            ("axios", "get".to_owned(), true, false),
            ("ns", "api.get".to_owned(), false, true),
        ]
    );
    let contexts: Vec<_> = analysis
        .http_calls
        .iter()
        .map(|c| c.request_context.clone())
        .collect();
    assert_eq!(
        contexts,
        [
            Some(RequestContext::AxiosBaseUnresolved),
            Some(RequestContext::AxiosBase("/v2".to_owned())),
            None,
            Some(RequestContext::AxiosBaseUnresolved),
            None,
        ]
    );
}

#[test]
fn a_namespace_re_export_binds_its_name_and_forwards_nothing() {
    // `export * as api` was recorded as `export *`, which made every export
    // of `./api` an export of this module too (#252).
    let analysis = Analyzer::new()
        .expect("grammars load")
        .analyze_source(
            "web/index.ts",
            "export * as api from './api';\nexport * from './b';\nexport { c } from './c';\n",
        )
        .expect("fixture parses");
    let bound: Vec<Option<&str>> = analysis
        .imports
        .iter()
        .map(|import| import.namespace_name.as_deref())
        .collect();
    assert_eq!(bound, [Some("api"), Some("*"), None]);
}

/// What #252 records is for the resolver: the `parse --json` document's shape
/// is versioned, and its `name_bindings` keep what they kept.
#[test]
fn a_python_modules_own_bindings_are_not_serialised() {
    let analysis = Analyzer::new()
        .expect("grammars load")
        .analyze_source(
            "app/__init__.py",
            "client, other = make()\n__all__ = ['other']\n",
        )
        .expect("fixture parses");
    let bound: Vec<&str> = analysis
        .module_facts
        .bindings
        .iter()
        .map(|b| b.name.as_str())
        .collect();
    assert_eq!(bound.len(), 2, "{bound:?}");
    assert_eq!(analysis.dunder_all, ["other"]);
    assert!(analysis.module_facts.dunder_all_is_whole);
    assert!(analysis.name_bindings.is_empty());
    let json = serde_json::to_string(&analysis).expect("serialises");
    assert!(!json.contains("client"), "{json}");
}

// ── Columns are characters (#263) ───────────────────────────────────

/// The columns of the first call in `source` and of the request it is.
fn call_columns(source: &str) -> [(u32, u32); 2] {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source("web/app.ts", source)
        .expect("analyses");
    [analysis.calls[0].span, analysis.http_calls[0].span]
        .map(|span| (span.start_column, span.end_column))
}

#[test]
fn a_column_counts_characters_and_not_bytes() {
    assert_eq!(
        call_columns("const label = \"Café ☕ 日本\"; fetch(\"/users\");\n"),
        [(28, 43); 2],
        "the column an editor shows"
    );
    assert_eq!(
        call_columns("/* 😀 */ fetch(\"/😀\");\n"),
        [(9, 20); 2],
        "a character outside the Basic Multilingual Plane is one column"
    );
    assert_eq!(
        call_columns("// é\nfetch(\"/users\");\n"),
        [(1, 16); 2],
        "a line above moves nothing"
    );
}

#[test]
fn a_byte_order_mark_takes_no_column() {
    assert_eq!(call_columns("\u{feff}fetch(\"/bom\");\n"), [(1, 14); 2]);
    assert_eq!(
        call_columns("\u{feff}/* é */ fetch(\"/bom\");\n"),
        [(9, 22); 2]
    );
}

/// All that the annotation of `m`, a parameter, allows (#324).
fn allowed(annotation: &str) -> Option<Vec<String>> {
    use cartograph_parser::clients::ClientExpr;
    let source = format!("export const f = (m: {annotation}) => m.get('/orders');\n");
    let analysis = Analyzer::new()
        .unwrap()
        .analyze_source("web/a.ts", &source)
        .unwrap();
    let mut params = analysis.clients.scopes.iter().flat_map(|s| &s.params);
    let types = &params.next().expect("a parameter").types;
    types.iter().find_map(|stated| match stated {
        ClientExpr::OfType(names) => Some(names.clone()),
        _ => None,
    })
}

#[test]
fn a_type_is_recorded_when_each_part_of_it_has_a_name() {
    for (annotation, names) in [
        ("Map<string, X>", vec!["Map"]),
        ("Map<string, X> | null | undefined", vec!["Map"]),
        ("Readonly<Map<string, X>>", vec!["Map"]),
        ("(cache.Store)", vec!["cache.Store"]),
    ] {
        let expected = names.into_iter().map(str::to_owned).collect();
        assert_eq!(allowed(annotation), Some(expected), "{annotation}");
    }
    let mut both = allowed("Map<string, X> | Client").expect("two names");
    both.sort();
    assert_eq!(both, ["Client", "Map"]);
    for annotation in [
        "any",
        "Map<string, X> | { get(): void }",
        "Map<string, X>[]",
    ] {
        assert_eq!(allowed(annotation), None, "{annotation}");
    }
}

/// The URL in a config is read as one given by position is: whatever it looks
/// like on a client known by its name or binding (#343).
#[test]
fn a_config_given_to_a_known_client_may_hold_a_relative_url() {
    for (call, requests) in [
        ("api.request({ url: 'orders', method: 'post' })", 1),
        ("api.getUri({ url: 'orders' })", 0),
        ("analytics.track({ url: 'orders' })", 0),
        ("send({ url: 'orders' })", 0),
        ("api.request({ url: '' })", 0),
        ("api.request({ url })", 0),
    ] {
        let source = format!(
            "import axios from 'axios';\nconst api = axios.create({{ baseURL: '/api' }});\n{call};\n"
        );
        let analysis = Analyzer::new()
            .unwrap()
            .analyze_source("web/a.ts", &source)
            .unwrap();
        assert_eq!(analysis.http_calls.len(), requests, "{call}");
    }
}
