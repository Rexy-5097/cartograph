//! The reproductions of #200 and #220, through the real binary.
//!
//! A backend that declares a route in both trailing-slash forms serves each
//! form from its own route (#200), and the text output of `match` states why a
//! result is ambiguous rather than calling every one a tie (#220).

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
            "cartograph-ambiguity-{tag}-{}-{:?}",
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

#[test]
fn stacked_slash_forms_each_serve_their_own_calls() {
    let tree = Tree::new("200");
    tree.write(
        "server/app.py",
        "from fastapi import FastAPI, APIRouter\n\
         app = FastAPI()\n\
         router = APIRouter(prefix=\"/api/items\")\n\
         \n\
         @router.get(\"\")\n\
         @router.get(\"/\")\n\
         def list_items(): ...\n\
         \n\
         app.include_router(router)\n",
    );
    tree.write(
        "web/client.ts",
        "import axios from 'axios';\n\
         export async function a() { return axios.get('/api/items'); }\n\
         export async function b() { return axios.get('/api/items/'); }\n",
    );
    let json = tree.match_json();
    let matches = json["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 2, "{matches:#?}");
    for (client, line) in [("GET /api/items", 5), ("GET /api/items/", 6)] {
        let decision = matches
            .iter()
            .find(|m| m["client_route"] == client)
            .unwrap_or_else(|| panic!("{client}: {matches:#?}"));
        assert_eq!(decision["status"], "exact", "{client}: {decision:#?}");
        assert_eq!(decision["candidates"][0]["line"], line, "{decision:#?}");
    }
}

#[test]
fn one_candidate_reached_through_an_unknown_value_is_not_called_a_tie() {
    let tree = Tree::new("220");
    tree.write(
        "server/app.py",
        "from fastapi import FastAPI\n\
         app = FastAPI()\n\
         \n\
         @app.get(\"/api/orders\")\n\
         def list_orders(): ...\n",
    );
    tree.write(
        "web/client.ts",
        "export async function h(q: string) {\n  return fetch(`/api/orders${q}`);\n}\n",
    );
    let text = tree.match_text();
    assert!(!text.contains("equally plausible"), "{text}");
    assert!(
        text.contains(
            "AMBIGUOUS — no discriminating evidence: an unknown client value would have to equal a literal route segment, no edge produced"
        ),
        "{text}"
    );
}

#[test]
fn a_tie_counts_only_the_tied_routes() {
    let tree = Tree::new("220-tie");
    tree.write(
        "server/app.py",
        "from flask import Flask\n\
         app = Flask(__name__)\n\
         \n\
         @app.post(\"/orders/<order_id>\")\n\
         def by_id(order_id): ...\n\
         \n\
         @app.post(\"/orders/<slug>\")\n\
         def by_slug(slug): ...\n\
         \n\
         @app.post(\"/orders/<path:rest>\")\n\
         def rest(rest): ...\n",
    );
    tree.write(
        "web/client.ts",
        "import axios from 'axios';\n\
         export async function a() { return axios.post('/orders/123'); }\n",
    );
    let text = tree.match_text();
    assert!(
        text.contains("AMBIGUOUS — 2 equally plausible routes of 3 candidates, no edge produced"),
        "{text}"
    );
}
