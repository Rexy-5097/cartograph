//! What the commands say about something they do not show. Each test runs the
//! reproduction of the issue it names.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

/// A tree under the system temporary directory, removed when dropped.
struct Tree(PathBuf);

impl Tree {
    fn new(label: &str, files: &[(&str, &str)]) -> Self {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let number = MADE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir()
            .join("cartograph-cli-missing")
            .join(format!("{label}-{}-{number}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self(root);
        for (path, contents) in files {
            tree.write(path, contents);
        }
        tree
    }

    fn write(&self, relative: impl AsRef<Path>, contents: &str) {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("fixture directory");
        std::fs::write(path, contents).expect("fixture file");
    }

    /// Runs the binary inside the tree: stdout, stderr and exit code.
    fn run(&self, args: &[&str]) -> (String, String, i32) {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .expect("binary runs");
        (
            String::from_utf8(output.stdout).expect("UTF-8"),
            String::from_utf8(output.stderr).expect("UTF-8"),
            output.status.code().expect("an exit code"),
        )
    }

    /// Stdout with every run of white space as one space, so a sentence can
    /// be looked for wherever its lines break.
    fn text(&self, args: &[&str]) -> String {
        let (stdout, stderr, code) = self.run(args);
        assert_eq!(code, 0, "{args:?}: {stderr}");
        one_line(&stdout)
    }

    fn hint(&self, args: &[&str]) -> String {
        let (_, stderr, code) = self.run(args);
        assert_eq!(code, 5, "{args:?}: {stderr}");
        one_line(&stderr)
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.run(args).0).expect("a JSON document")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const SQLALCHEMY_ORDER: &str = "from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column\n\n\
     class Base(DeclarativeBase): pass\n\n\
     class Order(Base):\n    __tablename__ = \"orders\"\n    \
     id: Mapped[int] = mapped_column(primary_key=True)\n";
const DJANGO_ORDER: &str = "from django.db import models\n\n\
     class Order(models.Model):\n    number = models.CharField(max_length=20)\n    \
     class Meta:\n        db_table = \"orders\"\n";
const CLIENT: &str = "export const listOrders = () => fetch(\"/api/orders\");\n";

// ── an empty result is not a finding (#299) ─────────────────────────────

/// The handler is given its model by a dependency, a form no extractor reads,
/// so there is neither an edge nor a refusal.
fn unread_form() -> Tree {
    Tree::new(
        "unread-form",
        &[
            (
                "main.py",
                "from fastapi import Depends, FastAPI\nfrom models import Order\n\
                 app = FastAPI()\n\n@app.get(\"/api/orders\")\n\
                 def list_orders(rows=Depends(lambda session: session.all(Order))):\n    \
                 return rows\n",
            ),
            ("models.py", SQLALCHEMY_ORDER),
            ("web.ts", CLIENT),
        ],
    )
}

#[test]
fn a_blast_that_finds_nothing_does_not_say_nothing_depends_on_it() {
    let tree = unread_form();
    let text = tree.text(&["blast", "Order"]);
    assert!(text.contains("no dependent was found"), "{text}");
    assert!(text.contains("does not prove it is unused"), "{text}");
    assert!(text.contains("What an empty result means"), "{text}");
    assert!(!text.contains("nothing depends on it"), "{text}");
    assert!(!text.contains("that is an answer"), "{text}");
}

#[test]
fn a_trace_that_meets_no_table_does_not_say_the_missing_hop_was_refused() {
    let tree = unread_form();
    let text = tree.text(&["trace", "listOrders"]);
    assert!(
        text.contains(
            "No database table was reached. Every hop shown is an edge the resolver produced. A \
             hop that is missing was refused, or is written in a form Cartograph does not read."
        ),
        "{text}"
    );
    assert!(!text.contains("not hidden"), "{text}");
}

#[test]
fn a_trace_from_a_table_says_which_command_answers() {
    let text = unread_form().text(&["trace", "orders"]);
    assert!(text.contains("a table uses nothing"), "{text}");
    assert!(text.contains("run `cartograph blast` on it"), "{text}");
    assert!(!text.contains("No database table"), "{text}");
}

/// The section the empty blast names must be there.
#[test]
fn the_reference_has_the_section_an_empty_blast_names() {
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/development/cli.md");
    let text = std::fs::read_to_string(reference).expect("the CLI reference");
    assert!(text.contains("\n### What an empty result means\n"));
}

// ── a model refused for its name (#302) ─────────────────────────────────

fn two_categories() -> Tree {
    let model = |table: &str| {
        format!(
            "from django.db import models\n\nclass Category(models.Model):\n    \
             class Meta:\n        db_table = \"{table}\"\n"
        )
    };
    Tree::new(
        "categories",
        &[
            ("blog/models.py", &model("blog_category")),
            ("shop/models.py", &model("shop_category")),
            (
                "shop/views.py",
                "from shop.models import Category\n\ndef categories(request):\n    \
                 return Category.objects.all()\n",
            ),
        ],
    )
}

#[test]
fn the_summary_counts_a_model_name_two_classes_share() {
    let tree = two_categories();
    let text = tree.text(&["."]);
    assert!(
        text.contains("ambiguous models 1 names claimed by more than one class"),
        "{text}"
    );
    assert!(
        text.contains("cartograph match . why the refusal happened"),
        "{text}"
    );
    let document = tree.json(&[".", "--json"]);
    assert_eq!(document["summary"]["orm_ambiguous"], 1);
    assert_eq!(document["summary"]["ambiguous"], 0, "client calls only");

    // The answer the summary points to names the classes.
    let text = tree.text(&["match", "."]);
    assert!(
        text.contains("Category: blog/models.py:3, shop/models.py:3"),
        "{text}"
    );
}

#[test]
fn a_refused_model_is_not_called_missing() {
    let tree = two_categories();
    for command in ["trace", "blast"] {
        let hint = tree.hint(&[command, "Category"]);
        assert!(
            hint.contains(
                "`Category` was refused: 2 model classes have this name, so none of them is in \
                 the graph (blog/models.py:3, shop/models.py:3)"
            ),
            "{hint}"
        );
    }
}

// ── source in a language that is not read (#303) ────────────────────────

fn javascript_front_end() -> Tree {
    Tree::new(
        "javascript",
        &[
            (
                "main.py",
                "from fastapi import FastAPI\nfrom models import Order\napp = FastAPI()\n\n\
                 @app.post(\"/api/orders\")\ndef create_order(session):\n    \
                 session.add(Order())\n",
            ),
            ("models.py", SQLALCHEMY_ORDER),
            (
                "src/App.jsx",
                "export const App = () => { fetch(\"/api/orders\"); return <p/>; };\n",
            ),
            (
                "src/Page.vue",
                "<script setup>\nfetch(\"/api/orders\");\n</script>\n",
            ),
            (
                "src/util.js",
                "export const load = () => fetch(\"/api/orders\");\n",
            ),
            // None of these is source of the project's own.
            ("vite.config.js", "export default {};\n"),
            ("static/jquery.min.js", "!function(){}();\n"),
            ("vendor/chart.js", "export {};\n"),
            ("node_modules/x/index.js", "module.exports = 1;\n"),
        ],
    )
}

const NOT_READ: &str = "1 .js, 1 .jsx, 1 .vue (language not supported)";

#[test]
fn files_in_an_unread_language_are_counted_wherever_a_result_may_lack_them() {
    let tree = javascript_front_end();
    for args in [
        &["."][..],
        &["match", "."],
        &["symbols"],
        &["trace", "create_order"],
        &["blast", "create_order"],
    ] {
        let text = tree.text(args);
        assert!(text.contains(NOT_READ), "{args:?}: {text}");
        assert!(text.to_lowercase().contains("not read"), "{args:?}: {text}");
    }
    let hint = tree.hint(&["trace", "load"]);
    assert!(hint.contains(NOT_READ), "{hint}");

    let expected = serde_json::json!({ "js": 1, "jsx": 1, "vue": 1 });
    for args in [
        &[".", "--json"][..],
        &["trace", "create_order", "--json"],
        &["blast", "create_order", "--json"],
    ] {
        let document = tree.json(args);
        assert_eq!(document["summary"]["unsupported_files"], expected);
        assert_eq!(document["schema_version"], "1.6", "{args:?}");
    }
}

/// `match --json` is the benchmark's frozen input, and an unread language is
/// not a failed read.
#[test]
fn an_unread_language_changes_neither_the_match_document_nor_strict() {
    let tree = javascript_front_end();
    let document = tree.json(&["match", ".", "--json"]);
    assert_eq!(document["schema_version"], "1.3");
    assert!(!document.to_string().contains("unsupported_files"));

    let (_, stderr, code) = tree.run(&[".", "--strict"]);
    assert_eq!(code, 0, "{stderr}");
}

#[test]
fn a_tree_with_nothing_cartograph_reads_says_what_it_holds() {
    let tree = Tree::new("only-go", &[("cmd/main.go", "package main\n")]);
    let (_, stderr, code) = tree.run(&["."]);
    assert_ne!(code, 0);
    assert!(
        one_line(&stderr).contains("1 .go (language not supported)"),
        "{stderr}"
    );
}

/// `--exclude-tests` can empty the list. That is not "nothing was proved".
#[test]
fn an_emptied_list_says_what_emptied_it() {
    let tree = Tree::new(
        "only-tests",
        &[
            (
                "tests/app.py",
                "from flask import Flask\napp = Flask(__name__)\n\n@app.get('/api/orders')\ndef x():\n    return []\n",
            ),
            ("tests/web.test.ts", CLIENT),
        ],
    );
    assert!(tree.text(&["symbols"]).contains("FUNCTION (2)"));
    let text = tree.text(&["symbols", "--exclude-tests"]);
    assert!(text.contains("without what test paths assert"), "{text}");
    assert!(!text.contains("proved no relationship"), "{text}");
    assert!(text.contains("Tests excluded: left out 1"), "{text}");
}

// ── no back end was found (#304) ────────────────────────────────────────

const NO_ROUTES: &str = "No backend routes were found. Cartograph reads FastAPI, Flask and Django \
     routes, but not Django REST Framework routers. If the back end is in another folder, run it on \
     the folder that holds both.";

#[test]
fn client_calls_without_any_backend_route_are_explained_once() {
    let tree = Tree::new(
        "express",
        &[
            (
                "server.ts",
                "import express from \"express\";\nconst app = express();\n\
                 app.get(\"/api/orders\", (req, res) => res.json([]));\n",
            ),
            ("web.ts", CLIENT),
        ],
    );
    for args in [&["."][..], &["match", "."]] {
        let text = tree.text(args);
        assert_eq!(text.matches(NO_ROUTES).count(), 1, "{args:?}: {text}");
    }
    let hint = tree.hint(&["trace", "listOrders"]);
    assert!(hint.contains("No backend routes were found"), "{hint}");

    // One route anywhere, and an unmatched call is about the route.
    tree.write(
        "api.py",
        "from flask import Flask\napp = Flask(__name__)\n\n@app.get('/x')\ndef x():\n    return []\n",
    );
    for args in [&["."][..], &["match", "."]] {
        let text = tree.text(args);
        assert!(!text.contains("No backend routes"), "{args:?}: {text}");
    }
}

// ── the names there are to ask about (#305) ─────────────────────────────

fn shop() -> Tree {
    Tree::new(
        "shop",
        &[
            (
                "main.py",
                "from fastapi import FastAPI\nfrom models import Order\napp = FastAPI()\n\n\
                 @app.get(\"/api/orders\")\ndef list_orders(): return Order.objects.all()\n\n\
                 def unused(): return 1\n",
            ),
            ("models.py", DJANGO_ORDER),
            ("web.ts", CLIENT),
        ],
    )
}

#[test]
fn symbols_lists_every_name_in_the_graph_by_kind() {
    let tree = shop();
    let (text, _, code) = tree.run(&["symbols"]);
    assert_eq!(code, 0);
    assert!(
        text.starts_with(
            "CLASS (1)\n  Order  models.py:3\n\n\
             FUNCTION (2)\n  listOrders   web.ts:1\n  list_orders  main.py:5\n\n\
             TABLE (1)\n  orders\n\n4 symbols in the graph."
        ),
        "{text}"
    );

    let text = tree.text(&["symbols", ".", "--kind", "table"]);
    assert!(text.starts_with("TABLE (1) orders 1 symbol in"), "{text}");
    let text = tree.text(&["symbols", "--kind", "route"]);
    assert!(text.starts_with("No route is in the graph."), "{text}");
    let (_, stderr, code) = tree.run(&["symbols", "--kind", "tables"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("table"), "{stderr}");
}

/// The list is only useful if each name in it can be used as it stands.
#[test]
fn every_query_symbols_offers_selects_its_symbol() {
    let tree = shop();
    // The table and its class share a name, and so do two functions.
    tree.write(
        "crm/models.py",
        &DJANGO_ORDER
            .replace("Order", "Customer")
            .replace("orders", "Customer"),
    );
    tree.write("admin/web.ts", CLIENT);
    let document = tree.json(&["symbols", "--json"]);
    let symbols = document["result"]["symbols"].as_array().expect("a list");
    let queries: Vec<&str> = symbols
        .iter()
        .map(|symbol| symbol["query"].as_str().expect("a query"))
        .collect();
    assert_eq!(
        queries,
        [
            "crm/models.py:Customer",
            "Order",
            "admin/web.ts:listOrders",
            "web.ts:listOrders",
            "list_orders",
            "table:Customer",
            "orders",
        ]
    );
}

#[test]
fn the_summary_suggests_commands_that_work_as_printed() {
    let tree = shop();
    let text = tree.text(&["."]);
    assert!(
        text.contains("cartograph trace listOrders follow"),
        "{text}"
    );
    assert!(text.contains("cartograph blast orders what"), "{text}");
    assert!(text.contains("cartograph symbols . every"), "{text}");
    assert!(tree.text(&["trace", "listOrders"]).contains("table"));
    assert!(tree.text(&["blast", "orders"]).contains("depend on it"));

    // Another folder is repeated in each command; an absolute path is not.
    let parent = Tree(tree.0.join("nested"));
    parent.write("app/web.ts", CLIENT);
    parent.write(
        "app/main.py",
        &std::fs::read_to_string(tree.0.join("main.py")).expect("read"),
    );
    parent.write("app/models.py", DJANGO_ORDER);
    let text = parent.text(&["app"]);
    assert!(
        text.contains("cartograph trace listOrders --path app follow"),
        "{text}"
    );
    assert!(text.contains("cartograph symbols app every"), "{text}");
    let text = parent.text(&[parent.0.join("app").to_str().expect("UTF-8")]);
    assert!(
        text.contains("cartograph trace listOrders --path <path> follow"),
        "{text}"
    );
}

#[test]
fn a_name_that_is_not_in_the_graph_leads_to_the_list() {
    let tree = shop();
    for command in ["trace", "blast"] {
        let hint = tree.hint(&[command, "nosuch"]);
        assert!(
            hint.contains("`cartograph symbols .` lists every symbol in it"),
            "{hint}"
        );
        assert!(!hint.contains("declared in the source"), "{hint}");

        let hint = tree.hint(&[command, "unused"]);
        assert!(
            hint.contains(
                "`unused` is declared in the source (main.py:8), but no relationship in this \
                 analysis touches it. `cartograph symbols .` lists every symbol in it"
            ),
            "{hint}"
        );
    }
}
