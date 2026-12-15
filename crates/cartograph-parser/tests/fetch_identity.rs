//! Which `fetch(…)` call is the global Fetch API (#177, #194, #215).
//!
//! The global `fetch` is the one observed. A binding named `fetch` between
//! the call and the global scope — a function, variable, class, parameter, or
//! an import whose *local name* is `fetch` — shadows it, and the call is not a
//! request Cartograph can vouch for. An import that binds some other name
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
    for import in [
        "import fetch from 'node-fetch';",
        "import fetch, { Headers } from 'node-fetch';",
        "import { fetch } from 'undici';",
        "import { fetch, Agent } from 'undici';",
        "import { request as fetch } from './http';",
        "import * as fetch from './fetch';",
        "import fetch = require('node-fetch');",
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
