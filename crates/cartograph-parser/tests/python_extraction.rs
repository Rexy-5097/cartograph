//! Integration tests for Python extraction.
//!
//! Exercised through the crate's public API against `tests/fixtures/python/`.
//! Assertions are about Cartograph's language-neutral fact model — never about
//! tree-sitter node names — so a grammar upgrade that preserves behaviour
//! cannot break them.
//!
//! The recurring theme is the observation/claim boundary: routes are
//! declarations that were *seen*, HTTP calls are shapes that were *seen*,
//! f-strings stay symbolic, and nothing is resolved.

use std::path::PathBuf;

use cartograph_parser::Analyzer;
use cartograph_parser::diagnostics::DiagnosticKind;
use cartograph_parser::model::{
    AssignedValue, Callee, ConcatPart, ExportStatus, FileAnalysis, HttpMethodHint, IncludedUrlConf,
    ModuleFacts, ParseStatus, RouteDeclarationStyle, RouteObservation, RouterFacts, SourceLanguage,
    StringFact, Symbol, SymbolKind, TableKeyword, TemplatePart, UrlObservation,
};
use cartograph_parser::settings::SettingFacts;

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python")
}

fn analyze(fixture: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_file(&fixtures_root(), fixture)
        .expect("fixture path is valid")
}

fn find<'a>(analysis: &'a FileAnalysis, name: &str) -> &'a Symbol {
    analysis
        .symbols
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("symbol `{name}` not extracted"))
}

fn literal_path(route: &RouteObservation) -> &str {
    match &route.path {
        UrlObservation::Literal { value } => value,
        other => panic!("expected a literal path, got {other:?}"),
    }
}

fn route_for<'a>(analysis: &'a FileAnalysis, handler: &str) -> &'a RouteObservation {
    analysis
        .routes
        .iter()
        .find(|r| r.handler.as_deref() == Some(handler))
        .unwrap_or_else(|| panic!("no route observation for handler `{handler}`"))
}

// ── Language detection ──────────────────────────────────────────────

#[test]
fn python_files_are_recognised_by_extension() {
    assert_eq!(
        SourceLanguage::from_path("api/main.py"),
        Some(SourceLanguage::Python)
    );
    assert_eq!(
        SourceLanguage::from_path("api/types.pyi"),
        Some(SourceLanguage::Python)
    );
    assert_eq!(
        SourceLanguage::from_path("API/MAIN.PY"),
        Some(SourceLanguage::Python)
    );
    assert_eq!(SourceLanguage::Python.to_string(), "python");
}

// ── Imports ─────────────────────────────────────────────────────────

#[test]
fn extracts_every_import_form() {
    let analysis = analyze("imports.py");
    assert_eq!(analysis.status, ParseStatus::Complete);

    let by_specifier = |s: &str| {
        analysis
            .imports
            .iter()
            .find(|i| i.specifier == s)
            .unwrap_or_else(|| panic!("no import of `{s}`"))
    };

    assert!(by_specifier("os").named.is_empty(), "plain `import os`");
    assert_eq!(by_specifier("numpy").namespace_name.as_deref(), Some("np"));
    assert_eq!(
        by_specifier("a.b.c").specifier,
        "a.b.c",
        "dotted module kept whole"
    );
    assert_eq!(by_specifier("collections").named[0].imported, "OrderedDict");

    let aliased = by_specifier("typing");
    assert_eq!(aliased.named[0].imported, "List");
    assert_eq!(aliased.named[0].local.as_deref(), Some("L"));
}

#[test]
fn relative_imports_keep_their_leading_dots() {
    let analysis = analyze("imports.py");
    let specifiers: Vec<&str> = analysis
        .imports
        .iter()
        .map(|i| i.specifier.as_str())
        .collect();

    assert!(
        specifiers.contains(&".sibling"),
        "single-dot relative: {specifiers:?}"
    );
    assert!(
        specifiers.contains(&"..parent.pkg"),
        "double-dot relative: {specifiers:?}"
    );
    assert!(
        specifiers.contains(&"."),
        "`from . import x` keeps the bare dot"
    );
}

#[test]
fn wildcard_import_binds_a_namespace_rather_than_inventing_names() {
    let analysis = analyze("imports.py");
    let wildcard = analysis
        .imports
        .iter()
        .find(|i| i.specifier == "legacy")
        .expect("wildcard import extracted");

    assert_eq!(wildcard.namespace_name.as_deref(), Some("*"));
    assert!(
        wildcard.named.is_empty(),
        "`import *` must not enumerate names the source never listed"
    );
}

#[test]
fn import_specifiers_are_not_duplicated_as_string_facts() {
    let analysis = analyze("imports.py");
    assert!(
        analysis.strings.is_empty(),
        "specifier strings belong to their Import facts: {:?}",
        analysis.strings
    );
}

// ── Symbols ─────────────────────────────────────────────────────────

#[test]
fn extracts_functions_classes_methods_and_module_variables() {
    let analysis = analyze("symbols.py");

    assert_eq!(find(&analysis, "plain").kind, SymbolKind::Function);
    assert_eq!(find(&analysis, "Cart").kind, SymbolKind::Class);
    assert_eq!(find(&analysis, "add").kind, SymbolKind::Method);
    assert_eq!(find(&analysis, "BASE").kind, SymbolKind::Variable);
}

#[test]
fn async_definitions_are_marked() {
    let analysis = analyze("symbols.py");
    assert!(find(&analysis, "fetch_orders").is_async);
    assert!(find(&analysis, "sync").is_async, "async method");
    assert!(!find(&analysis, "plain").is_async);
}

#[test]
fn enclosing_symbols_are_tracked_for_methods_and_nested_functions() {
    let analysis = analyze("symbols.py");
    assert_eq!(find(&analysis, "add").enclosing.as_deref(), Some("Cart"));
    assert_eq!(
        find(&analysis, "nested").enclosing.as_deref(),
        Some("outer")
    );
    assert_eq!(find(&analysis, "plain").enclosing, None);
}

#[test]
fn python_symbols_are_not_given_invented_export_semantics() {
    let analysis = analyze("symbols.py");
    // Python has no export statement. Claiming "NotExported" would assert
    // something the source never said.
    assert_eq!(find(&analysis, "plain").export, ExportStatus::NotApplicable);
    assert_eq!(
        find(&analysis, "_private_const").export,
        ExportStatus::NotApplicable,
        "a leading underscore is a naming convention, not a declaration"
    );
}

#[test]
fn dunder_all_is_honoured_because_it_is_a_real_export_list() {
    let analysis = analyze("symbols.py");
    assert_eq!(
        find(&analysis, "fetch_orders").export,
        ExportStatus::Exported
    );
    assert_eq!(find(&analysis, "Cart").export, ExportStatus::Exported);
    // Not listed in __all__: still importable, so still NotApplicable.
    assert_eq!(find(&analysis, "plain").export, ExportStatus::NotApplicable);
}

#[test]
fn decorators_are_recorded_as_observations() {
    let analysis = analyze("symbols.py");
    assert_eq!(find(&analysis, "helper").decorators, vec!["staticmethod"]);
    assert!(find(&analysis, "add").decorators.is_empty());
}

// ── Calls ───────────────────────────────────────────────────────────

#[test]
fn extracts_identifier_and_attribute_chain_calls() {
    let analysis = analyze("calls.py");
    let rendered: Vec<String> = analysis
        .calls
        .iter()
        .map(|c| c.callee.to_string())
        .collect();

    assert!(rendered.contains(&"foo".to_string()));
    assert!(rendered.contains(&"obj.foo".to_string()));
    assert!(rendered.contains(&"pkg.mod.fn".to_string()));
    assert!(
        rendered.contains(&"ClassName".to_string()),
        "instantiation is an ordinary call in Python"
    );
}

#[test]
fn instantiation_is_not_marked_as_new() {
    let analysis = analyze("calls.py");
    assert!(
        analysis.calls.iter().all(|c| !c.is_new),
        "Python has no `new`; claiming otherwise needs to know what a name refers to"
    );
}

#[test]
fn argument_counts_are_recorded() {
    let analysis = analyze("calls.py");
    let foo = analysis
        .calls
        .iter()
        .find(|c| c.callee.to_string() == "foo")
        .unwrap();
    assert_eq!(foo.argument_count, 2);
}

#[test]
fn unreliable_callees_are_skipped_not_guessed() {
    let analysis = analyze("calls.py");
    for call in &analysis.calls {
        let rendered = call.callee.to_string();
        assert!(
            !rendered.contains('[') && !rendered.contains('('),
            "subscript/call-of-call callee leaked into facts: {rendered}"
        );
    }
}

#[test]
fn attribute_callee_preserves_the_object_chain() {
    let analysis = analyze("calls.py");
    let chain = analysis
        .calls
        .iter()
        .find(|c| c.callee.to_string() == "pkg.mod.fn")
        .unwrap();
    match &chain.callee {
        Callee::Member { object, property } => {
            assert_eq!(object, &["pkg", "mod"]);
            assert_eq!(property, "fn");
        }
        other @ Callee::Identifier { .. } => panic!("expected attribute callee, got {other:?}"),
    }
}

// ── Strings ─────────────────────────────────────────────────────────

#[test]
fn extracts_literals_including_empty_escaped_and_triple_quoted() {
    let analysis = analyze("strings.py");
    let literals: Vec<&str> = analysis
        .strings
        .iter()
        .filter_map(|s| match s {
            StringFact::Literal { value, .. } => Some(value.as_str()),
            _ => None,
        })
        .collect();

    assert!(literals.contains(&"/api/v1"));
    assert!(literals.contains(&""), "empty string is still a fact");
    assert!(
        literals.contains(&r"line\nbreak"),
        "escapes preserved as written, not interpreted: {literals:?}"
    );
    assert!(
        literals
            .iter()
            .any(|l| l.contains('\n') && l.contains("multi")),
        "triple-quoted content extracted: {literals:?}"
    );
}

#[test]
fn f_string_structure_is_preserved_and_never_evaluated() {
    let analysis = analyze("strings.py");
    let template = analysis
        .strings
        .iter()
        .find_map(|s| match s {
            StringFact::Template { parts, span } if span.start_line == 8 => Some(parts),
            _ => None,
        })
        .expect("f\"/orders/{order_id}\" extracted");

    assert_eq!(template.len(), 2);
    assert_eq!(
        template[0],
        TemplatePart::Text {
            value: "/orders/".into()
        }
    );
    match &template[1] {
        TemplatePart::Expression { source, span } => {
            assert_eq!(
                source, "order_id",
                "the expression stays symbolic; M02 must not resolve `order_id`"
            );
            assert_eq!(
                span.start_line, 8,
                "the substitution carries its own location"
            );
        }
        other @ TemplatePart::Text { .. } => panic!("expected a substitution, got {other:?}"),
    }
}

#[test]
fn f_string_with_leading_and_interior_expressions_keeps_order() {
    let analysis = analyze("strings.py");
    let parts = analysis
        .strings
        .iter()
        .find_map(|s| match s {
            StringFact::Template { parts, span } if span.start_line == 9 => Some(parts),
            _ => None,
        })
        .expect("f\"{BASE}/orders/{order_id}/items\" extracted");

    let shape: Vec<String> = parts
        .iter()
        .map(|p| match p {
            TemplatePart::Text { value } => format!("text:{value}"),
            TemplatePart::Expression { source, .. } => format!("expr:{source}"),
        })
        .collect();
    assert_eq!(
        shape,
        ["expr:BASE", "text:/orders/", "expr:order_id", "text:/items"]
    );
}

#[test]
fn f_string_without_substitutions_is_a_plain_literal() {
    let analysis = analyze("strings.py");
    assert!(
        analysis.strings.iter().any(|s| matches!(
            s,
            StringFact::Literal { value, .. } if value == "just text"
        )),
        "an f-string with no substitution carries no structure worth keeping"
    );
}

#[test]
fn string_concatenation_is_flattened_in_order() {
    let analysis = analyze("strings.py");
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
    let analysis = analyze("strings.py");
    assert_eq!(
        analysis
            .strings
            .iter()
            .filter(|s| matches!(s, StringFact::Concatenation { .. }))
            .count(),
        1
    );
}

// ── FastAPI ─────────────────────────────────────────────────────────

#[test]
fn fastapi_verb_decorators_become_route_observations() {
    let analysis = analyze("fastapi_routes.py");

    for (handler, method, path) in [
        ("list_orders", HttpMethodHint::Get, "/orders"),
        ("create_order", HttpMethodHint::Post, "/orders"),
        ("replace_order", HttpMethodHint::Put, "/orders/{id}"),
        ("remove_order", HttpMethodHint::Delete, "/orders/{id}"),
    ] {
        let route = route_for(&analysis, handler);
        assert_eq!(route.style, RouteDeclarationStyle::VerbDecorator);
        assert_eq!(route.methods, vec![method]);
        assert_eq!(literal_path(route), path);
    }
}

#[test]
fn parameterised_paths_are_preserved_unnormalised() {
    let analysis = analyze("fastapi_routes.py");
    assert_eq!(
        literal_path(route_for(&analysis, "replace_order")),
        "/orders/{id}",
        "canonicalising `{{id}}` is M03's job; M02 records what was written"
    );
}

#[test]
fn apirouter_declarations_are_observed_too() {
    let analysis = analyze("fastapi_routes.py");
    let route = route_for(&analysis, "add_item");
    assert_eq!(route.style, RouteDeclarationStyle::VerbDecorator);
    assert_eq!(route.methods, vec![HttpMethodHint::Post]);
    assert_eq!(literal_path(route), "/router/items");
}

#[test]
fn non_route_decorators_do_not_produce_routes() {
    let analysis = analyze("fastapi_routes.py");
    assert!(
        !analysis
            .routes
            .iter()
            .any(|r| r.handler.as_deref() == Some("add_timing")),
        "`@app.middleware(\"http\")` declares no route"
    );
    assert!(
        !analysis
            .routes
            .iter()
            .any(|r| r.handler.as_deref() == Some("not_a_route")),
        "`@staticmethod` declares no route"
    );
}

#[test]
fn route_decorators_never_become_http_client_observations() {
    // The decisive false-positive case: `@app.get("/orders")` is syntactically
    // a call to `app.get` with a path-like argument. Treating it as an HTTP
    // client call would give every FastAPI app a phantom outbound request.
    let analysis = analyze("fastapi_routes.py");
    assert!(
        analysis.http_calls.is_empty(),
        "route declarations leaked into HTTP observations: {:?}",
        analysis.http_calls
    );
}

// ── Flask ───────────────────────────────────────────────────────────

#[test]
fn flask_route_declares_its_methods() {
    let analysis = analyze("flask_routes.py");
    let route = route_for(&analysis, "create_order");
    assert_eq!(route.style, RouteDeclarationStyle::RouteDecorator);
    assert_eq!(route.methods, vec![HttpMethodHint::Post]);
    assert_eq!(literal_path(route), "/orders");
}

#[test]
fn flask_methods_list_yields_every_declared_method() {
    let analysis = analyze("flask_routes.py");
    assert_eq!(
        route_for(&analysis, "orders").methods,
        vec![HttpMethodHint::Get, HttpMethodHint::Post],
        "a route may declare several methods, which is why this is a list"
    );
}

#[test]
fn absent_flask_methods_stay_unknown_rather_than_defaulting_to_get() {
    let analysis = analyze("flask_routes.py");
    assert!(
        route_for(&analysis, "health").methods.is_empty(),
        "Flask implies GET through framework semantics; inferring it is M03+, not observation"
    );
}

#[test]
fn non_literal_flask_methods_stay_unknown() {
    let analysis = analyze("flask_routes.py");
    assert!(
        route_for(&analysis, "dynamic_methods").methods.is_empty(),
        "`methods=ALLOWED` names a variable; its value is not known here"
    );
}

#[test]
fn blueprint_routes_are_observed() {
    let analysis = analyze("flask_routes.py");
    let route = route_for(&analysis, "blueprint_items");
    assert_eq!(route.style, RouteDeclarationStyle::RouteDecorator);
    assert_eq!(route.methods, vec![HttpMethodHint::Delete]);
}

// ── Django ──────────────────────────────────────────────────────────

#[test]
fn django_path_entries_become_route_observations() {
    let analysis = analyze("django_urls.py");
    let route = route_for(&analysis, "views.create_order");
    assert_eq!(route.style, RouteDeclarationStyle::UrlConfEntry);
    assert_eq!(literal_path(route), "orders/");
}

#[test]
fn django_declares_no_http_method_so_none_is_recorded() {
    let analysis = analyze("django_urls.py");
    for route in analysis
        .routes
        .iter()
        .filter(|r| r.style == RouteDeclarationStyle::UrlConfEntry)
    {
        assert!(
            route.methods.is_empty(),
            "a Django URL conf entry states no method; the view decides"
        );
    }
}

#[test]
fn django_converter_syntax_and_regexes_are_preserved_verbatim() {
    let analysis = analyze("django_urls.py");
    assert_eq!(
        literal_path(route_for(&analysis, "views.order_detail")),
        "orders/<int:pk>/",
        "`<int:pk>` is a dialect M03 canonicalises; M02 keeps it as written"
    );
    let regex_route = analysis
        .routes
        .iter()
        .find(|r| r.handler.as_deref() == Some("views.archive"))
        .expect("re_path observed");
    assert_eq!(literal_path(regex_route), "^archive/(?P<year>[0-9]{4})/$");
}

#[test]
fn django_class_based_view_handler_is_captured() {
    let analysis = analyze("django_urls.py");
    assert_eq!(
        route_for(&analysis, "LegacyView.as_view").style,
        RouteDeclarationStyle::UrlConfEntry
    );
}

/// The entry is there and its path is not known: resolution may read it from a
/// constant (#323), and claims nothing when it cannot.
#[test]
fn django_path_with_a_non_literal_pattern_is_recorded_as_unread() {
    let analysis = analyze("django_urls.py");
    let route = route_for(&analysis, "views.dynamic");
    assert_eq!(route.style, RouteDeclarationStyle::UrlConfEntry);
    assert_eq!(
        route.path,
        UrlObservation::Dynamic {
            source: "prefix".to_owned()
        }
    );
}

// ── HTTP observations ───────────────────────────────────────────────

#[test]
fn recognises_requests_and_httpx_verbs() {
    let analysis = analyze("http_calls.py");
    let seen: Vec<(String, Option<HttpMethodHint>)> = analysis
        .http_calls
        .iter()
        .map(|h| (h.callee.clone(), h.method_hint))
        .collect();

    assert!(seen.contains(&("requests.get".into(), Some(HttpMethodHint::Get))));
    assert!(seen.contains(&("requests.post".into(), Some(HttpMethodHint::Post))));
    assert!(seen.contains(&("requests.put".into(), Some(HttpMethodHint::Put))));
    assert!(seen.contains(&("requests.delete".into(), Some(HttpMethodHint::Delete))));
    assert!(seen.contains(&("httpx.get".into(), Some(HttpMethodHint::Get))));
}

#[test]
fn generic_client_objects_are_recognised() {
    let analysis = analyze("http_calls.py");
    let callees: Vec<&str> = analysis
        .http_calls
        .iter()
        .map(|h| h.callee.as_str())
        .collect();
    assert!(callees.contains(&"client.get"));
    assert!(callees.contains(&"session.post"));
    assert!(
        callees.contains(&"api.post"),
        "unknown receiver with a path-like argument is still observed"
    );
}

#[test]
fn dictionary_and_environment_lookups_are_not_http() {
    let analysis = analyze("http_calls.py");
    for callee in ["config.get", "os.environ.get", "cache.get"] {
        assert!(
            !analysis.http_calls.iter().any(|h| h.callee == callee),
            "`{callee}` is not an HTTP call"
        );
    }
    // ...but they remain ordinary call-site facts.
    assert!(
        analysis
            .calls
            .iter()
            .any(|c| c.callee.to_string() == "config.get")
    );
}

/// F-014a (recovery programme, 2026-11-01). A client-named receiver was
/// enough to observe a request whatever the argument, so session-dictionary
/// lookups became HTTP calls: Open `WebUI` `socket/main.py`
/// `session.get('chat_ids')`, Odoo `request.session.get('pre_uid')`, Sentry
/// `self.client.session.get("invite_token")`. On the 2026-10-30 corpus, 205
/// observations had a client-named receiver and a literal containing no `/`;
/// the one that produced an edge joined `airflowctl`'s base-URL-relative
/// `client.get("jobs")` to another application's `GET /jobs`.
#[test]
fn a_client_named_receiver_with_a_bare_word_literal_is_not_a_request() {
    let analysis = analyze_source(
        r#"
import requests

chat_ids = session.get('chat_ids')
uid = request.session.get('pre_uid')
token = self.client.session.get("invite_token", None)
empty = client.get("")

requests.get("/orders")
session.post("/from-session")
client.put(f"api/v1/monitor/{route}/{message_id}")
client.get("api/v1/flows/")
requests.get(url)
httpx.get("https://example.com/health")
"#,
    );
    let urls: Vec<String> = analysis
        .http_calls
        .iter()
        .map(|h| match &h.url {
            UrlObservation::Literal { value } => value.clone(),
            UrlObservation::Template { parts } => format!("template:{}", parts.len()),
            UrlObservation::Dynamic { source } => format!("dynamic:{source}"),
        })
        .collect();
    for key in ["chat_ids", "pre_uid", "invite_token", ""] {
        assert!(
            !urls.contains(&key.to_owned()),
            "`{key}` is a key, not a URL: {urls:?}"
        );
    }
    for kept in [
        "/orders",
        "/from-session",
        "api/v1/flows/",
        "dynamic:url",
        "https://example.com/health",
    ] {
        assert!(
            urls.contains(&kept.to_owned()),
            "`{kept}` must stay observed: {urls:?}"
        );
    }
    assert!(
        urls.iter().any(|u| u.starts_with("template:")),
        "an f-string URL stays observed: {urls:?}"
    );
}

#[test]
fn dynamic_urls_stay_dynamic_and_f_strings_stay_templates() {
    let analysis = analyze("http_calls.py");

    let dynamic = analysis
        .http_calls
        .iter()
        .find(|h| matches!(h.url, UrlObservation::Dynamic { .. }))
        .expect("requests.post(url) observed");
    match &dynamic.url {
        UrlObservation::Dynamic { source } => assert_eq!(source, "url"),
        other => panic!("expected dynamic URL, got {other:?}"),
    }

    let templated = analysis
        .http_calls
        .iter()
        .find(|h| matches!(h.url, UrlObservation::Template { .. }))
        .expect("httpx.post(f\"...\") observed");
    match &templated.url {
        UrlObservation::Template { parts } => assert!(
            parts
                .iter()
                .any(|p| matches!(p, TemplatePart::Expression { source, .. } if source == "BASE")),
            "template structure preserved for later analysis"
        ),
        other => panic!("expected template URL, got {other:?}"),
    }
}

// ── Error tolerance ─────────────────────────────────────────────────

#[test]
fn malformed_python_still_yields_facts_from_valid_regions() {
    let analysis = analyze("malformed.py");
    assert_eq!(analysis.status, ParseStatus::CompleteWithErrors);
    assert!(!analysis.diagnostics.is_empty());

    assert!(
        analysis.imports.iter().any(|i| i.specifier == "good"),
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
fn diagnostics_are_located_and_carry_no_source_text() {
    let analysis = analyze("malformed.py");
    for diagnostic in &analysis.diagnostics {
        assert!(
            !diagnostic.message.contains("broken") && !diagnostic.message.contains("good"),
            "diagnostic quotes source text: {}",
            diagnostic.message
        );
    }
    assert!(analysis.diagnostics.iter().any(|d| d.span.is_some()));
    assert!(
        analysis.diagnostics.len() <= 26,
        "diagnostics are capped per file"
    );
}

#[test]
fn non_utf8_python_fails_softly() {
    let analysis = analyze("invalid_utf8.py");
    assert_eq!(analysis.status, ParseStatus::Failed);
    assert_eq!(analysis.diagnostics[0].kind, DiagnosticKind::NotUtf8);
    assert!(analysis.symbols.is_empty() && analysis.routes.is_empty());
}

#[test]
fn missing_python_file_fails_softly() {
    let analysis = Analyzer::new()
        .unwrap()
        .analyze_file(&fixtures_root(), "does-not-exist.py")
        .expect("a missing file is a diagnostic, not a ParserError");
    assert_eq!(analysis.status, ParseStatus::Failed);
    assert_eq!(analysis.diagnostics[0].kind, DiagnosticKind::Unreadable);
}

// ── Model round-trip ────────────────────────────────────────────────

#[test]
fn python_analysis_round_trips_through_json() {
    for fixture in [
        "fastapi_routes.py",
        "flask_routes.py",
        "django_urls.py",
        "strings.py",
    ] {
        let mut analysis = analyze(fixture);
        // For the resolver only, and not in the document.
        analysis.router_facts = RouterFacts::default();
        analysis.module_facts = ModuleFacts::default();
        analysis.setting_facts = SettingFacts::default();
        analysis.depends = cartograph_parser::depends::DependsFacts::default();
        let json = serde_json::to_string(&analysis).unwrap();
        let back: FileAnalysis = serde_json::from_str(&json).unwrap();
        // The client facts (#247) are `#[serde(skip)]`, for the resolver to
        // read; every serialised field must still round-trip.
        analysis.clients = cartograph_parser::clients::ClientFacts::default();
        // Nor is what the graph calls each declaration (#301).
        for symbol in &mut analysis.symbols {
            symbol.qualified.clear();
            symbol.container = None;
        }
        for call in &mut analysis.http_calls {
            call.caller = None;
        }
        assert_eq!(analysis, back, "round trip lost information for {fixture}");
    }
}

#[test]
fn declaration_styles_serialise_as_the_syntax_they_name() {
    assert_eq!(
        serde_json::to_value(RouteDeclarationStyle::VerbDecorator).unwrap(),
        serde_json::json!("verb-decorator")
    );
    assert_eq!(
        serde_json::to_value(RouteDeclarationStyle::UrlConfEntry).unwrap(),
        serde_json::json!("url-conf-entry")
    );
    assert_eq!(
        serde_json::to_value(RouteDeclarationStyle::Registration).unwrap(),
        serde_json::json!("registration")
    );
}

// ── M07 regression: a blueprint may be bound to any name ─────────────

fn analyze_source(source: &str) -> FileAnalysis {
    let mut analyzer = Analyzer::new().expect("grammars load");
    analyzer
        .analyze_source("app/views.py", source)
        .expect("fixture parses")
}

/// Superset, `superset/views/health.py:26-36`.
///
/// Four Flask routes registered on a blueprint named `health_blueprint`. The
/// receiver-name list recognised `bp`, `app`, `router`, `api`, `blueprint` and
/// anything ending `_router`/`_app`, so all four were invisible at M07 — the
/// only route misses left in the corpus.
#[test]
fn a_blueprint_bound_to_any_name_still_declares_routes() {
    let analysis = analyze_source(
        r#"
health_blueprint = Blueprint("health", __name__)

@health_blueprint.route("/health")
def health():
    return "OK"

@health_blueprint.route("/ping")
def ping():
    return "OK"
"#,
    );
    let paths: Vec<String> = analysis
        .routes
        .iter()
        .map(|r| match &r.path {
            UrlObservation::Literal { value } => value.clone(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(paths, vec!["/health", "/ping"], "{:?}", analysis.routes);
    assert_eq!(analysis.routes[0].handler.as_deref(), Some("health"));
}

#[test]
fn an_unnamed_receiver_still_needs_a_path_argument() {
    // The evidence that makes an unknown receiver acceptable is the literal
    // path. `@mock.patch("app.core.settings")` is a decorator named for an
    // HTTP verb whose argument is a dotted import path, and it declares no
    // route. Without this the corpus would gain thousands of phantom routes:
    // PostHog alone contains 6,844 `@patch(...)` decorators.
    let analysis = analyze_source(
        r#"
@mock.patch("app.core.config.settings")
def test_something(mocked):
    pass

@some_object.get(timeout)
def not_a_route():
    pass
"#,
    );
    assert!(
        analysis.routes.is_empty(),
        "a non-path argument must not declare a route: {:?}",
        analysis.routes
    );
}

#[test]
fn a_known_registrar_still_works_without_a_literal_path() {
    // A recognised receiver is evidence in its own right, so a router whose
    // path is built elsewhere is still observed — the previous behaviour is
    // widened, never narrowed.
    let analysis = analyze_source(
        r"
@router.get(SOME_PATH)
def listing():
    pass
",
    );
    assert_eq!(analysis.routes.len(), 1, "{:?}", analysis.routes);
}

// ── Recovery F-002: `include()` mounts patterns; it is not a view ─────

/// Plane, `apps/api/plane/urls.py:21` (2026-10-30 assessment, F4).
///
/// `path("api/instances/", include("plane.license.urls"))` was recorded as a
/// route whose handler is `include`, and both of Plane's emitted HTTP edges
/// pointed at it. A mount serves nothing itself.
#[test]
fn a_django_include_is_a_mount_not_a_route() {
    let analysis = analyze_source(
        r#"
from django.urls import include, path, re_path
from . import views

urlpatterns = [
    path("api/", include("project.app.urls")),
    path("api/v2/", include(("project.v2.urls", "v2"), namespace="v2")),
    path("auth/", django.urls.include(auth_urls)),
    path("inline/", include([path("x/", views.x)])),
    path("drf/", include(router.urls)),
    re_path(r"^v(?P<version>[0-9]+)/", include("project.versioned.urls")),
    path(prefix, include("project.dynamic.urls")),
    path("orders/", views.create_order),
]
"#,
    );
    assert!(
        !analysis
            .routes
            .iter()
            .any(|r| r.handler.as_deref().is_some_and(|h| h.ends_with("include"))),
        "no route may have `include` as its handler: {:?}",
        analysis.routes
    );
    let handlers: Vec<_> = analysis
        .routes
        .iter()
        .filter_map(|r| r.handler.as_deref())
        .collect();
    assert_eq!(
        handlers,
        vec!["views.x", "views.create_order"],
        "real views stay routes"
    );

    let mounts: Vec<_> = analysis
        .url_inclusions
        .iter()
        .map(|m| (m.prefix.as_deref(), m.prefix_unresolved, &m.target))
        .collect();
    assert_eq!(mounts.len(), 7, "{mounts:?}");
    assert_eq!(
        mounts[0],
        (
            Some("api/"),
            false,
            &IncludedUrlConf::Module {
                specifier: "project.app.urls".into()
            }
        )
    );
    assert_eq!(
        mounts[1].2,
        &IncludedUrlConf::Module {
            specifier: "project.v2.urls".into()
        },
        "the `(module, app_name)` form names its module first"
    );
    assert_eq!(
        mounts[2].2,
        &IncludedUrlConf::Name {
            name: "auth_urls".into()
        },
        "a qualified `django.urls.include` is still an include"
    );
    assert!(matches!(mounts[3].2, IncludedUrlConf::Inline { .. }));
    assert_eq!(
        mounts[4].2,
        &IncludedUrlConf::Name {
            name: "router.urls".into()
        }
    );
    assert_eq!(
        (mounts[5].0, mounts[5].1),
        (None, true),
        "a `re_path` prefix with regex syntax after the anchor is not interpreted"
    );
    assert_eq!(
        (mounts[6].0, mounts[6].1),
        (None, true),
        "a variable prefix is unknown, not empty"
    );
}

/// Label Studio, `label_studio/core/urls.py:59-70, 104` and
/// `label_studio/projects/urls.py:61`. A `re_path` mount is read only when
/// its pattern is an anchored literal, which is what Django consumes.
#[test]
fn a_re_path_mount_composes_only_when_its_pattern_is_an_anchored_literal() {
    let analysis = analyze_source(
        r#"
urlpatterns = [
    re_path(r"^", include("project.root.urls")),
    re_path(r"^api-auth/", include("rest_framework.urls")),
    re_path(r"legacy/", include("project.legacy.urls")),
    re_path(r"^api/(?P<v>[0-9]+)/", include("project.versioned.urls")),
    path("api/projects/", include((api_patterns, "projects"), namespace="api")),
]
"#,
    );
    let mounts: Vec<_> = analysis
        .url_inclusions
        .iter()
        .map(|m| (m.prefix.as_deref(), m.prefix_unresolved))
        .collect();
    assert_eq!(
        mounts,
        vec![
            (Some(""), false),
            (Some("api-auth/"), false),
            (None, true),
            (None, true),
            (Some("api/projects/"), false),
        ],
        "`^` consumes nothing; `^api-auth/` consumes exactly that; an \
         unanchored pattern is searched for anywhere, and a group is regex"
    );
    assert_eq!(
        analysis.url_inclusions[4].target,
        IncludedUrlConf::Name {
            name: "api_patterns".into()
        },
        "the `(patterns, app_name)` form can name a list"
    );
}

/// Plane, `apps/api/plane/app/urls/__init__.py`: twenty modules' patterns
/// are spread into one `urlpatterns`.
#[test]
fn spreading_patterns_into_urlpatterns_mounts_them_with_no_prefix() {
    let analysis = analyze_source(
        r#"
from .analytic import urlpatterns as analytic_urls
from .asset import urlpatterns as asset_urls

urlpatterns = [*analytic_urls, path("x/", views.x)]
urlpatterns += [*asset_urls]
other = [*not_a_url_conf]

def build():
    urlpatterns = [*inside_a_function]
"#,
    );
    let names: Vec<_> = analysis
        .url_inclusions
        .iter()
        .map(|m| {
            assert_eq!(m.prefix.as_deref(), Some(""));
            match &m.target {
                IncludedUrlConf::Name { name } => name.as_str(),
                other => panic!("unexpected target {other:?}"),
            }
        })
        .collect();
    assert_eq!(
        names,
        vec!["analytic_urls", "asset_urls"],
        "only the module-level `urlpatterns` is what Django serves"
    );
}

#[test]
fn a_call_records_the_function_it_sits_in() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "app/views.py",
            "helper()\n\ndef handler():\n    helper()\n\nclass View:\n    def get(self):\n        helper()\n",
        )
        .expect("analyses");
    let scopes: Vec<(u32, Option<&str>)> = analysis
        .calls
        .iter()
        .map(|call| (call.span.start_line, call.enclosing.as_deref()))
        .collect();
    assert_eq!(
        scopes,
        vec![(1, None), (4, Some("handler")), (8, Some("get"))]
    );
}

/// A statement in a class body is scoped to the class; only a method's body is
/// scoped to the method.
#[test]
fn a_call_in_a_class_body_is_scoped_to_the_class() {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let analysis = analyzer
        .analyze_source(
            "app/views.py",
            "class View:\n    handler = make()\n\n    def get(self):\n        helper()\n",
        )
        .expect("analyses");
    let scopes: Vec<(u32, Option<&str>)> = analysis
        .calls
        .iter()
        .map(|call| (call.span.start_line, call.enclosing.as_deref()))
        .collect();
    assert_eq!(scopes, vec![(2, Some("View")), (5, Some("get"))]);
}

/// Issue #122 review: Django serves a list spliced into `urlpatterns` by
/// concatenation, `+=` or `.extend` exactly as it serves a spread, so each is
/// a mount with no prefix. A call and `urlpatterns` itself name no list.
#[test]
fn splicing_a_list_into_urlpatterns_mounts_it_with_no_prefix() {
    let analysis = analyze_source(
        r#"
urlpatterns = [path("a/", v)] + api_urls + [*extra, path("b/", v)]
urlpatterns += more_urls
urlpatterns += shop_api.api_urlpatterns
urlpatterns.extend(ext_urls)
urlpatterns = [*single.dotted]
urlpatterns += [*single_name]
urlpatterns = urlpatterns + [path("c/", v)] + static(settings.MEDIA_URL)
urlpatterns = (paren_urls)
other = [path("x/", v)] + not_spliced
other.extend(not_spliced_either)
urlpatterns.append(not_a_list)
if settings.DEBUG:
    urlpatterns += debug_urls

def build():
    urlpatterns.extend(inside_a_function)
    urlpatterns += inside_too
"#,
    );
    let names: Vec<_> = analysis
        .url_inclusions
        .iter()
        .map(|m| {
            assert_eq!(m.prefix.as_deref(), Some(""));
            match &m.target {
                IncludedUrlConf::Name { name } => name.as_str(),
                other => panic!("unexpected target {other:?}"),
            }
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "api_urls",
            "extra",
            "more_urls",
            "shop_api.api_urlpatterns",
            "ext_urls",
            "single.dotted",
            "single_name",
            "paren_urls",
            "debug_urls",
        ],
    );
}
// ── Issue #161: a literal boolean value is recorded ──────────────────

#[test]
fn a_literal_boolean_value_is_recorded_and_nothing_else_is() {
    let analysis = analyze_source(
        "class Token:\n    class Meta:\n        a = True\n        b = False\n        c = (True)\n        d: bool = False\n        e = f = True\n        g = CONCRETE\n        h = not CONCRETE\n        i = bool(1)\n        j = 1\n        k = \"True\"\n        l = True,\n        m = None\n        n = True if X else False\n",
    );
    let value = |name: &str| find(&analysis, name).value_bool;
    assert_eq!(value("a"), Some(true));
    assert_eq!(value("b"), Some(false));
    assert_eq!(value("c"), Some(true), "parentheses are looked through");
    assert_eq!(value("d"), Some(false), "an annotation is looked through");
    assert_eq!(
        value("e"),
        Some(true),
        "a chained assignment is looked through"
    );
    for name in ["g", "h", "i", "j", "k", "l", "m", "n"] {
        assert_eq!(value(name), None, "`{name}` is not a literal boolean");
    }
    // Additive in the parse JSON: absent when there is no literal boolean.
    let json = serde_json::to_value(find(&analysis, "g")).unwrap();
    assert!(json.get("value_bool").is_none(), "{json}");
    let json = serde_json::to_value(find(&analysis, "b")).unwrap();
    assert_eq!(json["value_bool"], serde_json::json!(false));
}

// ── Issue #255: what a base class's name is bound to ─────────────────

#[test]
fn a_variable_records_the_names_its_value_can_be() {
    let analysis = analyze_source(
        "A = db.Model\nB = Base\nC: type = (db . Model)\nD = E = a.b.c\nF = make()\nG = make().Model\nH = bases[0]\nI = \"db.Model\"\nJ = True\nK = x or y\nL = None\nM = a.b if c else object\nN = a.b if c else f()\nO = t.cast(Any, db.Model)\nP = cast(Any)\nQ = cast(typ=Any, val=x)\n",
    );
    let name = |text: &str| AssignedValue::Name {
        name: text.to_owned(),
    };
    let value = |variable: &str| find(&analysis, variable).assigned.clone();
    assert_eq!(value("A"), Some(name("db.Model")));
    assert_eq!(value("B"), Some(name("Base")));
    assert_eq!(value("C"), Some(name("db.Model")));
    assert_eq!(value("D"), Some(name("a.b.c")));
    assert_eq!(value("L"), Some(name("None")));
    assert_eq!(
        value("M"),
        Some(AssignedValue::Choice {
            values: vec![name("a.b"), name("object")]
        })
    );
    assert_eq!(
        value("O"),
        Some(AssignedValue::Cast {
            function: "t.cast".to_owned(),
            value: Box::new(name("db.Model"))
        })
    );
    for variable in ["F", "G", "H", "I", "J", "K", "N", "P", "Q"] {
        assert_eq!(value(variable), None, "`{variable}` is not a name");
    }
    // The `parse --json` document does not change.
    let json = serde_json::to_value(find(&analysis, "A")).unwrap();
    assert!(json.get("assigned").is_none(), "{json}");
}

#[test]
fn bases_that_are_not_names_and_dunder_all_are_recorded_for_the_resolver() {
    let analysis = analyze_source(
        "from m import X\n__all__ = [\"X\", 'Y']\nclass A(B, make(), G[T], metaclass=M):\n    pass\nclass C(metaclass=abc.ABCMeta, total=False):\n    pass\n",
    );
    let class = find(&analysis, "A");
    assert_eq!(class.bases, vec!["B"]);
    let make = Callee::Identifier {
        name: "make".to_owned(),
    };
    assert_eq!(class.other_bases, vec![Some(make), None, None]);
    // An abstract class is an ordinary one; no other keyword is a base.
    assert!(find(&analysis, "C").other_bases.is_empty());
    assert_eq!(analysis.dunder_all, vec!["X", "Y"]);
    let json = serde_json::to_value(&analysis).unwrap();
    assert!(json.get("dunder_all").is_none(), "{json}");
    assert!(json["symbols"][1].get("other_bases").is_none(), "{json}");
}

#[test]
fn what_a_class_statement_says_of_a_table_is_kept() {
    let analysis = analyze_source(
        "class A(M, table=True): ...\nclass B(M, table=False): ...\nclass C(M, table=(True)): ...\nclass D(M, table=FLAG): ...\nclass E(M, table=conf.TABLES): ...\nclass F(M, table=not x): ...\nclass G(M, **opts): ...\nclass H(M, table=None): ...\nclass I(M, registry=r): ...\nclass J(M, table=True, **opts): ...\nclass K(M): ...\nclass L(M, metaclass=T, frozen=True): ...\nclass N: ...\n",
    );
    let unread = |name: Option<&str>| TableKeyword::Unread(name.map(str::to_owned));
    let expected = [
        ("A", TableKeyword::Is(true), false),
        ("B", TableKeyword::Is(false), false),
        ("C", TableKeyword::Is(true), false),
        ("D", unread(Some("FLAG")), false),
        ("E", unread(Some("conf.TABLES")), false),
        ("F", unread(None), false),
        ("G", unread(Some("**opts")), false),
        ("H", TableKeyword::Is(false), false),
        ("I", TableKeyword::Absent, true),
        ("J", TableKeyword::Is(true), false),
    ];
    let found = &analysis.module_facts.class_tables;
    // A class that says nothing of a table is not among them.
    assert_eq!(found.len(), expected.len());
    for (said, (class, table, has_registry)) in found.iter().zip(expected) {
        assert_eq!(said.class, find(&analysis, class).span, "{class}");
        assert_eq!(
            (&said.table, said.has_registry),
            (&table, has_registry),
            "{class}"
        );
    }
    // The `parse --json` document does not change.
    let json = serde_json::to_string(&analysis).unwrap();
    assert!(!json.contains("class_tables"), "{json}");
}

#[test]
fn an_annotated_alias_is_kept_by_its_type() {
    let analysis = analyze_source(
        "import typing as t\nA = Annotated[Session, Depends(get_db)]\nB: TypeAlias = t.Annotated[AsyncSession | None, Depends(get_redis)]\nC = Annotated[db.Session, \"a cache\"]\nQ = Annotated[\"Session\", 1]\nD = Optional[Session]\nE = Annotated\ndef f():\n    G = Annotated[Session, 1]\nclass H:\n    I = Annotated[Session, 1]\n",
    );
    let kept: Vec<(&str, Vec<&str>)> = analysis
        .query_facts
        .annotated
        .iter()
        .map(|(name, words)| (name.as_str(), words.iter().map(String::as_str).collect()))
        .collect();
    // What stands beside the type is left out, and only a module's are kept.
    assert_eq!(
        kept,
        vec![
            ("A", vec!["Session"]),
            ("B", vec!["AsyncSession", "None"]),
            ("C", vec!["db", "Session"]),
            ("Q", vec!["Session"]),
        ]
    );
}

#[test]
fn a_value_decided_option_bound_in_a_form_not_read_is_recorded_without_a_value() {
    let analysis = analyze_source(
        "class Meta:\n    if A:\n        abstract = True\n    try:\n        proxy = True\n    except E:\n        pass\n    x, abstract = 1, True\n    (proxy := True)\n    abstract |= B\n    if A:\n        ordering = [\"id\"]\n        x, y = 1, 2\n",
    );
    let bound: Vec<(&str, bool)> = analysis
        .symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Variable)
        .map(|s| {
            (
                s.name.as_str(),
                s.value_span.is_some() || s.value_bool.is_some(),
            )
        })
        .collect();
    assert_eq!(
        bound,
        vec![
            ("abstract", false),
            ("proxy", false),
            ("abstract", false),
            ("proxy", false),
            ("abstract", false),
        ],
        "only `abstract` and `proxy`, each with no value; `ordering` and `x` under `if` stay unrecorded"
    );

    // `queryset`'s conditional exception (issue #126) is unchanged, and a
    // function's locals are still not class attributes.
    let analysis = analyze_source(
        "class View:\n    if A:\n        queryset = Order.objects.all()\n    def get(self):\n        abstract = True\n        x, proxy = 1, True\n        (abstract := True)\n",
    );
    let names: Vec<&str> = analysis
        .symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Variable)
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, vec!["queryset"]);
    assert!(find(&analysis, "queryset").value_span.is_none());
}

// ── Name bindings (issue #167) ──────────────────────────────────────

type Binding = (String, Option<String>, Option<String>, u32);

/// (name, function, class, line) of every recorded binding, sorted.
fn bindings(analysis: &FileAnalysis) -> Vec<Binding> {
    let mut found: Vec<_> = analysis
        .name_bindings
        .iter()
        .map(|b| {
            (
                b.name.clone(),
                b.function.clone(),
                b.class.clone(),
                b.span.start_line,
            )
        })
        .collect();
    found.sort();
    found
}

fn binding(name: &str, function: Option<&str>, line: u32) -> Binding {
    (name.to_owned(), function.map(str::to_owned), None, line)
}

fn class_binding(name: &str, class: &str, line: u32) -> Binding {
    (name.to_owned(), None, Some(class.to_owned()), line)
}

#[test]
fn a_name_rebound_in_a_function_is_recorded_as_local_to_it() {
    let analysis = analyze_source(
        "class TestMigration:\n    def prepare(self):\n        Part = self.old_state.apps.get_model('part', 'part')\n        Part.objects.create(name='x')\n",
    );
    // `self` is a parameter the `self.old_state…` call goes through.
    assert_eq!(
        bindings(&analysis),
        vec![
            binding("Part", Some("prepare"), 3),
            binding("self", Some("prepare"), 2)
        ]
    );
}

#[test]
fn every_python_binding_form_in_a_function_is_recorded() {
    let analysis = analyze_source(
        "def f(A, B=1, C: int = 2, *D, E: int, **F):
    G, [H, *I] = x()
    J += 1
    K: int = 3
    for L in x():
        pass
    with x() as M, x() as (N, O):
        pass
    if (P := x()):
        pass
    try:
        pass
    except E as Q:
        pass
    self.R = 1
    S[0] = 1
    A(); B(); C(); D(); E(); F(); G(); H(); I(); J(); K(); L(); M(); N(); O(); P(); Q(); R(); S()
",
    );
    let names: Vec<_> = bindings(&analysis)
        .into_iter()
        .map(|(name, function, _, _)| {
            assert_eq!(function.as_deref(), Some("f"), "{name} is local to f");
            name
        })
        .collect();
    // `self.R` and `S[0]` bind no name.
    assert_eq!(
        names,
        [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q"
        ]
    );
}

#[test]
fn bindings_outside_a_function_are_recorded_where_they_are_visible() {
    let analysis = analyze_source(
        "A, B = x()
for C in x():
    pass
D = 1
class Holder:
    E, F = x()
    G = 1
    def m(self):
        global H
        H = 1
A(); B(); C(); D(); E(); F(); G(); H()
",
    );
    // `D` and `G` are already module- and class-scope variables, so they
    // are not repeated; `E` and `F` are attributes of `Holder`; `global H` is
    // visible file-wide, and the assignment after it is recorded where it
    // sits.
    assert_eq!(
        bindings(&analysis),
        vec![
            binding("A", None, 1),
            binding("B", None, 1),
            binding("C", None, 2),
            class_binding("E", "Holder", 6),
            class_binding("F", "Holder", 6),
            binding("H", None, 9),
            binding("H", Some("m"), 10),
        ]
    );
}

#[test]
fn a_class_body_in_a_function_binds_for_the_class_not_the_function() {
    let analysis = analyze_source(
        "def h():\n    class K:\n        Part, z = 1, 2\n        for Item in x():\n            pass\n    return Part.objects.filter(), Item(), z()\n",
    );
    assert_eq!(
        bindings(&analysis),
        vec![
            class_binding("Item", "K", 4),
            class_binding("Part", "K", 3),
            class_binding("z", "K", 3),
        ]
    );
}

#[test]
fn a_binding_no_call_goes_through_is_not_recorded() {
    // Neither `total` nor `Part` is the root of any call here; `Model` and
    // `apps` are.
    let analysis = analyze_source(
        "def f(apps, total):\n    Part = apps.get_model('part', 'part')\n    Model = apps.get_model('part', 'part')\n    return Model.objects.count() + total\n",
    );
    assert_eq!(
        bindings(&analysis),
        vec![
            binding("Model", Some("f"), 3),
            binding("apps", Some("f"), 1)
        ]
    );
}

#[test]
fn a_local_import_and_a_comprehension_variable_are_not_bindings() {
    // The import is resolved as an import; the comprehension's variable is
    // local to the comprehension.
    let analysis = analyze_source(
        "def f(xs):\n    from part.models import Part\n    names = [Part for Part in xs]\n    return Part.objects.all()\n",
    );
    assert_eq!(bindings(&analysis), vec![]);
}
/// #168: a request is where its method name is, in Python as in TypeScript.
/// A parenthesised chain is the one way Python spreads a call's receiver over
/// several lines; a call whose arguments do so keeps its first line.
#[test]
fn a_request_is_located_at_its_method_name() {
    let analysis = analyze_source(
        r#"
response = (
    requests
    .get("/orders")
)
created = requests.post(
    "/orders",
)
"#,
    );
    let positions: Vec<(&str, u32, u32)> = analysis
        .http_calls
        .iter()
        .map(|h| (h.callee.as_str(), h.span.start_line, h.span.start_column))
        .collect();
    assert_eq!(
        positions,
        [("requests.get", 4, 6), ("requests.post", 6, 20)]
    );
}

/// Which recorded calls are marked as reaching a lambda parameter or a
/// comprehension target (issue #163), by callee text.
fn bound_in_expression(analysis: &FileAnalysis) -> Vec<(String, bool)> {
    analysis
        .calls
        .iter()
        .map(|c| (c.callee.to_string(), c.bound_in_expression))
        .collect()
}

#[test]
fn a_call_through_a_lambda_parameter_or_comprehension_target_is_marked() {
    let analysis = analyze_source(
        "def f(xs):\n    a = [g() for g in xs]\n    b = {k: h.run() for k, (h, _) in xs}\n    c = (lambda m, *n, p=q(): m() + n.x())\n    d = (lambda: g())\n    return g()\n",
    );
    assert_eq!(
        bound_in_expression(&analysis),
        [
            ("g".to_owned(), true),
            ("h.run".to_owned(), true),
            // A parameter's default is evaluated outside the lambda.
            ("q".to_owned(), false),
            ("m".to_owned(), true),
            ("n.x".to_owned(), true),
            ("g".to_owned(), false),
            ("g".to_owned(), false),
        ]
    );
}

#[test]
fn a_comprehension_target_does_not_mark_a_call_outside_it() {
    // `g` is local to the comprehension; the call in `k` is not inside it.
    let analysis =
        analyze_source("def f(xs):\n    return [g for g in xs]\n\ndef k():\n    return g()\n");
    assert_eq!(bound_in_expression(&analysis), [("g".to_owned(), false)]);
}

#[test]
fn what_is_evaluated_outside_a_comprehension_or_lambda_reaches_the_outer_name() {
    // A first iterable and a parameter's default (#343). The element, a
    // condition, a second iterable and a lambda's body are inside.
    for (source, expected) in [
        ("[g.x for g in g()]", &[false][..]),
        ("{g: g for g in g.all()}", &[false]),
        ("[g(1) for g in g(2)]", &[true, false]),
        ("[1 for g in xs if g()]", &[true]),
        ("[1 for x in xs for g in g()]", &[true]),
        ("[x for x in g() for g in xs]", &[false]),
        ("(lambda g=g(): g())", &[false, true]),
        ("[[g.x for g in g()] for g in xs]", &[true]),
        ("[g for g in [g.x for g in g()]]", &[false]),
        ("[1 for g in (lambda g: g())]", &[true]),
    ] {
        let analysis = analyze_source(&format!("def f(xs):\n    return {source}\n"));
        let mut marks: Vec<_> = analysis.calls.iter().collect();
        marks.sort_by_key(|call| call.span.start_column);
        let marks: Vec<bool> = marks.iter().map(|call| call.bound_in_expression).collect();
        assert_eq!(marks, expected, "{source}");
    }
}

#[test]
fn a_call_in_a_lambda_body_or_a_generator_is_marked_deferred() {
    let analysis = analyze_source(
        "def f(xs):\n    a = lambda p=q(): g()\n    b = (h() for x in r())\n    c = [i() for x in xs]\n    d = {j(): k() for x in xs}\n    return (y for y in xs if m())\n",
    );
    let deferred: Vec<(String, bool)> = analysis
        .calls
        .iter()
        .map(|c| (c.callee.to_string(), c.deferred))
        .collect();
    assert_eq!(
        deferred,
        [
            // A parameter default runs where the lambda is written.
            ("q".to_owned(), false),
            ("g".to_owned(), true),
            ("h".to_owned(), true),
            // A generator's first iterable runs at once.
            ("r".to_owned(), false),
            ("i".to_owned(), false),
            ("j".to_owned(), false),
            ("k".to_owned(), false),
            ("m".to_owned(), true),
        ]
    );
}

// ── Columns are characters, and a byte order mark is not text (#263) ─

#[test]
fn python_columns_count_characters_and_skip_a_byte_order_mark() {
    let source = "from app import x\nlabel = \"日本\"; requests.get(f\"/é/{x}\")\n";
    let analyze = |source: &str| {
        Analyzer::new()
            .expect("grammars load")
            .analyze_source("client.py", source)
            .expect("analyses")
    };
    let analysis = analyze(source);
    let columns = |a: &FileAnalysis| {
        let spans = [a.symbols[0].span, a.calls[0].span, a.http_calls[0].span];
        spans.map(|span| (span.start_column, span.end_column))
    };
    assert_eq!(columns(&analysis)[1], (15, 38));
    let ascii = source.replace(['日', '本', 'é'], "z");
    assert_eq!(columns(&analysis), columns(&analyze(&ascii)));
    // The import on the marked line included.
    assert_eq!(analysis, analyze(&format!("\u{feff}{source}")));
}

/// In a class body, what binds a name that decides the class's table other
/// than by a plain assignment is a variable with no value (#261).
#[test]
fn an_unread_binding_of_a_table_option_has_no_value() {
    let source = "class A:
    db_table = 'a'
    db_table += 'b'
    del db_table
    if X:
        db_table = 'c'
    x, y = 1, 2
    def f(self, db_table): db_table = 1
";
    let analysis = Analyzer::new()
        .expect("grammars load")
        .analyze_source("models.py", source)
        .expect("analyses");
    let bound: Vec<_> = analysis
        .symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Variable)
        .map(|s| (s.name.as_str(), s.span.start_line, s.value_span.is_some()))
        .collect();
    assert_eq!(
        bound,
        [
            ("db_table", 2, true),
            ("db_table", 3, false),
            ("db_table", 4, false),
            ("db_table", 6, false),
        ]
    );
}

/// `SQLAlchemy`'s `session.get(Order, 1)` was listed as a request that could not
/// be read (#343). A class and an identity after it are no URL and its options.
#[test]
fn a_row_read_by_its_identity_is_not_a_request() {
    for (call, requests) in [
        ("session.get(Order, 1)", 0),
        ("await self.session.get(models.Order, order_id)", 0),
        ("db.session.get(Order, ident=1)", 0),
        ("session.get(\n    Order,  # the model\n    1,\n)", 0),
        // A URL held under some name, alone or with options.
        ("session.get(url)", 1),
        ("session.get(url, params)", 1),
        ("session.get(ORDERS_URL, params)", 1),
        ("session.get(ApiUrl)", 1),
        ("session.get(ApiUrl,  # the service\n)", 1),
        ("session.get(BaseUrl, params=p)", 1),
        ("session.get(BaseUrl, **options)", 1),
        ("session.get(Endpoints.ORDERS, timeout=5)", 1),
        ("session.get(self.model, id)", 1),
        ("session.delete(Order, 1)", 1),
        // `requests.get(url, params)` takes two by position.
        ("requests.get(Url, params)", 1),
    ] {
        let analysis = analyze_source(&format!("async def f(session):\n    x = {call}\n"));
        assert_eq!(analysis.http_calls.len(), requests, "{call}");
    }
}

/// #258: the process ended here, also where a guard that tracks brackets and
/// strings would see no indentation at all.
#[test]
fn deeply_indented_python_fails_as_a_file_and_not_as_a_process() {
    let nested = |unit: &str, between: &str| -> String {
        let lines = (0..520).map(|n| format!("{}if x:\n{between}", unit.repeat(n)));
        lines.collect::<String>() + &unit.repeat(520) + "x = 'a'\n"
    };
    let plain = nested(" ", "");
    for source in [
        plain.clone(),
        nested("\t", ""),
        plain.replace('\n', "\r\n"),
        nested(" ", "# note\n"),
        nested(" ", "\n"),
        // What the parser recovers from.
        format!("x = (\n{plain}"),
        format!("def f(:\n  d = {{'a': [1, 2\n{plain}"),
        format!("x = 'abc\n{plain}"),
        format!("x = \"\"\"abc\n{plain}"),
        format!("x = f'{{a!r:{{w}}'\n{plain}"),
    ] {
        let mut analyzer = Analyzer::new().expect("grammars load");
        let analysis = analyzer.analyze_source("deep.py", &source).expect("read");
        assert_eq!(analysis.status, ParseStatus::Failed);
        let kinds: Vec<_> = analysis.diagnostics.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, [DiagnosticKind::IndentedTooDeeply]);
    }
    // A list or a docstring of many widths is ordinary, and is read.
    let widths: String = (0..300).map(|n| " ".repeat(n) + "1,\n").collect();
    for source in [
        format!("x = [\n{widths}]\ny = 'a'\n"),
        format!("def f():\n    \"\"\"\n{widths}    \"\"\"\n"),
    ] {
        let mut analyzer = Analyzer::new().expect("grammars load");
        let analysis = analyzer.analyze_source("wide.py", &source).expect("read");
        assert_eq!(analysis.status, ParseStatus::Complete);
    }
}
