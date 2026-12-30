//! The reproductions of #176 and #219, through the real binary.
//!
//! A network-path URL (`//two.example/orders`) names another host, and a URL
//! with no path (`?page=2`) resolves against the page that issues it. Neither
//! may be joined to a local route.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-urlforms-{tag}-{}-{:?}",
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

    fn match_json(&self) -> Value {
        let output = cartograph()
            .args(["match", "--json"])
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "match did not emit JSON: {e}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }

    fn match_text(&self) -> String {
        let output = cartograph()
            .arg("match")
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn only_match(value: &Value) -> &Value {
    let matches = value["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 1, "{matches:#?}");
    &matches[0]
}

#[test]
fn a_network_path_url_is_not_joined_to_a_local_route() {
    let tree = Tree::new("176");
    tree.write(
        "repro/client.ts",
        "export function load(){return fetch('//two.example/orders');}\n",
    );
    tree.write(
        "repro/app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/{tenant}/orders')\ndef tenant_orders(tenant: str): return []\n",
    );

    let value = tree.match_json();
    let decision = only_match(&value);
    assert_eq!(decision["status"], "unsupported", "{decision:#}");
    assert_eq!(
        decision["unsupported_reason"], "ClientTargetsAbsoluteHost",
        "{decision:#}"
    );
    assert_eq!(decision["client_route"], "UNKNOWN //two.example/orders");
    assert_eq!(value["totals"]["edges"], 0, "{}", value["totals"]);
}

#[test]
fn a_query_only_url_is_not_joined_to_the_root_route() {
    let tree = Tree::new("219");
    tree.write(
        "proj/urls.py",
        "from django.urls import path\nfrom . import views\n\nurlpatterns = [\n    path(\"\", views.index),\n    path(\"orders/\", views.orders),\n]\n",
    );
    tree.write(
        "proj/views.py",
        "def index(request): ...\ndef orders(request): ...\n",
    );
    tree.write(
        "web/client.ts",
        "export function nextPage() { return fetch('?page=2'); }\n",
    );

    let value = tree.match_json();
    let decision = only_match(&value);
    assert_eq!(decision["status"], "unsupported", "{decision:#}");
    assert_eq!(
        decision["unsupported_reason"], "ClientPathNotCanonical",
        "{decision:#}"
    );
    assert_eq!(value["totals"]["edges"], 0, "{}", value["totals"]);
    assert_eq!(value["totals"]["strong"], 0, "{}", value["totals"]);

    let text = tree.match_text();
    assert!(
        text.contains("url `?page=2` has no path: it resolves against the page that issues it"),
        "{text}"
    );
}

#[test]
fn a_dot_relative_url_is_not_joined_to_a_parameter_route() {
    let tree = Tree::new("dots");
    tree.write(
        "repro/client.ts",
        "export function load(){return fetch('./orders');}\n",
    );
    tree.write(
        "repro/app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/{tenant}/orders')\ndef tenant_orders(tenant: str): return []\n",
    );

    let value = tree.match_json();
    let decision = only_match(&value);
    assert_eq!(decision["status"], "unsupported", "{decision:#}");
    assert_eq!(
        decision["unsupported_reason"], "ClientPathNotCanonical",
        "{decision:#}"
    );
    assert_eq!(value["totals"]["edges"], 0, "{}", value["totals"]);

    let text = tree.match_text();
    assert!(
        text.contains(
            "url `./orders` has a `.` or `..` segment, which Cartograph does not resolve"
        ),
        "{text}"
    );
}

// ── #265: a URL with no leading `/` ─────────────────────────────────

const ORDERS: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get('/orders')\ndef root(): return []\n\n@app.get('/orders/{id}')\ndef one(id): return []\n\n@app.get('/api/orders')\ndef api(): return []\n";

/// The handler each request in `client` is joined to, or why there is none.
fn orders_reached(tag: &str, file: &str, client: &str) -> Vec<String> {
    let tree = Tree::new(tag);
    tree.write("server/main.py", ORDERS);
    tree.write(file, client);
    let value = tree.match_json();
    let mut found: Vec<_> = value["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|m| {
            let told = match m["status"].as_str().expect("status") {
                "exact" | "strong" => &m["candidates"][0]["handler"],
                "unsupported" => &m["unsupported_reason"],
                _ => &m["status"],
            };
            (
                m["client_line"].as_u64().expect("line"),
                told.as_str().expect("text").to_owned(),
            )
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, told)| told).collect()
}

#[test]
fn a_url_with_no_leading_slash_is_not_joined_to_the_root() {
    let tree = Tree::new("265");
    tree.write("server/main.py", ORDERS);
    tree.write(
        "web/a.ts",
        "export function f() { return fetch('orders'); }\n",
    );
    let value = tree.match_json();
    let decision = only_match(&value);
    assert_eq!(
        decision["unsupported_reason"], "ClientPathNotCanonical",
        "{decision:#}"
    );
    assert_eq!(value["totals"]["edges"], 0, "{}", value["totals"]);
    let text = tree.match_text();
    assert!(
        text.contains(
            "url `orders` has no leading `/`: it resolves against the page that issues it"
        ),
        "{text}"
    );
}

#[test]
fn every_way_of_writing_a_page_relative_url_is_refused() {
    let client = "import axios from 'axios';\n\
        const PATH = 'orders';\n\
        const empty = axios.create({ baseURL: '' });\n\
        export const a = () => axios.get('orders');\n\
        export const b = (id: string) => fetch(`orders/${id}`);\n\
        export const c = () => fetch(PATH);\n\
        export const e = () => empty.get('orders');\n";
    assert_eq!(
        orders_reached("265-forms", "web/a.ts", client),
        ["ClientPathNotCanonical"; 4]
    );
}

#[test]
fn a_base_that_starts_with_a_slash_keeps_the_match() {
    let client = "import axios from 'axios';\n\
        import ky from 'ky';\n\
        const api = axios.create({ baseURL: '/api' });\n\
        const root = axios.create({ baseURL: '/' });\n\
        const http = ky.create({ prefixUrl: '/' });\n\
        const client = ky.create({ prefixUrl: '/api' });\n\
        export const a = () => api.get('orders');\n\
        export const b = () => root.get('orders');\n\
        export const c = () => http.get('orders');\n\
        export const d = () => client.get('orders');\n\
        export const e = () => fetch('/orders');\n";
    assert_eq!(
        orders_reached("265-bases", "web/a.ts", client),
        ["api", "root", "root", "api", "root"]
    );
}

/// `https://site.example` and `orders`, with the slash ky puts between them.
#[test]
fn a_client_on_the_page_s_origin_keeps_the_match() {
    let client = "import ky from 'ky';\n\
        const http = ky.create({ prefixUrl: location.origin });\n\
        const host = typeof window === 'undefined' ? '' : window.location.origin;\n\
        const client = ky.create({ prefixUrl: host });\n\
        const api = ky.create({ prefixUrl: '' });\n\
        export const a = () => http.get('orders');\n\
        export const b = () => client.get('orders');\n\
        export const c = () => api.get('orders');\n\
        export const d = () => http.get('orders?since=10:00');\n\
        export const e = (o: any) => http.get('orders', { ...o });\n\
        export const f = () => http.get('./orders');\n";
    assert_eq!(
        orders_reached("265-origin", "web/a.ts", client),
        [
            "root",
            "root",
            "ClientPathNotCanonical",
            "root",
            "root",
            "ClientPathNotCanonical"
        ]
    );
}

/// Starlette's and Flask's test clients serve it from the root.
#[test]
fn a_python_client_has_no_page() {
    let client = "from fastapi.testclient import TestClient\n\
        from main import app\n\n\
        client = TestClient(app)\n\n\
        def test_orders():\n    client.get('orders/1')\n";
    assert_eq!(
        orders_reached("265-python", "server/test_orders.py", client),
        ["one"]
    );
}
