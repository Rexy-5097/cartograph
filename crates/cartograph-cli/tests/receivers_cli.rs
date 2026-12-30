//! Calls of `get`, `post` or `delete` that are made on something known to send
//! no request, through the real binary (#324).
//!
//! `cache.get("/api/orders")` on a `Map` was linked to the route with full
//! confidence. What is not known to send nothing stays a request. Nor is a row
//! that a database session reads one (#343).

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

const ROUTES: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n\n\
    @app.get('/api/orders')\ndef list_orders(): return []\n\n\n\
    @app.post('/api/orders')\ndef create_order(): return {}\n\n\n\
    @app.put('/api/orders')\ndef replace_orders(): return {}\n\n\n\
    @app.delete('/api/orders')\ndef drop_orders(): return {}\n";

/// The same with only the first of them, so that a request that states no method
/// has one route to go to.
const LIST: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n\n\
    @app.get('/api/orders')\ndef list_orders(): return []\n";

impl Tree {
    fn new(routes: &str, files: &[(&str, &str)]) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "cartograph-receivers-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self { root };
        for (path, contents) in [("server/main.py", routes)].iter().chain(files) {
            let path = tree.root.join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
            std::fs::write(path, contents).expect("write");
        }
        tree
    }

    fn run(&self, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(arguments)
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn report(&self, options: &[&str]) -> Value {
        let arguments = [&["match", "--json"], options].concat();
        serde_json::from_str(&self.run(&arguments)).expect("match emits JSON")
    }

    /// Every request listed, as its route and what became of it. The totals
    /// count those, and no call that is not listed.
    fn requests(&self) -> String {
        let report = self.report(&[]);
        let matches = report["matches"].as_array().expect("matches");
        assert_eq!(report["totals"]["client_calls"], matches.len());
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let listed: Vec<_> = matches
            .iter()
            .map(|m| {
                let status = match text(&m["status"]).as_str() {
                    "unsupported" => text(&m["unsupported_reason"]),
                    other => other.to_owned(),
                };
                format!("{} {status}", text(&m["client_route"]))
            })
            .collect();
        if listed.is_empty() {
            "none".to_owned()
        } else {
            listed.join("; ")
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn only_what_may_send_one_is_a_request() {
    let mut wrong = Vec::new();
    let mut read = 0;
    for case in include_str!("receivers/cases.txt").split("### ").skip(1) {
        let (title, files) = case.split_once('\n').expect("a case has files");
        let (name, expected) = title.rsplit_once(": ").expect("a case is titled");
        let files: Vec<_> = files
            .split("--- ")
            .filter(|file| !file.trim().is_empty())
            .map(|file| file.split_once('\n').expect("a file has text"))
            .collect();
        let routes = if expected.contains("strong") {
            LIST
        } else {
            ROUTES
        };
        let found = Tree::new(routes, &files).requests();
        if found != expected.trim() {
            wrong.push(format!("{name}: expected {expected}, found {found}"));
        }
        read += 1;
    }
    assert!(read > 30, "only {read} cases were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const PAGE: &str = "import { cached } from './cache';\nexport const page = () => cached();\n";

/// The function around such a call is no client function either: what calls it
/// was linked to it as if it sent the request.
#[test]
fn what_calls_a_function_that_reads_a_map_is_not_linked_to_it() {
    let call = "export const cached = () => cache.get('/api/orders');\n";
    let map = format!("const cache = new Map<string, unknown>();\n{call}");
    let client = format!("import axios from 'axios';\nconst cache = axios.create();\n{call}");
    for (cache, edges) in [(map, 0), (client, 1)] {
        let tree = Tree::new(LIST, &[("web/cache.ts", &cache), ("web/page.ts", PAGE)]);
        let totals = &tree.report(&[])["totals"];
        assert_eq!(totals["client_call_edges"], edges, "{cache}");
    }
}

/// A call that is not listed was not counted, so leaving out the tests does not
/// take it off the total a second time.
#[test]
fn a_map_in_a_test_file_is_not_taken_off_the_total() {
    let map = "const cache = new Map();\ncache.get('/api/orders');\n";
    let tree = Tree::new(
        LIST,
        &[
            ("web/a.ts", "export const f = () => fetch('/api/orders');\n"),
            ("web/a.test.ts", map),
        ],
    );
    for options in [&[][..], &["--exclude-tests"]] {
        assert_eq!(tree.report(options)["totals"]["client_calls"], 1);
    }
}

/// A row that a `SQLAlchemy` session reads was also listed as a refused request
/// (#343). What the handler uses is found as before.
#[test]
fn a_row_that_a_session_reads_is_no_request() {
    let shop = "from fastapi import FastAPI\nfrom sqlalchemy.orm import DeclarativeBase\n\n\n\
        class Base(DeclarativeBase): pass\n\n\n\
        class Order(Base):\n    __tablename__ = 'orders'\n\n\n\
        app = FastAPI()\n\n\n\
        @app.get('/api/orders/{id}')\ndef read_order(id: int, session):\n    \
        return session.get(Order, id)\n";
    let tree = Tree::new(shop, &[]);
    assert_eq!(tree.requests(), "none");
    let trace = tree.run(&["trace", "read_order", "--path"]);
    assert!(trace.contains("orders"), "{trace}");
    let session = "import requests\n\nsession = requests.Session()\nsession.get('/api/orders')\n";
    let tree = Tree::new(LIST, &[("jobs/a.py", session)]);
    assert_eq!(tree.requests(), "GET /api/orders exact");
}
