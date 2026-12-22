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

/// `main` in a tree of its own, so where it is does not say which `app` it
/// imports.
fn fastapi(main: &str, extra: &[(&str, &str)], client: &str) -> Tree {
    let mut files = vec![
        ("server/app/__init__.py", ""),
        ("server/app/routes.py", ROUTES),
        ("deploy/main.py", main),
        ("web/api.ts", client),
    ];
    files.extend_from_slice(extra);
    Tree::new("fastapi", &files)
}

/// `main` in the package it imports.
fn fastapi_inside(root: &str, main: &str, extra: &[(&str, &str)], client: &str) -> Tree {
    let tree = Tree::new("fastapi-inside", extra);
    for (path, contents) in [
        ("app/__init__.py", ""),
        ("app/routes.py", ROUTES),
        ("app/main.py", main),
    ] {
        tree.write(&format!("{root}{path}"), contents);
    }
    tree.write("web/api.ts", client);
    tree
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
fn a_copy_elsewhere_does_not_unsettle_an_import_of_the_importers_own_package() {
    let copies: [(&str, &[(&str, &str)]); 5] = [
        ("", &RIVALS),
        ("", &[("tests/app/routes/__init__.py", "")]),
        ("", &[("vendor/app/routes.py", "")]),
        ("backend/", &[("backend/tests/app/routes/__init__.py", "")]),
        (
            "services/api/",
            &[
                ("services/worker/app/__init__.py", ""),
                ("services/worker/app/routes/__init__.py", ""),
            ],
        ),
    ];
    for main in FASTAPI_MOUNTS {
        for (root, extra) in copies {
            let at = |client| totals(&fastapi_inside(root, main, extra, client));
            assert_eq!(at(MOUNTED), (1, 0), "{main} in {root:?} beside {extra:?}");
            assert_eq!(at(OWN), (0, 0), "{main} in {root:?} beside {extra:?}");
        }
    }
    // Flat files, and a package of the same name under `tests/`.
    let main = "from fastapi import FastAPI\nfrom routers import router\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n";
    let flat = |client| {
        totals(&Tree::new(
            "flat",
            &[
                ("main.py", main),
                ("routers.py", ROUTES),
                ("tests/routers/__init__.py", ""),
                ("web/api.ts", client),
            ],
        ))
    };
    assert_eq!(flat(MOUNTED), (1, 0));
    assert_eq!(flat(OWN), (0, 0));
}

#[test]
fn an_ambiguous_mount_refuses_only_the_routers_it_may_mean() {
    // `/health` is on a router no inclusion can mean, `/users` on one mounted
    // where it can be seen: both keep their edges.
    let main = "from fastapi import FastAPI\nfrom app.routes import router\nfrom server.app.users import router as users\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\napp.include_router(users, prefix=\"/v1\")\n";
    let extra = [
        RIVALS[0],
        (
            "server/app/users.py",
            "from fastapi import APIRouter\nrouter = APIRouter()\n\n@router.get(\"/users\")\ndef users():\n    return []\n",
        ),
        (
            "server/app/health.py",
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
    let main = "from fastapi import FastAPI\nfrom server.app.routes import router\nfrom app.routes import router as again\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\napp.include_router(again, prefix=\"/v2\")\n";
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
    let main = "from fastapi import FastAPI\nfrom deploy.api import router\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n";
    let api = ("deploy/api.py", "from app.routes import router\n");
    assert_eq!(totals(&fastapi(main, &[api], MOUNTED)), (1, 0));
    assert_eq!(totals(&fastapi(main, &[api, RIVALS[0]], OWN)), (0, 1));
}

#[test]
fn a_route_on_a_router_imported_from_an_ambiguous_module_is_refused() {
    let main = "from fastapi import FastAPI\nfrom server.app.routes import router\nfrom . import more\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n";
    let more = (
        "deploy/more.py",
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
                "views/more.py",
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

// ── Re-exported and factory-built routers (#250, #251) ───────────────

/// `/items` on a router, reached from `deploy/main.py` through `app.api`.
const VIEWS: (&str, &str) = ("server/app/views.py", ROUTES);
/// A router no inclusion can mean, which no inclusion names either.
const PROBE: (&str, &str) = (
    "server/app/probe.py",
    "from fastapi import APIRouter\nprobe = APIRouter()\n\n@probe.get(\"/health\")\ndef health():\n    return []\n",
);
const HEALTH: &str = "export async function health() { return fetch(\"/health\"); }\n";
const API_RIVALS: [(&str, &str); 2] = [
    ("examples/basic/app/api/__init__.py", ""),
    ("examples/basic/app/api.py", ""),
];
const MAKE: &str = "from fastapi import APIRouter\n\ndef make():\n    r = APIRouter()\n\n    @r.get(\"/items\")\n    def list_items():\n        return []\n\n    return r\n";

fn main_with(import: &str, child: &str) -> String {
    format!(
        "from fastapi import FastAPI\n{import}\napp = FastAPI()\napp.include_router({child}, prefix=\"/api\")\n"
    )
}

/// `server/app/api.py` holding `api`, beside the router in `views.py` if it
/// names one.
fn through_api(main: &str, api: &str, rival: Option<(&str, &str)>, client: &str) -> Tree {
    let mut files = vec![
        ("server/app/__init__.py", ""),
        ("deploy/main.py", main),
        ("server/app/api.py", api),
        PROBE,
        ("web/api.ts", client),
    ];
    files.extend(rival);
    files.extend(api.contains("views").then_some(VIEWS));
    Tree::new("through-api", &files)
}

/// Composed while `app.api` is one file; refused, without refusing any other
/// router, when it is two.
fn composes_until_ambiguous(main: &str, api: &str) {
    let case = format!("{main}\n{api}");
    assert_eq!(
        totals(&through_api(main, api, None, MOUNTED)).0,
        1,
        "{case}"
    );
    assert_eq!(totals(&through_api(main, api, None, OWN)).0, 0, "{case}");
    for rival in API_RIVALS {
        for client in [OWN, MOUNTED] {
            let (edges, unresolved) = totals(&through_api(main, api, Some(rival), client));
            assert_eq!(edges, 0, "{case}\nbeside {}: {client}", rival.0);
            assert!(unresolved > 0, "{case}\nbeside {}", rival.0);
        }
        let probe = totals(&through_api(main, api, Some(rival), HEALTH));
        assert_eq!(probe.0, 1, "{case}\nbeside {}: /health", rival.0);
    }
}

#[test]
fn a_re_exported_router_reached_through_an_ambiguous_import_is_refused() {
    for api in [
        "from .views import router\n",
        "from .views import *\n",
        "from . import views\nrouter = views.router\n",
    ] {
        for (import, child) in [
            ("from app.api import router", "router"),
            ("from app import api", "api.router"),
            ("import app.api as a", "a.router"),
        ] {
            composes_until_ambiguous(&main_with(import, child), api);
        }
    }
}

#[test]
fn a_factory_built_router_reached_through_an_ambiguous_import_is_refused() {
    for main in [
        main_with("from app.api import make", "make()"),
        main_with("from app import api", "api.make()"),
        main_with("from app.api import make\nr = make()", "r"),
        "from fastapi import FastAPI\nfrom app.api import make\n\ndef create_app():\n    app = FastAPI()\n    app.include_router(make(), prefix=\"/api\")\n    return app\n".to_owned(),
    ] {
        composes_until_ambiguous(&main, MAKE);
    }
    // The helper hands back a module's router.
    composes_until_ambiguous(
        &main_with("from app.api import get", "get()"),
        "from .views import router\n\ndef get():\n    return router\n",
    );
    // The inclusion is in a factory, the import inside it too.
    composes_until_ambiguous(
        "from fastapi import FastAPI\n\ndef create_app():\n    from app.api import router\n    app = FastAPI()\n    app.include_router(router, prefix=\"/api\")\n    return app\n",
        "from .views import router\n",
    );
}

#[test]
fn a_router_an_ambiguous_import_hands_to_a_call_is_refused() {
    for (import, child, api) in [
        (
            "from vendor import versioned\nfrom app.api import router",
            "versioned(router)",
            "from .views import router\n",
        ),
        (
            "from vendor import versioned\nfrom app import api",
            "versioned(api.router)",
            "from .views import router\n",
        ),
        (
            "from app.api import build",
            "build()",
            "from vendor import VersionedRouter\nfrom .views import router\n\ndef build():\n    return VersionedRouter(router)\n",
        ),
        (
            "from app.api import wrapped",
            "wrapped",
            "from vendor import versioned\nfrom .views import router\nwrapped = versioned(router)\n",
        ),
        (
            "from vendor import versioned\nfrom app.api import ROUTERS",
            "versioned(ROUTERS)",
            "from .views import router\nROUTERS = [router]\n",
        ),
    ] {
        let main = main_with(import, child);
        for rival in API_RIVALS {
            assert_eq!(
                totals(&through_api(&main, api, Some(rival), OWN)),
                (0, 1),
                "{main}\n{api}\nbeside {}",
                rival.0
            );
            assert_eq!(
                totals(&through_api(&main, api, Some(rival), HEALTH)).0,
                1,
                "{main}\n{api}\nbeside {}: /health",
                rival.0
            );
        }
    }
}

#[test]
fn a_re_exported_or_factory_built_router_keeps_the_mount_that_is_seen() {
    let again = "from app.api import router as again\napp.include_router(again, prefix=\"/v2\")\n";
    let main = main_with("from server.app.api import router", "router") + again;
    let api = "from .views import router\n";
    let tree = through_api(&main, api, Some(API_RIVALS[0]), MOUNTED);
    assert_eq!(totals(&tree).0, 1);

    let again = "from app.api import make as again\napp.include_router(again(), prefix=\"/v2\")\n";
    let main = main_with("from server.app.api import make", "make()") + again;
    let tree = through_api(&main, MAKE, Some(API_RIVALS[0]), MOUNTED);
    assert_eq!(totals(&tree).0, 1);
}

#[test]
fn an_ambiguous_mount_with_no_prefix_keeps_a_re_export_and_not_a_factorys_router() {
    // `views.py`'s router is served at `/items` whether this mounts it or not. The
    // router `make` builds is served only if this is the `make` called.
    let head = "from fastapi import FastAPI\nfrom app import api\napp = FastAPI()\n";
    for (child, api, edges) in [
        ("api.router", "from .views import router\n", 1),
        ("api.make()", MAKE, 0),
    ] {
        let main = format!("{head}app.include_router({child})\n");
        assert_eq!(totals(&through_api(&main, api, None, OWN)).0, 1, "{child}");
        let tree = through_api(&main, api, Some(API_RIVALS[0]), OWN);
        assert_eq!(totals(&tree), (edges, 1 - edges), "{child}");
    }
}

#[test]
fn a_route_on_a_re_exported_or_built_router_of_an_ambiguous_module_is_refused() {
    let client = "export async function more() { return fetch(\"/more\"); }\n";
    let main = main_with(
        "from server.app.api import router\nfrom . import more",
        "router",
    );
    for (api, more) in [
        (
            "from .views import router\n",
            "from app.api import router\n",
        ),
        (
            "from fastapi import APIRouter\n\ndef make():\n    return APIRouter()\n\nrouter = make()\n",
            "from app.api import make\nrouter = make()\n",
        ),
    ] {
        let tree = through_api(&main, api, Some(API_RIVALS[0]), client);
        tree.write(
            "deploy/more.py",
            &format!("{more}\n@router.get(\"/more\")\ndef more():\n    return []\n"),
        );
        let (edges, unresolved) = totals(&tree);
        assert_eq!(edges, 0, "{more}");
        assert!(unresolved > 0, "{more}");
    }
}

#[test]
fn a_route_on_an_ambiguously_imported_application_keeps_its_path() {
    // Whichever of the two it is, an application has no prefix.
    let server = "from fastapi import FastAPI\napp = FastAPI()\n";
    let client = "export async function more() { return fetch(\"/more\"); }\n";
    for receiver in ["app", "app.router"] {
        let route = format!(
            "from server import app\n\n@{receiver}.get(\"/more\")\ndef more():\n    return []\n"
        );
        let tree = Tree::new(
            "application",
            &[
                ("one/server.py", server),
                ("two/server.py", server),
                ("routes/more.py", &route),
                ("web/api.ts", client),
            ],
        );
        assert_eq!(totals(&tree), (1, 0), "{receiver}");
    }
}

// ── Django ──────────────────────────────────────────────────────────

const URLS: &str = "from django.urls import path\nfrom . import views\nurlpatterns = [path(\"items/\", views.list_items)]\n";
const DJANGO_OWN: &str = "export async function own() { return fetch(\"/items/\"); }\n";
const DJANGO_MOUNTED: &str = "export async function mounted() { return fetch(\"/api/items/\"); }\n";

/// `app` in a tree the project's own URL conf is not in.
fn django(project: &str, urls: &str, rival: Option<&str>, client: &str) -> Tree {
    django_in("server/", project, urls, rival, client)
}

fn django_in(root: &str, project: &str, urls: &str, rival: Option<&str>, client: &str) -> Tree {
    let app = ["app/__init__.py", "app/views.py", "app/urls.py"].map(|p| format!("{root}{p}"));
    let mut files = vec![
        (app[0].as_str(), ""),
        (
            app[1].as_str(),
            "def list_items(request):\n    return None\n",
        ),
        (app[2].as_str(), urls),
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
                // `app` beside `project`, which one source root holds.
                let settled = django_in("", mount, urls, Some(rival), client);
                assert_eq!(
                    totals(&settled).0,
                    u64::from(client == DJANGO_MOUNTED),
                    "{mount} in one tree beside {rival}: {client}"
                );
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
                ("lib/core/base.py", base),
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
        // In the tree the model is in, it is the base.
        tree.write("core/base.py", base);
        assert!(tree.reaches_table("orders"), "{rival}");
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
                "server/app/views.py",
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

// ── A module only another service's package has (#252, #254) ──────────

/// `files` in two services, each with a package `app`, and a web client.
fn services(files: &[(&str, &str)], client: &str) -> Tree {
    let mut all = vec![
        ("svc_a/app/__init__.py", ""),
        ("svc_b/app/__init__.py", ""),
        ("svc_b/pkg/__init__.py", ""),
        ("web/api.ts", client),
    ];
    all.extend_from_slice(files);
    Tree::new("services", &all)
}

/// Where in `svc_b` the import is: in its `app`, and beside it.
const IMPORTERS: [&str; 2] = ["svc_b/app/main.py", "svc_b/pkg/main.py"];

const MODELS: &str = "from django.db import models\n\nclass Order(models.Model):\n    name = models.CharField(max_length=3)\n    class Meta:\n        db_table = \"orders\"\n";
const HELPERS: &str =
    "from .models import Order\n\ndef load_orders():\n    return Order.objects.all()\n";

#[test]
fn a_call_does_not_reach_a_helper_only_another_service_has() {
    for view in [
        "from app.helpers import load_orders\n\ndef view(r):\n    return load_orders()\n",
        "import app.helpers\n\ndef view(r):\n    return app.helpers.load_orders()\n",
        "import app.helpers as h\n\ndef view(r):\n    return h.load_orders()\n",
        "from app import helpers\n\ndef view(r):\n    return helpers.load_orders()\n",
    ] {
        for from in IMPORTERS {
            let tree = services(
                &[
                    ("svc_a/app/helpers.py", HELPERS),
                    ("svc_a/app/models.py", MODELS),
                    (from, view),
                ],
                "",
            );
            assert!(tree.reaches_table("load_orders"), "{from}: {view}");
            assert!(!tree.reaches_table("view"), "{from}: {view}");
        }
        // The application's own, from a test package of the same name.
        let tests = Tree::new(
            "tests-app",
            &[
                ("app/__init__.py", ""),
                ("app/helpers.py", HELPERS),
                ("app/models.py", MODELS),
                ("tests/app/__init__.py", ""),
                ("tests/app/test_h.py", view),
            ],
        );
        assert!(tests.reaches_table("view"), "{view}");
    }
}

#[test]
fn a_router_only_another_service_has_is_not_served_at_its_own_path() {
    for main in FASTAPI_MOUNTS {
        for from in IMPORTERS {
            for client in [OWN, MOUNTED] {
                let tree = services(&[("svc_a/app/routes.py", ROUTES), (from, main)], client);
                assert_eq!(totals(&tree), (0, 1), "{from}: {main}{client}");
            }
        }
        // The application's own, from a directory with an `app` of its own. (What
        // a file under `tests/` mounts is not read as the application's.)
        let above = |client| {
            totals(&Tree::new(
                "above-routes",
                &[
                    ("app/__init__.py", ""),
                    ("app/routes.py", ROUTES),
                    ("jobs/app/__init__.py", ""),
                    ("jobs/app/main.py", main),
                    ("web/api.ts", client),
                ],
            ))
        };
        assert_eq!(above(MOUNTED), (1, 0), "{main}");
        assert_eq!(above(OWN), (0, 0), "{main}");
    }
}

#[test]
fn a_url_conf_only_another_service_has_is_not_served_at_its_own_path() {
    let shop = "from django.urls import path\nfrom . import views\nurlpatterns = [path(\"items\", views.items)]\n";
    let views = "def items(request):\n    return None\n";
    for root in [
        "from django.urls import include, path\nurlpatterns = [path(\"api/\", include(\"app.shop\"))]\n",
        "from django.urls import include, path\nimport app.shop\nurlpatterns = [path(\"api/\", include(app.shop))]\n",
        "from django.urls import include, path\nfrom app import shop\nurlpatterns = [path(\"api/\", include(shop))]\n",
        "from django.urls import include, path\nfrom app.shop import urlpatterns as items\nurlpatterns = [path(\"api/\", include(items))]\n",
    ] {
        for from in ["svc_b/app/urls.py", "svc_b/pkg/urls.py"] {
            for client in [OWN, MOUNTED] {
                let tree = services(
                    &[
                        ("svc_a/app/shop.py", shop),
                        ("svc_a/app/views.py", views),
                        (from, root),
                    ],
                    client,
                );
                assert_eq!(totals(&tree).0, 0, "{from}: {root}{client}");
            }
        }
        // The application's own, from a directory with an `app` of its own. (What
        // a file under `tests/` mounts is not read as the application's.)
        let above = |client| {
            totals(&Tree::new(
                "above-urls",
                &[
                    ("app/__init__.py", ""),
                    ("app/shop.py", shop),
                    ("app/views.py", views),
                    ("jobs/app/__init__.py", ""),
                    ("jobs/app/urls.py", root),
                    ("web/api.ts", client),
                ],
            ))
            .0
        };
        assert_eq!((above(MOUNTED), above(OWN)), (1, 0), "{root}");
    }
}
