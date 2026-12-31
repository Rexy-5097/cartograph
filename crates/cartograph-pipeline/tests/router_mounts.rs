//! Issues #189 and #201, through the real pipeline: a `FastAPI` route is joined
//! only to the path its router is served on, and a router whose mount cannot
//! be identified is never left at its unprefixed path.
//!
//! Each fixture pairs a call to the path the application really serves with a
//! call to the route's bare path. Before the fixes the bare path got a strong
//! edge and the served path got nothing.

use std::path::{Path, PathBuf};

use cartograph_pipeline::pipeline::{self, Options};
use cartograph_resolver::{MatchResult, NormalizationNote};

/// A throwaway repository, removed when the test finishes.
struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-router-mounts-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp repository");
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create directory");
        }
        std::fs::write(path, contents).expect("write source");
    }

    fn results(&self) -> Vec<MatchResult> {
        pipeline::run(Path::new(&self.root), Options { quiet: true })
            .expect("the tree analyses")
            .results
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The handler a client call to `path` is joined to, if any.
fn edge_for(results: &[MatchResult], path: &str) -> Option<String> {
    let result = results
        .iter()
        .find(|r| r.client.provenance.raw_path == path)
        .unwrap_or_else(|| panic!("no client call to {path}: {results:#?}"));
    result
        .accepted()
        .and_then(|c| c.route.provenance.handler.clone())
}

/// Whether some candidate for the call to `path` is marked as a route whose
/// mount prefix is unknown.
fn refused_for_unknown_mount(results: &[MatchResult], path: &str) -> bool {
    results
        .iter()
        .filter(|r| r.client.provenance.raw_path == path)
        .flat_map(|r| &r.candidates)
        .any(|c| {
            c.route
                .notes
                .contains(&NormalizationNote::MountPrefixUnknown)
        })
}

const ORDERS: &str = r#"from fastapi import APIRouter
router = APIRouter(prefix="/orders")

@router.get("/summary")
def orders_summary(): ...
"#;

const ORDERS_CLIENT: &str = r"export async function a() { return fetch('/orders/summary'); }
export async function b() { return fetch('/api/v1/orders/summary'); }
export async function c() { return fetch('/summary'); }
";

fn assert_served_under_api_v1(repo: &TempRepo) {
    let results = repo.results();
    assert_eq!(
        edge_for(&results, "/api/v1/orders/summary").as_deref(),
        Some("orders_summary"),
        "{results:#?}"
    );
    assert_eq!(
        edge_for(&results, "/orders/summary"),
        None,
        "the bare path is not served: {results:#?}"
    );
}

#[test]
fn issue_189_an_application_built_in_a_factory_composes_its_mounts() {
    let repo = TempRepo::new("factory");
    repo.write("server/orders.py", ORDERS);
    repo.write(
        "server/main.py",
        r#"from fastapi import FastAPI
from server.orders import router as orders_router

def create_app():
    app = FastAPI()
    app.include_router(orders_router, prefix="/api/v1")
    return app
"#,
    );
    repo.write("web/client.ts", ORDERS_CLIENT);
    assert_served_under_api_v1(&repo);
}

#[test]
fn issue_189_an_application_built_through_the_module_composes_its_mounts() {
    for main in [
        "import fastapi\nfrom server.orders import router as orders_router\n\napp = fastapi.FastAPI()\napp.include_router(orders_router, prefix=\"/api/v1\")\n",
        "import fastapi as fa\nfrom server.orders import router as orders_router\n\napp = fa.FastAPI()\napp.include_router(orders_router, prefix=\"/api/v1\")\n",
    ] {
        let repo = TempRepo::new("module-app");
        repo.write("server/orders.py", ORDERS);
        repo.write("server/main.py", main);
        repo.write("web/client.ts", ORDERS_CLIENT);
        assert_served_under_api_v1(&repo);
    }
}

#[test]
fn issue_189_a_child_named_through_a_module_alias_or_dotted_path_composes() {
    for (main, client_prefix) in [
        (
            "from fastapi import FastAPI\nimport app.routes.items as items_mod\n\napp = FastAPI()\napp.include_router(items_mod.router, prefix=\"/api/items\")\n",
            "/api/items",
        ),
        (
            "from fastapi import FastAPI\nimport app.routes.items\n\napi = FastAPI()\napi.include_router(app.routes.items.router, prefix=\"/api/items\")\n",
            "/api/items",
        ),
    ] {
        let repo = TempRepo::new("module-alias");
        repo.write("app/__init__.py", "");
        repo.write("app/routes/__init__.py", "");
        repo.write(
            "app/routes/items.py",
            "from fastapi import APIRouter\nrouter = APIRouter()\n\n@router.get(\"/count\")\ndef count_items(): ...\n",
        );
        repo.write("app/main.py", main);
        repo.write(
            "web/client.ts",
            &format!(
                "export async function a() {{ return fetch('/count'); }}\nexport async function b() {{ return fetch('{client_prefix}/count'); }}\n"
            ),
        );
        let results = repo.results();
        assert_eq!(
            edge_for(&results, &format!("{client_prefix}/count")).as_deref(),
            Some("count_items"),
            "{main}: {results:#?}"
        );
        assert_eq!(edge_for(&results, "/count"), None, "{main}: {results:#?}");
    }
}

#[test]
fn issue_201_a_route_on_an_imported_router_gets_that_routers_prefix() {
    let repo = TempRepo::new("imported-router");
    repo.write("server/__init__.py", "");
    repo.write(
        "server/api/base.py",
        "from fastapi import APIRouter\nrouter = APIRouter(prefix=\"/api/items\")\n",
    );
    repo.write(
        "server/api/items.py",
        "from server.api.base import router\n\n@router.get(\"/stats\")\ndef item_stats(): ...\n",
    );
    repo.write(
        "web/client.ts",
        "export async function a() {\n  return fetch('/stats');\n}\nexport async function b() {\n  return fetch('/api/items/stats');\n}\n",
    );
    let results = repo.results();
    assert_eq!(
        edge_for(&results, "/api/items/stats").as_deref(),
        Some("item_stats"),
        "{results:#?}"
    );
    assert_eq!(edge_for(&results, "/stats"), None, "{results:#?}");
}

/// The imported router's whole inclusion chain applies, and an alias at the
/// decorator's import is followed to the name its module declares.
#[test]
fn issue_201_an_imported_router_brings_its_inclusion_chain() {
    let repo = TempRepo::new("imported-chain");
    repo.write(
        "server/api/base.py",
        "from fastapi import APIRouter\nrouter = APIRouter(prefix=\"/items\")\n",
    );
    repo.write(
        "server/api/items.py",
        "from server.api.base import router as items_router\n\n@items_router.get(\"/stats\")\ndef item_stats(): ...\n",
    );
    repo.write(
        "server/main.py",
        "from fastapi import FastAPI\nfrom server.api.base import router\n\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n",
    );
    repo.write(
        "web/client.ts",
        "export const a = () => fetch('/items/stats');\nexport const b = () => fetch('/api/items/stats');\n",
    );
    let results = repo.results();
    assert_eq!(
        edge_for(&results, "/api/items/stats").as_deref(),
        Some("item_stats"),
        "{results:#?}"
    );
    assert_eq!(edge_for(&results, "/items/stats"), None, "{results:#?}");
}

// ── Refusals that must stay refusals ────────────────────────────────

/// The owner's rule: a mount whose parent cannot be identified never leaves
/// the child at its unprefixed path.
#[test]
fn a_router_included_by_an_unidentified_parent_is_refused_not_placed_bare() {
    let repo = TempRepo::new("unknown-parent");
    repo.write("server/orders.py", ORDERS);
    repo.write(
        "server/main.py",
        "from server.factory import build_app\nfrom server.orders import router as orders_router\n\napp = build_app()\napp.include_router(orders_router, prefix=\"/api/v1\")\n",
    );
    repo.write(
        "server/factory.py",
        "def build_app():\n    return object()\n",
    );
    repo.write("web/client.ts", ORDERS_CLIENT);
    let results = repo.results();
    assert_eq!(edge_for(&results, "/orders/summary"), None, "{results:#?}");
    assert_eq!(
        edge_for(&results, "/api/v1/orders/summary"),
        None,
        "{results:#?}"
    );
    // With no mount, not even the router's own prefix is applied; the route
    // is a candidate at its decorator's path, marked and refused.
    assert_eq!(edge_for(&results, "/summary"), None, "{results:#?}");
    assert!(
        refused_for_unknown_mount(&results, "/summary"),
        "the route is a candidate marked mount_prefix_unresolved: {results:#?}"
    );
}

/// A child named by something this analysis cannot follow — here a loop
/// variable — could be any router the project never visibly mounts, so each
/// of those is refused. The application's own routes are not mounted and keep
/// their edges.
#[test]
fn a_router_that_may_be_an_unidentified_child_is_refused_not_placed_bare() {
    let repo = TempRepo::new("unknown-child");
    repo.write("server/orders.py", ORDERS);
    repo.write(
        "server/main.py",
        r#"from fastapi import FastAPI
from server import orders

app = FastAPI()
for r in [orders.router]:
    app.include_router(r, prefix="/api/v1")

@app.get("/health")
def health(): ...
"#,
    );
    repo.write(
        "web/client.ts",
        "export const a = () => fetch('/orders/summary');\nexport const c = () => fetch('/summary');\nexport const h = () => fetch('/health');\n",
    );
    let results = repo.results();
    assert_eq!(edge_for(&results, "/orders/summary"), None, "{results:#?}");
    assert_eq!(edge_for(&results, "/summary"), None, "{results:#?}");
    assert!(refused_for_unknown_mount(&results, "/summary"));
    assert_eq!(
        edge_for(&results, "/health").as_deref(),
        Some("health"),
        "{results:#?}"
    );
}

/// The child is identified but is not built by a constructor this analysis
/// recognises as a router; its routes are mounted somewhere, so they refuse.
#[test]
fn an_included_receiver_that_is_not_a_recognised_router_is_refused() {
    let repo = TempRepo::new("undeclared-child");
    repo.write(
        "server/orders.py",
        "from server.util import make_router\nrouter = make_router()\n\n@router.get(\"/orders/summary\")\ndef orders_summary(): ...\n",
    );
    repo.write("server/util.py", "def make_router():\n    return None\n");
    repo.write(
        "server/main.py",
        "from fastapi import FastAPI\nfrom server.orders import router as orders_router\n\napp = FastAPI()\napp.include_router(orders_router, prefix=\"/api/v1\")\n",
    );
    repo.write("web/client.ts", ORDERS_CLIENT);
    let results = repo.results();
    assert_eq!(edge_for(&results, "/orders/summary"), None, "{results:#?}");
    assert!(refused_for_unknown_mount(&results, "/orders/summary"));
}

/// A decorator on an imported router whose own mount is unknown inherits the
/// refusal rather than its bare path.
#[test]
fn issue_201_an_imported_router_with_an_unknown_mount_is_refused() {
    let repo = TempRepo::new("imported-unknown");
    repo.write(
        "server/api/base.py",
        "from fastapi import APIRouter\nfrom server.config import PREFIX\nrouter = APIRouter(prefix=PREFIX)\n",
    );
    repo.write("server/config.py", "PREFIX = read('items')\n");
    repo.write(
        "server/api/items.py",
        "from server.api.base import router\n\n@router.get(\"/stats\")\ndef item_stats(): ...\n",
    );
    repo.write("web/client.ts", "export const a = () => fetch('/stats');\n");
    let results = repo.results();
    assert_eq!(edge_for(&results, "/stats"), None, "{results:#?}");
    assert!(refused_for_unknown_mount(&results, "/stats"));
}

/// Non-regression: a Flask application imported into a views module is not a
/// router, is mounted nowhere, and keeps serving its routes at their paths.
#[test]
fn an_imported_flask_application_keeps_its_routes_at_their_paths() {
    let repo = TempRepo::new("flask");
    repo.write(
        "shop/__init__.py",
        "from flask import Flask\napp = Flask(__name__)\n",
    );
    repo.write(
        "shop/views.py",
        "from shop import app\n\n@app.route('/orders/summary')\ndef orders_summary(): ...\n",
    );
    repo.write(
        "web/client.ts",
        "export const a = () => fetch('/orders/summary');\n",
    );
    let results = repo.results();
    assert_eq!(
        edge_for(&results, "/orders/summary").as_deref(),
        Some("orders_summary"),
        "{results:#?}"
    );
}
