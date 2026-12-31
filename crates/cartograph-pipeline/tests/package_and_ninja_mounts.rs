//! Which router a mount reaches when a package or a URL conf stands between
//! them, through the real pipeline: a package's `__init__.py` that binds the
//! name of one of its submodules to something else (#286), and a django-ninja
//! API mounted by a Django URL conf (#262).

use std::path::{Path, PathBuf};

use cartograph_pipeline::pipeline::{self, Options, Totals};
use cartograph_resolver::{MatchResult, NormalizationNote};

/// A throwaway repository, removed when the test finishes.
struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-package-mounts-{}-{}-{:?}",
            tag.replace(|c: char| !c.is_ascii_alphanumeric(), "-"),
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
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// What a client call must come to.
#[derive(Clone, Copy, Debug)]
enum Expect {
    /// An edge to this handler.
    Edge(&'static str),
    /// No edge.
    Nothing,
    /// No edge, and a candidate marked as a route whose mount is unknown.
    Refused,
}
use Expect::{Edge, Nothing, Refused};

fn run(tag: &str, files: &[(&str, &str)], calls: &[&str]) -> (Vec<MatchResult>, Totals) {
    let repo = TempRepo::new(tag);
    for (path, source) in files {
        repo.write(path, source);
    }
    let client: Vec<String> = calls
        .iter()
        .enumerate()
        .map(|(n, path)| format!("export const call{n} = () => fetch('{path}');\n"))
        .collect();
    repo.write("web/client.ts", &client.concat());
    let analysis =
        pipeline::run(Path::new(&repo.root), Options { quiet: true }).expect("the tree analyses");
    (analysis.results, analysis.totals)
}

fn check(tag: &str, files: &[(&str, &str)], expected: &[(&str, Expect)]) {
    let calls: Vec<&str> = expected.iter().map(|(path, _)| *path).collect();
    let (results, totals) = run(tag, files, &calls);
    for (path, expect) in expected {
        let result = results
            .iter()
            .find(|r| r.client.provenance.raw_path == *path)
            .unwrap_or_else(|| panic!("{tag}: no client call to {path}"));
        let edge = result
            .accepted()
            .and_then(|c| c.route.provenance.handler.as_deref());
        match expect {
            Edge(handler) => assert_eq!(edge, Some(*handler), "{tag}: {path}: {result:#?}"),
            Nothing => assert_eq!(edge, None, "{tag}: {path}: {result:#?}"),
            Refused => {
                assert_eq!(edge, None, "{tag}: {path}: {result:#?}");
                assert!(
                    result.candidates.iter().any(|c| c
                        .route
                        .notes
                        .contains(&NormalizationNote::MountPrefixUnknown)),
                    "{tag}: {path} has no candidate marked mount_prefix_unresolved: {result:#?}"
                );
                assert!(totals.unresolved_mounts > 0, "{tag}: {totals:?}");
            }
        }
    }
}

// ── A package that binds a submodule's name (#286) ──────────────────

const MAIN: &str = "from fastapi import FastAPI\nfrom app.routers import users\n\napp = FastAPI()\napp.include_router(users.router, prefix='/api')\n";
const ADMIN: &str = "from fastapi import APIRouter\n\nrouter = APIRouter(prefix='/admin')\n\n@router.get('/list')\ndef list_admin(): ...\n";
const USERS: &str = "from fastapi import APIRouter\n\nrouter = APIRouter(prefix='/users')\n\n@router.get('/list')\ndef list_users(): ...\n";

fn check_package(tag: &str, init: &str, main: &str, expected: &[(&str, Expect)]) {
    check(
        tag,
        &[
            ("app/__init__.py", ""),
            ("app/main.py", main),
            ("app/routers/__init__.py", init),
            ("app/routers/admin.py", ADMIN),
            ("app/routers/users.py", USERS),
        ],
        expected,
    );
}

const MOUNTS_ADMIN: &[(&str, Expect)] = &[
    ("/api/admin/list", Edge("list_admin")),
    ("/api/users/list", Nothing),
];
const MOUNTS_USERS: &[(&str, Expect)] = &[
    ("/api/users/list", Edge("list_users")),
    ("/api/admin/list", Nothing),
];

/// The issue's reproduction, and the ways of writing the same binding.
#[test]
fn a_package_that_renames_a_module_is_followed_to_it() {
    let aliased = MAIN
        .replace("import users", "import users as u")
        .replace("users.router", "u.router");
    for (tag, init, main) in [
        ("relative", "from . import admin as users\n", MAIN),
        ("absolute", "from app.routers import admin as users\n", MAIN),
        ("aliased", "from . import admin as users\n", &aliased),
        (
            "optional",
            "try:\n    from . import admin as users\nexcept ImportError:\n    users = None\n",
            MAIN,
        ),
    ] {
        check_package(tag, init, main, MOUNTS_ADMIN);
    }
}

/// A package that binds nothing else to the name leaves it the submodule's.
#[test]
fn a_package_that_does_not_rebind_the_name_keeps_the_submodule() {
    for (tag, init) in [
        ("empty", ""),
        ("own", "from . import users\n"),
        (
            "own-listed",
            "from . import admin, users\n\n__all__ = ['users']\n",
        ),
        (
            "another-name",
            "from .admin import router as admin_router\n",
        ),
        ("star", "from .admin import *\n"),
        ("library-star", "from fastapi import *\n"),
        // `None.router` would stop the application from starting.
        (
            "optional",
            "try:\n    from . import users\nexcept ImportError:\n    users = None\n",
        ),
        ("declared-first", "users = None\n\nfrom . import users\n"),
        (
            "for-a-type-checker",
            "from typing import TYPE_CHECKING\n\nif TYPE_CHECKING:\n    from . import admin as users\n",
        ),
    ] {
        check_package(tag, init, MAIN, MOUNTS_USERS);
    }
}

/// `import app.routers.users as users` imports the submodule itself, and its
/// import sets the package's attribute last.
#[test]
fn importing_the_submodule_itself_does_not_ask_the_package() {
    for (tag, import, router) in [
        (
            "import-as",
            "import app.routers.users as users",
            "users.router",
        ),
        (
            "from-module",
            "from app.routers.users import router",
            "router",
        ),
    ] {
        let main = MAIN
            .replace("from app.routers import users", import)
            .replace("users.router,", &format!("{router},"));
        check_package(tag, "from . import admin as users\n", &main, MOUNTS_USERS);
    }
}

#[test]
fn a_package_binding_that_cannot_be_followed_refuses_the_mount() {
    for (tag, init) in [
        ("unpacked", "users, other = make()\n"),
        ("function", "def users(): ...\n"),
        ("a-router", "from .admin import router as users\n"),
        (
            "either",
            "try:\n    from . import admin as users\nexcept ImportError:\n    users = stub()\n",
        ),
        (
            "either-module",
            "try:\n    from . import admin as users\nexcept ImportError:\n    from . import users\n",
        ),
    ] {
        check_package(
            tag,
            init,
            MAIN,
            &[
                ("/api/users/list", Nothing),
                ("/api/admin/list", Nothing),
                ("/users/list", Nothing),
                ("/list", Refused),
            ],
        );
    }
}

// ── django-ninja (#262) ─────────────────────────────────────────────

const API: &str = "from ninja import NinjaAPI\n\napi = NinjaAPI()\n\n@api.get('/users')\ndef list_users(request): ...\n";

/// `proj/urls.py`, with this among its `urlpatterns`.
fn urls(entry: &str) -> String {
    format!(
        "from django.contrib import admin\nfrom django.urls import include, path, re_path\nfrom .api import api\n\nurlpatterns = [\n    path('admin/', admin.site.urls),\n    {entry},\n]\n"
    )
}

const AT_V1: &[(&str, Expect)] = &[
    ("/api/v1/users", Edge("list_users")),
    ("/users", Nothing),
    ("/api/v1/", Nothing),
    ("/admin/", Edge("admin.site.urls")),
];

/// The issue's reproduction, and the other ways of mounting an API there.
#[test]
fn a_ninja_api_is_served_where_the_url_conf_mounts_it() {
    let extra = API
        .replace(
            "from ninja import NinjaAPI",
            "from ninja_extra import NinjaExtraAPI",
        )
        .replace("NinjaAPI()", "NinjaExtraAPI()");
    let module = urls("path('api/v1/', api.api.urls)").replace("from .api import", "from . import");
    for (tag, api, urls) in [
        ("path", API, urls("path('api/v1/', api.urls)")),
        ("anchored", API, urls("re_path(r'^api/v1/', api.urls)")),
        (
            "inline",
            API,
            urls("path('api/', include([path('v1/', api.urls)]))"),
        ),
        ("through-the-module", API, module),
        ("extra", extra.as_str(), urls("path('api/v1/', api.urls)")),
    ] {
        check(tag, &[("proj/api.py", api), ("proj/urls.py", &urls)], AT_V1);
    }
}

#[test]
fn a_ninja_api_in_an_included_url_conf_is_served_under_both_prefixes() {
    let root = "from django.urls import include, path\n\nurlpatterns = [path('api/', include('proj.urls'))]\n";
    check(
        "included",
        &[
            ("proj/api.py", API),
            ("proj/urls.py", &urls("path('v1/', api.urls)")),
            ("root/urls.py", root),
        ],
        &[
            ("/api/v1/users", Edge("list_users")),
            ("/v1/users", Nothing),
            ("/users", Nothing),
        ],
    );
}

#[test]
fn a_ninja_api_mounted_at_the_root_keeps_its_paths() {
    let urls = urls("path('', api.urls)");
    check(
        "root",
        &[("proj/api.py", API), ("proj/urls.py", &urls)],
        &[("/users", Edge("list_users"))],
    );
}

/// A mount that cannot be read, none at all, two that differ, and one without
/// a slash, which Django runs into the route: `api/v1users`.
#[test]
fn a_ninja_api_whose_mount_is_not_known_is_refused() {
    let test_urls = "from django.urls import path\nfrom proj.api import api\n\nurlpatterns = [path('test/', api.urls)]\n";
    for (tag, file, urls) in [
        ("dynamic", "proj/urls.py", urls("path(PREFIX, api.urls)")),
        ("none", "proj/urls.py", urls("path('other/', other)")),
        (
            "two",
            "proj/urls.py",
            urls("path('api/v1/', api.urls), path('v2/', api.urls)"),
        ),
        ("no-slash", "proj/urls.py", urls("path('api/v1', api.urls)")),
        ("only-a-test", "proj/tests/urls.py", test_urls.to_owned()),
    ] {
        check(
            tag,
            &[("proj/api.py", API), (file, &urls)],
            &[("/users", Refused), ("/api/v1/users", Nothing)],
        );
    }
}

const EVENTS: &str = "from ninja import Router\n\nrouter = Router()\n\n@router.get('/latest')\ndef latest(request): ...\n\n@router.get('')\ndef every(request): ...\n";

/// `api = NinjaAPI()` mounted at `/api/`, and what `add` does to it.
fn check_added(tag: &str, add: &str, expected: &[(&str, Expect)]) {
    let api = format!(
        "from ninja import NinjaAPI, Router\nfrom events import api as events\nfrom events.api import router\n\napi = NinjaAPI()\n{add}\n"
    );
    check(
        tag,
        &[
            ("events/__init__.py", ""),
            ("events/api.py", EVENTS),
            ("proj/api.py", &api),
            ("proj/urls.py", &urls("path('api/', api.urls)")),
        ],
        expected,
    );
}

#[test]
fn a_ninja_router_is_served_under_what_it_is_added_to() {
    for (tag, add) in [
        ("name", "api.add_router('/events', router)"),
        ("attribute", "api.add_router('events', events.router)"),
        (
            "import-path",
            "api.add_router('/events', 'events.api.router')",
        ),
        (
            "keywords",
            "api.add_router(router=router, prefix='/events')",
        ),
        (
            "constant",
            "EVENTS = '/events'\napi.add_router(EVENTS, router)",
        ),
        (
            "nested",
            "mid = Router()\nmid.add_router('', router)\napi.add_router('/events/', mid)",
        ),
        (
            "nested-prefix",
            "mid = Router()\nmid.add_router('/events', router)\napi.add_router('', mid)",
        ),
    ] {
        check_added(
            tag,
            add,
            &[
                ("/api/events/latest", Edge("latest")),
                ("/latest", Nothing),
                ("/events/latest", Nothing),
            ],
        );
    }
    check_added(
        "empty path",
        "api.add_router('/events', router)",
        &[("/api/events", Edge("every"))],
    );
}

#[test]
fn a_ninja_router_added_where_it_cannot_be_read_is_refused() {
    for (tag, add) in [
        ("not-added", ""),
        ("dynamic", "api.add_router(PREFIX, router)"),
        ("splat", "api.add_router(*args)"),
        (
            "loop",
            "for prefix, r in ROUTERS:\n    api.add_router(prefix, r)",
        ),
        (
            "twice",
            "api.add_router('/a', router)\napi.add_router('/b', router)",
        ),
    ] {
        check_added(
            tag,
            add,
            &[("/latest", Refused), ("/api/events/latest", Nothing)],
        );
    }
}

/// `add_router` is not django-ninja's when neither side of it is, in a project
/// that uses django-ninja elsewhere too.
#[test]
fn add_router_on_another_object_mounts_nothing() {
    let source = "from fastapi import APIRouter\n\nrouter = APIRouter(prefix='/x')\n\n@router.get('/y')\ndef y(): ...\n\nmesh.add_router('/z', router)\n";
    check(
        "another",
        &[("m.py", source)],
        &[("/x/y", Edge("y")), ("/z/x/y", Nothing)],
    );
    check(
        "beside-ninja",
        &[("m.py", source), ("proj/api.py", API)],
        &[("/x/y", Edge("y")), ("/z/x/y", Nothing)],
    );
    let imports_both = source
        .replace(
            "from fastapi import APIRouter",
            "import fastapi\nimport ninja",
        )
        .replace("APIRouter(", "fastapi.APIRouter(");
    check(
        "same-file",
        &[("m.py", &imports_both)],
        &[("/x/y", Edge("y"))],
    );
}
