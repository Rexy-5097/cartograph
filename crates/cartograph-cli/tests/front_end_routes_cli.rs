//! Requests that a Next.js application answers itself, through the real binary
//! (#325): one with a route file at the path is not linked to the Python route
//! with the same path, and every other request keeps its link.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const SERVICE: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n\n\
    @app.get('/api/orders')\ndef list_orders(): return []\n\n\n\
    @app.post('/api/orders')\ndef create_order(): return {}\n\n\n\
    @app.get('/api/reports/stats')\ndef stats(): return {}\n\n\n\
    @app.get('/api/orders/{order_id}')\ndef get_order(order_id: str): return {}\n\n\n\
    @app.get('/api/orders/{order_id}/items')\ndef items(order_id: str): return []\n\n\n\
    @app.get('/api/health')\ndef health(): return {}\n\n\n\
    @app.get('/api/files/{path:path}')\ndef read_file(path: str): return ''\n";

/// The same without `create_order`, so that a request that states no method has
/// one route to go to.
fn service(posts: bool) -> String {
    let post = "@app.post('/api/orders')\ndef create_order(): return {}\n\n\n";
    if posts {
        SERVICE.to_owned()
    } else {
        SERVICE.replace(post, "")
    }
}

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "cartograph-front-end-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self { root };
        let posts = files.iter().any(|(_, text)| text.contains("\"POST\""));
        tree.write("service/main.py", &service(posts));
        for (path, contents) in files {
            tree.write(path, contents);
        }
        tree
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn report(&self) -> Value {
        let output = cartograph(&["match", "--json"], &[&self.root]);
        serde_json::from_str(&output).expect("match emits JSON")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn cartograph(arguments: &[&str], roots: &[&Path]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .args(arguments)
        .args(roots)
        .output()
        .expect("the binary runs");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// What became of the request in the file that has `load`.
fn decision(files: &[(&str, &str)]) -> String {
    let (page, _) = files
        .iter()
        .find(|(_, text)| text.contains("const load"))
        .expect("a case has a request");
    let report = Tree::new(files).report();
    let matches = report["matches"].as_array().expect("matches");
    let mut asked = matches.iter().filter(|m| m["client_file"] == *page);
    let decided = asked.next().expect("the request is listed");
    assert!(asked.next().is_none(), "one request in {page}");
    let candidates = decided["candidates"].as_array().expect("candidates");
    assert!(!candidates.is_empty(), "the route is kept: {decided}");
    let edges = &report["totals"]["edges"];
    match decided["status"].as_str().unwrap_or_default() {
        "exact" | "strong" => {
            assert_eq!(*edges, 1);
            "linked".to_owned()
        }
        "unsupported" if decided["unsupported_reason"] == "ServedByFrontEnd" => {
            assert_eq!(*edges, 0);
            "refused".to_owned()
        }
        _ => decided.to_string(),
    }
}

#[test]
fn a_request_reaches_python_unless_a_route_file_serves_it() {
    let mut wrong = Vec::new();
    let mut read = 0;
    for case in include_str!("front_end_routes/cases.txt")
        .split("### ")
        .skip(1)
    {
        let (title, files) = case.split_once('\n').expect("a case has files");
        let (name, expected) = title.rsplit_once(": ").expect("a case is titled");
        let files: Vec<_> = files
            .split("--- ")
            .filter(|file| !file.trim().is_empty())
            .map(|file| file.split_once('\n').expect("a file has text"))
            .collect();
        let found = decision(&files);
        if found != expected.trim() {
            wrong.push(format!("{name}: expected {expected}, found {found}"));
        }
        read += 1;
    }
    assert!(read > 40, "only {read} cases were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const NEXT: (&str, &str) = (
    "web/package.json",
    "{ \"dependencies\": { \"next\": \"15\" } }",
);
const PAGE: (&str, &str) = (
    "web/app/page.tsx",
    "export function Page() {\n  return fetch(\"/api/orders\");\n}\n",
);
const ROUTE: (&str, &str) = (
    "web/app/api/orders/route.ts",
    "export async function GET() { return Response.json([]); }\n",
);

const TEST: &str = "from fastapi.testclient import TestClient\nfrom main import app\n\n\
    client = TestClient(app)\n\n\ndef test_list():\n    client.get('/api/orders')\n";

/// What was refused for another reason still is, for that reason.
#[test]
fn a_request_that_was_not_linked_keeps_its_own_reason() {
    for (request, reason) in [
        (
            "fetch(\"http://localhost:8000/api/orders\")",
            "ClientTargetsAbsoluteHost",
        ),
        (
            "fetch(`${process.env.API}/api/orders`)",
            "ClientPrefixUnresolved",
        ),
        ("analytics.track({ url: \"/api/orders\" })", "SenderUnknown"),
    ] {
        let page = format!("export const load = () => {request};\n");
        let report = Tree::new(&[NEXT, ROUTE, ("web/app/page.tsx", &page)]).report();
        assert_eq!(report["matches"][0]["unsupported_reason"], reason);
    }
}

/// Calls of a Python test client go to the application they are given.
#[test]
fn a_python_client_in_a_next_application_is_linked() {
    let report = Tree::new(&[
        ("package.json", NEXT.1),
        ("app/api/orders/route.ts", ROUTE.1),
        ("service/test_main.py", TEST),
    ])
    .report();
    assert_eq!(report["matches"][0]["status"], "exact");
}

#[test]
fn the_text_names_the_file_and_the_route() {
    let tree = Tree::new(&[NEXT, ROUTE, PAGE]);
    let text = cartograph(&["match"], &[&tree.root]);
    assert!(
        text.contains(
            "web/app/page.tsx:2  UNKNOWN /api/orders\n    ↓ UNSUPPORTED — ServedByFrontEnd\n      \
             path `/api/orders` is served by the front end itself, in web/app/api/orders/route.ts\n      \
             route service/main.py:5  GET /api/orders  → list_orders  (same path, reached only if \
             that file passes the request on)\n"
        ),
        "{text}"
    );
}

/// The path is the one that is served, and not what is written after a base.
#[test]
fn the_text_gives_the_path_with_the_base() {
    let page = "import axios from \"axios\";\nconst api = axios.create({ baseURL: \"/api\" });\n\
        export const load = () => api.get(\"/orders\");\n";
    let tree = Tree::new(&[NEXT, ROUTE, ("web/lib/api.ts", page)]);
    let text = cartograph(&["match"], &[&tree.root]);
    let served = "path `/api/orders` is served by the front end itself";
    assert!(text.contains(served), "{text}");
}

/// The route file may pass the request on, so whoever changes the handler is
/// told of it.
#[test]
fn blast_lists_the_request_as_refused() {
    let tree = Tree::new(&[NEXT, ROUTE, PAGE, ("service/test_main.py", TEST)]);
    let root = tree.root.to_string_lossy();
    let report = cartograph(&["blast", "list_orders", "--json", "--path", &root], &[]);
    let report: Value = serde_json::from_str(&report).expect("blast emits JSON");
    let refused = &report["result"]["refused"];
    assert_eq!(refused.as_array().map(Vec::len), Some(1), "{report:#}");
    assert_eq!(refused[0]["reason"], "ServedByFrontEnd");
}

/// A link that a new route file takes away is one the later tree no longer
/// proves, not one that was removed.
#[test]
fn diff_says_why_the_link_is_gone() {
    let before = Tree::new(&[NEXT, PAGE]);
    let after = Tree::new(&[NEXT, PAGE, ROUTE]);
    let report = cartograph(&["diff", "--json"], &[&before.root, &after.root]);
    let report: Value = serde_json::from_str(&report).expect("diff emits JSON");
    let removed = &report["result"]["removed"];
    assert_eq!(removed.as_array().map(Vec::len), Some(1), "{report:#}");
    assert_eq!(removed[0]["unproved"]["reason"], "refused-request");
}
