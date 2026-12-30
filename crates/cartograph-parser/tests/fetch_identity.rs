//! Which `fetch(…)` call is the global Fetch API (#177, #194, #215).
//!
//! The global `fetch` is the one observed. A binding named `fetch` between
//! the call and the global scope — a function, variable, class, parameter, or
//! an import whose *local name* is `fetch` — shadows it, and the call is not a
//! request Cartograph can vouch for, unless that import is of a Fetch API
//! library such as `node-fetch` (observed, without the GET default). An import that binds some other name
//! shadows nothing, whatever its module is called. `window.fetch`,
//! `globalThis.fetch` and `self.fetch` reach the same global unless the
//! receiver is itself bound in the file.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{HttpMethodHint, RequestContext};

/// `(callee, method hint, has the GET-default context)` per observation.
fn observed(source: &str) -> Vec<(String, Option<HttpMethodHint>, bool)> {
    let analysis = Analyzer::new()
        .expect("grammars load")
        .analyze_source("web/client.ts", source)
        .expect("analyses");
    analysis
        .http_calls
        .iter()
        .map(|call| {
            (
                call.callee.clone(),
                call.method_hint,
                call.request_context == Some(RequestContext::FetchWithoutMethod),
            )
        })
        .collect()
}

fn global_get(callee: &str) -> (String, Option<HttpMethodHint>, bool) {
    (callee.to_owned(), None, true)
}

// ── #177: a local `fetch` is not the Fetch API ──────────────────────

#[test]
fn a_module_level_declaration_named_fetch_is_not_observed() {
    for declaration in [
        "function fetch(path: string) { return path.toUpperCase(); }",
        "const fetch = (path: string) => path;",
        "let fetch = (path: string) => path;",
        "var fetch = (path: string) => path;",
        "const { fetch } = helpers;",
        "class fetch { constructor(p: string) {} }",
        "export function fetch(path: string) { return path; }",
        "export const fetch = (path: string) => path;",
        "export default function fetch(path: string) { return path; }",
    ] {
        let source =
            format!("{declaration}\nexport function label() {{ return fetch('/orders'); }}\n");
        assert_eq!(observed(&source), [], "{declaration}");
    }
}

#[test]
fn a_local_binding_named_fetch_is_not_observed() {
    for source in [
        "function load(fetch: any) { return fetch('/orders'); }",
        "const load = (fetch: any) => fetch('/orders');",
        "export async function load({ fetch }: Ctx) { return fetch('/orders'); }",
        "function load() { const fetch = make(); return fetch('/orders'); }",
        "function load() { if (x) { var fetch = make(); } return fetch('/orders'); }",
        "function load() { function fetch(p: string) { return p; } return fetch('/orders'); }",
        "try { run(); } catch (fetch) { fetch('/orders'); }",
        "for (const fetch of fns) { fetch('/orders'); }",
    ] {
        assert_eq!(observed(source), [], "{source}");
    }
}

#[test]
fn a_fetch_bound_elsewhere_does_not_shadow_this_call() {
    // A method or property named `fetch`, or a parameter of a sibling
    // function, is not in scope at the call: the call is the global fetch.
    for source in [
        "class Api { fetch() { return 1; } load() { return fetch('/orders'); } }",
        "const api = { fetch: 1 }; export const load = () => fetch('/orders');",
        "function other(fetch: any) { return fetch; }\nexport const load = () => fetch('/orders');",
        "function other() { const fetch = 1; return fetch; }\nexport const load = () => fetch('/orders');",
    ] {
        assert_eq!(observed(source), [global_get("fetch")], "{source}");
    }
}

// ── #194: only an import that binds `fetch` shadows it ──────────────

#[test]
fn an_import_that_binds_another_name_keeps_the_global_fetch() {
    for import in [
        "import { fetcher } from './lib/fetch';",
        "import 'isomorphic-fetch';",
        "import 'whatwg-fetch';",
        "import createClient from 'openapi-fetch';",
        "import * as fetchUtils from './fetch';",
        "import { fetch as fetchJson } from './http';",
        "import type { FetchOptions } from 'ofetch';",
        "import fetchAlias = Http.fetch;",
        "import client = require('./fetch');",
    ] {
        let source = format!("{import}\nexport const load = () => fetch('/api/items');\n");
        assert_eq!(observed(&source), [global_get("fetch")], "{import}");
    }
}

#[test]
fn an_import_that_binds_fetch_shadows_the_global_fetch() {
    // Imports from a Fetch API library are observed instead: see
    // `a_fetch_library_import_is_observed_without_the_get_default`.
    for import in [
        "import { request as fetch } from './http';",
        "import * as fetch from './fetch';",
        "import fetch from './lib/fetch';",
        "import fetch from 'ofetch';",
        "import fetch = require('./fetch');",
        "import fetch = Http.request;",
    ] {
        let source = format!("{import}\nexport const load = () => fetch('/api/items');\n");
        assert_eq!(observed(&source), [], "{import}");
    }
}

// ── #215: `window.fetch`, `globalThis.fetch`, `self.fetch` ──────────

#[test]
fn global_receivers_of_fetch_are_observed_like_fetch() {
    let source = "export const a = () => window.fetch('/api/a', { method: 'POST' });\n\
                  export const b = () => globalThis.fetch('/api/b');\n\
                  export const c = () => self.fetch('/api/c', { headers: {} });\n\
                  export const d = () => window.fetch(`/api/d/${id}`, { method: 'DELETE' });\n";
    assert_eq!(
        observed(source),
        [
            ("window.fetch".to_owned(), Some(HttpMethodHint::Post), false),
            global_get("globalThis.fetch"),
            global_get("self.fetch"),
            (
                "window.fetch".to_owned(),
                Some(HttpMethodHint::Delete),
                false
            ),
        ]
    );
}

#[test]
fn a_local_fetch_does_not_shadow_window_fetch() {
    // `window.fetch` names the global property, not the local function.
    let source = "function fetch(p: string) { return p; }\n\
                  export const load = () => window.fetch('/api/items');\n";
    assert_eq!(observed(source), [global_get("window.fetch")]);
}

#[test]
fn a_bound_receiver_is_not_the_global_object() {
    for source in [
        "function load(window: any) { return window.fetch('/api/items'); }",
        "function load() { const self = this; return self.fetch('/api/items'); }",
        "const self = makeClient();\nexport const load = () => self.fetch('/api/items');",
        "import window from './fake-window';\nexport const load = () => window.fetch('/api/items');",
        "import { globalThis } from './shim';\nexport const load = () => globalThis.fetch('/api/items');",
        "class globalThis {}\nexport const load = () => globalThis.fetch('/api/items');",
    ] {
        assert_eq!(observed(source), [], "{source}");
    }
}

#[test]
fn other_receivers_of_fetch_are_not_observed() {
    for source in [
        "export const load = () => store.fetch('/api/items');",
        "export const load = () => this.fetch('/api/items');",
        "export const load = () => window.location.fetch('/api/items');",
        "export const load = () => window.fetcher('/api/items');",
    ] {
        assert_eq!(observed(source), [], "{source}");
    }
}

// ── Review of #177: a Fetch API library's `fetch` is still a request ─

/// `(callee, method hint, has the GET-default context)` for a library fetch.
fn library(method: Option<HttpMethodHint>) -> (String, Option<HttpMethodHint>, bool) {
    ("fetch".to_owned(), method, false)
}

#[test]
fn a_fetch_library_import_is_observed_without_the_get_default() {
    // Observed as before #177: a request, but the GET default is promised
    // only for the global `fetch`.
    for binding in [
        "import fetch from 'node-fetch';",
        "import fetch, { Headers } from 'node-fetch';",
        "import { default as fetch } from 'cross-fetch';",
        "import { fetch } from 'undici';",
        "import { fetch, Agent } from 'undici';",
        "import { fetch } from 'whatwg-fetch';",
        "import fetch from 'isomorphic-unfetch';",
        "import fetch = require('node-fetch');",
        "const fetch = require('node-fetch');",
        "var fetch = require('cross-fetch');",
    ] {
        let source = format!(
            "{binding}\nexport const load = () => fetch('/api/items');\n\
             export const save = () => fetch('/api/items', {{ method: 'POST' }});\n"
        );
        assert_eq!(
            observed(&source),
            [library(None), library(Some(HttpMethodHint::Post))],
            "{binding}"
        );
    }
}

#[test]
fn only_the_library_export_that_is_fetch_counts() {
    for binding in [
        "import * as fetch from 'node-fetch';",
        "import { Agent as fetch } from 'undici';",
        "import type fetch from 'node-fetch';\nconst fetch = make();",
        "const fetch = require('node-fetch').wrap(x);",
        "const fetch = require('./node-fetch');",
        "const fetch = load('node-fetch');",
    ] {
        let source = format!("{binding}\nexport const load = () => fetch('/api/items');\n");
        assert_eq!(observed(&source), [], "{binding}");
    }
}

#[test]
fn a_parameter_shadows_a_library_fetch_too() {
    // SvelteKit's `load({ fetch })` and any other parameter stay refused:
    // nothing in the file says what the caller passes.
    let source = "import fetch from 'node-fetch';\n\
                  export const load = ({ fetch }: Ctx) => fetch('/api/a');\n\
                  export const other = () => fetch('/api/b');\n";
    assert_eq!(observed(source), [library(None)]);
    assert_eq!(
        observed("export const load = ({ fetch }: Ctx) => fetch('/api/a');\n"),
        []
    );
}

#[test]
fn a_type_only_import_binds_no_value() {
    for import in [
        "import type { fetch } from './types';",
        "import { type fetch } from './types';",
        "import type fetch from './types';",
    ] {
        let source = format!("{import}\nexport const load = () => fetch('/api/items');\n");
        assert_eq!(observed(&source), [global_get("fetch")], "{import}");
    }
}

#[test]
fn a_var_hoisted_from_a_top_level_block_shadows_the_global_fetch() {
    for source in [
        "if (!globalThis.fetch) { var fetch = polyfill(); }\n\
         export const load = () => fetch('/api/items');",
        "try { var fetch = polyfill(); } catch (e) {}\n\
         export const load = () => fetch('/api/items');",
        "if (old) { var window = fake(); }\n\
         export const load = () => window.fetch('/api/items');",
    ] {
        assert_eq!(observed(source), [], "{source}");
    }
    // A `let` or `const` in a block stays in that block.
    let source = "if (old) { let fetch = polyfill(); }\n\
                  export const load = () => fetch('/api/items');";
    assert_eq!(observed(source), [global_get("fetch")]);
}

// ── #264: which method names the Fetch API upper-cases ──────────────

/// `patch` is sent as written, and no server takes it for `PATCH`.
#[test]
fn fetch_upper_cases_every_method_but_patch() {
    for (written, read) in [
        ("patch", None),
        ("Patch", None),
        ("PATCH", Some(HttpMethodHint::Patch)),
        ("delete", Some(HttpMethodHint::Delete)),
        ("get", Some(HttpMethodHint::Get)),
        ("post", Some(HttpMethodHint::Post)),
        ("Put", Some(HttpMethodHint::Put)),
    ] {
        let source = format!(
            "export const a = () => fetch('/me', {{ method: '{written}' }});\n\
             export const b = () => window.fetch('/me', {{ method: '{written}' }});\n"
        );
        assert_eq!(
            observed(&source),
            [
                ("fetch".to_owned(), read, false),
                ("window.fetch".to_owned(), read, false),
            ],
            "{written}"
        );
        let library_source = format!(
            "import fetch from 'node-fetch';\n\
             export const a = () => fetch('/me', {{ method: '{written}' }});\n"
        );
        assert_eq!(observed(&library_source), [library(read)], "{written}");
    }
}

/// Axios upper-cases whatever it is given.
#[test]
fn axios_upper_cases_patch() {
    let source = "import axios from 'axios';\n\
                  export const a = () => axios('/me', { method: 'patch' });\n\
                  export const b = () => axios({ url: '/me', method: 'patch' });\n";
    let methods: Vec<_> = observed(source).into_iter().map(|(_, m, _)| m).collect();
    assert_eq!(
        methods,
        [Some(HttpMethodHint::Patch), Some(HttpMethodHint::Patch)]
    );
}
