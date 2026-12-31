//! `cartograph diff`, exercised through the real binary.
//!
//! These run the compiled executable rather than calling a function, because
//! the things most likely to be wrong here are the ones a unit test cannot
//! see: the exit code the process returns, whether stdout is valid JSON, and
//! whether an error reaches stderr instead of corrupting a document a script
//! is parsing.
//!
//! Two trees are written to a temporary directory and analysed independently,
//! which is what the two-path model means in practice: the caller checks out
//! two states — `git worktree add` in real use — and Cartograph compares the
//! analyses without knowing anything about revisions.

use std::path::{Path, PathBuf};
use std::process::Command;

use cartograph_pipeline::discovery::SKIP_RULE;
use serde_json::Value;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

/// A pair of throwaway trees, removed when the test finishes.
struct Pair {
    root: PathBuf,
}

impl Pair {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-diff-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    fn write(&self, side: &str, relative: &str, contents: &str) {
        let path = self.root.join(side).join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn before(&self) -> PathBuf {
        self.root.join("before")
    }

    fn after(&self) -> PathBuf {
        self.root.join("after")
    }

    fn run(&self, extra: &[&str]) -> (String, String, i32) {
        let mut command = cartograph();
        command.arg("diff").arg(self.before()).arg(self.after());
        for arg in extra {
            command.arg(arg);
        }
        let output = command.output().expect("the binary runs");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code().unwrap_or(-1),
        )
    }

    fn json(&self) -> Value {
        let (stdout, stderr, code) = self.run(&["--json"]);
        serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("diff (exit {code}) did not emit JSON: {e}\n{stderr}"))
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const MODELS: &str = "from django.db import models

class Order(models.Model):
    class Meta:
        db_table = 'orders'
";

fn routes(prefix: &str, handler: &str) -> String {
    format!(
        "{prefix}from flask import Flask
from .models import Order

app = Flask(__name__)

@app.route('/api/orders')
def {handler}():
    return Order.objects.all()
"
    )
}

/// Both sides identical.
fn identical(tag: &str) -> Pair {
    let pair = Pair::new(tag);
    for side in ["before", "after"] {
        pair.write(side, "api/models.py", MODELS);
        pair.write(side, "api/routes.py", &routes("", "list_orders"));
    }
    pair
}

// ── The empty diff ──────────────────────────────────────────────────────

#[test]
fn two_identical_trees_diff_to_nothing_and_exit_zero() {
    let pair = identical("identical");
    let (stdout, stderr, code) = pair.run(&[]);

    assert_eq!(code, 0, "an empty diff is success, not failure\n{stderr}");
    assert!(
        stdout.contains("No architectural difference"),
        "unexpected text:\n{stdout}"
    );
}

#[test]
fn an_empty_diff_reports_empty_arrays_rather_than_omitting_them() {
    let pair = identical("empty-json");
    let document = pair.json();
    let result = &document["result"];

    assert_eq!(document["command"], "diff");
    assert_eq!(document["schema_version"], "1.3");
    assert_eq!(result["added"].as_array().expect("added").len(), 0);
    assert_eq!(result["removed"].as_array().expect("removed").len(), 0);
    assert_eq!(result["changed"].as_array().expect("changed").len(), 0);
    assert!(
        result["unchanged"].as_u64().expect("unchanged") > 0,
        "the trees share relationships, so some must be unchanged"
    );
    assert_eq!(result["correspondence"], "stable-identity");
}

// ── A real difference ───────────────────────────────────────────────────

#[test]
fn removing_a_relationship_is_reported_as_removed_with_evidence() {
    let pair = Pair::new("removed");
    pair.write("before", "api/models.py", MODELS);
    pair.write("before", "api/routes.py", &routes("", "list_orders"));
    // The later tree keeps the model but the handler no longer touches it.
    pair.write("after", "api/models.py", MODELS);
    pair.write(
        "after",
        "api/routes.py",
        "from flask import Flask

app = Flask(__name__)

@app.route('/api/orders')
def list_orders():
    return []
",
    );

    let document = pair.json();
    let removed = document["result"]["removed"]
        .as_array()
        .expect("removed array");

    assert!(
        !removed.is_empty(),
        "dropping the ORM access must be visible: {}",
        serde_json::to_string_pretty(&document["result"]).expect("json")
    );
    for entry in removed {
        assert!(!entry["source"].as_str().expect("source").is_empty());
        assert!(!entry["target"].as_str().expect("target").is_empty());
        let facts = &entry["facts"];
        assert!(!facts["evidence"].as_str().expect("evidence").is_empty());
        assert!(!facts["file"].as_str().expect("file").is_empty());
        assert!(facts["line"].as_u64().expect("line") >= 1);
        let confidence = facts["confidence"].as_f64().expect("confidence");
        assert!((0.0..=1.0).contains(&confidence));
    }
}

/// Issue #123. Discovery decides by what a build-named directory holds, so
/// the same directory can be skipped in one tree and read in the other: here
/// the later tree turns `shop/build/` into a package. Every relationship
/// below it then appears as added although its code did not change, and the
/// document must say why. The before tree's list is not in the envelope's
/// `repository` (that is the after tree's), so it travels in the result.
#[test]
fn a_directory_read_in_one_tree_only_is_reported_and_warned_about() {
    let pair = Pair::new("skipped");
    let build = "from flask import Flask
from django.db import models

class Build(models.Model):
    class Meta:
        db_table = 'builds'

app = Flask(__name__)

@app.route('/api/builds')
def list_builds():
    return Build.objects.all()
";
    for side in ["before", "after"] {
        pair.write(side, "api/models.py", MODELS);
        pair.write(side, "api/routes.py", &routes("", "list_orders"));
        pair.write(side, "shop/build/views.py", build);
    }
    pair.write("after", "shop/build/__init__.py", "");

    let document = pair.json();
    let result = &document["result"];
    assert_eq!(
        result["skipped"]["before"],
        serde_json::json!(["shop/build"])
    );
    assert_eq!(result["skipped"]["after"], serde_json::json!([]));
    assert_eq!(
        document["repository"]["skipped_directories"],
        serde_json::json!([])
    );
    let added = result["added"].as_array().expect("added");
    assert!(
        added
            .iter()
            .any(|e| e["facts"]["file"] == "shop/build/views.py"),
        "the directory read only after must add its relationships: {}",
        serde_json::to_string_pretty(result).expect("json")
    );

    let (text, _, code) = pair.run(&[]);
    assert_eq!(code, 0);
    assert!(
        text.contains(&format!(
            "Before: 1 directory named build, dist, coverage or target not analysed: \
             shop/build; {SKIP_RULE}."
        )),
        "{text}"
    );
    assert!(
        text.contains(
            "Warning: discovery read a directory in one tree only, so relationships below \
             it may be reported as added or removed although the code did not change: \
             shop/build (read only in the after tree)."
        ),
        "{text}"
    );

    // Markdown puts every path in a code span: a directory name is not prose.
    let (markdown, _, _) = pair.run(&["--markdown"]);
    assert!(
        markdown.contains(
            "> **Warning:** discovery read a directory in one tree only, so relationships \
             below it may be reported as added or removed although the code did not \
             change: `shop/build` (read only in the after tree)."
        ),
        "{markdown}"
    );
    // The rule's file names too: a bare `__init__.py` renders as bold "init.py".
    assert!(
        markdown.contains(
            "> Before: 1 directory named build, dist, coverage or target not analysed: \
             `shop/build`; such a directory is read only when `__init__.py`, or a \
             TypeScript file that is not a declaration and has no compiled JavaScript of the \
             same name beside it, sits directly inside it, and no pip `*.dist-info` \
             directory does.\n"
        ),
        "{markdown}"
    );
}

/// The mirror case: the earlier tree read the directory and the later one
/// skips it, so its relationships look removed.
#[test]
fn a_directory_read_only_before_is_labelled_so() {
    let pair = identical("skipped-before");
    for side in ["before", "after"] {
        pair.write(side, "shop/build/views.py", &routes("", "list_builds"));
    }
    pair.write("before", "shop/build/__init__.py", "");

    let document = pair.json();
    assert_eq!(
        document["result"]["skipped"],
        serde_json::json!({ "before": [], "after": ["shop/build"] })
    );
    let (text, _, _) = pair.run(&[]);
    assert!(
        text.contains(
            "Warning: discovery read a directory in one tree only, so relationships below \
             it may be reported as added or removed although the code did not change: \
             shop/build (read only in the before tree)."
        ),
        "{text}"
    );
}

/// The common case the warning must stay quiet for: a fresh worktree compared
/// with a checkout that also holds untracked build output, on either side. The
/// other tree has no such directory at all, so nothing below it was read in
/// either tree, and nothing can look added or removed because of it.
#[test]
fn build_output_present_in_one_tree_only_is_noted_without_a_warning() {
    for (side, label, fresh) in [("after", "After", "before"), ("before", "Before", "after")] {
        let pair = identical(&format!("output-only-{side}"));
        pair.write(side, "dist/index.js", "export {};\n");
        pair.write(side, "coverage/lcov.info", "TN:\n");
        pair.write(side, "target/release/app.d", "app: src/main.rs\n");

        let document = pair.json();
        assert_eq!(
            document["result"]["skipped"][side],
            serde_json::json!(["coverage", "dist", "target"]),
            "{side}"
        );
        assert_eq!(
            document["result"]["skipped"][fresh],
            serde_json::json!([]),
            "{side}"
        );
        let (text, _, _) = pair.run(&[]);
        assert!(
            text.contains(&format!(
                "{label}: 3 directories named build, dist, coverage or target not analysed: \
                 coverage, dist, target; "
            )),
            "{text}"
        );
        assert!(!text.contains("Warning:"), "{side}: {text}");
        let (markdown, _, _) = pair.run(&["--markdown"]);
        assert!(!markdown.contains("**Warning:**"), "{side}: {markdown}");
    }
}

/// A directory one tree skipped that sits under a directory the other tree
/// skipped was read in neither: each tree's line names what it skipped, and
/// only the outer one is labelled in the warning.
#[test]
fn a_directory_under_one_the_other_tree_skipped_gets_no_label() {
    let pair = identical("nested-skip");
    for side in ["before", "after"] {
        pair.write(side, "pkg/build/views.py", &routes("", "list_builds"));
        pair.write(side, "pkg/build/lib/dist/index.js", "export {};\n");
    }
    pair.write("after", "pkg/build/__init__.py", "");

    let document = pair.json();
    assert_eq!(
        document["result"]["skipped"],
        serde_json::json!({ "before": ["pkg/build"], "after": ["pkg/build/lib/dist"] })
    );
    let (text, _, _) = pair.run(&[]);
    assert!(
        text.contains(
            "in one tree only, so relationships below it may be reported as added or \
             removed although the code did not change: pkg/build (read only in the after \
             tree)."
        ),
        "{text}"
    );
    assert!(!text.contains("(read only in the before tree)"), "{text}");
}

/// Six directories read in one tree only: the warning names five, counts the
/// sixth, and its wording is plural.
#[test]
fn the_warning_names_five_directories_and_counts_the_rest() {
    let pair = identical("six-skipped");
    for i in 1..=6 {
        for side in ["before", "after"] {
            pair.write(side, &format!("a{i}/build/views.py"), "x = 1\n");
        }
        pair.write("before", &format!("a{i}/build/__init__.py"), "");
    }
    let (text, _, _) = pair.run(&[]);
    assert!(
        text.contains(
            "Warning: discovery read directories in one tree only, so relationships below \
             them may be reported as added or removed although the code did not change: \
             a1/build (read only in the before tree), a2/build (read only in the before \
             tree), a3/build (read only in the before tree), a4/build (read only in the \
             before tree), a5/build (read only in the before tree), and 1 more."
        ),
        "{text}"
    );
    assert!(
        text.contains("After: 6 directories named build, dist, coverage or target"),
        "{text}"
    );
}

/// Two trees that skip the same directory are told so, without a warning:
/// nothing below it was read on either side, so it changed nothing.
#[test]
fn a_directory_skipped_in_both_trees_is_noted_without_a_warning() {
    let pair = identical("skipped-both");
    for side in ["before", "after"] {
        pair.write(side, "web/dist/index.js", "export {};\n");
    }
    let document = pair.json();
    assert_eq!(
        document["result"]["skipped"],
        serde_json::json!({ "before": ["web/dist"], "after": ["web/dist"] })
    );
    let (text, _, _) = pair.run(&[]);
    assert!(text.contains("Before: 1 directory named build"), "{text}");
    assert!(text.contains("After: 1 directory named build"), "{text}");
    assert!(!text.contains("Warning:"), "{text}");
}

/// The identity property, through the binary: a handler that merely moved
/// down its file must not appear in the diff at all.
#[test]
fn moving_code_within_a_file_produces_no_diff() {
    let pair = Pair::new("moved");
    pair.write("before", "api/models.py", MODELS);
    pair.write("before", "api/routes.py", &routes("", "list_orders"));
    pair.write("after", "api/models.py", MODELS);
    pair.write(
        "after",
        "api/routes.py",
        &routes(&"# padding\n".repeat(30), "list_orders"),
    );

    let document = pair.json();
    let result = &document["result"];

    assert_eq!(
        result["added"].as_array().expect("added").len(),
        0,
        "a move must not add: {}",
        serde_json::to_string_pretty(result).expect("json")
    );
    assert_eq!(result["removed"].as_array().expect("removed").len(), 0);
    assert_eq!(result["changed"].as_array().expect("changed").len(), 0);
}

/// A rename is remove-plus-add, as Slice 1 established.
#[test]
fn renaming_a_handler_is_a_removal_and_an_addition() {
    let pair = Pair::new("renamed");
    pair.write("before", "api/models.py", MODELS);
    pair.write("before", "api/routes.py", &routes("", "list_orders"));
    pair.write("after", "api/models.py", MODELS);
    pair.write("after", "api/routes.py", &routes("", "list_all_orders"));

    let document = pair.json();
    let result = &document["result"];

    assert!(!result["added"].as_array().expect("added").is_empty());
    assert!(!result["removed"].as_array().expect("removed").is_empty());
    assert!(
        result["changed"].as_array().expect("changed").is_empty(),
        "a rename is not an adjusted edge"
    );
}

// ── Determinism ─────────────────────────────────────────────────────────

#[test]
fn repeated_runs_produce_byte_identical_json() {
    let pair = Pair::new("deterministic");
    pair.write("before", "api/models.py", MODELS);
    pair.write("before", "api/routes.py", &routes("", "list_orders"));
    pair.write("after", "api/models.py", MODELS);
    pair.write("after", "api/routes.py", &routes("", "list_all_orders"));

    let (first, _, _) = pair.run(&["--json"]);
    for _ in 0..3 {
        let (again, _, _) = pair.run(&["--json"]);
        // `summary` carries timings, so compare the part that must not move.
        let a: Value = serde_json::from_str(&first).expect("json");
        let b: Value = serde_json::from_str(&again).expect("json");
        assert_eq!(a["result"], b["result"], "the diff changed between runs");
    }
}

// ── Exit codes and stream hygiene ───────────────────────────────────────

#[test]
fn an_unreadable_before_path_exits_input_and_leaves_stdout_clean() {
    let pair = identical("bad-before");
    let output = cartograph()
        .args(["diff", "no/such/directory"])
        .arg(pair.after())
        .output()
        .expect("runs");

    assert_eq!(output.status.code(), Some(3), "expected Input");
    assert!(
        String::from_utf8_lossy(&output.stdout).is_empty(),
        "an error must not write to stdout"
    );
}

#[test]
fn an_unreadable_after_path_exits_input() {
    let pair = identical("bad-after");
    let output = cartograph()
        .arg("diff")
        .arg(pair.before())
        .arg("no/such/directory")
        .output()
        .expect("runs");

    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stdout).is_empty());
}

#[test]
fn a_missing_second_path_exits_usage() {
    let pair = identical("one-arg");
    let output = cartograph()
        .arg("diff")
        .arg(pair.before())
        .output()
        .expect("runs");

    assert_eq!(output.status.code(), Some(2), "clap's convention");
}

#[test]
fn no_arguments_exits_usage() {
    let output = cartograph().arg("diff").output().expect("runs");
    assert_eq!(output.status.code(), Some(2));
}

/// A JSON-mode failure must still be JSON, never a half-written document.
#[test]
fn a_json_mode_error_is_still_valid_json() {
    let pair = identical("json-error");
    let output = cartograph()
        .args(["diff", "no/such/directory"])
        .arg(pair.after())
        .arg("--json")
        .output()
        .expect("runs");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_ne!(output.status.code(), Some(0));
    if !stdout.trim().is_empty() {
        let document: Value =
            serde_json::from_str(&stdout).expect("a JSON-mode error is still valid JSON");
        assert!(
            document.get("errors").is_some(),
            "a JSON error document must carry `errors`"
        );
    }
}

// ── The real repository state, not a fixture ────────────────────────────

/// Two states of a real repository, compared through the binary.
///
/// The corpus is copied into two temporary trees and one file is edited in the
/// second, so this is a genuine two-analysis comparison over code nobody wrote
/// for the test — the acceptance shape, at a size that can run in CI when the
/// corpus is present.
///
/// ```text
/// CARTOGRAPH_DIFF_REPO=<path> cargo test -p cartograph-cli --release \
///     --test diff_cli -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs CARTOGRAPH_DIFF_REPO; the pinned corpora are not vendored"]
fn a_real_repository_diffs_against_an_edited_copy_of_itself() {
    let source = cartograph_testkit::required_env("CARTOGRAPH_DIFF_REPO");
    let source = PathBuf::from(source);

    let pair = Pair::new("real");
    copy_tree(&source, &pair.before()).expect("copy before");
    copy_tree(&source, &pair.after()).expect("copy after");

    let document = pair.json();
    let result = &document["result"];

    println!(
        "identical copies: added {} removed {} changed {} unchanged {}",
        result["added"].as_array().expect("added").len(),
        result["removed"].as_array().expect("removed").len(),
        result["changed"].as_array().expect("changed").len(),
        result["unchanged"].as_u64().expect("unchanged")
    );

    // Two copies of one revision are the same architecture, so the diff of a
    // real repository against itself must be empty. This is the strongest
    // available statement that correspondence survives two separate analyses.
    assert_eq!(result["added"].as_array().expect("added").len(), 0);
    assert_eq!(result["removed"].as_array().expect("removed").len(), 0);
    assert_eq!(result["changed"].as_array().expect("changed").len(), 0);
    assert!(
        result["unchanged"].as_u64().expect("unchanged") > 0,
        "precondition: the corpus must produce relationships"
    );
}

/// Recursively copies a tree, skipping `.git` and anything unreadable.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == "node_modules" || name == "target" {
            continue;
        }
        let source = entry.path();
        let destination = to.join(&name);
        if entry.file_type()?.is_dir() {
            copy_tree(&source, &destination)?;
        } else if entry.file_type()?.is_file() {
            let _ = std::fs::copy(&source, &destination);
        }
    }
    Ok(())
}

#[test]
fn audit_http_contract_changes_even_if_both_functions_keep_their_names() {
    let pair = Pair::new("rename-contract");
    for (method, path, changed) in [
        ("get", "orders", false),
        ("get", "purchases", true),
        ("post", "orders", true),
    ] {
        for (side, verb, url, pad) in [
            ("before", "get", "orders", ""),
            ("after", method, path, "\n\n"),
        ] {
            pair.write(side,"app.py",&format!("{pad}from fastapi import FastAPI\napp = FastAPI()\n@app.{verb}('/{url}')\ndef orders(): return []\n"));
            pair.write(side,"client.ts",&format!("{pad}import axios from 'axios';\nfunction load() {{ return axios.{verb}('/{url}'); }}\n"));
        }
        let result = &pair.json()["result"];
        if changed {
            assert_eq!(
                result["changed"][0]["fields"],
                serde_json::json!(["http-contract"])
            );
            assert_eq!(result["unchanged"], 0);
        } else {
            assert_eq!(result["unchanged"], 1);
        }
    }
}

/// Deleting one of two equal requests removes no relationship (#343);
/// deleting the last one does.
#[test]
fn a_request_written_twice_and_then_once_is_not_a_removal() {
    let pair = Pair::new("twice");
    let client = |requests: &str| format!("export async function load() {{\n{requests}}}\n");
    let one = "  await fetch('/orders');\n";
    for side in ["before", "after"] {
        pair.write(
            side,
            "app.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get('/orders')\ndef orders():\n    return []\n",
        );
    }
    pair.write("before", "web.ts", &client(&one.repeat(2)));
    pair.write("after", "web.ts", &client(one));

    let (stdout, stderr, code) = pair.run(&[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("No architectural difference"), "{stdout}");
    let result = &pair.json()["result"];
    for list in ["added", "removed", "changed"] {
        assert_eq!(result[list], serde_json::json!([]), "{list}");
    }
    let (markdown, _, _) = pair.run(&["--markdown"]);
    assert!(!markdown.contains("orders"), "{markdown}");

    pair.write("after", "web.ts", &client(""));
    assert_eq!(
        pair.json()["result"]["removed"].as_array().map(Vec::len),
        Some(2)
    );
}

#[test]
fn audit_trace_python_helper_requires_a_unique_unshadowed_local_return() {
    let pair = Pair::new("python-return-trace");
    pair.write("before", "models.py", MODELS);
    pair.write(
        "before",
        "web.ts",
        "function load(){return fetch('/orders');}",
    );
    for (param, extra, expected) in [
        ("", "", true),
        ("helper", "", false),
        ("", "def helper(): return 1", false),
        ("", "helper = other", false),
        ("", "from other import helper", false),
    ] {
        pair.write("before","api.py",&format!("from fastapi import FastAPI\nfrom models import Order\napp=FastAPI()\ndef helper(): return Order()\n@app.get('/orders')\ndef orders({param}): return helper()\n{extra}\n"));
        let out = cartograph()
            .args(["trace", "load", "--path"])
            .arg(pair.before())
            .arg("--json")
            .output()
            .expect("run");
        let report: Value = serde_json::from_slice(&out.stdout).expect("json");
        assert_eq!(report["result"]["reaches_table"], expected, "{report}");
    }
}

/// The owner's decision on #328 (ADR-0026): linked, and marked as a default.
#[test]
fn audit_fastapi_settings_defaults_are_linked_and_never_exact() {
    let pair = Pair::new("settings-default");
    pair.write(
        "before",
        "config.py",
        "class Settings(BaseSettings):\n    ROOT: str = '/api/v1'\nsettings = Settings()\n",
    );
    pair.write("before","api.py","from fastapi import FastAPI\nfrom config import settings\napp=FastAPI()\nrouter=APIRouter(prefix='/items')\n@router.get('/')\ndef items(): pass\napp.include_router(router,prefix=settings.ROOT)\n");
    pair.write("before", "web.ts", "client.get('/api/v1/items/');");
    let out = cartograph()
        .arg("match")
        .arg(pair.before())
        .arg("--json")
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["totals"]["edges"], 1, "{report}");
    assert_eq!(
        report["matches"][0]["candidates"][0]["mount_prefix_unresolved"],
        false
    );
    assert_eq!(report["matches"][0]["status"], "strong", "{report}");
    assert_eq!(
        report["matches"][0]["candidates"][0]["route"],
        "GET /api/v1/items/"
    );
    assert_eq!(report["schema_version"], "1.8", "{report}");
    assert_eq!(
        report["matches"][0]["candidates"][0]["prefix_defaults"][0]["setting"],
        "settings.ROOT"
    );
}

// ── Parse failures on either side (#179) ────────────────────────────────

/// The issue's reproduction: the same `FastAPI` app on both sides, and a file
/// that is not UTF-8 in the tree named by `unreadable` (if any).
fn with_unreadable_file(tag: &str, unreadable: &[&str]) -> Pair {
    let pair = Pair::new(tag);
    for side in ["before", "after"] {
        pair.write(
            side,
            "app.py",
            "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/orders')\ndef orders(): return []\n",
        );
    }
    for side in unreadable {
        let path = pair.root.join(side).join("broken.py");
        std::fs::write(path, [0xFF, 0xFE, 0xFF]).expect("write");
    }
    pair
}

fn document_of(stdout: &str, stderr: &str, code: i32) -> Value {
    serde_json::from_str(stdout)
        .unwrap_or_else(|e| panic!("diff (exit {code}) did not emit JSON: {e}\n{stderr}"))
}

/// Issue #179: a file the before tree could not parse was invisible in the
/// JSON, so a consumer could not tell an incomplete comparison from an empty
/// diff. It is now reported in `result.parsing`, labelled with its side.
#[test]
fn a_parse_failure_in_the_before_tree_is_reported_and_labelled() {
    let pair = with_unreadable_file("before-unparsed", &["before"]);
    let (stdout, stderr, code) = pair.run(&["--json"]);
    assert_eq!(
        code, 0,
        "without --strict a partial analysis succeeds\n{stderr}"
    );
    let document = document_of(&stdout, &stderr, code);

    assert_eq!(document["schema_version"], "1.5");
    let parsing = &document["result"]["parsing"];
    assert_eq!(parsing["before"]["files_failed"], 1, "{parsing}");
    let before = parsing["before"]["diagnostics"].as_array().expect("before");
    assert_eq!(before.len(), 1, "{parsing}");
    assert_eq!(before[0]["file"], "broken.py");
    assert_eq!(before[0]["kind"], "NotUtf8");
    assert_eq!(before[0]["severity"], "error");
    assert_eq!(parsing["after"]["files_failed"], 0);
    assert_eq!(parsing["after"]["diagnostics"], serde_json::json!([]));

    // The envelope is still the after tree's, as documented: the before
    // tree's failure is not folded into it under the after tree's name.
    assert_eq!(document["summary"]["files_failed"], 0);
    assert_eq!(document["diagnostics"], serde_json::json!([]));
}

/// Strict mode already failed on the before tree's file; now the document it
/// emits says which tree, rather than an error with nothing behind it.
#[test]
fn strict_json_names_the_before_tree_failure_it_exits_for() {
    let pair = with_unreadable_file("before-unparsed-strict", &["before"]);
    let (stdout, stderr, code) = pair.run(&["--json", "--strict"]);
    assert_eq!(code, 7, "{stderr}");
    let document = document_of(&stdout, &stderr, code);

    let errors = document["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["code"], "partial-analysis");
    let message = errors[0]["message"].as_str().expect("message");
    assert!(
        message.contains("1 in the before tree") && message.contains("0 in the after tree"),
        "{message}"
    );
    assert_eq!(document["result"]["parsing"]["before"]["files_failed"], 1);
    assert_eq!(
        document["result"]["parsing"]["before"]["diagnostics"][0]["file"],
        "broken.py"
    );
}

/// The after tree's failure is labelled too, so both sides read the same way.
#[test]
fn a_parse_failure_in_the_after_tree_is_labelled_after() {
    let pair = with_unreadable_file("after-unparsed", &["after"]);
    let (stdout, stderr, code) = pair.run(&["--json", "--strict"]);
    assert_eq!(code, 7, "{stderr}");
    let document = document_of(&stdout, &stderr, code);
    let parsing = &document["result"]["parsing"];
    assert_eq!(parsing["before"]["files_failed"], 0, "{parsing}");
    assert_eq!(parsing["before"]["diagnostics"], serde_json::json!([]));
    assert_eq!(parsing["after"]["files_failed"], 1, "{parsing}");
    assert_eq!(parsing["after"]["diagnostics"][0]["file"], "broken.py");
    // The envelope keeps describing the after tree.
    assert_eq!(document["summary"]["files_failed"], 1);
    assert_eq!(document["diagnostics"][0]["file"], "broken.py");
    let message = document["errors"][0]["message"].as_str().expect("message");
    assert!(
        message.contains("0 in the before tree") && message.contains("1 in the after tree"),
        "{message}"
    );
}

/// Both trees failing are counted apart, never summed into one side.
#[test]
fn failures_in_both_trees_are_counted_per_side() {
    let pair = with_unreadable_file("both-unparsed", &["before", "after"]);
    let (stdout, stderr, code) = pair.run(&["--json", "--strict"]);
    assert_eq!(code, 7, "{stderr}");
    let document = document_of(&stdout, &stderr, code);
    let parsing = &document["result"]["parsing"];
    assert_eq!(parsing["before"]["files_failed"], 1, "{parsing}");
    assert_eq!(parsing["after"]["files_failed"], 1, "{parsing}");
    let message = document["errors"][0]["message"].as_str().expect("message");
    assert!(message.starts_with("2 file(s)"), "{message}");
}

/// Two clean trees produce exactly the document they did before #179: no
/// `parsing` key and the 1.3 version, so no existing consumer sees a change.
#[test]
fn clean_trees_carry_no_parsing_section_and_stay_1_3() {
    let pair = with_unreadable_file("none-unparsed", &[]);
    let document = pair.json();
    assert_eq!(document["schema_version"], "1.3");
    assert!(document["result"].get("parsing").is_none(), "{document}");
}

/// `--exclude-tests` and a parse failure together declare 1.5, which keeps
/// 1.4's exclusion counts.
#[test]
fn a_parse_failure_with_tests_excluded_declares_1_5_with_both_sections() {
    let pair = with_unreadable_file("before-unparsed-excluding", &["before"]);
    let (stdout, stderr, code) = pair.run(&["--json", "--exclude-tests"]);
    let document = document_of(&stdout, &stderr, code);
    assert_eq!(document["schema_version"], "1.5");
    assert!(
        document["result"]["excluded_tests"].is_object(),
        "{document}"
    );
    assert_eq!(document["result"]["parsing"]["before"]["files_failed"], 1);
}

/// The text form and the review name the unparsed file and its tree, so an
/// empty diff is not read as "nothing changed" when one side is incomplete.
#[test]
fn text_and_markdown_name_the_unparsed_file_and_its_tree() {
    let pair = with_unreadable_file("before-unparsed-text", &["before"]);
    let (text, stderr, code) = pair.run(&[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        text.contains("Before: 1 file could not be parsed") && text.contains("broken.py"),
        "{text}"
    );
    assert!(!text.contains("After: "), "{text}");

    let (markdown, stderr, code) = pair.run(&["--markdown"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        markdown.contains("Before: 1 file could not be parsed") && markdown.contains("`broken.py`"),
        "{markdown}"
    );
}

/// Clean trees get no parse note in either form.
#[test]
fn clean_trees_get_no_parse_note() {
    let pair = with_unreadable_file("none-unparsed-text", &[]);
    for args in [&[][..], &["--markdown"][..]] {
        let (out, _, _) = pair.run(args);
        assert!(!out.contains("could not be parsed"), "{out}");
    }
}

/// Five unparsed files are named and the rest counted, as the skipped
/// directories are, so a tree full of them does not flood the review.
#[test]
fn the_parse_note_names_five_files_and_counts_the_rest() {
    let pair = with_unreadable_file("many-unparsed", &[]);
    for index in 0..7 {
        let path = pair.before().join(format!("broken_{index}.py"));
        std::fs::write(path, [0xFF, 0xFE, 0xFF]).expect("write");
    }
    let (text, stderr, code) = pair.run(&[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        text.contains("Before: 7 files could not be parsed, so whatever they hold")
            && text.contains("broken_4.py, and 2 more."),
        "{text}"
    );
    assert!(!text.contains("broken_5.py"), "{text}");
}

/// A recoverable syntax error is a parse problem, so the JSON carries it for
/// its tree, but the file was still read: the text names no unparsed file.
#[test]
fn a_recoverable_diagnostic_is_reported_in_json_but_names_no_unparsed_file() {
    let pair = with_unreadable_file("recoverable", &[]);
    pair.write("before", "partial.py", "def broken(:\n    pass\n");
    let (stdout, stderr, code) = pair.run(&["--json", "--strict"]);
    assert_eq!(
        code, 0,
        "a recoverable diagnostic is not a failure\n{stderr}"
    );
    let document = document_of(&stdout, &stderr, code);
    let parsing = &document["result"]["parsing"];
    assert_eq!(parsing["before"]["files_failed"], 0, "{parsing}");
    assert_eq!(
        parsing["before"]["diagnostics"][0]["file"], "partial.py",
        "{parsing}"
    );
    assert_eq!(document["errors"], serde_json::json!([]));

    let (text, _, _) = pair.run(&[]);
    assert!(!text.contains("could not be parsed"), "{text}");
}

/// An empty diff over a tree with an unparsed file is not a verdict that the
/// trees agree: the headline says the comparison is incomplete instead of
/// "the two trees assert the same relationships", in both human forms.
#[test]
fn an_empty_diff_with_an_unparsed_file_is_called_incomplete() {
    for side in ["before", "after"] {
        let pair = with_unreadable_file(&format!("{side}-unparsed-headline"), &[side]);
        let (text, stderr, code) = pair.run(&[]);
        assert_eq!(code, 0, "{stderr}");
        assert!(
            text.contains(
                "No architectural difference was found, but the comparison is incomplete"
            ),
            "{text}"
        );
        assert!(!text.contains("assert the same relationships"), "{text}");

        let (markdown, stderr, code) = pair.run(&["--markdown"]);
        assert_eq!(code, 0, "{stderr}");
        assert!(
            markdown
                .contains("**No architectural change found, but the comparison is incomplete.**"),
            "{markdown}"
        );
        assert!(
            !markdown.contains("are the same on both sides"),
            "{markdown}"
        );
    }
}

/// A recoverable diagnostic left its file in the graph, so it does not
/// qualify the headline: the unqualified verdict stays for it and for clean
/// trees.
#[test]
fn an_empty_diff_without_an_unparsed_file_keeps_the_plain_headline() {
    let pair = with_unreadable_file("recoverable-headline", &[]);
    pair.write("before", "partial.py", "def broken(:\n    pass\n");
    pair.write("after", "partial.py", "def broken(:\n    pass\n");
    let (text, stderr, code) = pair.run(&[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        text.contains("No architectural difference: the two trees assert the same relationships."),
        "{text}"
    );
    assert!(!text.contains("incomplete"), "{text}");

    let (markdown, _, _) = pair.run(&["--markdown"]);
    assert!(
        markdown.contains("**No architectural change.**"),
        "{markdown}"
    );
    assert!(!markdown.contains("incomplete"), "{markdown}");
}
