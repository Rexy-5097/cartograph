//! A request's URL and method, through the real binary (#173, #174).
//!
//! Request data never states the request's URL or method (#173), and an
//! options object's method is its last effective value, or none when a later
//! spread may replace it (#174). Each test is the issue's reproduction.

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
            "cartograph-request-overrides-{tag}-{}-{:?}",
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

/// `(status, first candidate's route)` per match.
fn decisions(report: &Value) -> Vec<(String, String)> {
    report["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|m| {
            (
                m["status"].as_str().unwrap_or_default().to_owned(),
                m["candidates"][0]["route"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect()
}

/// Every route an edge points at, as `METHOD /path`.
fn edge_routes(report: &Value) -> Vec<String> {
    report["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .filter(|m| m["status"] == "exact" || m["status"] == "strong")
        .filter_map(|m| m["candidates"][0]["route"].as_str().map(str::to_owned))
        .collect()
}

/// #173: `axios.post(url, data)` sends `POST /orders`; the body's `url` and
/// `method` keys are body fields.
#[test]
fn axios_post_data_does_not_redirect_the_edge() {
    let tree = Tree::new("axios-data");
    tree.write(
        "client.ts",
        "import axios from 'axios';\n\
         export function send(){ return axios.post('/orders', {url:'/preview', method:'GET'}); }\n",
    );
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\
         @app.post('/orders')\ndef create_order(): return []\n\
         @app.get('/preview')\ndef preview(): return []\n",
    );
    let report = tree.matched();
    assert_eq!(
        decisions(&report),
        [("exact".to_owned(), "POST /orders".to_owned())],
        "{report:#}"
    );
    assert_eq!(report["totals"]["edges"], 1, "{report:#}");
}

/// #174: the spread replaces `POST`, so no definite `POST` edge is claimed.
#[test]
fn a_spread_after_the_fetch_method_claims_no_post_edge() {
    let tree = Tree::new("fetch-spread");
    tree.write(
        "client.ts",
        "const override={method:'GET'};\n\
         export function load(){ return fetch('/orders', {method:'POST', ...override}); }\n",
    );
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\
         @app.post('/orders')\ndef create_order(): return []\n\
         @app.get('/orders')\ndef list_orders(): return []\n",
    );
    let report = tree.matched();
    assert!(
        !edge_routes(&report).contains(&"POST /orders".to_owned()),
        "{report:#}"
    );
    assert_eq!(report["totals"]["edges"], 0, "{report:#}");
}

/// The issue's control: a literal after the spread is the effective method.
#[test]
fn a_literal_after_the_spread_is_the_fetch_method() {
    let tree = Tree::new("fetch-literal-after-spread");
    tree.write(
        "client.ts",
        "const override={method:'GET'};\n\
         export function load(){ return fetch('/orders', {...override, method:'POST'}); }\n",
    );
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\
         @app.post('/orders')\ndef create_order(): return []\n\
         @app.get('/orders')\ndef list_orders(): return []\n",
    );
    let report = tree.matched();
    assert_eq!(
        edge_routes(&report),
        ["POST /orders".to_owned()],
        "{report:#}"
    );
}

/// #173 review: a positional URL wins whatever it is, so a config or init
/// `url` never decides the edge.
#[test]
fn a_config_url_never_overrides_a_dynamic_positional_url() {
    let tree = Tree::new("dynamic-positional");
    tree.write(
        "client.ts",
        "import axios from 'axios';\n\
         export const a = (endpoint) => axios.post(endpoint, {x:1}, {url:'/preview'});\n\
         export const b = (endpoint) => fetch(endpoint, {url:'/preview', method:'POST'});\n\
         export const c = (endpoint) => axios(endpoint, {url:'/preview'});\n",
    );
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\
         @app.post('/preview')\ndef preview(): return []\n",
    );
    let report = tree.matched();
    assert_eq!(report["totals"]["client_calls"], 3, "{report:#}");
    assert_eq!(report["totals"]["edges"], 0, "{report:#}");
    assert!(
        report["matches"]
            .as_array()
            .expect("matches")
            .iter()
            .all(|m| m["candidates"].as_array().is_none_or(Vec::is_empty)),
        "{report:#}"
    );
}
