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

/// A directory named `migrations` is never read (#343). The text says so, also
/// where a name was not found; the documents do not change.
#[test]
fn directories_named_migrations_are_named_in_text_only() {
    let files = [
        (
            "main.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get('/api/orders')\n\
             def orders():\n    return []\n",
        ),
        ("web/orders.ts", CLIENT),
    ];
    let line = "2 directories named migrations not analysed: shop/migrations, web/migrations; \
                nothing in a directory of that name is read";
    let tree = Tree::new("generated", &files);
    let commands: [&[&str]; 3] = [&["."], &["match", "."], &["blast", "orders"]];
    let before = commands.map(|args| tree.text(args));
    let hint = tree.hint(&["trace", "load"]);
    let document = || {
        let mut document = tree.json(&["match", ".", "--json"]);
        document["elapsed_ms"] = Value::Null;
        document
    };
    let document_before = document();
    for text in before.iter().chain([&hint]) {
        assert!(!text.contains("migrations"), "{text}");
    }

    // One that holds nothing Cartograph reads is not worth a word.
    tree.write("prisma/migrations/1/migration.sql", "select 1;\n");
    assert_eq!(tree.hint(&["trace", "load"]), hint);

    tree.write("shop/migrations/0001_initial.py", "x = 1\n");
    tree.write("web/migrations/list.ts", "fetch('/api/orders');\n");
    for args in &commands[..2] {
        let text = tree.text(args);
        assert_eq!(text.matches(line).count(), 1, "{args:?}: {text}");
    }
    assert_eq!(tree.text(commands[2]), before[2]);
    let hint = tree.hint(&["trace", "load"]);
    assert!(hint.contains(&format!("Skipped: {line}")), "{hint}");
    assert_eq!(document(), document_before);
}

#[test]
fn a_tree_whose_only_source_is_under_migrations_says_so() {
    let tree = Tree::new("only-migrations", &[("web/migrations/list.ts", CLIENT)]);
    let (_, stderr, code) = tree.run(&["."]);
    assert_ne!(code, 0);
    assert!(
        one_line(&stderr).contains(
            "Also skipped: 1 directory named migrations not analysed: web/migrations; nothing \
             in a directory of that name is read."
        ),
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
             FUNCTION (2)\n  listOrders   web.ts:1\n  list_orders  main.py:6\n\n\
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

// ── Requests that were refused (#317) ───────────────────────────────────

const HANDLERS: &str = "from fastapi import FastAPI\nfrom models import Order\napp = FastAPI()\n\n\
    @app.get('/api/orders')\ndef list_orders(session):\n    return session.query(Order).all()\n\n\
    @app.post('/api/orders')\ndef create_order(session):\n    return Order()\n\n\
    @app.get('/api/health')\ndef health(): return 'ok'\n";
const ORDERS: &str = "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase): pass\n\
    class Order(Base):\n    __tablename__ = 'orders'\n";
const SETTING: &str = "import axios from 'axios';\n\
    export const api = axios.create({ baseURL: import.meta.env.VITE_API_URL });\n";
const LITERAL: &str = "import axios from 'axios';\n\
    export const api = axios.create({ baseURL: '/api' });\n";
const CALLER: &str = "import { api } from './client';\n\
    export const loadOrders = () => api.get('/orders');\n";

fn a_client(base: &str) -> Vec<(&'static str, String)> {
    vec![
        ("main.py", HANDLERS.to_owned()),
        ("models.py", ORDERS.to_owned()),
        ("web/client.ts", base.to_owned()),
        ("web/orders.ts", CALLER.to_owned()),
    ]
}

fn tree_of(label: &str, files: &[(&str, String)]) -> Tree {
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    Tree::new(label, &files)
}

#[test]
fn blast_lists_the_refused_requests_that_may_reach_an_endpoint() {
    let tree = tree_of("refused", &a_client(SETTING));
    let line = "web/orders.ts:2 GET /{*}/orders [unsupported, ClientPrefixUnresolved]";
    let text = tree.text(&["blast", "list_orders"]);
    assert!(
        text.contains("no dependent was proved, but it may be in use")
            && text.contains("1 request was refused, and may reach list_orders:")
            && text.contains(line)
            && !text.contains("neither shown nor counted"),
        "{text}"
    );
    // And under a result that is not empty, for what the target is used by.
    let text = tree.text(&["blast", "orders"]);
    assert!(
        text.contains("list_orders OrmAccess") && text.contains(line),
        "{text}"
    );
    // A `POST` route is not one a `GET` may reach.
    let text = tree.text(&["blast", "create_order"]);
    assert!(
        text.contains("no dependent was found") && !text.contains("refused, and may reach"),
        "{text}"
    );
    // One that is in no relationship is not in the graph, and says as much.
    let hint = tree.hint(&["blast", "health"]);
    assert!(!hint.contains("refused request"), "{hint}");

    let document = tree.json(&["blast", "list_orders", "--json"]);
    assert_eq!(document["schema_version"], "1.7");
    assert_eq!(
        document["result"]["refused"],
        serde_json::json!([{
            "file": "web/orders.ts", "line": 2, "observation": "GET /{*}/orders",
            "status": "unsupported", "reason": "ClientPrefixUnresolved",
            "may_reach": ["list_orders"]
        }])
    );
    let linked = tree_of("linked", &a_client(LITERAL));
    let document = linked.json(&["blast", "list_orders", "--json"]);
    assert_eq!(document["schema_version"], "1.3");
    assert!(document["result"].get("refused").is_none());
}

#[test]
fn a_handler_that_only_a_refused_request_may_reach_says_so_when_it_is_not_found() {
    let server = "from fastapi import FastAPI\napp = FastAPI()\n\n\
                  @app.get('/api/orders')\ndef list_orders(): return []\n";
    let mut files = a_client(SETTING);
    files[0].1 = server.to_owned();
    let hint = tree_of("absent", &files).hint(&["blast", "list_orders"]);
    assert!(
        hint.contains("a refused request may reach it (web/orders.ts:2)"),
        "{hint}"
    );
}

/// Which refused requests fit a route: what is known of the path ends it.
#[test]
fn only_a_request_whose_known_path_fits_may_reach_a_route() {
    for (request, reaches) in [
        ("fetch(`${BASE}/orders`)", true),
        ("fetch(`${BASE}/api/orders`)", true),
        ("fetch(`${BASE}/v2/orders`)", false),
        ("fetch(`${BASE}/customers`)", false),
        ("fetch(`${BASE}/api/orders/${id}`)", false),
        ("fetch(`${BASE}/${id}`)", false),
        ("fetch('http://localhost:8000/api/orders')", true),
        ("fetch('http://10.0.0.5/api/orders')", true),
        ("fetch('http://backend:8000/api/orders')", true),
        ("fetch('http://localhost:8000/v2/api/orders')", false),
        // Another company's server is not the project's own.
        ("fetch('https://example.com/api/orders')", false),
        // Relative to the page that sends it.
        ("fetch('api/orders')", true),
        ("fetch('../api/orders')", true),
        ("fetch('orders')", true),
        ("fetch('customers')", false),
        ("fetch(build(id))", false),
        ("analytics.track({ url: '/api/orders' })", true),
    ] {
        let mut files = a_client(LITERAL);
        files[3].1 = format!(
            "import {{ BASE }} from './env';\nexport const load = (id: string) => {request};\n"
        );
        let document = tree_of("fits", &files).json(&["blast", "list_orders", "--json"]);
        let refused = document["result"]["refused"].as_array().map_or(0, Vec::len);
        assert_eq!(refused, usize::from(reaches), "{request}: {document:#}");
    }
}

// ── Django REST Framework routers (#320) ─────────────────────────────────

#[test]
fn a_rest_framework_router_is_said_not_to_be_read_beside_other_routes() {
    let urls = "from django.urls import include, path\n\
                from rest_framework.routers import DefaultRouter\n\
                from views import OrderViewSet, health\n\n\
                router = DefaultRouter()\nrouter.register('orders', OrderViewSet)\n\
                urlpatterns = [path('api/', include(router.urls)), path('health/', health)]\n";
    let views = "from rest_framework.viewsets import ModelViewSet\n\
                 from models import Order\n\n\
                 class OrderViewSet(ModelViewSet):\n    queryset = Order.objects.all()\n\n\
                 def health(request): return Order.objects.count()\n";
    let models = "from django.db import models\n\nclass Order(models.Model):\n    \
                  class Meta:\n        db_table = 'orders'\n";
    let client = "export const load = () => fetch('/api/orders/');\n";
    let files = [
        ("urls.py", urls),
        ("views.py", views),
        ("models.py", models),
        ("web/api.ts", client),
    ];
    let tree = Tree::new("routers", &files);
    let said = "Not read: 1 view set registered on a Django REST Framework router (urls.py:6).";
    for args in [
        &["."][..],
        &["match", "."],
        &["blast", "orders"],
        &["trace", "health"],
    ] {
        let text = tree.text(args);
        assert!(text.contains(said), "{args:?}: {text}");
    }
    for args in [
        &[".", "--json"][..],
        &["blast", "orders", "--json"],
        &["symbols", ".", "--json"],
    ] {
        let document = tree.json(args);
        assert_eq!(document["schema_version"], "1.7", "{args:?}");
        assert_eq!(document["summary"]["unread_routers"], 1, "{args:?}");
    }
    // Another registry is no router, and neither is another framework's.
    let admin = "from django.contrib import admin\nfrom rest_framework import serializers\n\
                 from models import Order\nadmin.site.register(Order)\n";
    let other = "from bot import router\nrouter.register('orders', print)\n";
    let tree = Tree::new("admin", &[("admin.py", admin), ("models.py", models)]);
    assert!(!tree.text(&["."]).contains("REST Framework router ("));
    let tree = Tree::new("bot", &[("bot_main.py", other), ("models.py", models)]);
    assert!(!tree.text(&["."]).contains("REST Framework router ("));
}

// ── What a later tree may still have (#322) ──────────────────────────────

#[test]
fn diff_sets_apart_what_the_later_tree_may_still_have() {
    let before = a_client(LITERAL);
    let change = |index: usize, text: String| {
        let mut files = a_client(LITERAL);
        files[index].1 = text;
        files
    };
    let mut two_models = a_client(LITERAL);
    two_models.push(("old/models.py", ORDERS.to_owned()));
    let half = HANDLERS.replace("def create_order(session):", "def create_order(session:");
    for (label, after, reason, detail, removed) in [
        (
            "setting",
            change(2, SETTING.to_owned()),
            "refused-request",
            "the request was refused: web/orders.ts:2 GET /{*}/orders",
            1,
        ),
        (
            "model",
            two_models,
            "refused-model",
            "2 model classes are called `Order`",
            3,
        ),
        (
            "half",
            change(0, half),
            "syntax-errors",
            "main.py has a new syntax error",
            0,
        ),
    ] {
        let root = Tree::new(label, &[]);
        for (side, files) in [("before", &before), ("after", &after)] {
            for (path, text) in files {
                root.write(format!("{side}/{path}"), text);
            }
        }
        let text = root.text(&["diff", "before", "after"]);
        assert!(
            text.contains("no longer proved")
                && text.contains("NO LONGER PROVED")
                && text.contains(detail)
                && !text.contains("REMOVED"),
            "{label}: {text}"
        );
        let markdown = root.text(&["diff", "before", "after", "--markdown"]);
        assert!(
            markdown.contains("### No longer proved (") && !markdown.contains("### Removed"),
            "{label}: {markdown}"
        );
        let document = root.json(&["diff", "before", "after", "--json"]);
        assert_eq!(document["schema_version"], "1.7", "{label}");
        let gone = document["result"]["removed"].as_array().expect("removed");
        assert!(removed == 0 || gone.len() == removed, "{label}: {gone:#?}");
        for entry in gone {
            assert_eq!(entry["unproved"]["reason"], reason, "{label}: {entry:#}");
        }
    }
}

/// The same for a method, whose node has the name of its class too (#301).
#[test]
fn diff_sets_apart_what_a_method_may_still_do() {
    let repository = "from models import Order\n\n\nclass Repo:\n    def load(self, session):\n        return session.query(Order).all()\n\n\nclass Other:\n    def load(self, session):\n        return []\n";
    let gone = repository.replace("session.query(Order).all()", "[]");
    for (label, after, unproved) in [("still", repository, true), ("gone", &gone, false)] {
        let root = Tree::new(label, &[]);
        for (side, repository) in [("before", repository), ("after", after)] {
            root.write(format!("{side}/repository.py"), repository);
            root.write(format!("{side}/models.py"), ORDERS);
        }
        root.write("after/old/models.py", ORDERS);
        let document = root.json(&["diff", "before", "after", "--json"]);
        let removed = document["result"]["removed"].as_array().expect("removed");
        let mut of_the_method = removed.iter().filter(|entry| {
            let source = entry["source"].as_str().expect("a source");
            source.starts_with("function|Repo.load|")
        });
        let entry = of_the_method.next().expect("the access is gone");
        assert!(of_the_method.next().is_none(), "{label}: {removed:#?}");
        assert_eq!(entry.get("unproved").is_some(), unproved, "{entry:#}");
    }
}

#[test]
fn diff_calls_removed_what_the_later_tree_does_not_have() {
    let root = Tree::new("gone", &[]);
    // A syntax error that both trees have explains nothing.
    let broken = format!("{HANDLERS}\ndef unfinished(:\n");
    for (side, call) in [("before", "api.get('/orders')"), ("after", "null")] {
        for (path, text) in a_client(LITERAL) {
            root.write(format!("{side}/{path}"), &text);
        }
        root.write(format!("{side}/main.py"), &broken);
        let caller = CALLER.replace("api.get('/orders')", call);
        root.write(format!("{side}/web/orders.ts"), &caller);
    }
    let text = root.text(&["diff", "before", "after"]);
    assert!(
        text.contains("0 added, 1 removed, 0 changed")
            && text.contains("REMOVED - loadOrders")
            && !text.contains("PROVED"),
        "{text}"
    );
    let document = root.json(&["diff", "before", "after", "--json"]);
    assert!(document["result"]["removed"][0].get("unproved").is_none());
}

/// What may stand in for a relationship has to be new, and what asked for it
/// has to be there still: anything else was removed.
#[test]
fn diff_excuses_no_removal_without_a_sign_that_the_code_is_there() {
    const PARTNER: &str = "fetch('http://localhost:9000/api/orders')";
    const TRACK: &str = "analytics.track({ url: '/api/orders' })";
    let caller = |calls: &str| format!("export const load = () => {{ {calls}; }};\n");
    let with = |index: usize, text: String| {
        let mut files = a_client(LITERAL);
        files[index].1 = text;
        files
    };
    let sends = |calls: &str| with(3, caller(calls));
    let deleted = HANDLERS.replace("return session.query(Order).all()", "return []");
    let broken = |text: &str| format!("{text}\ndef unfinished(:\n");
    let rival = |mut files: Vec<(&'static str, String)>| {
        files.push(("old/models.py", ORDERS.to_owned()));
        files
    };
    let call = "fetch('/api/orders')";
    for (label, before, after, gone, kept) in [
        // The refused request was there before, beside the one deleted.
        (
            "beside",
            sends(&format!("{call}; {TRACK}")),
            sends(TRACK),
            "load",
            None,
        ),
        (
            "partner",
            sends(&format!("{call}; {PARTNER}")),
            sends(PARTNER),
            "load",
            None,
        ),
        // Another company's request in place of the project's own.
        (
            "vendor",
            sends(call),
            sends("fetch('https://api.stripe.com/api/orders')"),
            "load",
            None,
        ),
        // The query is gone, whatever became of the model.
        (
            "query",
            a_client(LITERAL),
            rival(with(0, deleted.clone())),
            "list_orders",
            Some("create_order"),
        ),
        // The file has a syntax error, and what is not in it is gone.
        (
            "caller",
            sends(call),
            {
                let mut files = sends("null");
                files[0].1 = broken(HANDLERS);
                files
            },
            "load",
            None,
        ),
    ] {
        let root = Tree::new(label, &[]);
        for (side, files) in [("before", &before), ("after", &after)] {
            for (path, text) in files {
                root.write(format!("{side}/{path}"), text);
            }
        }
        let document = root.json(&["diff", "before", "after", "--json"]);
        let removed = document["result"]["removed"].as_array().expect("removed");
        let of = |name: &str| {
            removed
                .iter()
                .filter(|entry| {
                    let source = entry["source"].as_str().expect("a source");
                    source.starts_with(&format!("function|{name}|"))
                })
                .collect::<Vec<_>>()
        };
        assert!(!of(gone).is_empty(), "{label}: {removed:#?}");
        for entry in of(gone) {
            assert!(entry.get("unproved").is_none(), "{label}: {entry:#}");
        }
        if let Some(kept) = kept {
            assert!(!of(kept).is_empty(), "{label}: {removed:#?}");
            for entry in of(kept) {
                assert_eq!(entry["unproved"]["reason"], "refused-model", "{label}");
            }
        }
    }
}

/// A file that had a syntax error can have another.
#[test]
fn diff_sees_a_new_syntax_error_beside_an_old_one() {
    let old = format!("x = = 1\n{HANDLERS}");
    let root = Tree::new("twice", &[]);
    for (side, main) in [
        ("before", old.clone()),
        (
            "after",
            old.replace("list_orders(session):", "list_orders(session:"),
        ),
    ] {
        for (path, text) in a_client(LITERAL) {
            root.write(format!("{side}/{path}"), &text);
        }
        root.write(format!("{side}/main.py"), &main);
    }
    let text = root.text(&["diff", "before", "after"]);
    assert!(text.contains("main.py has a new syntax error"), "{text}");
    assert!(!text.contains("REMOVED"), "{text}");
}

#[test]
fn blast_finds_requests_to_wildcard_routes_and_class_based_views() {
    let wildcard = "from fastapi import FastAPI\nfrom models import Order\napp = FastAPI()\n\n\
                    @app.get('/files/{name:path}')\ndef serve(session):\n    \
                    return session.query(Order).all()\n";
    for (request, reaches) in [
        ("fetch(`${BASE}/files/a/b.png`)", true),
        ("fetch(`${BASE}/v2/files/a.png`)", false),
        ("fetch(`${BASE}/files`)", false),
        ("fetch('http://localhost/files/a.png')", true),
        ("fetch('http://localhost/other/a.png')", false),
    ] {
        let mut files = a_client(LITERAL);
        files[0].1 = wildcard.to_owned();
        files[3].1 =
            format!("import {{ BASE }} from './env';\nexport const load = () => {request};\n");
        let document = tree_of("wildcard", &files).json(&["blast", "serve", "--json"]);
        let refused = document["result"]["refused"].as_array().map_or(0, Vec::len);
        assert_eq!(refused, usize::from(reaches), "{request}: {document:#}");
    }

    let tree = Tree::new(
        "view",
        &[
            (
                "urls.py",
                "from django.urls import path\nfrom views import OrderView\n\n\
                 urlpatterns = [path('api/orders/', OrderView.as_view())]\n",
            ),
            (
                "views.py",
                "from django.views import View\nfrom models import Order\n\n\
                 class OrderView(View):\n    def get(self, request):\n        \
                 return Order.objects.all()\n",
            ),
            (
                "models.py",
                "from django.db import models\n\nclass Order(models.Model):\n    \
                 class Meta:\n        db_table = 'orders'\n",
            ),
            (
                "web.ts",
                "export const load = () => fetch(`${process.env.API}/api/orders/`);\n",
            ),
        ],
    );
    let text = tree.text(&["blast", "get"]);
    assert!(
        text.contains("1 request was refused, and may reach OrderView: web.ts:1"),
        "{text}"
    );
}

/// An empty answer says when other requests were refused, and where they are.
#[test]
fn an_empty_blast_says_how_many_requests_were_refused() {
    let mut files = a_client(LITERAL);
    files[3].1 = "export const load = (url: string) => fetch(url);\n".to_owned();
    let tree = tree_of("elsewhere", &files);
    let text = tree.text(&["blast", "list_orders"]);
    assert!(
        text.contains(
            "1 request in this project was refused, and is not known to fit it: \
             `cartograph match` lists them."
        ),
        "{text}"
    );
}

#[test]
fn a_router_is_found_where_it_is_made() {
    let views = ("views.py", "class OrderViewSet: pass\n");
    let made = "from rest_framework.routers import DefaultRouter\napi = DefaultRouter()\n";
    let urls = "from config.api import api\nfrom views import OrderViewSet\n\
                api.register('orders', OrderViewSet)\nurlpatterns = api.urls\n";
    let own = "from rest_framework.routers import SimpleRouter\n\
               class OwnRouter(SimpleRouter): pass\n";
    let of_own = "from config.own import OwnRouter\nfrom views import OrderViewSet\n\
                  api = OwnRouter()\napi.register('orders', OrderViewSet)\n";
    let at_once = "from rest_framework import routers\nfrom views import OrderViewSet\n\
                   routers.DefaultRouter().register('orders', OrderViewSet)\n";
    let others = "import atexit\nfrom django.contrib.admin import site\n\
                  from rest_framework import routers\nfrom models import Order\n\
                  site.register(Order)\natexit.register(print)\n";
    let bus = "from rest_framework import serializers\nfrom bus import message_router\n\
               message_router.register('orders', print)\n";
    let nested = "from rest_framework_nested.routers import NestedDefaultRouter\n\
                  from views import OrderViewSet\n\ndef build():\n    \
                  items_router = NestedDefaultRouter()\n    \
                  items_router.register('items', OrderViewSet)\n    return items_router\n";
    for (label, files, count) in [
        (
            "imported",
            vec![("config/api.py", made), ("config/urls.py", urls)],
            1,
        ),
        (
            "subclass",
            vec![("config/own.py", own), ("config/urls.py", of_own)],
            1,
        ),
        ("chained", vec![("urls.py", at_once)], 1),
        ("local", vec![("urls.py", nested)], 1),
        ("others", vec![("urls.py", others)], 0),
        ("bus", vec![("handlers.py", bus)], 0),
    ] {
        let mut files = files;
        files.push(views);
        let document = Tree::new(label, &files).json(&[".", "--json"]);
        let found = document["summary"]["unread_routers"].as_u64().unwrap_or(0);
        assert_eq!(found, count, "{label}");
    }
    let tests = Tree::new("tests", &[("tests/test_urls.py", at_once), views]);
    assert!(tests.text(&["."]).contains("Not read: 1 view set"));
    let hint = tests.run(&["match", ".", "--exclude-tests"]).0;
    assert!(!hint.contains("view set"), "{hint}");
}

/// #329: a walk that ends at a model says that its table is what is missing.
#[test]
fn a_walk_that_ends_at_a_model_says_why_it_has_no_table() {
    let handler = "@app.get('/api/posts')\ndef list_posts():\n    return BlogPost.query.all()\n";
    let client = (
        "web/api.ts",
        "export const loadPosts = () => fetch('/api/posts');\n",
    );
    let with = |database: &str| {
        format!(
            "from flask import Flask\nfrom flask_sqlalchemy import SQLAlchemy\n\
             app = Flask(__name__)\ndb = {database}\n\
             class BlogPost(db.Model):\n    id = db.Column(db.Integer)\n{handler}"
        )
    };
    let named = with("SQLAlchemy(app)");
    let tree = Tree::new("named", &[("app.py", &named), client]);
    let text = tree.text(&["trace", "loadPosts"]);
    assert!(text.contains("blog_post (table)"), "{text}");
    assert!(
        text.contains("derived \"blog_post\" by Flask-SQLAlchemy's default"),
        "{text}"
    );

    let unnamed = with("SQLAlchemy(app, disable_autonaming=True)");
    let tree = Tree::new("unnamed", &[("app.py", &unnamed), client]);
    let why = "chain ends here — this is an ORM model whose table is not known: no __tablename__ \
               declared; the database object is made with `disable_autonaming=True`";
    for symbol in ["loadPosts", "BlogPost"] {
        let text = tree.text(&["trace", symbol]);
        assert!(text.contains(why), "{symbol}: {text}");
    }
    // The document says it where it lists the models.
    let document = tree.json(&["trace", "BlogPost", "--json"]);
    assert_eq!(document["result"]["stop"], "chain-end");
    assert!(document["result"].get("no_table").is_none(), "{document}");
}
