//! `--exclude-tests` on `match`, `blast`, `trace` and `diff` (#164), through
//! the real binary.
//!
//! One tree, written to a temporary directory, with every case the filter has
//! to decide:
//!
//! - `web/client.test.ts` calls the production route: an HTTP edge whose
//!   source is a test path, left out;
//! - `api/tests/test_orders.py` reads the model: an ORM edge from a test path,
//!   left out;
//! - `web/orders.spec.ts` calls the production client wrapper: a client-call
//!   edge from a test path, left out;
//! - `api/tests/server.py` *declares* a route that production code calls: the
//!   HTTP edge into it is kept, because only the source decides, and its own
//!   ORM access is left out;
//! - `api/tests.py` is Django's test module name, which `path-test/1` does not
//!   recognise: the rule is a naming convention, so its edge is kept.
//!
//! Every expected number here is counted by hand from that tree, never
//! re-derived from the code under test.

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
            "cartograph-exclude-tests-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    fn write(&self, relative: &str, contents: &[u8]) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Writes the tree the module documentation describes under `dir`.
fn write_tree(scratch: &Scratch, dir: &str) {
    let files: [(&str, &str); 9] = [
        (
            "api/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
        ),
        (
            "api/routes.py",
            "from flask import Flask\nfrom .models import Order\n\napp = Flask(__name__)\n\n\n@app.route('/api/orders')\ndef list_orders():\n    return Order.objects.all()\n",
        ),
        (
            "api/tests/test_orders.py",
            "from api.models import Order\n\n\ndef test_count():\n    return Order.objects.count()\n",
        ),
        (
            "api/tests/server.py",
            "from flask import Flask\nfrom api.models import Order\n\napp = Flask(__name__)\n\n\n@app.route('/api/ping')\ndef ping():\n    return Order.objects.count()\n",
        ),
        (
            "api/tests.py",
            "from api.models import Order\n\n\ndef check_orders():\n    return Order.objects.filter()\n",
        ),
        (
            "web/client.ts",
            "export async function loadOrders() {\n  return fetch('/api/orders');\n}\n",
        ),
        (
            "web/client.test.ts",
            "export async function checkOrders() {\n  return fetch('/api/orders');\n}\n",
        ),
        (
            "web/orders.spec.ts",
            "import { loadOrders } from './client';\n\nexport function specLoadsOrders() {\n  return loadOrders();\n}\n",
        ),
        (
            "web/ping.ts",
            "export async function pingServer() {\n  return fetch('/api/ping');\n}\n",
        ),
    ];
    for (file, contents) in files {
        scratch.write(&format!("{dir}/{file}"), contents.as_bytes());
    }
}

fn tree(tag: &str) -> Scratch {
    let scratch = Scratch::new(tag);
    write_tree(&scratch, "repo");
    scratch
}

fn run_in(args: &[&str], repo: &Path) -> (String, String, i32) {
    let mut command = cartograph();
    for arg in args {
        if *arg == "<repo>" {
            command.arg(repo);
        } else {
            command.arg(arg);
        }
    }
    let output = command.output().expect("the binary runs");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

fn json_in(args: &[&str], repo: &Path) -> Value {
    let (stdout, stderr, code) = run_in(args, repo);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{args:?} (exit {code}) did not emit JSON: {e}\n{stderr}"))
}

/// Files of the source nodes of every edge in a graph section.
fn source_files(nodes: &Value, edges: &Value) -> Vec<String> {
    let nodes = nodes.as_array().expect("nodes");
    edges
        .as_array()
        .expect("edges")
        .iter()
        .map(|edge| {
            nodes
                .iter()
                .find(|n| n["id"] == edge["source"])
                .and_then(|n| n["file"].as_str())
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn is_conventional_test(file: &str) -> bool {
    file.starts_with("api/tests/") || file.ends_with(".test.ts") || file.ends_with(".spec.ts")
}

// ── match ───────────────────────────────────────────────────────────────

#[test]
fn match_without_the_flag_counts_test_code_and_says_nothing_about_it() {
    let scratch = tree("match-default");
    let repo = scratch.path("repo");
    let document = json_in(&["match", "<repo>", "--json"], &repo);

    assert_eq!(document["schema_version"], "1.3");
    let totals = &document["totals"];
    assert!(
        totals.get("excluded_tests").is_none(),
        "the frozen payload grew a key without the flag: {totals}"
    );
    assert_eq!(totals["client_calls"], 3);
    assert_eq!(totals["edges"], 3);
    assert_eq!(totals["orm_edges"], 5);
    assert_eq!(totals["client_call_edges"], 1);
    assert_eq!(totals["test_path_http_edges"], 1);
    assert_eq!(document["graph"]["edge_count"], 9);

    let (text, _, code) = run_in(&["match", "<repo>"], &repo);
    assert_eq!(code, 0);
    assert!(!text.contains("Tests excluded"), "{text}");
}

#[test]
fn match_with_the_flag_leaves_out_test_sources_and_counts_them() {
    let scratch = tree("match-flag");
    let repo = scratch.path("repo");
    let document = json_in(&["match", "<repo>", "--json", "--exclude-tests"], &repo);

    assert_eq!(document["schema_version"], "1.4");
    let totals = &document["totals"];
    // Every count describes what is shown.
    assert_eq!(totals["client_calls"], 2);
    assert_eq!(totals["strong"], 2);
    assert_eq!(totals["edges"], 2);
    assert_eq!(totals["orm_edges"], 3);
    assert_eq!(totals["client_call_edges"], 0);
    assert_eq!(totals["test_path_http_edges"], 0);
    // Declarations are counted as read: a route declared in a test path is
    // still a route.
    assert_eq!(totals["backend_routes"], 2);
    assert_eq!(totals["orm_models"], 1);
    assert_eq!(totals["files"], 9);

    let excluded = &totals["excluded_tests"];
    assert_eq!(excluded["rule"], "path-test/1");
    assert_eq!(excluded["edges"], 4);
    assert_eq!(excluded["http_call_edges"], 1);
    assert_eq!(excluded["orm_edges"], 2);
    assert_eq!(excluded["client_call_edges"], 1);
    assert_eq!(excluded["nodes"], 3);
    assert_eq!(excluded["client_calls"], 1);

    let graph = &document["graph"];
    assert_eq!(graph["edge_count"], 5);
    assert_eq!(graph["edge_count"].as_u64(), Some(9 - 4));
    for file in source_files(&graph["nodes"], &graph["edges"]) {
        assert!(!is_conventional_test(&file), "an edge from {file} survived");
    }

    for decision in document["matches"].as_array().expect("matches") {
        let file = decision["client_file"].as_str().expect("file");
        assert!(
            !is_conventional_test(file),
            "the decision at {file} survived"
        );
    }
    let accessed: Vec<&str> = document["orm"][0]["accessed_by"]
        .as_array()
        .expect("accessed_by")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        accessed.iter().all(|a| !a.contains("api/tests/")),
        "{accessed:?}"
    );

    let (text, _, code) = run_in(&["match", "<repo>", "--exclude-tests"], &repo);
    assert_eq!(code, 0);
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("Tests excluded"))
        .collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("1 client call(s)"), "{}", lines[0]);
    assert!(
        lines[0].contains("left out 4 relationships"),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains("path-test/1"), "{}", lines[0]);
    assert!(lines[0].contains("naming convention"), "{}", lines[0]);
    assert!(!text.contains("web/client.test.ts"), "{text}");
}

/// The rule is a naming convention, and its misses are kept on purpose:
/// Django's `tests.py` is not a test path to `path-test/1`, so what it asserts
/// is still counted.
#[test]
fn a_test_named_outside_the_convention_is_still_counted() {
    let scratch = tree("convention");
    let repo = scratch.path("repo");
    let document = json_in(&["match", "<repo>", "--json", "--exclude-tests"], &repo);
    let graph = &document["graph"];
    let files = source_files(&graph["nodes"], &graph["edges"]);
    assert!(files.iter().any(|f| f == "api/tests.py"), "{files:?}");
}

/// Only the source decides: a production call into a route declared in a test
/// path is kept, and the edges leaving that route are not.
#[test]
fn a_route_declared_in_a_test_path_keeps_its_production_callers() {
    let scratch = tree("route-in-test");
    let repo = scratch.path("repo");
    let document = json_in(&["match", "<repo>", "--json", "--exclude-tests"], &repo);
    let ping = document["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .find(|m| m["client_file"] == "web/ping.ts")
        .expect("the production call is still decided");
    assert_eq!(ping["status"], "strong");
    assert_eq!(ping["candidates"][0]["file"], "api/tests/server.py");

    let graph = &document["graph"];
    let nodes = graph["nodes"].as_array().expect("nodes");
    let ping_node = nodes
        .iter()
        .find(|n| n["name"] == "ping")
        .expect("the route's handler stays: a production edge reaches it");
    assert!(
        graph["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .all(|e| e["source"] != ping_node["id"]),
        "an edge leaving the test path survived"
    );
}

/// With nothing in a test path the filter changes nothing but the version and
/// the zero counts it reports.
#[test]
fn a_tree_without_test_paths_gives_the_same_graph_either_way() {
    let scratch = Scratch::new("no-tests");
    scratch.write(
        "repo/api/routes.py",
        b"from flask import Flask\n\napp = Flask(__name__)\n\n\n@app.route('/api/a')\ndef a():\n    return 1\n",
    );
    scratch.write(
        "repo/web/client.ts",
        b"export async function load() {\n  return fetch('/api/a');\n}\n",
    );
    let repo = scratch.path("repo");
    let plain = json_in(&["match", "<repo>", "--json"], &repo);
    let filtered = json_in(&["match", "<repo>", "--json", "--exclude-tests"], &repo);
    assert_eq!(plain["graph"], filtered["graph"]);
    assert_eq!(plain["matches"], filtered["matches"]);
    assert_eq!(filtered["totals"]["excluded_tests"]["edges"], 0);
    assert_eq!(filtered["totals"]["excluded_tests"]["nodes"], 0);
}

// ── blast ───────────────────────────────────────────────────────────────

fn dependents(document: &Value) -> Vec<String> {
    let mut names: Vec<String> = document["result"]["reached"]
        .as_array()
        .expect("reached")
        .iter()
        .map(|r| {
            format!(
                "{}@{}",
                r["node"]["name"].as_str().unwrap_or_default(),
                r["node"]["file"].as_str().unwrap_or_default()
            )
        })
        .collect();
    names.sort();
    names
}

#[test]
fn blast_without_the_flag_lists_test_dependents() {
    let scratch = tree("blast-default");
    let repo = scratch.path("repo");
    let document = json_in(
        &["blast", "api/models.py:Order", "--json", "--path", "<repo>"],
        &repo,
    );
    assert_eq!(document["schema_version"], "1.3");
    assert!(document["summary"].get("excluded_tests").is_none());
    assert_eq!(
        dependents(&document),
        vec![
            "checkOrders@web/client.test.ts",
            "check_orders@api/tests.py",
            "list_orders@api/routes.py",
            "loadOrders@web/client.ts",
            "ping@api/tests/server.py",
            "pingServer@web/ping.ts",
            "specLoadsOrders@web/orders.spec.ts",
            "test_count@api/tests/test_orders.py",
        ]
    );
    let (text, _, _) = run_in(&["blast", "Order", "--path", "<repo>"], &repo);
    assert!(!text.contains("Tests excluded"), "{text}");
}

#[test]
fn blast_with_the_flag_has_no_test_file_as_a_dependent_or_a_step() {
    let scratch = tree("blast-flag");
    let repo = scratch.path("repo");
    let document = json_in(
        &[
            "blast",
            "api/models.py:Order",
            "--json",
            "--exclude-tests",
            "--path",
            "<repo>",
        ],
        &repo,
    );
    assert_eq!(document["schema_version"], "1.4");
    // `ping` reached `Order` only through its own ORM access, which is gone,
    // and `pingServer` only through `ping`. `check_orders` is in `tests.py`,
    // outside the convention, so it stays.
    assert_eq!(
        dependents(&document),
        vec![
            "check_orders@api/tests.py",
            "list_orders@api/routes.py",
            "loadOrders@web/client.ts",
        ]
    );
    for file in source_files(&document["nodes"], &document["edges"]) {
        assert!(!is_conventional_test(&file), "an edge from {file} survived");
    }
    let excluded = &document["summary"]["excluded_tests"];
    assert_eq!(excluded["edges"], 4);
    assert_eq!(excluded["nodes"], 3);
    assert_eq!(document["summary"]["edges"], 5);

    let (text, _, code) = run_in(
        &["blast", "Order", "--exclude-tests", "--path", "<repo>"],
        &repo,
    );
    assert_eq!(code, 0);
    assert!(text.contains("3 artefacts depend on it"), "{text}");
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("Tests excluded: left out 4 relationships"))
            .count(),
        1,
        "{text}"
    );
}

// ── trace ───────────────────────────────────────────────────────────────

#[test]
fn trace_with_the_flag_takes_no_step_out_of_a_test_path() {
    let scratch = tree("trace");
    let repo = scratch.path("repo");

    let full = json_in(
        &["trace", "pingServer", "--json", "--path", "<repo>"],
        &repo,
    );
    assert_eq!(full["schema_version"], "1.3");
    assert_eq!(full["result"]["reaches_table"], true);
    let (text, _, _) = run_in(&["trace", "pingServer", "--path", "<repo>"], &repo);
    assert!(
        text.contains("crosses the HTTP boundary and reaches a database table"),
        "{text}"
    );
    assert!(!text.contains("Tests excluded"), "{text}");

    let filtered = json_in(
        &[
            "trace",
            "pingServer",
            "--json",
            "--exclude-tests",
            "--path",
            "<repo>",
        ],
        &repo,
    );
    assert_eq!(filtered["schema_version"], "1.4");
    // The call into the route declared in a test path is a production edge;
    // the walk stops at that route, whose own access came from a test path.
    let step = &filtered["result"]["steps"][0];
    assert_eq!(step["to"]["file"], "api/tests/server.py");
    assert_eq!(step["stop"], "chain-end");
    assert!(step.get("next").is_none());
    assert_eq!(filtered["result"]["reaches_table"], false);
    assert_eq!(filtered["summary"]["excluded_tests"]["edges"], 4);

    let (text, _, code) = run_in(
        &["trace", "pingServer", "--exclude-tests", "--path", "<repo>"],
        &repo,
    );
    assert_eq!(code, 0);
    // "Not hidden" would be false: the filter hides hops on purpose.
    assert!(!text.contains("not hidden"), "{text}");
    assert!(
        text.contains("this node is in a test path, and --exclude-tests left out"),
        "{text}"
    );
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("Tests excluded:"))
            .count(),
        1
    );
}

/// A test function takes part in no relationship once its edges are gone, so
/// it is not in the graph, exactly as an unconnected symbol never is. The
/// refusal is kept, and says why it may have happened.
#[test]
fn a_test_symbol_is_not_found_once_tests_are_excluded() {
    let scratch = tree("trace-test-symbol");
    let repo = scratch.path("repo");
    let (_, _, code) = run_in(&["trace", "test_count", "--path", "<repo>"], &repo);
    assert_eq!(code, 0, "precondition: the symbol is in the full graph");

    let (stdout, stderr, code) = run_in(
        &["trace", "test_count", "--exclude-tests", "--path", "<repo>"],
        &repo,
    );
    assert_eq!(code, 5, "{stderr}");
    assert!(stdout.is_empty());
    assert!(stderr.contains("--exclude-tests left out"), "{stderr}");

    let (_, stderr, code) = run_in(
        &["blast", "test_count", "--exclude-tests", "--path", "<repo>"],
        &repo,
    );
    assert_eq!(code, 5, "{stderr}");
}

// ── diff ────────────────────────────────────────────────────────────────

/// Two trees that differ only in test code: the after tree adds a test and
/// deletes another.
fn diff_pair(tag: &str) -> Scratch {
    let scratch = Scratch::new(tag);
    write_tree(&scratch, "before");
    write_tree(&scratch, "after");
    scratch.write(
        "after/api/tests/test_orders.py",
        b"from api.models import Order\n\n\ndef test_count():\n    return Order.objects.count()\n\n\ndef test_more():\n    return Order.objects.all()\n",
    );
    std::fs::remove_file(scratch.path("after/web/client.test.ts")).expect("remove");
    scratch
}

fn diff_args<'a>(scratch: &'a Scratch, extra: &[&'a str]) -> (String, String, i32) {
    let mut command = cartograph();
    command
        .arg("diff")
        .arg(scratch.path("before"))
        .arg(scratch.path("after"));
    command.args(extra);
    let output = command.output().expect("the binary runs");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

#[test]
fn diff_without_the_flag_reports_test_churn() {
    let scratch = diff_pair("diff-default");
    let (stdout, _, code) = diff_args(&scratch, &["--json"]);
    assert_eq!(code, 0);
    let document: Value = serde_json::from_str(&stdout).expect("JSON");
    assert_eq!(document["schema_version"], "1.3");
    assert!(document["result"].get("excluded_tests").is_none());
    assert!(document["summary"].get("excluded_tests").is_none());
    assert_eq!(
        document["result"]["added"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        document["result"]["removed"].as_array().map(Vec::len),
        Some(1)
    );
    let (markdown, _, _) = diff_args(&scratch, &["--markdown"]);
    assert!(!markdown.contains("Tests excluded"), "{markdown}");
}

#[test]
fn diff_with_the_flag_filters_both_trees_alike() {
    let scratch = diff_pair("diff-flag");
    let (stdout, stderr, code) = diff_args(&scratch, &["--json", "--exclude-tests"]);
    assert_eq!(code, 0, "{stderr}");
    let document: Value = serde_json::from_str(&stdout).expect("JSON");
    assert_eq!(document["schema_version"], "1.4");
    let result = &document["result"];
    // The added test and the deleted one were both test code, so neither
    // tree asserts anything the other does not.
    assert_eq!(result["added"].as_array().map(Vec::len), Some(0));
    assert_eq!(result["removed"].as_array().map(Vec::len), Some(0));
    assert_eq!(result["changed"].as_array().map(Vec::len), Some(0));
    assert_eq!(result["unchanged"], 5);
    // before: client.test.ts, test_count, spec wrapper call, ping's access.
    // after:  test_count, test_more, spec wrapper call, ping's access.
    assert_eq!(result["excluded_tests"]["before"]["edges"], 4);
    assert_eq!(result["excluded_tests"]["before"]["client_calls"], 1);
    assert_eq!(result["excluded_tests"]["after"]["edges"], 4);
    assert_eq!(result["excluded_tests"]["after"]["client_calls"], 0);
    assert_eq!(
        result["excluded_tests"]["after"],
        document["summary"]["excluded_tests"]
    );

    let (text, _, code) = diff_args(&scratch, &["--exclude-tests"]);
    assert_eq!(code, 0);
    assert!(text.contains("No architectural difference"), "{text}");
    assert!(
        text.contains("Tests excluded from both trees: 4 relationships before and 4 after"),
        "{text}"
    );

    let (markdown, _, code) = diff_args(&scratch, &["--markdown", "--exclude-tests"]);
    assert_eq!(code, 0);
    assert!(
        markdown.contains("**No architectural change.**"),
        "{markdown}"
    );
    assert!(
        markdown.contains("> Tests excluded from both trees: 4 relationships before and 4 after"),
        "{markdown}"
    );
    assert!(markdown.contains("`path-test/1`"), "{markdown}");
}

// ── composition ─────────────────────────────────────────────────────────

/// `--strict` keys on unparseable files and `--exclude-tests` on test paths;
/// neither changes what the other does.
#[test]
fn strict_and_exclude_tests_compose() {
    let scratch = tree("strict");
    // Not valid UTF-8: the file cannot be read at all.
    scratch.write("repo/web/broken.ts", &[0xff, 0xfe, 0x00, 0x41]);
    let repo = scratch.path("repo");

    for args in [
        vec!["match", "<repo>", "--json", "--strict", "--exclude-tests"],
        vec![
            "blast",
            "api/models.py:Order",
            "--json",
            "--strict",
            "--exclude-tests",
            "--path",
            "<repo>",
        ],
        vec![
            "trace",
            "pingServer",
            "--json",
            "--strict",
            "--exclude-tests",
            "--path",
            "<repo>",
        ],
    ] {
        let (stdout, stderr, code) = run_in(&args, &repo);
        assert_eq!(code, 7, "{args:?}: {stderr}");
        let document: Value = serde_json::from_str(&stdout).expect("JSON");
        assert_eq!(
            document["errors"][0]["code"], "partial-analysis",
            "{args:?}"
        );
        assert_eq!(document["schema_version"], "1.4", "{args:?}");
        let excluded = document["totals"]
            .get("excluded_tests")
            .or_else(|| document["summary"].get("excluded_tests"))
            .expect("the exclusion is reported");
        assert_eq!(excluded["edges"], 4, "{args:?}");
    }

    let (_, _, code) = run_in(&["match", "<repo>", "--exclude-tests"], &repo);
    assert_eq!(
        code, 0,
        "without --strict a partial analysis still succeeds"
    );
}

/// The flag exists only where it is defined; elsewhere it is a usage error,
/// not a silently ignored word.
#[test]
fn commands_without_the_flag_reject_it() {
    let scratch = tree("reject");
    let repo = scratch.path("repo");
    for args in [
        vec!["parse", "<repo>", "--exclude-tests"],
        vec!["normalize", "<repo>", "--exclude-tests"],
        vec!["<repo>", "--exclude-tests"],
    ] {
        let (stdout, _, code) = run_in(&args, &repo);
        assert_eq!(code, 2, "{args:?}");
        assert!(stdout.is_empty(), "{args:?}");
    }
}
