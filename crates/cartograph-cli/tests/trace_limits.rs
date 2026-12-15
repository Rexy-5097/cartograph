//! `trace`'s bounds (#197) and its record of where it stopped looking (#206),
//! through the real binary.
//!
//! Every tree is generated into a temporary directory from the issues' own
//! reproductions: a module of functions that each query a model and call a
//! few siblings, which `trace` once walked without end, and a long chain of
//! such functions, which once overflowed the stack.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

/// A throwaway directory, removed when the test finishes.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-trace-limits-{tag}-{}-{:?}",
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The issue's `gen.py N K`: `n` functions in `app/svc.py`, each querying
/// `Order` and calling `k` others.
fn generated(tag: &str, n: usize, k: usize) -> Scratch {
    let scratch = Scratch::new(tag);
    scratch.write("app/__init__.py", "");
    scratch.write(
        "app/models.py",
        "from django.db import models\n\nclass Order(models.Model):\n    pass\n",
    );
    let mut svc = String::from("from .models import Order\n\n");
    for i in 0..n {
        let _ = writeln!(svc, "def f{i}():\n    Order.objects.all()");
        for j in 1..=k {
            let _ = writeln!(svc, "    f{}()", (i + j * j) % n);
        }
        svc.push('\n');
    }
    scratch.write("app/svc.py", &svc);
    scratch
}

fn run(args: &[&str], repo: &Path) -> (String, String, i32) {
    let output = cartograph()
        .args(args)
        .arg("--path")
        .arg(repo)
        .output()
        .expect("the binary runs");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

fn json(args: &[&str], repo: &Path) -> Value {
    let (stdout, stderr, code) = run(args, repo);
    assert_eq!(code, 0, "{args:?}: {stderr}");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{args:?}: not JSON: {e}"))
}

/// How many paths a trace document reports: the steps with nothing below.
fn paths(steps: &Value) -> usize {
    steps
        .as_array()
        .expect("steps")
        .iter()
        .map(|step| {
            if let Some(next) = step.get("next") {
                paths(next)
            } else {
                assert!(step.get("stop").is_some(), "a leaf says why: {step}");
                1
            }
        })
        .sum()
}

// ── #197: the path limit ────────────────────────────────────────────

/// The issue's dense module. Before #197 this produced nothing for over a
/// minute at the default depth.
#[test]
fn a_dense_call_graph_is_cut_at_the_default_path_limit_and_says_so() {
    let scratch = generated("dense", 60, 8);

    let document = json(&["trace", "f0", "--json"], &scratch.root);
    assert_eq!(document["schema_version"], "1.5");
    let result = &document["result"];
    assert_eq!(result["truncated"], true);
    assert_eq!(result["max_paths"], 1000);
    assert_eq!(paths(&result["steps"]), 1000);

    let (text, _, code) = run(&["trace", "f0"], &scratch.root);
    assert_eq!(code, 0);
    assert!(
        text.contains("stopped after 1000 paths at --max-paths — more paths exist"),
        "{}",
        &text[text.len().saturating_sub(800)..]
    );
}

#[test]
fn max_paths_sets_the_limit() {
    let scratch = generated("max-paths", 60, 8);

    let cut = json(
        &["trace", "f0", "--json", "--max-paths", "5"],
        &scratch.root,
    );
    assert_eq!(cut["result"]["truncated"], true);
    assert_eq!(cut["result"]["max_paths"], 5);
    assert_eq!(paths(&cut["result"]["steps"]), 5);

    // A walk the limit does not cut is exactly what it was before #197: no
    // new key, and the version it always declared. One hop from `f0` reaches
    // `Order` and seven distinct siblings (1² and 8² both name `f4` mod 60):
    // eight paths, exactly the limit, which is complete and not marked.
    let whole = json(
        &[
            "trace",
            "f0",
            "--json",
            "--max-depth",
            "1",
            "--max-paths",
            "8",
        ],
        &scratch.root,
    );
    assert_eq!(whole["schema_version"], "1.3");
    assert!(whole["result"].get("truncated").is_none());
    assert!(whole["result"].get("max_paths").is_none());
    assert_eq!(paths(&whole["result"]["steps"]), 8);

    let (text, _, _) = run(
        &["trace", "f0", "--max-depth", "1", "--max-paths", "8"],
        &scratch.root,
    );
    assert!(!text.contains("--max-paths"), "{text}");
}

#[test]
fn a_limit_of_zero_paths_is_a_usage_error() {
    let scratch = generated("zero-paths", 3, 1);
    let (_, stderr, code) = run(&["trace", "f0", "--max-paths", "0"], &scratch.root);
    assert_eq!(code, 2, "{stderr}");
}

// ── #197: the depth limit ───────────────────────────────────────────

/// The issue's chain reproduction asked for 1000 hops and overflowed the
/// stack (exit `0xC00000FD` on Windows). A depth past the limit is now a
/// usage error, exit `2`, before anything is analysed.
#[test]
fn a_depth_past_the_limit_is_a_usage_error_not_a_crash() {
    let scratch = generated("deep-refused", 3, 1);
    for depth in ["501", "1000"] {
        let (_, stderr, code) = run(&["trace", "f0", "--max-depth", depth], &scratch.root);
        assert_eq!(code, 2, "--max-depth {depth}: {stderr}");
        assert!(stderr.contains("0..=500"), "{stderr}");
    }
}

/// The deepest walk accepted, on a chain longer than it, in both renderings.
/// The test binary is unoptimised and runs on the main thread's stack, so the
/// renderers' recursion is checked where it is most expensive.
#[test]
fn a_chain_at_the_depth_limit_is_walked_and_rendered_without_overflowing() {
    let scratch = generated("deep", 600, 1);

    let (text, stderr, code) = run(&["trace", "f0", "--max-depth", "500"], &scratch.root);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        text.matches("stopped at --max-depth — the chain may continue")
            .count(),
        1
    );

    let (document, stderr, code) = run(
        &["trace", "f0", "--max-depth", "500", "--json"],
        &scratch.root,
    );
    assert_eq!(code, 0, "{stderr}");
    // Read as text: the document nests deeper than serde_json's default
    // recursion limit for parsing, which is a reader's choice, not a defect.
    assert_eq!(document.matches("\"stop\": \"max-depth\"").count(), 1);
    assert!(document.contains("\"max_depth\": 500"));
    assert!(!document.contains("\"truncated\""), "501 paths fit in 1000");
}

// ── #206: the stop `--exclude-tests` caused ─────────────────────────

/// The issue's tree: a production client calling a route kept under a
/// `testing/` folder, which `path-test/1` counts as a test path.
fn testing_tree(tag: &str) -> Scratch {
    let scratch = Scratch::new(tag);
    scratch.write(
        "testing/models.py",
        "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
    );
    scratch.write(
        "testing/server.py",
        "from flask import Flask\nfrom .models import Order\n\napp = Flask(__name__)\n\n\n@app.route('/api/orders', methods=['GET'])\ndef list_orders():\n    return Order.objects.all()\n",
    );
    scratch.write(
        "web/client.ts",
        "export async function loadOrders() {\n  return fetch('/api/orders', { method: 'GET' });\n}\n",
    );
    // A production route whose handler genuinely touches nothing: its stop
    // stays `chain-end` under the flag.
    scratch.write(
        "api/health.py",
        "from flask import Flask\n\napp = Flask(__name__)\n\n\n@app.route('/api/health', methods=['GET'])\ndef health():\n    return 'ok'\n",
    );
    scratch.write(
        "web/health.ts",
        "export async function pingHealth() {\n  return fetch('/api/health', { method: 'GET' });\n}\n",
    );
    scratch
}

#[test]
fn a_stop_caused_by_exclude_tests_is_reported_as_the_filters_in_json() {
    let scratch = testing_tree("excluded-stop");

    let document = json(
        &["trace", "loadOrders", "--exclude-tests", "--json"],
        &scratch.root,
    );
    assert_eq!(document["schema_version"], "1.5");
    let step = &document["result"]["steps"][0];
    assert_eq!(step["to"]["name"], "list_orders");
    assert_eq!(step["stop"], "excluded-tests");
    assert!(step.get("next").is_none());

    // The text already said so, and still does.
    let (text, _, code) = run(&["trace", "loadOrders", "--exclude-tests"], &scratch.root);
    assert_eq!(code, 0);
    assert!(
        text.contains("this node is in a test path, and --exclude-tests left out"),
        "{text}"
    );

    // Without the flag the same trace continues to the table.
    let full = json(&["trace", "loadOrders", "--json"], &scratch.root);
    assert_eq!(full["schema_version"], "1.3");
    assert_eq!(full["result"]["reaches_table"], true);
    assert!(!full.to_string().contains("excluded-tests"));
}

/// A walk that starts in a test path stops at once, and that stop is the
/// filter's too.
#[test]
fn a_trace_from_a_node_in_a_test_path_stops_at_once_for_the_filter() {
    let scratch = testing_tree("excluded-start");
    let document = json(
        &["trace", "list_orders", "--exclude-tests", "--json"],
        &scratch.root,
    );
    assert_eq!(document["schema_version"], "1.5");
    assert_eq!(document["result"]["stop"], "excluded-tests");
    assert!(
        document["result"]["steps"]
            .as_array()
            .expect("steps")
            .is_empty()
    );
}

/// The refusal that must stay one: a production node with nothing leaving it
/// has genuinely ended, flag or no flag, and the document stays 1.4.
#[test]
fn a_genuine_chain_end_under_exclude_tests_is_still_chain_end() {
    let scratch = testing_tree("genuine-end");
    let document = json(
        &["trace", "pingHealth", "--exclude-tests", "--json"],
        &scratch.root,
    );
    assert_eq!(document["schema_version"], "1.4");
    let step = &document["result"]["steps"][0];
    assert_eq!(step["to"]["name"], "health");
    assert_eq!(step["stop"], "chain-end");
}

// ── review follow-ups ───────────────────────────────────────────────

/// A walk cut by both limits was searched only as far as the paths shown, so
/// its closing sentence names the path limit and not "within --max-depth"
/// alone, which would claim the depth was searched in full.
#[test]
fn a_walk_cut_by_both_limits_names_the_path_limit_in_its_verdict() {
    let scratch = generated("both-limits", 60, 8);

    let (text, stderr, code) = run(&["trace", "f0"], &scratch.root);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        text.contains("stopped at --max-depth — the chain may continue"),
        "the depth limit bites too"
    );
    let verdict = &text[text.len().saturating_sub(600)..];
    assert!(
        verdict.contains("walk stopped at --max-paths, and some paths at --max-depth"),
        "{verdict}"
    );
    assert!(!verdict.contains("No path within --max-depth"), "{verdict}");
}

/// A walk cut only by the depth limit keeps the sentence it had.
#[test]
fn a_walk_cut_only_by_depth_keeps_the_depth_verdict() {
    let scratch = generated("depth-only", 60, 8);

    let (text, stderr, code) = run(&["trace", "f0", "--max-depth", "1"], &scratch.root);
    assert_eq!(code, 0, "{stderr}");
    assert!(text.contains("No path within --max-depth"), "{text}");
    assert!(!text.contains("--max-paths"), "{text}");
}

#[test]
fn a_limit_of_zero_paths_says_what_the_flag_needs() {
    let scratch = generated("zero-paths-message", 3, 1);
    for value in ["0", "many"] {
        let (_, stderr, code) = run(&["trace", "f0", "--max-paths", value], &scratch.root);
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("at least 1"), "{stderr}");
        assert!(!stderr.contains("18446744073709551615"), "{stderr}");
    }
}

/// `--exclude-tests` that left nothing out cut nothing: a node in a test path
/// with nothing leaving it has genuinely ended, and the document stays 1.4.
#[test]
fn a_test_path_chain_end_is_genuine_when_the_filter_removed_nothing() {
    let scratch = Scratch::new("excluded-nothing");
    scratch.write(
        "testing/server.py",
        "from flask import Flask\n\napp = Flask(__name__)\n\n\n@app.route('/api/ping', methods=['GET'])\ndef ping():\n    return 'ok'\n",
    );
    scratch.write(
        "web/client.ts",
        "export async function pingServer() {\n  return fetch('/api/ping', { method: 'GET' });\n}\n",
    );

    let document = json(
        &["trace", "pingServer", "--exclude-tests", "--json"],
        &scratch.root,
    );
    assert_eq!(document["summary"]["excluded_tests"]["edges"], 0);
    assert_eq!(document["schema_version"], "1.4");
    let step = &document["result"]["steps"][0];
    assert_eq!(step["to"]["name"], "ping");
    assert_eq!(step["stop"], "chain-end");

    let (text, _, code) = run(&["trace", "pingServer", "--exclude-tests"], &scratch.root);
    assert_eq!(code, 0);
    assert!(!text.contains("this node is in a test path"), "{text}");
}
