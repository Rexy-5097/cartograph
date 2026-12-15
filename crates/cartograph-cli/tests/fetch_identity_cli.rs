//! Which `fetch` is the Fetch API, exercised through the real binary.
//!
//! Only the global `fetch` sends a request. A local function that happens to
//! be called `fetch` must not become an HTTP edge (#177); an import that does
//! not bind the name `fetch` must not cost a real `fetch` its GET default
//! (#194); and `window.fetch(…)`, `globalThis.fetch(…)` and `self.fetch(…)`
//! are that same global (#215).

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-fetch-identity-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn matched(&self) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .arg("match")
            .arg(&self.root)
            .arg("--json")
            .output()
            .expect("the binary runs");
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "match did not emit JSON: {e}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `(client_file, client_line, status, first candidate's route)` per match.
fn decisions(report: &Value) -> Vec<(String, u64, String, String)> {
    report["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|m| {
            (
                m["client_file"].as_str().unwrap_or_default().to_owned(),
                m["client_line"].as_u64().unwrap_or_default(),
                m["status"].as_str().unwrap_or_default().to_owned(),
                m["candidates"][0]["route"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect()
}

/// #177: the issue's reproduction. A local string helper named `fetch` is
/// not a request, so there is no observation and no edge.
#[test]
fn a_local_function_named_fetch_is_not_a_request() {
    let tree = Tree::new("local-function");
    tree.write(
        "client.ts",
        "function fetch(path:string){return path.toUpperCase();}\n\
         export function label(){return fetch('/orders');}\n",
    );
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\
         @app.get('/orders')\ndef list_orders(): return []\n",
    );
    let report = tree.matched();
    assert_eq!(report["totals"]["client_calls"], 0, "{report:#}");
    assert_eq!(report["totals"]["edges"], 0, "{report:#}");
}

const ITEMS_BACKEND: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n\
@app.get(\"/api/items\")\ndef list_items(): ...\n\n\
@app.post(\"/api/items\")\ndef create_item(): ...\n";

/// #194: the issue's reproduction. `import { fetcher } from './lib/fetch'`
/// binds `fetcher`; the `fetch` below it is still the global one, a GET.
#[test]
fn an_import_from_a_module_named_fetch_keeps_the_get_default() {
    let tree = Tree::new("module-named-fetch");
    tree.write("main.py", ITEMS_BACKEND);
    tree.write(
        "web/lib/fetch.ts",
        "export const fetcher = (u: string) => u;\n",
    );
    tree.write(
        "web/a.ts",
        "export async function loadA() { return fetch('/api/items'); }\n",
    );
    tree.write(
        "web/b.ts",
        "import { fetcher } from './lib/fetch';\n\
         export async function loadB() { return fetch('/api/items'); }\n",
    );
    let report = tree.matched();
    assert_eq!(
        decisions(&report),
        [
            (
                "web/a.ts".into(),
                1,
                "strong".into(),
                "GET /api/items".into()
            ),
            (
                "web/b.ts".into(),
                2,
                "strong".into(),
                "GET /api/items".into()
            ),
        ],
        "{report:#}"
    );
    assert_eq!(report["totals"]["edges"], 2, "{report:#}");
}

/// #194: the polyfill and client-library spellings the issue names.
#[test]
fn polyfill_and_client_imports_do_not_bind_fetch() {
    for (tag, import) in [
        ("isomorphic", "import 'isomorphic-fetch';"),
        ("openapi", "import createClient from 'openapi-fetch';"),
        ("renamed", "import { fetch as fetchJson } from './http';"),
    ] {
        let tree = Tree::new(tag);
        tree.write("main.py", ITEMS_BACKEND);
        tree.write(
            "web/b.ts",
            &format!("{import}\nexport async function loadB() {{ return fetch('/api/items'); }}\n"),
        );
        let report = tree.matched();
        assert_eq!(
            decisions(&report),
            [(
                "web/b.ts".into(),
                2,
                "strong".into(),
                "GET /api/items".into()
            )],
            "{import}: {report:#}"
        );
    }
}

/// #215: the issue's reproduction, plus `self.fetch`.
#[test]
fn window_global_this_and_self_fetch_are_the_global_fetch() {
    let tree = Tree::new("member-fetch");
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\n\
         @app.post(\"/api/a\")\ndef a(): ...\n\n\
         @app.post(\"/api/e\")\ndef e(): ...\n\n\
         @app.get(\"/api/f\")\ndef f(): ...\n\n\
         @app.get(\"/api/g\")\ndef g(): ...\n\n\
         @app.post(\"/api/g\")\ndef g_post(): ...\n",
    );
    tree.write(
        "web/client.ts",
        "export function a() { return fetch('/api/a', { method: 'POST' }); }\n\
         export function e() { return window.fetch('/api/e', { method: 'POST' }); }\n\
         export function f() { return globalThis.fetch('/api/f'); }\n\
         export function g() { return self.fetch('/api/g'); }\n",
    );
    let report = tree.matched();
    assert_eq!(report["totals"]["client_calls"], 4, "{report:#}");
    assert_eq!(
        decisions(&report),
        [
            (
                "web/client.ts".into(),
                1,
                "exact".into(),
                "POST /api/a".into()
            ),
            (
                "web/client.ts".into(),
                2,
                "exact".into(),
                "POST /api/e".into()
            ),
            (
                "web/client.ts".into(),
                3,
                "strong".into(),
                "GET /api/f".into()
            ),
            // Without a method, the global fetch is a GET: the POST route
            // on the same path is ruled out, as for a bare `fetch`.
            (
                "web/client.ts".into(),
                4,
                "strong".into(),
                "GET /api/g".into()
            ),
        ],
        "{report:#}"
    );
    assert_eq!(report["totals"]["edges"], 4, "{report:#}");
}

/// Review of #177: a `fetch` imported from a Fetch API library sends real
/// requests and keeps its edge, as before the fix, but without the GET
/// default; a `fetch` parameter (a Svelte route's `load({ fetch })`) stays
/// refused.
#[test]
fn a_fetch_library_import_keeps_its_edge_and_a_parameter_does_not() {
    let tree = Tree::new("library-fetch");
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\
         @app.get('/orders')\ndef list_orders(): return []\n",
    );
    tree.write(
        "server/orders.ts",
        "import fetch from 'node-fetch';\n\
         export const orders = () => fetch('/orders');\n",
    );
    tree.write(
        "routes/+page.ts",
        "export const load = ({ fetch }: Ctx) => fetch('/orders');\n",
    );
    let report = tree.matched();
    assert_eq!(report["totals"]["client_calls"], 1, "{report:#}");
    assert_eq!(
        decisions(&report),
        [(
            "server/orders.ts".into(),
            2,
            "strong".into(),
            "GET /orders".into()
        )],
        "{report:#}"
    );
    assert_eq!(report["totals"]["edges"], 1, "{report:#}");
}
