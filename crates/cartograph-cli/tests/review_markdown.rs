//! `cartograph diff --markdown` — the architecture review M14's Action posts.
//!
//! These run the compiled binary, because what matters is what a pull request
//! comment would actually contain: the bytes on stdout, the exit code, and
//! that nothing which must not appear in a public comment does.
//!
//! The review is *content*, not delivery. Slice 1 produces it; the Action that
//! checks out two trees and posts it is Slice 2, and nothing here pretends to
//! test posting.

use std::path::PathBuf;
use std::process::Command;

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
            "cartograph-review-{tag}-{}-{:?}",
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

    fn review(&self) -> (String, String, i32) {
        let output = cartograph()
            .arg("diff")
            .arg(self.root.join("before"))
            .arg(self.root.join("after"))
            .arg("--markdown")
            .output()
            .expect("the binary runs");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code().unwrap_or(-1),
        )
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

fn routes(handler: &str, touches_model: bool) -> String {
    let body = if touches_model {
        "    return Order.objects.all()"
    } else {
        "    return []"
    };
    format!(
        "from flask import Flask
from .models import Order

app = Flask(__name__)

@app.route('/api/orders')
def {handler}():
{body}
"
    )
}

/// Two trees that differ: the later one drops the ORM access.
fn differing(tag: &str) -> Pair {
    let pair = Pair::new(tag);
    pair.write("before", "api/models.py", MODELS);
    pair.write("before", "api/routes.py", &routes("list_orders", true));
    pair.write("after", "api/models.py", MODELS);
    pair.write("after", "api/routes.py", &routes("list_orders", false));
    pair
}

/// Two identical trees.
fn identical(tag: &str) -> Pair {
    let pair = Pair::new(tag);
    for side in ["before", "after"] {
        pair.write(side, "api/models.py", MODELS);
        pair.write(side, "api/routes.py", &routes("list_orders", true));
    }
    pair
}

// ── Shape ───────────────────────────────────────────────────────────────

#[test]
fn a_review_is_markdown_with_a_heading_and_exits_zero() {
    let pair = differing("shape");
    let (stdout, stderr, code) = pair.review();

    assert_eq!(code, 0, "a review is not a failure\n{stderr}");
    assert!(
        stdout.starts_with("## Cartograph — architecture review"),
        "a PR comment must announce itself:\n{stdout}"
    );
}

#[test]
fn an_unchanged_pair_says_so_plainly_rather_than_emitting_an_empty_comment() {
    let pair = identical("unchanged");
    let (stdout, _, code) = pair.review();

    assert_eq!(code, 0);
    assert!(
        stdout.contains("No architectural change"),
        "silence would read as a broken action:\n{stdout}"
    );
    // Nothing to list, so no tables.
    assert!(!stdout.contains("| From |"), "unexpected table:\n{stdout}");
}

#[test]
fn a_changed_pair_lists_what_moved_with_counts() {
    let pair = differing("counts");
    let (stdout, _, _) = pair.review();

    assert!(
        stdout.contains("removed"),
        "the dropped relationship must be visible:\n{stdout}"
    );
    assert!(
        stdout.contains("Removed relationships"),
        "a section heading is what makes a comment scannable:\n{stdout}"
    );
    assert!(
        stdout.contains("| From | To | Kind |"),
        "no table:\n{stdout}"
    );
}

// ── What a review must never claim ──────────────────────────────────────

/// Cartograph reports evidence and leaves judgement to the reader. A review
/// that graded a pull request would be asserting what the analysis cannot
/// support (RULE 006, RULE 009).
#[test]
fn a_review_passes_no_verdict() {
    let pair = differing("verdict");
    let (stdout, _, _) = pair.review();
    let lower = stdout.to_lowercase();

    for forbidden in [
        "approve",
        "reject",
        "lgtm",
        "risky",
        "unsafe",
        "score",
        "grade",
        "pass/fail",
        "blocker",
    ] {
        assert!(
            !lower.contains(forbidden),
            "a review must not say {forbidden:?}:\n{stdout}"
        );
    }
}

/// The caveat travels with the number, wherever the number appears.
#[test]
fn confidence_is_qualified_as_an_uncalibrated_prior() {
    let pair = differing("caveat");
    let (stdout, _, _) = pair.review();

    assert!(
        stdout.contains("uncalibrated prior"),
        "a bare confidence number invites thresholding:\n{stdout}"
    );
    assert!(stdout.contains("not a probability"));
}

/// A public comment must not leak the machine it ran on, and must not quote
/// source (RULE 015).
#[test]
fn a_review_carries_no_absolute_path() {
    let pair = differing("paths");
    let (stdout, _, _) = pair.review();

    assert!(!stdout.contains("C:\\"), "windows path leaked:\n{stdout}");
    assert!(
        !stdout.contains("/home/") && !stdout.contains("/Users/"),
        "home directory leaked:\n{stdout}"
    );
    // The temporary root the trees live under must not appear either.
    let root = pair.root.to_string_lossy().replace('\\', "/");
    assert!(
        !stdout.replace('\\', "/").contains(root.as_str()),
        "the analysed path leaked into the comment:\n{stdout}"
    );
}

// ── Determinism ─────────────────────────────────────────────────────────

/// A comment that reshuffled between runs would make every re-run look like a
/// change to anyone reading the pull request.
#[test]
fn repeated_runs_are_byte_identical() {
    let pair = differing("deterministic");
    let (first, _, _) = pair.review();

    for _ in 0..3 {
        let (again, _, _) = pair.review();
        assert_eq!(first, again, "the review changed between runs");
    }
}

// ── Table safety ────────────────────────────────────────────────────────

/// A `|` in an artefact name would split the row and misalign every column
/// after it. Python allows it in a string, so the analyser can meet one.
#[test]
fn a_pipe_in_a_name_cannot_break_the_table() {
    let pair = Pair::new("pipe");
    let models = "from django.db import models

class Order(models.Model):
    class Meta:
        db_table = 'or|ders'
";
    pair.write("before", "api/models.py", models);
    pair.write("before", "api/routes.py", &routes("list_orders", true));
    pair.write("after", "api/models.py", models);
    pair.write("after", "api/routes.py", &routes("list_orders", false));

    let (stdout, _, code) = pair.review();
    assert_eq!(code, 0);

    // Every table row must keep its column count. A raw `|` inside a cell
    // would add one.
    for line in stdout.lines() {
        if !line.starts_with("| ") || line.starts_with("|---") {
            continue;
        }
        let unescaped = line.matches('|').count() - line.matches("\\|").count();
        assert!(
            unescaped == 6 || unescaped == 7,
            "row has {unescaped} unescaped pipes, so the table is misaligned:\n{line}"
        );
    }
}

/// The cells of a GFM table row. A `|` preceded by a backslash belongs to the
/// cell, as GitHub's table parser reads it (checked against GitHub's renderer:
/// even `\\|` is a backslash followed by an escaped pipe).
fn cells(row: &str) -> Vec<String> {
    let inner = row.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = vec![String::new()];
    let mut previous = '\0';
    for ch in inner.chars() {
        if ch == '|' && previous != '\\' {
            cells.push(String::new());
        } else {
            cells.last_mut().expect("a cell").push(ch);
        }
        previous = ch;
    }
    cells.into_iter().map(|c| c.trim().to_owned()).collect()
}

/// What `cell` displays if it is exactly one Markdown code span, and `None`
/// otherwise. Anything outside a code span is Markdown that GitHub interprets
/// (a link, an image, raw HTML, an @-mention), so `None` is the failure case.
fn sole_code_span(cell: &str) -> Option<String> {
    let fence = cell.chars().take_while(|&c| c == '`').count();
    if fence == 0 || cell.len() < 2 * fence + 1 || !cell.ends_with(&"`".repeat(fence)) {
        return None;
    }
    let inner = &cell[fence..cell.len() - fence];
    if inner.ends_with('`') {
        return None; // the closing run is longer than the opening one
    }
    // A run of exactly `fence` backticks inside would close the span early.
    let mut run = 0;
    for ch in inner.chars().chain(std::iter::once(' ')) {
        if ch == '`' {
            run += 1;
        } else {
            if run == fence {
                return None;
            }
            run = 0;
        }
    }
    let shown = if inner.len() > 1
        && inner.starts_with(' ')
        && inner.ends_with(' ')
        && inner.chars().any(|c| c != ' ')
    {
        &inner[1..inner.len() - 1]
    } else {
        inner
    };
    Some(shown.replace("\\|", "|"))
}

/// The body rows of every table in a review, as cells.
fn body_rows(review: &str) -> Vec<Vec<String>> {
    review
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| From |"))
        .map(cells)
        .collect()
}

/// A Django model per table name, each queried by its own Flask handler, so
/// every name becomes a `table` node in a relationship the review lists.
fn trees_with_table_names(tag: &str, names: &[&str]) -> Pair {
    use std::fmt::Write as _;

    let pair = Pair::new(tag);
    let imports: Vec<String> = (0..names.len()).map(|i| format!("Payload{i}")).collect();
    let mut models = MODELS.to_owned();
    let mut handlers = format!(
        "from flask import Flask\nfrom .models import {}\n\napp = Flask(__name__)\n",
        imports.join(", ")
    );
    for (i, name) in names.iter().enumerate() {
        let _ = write!(
            models,
            "\nclass Payload{i}(models.Model):\n    class Meta:\n        db_table = '{name}'\n"
        );
        let _ = write!(
            handlers,
            "\n@app.route('/api/p{i}')\ndef handler_{i}():\n    return Payload{i}.objects.all()\n"
        );
    }
    for side in ["before", "after"] {
        pair.write(side, "api/routes.py", &routes("list_orders", true));
    }
    pair.write("before", "api/models.py", MODELS);
    pair.write("after", "api/models.py", &models);
    pair.write("after", "api/payload_routes.py", &handlers);
    pair
}

/// Names come from the analysed code: in a review, from the pull request's
/// author. Written into a table as plain Markdown, a table name rendered as a
/// link, an image, raw HTML and a live @-mention in the comment the bot posts
/// (reproduced against GitHub's own renderer). Every name and path must be one
/// inert code span that still shows exactly what the code says.
#[test]
fn a_name_from_the_analysed_code_cannot_inject_markdown() {
    let payloads = [
        "[docs](https://example.com/x)",
        "![pixel](https://example.com/p.png)",
        "<img src=https://example.com/i.png>",
        "@octocat",
        "x<!-- hidden -->y",
        "**bold** _em_ ~~gone~~ #1",
    ];
    let pair = trees_with_table_names("inject", &payloads);
    let (stdout, stderr, code) = pair.review();
    assert_eq!(code, 0, "{stderr}");

    let rows = body_rows(&stdout);
    assert!(!rows.is_empty(), "no table rows:\n{stdout}");
    let mut shown_targets = Vec::new();
    for row in &rows {
        assert_eq!(row.len(), 5, "misaligned row {row:?}:\n{stdout}");
        for (column, cell) in [("From", &row[0]), ("To", &row[1]), ("Observed at", &row[4])] {
            assert!(
                sole_code_span(cell).is_some(),
                "{column} cell `{cell}` is not one code span, so GitHub would render it as Markdown:\n{stdout}"
            );
        }
        shown_targets.push(sole_code_span(&row[1]).expect("checked"));
    }
    // Not vacuous: each payload reached the table, verbatim, inside its span.
    for payload in payloads {
        let expected = format!("{payload} (table)");
        assert!(
            shown_targets.contains(&expected),
            "{expected:?} is not shown verbatim; shown: {shown_targets:?}"
        );
    }
}

/// A backtick in a name or a path must not close the code span around it,
/// which would let the rest of the value render as Markdown. Backticks are
/// legal in table names and in file names on every platform CI runs on.
#[test]
fn a_backtick_in_a_name_or_a_path_cannot_close_its_code_span() {
    let pair = trees_with_table_names("backtick", &["a`b", "``x"]);
    pair.write(
        "after",
        "api/tick`file.py",
        "from flask import Flask\nfrom .models import Order\n\napp = Flask(__name__)\n\n\
         @app.route('/api/tick')\ndef tick_handler():\n    return Order.objects.all()\n",
    );
    let (stdout, stderr, code) = pair.review();
    assert_eq!(code, 0, "{stderr}");

    let rows = body_rows(&stdout);
    let shown = |column: usize| -> Vec<String> {
        rows.iter()
            .map(|row| {
                sole_code_span(&row[column])
                    .unwrap_or_else(|| panic!("`{}` is not one code span:\n{stdout}", row[column]))
            })
            .collect()
    };
    let targets = shown(1);
    for name in ["a`b (table)", "``x (table)"] {
        assert!(
            targets.iter().any(|t| t == name),
            "{name:?} not shown verbatim: {targets:?}"
        );
    }
    assert!(
        shown(4)
            .iter()
            .any(|at| at.starts_with("api/tick`file.py:")),
        "the backticked path is not shown verbatim:\n{stdout}"
    );
    assert!(
        shown(0)
            .iter()
            .any(|from| from == "tick_handler (function in api/tick`file.py)"),
        "the backticked path in From is not shown verbatim:\n{stdout}"
    );
}

/// The changed table quotes each side's path after its confidence and
/// provenance, and must hold it in an intact code span too. The same call
/// matched first through a literal and then through a template whose variable
/// lines up with the route parameter is one claim with changed evidence.
#[test]
fn the_changed_table_holds_both_paths_in_code_spans() {
    let pair = Pair::new("changed");
    let routes = "from flask import Flask\n\napp = Flask(__name__)\n\n\
                  @app.route('/api/orders/<order_id>')\ndef get_order(order_id):\n    return {}\n";
    for side in ["before", "after"] {
        pair.write(side, "api/routes.py", routes);
    }
    pair.write(
        "before",
        "web/c`lient.ts",
        "export async function load() {\n  return fetch('/api/orders/7');\n}\n",
    );
    pair.write(
        "after",
        "web/c`lient.ts",
        "export async function load(orderId) {\n  return fetch(`/api/orders/${orderId}`);\n}\n",
    );
    let (stdout, stderr, code) = pair.review();
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("### Changed relationships (1)"),
        "precondition: the fixture must produce one changed relationship:\n{stdout}"
    );

    let rows = body_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    let row = &rows[0];
    assert_eq!(row.len(), 6, "misaligned row {row:?}:\n{stdout}");
    assert_eq!(
        sole_code_span(&row[0]).as_deref(),
        Some("load (function in web/c`lient.ts)"),
        "{stdout}"
    );
    // Before and After read `<confidence> <provenance> <path:line>`.
    for side in [&row[4], &row[5]] {
        let path = side.splitn(3, ' ').nth(2).unwrap_or_default();
        assert_eq!(
            sole_code_span(path).as_deref(),
            Some("web/c`lient.ts:2"),
            "`{side}` does not end in one intact code span:\n{stdout}"
        );
    }
}

// ── Flag interaction ────────────────────────────────────────────────────

/// Two output forms at once is a usage error, caught by the parser rather than
/// by one silently winning.
#[test]
fn markdown_and_json_together_are_refused() {
    let pair = identical("conflict");
    let output = cartograph()
        .arg("diff")
        .arg(pair.root.join("before"))
        .arg(pair.root.join("after"))
        .arg("--markdown")
        .arg("--json")
        .output()
        .expect("runs");

    assert_eq!(output.status.code(), Some(2), "expected Usage");
    assert!(
        String::from_utf8_lossy(&output.stdout).is_empty(),
        "a refused invocation must not write to stdout"
    );
}

/// The existing forms are untouched by the addition.
#[test]
fn the_other_forms_still_work() {
    let pair = differing("forms");

    let text = cartograph()
        .arg("diff")
        .arg(pair.root.join("before"))
        .arg(pair.root.join("after"))
        .output()
        .expect("runs");
    assert_eq!(text.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&text.stdout).contains("## Cartograph"));

    let json = cartograph()
        .arg("diff")
        .arg(pair.root.join("before"))
        .arg(pair.root.join("after"))
        .arg("--json")
        .output()
        .expect("runs");
    assert_eq!(json.status.code(), Some(0));
    let document: serde_json::Value =
        serde_json::from_slice(&json.stdout).expect("json is still json");
    assert_eq!(document["command"], "diff");
    assert_eq!(document["schema_version"], "1.2");
}

/// An unreadable path is still an input error, and the review must not be
/// half-written to stdout when it fails.
#[test]
fn an_unreadable_path_exits_input_with_clean_stdout() {
    let pair = identical("bad-path");
    let output = cartograph()
        .args(["diff", "no/such/directory"])
        .arg(pair.root.join("after"))
        .arg("--markdown")
        .output()
        .expect("runs");

    assert_eq!(output.status.code(), Some(3), "expected Input");
    assert!(String::from_utf8_lossy(&output.stdout).is_empty());
}
