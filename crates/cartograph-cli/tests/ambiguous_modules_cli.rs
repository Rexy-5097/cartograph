//! A module name that several project files satisfy is not a name from outside
//! the project (#253, #254 follow-up).
//!
//! Refusing the import is half of the answer. Code that read the refusal as
//! "this comes from a package the project does not contain" dropped the
//! `include_router` or `include` that used it, and the routes it mounts were
//! then matched at their own paths, which the application does not serve.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-ambiguous-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self { root };
        for (path, contents) in files {
            tree.write(path, contents);
        }
        tree
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn matched(&self) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(["match", "--json"])
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        serde_json::from_slice(&output.stdout).expect("JSON")
    }

    fn reaches_table(&self, symbol: &str) -> bool {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(["trace", symbol, "--json", "--path"])
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        let trace: Value = serde_json::from_slice(&output.stdout).expect("JSON");
        trace["result"]["reaches_table"] == true
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// HTTP edges, and routes whose mount is unknown.
fn totals(tree: &Tree) -> (u64, u64) {
    let totals = &tree.matched()["totals"];
    (
        totals["edges"].as_u64().expect("edges"),
        totals["unresolved_mounts"].as_u64().expect("mounts"),
    )
}

const ROUTES: &str = "from fastapi import APIRouter\nrouter = APIRouter()\n\n@router.get(\"/items\")\ndef list_items():\n    return []\n";
const OWN: &str = "export async function own() { return fetch(\"/items\"); }\n";
const MOUNTED: &str = "export async function mounted() { return fetch(\"/api/items\"); }\n";

/// The file that makes `app.routes` ambiguous: a package, or a second module.
const RIVALS: [(&str, &str); 2] = [
    ("examples/basic/app/routes/__init__.py", ""),
    ("examples/basic/app/routes.py", ""),
];

fn fastapi(main: &str, extra: &[(&str, &str)], client: &str) -> Tree {
    let mut files = vec![
        ("app/__init__.py", ""),
        ("app/routes.py", ROUTES),
        ("app/main.py", main),
        ("web/api.ts", client),
    ];
    files.extend_from_slice(extra);
    Tree::new("fastapi", &files)
}

const FASTAPI_MOUNTS: [&str; 5] = [
    "from fastapi import FastAPI\nfrom app.routes import router\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n",
    "from fastapi import FastAPI\nfrom app.routes import router as items\napp = FastAPI()\napp.include_router(items, prefix=\"/api\")\n",
    "from fastapi import FastAPI\nfrom app import routes\napp = FastAPI()\napp.include_router(routes.router, prefix=\"/api\")\n",
    "from fastapi import FastAPI\nimport app.routes as r\napp = FastAPI()\napp.include_router(r.router, prefix=\"/api\")\n",
    "import fastapi\nimport app.routes\nserver = fastapi.FastAPI()\nserver.include_router(app.routes.router, prefix=\"/api\")\n",
];

#[test]
fn a_router_that_an_ambiguous_import_may_mount_is_not_served_at_its_own_path() {
    for main in FASTAPI_MOUNTS {
        // One match: composed, and only the mounted path has a route.
        assert_eq!(totals(&fastapi(main, &[], MOUNTED)), (1, 0), "{main}");
        assert_eq!(totals(&fastapi(main, &[], OWN)), (0, 0), "{main}");
        for rival in RIVALS {
            for client in [OWN, MOUNTED] {
                assert_eq!(
                    totals(&fastapi(main, &[rival], client)),
                    (0, 1),
                    "{main} beside {}: {client}",
                    rival.0
                );
            }
        }
    }
}

#[test]
fn an_ambiguous_mount_refuses_only_the_routers_it_may_mean() {
    // `/health` is on a router no inclusion can mean, `/users` on one mounted
    // where it can be seen: both keep their edges.
    let main = "from fastapi import FastAPI\nfrom app.routes import router\nfrom .users import router as users\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\napp.include_router(users, prefix=\"/v1\")\n";
    let extra = [
        RIVALS[0],
        (
            "app/users.py",
            "from fastapi import APIRouter\nrouter = APIRouter()\n\n@router.get(\"/users\")\ndef users():\n    return []\n",
        ),
        (
            "app/health.py",
            "from fastapi import APIRouter\nprobe = APIRouter()\n\n@probe.get(\"/health\")\ndef health():\n    return []\n",
        ),
    ];
    for client in ["/v1/users", "/health"] {
        let call = format!("export async function call() {{ return fetch(\"{client}\"); }}\n");
        assert_eq!(totals(&fastapi(main, &extra, &call)), (1, 1), "{client}");
    }
}

#[test]
fn a_router_mounted_where_it_can_be_seen_keeps_that_path() {
    // The second inclusion may mean the same router; the first certainly does.
    let main = "from fastapi import FastAPI\nfrom .routes import router\nfrom app.routes import router as again\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\napp.include_router(again, prefix=\"/v2\")\n";
    assert_eq!(totals(&fastapi(main, &[RIVALS[0]], MOUNTED)), (1, 0));
}

#[test]
fn an_ambiguous_mount_that_adds_no_prefix_changes_no_path() {
    // Mounted with no prefix on the application, or not mounted: `/items`
    // either way.
    let main = "from fastapi import FastAPI\nfrom app.routes import router\napp = FastAPI()\napp.include_router(router)\n";
    assert_eq!(totals(&fastapi(main, &[RIVALS[0]], OWN)), (1, 0));
    // Under a parent whose own prefix is not empty it is not.
    let nested = "from fastapi import APIRouter\nfrom app.routes import router\napi = APIRouter(prefix=\"/api\")\napi.include_router(router)\n";
    assert_eq!(totals(&fastapi(nested, &[RIVALS[0]], OWN)), (0, 1));
}

#[test]
fn an_ambiguous_re_export_of_a_router_is_not_taken_for_a_package() {
    // The ambiguity is one import further on.
    let main = "from fastapi import FastAPI\nfrom app.api import router\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n";
    let api = ("app/api.py", "from app.routes import router\n");
    assert_eq!(totals(&fastapi(main, &[api], MOUNTED)), (1, 0));
    assert_eq!(totals(&fastapi(main, &[api, RIVALS[0]], OWN)), (0, 1));
}

#[test]
fn a_route_on_a_router_imported_from_an_ambiguous_module_is_refused() {
    let main = "from fastapi import FastAPI\nfrom .routes import router\nfrom . import more\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n";
    let more = (
        "app/more.py",
        "from app.routes import router\n\n@router.get(\"/more\")\ndef more():\n    return []\n",
    );
    let client = "export async function own() { return fetch(\"/more\"); }\n";
    assert_eq!(totals(&fastapi(main, &[more, RIVALS[0]], client)), (0, 1));
    // A Flask application is no router: its routes keep their paths.
    let flask = Tree::new(
        "flask",
        &[
            (
                "one/app/__init__.py",
                "from flask import Flask\napp = Flask(__name__)\n",
            ),
            (
                "two/app/__init__.py",
                "from flask import Flask\napp = Flask(__name__)\n",
            ),
            (
                "one/app/views.py",
                "from app import app\n\n@app.route(\"/more\")\ndef more():\n    return []\n",
            ),
            ("web/api.ts", client),
        ],
    );
    assert_eq!(totals(&flask), (1, 0));
}

#[test]
fn a_router_from_outside_the_project_still_refuses_nothing() {
    let main = "from fastapi import FastAPI\nfrom vendor.auth import router\napp = FastAPI()\napp.include_router(router, prefix=\"/auth\")\n";
    assert_eq!(totals(&fastapi(main, &[RIVALS[0]], OWN)), (1, 0));
}

// ── Django ──────────────────────────────────────────────────────────

const URLS: &str = "from django.urls import path\nfrom . import views\nurlpatterns = [path(\"items/\", views.list_items)]\n";
const DJANGO_OWN: &str = "export async function own() { return fetch(\"/items/\"); }\n";
const DJANGO_MOUNTED: &str = "export async function mounted() { return fetch(\"/api/items/\"); }\n";

fn django(project: &str, urls: &str, rival: Option<&str>, client: &str) -> Tree {
    let mut files = vec![
        ("app/__init__.py", ""),
        (
            "app/views.py",
            "def list_items(request):\n    return None\n",
        ),
        ("app/urls.py", urls),
        ("project/__init__.py", ""),
        ("project/urls.py", project),
        ("web/api.ts", client),
    ];
    if let Some(rival) = rival {
        files.push((rival, ""));
    }
    Tree::new("django", &files)
}

#[test]
fn a_url_conf_an_ambiguous_include_may_mount_is_not_served_at_the_root() {
    let listed = "from django.urls import path\nfrom . import views\nitem_urls = [path(\"items/\", views.list_items)]\nurlpatterns = []\n";
    for (urls, mount) in [
        (
            URLS,
            "from django.urls import include, path\nurlpatterns = [path(\"api/\", include(\"app.urls\"))]\n",
        ),
        (
            URLS,
            "from django.urls import include, path\nfrom app import urls\nurlpatterns = [path(\"api/\", include(urls))]\n",
        ),
        (
            URLS,
            "from django.urls import include, path\nimport app.urls\nurlpatterns = [path(\"api/\", include(app.urls))]\n",
        ),
        (
            URLS,
            "from django.urls import include, path\nimport app.urls as u\nurlpatterns = [path(\"api/\", include(u))]\n",
        ),
        (
            URLS,
            "from django.urls import include, path\nfrom app.urls import urlpatterns as u\nurlpatterns = [path(\"api/\", include(u))]\n",
        ),
        (
            listed,
            "from django.urls import include, path\nfrom app.urls import item_urls\nurlpatterns = [path(\"api/\", include(item_urls))]\n",
        ),
        (
            listed,
            "from django.urls import include, path\nimport app.urls\nurlpatterns = [path(\"api/\", include(app.urls.item_urls))]\n",
        ),
    ] {
        assert_eq!(
            totals(&django(mount, urls, None, DJANGO_MOUNTED)).0,
            1,
            "{mount}"
        );
        assert_eq!(
            totals(&django(mount, urls, None, DJANGO_OWN)).0,
            0,
            "{mount}"
        );
        for rival in ["docs/app/urls/__init__.py", "docs/app/urls.py"] {
            for client in [DJANGO_OWN, DJANGO_MOUNTED] {
                let tree = django(mount, urls, Some(rival), client);
                assert_eq!(totals(&tree).0, 0, "{mount} beside {rival}: {client}");
            }
            // Refused where it is placed, and said so.
            let refused = django(mount, urls, Some(rival), DJANGO_OWN)
                .matched()
                .to_string();
            assert!(
                refused.contains("\"mount_prefix_unresolved\":true"),
                "{mount}: {refused}"
            );
        }
    }
}

#[test]
fn an_ambiguous_include_with_an_empty_prefix_changes_no_path() {
    let mount = "from django.urls import include, path\nurlpatterns = [path(\"\", include(\"app.urls\"))]\n";
    let tree = django(mount, URLS, Some("docs/app/urls/__init__.py"), DJANGO_OWN);
    assert_eq!(totals(&tree).0, 1);
}

#[test]
fn a_url_conf_mounted_where_it_can_be_seen_keeps_its_place() {
    // The second include may mean `app/urls.py` too; the first certainly does.
    let mount = "from django.urls import include, path\nfrom app import views\nimport project.items\nurlpatterns = [path(\"api/\", include(\"project.items\")), path(\"v2/\", include(\"items\"))]\n";
    let tree = django(mount, URLS, Some("docs/items.py"), DJANGO_MOUNTED);
    tree.write(
        "project/items.py",
        "from django.urls import path\nfrom app import views\nurlpatterns = [path(\"items/\", views.list_items)]\n",
    );
    assert_eq!(totals(&tree).0, 1);
}

// ── Models ──────────────────────────────────────────────────────────

#[test]
fn a_model_whose_base_is_ambiguous_is_given_no_default_table() {
    // Which `core.base` is the base is unknown, so whether it sets a table
    // option is too.
    let base = "from django.db import models\n\nclass Stamped(models.Model):\n    class Meta:\n        abstract = True\n";
    let order = "from django.db import models\nfrom core.base import Stamped\n\nclass Order(Stamped, models.Model):\n    total = models.IntegerField()\n\ndef orders():\n    return Order.objects.all()\n";
    for rival in ["docs/core/base/__init__.py", "docs/core/base.py"] {
        let tree = Tree::new(
            "model",
            &[
                ("core/base.py", base),
                ("shop/models.py", order),
                (
                    "shop/apps.py",
                    "from django.apps import AppConfig\n\nclass ShopConfig(AppConfig):\n    name = \"shop\"\n",
                ),
            ],
        );
        assert!(tree.reaches_table("orders"), "one match, no option");
        tree.write(rival, "");
        assert!(!tree.reaches_table("orders"), "{rival}");
    }
}

#[test]
fn a_view_module_bound_twice_once_ambiguously_names_no_handler() {
    // Either import may be the one that runs; that one of them matches two
    // files does not make it the other.
    let urls = "from django.urls import path\ntry:\n    from app import views\nexcept ImportError:\n    from fallback import views\nurlpatterns = [path(\"items/\", views.list_items)]\n";
    let query = "from shop.models import Order\n\ndef list_items(request):\n    return Order.objects.all()\n";
    let tree = Tree::new(
        "handler",
        &[
            (
                "shop/models.py",
                "from django.db import models\n\nclass Order(models.Model):\n    class Meta:\n        db_table = \"orders\"\n",
            ),
            (
                "app/views.py",
                "def list_items(request):\n    return None\n",
            ),
            ("docs/app/views/__init__.py", ""),
            ("fallback/views.py", query),
            ("project/urls.py", urls),
            ("web/api.ts", DJANGO_OWN),
        ],
    );
    assert!(!tree.reaches_table("own"));
}
