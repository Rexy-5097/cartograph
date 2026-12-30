//! Requests through the project's own client, through the real binary (#316).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

const CASES: &str = include_str!("wrappers/cases.txt");
const SERVER: &str = "from fastapi import FastAPI\napp = FastAPI()\n\n\
                      @app.get('/orders')\ndef page(): return ''\n\n\
                      @app.api_route('/api/orders', methods=['GET', 'POST'])\n\
                      def orders(): return []\n";

/// A throwaway tree, removed when the test finishes.
struct Tree(PathBuf);

impl Tree {
    fn new(name: usize, files: &[(String, String)]) -> Self {
        let root =
            std::env::temp_dir().join(format!("cartograph-wrappers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create");
        std::fs::write(root.join("main.py"), SERVER).expect("write");
        for (path, text) in files {
            std::fs::write(root.join(path), text).expect("write");
        }
        Self(root)
    }

    fn run(&self, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(arguments)
            .arg(&self.0)
            .output()
            .expect("the binary runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The projects of `cases.txt`: a name, and each file with its text.
fn cases() -> Vec<(String, Vec<(String, String)>)> {
    let mut cases: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in CASES.lines() {
        if let Some(name) = line.strip_prefix("### ") {
            cases.push((name.to_owned(), Vec::new()));
        } else if let (Some(path), Some((_, files))) = (line.strip_prefix("--- "), cases.last_mut())
        {
            files.push((path.to_owned(), String::new()));
        } else if let Some((_, text)) = cases.last_mut().and_then(|(_, files)| files.last_mut()) {
            text.push_str(line);
            text.push('\n');
        }
    }
    cases
}

/// Every marked request reaches the handler it says, or none.
#[test]
fn a_request_goes_where_the_projects_own_client_sends_it() {
    let cases = cases();
    assert!(cases.len() > 10, "the cases were read");
    let mut wrong = String::new();
    for (index, (name, files)) in cases.iter().enumerate() {
        let tree = Tree::new(index, files);
        let report: Value =
            serde_json::from_str(&tree.run(&["match", "--json"])).expect("match emits JSON");
        let matches = report["matches"].as_array().expect("matches");
        for (file, text) in files {
            for (number, line) in (1..).zip(text.lines()) {
                let Some((_, expected)) = line.split_once("//= ") else {
                    continue;
                };
                let found = matches
                    .iter()
                    .find(|m| m["client_file"] == *file && m["client_line"] == number);
                let found = found.map_or_else(
                    || "no request".to_owned(),
                    |m| match m["status"].as_str() {
                        Some("exact" | "strong") => m["candidates"][0]["handler"]
                            .as_str()
                            .unwrap_or("no handler")
                            .to_owned(),
                        _ if m["unsupported_reason"] == "ClientPrefixUnresolved" => "-".to_owned(),
                        _ => m["status"].to_string(),
                    },
                );
                if found != expected.trim() {
                    let _ = writeln!(wrong, "{name}: {line}\n    found {found}");
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// The refusal says that the function is the reason, and keeps the path.
#[test]
fn the_reason_names_the_function_that_changes_the_path() {
    let files = [(
        "a.ts".to_owned(),
        "const api = { get: (path: string) => fetch('/api' + path) };\n\
         export const load = () => api.get('/orders');\n"
            .to_owned(),
    )];
    let text = Tree::new(1000, &files).run(&["match"]);
    assert!(
        text.contains(
            "a.ts:2  GET /{*}/orders\n    ↓ UNSUPPORTED — ClientPrefixUnresolved\n      \
             url `/orders` goes through a function that puts something before it"
        ),
        "{text}"
    );
}
