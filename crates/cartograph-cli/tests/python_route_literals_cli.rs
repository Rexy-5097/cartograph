//! The reproductions of #195, #196 and #216, through the real binary.
//!
//! Python string literals where a route path or request URL is read:
//! adjacent literals are one string, a `FastAPI` path may be passed as
//! `path=` or declared with `api_route`, and an f-string's `{{ }}` escapes
//! are single braces.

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
            "cartograph-pyliterals-{tag}-{}-{:?}",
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

    fn json(&self, command: &str) -> Value {
        let output = cartograph()
            .args([command, "--json"])
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "{command} did not emit JSON: {e}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }

    fn text(&self, command: &str) -> String {
        let output = cartograph()
            .arg(command)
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

/// The decision for the client call on `file:line`.
fn decision<'a>(value: &'a Value, file: &str, line: u64) -> &'a Value {
    value["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .find(|m| m["client_file"] == file && m["client_line"] == line)
        .unwrap_or_else(|| panic!("no decision for {file}:{line}: {value:#}"))
}

#[test]
fn adjacent_literals_are_one_route_path_and_one_request_url() {
    let tree = Tree::new("195");
    tree.write(
        "backend/main.py",
        r#"from fastapi import FastAPI
app = FastAPI()

@app.get("/api/organisations/{org_id}/"
         "members")
def list_members(org_id: int):
    return []

@app.get("/api/plain")
def plain():
    return []
"#,
    );
    tree.write(
        "backend/client.py",
        "import requests\n\ndef items():\n    return requests.get(\"/api/\" \"items/\")\n",
    );
    tree.write(
        "web/client.ts",
        "export async function members(id: number) {\n  return fetch(`/api/organisations/${id}/members`);\n}\nexport async function plain() {\n  return fetch('/api/plain');\n}\n",
    );

    let value = tree.json("match");
    assert_eq!(value["totals"]["backend_routes"], 2, "{}", value["totals"]);
    assert_eq!(value["totals"]["unsupported"], 0, "{}", value["totals"]);

    let members = decision(&value, "web/client.ts", 2);
    assert_eq!(members["status"], "strong", "{members:#}");
    let candidate = &members["candidates"][0];
    assert_eq!(
        candidate["route"],
        "GET /api/organisations/{org_id}/members"
    );
    assert_eq!(candidate["handler"], "list_members");

    let items = decision(&value, "backend/client.py", 4);
    assert_eq!(items["client_route"], "GET /api/items/", "{items:#}");
    assert_eq!(items["status"], "no-match", "{items:#}");
}

#[test]
fn a_path_keyword_and_api_route_declare_routes() {
    let tree = Tree::new("196");
    tree.write(
        "app.py",
        r#"from fastapi import APIRouter
router = APIRouter()

@router.get(path="/api/kw")
def kw(): ...

@router.api_route("/api/sync", methods=["GET", "POST"])
def sync(): ...

@router.get("/api/pos")
def pos(): ...
"#,
    );
    tree.write(
        "web/client.ts",
        "export function a() { return fetch('/api/kw'); }\nexport function b() { return fetch('/api/sync', { method: 'POST' }); }\nexport function c() { return fetch('/api/pos'); }\n",
    );

    let value = tree.json("match");
    assert_eq!(value["totals"]["backend_routes"], 3, "{}", value["totals"]);
    assert_eq!(value["totals"]["no_match"], 0, "{}", value["totals"]);

    let kw = decision(&value, "web/client.ts", 1);
    assert_eq!(kw["status"], "strong", "{kw:#}");
    assert_eq!(kw["candidates"][0]["handler"], "kw");
    assert_eq!(kw["candidates"][0]["route"], "GET /api/kw");

    let sync = decision(&value, "web/client.ts", 2);
    assert_eq!(sync["status"], "exact", "{sync:#}");
    assert_eq!(sync["candidates"][0]["handler"], "sync");
}

#[test]
fn f_string_braces_are_read_as_python_reads_them() {
    let tree = Tree::new("216");
    tree.write(
        "client.py",
        "import requests\n\ndef b(x):\n    requests.get(f\"/api/{{literal}}/{x}/\")\n\ndef e(x):\n    requests.get(f\"/api/{x:>{10}}/\")\n",
    );

    let text = tree.text("normalize");
    assert!(text.contains("raw       /api/{literal}/${x}/"), "{text}");
    assert!(text.contains("canonical GET /api/{literal}/{*}/"), "{text}");
    assert!(!text.contains("{{literal}}"), "{text}");
    assert!(text.contains("raw       /api/${x:>{10}}/"), "{text}");
}

/// A router prefix with a substitution composed as its text alone gave a
/// false edge: `/api/` + `/items` matched `fetch('/api/items')`, while the
/// route is served at `/api/v1/items`.
#[test]
fn a_router_prefix_with_a_substitution_gives_no_edge() {
    let tree = Tree::new("fprefix");
    tree.write(
        "app.py",
        r#"from fastapi import APIRouter
V = "v1"
r1 = APIRouter(prefix=f"/api/{V}")

@r1.get("/items")
def items(): ...
"#,
    );
    tree.write(
        "web/client.ts",
        "export function a() { return fetch('/api/items'); }\n",
    );

    let value = tree.json("match");
    assert_eq!(value["totals"]["edges"], 0, "{}", value["totals"]);
    assert_eq!(value["totals"]["strong"], 0, "{}", value["totals"]);
    assert_eq!(value["totals"]["exact"], 0, "{}", value["totals"]);
}

/// A byte order mark moved the first line three columns right, and column 1
/// is what tells an import that always runs: the constant this one binds was
/// not read, and the request had no match (#263).
#[test]
fn a_byte_order_mark_does_not_make_the_first_import_conditional() {
    for (tag, mark) in [("nobom", ""), ("bom", "\u{feff}")] {
        let tree = Tree::new(tag);
        tree.write(
            "api/main.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/api/users\")\ndef users(): ...\n",
        );
        tree.write("client/config.py", "ROOT = \"/api\"\n");
        let client = "from client.config import ROOT\nimport requests\n\ndef load():\n    return requests.get(f\"{ROOT}/users\")\n";
        tree.write("client/calls.py", &format!("{mark}{client}"));

        let value = tree.json("match");
        assert_eq!(value["totals"]["exact"], 1, "{tag}: {}", value["matches"]);
    }
}

/// A pattern is not read as a path, and it may take the request first (#323).
#[test]
fn a_route_that_was_not_read_is_named_where_it_may_serve_a_request() {
    let tree = Tree::new("unread");
    tree.write(
        "shop/urls.py",
        "from django.urls import path, re_path\nfrom . import views\nurlpatterns = [\n    \
         re_path(r'^api/orders/(?:stats|summary)/$', views.order_stats),\n    \
         path('api/orders/<str:number>/', views.order_detail),\n]\n",
    );
    tree.write(
        "web/client.ts",
        "export const stats = () => fetch('/api/orders/stats/');\n\
         export const one = () => fetch('/api/orders/7/');\n",
    );
    let report = tree.json("match");
    let refused = decision(&report, "web/client.ts", 1);
    assert_eq!(refused["unsupported_reason"], "UnreadRouteMayServe");
    assert_eq!(
        refused["unread_route"],
        serde_json::json!({
            "file": "shop/urls.py",
            "line": 4,
            "path": "^api/orders/(?:stats|summary)/$",
            "handler": "views.order_stats",
        })
    );
    assert_eq!(refused["candidates"][0]["line"], 5);
    let linked = decision(&report, "web/client.ts", 2);
    assert_eq!(linked["status"], "strong");
    assert!(linked.get("unread_route").is_none());

    let text = tree.text("match");
    for expected in [
        "UNSUPPORTED — UnreadRouteMayServe",
        "route shop/urls.py:5  UNKNOWN /api/orders/{number}/  → views.order_detail  (fits, unless the other takes it first)",
        "other shop/urls.py:4  ^api/orders/(?:stats|summary)/$  → views.order_stats  (Cartograph did not read its path)",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }
}
