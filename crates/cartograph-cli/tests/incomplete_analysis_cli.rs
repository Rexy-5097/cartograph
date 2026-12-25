//! What the commands say when part of the tree was found and not read: a file
//! that cannot be parsed, a directory that cannot be listed, or source under a
//! name that is not valid UTF-8 (#256, #270, #271). None may state a negative
//! as a finding, and none may call a tree incomplete for something it would
//! never have analysed.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const MODELS: &str = "from django.db import models\n\n\nclass Order(models.Model):\n    \
                      class Meta:\n        db_table = 'orders'\n";
const ROUTES: &str = "from flask import Flask\nfrom .models import Order\n\napp = Flask(__name__)\n\n\n\
                      @app.route('/api/orders')\ndef list_orders():\n    return Order.objects.all()\n";
const CLIENT: &str = "export async function loadOrders() {\n  return fetch('/api/orders');\n}\n";
const QUERY: &str = "from api.models import Order\n\n\ndef hidden_orders():\n    \
                     return Order.objects.all()\n";
const NO_QUERY: &str = "def hidden_orders():\n    return 1\n";

/// A tree under the system temporary directory, removed when dropped.
struct Tree(PathBuf);

impl Tree {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-cli-incomplete")
            .join(format!("{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture root");
        Self(root)
    }

    /// The issue's stack: a client, the route it calls and the model behind
    /// it, the last written as `models`.
    fn stack(label: &str, models: &[u8]) -> Self {
        let tree = Self::new(label);
        tree.write("api/models.py", models);
        tree.write("api/routes.py", ROUTES);
        tree.write("web/client.ts", CLIENT);
        tree
    }

    fn write(&self, relative: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("fixture directory");
        std::fs::write(path, contents).expect("fixture file");
    }

    /// [`Self::write`], for a name that is not UTF-8. `false`, said on
    /// stderr, when the file system takes no such name (APFS).
    fn write_non_utf8(&self, relative: impl AsRef<Path>, contents: &str) -> bool {
        let path = self.0.join(relative);
        let made = std::fs::create_dir_all(path.parent().expect("a parent"))
            .and_then(|()| std::fs::write(path, contents));
        if let Err(error) = &made {
            eprintln!("skipped: this file system takes only UTF-8 names ({error})");
        }
        made.is_ok()
    }

    /// Runs `args` from the tree's root.
    fn run(&self, args: &[&str]) -> (String, String, i32) {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .expect("the binary runs");
        (
            String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code().unwrap_or(-1),
        )
    }

    fn json(&self, args: &[&str]) -> Value {
        let (stdout, stderr, _) = self.run(args);
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{args:?}: {e}\n{stderr}"))
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `stem`, one unit no UTF-8 name holds, then `end`.
fn non_utf8(stem: &str, end: &str) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = stem.as_bytes().to_vec();
        bytes.push(0xE9);
        bytes.extend_from_slice(end.as_bytes());
        OsString::from_vec(bytes)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let mut units: Vec<u16> = stem.encode_utf16().collect();
        units.push(0xDCE9);
        units.extend(end.encode_utf16());
        OsString::from_wide(&units)
    }
}

/// Denies listing a directory while it lives; `None`, said on stderr, where
/// the platform lists it anyway (root, or no `icacls`).
struct Unlistable(PathBuf);

impl Unlistable {
    fn deny(dir: &Path) -> Option<Self> {
        let guard = Self(dir.to_path_buf());
        guard.set(true);
        if std::fs::read_dir(dir).is_ok() {
            eprintln!("skipped: `{}` is still listable here", dir.display());
            return None;
        }
        Some(guard)
    }

    #[cfg(unix)]
    fn set(&self, denied: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if denied { 0o000 } else { 0o755 };
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(mode));
    }

    #[cfg(windows)]
    fn set(&self, denied: bool) {
        let Ok(user) = std::env::var("USERNAME") else {
            return;
        };
        let change = if denied {
            ["/deny".to_owned(), format!("{user}:(RX)")]
        } else {
            ["/remove:d".to_owned(), user]
        };
        let _ = Command::new("icacls").arg(&self.0).args(change).output();
    }
}

impl Drop for Unlistable {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// The issue's model file: latin-1, with the coding line that makes it valid
/// Python.
fn latin_1_models() -> Vec<u8> {
    let mut source = b"# -*- coding: latin-1 -*-\n# Auteur: Fran\xe7ois\n".to_vec();
    source.extend_from_slice(MODELS.as_bytes());
    source
}

// ── trace and blast (#256) ──────────────────────────────────────────────

#[test]
fn trace_over_an_unparsed_file_is_not_a_finding_that_no_table_is_reached() {
    let tree = Tree::stack("trace", &latin_1_models());
    let (text, stderr, code) = tree.run(&["trace", "loadOrders"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!text.contains("not hidden"), "{text}");
    assert!(!text.contains("does not reach a database table"), "{text}");
    assert!(text.contains("the analysis is\nincomplete"), "{text}");
    assert!(
        text.contains("Incomplete: 1 file could not be parsed (api/models.py)."),
        "{text}"
    );

    // With the test filter too, both reasons a hop may be missing are given.
    let (text, _, _) = tree.run(&["trace", "loadOrders", "--exclude-tests"]);
    assert!(text.contains("left out by --exclude-tests"), "{text}");
    assert!(text.contains("is in what was not read"), "{text}");

    let document = tree.json(&["trace", "loadOrders", "--json"]);
    assert_eq!(document["result"]["incomplete"], true, "{document:#}");
    assert_eq!(document["result"]["steps"][0]["stop"], "chain-end");
    assert_eq!(document["diagnostics"][0]["file"], "api/models.py");
}

/// The same stack in valid UTF-8 reaches the table and carries no caveat.
#[test]
fn a_tree_read_in_full_carries_no_caveat() {
    let tree = Tree::stack("clean", MODELS.as_bytes());
    let (text, _, _) = tree.run(&["trace", "loadOrders"]);
    assert!(
        text.contains("crosses the HTTP boundary and reaches a database table"),
        "{text}"
    );
    assert!(!text.to_lowercase().contains("incomplete"), "{text}");
    let (text, _, _) = tree.run(&["blast", "loadOrders"]);
    assert!(text.contains("nothing depends on it"), "{text}");
    assert!(!text.to_lowercase().contains("incomplete"), "{text}");

    // Cut short by the code alone, the chain's end is stated as a finding.
    tree.write("api/routes.py", ROUTES.replace("Order.objects.all()", "[]"));
    let (text, _, _) = tree.run(&["trace", "loadOrders"]);
    assert!(text.contains("does not reach a database table"), "{text}");
    assert!(text.contains("was refused, not hidden"), "{text}");

    // A recoverable syntax error left its file in the graph.
    tree.write("api/partial.py", "def broken(:\n    pass\n");
    let (text, _, _) = tree.run(&["blast", "loadOrders"]);
    assert!(!text.to_lowercase().contains("incomplete"), "{text}");
}

#[test]
fn blast_over_an_unparsed_file_says_dependents_may_be_missing() {
    let tree = Tree::stack("blast", &latin_1_models());
    let note = "Incomplete: 1 file could not be parsed (api/models.py).";
    let (text, _, code) = tree.run(&["blast", "list_orders"]);
    assert_eq!(code, 0);
    assert!(text.contains("1 artefact depends on it"), "{text}");
    assert!(text.contains(note), "{text}");

    let (text, _, code) = tree.run(&["blast", "loadOrders"]);
    assert_eq!(code, 0, "an empty radius still succeeds");
    assert!(!text.contains("nothing depends on it"), "{text}");
    assert!(!text.contains("that is an answer"), "{text}");
    assert!(text.contains("no dependent was found"), "{text}");
    assert!(text.contains(note), "{text}");

    let document = tree.json(&["blast", "loadOrders", "--json"]);
    assert_eq!(document["result"]["incomplete"], true, "{document:#}");
}

/// The table behind the unparsed model is not in the graph; the error says
/// where it may be.
#[test]
fn a_symbol_not_found_names_what_was_not_read() {
    let tree = Tree::stack("not-found", &latin_1_models());
    for command in ["trace", "blast"] {
        let (_, stderr, code) = tree.run(&[command, "table:orders"]);
        assert_eq!(code, 5, "{stderr}");
        assert!(
            stderr.contains("Not read") && stderr.contains("api/models.py"),
            "{stderr}"
        );
    }
}

#[test]
fn trace_and_blast_name_a_directory_that_could_not_be_listed() {
    let tree = Tree::stack("unlistable", MODELS.as_bytes());
    tree.write("pgdata/PG_VERSION", "16\n");
    let Some(_locked) = Unlistable::deny(&tree.0.join("pgdata")) else {
        return;
    };
    for command in ["trace", "blast"] {
        let (text, _, code) = tree.run(&[command, "loadOrders"]);
        assert_eq!(code, 0, "{text}");
        assert!(
            text.contains("Incomplete: 1 directory could not be listed (pgdata)."),
            "{text}"
        );
        let document = tree.json(&[command, "loadOrders", "--json"]);
        assert_eq!(document["result"]["incomplete"], true, "{document:#}");
    }
    // Where the chain does reach the table, that is still what is said.
    let (text, _, _) = tree.run(&["trace", "loadOrders"]);
    assert!(
        text.contains("crosses the HTTP boundary and reaches a database table"),
        "{text}"
    );
}

// ── diff (#270) ─────────────────────────────────────────────────────────

/// `before/` and `after/`, where a relationship under `dir` was removed.
/// `None` when the file system takes no such name.
fn trees_differing_under(label: &str, dir: &std::ffi::OsStr) -> Option<Tree> {
    let tree = Tree::new(label);
    for (side, views) in [("before", QUERY), ("after", NO_QUERY)] {
        tree.write(Path::new(side).join("api/models.py"), MODELS);
        let path = Path::new(side).join(dir).join("views.py");
        if !tree.write_non_utf8(path, views) {
            return None;
        }
    }
    Some(tree)
}

/// Neither form may call the trees the same, and both name `dir`.
fn assert_diff_is_incomplete(tree: &Tree, dir: &str, missing: &str) {
    let (text, _, code) = tree.run(&["diff", "before", "after"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("assert the same relationships"), "{text}");
    assert!(
        text.contains(&format!(
            "No architectural difference was found, but the comparison is incomplete: the \
             {missing} named above are missing from it."
        )),
        "{text}"
    );
    for side in ["Before: 1 ", "After: 1 "] {
        let note = text.lines().find(|line| line.starts_with(side));
        assert!(note.is_some_and(|n| n.contains(dir)), "{side}: {text}");
    }

    let (markdown, _, code) = tree.run(&["diff", "before", "after", "--markdown"]);
    assert_eq!(code, 0, "{markdown}");
    assert!(!markdown.contains("the same on both sides"), "{markdown}");
    assert!(
        markdown.contains("**No architectural change found, but the comparison is incomplete.**"),
        "{markdown}"
    );
    assert!(markdown.contains(&format!("`{dir}`")), "{markdown}");

    let document = tree.json(&["diff", "before", "after", "--json"]);
    assert_eq!(document["schema_version"], "1.5", "{document:#}");
    assert_eq!(document["result"]["incomplete"], true, "{document:#}");
    for side in ["before", "after"] {
        let diagnostics = &document["result"]["parsing"][side]["diagnostics"];
        assert_eq!(diagnostics[0]["file"], dir, "{document:#}");
    }
    let (_, stderr, code) = tree.run(&["diff", "before", "after", "--strict"]);
    assert_eq!(code, 7, "{stderr}");
}

#[test]
fn an_empty_diff_over_an_unlistable_directory_is_incomplete() {
    let tree = trees_differing_under("diff-unlistable", "secret".as_ref()).expect("a UTF-8 name");
    let (text, _, _) = tree.run(&["diff", "before", "after"]);
    assert!(text.contains("1 removed"), "readable, it differs: {text}");

    let Some(before) = Unlistable::deny(&tree.0.join("before/secret")) else {
        return;
    };
    let Some(after) = Unlistable::deny(&tree.0.join("after/secret")) else {
        return;
    };
    assert_diff_is_incomplete(&tree, "secret", "unlistable directories");
    drop((before, after));
}

/// Every kind present is named in the headline.
#[test]
fn an_empty_diff_names_every_kind_of_thing_it_did_not_read() {
    let tree = trees_differing_under("diff-both", "secret".as_ref()).expect("a UTF-8 name");
    tree.write("before/broken.py", [0xFF, 0xFE, 0xFF]);
    let Some(_before) = Unlistable::deny(&tree.0.join("before/secret")) else {
        return;
    };
    tree.write("after/secret/views.py", "");
    let (text, _, _) = tree.run(&["diff", "before", "after"]);
    assert!(
        text.contains("the unparsed files and unlistable directories named above are missing"),
        "{text}"
    );
}

// ── names that are not UTF-8 (#271) ─────────────────────────────────────

#[test]
fn an_empty_diff_over_a_name_that_is_not_utf_8_is_incomplete() {
    let Some(tree) = trees_differing_under("diff-name", &non_utf8("caf", "")) else {
        return;
    };
    assert_diff_is_incomplete(&tree, "caf\u{FFFD}", "paths that are not valid UTF-8");
}

/// Every command that reads a tree reports the file: a warning on stderr, a
/// diagnostic where the document has them, and exit 7 under `--strict`.
#[test]
fn a_source_file_whose_name_is_not_utf_8_reaches_every_command() {
    let tree = Tree::stack("name", MODELS.as_bytes());
    if !tree.write_non_utf8(Path::new("api").join(non_utf8("caf", "_views.py")), QUERY) {
        return;
    }
    let shown = "api/caf\u{FFFD}_views.py";

    let commands: [&[&str]; 6] = [
        &["."],
        &["match", "."],
        &["parse", "."],
        &["normalize", "."],
        &["trace", "loadOrders"],
        &["blast", "loadOrders"],
    ];
    for command in commands {
        let (text, stderr, code) = tree.run(command);
        assert_eq!(code, 0, "{command:?}: {stderr}");
        assert!(stderr.contains("WARN"), "{command:?}: {stderr}");
        assert!(text.contains(shown), "{command:?}: {text}");
        assert!(!text.contains("parsed cleanly"), "{command:?}: {text}");

        let strict: Vec<&str> = command.iter().copied().chain(["--strict"]).collect();
        let (strict_text, stderr, code) = tree.run(&strict);
        assert_eq!(code, 7, "{command:?}: {stderr}");
        assert!(!strict_text.is_empty(), "the result is still given");
        assert!(
            stderr.contains("1 file or directory name is not valid UTF-8, and --strict"),
            "{command:?}: {stderr}"
        );
    }

    let expected = serde_json::json!([{
        "file": shown,
        "severity": "warning",
        "kind": "NonUtf8Name",
        "message": "name is not valid UTF-8, so what it holds was not analysed",
    }]);
    let commands: [&[&str]; 4] = [
        &[".", "--json"],
        &["match", ".", "--json"],
        &["trace", "loadOrders", "--json"],
        &["blast", "loadOrders", "--json"],
    ];
    for command in commands {
        let document = tree.json(command);
        assert_eq!(document["diagnostics"], expected, "{command:?}");
    }
}

/// A photograph with a latin-1 name does not make a repository partial.
#[test]
fn a_name_that_is_not_utf_8_on_what_is_never_analysed_changes_nothing() {
    let tree = Tree::stack("ignored-name", MODELS.as_bytes());
    if !tree.write_non_utf8(non_utf8("photo", ".jpg"), "") {
        return;
    }
    assert!(tree.write_non_utf8(Path::new(&non_utf8("images", "")).join("a.png"), ""));
    let hidden = Path::new("node_modules").join(non_utf8("lib", ".ts"));
    assert!(tree.write_non_utf8(hidden, ""));

    let (text, stderr, code) = tree.run(&[".", "--strict"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(
        text.contains("none — every analysed file parsed cleanly"),
        "{text}"
    );
    let (text, _, _) = tree.run(&["diff", ".", "."]);
    assert!(text.contains("assert the same relationships"), "{text}");
}

/// With nothing else to read, the error says there was something.
#[test]
fn a_tree_whose_only_source_has_such_a_name_says_so() {
    let tree = Tree::new("only-name");
    if !tree.write_non_utf8(non_utf8("caf", ".py"), QUERY) {
        return;
    }
    for args in [&["."][..], &["parse", "."]] {
        let (_, stderr, code) = tree.run(args);
        assert_eq!(code, 3, "{args:?}: {stderr}");
        assert!(
            stderr.contains("Not read: 1 file or directory name"),
            "{stderr}"
        );
    }
}

/// The summary lists five diagnostics. A directory or name that was not read
/// is still counted when parse diagnostics fill the list.
#[test]
fn the_summary_counts_what_its_diagnostic_list_does_not_reach() {
    let tree = Tree::stack("many", MODELS.as_bytes());
    for index in 0..6 {
        tree.write(format!("a{index}.py"), "def broken(:\n    pass\n");
    }
    tree.write("zdata/PG_VERSION", "16\n");
    let Some(_locked) = Unlistable::deny(&tree.0.join("zdata")) else {
        return;
    };
    let (text, _, _) = tree.run(&["."]);
    assert!(
        text.contains("0 file(s) could not be parsed; 1 directory could not be listed"),
        "{text}"
    );
    // The full list the summary points to has it.
    let (text, _, _) = tree.run(&["parse", "."]);
    assert!(
        text.contains("Not read       1 directory could not be listed (zdata)"),
        "{text}"
    );
}

// ── a subcommand name after an option (#269) ────────────────────────────

#[test]
fn a_subcommand_after_an_option_is_a_usage_error_with_an_empty_stdout() {
    let tree = Tree::stack("usage", MODELS.as_bytes());
    // A directory of that name does not turn the mistake into an analysis.
    tree.write("version/a.py", "x = 1\n");
    for args in [
        &["--json", "version"][..],
        &["--json", "help"],
        &["--json", "trace"],
        &["--strict", "version"],
        &["-v", "parse"],
        &["--json", "--strict", "version"],
    ] {
        let (stdout, stderr, code) = tree.run(args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
        assert_eq!(stdout, "", "{args:?}");
        assert!(stderr.contains("must come before any option"), "{stderr}");
    }
    for args in [
        &["--json", "./version"][..],
        &["--json", "version/"],
        &["--json", "--", "version"],
    ] {
        let document = tree.json(args);
        assert_eq!(document["command"], "summary", "{args:?}");
        assert_eq!(document["summary"]["files"], 1, "{args:?}");
    }
    let (stdout, _, code) = tree.run(&["version", "--json"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("spec_version"), "{stdout}");
    let (_, _, code) = tree.run(&["help"]);
    assert_eq!(code, 0);
}
