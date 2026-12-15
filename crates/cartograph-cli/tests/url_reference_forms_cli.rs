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
