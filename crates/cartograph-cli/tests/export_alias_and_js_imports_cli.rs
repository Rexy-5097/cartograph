//! The reproductions of #193 and #221, through the real binary.
//!
//! `export { BASE as API_BASE }` exports `API_BASE`, and an import of
//! `./config.js` under `node16`/`nodenext` resolution names `config.ts`. Both
//! used to leave the imported constant unknown and the request refused.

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
            "cartograph-aliasjs-{tag}-{}-{:?}",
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

    fn run(&self, args: &[&str]) -> (String, String, Option<i32>) {
        let output = cartograph()
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("the binary runs");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code(),
        )
    }

    fn match_json(&self) -> Value {
        let (stdout, stderr, _) = self.run(&["match", "--json", "."]);
        serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("match did not emit JSON: {e}\n{stderr}"))
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `(client file, client route, status, first candidate's route)` for every
/// decision, sorted.
fn decisions(value: &Value) -> Vec<(String, String, String, Option<String>)> {
    let mut out: Vec<(String, String, String, Option<String>)> = value["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|m| {
            (
                m["client_file"].as_str().unwrap_or_default().to_owned(),
                m["client_route"].as_str().unwrap_or_default().to_owned(),
                m["status"].as_str().unwrap_or_default().to_owned(),
                m["candidates"][0]["route"].as_str().map(str::to_owned),
            )
        })
        .collect();
    out.sort();
    out
}

const BACKEND_193: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/api/items\")\ndef items(): ...\n\n@app.get(\"/api/users\")\ndef users(): ...\n\n@app.get(\"/api/plain\")\ndef plain(): ...\n";

fn tree_193() -> Tree {
    let tree = Tree::new("193");
    tree.write("main.py", BACKEND_193);
    tree.write(
        "web/config.ts",
        "const BASE = '/api';\nexport const USERS_BASE = '/api';\nexport { BASE as API_BASE };\n",
    );
    tree.write(
        "web/c.ts",
        "import { API_BASE, USERS_BASE } from './config';\nexport function items() { return fetch(`${API_BASE}/items`); }\nexport function users() { return fetch(`${USERS_BASE}/users`); }\n",
    );
    tree.write(
        "web/api.ts",
        "function loadItems() { return fetch('/api/items'); }\nfunction loadUsers() { return fetch('/api/users'); }\nexport function loadPlain() { return fetch('/api/plain'); }\nexport { loadItems as fetchItems, loadUsers as default };\n",
    );
    tree.write(
        "web/page.ts",
        "import { fetchItems, loadPlain } from './api';\nexport function ItemsPage() { return fetchItems(); }\nexport function PlainPage() { return loadPlain(); }\n",
    );
    tree
}

#[test]
fn issue_193_an_aliased_constant_resolves_the_url_it_builds() {
    let tree = tree_193();
    let value = tree.match_json();
    let found = decisions(&value);
    let from_constant: Vec<_> = found.iter().filter(|d| d.0 == "web/c.ts").collect();
    assert_eq!(
        from_constant,
        vec![
            &(
                "web/c.ts".to_owned(),
                "UNKNOWN /api/items".to_owned(),
                "strong".to_owned(),
                Some("GET /api/items".to_owned())
            ),
            &(
                "web/c.ts".to_owned(),
                "UNKNOWN /api/users".to_owned(),
                "strong".to_owned(),
                Some("GET /api/users".to_owned())
            ),
        ],
        "`${{API_BASE}}/items` resolves as `${{USERS_BASE}}/users` does: {found:#?}"
    );
    assert!(
        !found.iter().any(|d| d.2 == "unsupported"),
        "nothing is refused once `API_BASE` is known: {found:#?}"
    );
}

#[test]
fn issue_193_the_parse_facts_export_the_alias_not_the_local_name() {
    let tree = tree_193();
    let (stdout, stderr, _) = tree.run(&["parse", "--json", "web/config.ts"]);
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}\n{stderr}"));
    let text = value.to_string();
    assert!(text.contains(r#""name":"API_BASE""#), "{text}");
    let symbols = value
        .pointer("/result/files/0/symbols")
        .or_else(|| value.pointer("/files/0/symbols"))
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("symbols: {value:#}"));
    let export_of = |name: &str| -> Vec<String> {
        symbols
            .iter()
            .filter(|s| s["name"] == name)
            .map(|s| s["export"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert_eq!(export_of("BASE"), ["not-exported"]);
    assert_eq!(export_of("API_BASE"), ["exported"]);

    let (stdout, stderr, _) = tree.run(&["parse", "--json", "web/api.ts"]);
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}\n{stderr}"));
    let symbols = value
        .pointer("/result/files/0/symbols")
        .or_else(|| value.pointer("/files/0/symbols"))
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("symbols: {value:#}"));
    let export_of = |name: &str| -> Vec<String> {
        symbols
            .iter()
            .filter(|s| s["name"] == name)
            .map(|s| s["export"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert_eq!(export_of("loadItems"), ["not-exported"]);
    assert_eq!(export_of("fetchItems"), ["exported"]);
    assert_eq!(export_of("loadUsers"), ["default-exported"]);
}

#[test]
fn issue_193_a_call_through_an_aliased_export_is_traced_to_its_request() {
    let tree = tree_193();
    let (stdout, stderr, code) = tree.run(&["trace", "ItemsPage", "--path", "."]);
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("loadItems"), "{stdout}");
    assert!(stdout.contains("/api/items"), "{stdout}");
}

const BACKEND_221: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/api/orders\")\ndef list_orders(): ...\n";

fn tree_221(tag: &str, specifier: &str) -> Tree {
    let tree = Tree::new(tag);
    tree.write("server/app.py", BACKEND_221);
    tree.write("web/config.ts", "export const API = '/api';\n");
    tree.write(
        "web/client.ts",
        &format!(
            "import {{ API }} from '{specifier}';\nexport async function c() {{\n  return fetch(`${{API}}/orders`, {{ method: 'GET' }});\n}}\n"
        ),
    );
    tree
}

#[test]
fn issue_221_a_js_specifier_reaches_the_typescript_source() {
    let tree = tree_221("221-js", "./config.js");
    let value = tree.match_json();
    assert_eq!(
        decisions(&value),
        vec![(
            "web/client.ts".to_owned(),
            "GET /api/orders".to_owned(),
            "exact".to_owned(),
            Some("GET /api/orders".to_owned())
        )]
    );
}

#[test]
fn issue_221_a_js_specifier_is_refused_when_the_javascript_file_exists_too() {
    // `config.js` beside `config.ts`: which of them the import runs is not
    // something the source settles here, so the constant stays unknown.
    let tree = tree_221("221-both", "./config.js");
    tree.write("web/config.js", "export const API = '/v2';\n");
    let value = tree.match_json();
    let found = decisions(&value);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].2, "unsupported", "{found:#?}");
    assert_eq!(found[0].1, "GET /{*}/orders", "{found:#?}");
}

#[test]
fn issue_221_a_js_specifier_with_two_typescript_sources_is_refused() {
    let tree = tree_221("221-tsx", "./config.js");
    tree.write("web/config.tsx", "export const API = '/v2';\n");
    let value = tree.match_json();
    let found = decisions(&value);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].2, "unsupported", "{found:#?}");
    assert_eq!(found[0].1, "GET /{*}/orders", "{found:#?}");
}

#[test]
fn issue_221_the_full_reproduction_resolves_both_requests() {
    // The issue's tree: the TypeScript client imports `./config.js`, and the
    // Python client imports `API` from its sibling `config.py`.
    let tree = tree_221("221-full", "./config.js");
    tree.write("pyclient/__init__.py", "");
    tree.write("pyclient/config.py", "API = \"/api\"\n");
    tree.write(
        "pyclient/calls.py",
        "import requests\nfrom .config import API\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
    );
    let value = tree.match_json();
    assert_eq!(
        decisions(&value),
        vec![
            (
                "pyclient/calls.py".to_owned(),
                "GET /api/orders".to_owned(),
                "exact".to_owned(),
                Some("GET /api/orders".to_owned())
            ),
            (
                "web/client.ts".to_owned(),
                "GET /api/orders".to_owned(),
                "exact".to_owned(),
                Some("GET /api/orders".to_owned())
            ),
        ]
    );
}

#[test]
fn issue_221_a_python_constant_the_module_rebinds_stays_unresolved() {
    let tree = Tree::new("221-py-rebound");
    tree.write("server/app.py", BACKEND_221);
    tree.write("pyclient/__init__.py", "");
    tree.write(
        "pyclient/config.py",
        "API = \"/api\"\nfor API in [\"/v2\"]:\n    pass\n",
    );
    tree.write(
        "pyclient/calls.py",
        "import requests\nfrom .config import API\n\ndef a():\n    return requests.get(f\"{API}/orders\")\n",
    );
    let value = tree.match_json();
    let found = decisions(&value);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].2, "unsupported", "{found:#?}");
}
