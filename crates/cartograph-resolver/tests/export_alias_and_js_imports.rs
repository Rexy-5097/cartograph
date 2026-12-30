//! Names a module exports under an alias (#193), and relative imports written
//! with the emitted JavaScript's extension (#221).

use cartograph_core::EdgeKind;
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{
    ModuleIndex, Resolution, Scope, Senders, add_client_call_edges, collect_exported_constants,
    evaluate_expression, resolve_url, scope_for_file, scope_for_file_in,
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
    add_client_call_edges(&mut graph, &parsed, &modules, &Senders::default(), None)
        .expect("endpoints exist");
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

// ── #221: Python constants imported from another module ─────────────

/// The URL each request in the last file resolves to, through its imports.
fn python_urls(files: &[(&str, &str)]) -> Vec<Option<String>> {
    let parsed = analyze(files);
    let exported = collect_exported_constants(&parsed);
    let modules = ModuleIndex::build(&parsed);
    let client = parsed.last().expect("a client file");
    let scope = scope_for_file_in(client, &exported, &modules);
    client
        .http_calls
        .iter()
        .map(|call| resolve_url(call, client, &scope).and_then(|r| r.value.as_literal()))
        .collect()
}

const CALLS: &str = "import requests\nfrom .config import API\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n";

#[test]
fn issue_221_a_python_constant_imported_from_a_sibling_module_resolves() {
    let urls = python_urls(&[
        ("pyclient/__init__.py", ""),
        ("pyclient/config.py", "API = \"/api\"\n"),
        ("pyclient/calls.py", CALLS),
    ]);
    assert_eq!(urls, vec![Some("/api/orders".to_owned())]);
}

#[test]
fn an_absolute_aliased_python_import_resolves() {
    let urls = python_urls(&[
        ("pyclient/__init__.py", ""),
        (
            "pyclient/config.py",
            "BASE = \"/api\"\nAPI = BASE + \"/v1\"\n",
        ),
        (
            "pyclient/calls.py",
            "import requests\nfrom pyclient.config import API as ROOT\n\ndef a():\n    return requests.get(f\"{ROOT}/orders\")\n",
        ),
    ]);
    assert_eq!(urls, vec![Some("/api/v1/orders".to_owned())]);
}

#[test]
fn a_python_constant_re_exported_by_a_package_resolves() {
    let urls = python_urls(&[
        ("pyclient/__init__.py", "from .config import API\n"),
        ("pyclient/config.py", "API = \"/api\"\n"),
        (
            "app/calls.py",
            "import requests\nfrom pyclient import API\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
        ),
    ]);
    assert_eq!(urls, vec![Some("/api/orders".to_owned())]);
}

#[test]
fn a_python_constant_the_source_module_rebinds_is_refused() {
    for config in [
        "API = \"/api\"\nAPI = \"/v2\"\n",
        "API = \"/api\"\nfor API in [\"/v2\"]:\n    pass\n",
        "API = \"/api\"\nAPI, OTHER = \"/v2\", \"/x\"\n",
        "API = \"/api\"\ndef switch():\n    global API\n    API = \"/v2\"\n",
        "API = \"/api\"\nAPI += \"/v2\"\n",
        "import os\nif os.environ.get(\"X\"):\n    API = \"/api\"\n",
        "API = \"/api\"\nfrom .other import *\n",
        "import os\nAPI = os.environ[\"API\"]\n",
    ] {
        let urls = python_urls(&[
            ("pyclient/__init__.py", ""),
            ("pyclient/other.py", "API = \"/x\"\n"),
            ("pyclient/config.py", config),
            ("pyclient/calls.py", CALLS),
        ]);
        assert_ne!(urls, vec![Some("/api/orders".to_owned())], "{config}");
        assert_ne!(urls, vec![Some("/v2/orders".to_owned())], "{config}");
    }
}

#[test]
fn a_python_import_matching_two_modules_is_refused() {
    let urls = python_urls(&[
        ("a/config.py", "API = \"/api\"\n"),
        ("b/config.py", "API = \"/v2\"\n"),
        (
            "client/calls.py",
            "import requests\nfrom config import API\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
        ),
    ]);
    assert_eq!(urls, vec![None]);
}

#[test]
fn a_python_import_of_an_unknown_module_is_refused() {
    let urls = python_urls(&[("pyclient/__init__.py", ""), ("pyclient/calls.py", CALLS)]);
    assert_eq!(urls, vec![None]);
}

#[test]
fn a_local_binding_shadows_an_imported_python_constant() {
    let urls = python_urls(&[
        ("pyclient/__init__.py", ""),
        ("pyclient/config.py", "API = \"/api\"\n"),
        (
            "pyclient/calls.py",
            "import requests\nfrom .config import API\n\ndef a(API):\n    return requests.get(f\"{API}/orders\")\n\ndef b():\n    API = \"/v2\"\n    return requests.get(f\"{API}/orders\")\n\ndef c():\n    return requests.get(f\"{API}/orders\")\n",
        ),
    ]);
    assert_eq!(urls, vec![None, None, Some("/api/orders".to_owned())]);
}

#[test]
fn the_importing_module_rebinding_the_name_is_refused() {
    for calls in [
        "import requests\nfrom .config import API\nAPI = \"/v2\"\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
        "import requests\nfrom .config import API\nfrom .other import API\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
        "import requests\nfrom .config import API\nfrom .other import *\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
        "import requests\ntry:\n    from .config import API\nexcept ImportError:\n    pass\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
        "import requests\n\ndef a():\n    from .config import API\n    return requests.get(f\"{API}/orders\")\n",
    ] {
        let urls = python_urls(&[
            ("pyclient/__init__.py", ""),
            ("pyclient/config.py", "API = \"/api\"\n"),
            ("pyclient/other.py", "API = \"/x\"\n"),
            ("pyclient/calls.py", calls),
        ]);
        assert_ne!(urls, vec![Some("/api/orders".to_owned())], "{calls}");
        assert_ne!(urls, vec![Some("/x/orders".to_owned())], "{calls}");
    }
}

#[test]
fn a_python_import_without_the_module_index_binds_nothing() {
    // `scope_for_file` has no module index, so it cannot resolve a Python
    // module and leaves the constant unknown, as before.
    let parsed = analyze(&[
        ("pyclient/__init__.py", ""),
        ("pyclient/config.py", "API = \"/api\"\n"),
        ("pyclient/calls.py", CALLS),
    ]);
    let exported = collect_exported_constants(&parsed);
    let scope = scope_for_file(&parsed[2], &exported);
    assert_eq!(value_of(&scope, "API"), None);
}

#[test]
fn a_python_module_beside_a_package_of_the_same_name_is_refused() {
    // CPython imports the package `cfg/`, not `cfg.py`; which one runs is not
    // decided by the order candidates are tried, so neither is taken.
    let files = [
        ("pyclient/__init__.py", ""),
        ("pyclient/cfg.py", "API = \"/api\"\n"),
        ("pyclient/cfg/__init__.py", "API = \"/v2\"\n"),
        (
            "pyclient/use.py",
            "import requests\nfrom .cfg import API\n\ndef t():\n    return requests.get(f\"{API}/orders\")\n",
        ),
    ];
    assert_eq!(python_urls(&files), vec![None]);

    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    assert_eq!(
        modules.resolve_python_module(".cfg", "pyclient/use.py"),
        None
    );
    assert_eq!(
        modules.resolve_python_module("pyclient.cfg", "pyclient/use.py"),
        None
    );
    let from = modules.file("pyclient/use.py").expect("analysed");
    assert!(!modules.resolve_python(from, "API").is_definite());

    // Either alone still resolves.
    let alone = analyze(&[
        ("pyclient/__init__.py", ""),
        ("pyclient/cfg/__init__.py", "API = \"/v2\"\n"),
        ("pyclient/use.py", files[3].1),
    ]);
    let modules = ModuleIndex::build(&alone);
    assert_eq!(
        modules
            .resolve_python_module(".cfg", "pyclient/use.py")
            .as_deref(),
        Some("pyclient/cfg/__init__.py")
    );
}
