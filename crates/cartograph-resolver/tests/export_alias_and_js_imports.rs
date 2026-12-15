//! Names a module exports under an alias (#193), and relative imports written
//! with the emitted JavaScript's extension (#221).

use cartograph_core::EdgeKind;
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{
    ModuleIndex, Resolution, Scope, add_client_call_edges, collect_exported_constants,
    evaluate_expression, scope_for_file, scope_for_file_in,
};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

/// Call edges as `(caller, callee)` pairs.
fn call_edges(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let mut graph = ArchitectureGraph::new();
    add_client_call_edges(&mut graph, &parsed, &modules, None).expect("endpoints exist");
    let mut out: Vec<(String, String)> = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::Call)
        .map(|e| {
            (
                graph.node(e.source()).unwrap().name().to_owned(),
                graph.node(e.target()).unwrap().name().to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

fn value_of(scope: &Scope, name: &str) -> Option<String> {
    evaluate_expression(name, scope).as_literal()
}

const API: &str = "function loadItems() { return fetch('/api/items'); }\n\
     function loadUsers() { return fetch('/api/users'); }\n\
     export function loadPlain() { return fetch('/api/plain'); }\n\
     export { loadItems as fetchItems, loadUsers as default };\n";

// ── #193: `export { a as b }` ───────────────────────────────────────

#[test]
fn an_aliased_constant_is_exported_under_its_alias_only() {
    let parsed = analyze(&[(
        "web/config.ts",
        "const BASE = '/api';\nexport const USERS_BASE = '/api';\nexport { BASE as API_BASE };\n",
    )]);
    let exported = collect_exported_constants(&parsed);
    let names = &exported["web/config.ts"];
    let mut keys: Vec<&str> = names.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["API_BASE", "USERS_BASE"]);
}

#[test]
fn an_importer_reads_an_aliased_constant() {
    let parsed = analyze(&[
        (
            "web/config.ts",
            "const BASE = '/api';\nexport { BASE as API_BASE };\n",
        ),
        (
            "web/c.ts",
            "import { API_BASE, BASE } from './config';\nexport function items() { return fetch(`${API_BASE}/items`); }\n",
        ),
    ]);
    let exported = collect_exported_constants(&parsed);
    let scope = scope_for_file(&parsed[1], &exported);
    assert_eq!(value_of(&scope, "API_BASE").as_deref(), Some("/api"));
    // `BASE` is not exported under that name, so importing it binds nothing.
    assert_eq!(value_of(&scope, "BASE"), None);
}

#[test]
fn an_aliased_name_resolves_to_the_declaration_it_stands_for() {
    let parsed = analyze(&[
        ("web/api.ts", API),
        ("web/page.ts", "import { fetchItems } from './api';\n"),
    ]);
    let modules = ModuleIndex::build(&parsed);
    let from = modules.file("web/page.ts").expect("analysed");
    match modules.resolve_typescript(from, "fetchItems") {
        Resolution::Declared {
            file, name, line, ..
        } => {
            assert_eq!(file, "web/api.ts");
            assert_eq!(name, "loadItems", "the declaration's own name");
            assert_eq!(line, 1);
        }
        other => panic!("expected the declaration: {other:?}"),
    }
}

#[test]
fn a_call_through_an_exported_alias_reaches_the_wrapper() {
    let edges = call_edges(&[
        ("web/api.ts", API),
        (
            "web/page.ts",
            "import { fetchItems, loadPlain } from './api';\n\
             export function ItemsPage() { return fetchItems(); }\n\
             export function PlainPage() { return loadPlain(); }\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![
            ("ItemsPage".to_owned(), "loadItems".to_owned()),
            ("PlainPage".to_owned(), "loadPlain".to_owned()),
        ]
    );
}

#[test]
fn a_call_through_an_import_alias_reaches_the_wrapper() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export function loadItems() { return fetch('/api/items'); }\n",
        ),
        (
            "web/page.ts",
            "import { loadItems as li } from './api';\nexport function Page() { return li(); }\n",
        ),
    ]);
    assert_eq!(edges, vec![("Page".to_owned(), "loadItems".to_owned())]);
}

#[test]
fn a_call_through_an_aliased_re_export_reaches_the_wrapper() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export function loadItems() { return fetch('/api/items'); }\n",
        ),
        (
            "web/index.ts",
            "export { loadItems as fetchItems } from './api';\n",
        ),
        (
            "web/page.ts",
            "import { fetchItems } from './index';\nexport function Page() { return fetchItems(); }\n",
        ),
    ]);
    assert_eq!(edges, vec![("Page".to_owned(), "loadItems".to_owned())]);
}

// ── #221: `./config.js` names `config.ts` ───────────────────────────

fn resolved(files: &[(&str, &str)], javascript: &[&str], specifier: &str) -> Option<String> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed).with_javascript_files(javascript.iter().copied());
    modules.resolve_relative_module(specifier, "web/client.ts")
}

#[test]
fn a_js_specifier_resolves_to_its_typescript_source() {
    let files = [("web/config.ts", "export const API = '/api';\n")];
    assert_eq!(
        resolved(&files, &[], "./config.js").as_deref(),
        Some("web/config.ts")
    );
    // As written, without an extension, it resolved already.
    assert_eq!(
        resolved(&files, &[], "./config").as_deref(),
        Some("web/config.ts")
    );
}

#[test]
fn each_javascript_extension_maps_to_its_own_source() {
    let files = [
        ("web/a.tsx", "export const A = 1;\n"),
        ("web/b.tsx", "export const B = 1;\n"),
        ("web/c.mts", "export const C = 1;\n"),
        ("web/d.cts", "export const D = 1;\n"),
    ];
    assert_eq!(
        resolved(&files, &[], "./a.js").as_deref(),
        Some("web/a.tsx")
    );
    assert_eq!(
        resolved(&files, &[], "./b.jsx").as_deref(),
        Some("web/b.tsx")
    );
    assert_eq!(
        resolved(&files, &[], "./c.mjs").as_deref(),
        Some("web/c.mts")
    );
    assert_eq!(
        resolved(&files, &[], "./d.cjs").as_deref(),
        Some("web/d.cts")
    );
    // Never across module kinds: `.mjs` is not `c.ts`, `.cjs` is not `d.mts`.
    assert_eq!(resolved(&files, &[], "./c.js"), None);
    assert_eq!(resolved(&files, &[], "./d.mjs"), None);
    assert_eq!(resolved(&files, &[], "./a.mjs"), None);
}

#[test]
fn a_js_specifier_is_refused_when_the_javascript_file_exists_too() {
    let files = [("web/config.ts", "export const API = '/api';\n")];
    assert_eq!(resolved(&files, &["web/config.js"], "./config.js"), None);
    // Another JavaScript file beside it changes nothing.
    assert_eq!(
        resolved(&files, &["web/other.js"], "./config.js").as_deref(),
        Some("web/config.ts")
    );
}

#[test]
fn a_js_specifier_with_two_typescript_sources_is_refused() {
    let files = [
        ("web/config.ts", "export const API = '/api';\n"),
        ("web/config.tsx", "export const API = '/v2';\n"),
    ];
    assert_eq!(resolved(&files, &[], "./config.js"), None);
}

#[test]
fn a_js_specifier_with_no_source_is_refused() {
    let files = [("web/other.ts", "export const API = '/api';\n")];
    assert_eq!(resolved(&files, &[], "./config.js"), None);
    assert_eq!(resolved(&files, &[], "./.js"), None);
}

#[test]
fn an_imported_constant_is_read_through_a_js_specifier() {
    let parsed = analyze(&[
        ("web/config.ts", "export const API = '/api';\n"),
        (
            "web/client.ts",
            "import { API } from './config.js';\nexport function c() { return fetch(`${API}/orders`); }\n",
        ),
    ]);
    let exported = collect_exported_constants(&parsed);
    let modules = ModuleIndex::build(&parsed);
    let scope = scope_for_file_in(&parsed[1], &exported, &modules);
    assert_eq!(value_of(&scope, "API").as_deref(), Some("/api"));

    let both = ModuleIndex::build(&parsed).with_javascript_files(["web/config.js"]);
    let scope = scope_for_file_in(&parsed[1], &exported, &both);
    assert_eq!(value_of(&scope, "API"), None, "which file runs is unknown");
}

#[test]
fn a_call_through_a_js_specifier_reaches_the_wrapper() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export function loadItems() { return fetch('/api/items'); }\n",
        ),
        (
            "web/page.ts",
            "import { loadItems } from './api.js';\nexport function Page() { return loadItems(); }\n",
        ),
    ]);
    assert_eq!(edges, vec![("Page".to_owned(), "loadItems".to_owned())]);
}
