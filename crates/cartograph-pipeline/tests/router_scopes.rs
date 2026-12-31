//! Issues #250 and #251, through the real pipeline: a router reached through
//! a re-export, and a router built inside a function, is joined to the path
//! the application serves it on, or refused as an unresolved mount. It is
//! never left at the path in its decorator.

use std::path::{Path, PathBuf};

use cartograph_graph::names::own_name;
use cartograph_pipeline::pipeline::{self, Options, Totals};
use cartograph_resolver::{MatchResult, NormalizationNote};

/// A throwaway repository, removed when the test finishes.
struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-router-scopes-{}-{}-{:?}",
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
    /// An edge to the handler with this name of its own.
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
            Edge(handler) => {
                assert_eq!(
                    edge.map(own_name),
                    Some(*handler),
                    "{tag}: {path}: {result:#?}"
                );
            }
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

const VIEWS: &str = "from fastapi import APIRouter
router = APIRouter(prefix='/items')

@router.get('/count')
def count(): ...
";

/// `main.py` mounting `child` under `/api`, after `import`.
fn main_including(import: &str, child: &str) -> String {
    format!(
        "from fastapi import FastAPI\n{import}\n\nserver = FastAPI()\nserver.include_router({child}, prefix='/api')\n"
    )
}

// ── #250: re-exports ────────────────────────────────────────────────

/// Every way a package can hand on a router its submodule declares.
#[test]
#[allow(clippy::too_many_lines)] // one table of source forms
fn issue_250_a_re_exported_router_is_mounted_where_it_is_declared() {
    // (tag, extra files, the import in main.py, the included name)
    type Case = (
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
    );
    let cases: &[Case] = &[
        (
            "named",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n",
            )],
            "from app.routes import items",
            "items.router",
        ),
        (
            "renamed",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router as items_router\n",
            )],
            "from app.routes import items",
            "items.items_router",
        ),
        (
            "star",
            &[("app/routes/items/__init__.py", "from .views import *\n")],
            "from app.routes import items",
            "items.router",
        ),
        (
            "listed in __all__",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n\n__all__ = ['router']\n",
            )],
            "from app.routes import items",
            "items.router",
        ),
        (
            "absolute",
            &[(
                "app/routes/items/__init__.py",
                "from app.routes.items.views import router\n",
            )],
            "from app.routes import items",
            "items.router",
        ),
        (
            "two hops",
            &[
                (
                    "app/routes/__init__.py",
                    "from .items import router as items_router\n",
                ),
                (
                    "app/routes/items/__init__.py",
                    "from .views import router\n",
                ),
            ],
            "from app import routes",
            "routes.items_router",
        ),
        (
            "dotted import",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n",
            )],
            "import app.routes.items",
            "app.routes.items.router",
        ),
        (
            "aliased module import",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n",
            )],
            "import app.routes.items as mod",
            "mod.router",
        ),
        (
            "relative module import",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n",
            )],
            "from .routes import items",
            "items.router",
        ),
        (
            "assigned from the submodule",
            &[(
                "app/routes/items/__init__.py",
                "from . import views\n\nrouter = views.router\n",
            )],
            "from app.routes import items",
            "items.router",
        ),
        (
            "star import at the mount",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n",
            )],
            "from app.routes.items.views import *",
            "router",
        ),
        (
            "name assigned at the mount",
            &[(
                "app/routes/items/__init__.py",
                "from .views import router\n",
            )],
            "from app.routes import items\nitems_router = items.router",
            "items_router",
        ),
    ];
    for (tag, extra, import, child) in cases {
        let main = main_including(import, child);
        let mut files = vec![
            ("app/__init__.py", ""),
            ("app/routes/__init__.py", ""),
            ("app/routes/items/views.py", VIEWS),
            ("app/main.py", main.as_str()),
        ];
        files.extend_from_slice(extra);
        check(
            tag,
            &files,
            &[
                ("/api/items/count", Edge("count")),
                ("/items/count", Nothing),
                ("/count", Nothing),
            ],
        );
    }
}

/// `from . import items`, then `items.router`, in the package's `__init__`.
#[test]
fn issue_250_a_package_that_imports_its_own_subpackage_mounts_it() {
    check(
        "own subpackage",
        &[
            ("app/__init__.py", ""),
            (
                "app/routes/__init__.py",
                "from fastapi import APIRouter\nfrom . import items\n\napi = APIRouter(prefix='/v1')\napi.include_router(items.router)\n",
            ),
            (
                "app/routes/items/__init__.py",
                "from .views import router\n",
            ),
            ("app/routes/items/views.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app import routes\n\napp = FastAPI()\napp.include_router(routes.api, prefix='/api')\n",
            ),
        ],
        &[
            ("/api/v1/items/count", Edge("count")),
            ("/v1/items/count", Nothing),
            ("/items/count", Nothing),
        ],
    );
}

/// The re-exported router mounted twice serves two paths, so neither is
/// claimed.
#[test]
fn issue_250_a_re_exported_router_mounted_twice_is_refused() {
    check(
        "mounted twice",
        &[
            ("app/__init__.py", ""),
            ("app/items/__init__.py", "from .views import router\n"),
            ("app/items/views.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app import items\n\napp = FastAPI()\napp.include_router(items.router, prefix='/v1')\napp.include_router(items.router, prefix='/v2')\n",
            ),
        ],
        &[
            ("/v1/items/count", Nothing),
            ("/items/count", Nothing),
            ("/count", Refused),
        ],
    );
}

/// A re-export that cannot be followed is an unidentified mount: the router
/// it may name is refused, not left at its own path.
#[test]
fn issue_250_a_re_export_that_cannot_be_followed_is_an_unresolved_mount() {
    for (tag, init) in [
        ("bound nowhere", ""),
        ("module getattr", "def __getattr__(name): ...\n"),
        (
            "picked at run time",
            "from . import views\n\nrouter = views.router if DEBUG else None\n",
        ),
        (
            "bound twice",
            "from . import views\n\nrouter = views.router\nrouter = wrap(router)\n",
        ),
        (
            "wrapped",
            "from extlib import versioned\nfrom . import views\n\nrouter = versioned(views.router)\n",
        ),
        (
            "star from two modules",
            "from .views import *\nfrom .old import *\n",
        ),
    ] {
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/items/__init__.py", init),
                ("app/items/views.py", VIEWS),
                ("app/items/old.py", "router = None\n"),
                (
                    "app/main.py",
                    &main_including("from app import items", "items.router"),
                ),
            ],
            &[("/items/count", Nothing), ("/count", Refused)],
        );
    }
}

/// A package that re-exports a router from outside the project says nothing
/// about the project's own routers.
#[test]
fn issue_250_a_re_exported_external_router_refuses_nothing() {
    check(
        "external",
        &[
            ("app/__init__.py", ""),
            ("app/auth/__init__.py", "from extlib.auth import router\n"),
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                &main_including("from app import auth", "auth.router"),
            ),
        ],
        &[("/items/count", Edge("count"))],
    );
}

/// A decorator on a star-imported router gets that router's mounts.
#[test]
fn issue_250_a_route_on_a_star_imported_router_composes() {
    check(
        "star receiver",
        &[
            ("app/__init__.py", ""),
            (
                "app/base.py",
                "from fastapi import APIRouter\nrouter = APIRouter(prefix='/items')\n",
            ),
            (
                "app/views.py",
                "from app.base import *\n\n@router.get('/count')\ndef count(): ...\n",
            ),
            (
                "app/main.py",
                &main_including("from app.base import router", "router"),
            ),
        ],
        &[
            ("/api/items/count", Edge("count")),
            ("/items/count", Nothing),
            ("/count", Nothing),
        ],
    );
}

// ── The included router, however the call spells it ─────────────────

#[test]
fn a_child_written_in_any_position_is_not_dropped() {
    for (tag, call) in [
        (
            "keyword",
            "app.include_router(router=items.router, prefix='/api')",
        ),
        (
            "comment first",
            "app.include_router(\n    # the shop\n    items.router,\n    prefix='/api',\n)",
        ),
        (
            "parenthesised",
            "app.include_router((items.router), prefix='/api')",
        ),
    ] {
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/items.py", VIEWS),
                (
                    "app/main.py",
                    &format!(
                        "from fastapi import FastAPI\nfrom app import items\n\napp = FastAPI()\n{call}\n"
                    ),
                ),
            ],
            &[
                ("/api/items/count", Edge("count")),
                ("/items/count", Nothing),
            ],
        );
    }
    for (tag, call) in [
        (
            "subscript",
            "app.include_router(ROUTERS['items'], prefix='/api')",
        ),
        ("splat", "app.include_router(*mounts)"),
        ("keywords", "app.include_router(**mount)"),
        (
            "wrapped inline",
            "app.include_router(versioned(items.router), prefix='/api')",
        ),
        (
            "wrapped alias",
            "def mount():\n    old = items.router\n    app.include_router(versioned(old), prefix='/api')",
        ),
        (
            "loop",
            "for r in [items.router]:\n    app.include_router(r, prefix='/api')",
        ),
        (
            "loop in a function",
            "def mount():\n    for r in [items.router]:\n        app.include_router(r, prefix='/api')",
        ),
        (
            "parameter",
            "def mount(router):\n    app.include_router(router, prefix='/api')",
        ),
    ] {
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/items.py", VIEWS),
                (
                    "app/main.py",
                    &format!(
                        "from fastapi import FastAPI\nfrom extlib import versioned\nfrom app import items\n\napp = FastAPI()\n{call}\n"
                    ),
                ),
            ],
            &[("/items/count", Nothing), ("/count", Refused)],
        );
    }
}

/// `fastapi-users` hands out routers from its own methods. Including one says
/// nothing about the project's routers.
#[test]
fn a_child_built_by_a_library_call_refuses_nothing() {
    for (tag, call) in [
        (
            "library method",
            "users = FastAPIUsers(get_manager, [backend])\napp.include_router(users.get_auth_router(backend), prefix='/auth')",
        ),
        ("fresh", "app.include_router(APIRouter(), prefix='/auth')"),
    ] {
        check(
            tag,
            &[
                ("app/items.py", VIEWS),
                (
                    "app/main.py",
                    &format!(
                        "from fastapi import APIRouter, FastAPI\nfrom fastapi_users import FastAPIUsers\nfrom app.auth import backend, get_manager\n\napp = FastAPI()\n{call}\n"
                    ),
                ),
                (
                    "app/auth.py",
                    "backend = object()\ndef get_manager(): ...\n",
                ),
            ],
            &[("/items/count", Edge("count"))],
        );
    }
}

// ── #251: routers built inside a function ───────────────────────────

fn indented(body: &str, by: &str) -> String {
    let lines: Vec<String> = body.lines().map(|l| format!("{by}{l}\n")).collect();
    lines.concat()
}

/// A factory whose body is `body`, indented once.
fn factory(head: &str, body: &str) -> String {
    format!(
        "from fastapi import APIRouter, FastAPI\n\n{head}\n{}",
        indented(body, "    ")
    )
}

const LOCAL_USERS: &str = "app = FastAPI()
users = APIRouter(prefix='/users')

@users.get('/me')
def read_me(): ...

app.include_router(users, prefix='/api')
return app";

const ME: &[(&str, Expect)] = &[
    ("/api/users/me", Edge("read_me")),
    ("/users/me", Nothing),
    ("/me", Nothing),
];

#[test]
fn issue_251_a_router_built_in_a_factory_composes() {
    for (tag, source) in [
        ("factory", factory("def create_app():", LOCAL_USERS)),
        ("async factory", factory("async def create_app():", LOCAL_USERS)),
        (
            "method",
            format!(
                "from fastapi import APIRouter, FastAPI\n\nclass Server:\n    def build(self):\n{}\n",
                indented(LOCAL_USERS, "        ")
            ),
        ),
        (
            "if block",
            factory(
                "def create_app(debug):",
                "app = FastAPI()\nif debug:\n    users = APIRouter(prefix='/users')\n    @users.get('/me')\n    def read_me(): ...\n    app.include_router(users, prefix='/api')\nreturn app",
            ),
        ),
        (
            "nested function",
            factory(
                "def create_app():",
                "app = FastAPI()\nusers = APIRouter(prefix='/users')\ndef routes():\n    @users.get('/me')\n    def read_me(): ...\nroutes()\napp.include_router(users, prefix='/api')\nreturn app",
            ),
        ),
        (
            "nested routers",
            factory(
                "def create_app():",
                "app = FastAPI()\napi = APIRouter(prefix='/api')\nusers = APIRouter()\n@users.get('/me')\ndef read_me(): ...\napi.include_router(users, prefix='/users')\napp.include_router(api)\nreturn app",
            ),
        ),
        (
            "local alias",
            factory(
                "def create_app():",
                "app = FastAPI()\nusers = APIRouter(prefix='/users')\n@users.get('/me')\ndef read_me(): ...\nchild = users\napp.include_router(child, prefix='/api')\nreturn app",
            ),
        ),
        (
            "helper returning it",
            "from fastapi import APIRouter, FastAPI\n\ndef get_router():\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    return r\n\napp = FastAPI()\napp.include_router(get_router(), prefix='/api')\n".to_owned(),
        ),
        (
            "helper result named",
            "from fastapi import APIRouter, FastAPI\n\ndef get_router():\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    return r\n\ndef create_app():\n    app = FastAPI()\n    users = get_router()\n    app.include_router(users, prefix='/api')\n    return app\n".to_owned(),
        ),
        (
            "on self",
            "from fastapi import APIRouter, FastAPI\n\nclass Server:\n    def __init__(self):\n        self.app = FastAPI()\n        self.users = APIRouter(prefix='/users')\n    def build(self):\n        @self.users.get('/me')\n        def read_me(): ...\n        self.app.include_router(self.users, prefix='/api')\n".to_owned(),
        ),
    ] {
        check(tag, &[("app/main.py", &source)], ME);
    }
}

/// The helper is imported from another module, directly and by attribute.
#[test]
fn issue_251_a_router_returned_by_an_imported_helper_composes() {
    for (tag, import, child) in [
        (
            "by name",
            "from app.users import get_router",
            "get_router()",
        ),
        (
            "by attribute",
            "from app import users",
            "users.get_router()",
        ),
    ] {
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                (
                    "app/users.py",
                    "from fastapi import APIRouter\n\ndef get_router():\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    return r\n",
                ),
                ("app/main.py", &main_including(import, child)),
            ],
            ME,
        );
    }
}

/// Two factories in one file each use the name `r`, and a module-level router
/// has it too. Each route gets its own router's prefix.
#[test]
fn issue_251_one_name_in_two_functions_is_two_routers() {
    check(
        "two factories",
        &[(
            "app/main.py",
            "from fastapi import APIRouter, FastAPI

app = FastAPI()
r = APIRouter(prefix='/top')

@r.get('/t')
def top(): ...

def users():
    r = APIRouter(prefix='/users')
    @r.get('/me')
    def read_me(): ...
    app.include_router(r, prefix='/a')

def orders():
    r = APIRouter(prefix='/orders')
    @r.get('/all')
    def read_orders(): ...
    app.include_router(r, prefix='/b')

app.include_router(r, prefix='/c')
",
        )],
        &[
            ("/a/users/me", Edge("read_me")),
            ("/b/orders/all", Edge("read_orders")),
            ("/c/top/t", Edge("top")),
            ("/users/me", Nothing),
            ("/orders/all", Nothing),
            ("/b/users/me", Nothing),
            ("/me", Nothing),
            ("/all", Nothing),
        ],
    );
}

/// A router built in a function whose mount or prefix cannot be proved is a
/// marked candidate, never a route at its decorator's path.
#[test]
#[allow(clippy::too_many_lines)] // one table of source forms
fn issue_251_a_function_local_router_that_cannot_be_placed_is_refused() {
    for (tag, source) in [
        (
            "mounted nowhere",
            factory(
                "def build():",
                "users = APIRouter(prefix='/users')\n@users.get('/me')\ndef read_me(): ...\nregister(users)",
            ),
        ),
        (
            "no prefix, returned to an unseen caller",
            factory(
                "def build():",
                "users = APIRouter()\n@users.get('/me')\ndef read_me(): ...\nreturn users",
            ),
        ),
        (
            "unknown parent",
            factory(
                "def register(target):",
                "users = APIRouter(prefix='/users')\n@users.get('/me')\ndef read_me(): ...\ntarget.include_router(users, prefix='/api')",
            ),
        ),
        (
            "run-time prefix",
            factory(
                "def create_app(prefix):",
                "app = FastAPI()\nusers = APIRouter(prefix=prefix)\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users)\nreturn app",
            ),
        ),
        (
            "run-time mount prefix",
            factory(
                "def create_app(prefix):",
                "app = FastAPI()\nusers = APIRouter()\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users, prefix=prefix)\nreturn app",
            ),
        ),
        (
            "prefix in a splat",
            factory(
                "def create_app(options):",
                "app = FastAPI()\nusers = APIRouter(**options)\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users)\nreturn app",
            ),
        ),
        (
            "mount prefix in a splat",
            factory(
                "def create_app(options):",
                "app = FastAPI()\nusers = APIRouter()\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users, **options)\nreturn app",
            ),
        ),
        (
            "decorated helper",
            "from fastapi import APIRouter, FastAPI\n\n@versioned\ndef get_router():\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    return r\n\napp = FastAPI()\napp.include_router(get_router(), prefix='/api')\n".to_owned(),
        ),
        (
            "async helper",
            "from fastapi import APIRouter, FastAPI\n\nasync def get_router():\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    return r\n\napp = FastAPI()\napp.include_router(get_router(), prefix='/api')\n".to_owned(),
        ),
        (
            "nested helper",
            factory(
                "def create_app():",
                "app = FastAPI()\ndef get_router():\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    return r\napp.include_router(get_router(), prefix='/api')\nreturn app",
            ),
        ),
        (
            "attribute of an object",
            "from fastapi import FastAPI\nfrom extlib import build\n\nservice = build()\n@service.router.get('/me')\ndef read_me(): ...\n".to_owned(),
        ),
        (
            "helper with two results",
            "from fastapi import APIRouter, FastAPI\n\ndef get_router(on):\n    r = APIRouter(prefix='/users')\n    @r.get('/me')\n    def read_me(): ...\n    if on:\n        return r\n    return None\n\napp = FastAPI()\napp.include_router(get_router(True), prefix='/api')\n".to_owned(),
        ),
        (
            "two prefixes",
            factory(
                "def create_app(old):",
                "app = FastAPI()\nif old:\n    users = APIRouter(prefix='/v1')\nelse:\n    users = APIRouter(prefix='/v2')\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users)\nreturn app",
            ),
        ),
        (
            "rebound",
            factory(
                "def create_app(users=None):",
                "app = FastAPI()\nif users is None:\n    users = APIRouter()\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users)\nreturn app",
            ),
        ),
        (
            "from an opaque call",
            factory(
                "def create_app():",
                "app = FastAPI()\nusers = make_users()\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users, prefix='/api')\nreturn app",
            ),
        ),
        (
            "helper mounted twice",
            "from fastapi import APIRouter, FastAPI\n\ndef get_router():\n    r = APIRouter()\n    @r.get('/me')\n    def read_me(): ...\n    return r\n\napp = FastAPI()\napp.include_router(get_router(), prefix='/a')\napp.include_router(get_router(), prefix='/b')\n".to_owned(),
        ),
        (
            "route on a helper's result",
            "from fastapi import APIRouter, FastAPI\n\ndef get_router():\n    r = APIRouter(prefix='/users')\n    return r\n\napp = FastAPI()\nusers = get_router()\n@users.get('/me')\ndef read_me(): ...\napp.include_router(users, prefix='/api')\n".to_owned(),
        ),
        (
            "parameter named router",
            factory(
                "def register(router):",
                "@router.get('/me')\ndef read_me(): ...",
            ),
        ),
        (
            "parameter annotated as a router",
            factory(
                "def register(r: APIRouter):",
                "@r.get('/me')\ndef read_me(): ...",
            ),
        ),
        (
            "on self, mounted elsewhere",
            "from fastapi import APIRouter\n\nclass Users:\n    def __init__(self):\n        self.router = APIRouter(prefix='/users')\n        @self.router.get('/me')\n        def read_me(): ...\n".to_owned(),
        ),
    ] {
        check(
            tag,
            &[("app/main.py", &source)],
            &[
                ("/me", Refused),
                ("/users/me", Nothing),
                ("/api/users/me", Nothing),
            ],
        );
    }
}

/// Controls: what an application built in a function serves today must keep
/// its edges.
#[test]
fn issue_251_an_application_in_a_function_keeps_its_own_routes() {
    for (tag, source) in [
        (
            "local app",
            factory(
                "def create_app():",
                "app = FastAPI()\n@app.get('/me')\ndef read_me(): ...\nreturn app",
            ),
        ),
        (
            "wrapped app",
            factory(
                "def create_app():",
                "app = FastAPI()\n@app.get('/me')\ndef read_me(): ...\napp = Middleware(app)\nreturn app",
            ),
        ),
        (
            "app with splatted settings",
            factory(
                "def create_app(settings):",
                "app = FastAPI(**settings)\n@app.get('/me')\ndef read_me(): ...\nreturn app",
            ),
        ),
        (
            "app from a factory",
            "from fastapi import FastAPI\n\ndef create_app():\n    app = FastAPI()\n    return app\n\napp = create_app()\n@app.get('/me')\ndef read_me(): ...\n".to_owned(),
        ),
        (
            "app parameter",
            "def register(app):\n    @app.get('/me')\n    def read_me(): ...\n".to_owned(),
        ),
        (
            "flask factory",
            "from flask import Flask\n\ndef create_app():\n    app = Flask(__name__)\n    @app.route('/me')\n    def read_me(): ...\n    return app\n".to_owned(),
        ),
        (
            "app on self",
            "from fastapi import FastAPI\n\nclass Server:\n    def __init__(self):\n        self.app = FastAPI()\n        @self.app.get('/me')\n        def read_me(): ...\n".to_owned(),
        ),
        (
            "global app",
            "from fastapi import FastAPI\n\ndef setup():\n    global app\n    app = FastAPI()\n\ndef routes():\n    @app.get('/me')\n    def read_me(): ...\n".to_owned(),
        ),
    ] {
        check(tag, &[("app/main.py", &source)], &[("/me", Edge("read_me"))]);
    }
}

/// Controls: mounts of a module-level router that compose today through an
/// application built in a function.
#[test]
fn issue_251_module_routers_keep_the_mounts_a_factory_gives_them() {
    for (tag, main) in [
        (
            "included after the factory ran",
            "from fastapi import FastAPI\nfrom app import items\n\ndef create_app():\n    app = FastAPI()\n    return app\n\napp = create_app()\napp.include_router(items.router, prefix='/api')\n",
        ),
        (
            "included by a helper taking the app",
            "from fastapi import FastAPI\nfrom app import items\n\ndef register(app):\n    app.include_router(items.router, prefix='/api')\n\ndef create_app():\n    app = FastAPI()\n    register(app)\n    return app\n",
        ),
        (
            "imported in the factory",
            "from fastapi import FastAPI\n\ndef create_app():\n    from app.items import router\n    app = FastAPI()\n    app.include_router(router, prefix='/api')\n    return app\n",
        ),
        (
            "global app",
            "from fastapi import FastAPI\nfrom app import items\n\ndef setup():\n    global app\n    app = FastAPI()\n\nsetup()\napp.include_router(items.router, prefix='/api')\n",
        ),
    ] {
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/items.py", VIEWS),
                ("app/main.py", main),
            ],
            &[
                ("/api/items/count", Edge("count")),
                ("/items/count", Nothing),
            ],
        );
    }
}

/// A decorator on a router imported through a module that binds no such name.
#[test]
fn issue_250_a_route_on_an_import_that_cannot_be_followed_is_refused() {
    check(
        "unfollowed receiver",
        &[
            ("app/__init__.py", ""),
            ("app/base.py", "def __getattr__(name): ...\n"),
            (
                "app/views.py",
                "from app.base import router\n\n@router.get('/count')\ndef count(): ...\n",
            ),
        ],
        &[("/count", Refused)],
    );
}

/// What is added to one result of a helper is not on its other results.
#[test]
fn issue_251_a_router_mounted_on_a_helpers_result_is_refused() {
    check(
        "helper parent",
        &[
            ("app/__init__.py", ""),
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import APIRouter, FastAPI\nfrom app import items\n\ndef get_api():\n    api = APIRouter()\n    return api\n\nserver = FastAPI()\nv1 = get_api()\nv1.include_router(items.router)\nserver.include_router(get_api(), prefix='/v2')\n",
            ),
        ],
        &[("/v2/items/count", Nothing), ("/count", Refused)],
    );
}

// ── Review of #250/#251 ─────────────────────────────────────────────

/// A library's router included under a name says nothing about the project's
/// own routers, wherever the name is assigned, and whatever a project
/// function is called.
#[test]
fn a_library_router_refuses_nothing_however_it_is_reached() {
    const LIB: &str = "from fastapi import FastAPI\nfrom fastapi_users import FastAPIUsers\nfrom lib import make\n";
    const USERS: &str = "users = FastAPIUsers(get_manager, [backend])\n";
    const FAKE: &str = "class Fake:\n    def get_auth_router(self, backend): ...\n";
    for (tag, main, other) in [
        (
            "assigned",
            format!(
                "{LIB}{USERS}app = FastAPI()\nauth = users.get_auth_router(backend)\napp.include_router(auth, prefix='/auth')\n"
            ),
            "",
        ),
        (
            "assigned from a function",
            format!(
                "{LIB}app = FastAPI()\nextra = make('x', option)\napp.include_router(extra, prefix='/auth')\n"
            ),
            "",
        ),
        (
            "subscripted class",
            format!(
                "{LIB}users = FastAPIUsers[User, int](get_manager, [backend])\napp = FastAPI()\napp.include_router(users.get_auth_router(backend))\n"
            ),
            FAKE,
        ),
        (
            "same name in the project",
            format!(
                "{LIB}{USERS}app = FastAPI()\napp.include_router(users.get_auth_router(backend), prefix='/auth')\n"
            ),
            FAKE,
        ),
        (
            "same name, in a function",
            format!(
                "{LIB}def create_app():\n    users = FastAPIUsers(get_manager, [backend])\n    app = FastAPI()\n    auth = users.get_auth_router(backend)\n    app.include_router(auth, prefix='/auth')\n    return app\n"
            ),
            FAKE,
        ),
    ] {
        check(
            tag,
            &[
                ("app/items.py", VIEWS),
                ("app/main.py", &main),
                ("app/fakes.py", other),
            ],
            &[("/items/count", Edge("count"))],
        );
    }
    // The object comes from another module, and only a test defines the name.
    check(
        "imported object",
        &[
            ("app/__init__.py", ""),
            ("app/items.py", VIEWS),
            (
                "app/auth.py",
                "from fastapi_users import FastAPIUsers\nusers = FastAPIUsers(get_manager, [backend])\n",
            ),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app.auth import users\napp = FastAPI()\napp.include_router(users.get_auth_router(backend))\n",
            ),
            ("app/fakes.py", FAKE),
        ],
        &[("/items/count", Edge("count"))],
    );
    check(
        "a test's fake",
        &[
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import FastAPI\ndef mount(users):\n    app = FastAPI()\n    app.include_router(users.get_auth_router(backend))\n",
            ),
            ("tests/fakes.py", FAKE),
        ],
        &[("/items/count", Edge("count"))],
    );
}

/// The project's own method of that name may return any of its routers.
#[test]
fn a_project_objects_method_is_still_an_unidentified_child() {
    check(
        "project method",
        &[
            ("app/__init__.py", ""),
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app import items\n\nclass Registry:\n    def get_router(self):\n        return items.router\n\nregistry = Registry()\napp = FastAPI()\napp.include_router(registry.get_router(), prefix='/api')\n",
            ),
        ],
        &[("/items/count", Nothing), ("/count", Refused)],
    );
}

/// `app.router` is the application's own router: it has no prefix.
#[test]
fn the_applications_own_router_is_the_application() {
    for (tag, source) in [
        (
            "module",
            "from fastapi import FastAPI\napp = FastAPI()\n\n@app.router.get('/me')\ndef read_me(): ...\n".to_owned(),
        ),
        (
            "any name",
            "from fastapi import FastAPI\nserver = FastAPI()\n\n@server.router.get('/me')\ndef read_me(): ...\n".to_owned(),
        ),
        (
            "factory",
            factory(
                "def create_app():",
                "app = FastAPI()\n@app.router.get('/me')\ndef read_me(): ...\nreturn app",
            ),
        ),
        (
            "parameter",
            "def register(app):\n    @app.router.get('/me')\n    def read_me(): ...\n".to_owned(),
        ),
        (
            "self",
            "from fastapi import FastAPI\nclass S:\n    def __init__(self):\n        self.app = FastAPI()\n        @self.app.router.get('/me')\n        def read_me(): ...\n".to_owned(),
        ),
    ] {
        check(tag, &[("app/main.py", &source)], &[("/me", Edge("read_me"))]);
    }
    check(
        "parent",
        &[
            ("app/__init__.py", ""),
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app import items\n\nserver = FastAPI()\nserver.router.include_router(items.router, prefix='/api')\n",
            ),
        ],
        &[
            ("/api/items/count", Edge("count")),
            ("/items/count", Nothing),
        ],
    );
}

/// Flask's and aiohttp's own classes are not `FastAPI` routers, whatever the
/// variable is called.
#[test]
fn a_local_object_of_another_framework_keeps_its_path() {
    for (tag, source, expect) in [
        (
            "blueprint",
            "from flask import Blueprint\ndef build():\n    api_router = Blueprint('a', __name__)\n    @api_router.route('/me')\n    def read_me(): ...\n    return api_router\n",
            Edge("read_me"),
        ),
        (
            "aiohttp",
            "from aiohttp import web\ndef build():\n    router = web.RouteTableDef()\n    @router.get('/me')\n    def read_me(): ...\n    return router\n",
            Edge("read_me"),
        ),
        (
            "renamed APIRouter",
            "from fastapi import APIRouter as AR\ndef build():\n    users = AR(prefix='/users')\n    @users.get('/me')\n    def read_me(): ...\n    return users\n",
            Refused,
        ),
        (
            "library factory",
            "from lib import make_router\ndef build():\n    router = make_router('/users')\n    @router.get('/me')\n    def read_me(): ...\n    return router\n",
            Refused,
        ),
        (
            "project subclass",
            "from fastapi import APIRouter\nclass Api(APIRouter): ...\ndef build():\n    users = Api(prefix='/users')\n    @users.get('/me')\n    def read_me(): ...\n    return users\n",
            Refused,
        ),
    ] {
        check(tag, &[("app/main.py", source)], &[("/me", expect)]);
    }
}

const CONTROLLER: &str = "from fastapi import APIRouter

class Users:
    def __init__(self):
        self.router = APIRouter(prefix='/users')
        @self.router.get('/me')
        def read_me(): ...
";

/// The router an instance holds, mounted through the instance.
#[test]
fn a_class_controllers_router_composes_when_one_instance_is_mounted() {
    for (tag, mount) in [
        (
            "inline",
            "server.include_router(Users().router, prefix='/api')",
        ),
        (
            "named",
            "users = Users()\nserver.include_router(users.router, prefix='/api')",
        ),
        (
            "in a factory",
            "def setup():\n    users = Users()\n    server.include_router(users.router, prefix='/api')",
        ),
    ] {
        let main = format!(
            "from fastapi import FastAPI\nfrom app.users import Users\n\nserver = FastAPI()\n{mount}\n"
        );
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/users.py", CONTROLLER),
                ("app/main.py", &main),
            ],
            ME,
        );
    }
    check(
        "no prefix anywhere",
        &[
            ("app/__init__.py", ""),
            (
                "app/users.py",
                "from fastapi import APIRouter\n\nclass Users:\n    def __init__(self):\n        self.router = APIRouter()\n        @self.router.get('/me')\n        def read_me(): ...\n",
            ),
            (
                "app/main.py",
                &main_including("from app.users import Users", "Users().router"),
            ),
        ],
        &[("/api/me", Edge("read_me")), ("/me", Nothing)],
    );
}

/// Two instances are two routers, and a subclass may replace the attribute.
#[test]
fn a_class_controllers_router_is_refused_when_which_one_is_not_known() {
    for (tag, mount) in [
        (
            "two instances",
            "server.include_router(Users().router, prefix='/a')\nserver.include_router(Users().router, prefix='/b')",
        ),
        (
            "subclass",
            "class Admin(Users): ...\nserver.include_router(Admin().router, prefix='/a')",
        ),
        (
            "another attribute",
            "server.include_router(Users().public, prefix='/a')",
        ),
    ] {
        let main = format!(
            "from fastapi import FastAPI\nfrom app.users import Users\n\nserver = FastAPI()\n{mount}\n"
        );
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/users.py", CONTROLLER),
                ("app/main.py", &main),
            ],
            &[
                ("/me", Refused),
                ("/a/users/me", Nothing),
                ("/users/me", Nothing),
            ],
        );
    }
}

/// A project router handed to a call whose result is mounted is mounted by
/// code this analysis does not read. Only that router is refused.
#[test]
fn a_router_handed_to_a_call_that_is_mounted_is_refused() {
    for (tag, mount) in [
        (
            "wrapper",
            "server.include_router(VersionedRouter(items.router), prefix='/api')",
        ),
        (
            "wrapper assigned",
            "wrapped = VersionedRouter(items.router)\nserver.include_router(wrapped, prefix='/api')",
        ),
        (
            "wrapper assigned in a function",
            "def setup():\n    wrapped = VersionedRouter(items.router)\n    server.include_router(wrapped, prefix='/api')",
        ),
        (
            "a list",
            "ROUTERS = [items.router]\nserver.include_router(merge(ROUTERS), prefix='/api')",
        ),
        (
            "an inline dict",
            "server.include_router(merge({'items': items.router}), prefix='/api')",
        ),
        (
            "its routes",
            "server.include_router(VersionedRouter(routes=items.router.routes), prefix='/api')",
        ),
        (
            "a nested call",
            "server.include_router(merge(wrap(items.router)), prefix='/api')",
        ),
        (
            "an earlier call",
            "first = wrap(items.router)\nserver.include_router(merge(first), prefix='/api')",
        ),
        (
            "in a helper",
            "def build():\n    return merge(items.router)\nserver.include_router(build(), prefix='/api')",
        ),
        (
            "the object's constructor",
            "versions = Versions(items.router)\nserver.include_router(versions.build(), prefix='/api')",
        ),
    ] {
        let main = format!(
            "from fastapi import FastAPI\nfrom lib import VersionedRouter, Versions, merge, wrap\nfrom app import items\n\nserver = FastAPI()\n{mount}\n"
        );
        check(
            tag,
            &[
                ("app/__init__.py", ""),
                ("app/items.py", VIEWS),
                (
                    "app/health.py",
                    "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get('/health')\ndef health(): ...\n",
                ),
                ("app/main.py", &main),
            ],
            &[
                ("/items/count", Nothing),
                ("/count", Refused),
                ("/health", Edge("health")),
            ],
        );
    }
}

/// The application handed to a library is not a router that may be mounted.
#[test]
fn an_application_handed_to_a_call_keeps_its_routes() {
    check(
        "application argument",
        &[(
            "app/main.py",
            "from fastapi import FastAPI\nfrom lib import admin\n\napp = FastAPI()\napp.include_router(admin(app), prefix='/admin')\n\n@app.get('/me')\ndef read_me(): ...\n",
        )],
        &[("/me", Edge("read_me"))],
    );
}

/// Reading a mounted router's prefix does not mount it again.
#[test]
fn a_router_whose_prefix_is_read_keeps_its_mount() {
    check(
        "prefix read",
        &[
            ("app/__init__.py", ""),
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import APIRouter, FastAPI\nfrom app import items\n\nserver = FastAPI()\nextra = APIRouter(prefix=items.router.prefix + '/extra')\nserver.include_router(extra)\nserver.include_router(items.router, prefix='/api')\n",
            ),
        ],
        &[
            ("/api/items/count", Edge("count")),
            ("/items/count", Nothing),
        ],
    );
}

/// The documented limit: a list filled by a call shows nothing of what it
/// holds.
#[test]
fn a_router_reaching_a_call_through_a_list_filled_later_is_not_seen() {
    check(
        "list filled later",
        &[
            ("app/__init__.py", ""),
            ("app/items.py", VIEWS),
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom lib import merge\nfrom app import items\n\nserver = FastAPI()\nROUTERS = []\nROUTERS.append(items.router)\nserver.include_router(merge(ROUTERS), prefix='/api')\n",
            ),
        ],
        &[("/items/count", Edge("count"))],
    );
}

/// A route added by a call gets the mounts of its router (#323).
#[test]
fn a_route_added_by_a_call_is_composed() {
    check(
        "add_api_route",
        &[(
            "app/main.py",
            "from fastapi import APIRouter, FastAPI\n\ndef read_me(): ...\n\ndef create_app():\n    app = FastAPI()\n    users = APIRouter(prefix='/users')\n    users.add_api_route('/me', read_me)\n    app.include_router(users, prefix='/api')\n    return app\n",
        )],
        &[("/api/users/me", Edge("read_me")), ("/me", Nothing)],
    );
}

/// Flask's `url_prefix` is read, at module scope and in a factory (#285);
/// `flask_blueprints.rs` has the rest.
#[test]
fn a_flask_blueprint_prefix_is_read() {
    for source in [
        "from flask import Blueprint, Flask\n\nbp = Blueprint('users', __name__, url_prefix='/users')\n\n@bp.route('/me')\ndef read_me(): ...\n",
        "from flask import Blueprint, Flask\n\ndef create_app():\n    app = Flask(__name__)\n    bp = Blueprint('users', __name__, url_prefix='/users')\n    @bp.route('/me')\n    def read_me(): ...\n    app.register_blueprint(bp)\n    return app\n",
    ] {
        check(
            "blueprint",
            &[("app/main.py", source)],
            &[("/users/me", Edge("read_me")), ("/me", Nothing)],
        );
    }
}

// ── A router handed to a function that adds routes to it ────────────

const HEAD: &str = "from fastapi import APIRouter, FastAPI\napp = FastAPI()\n";
/// Adds `/me` to the router it is given.
const ADD: &str = "def add(router: APIRouter):\n    @router.get('/me')\n    def read_me(): ...\n";
const API: &str = "api = APIRouter(prefix='/api')\napp.include_router(api)\n";

/// The route is served where the argument of each call is.
#[test]
#[allow(clippy::too_many_lines)] // one table of source forms
fn a_route_on_a_parameter_is_served_where_the_argument_is() {
    type Case = (&'static str, String, &'static [(&'static str, Expect)]);
    const ROOT: &[(&str, Expect)] = &[("/me", Edge("read_me")), ("/api/me", Nothing)];
    const UNDER_API: &[(&str, Expect)] = &[("/api/me", Edge("read_me")), ("/me", Nothing)];
    let unannotated = ADD.replace(": APIRouter", "");
    let cases: Vec<Case> = vec![
        ("the application's router", format!("{HEAD}{ADD}add(app.router)\n"), ROOT),
        ("the application", format!("{HEAD}{ADD}add(app)\n"), ROOT),
        ("a prefix of its own", format!("{HEAD}{ADD}{API}add(api)\n"), UNDER_API),
        ("no annotation", format!("{HEAD}{unannotated}{API}add(api)\n"), UNDER_API),
        (
            "a name that says nothing",
            format!("{HEAD}{}{API}add(api)\n", unannotated.replace("router", "target")),
            UNDER_API,
        ),
        (
            "no prefix, mounted with none",
            format!("{HEAD}{ADD}api = APIRouter()\nadd(api)\napp.include_router(api)\n"),
            ROOT,
        ),
        (
            "no prefix, mounted under one",
            format!("{HEAD}{ADD}router = APIRouter()\nadd(router)\napp.include_router(router, prefix='/api')\n"),
            UNDER_API,
        ),
        ("a keyword", format!("{HEAD}{ADD}{API}add(router=api)\n"), UNDER_API),
        (
            "after another argument",
            format!("{HEAD}{}{API}add('x', api)\nadd('y', router=api)\n", ADD.replace("(router", "(tag, router")),
            UNDER_API,
        ),
        (
            "keyword only",
            format!("{HEAD}{}{API}add(router=api)\n", ADD.replace("(router", "(*, router")),
            UNDER_API,
        ),
        (
            "two prefixes",
            format!("{HEAD}{ADD}{API}add(api)\nadd(app)\n"),
            &[("/me", Edge("read_me")), ("/api/me", Edge("read_me"))],
        ),
        ("one prefix twice", format!("{HEAD}{ADD}{API}add(api)\nadd(api)\n"), UNDER_API),
        (
            "through another function",
            format!("{HEAD}{ADD}def add_all(router):\n    add(router)\n{API}add_all(api)\n"),
            UNDER_API,
        ),
        (
            "called in a factory",
            format!("from fastapi import APIRouter, FastAPI\n{ADD}def create_app():\n    app = FastAPI()\n    r = APIRouter(prefix='/api')\n    add(r)\n    app.include_router(r)\n    return app\n"),
            UNDER_API,
        ),
        (
            "declared in the factory",
            "from fastapi import APIRouter, FastAPI\ndef create_app():\n    def add(router):\n        @router.get('/me')\n        def read_me(): ...\n    app = FastAPI()\n    r = APIRouter(prefix='/api')\n    add(r)\n    app.include_router(r)\n    return app\n".to_owned(),
            UNDER_API,
        ),
        (
            "a method of a new instance",
            format!("{HEAD}{METHOD}{API}Users().add(api)\n"),
            UNDER_API,
        ),
        (
            "a method of an instance",
            format!("{HEAD}{METHOD}{API}users = Users()\nusers.add(router=api)\n"),
            UNDER_API,
        ),
        (
            "a method of self",
            format!("{HEAD}{API}{METHOD}    def start(self):\n        self.add(api)\n"),
            UNDER_API,
        ),
        (
            "a call that only shares the name",
            format!("import registry\n{HEAD}{ADD}{API}add(api)\nregistry.add(app)\n"),
            UNDER_API,
        ),
    ];
    for (tag, source, expected) in &cases {
        check(tag, &[("app/main.py", source)], expected);
    }
}

const METHOD: &str = "class Users:\n    def add(self, router):\n        @router.get('/me')\n        def read_me(): ...\n";

#[test]
fn a_route_on_a_parameter_follows_a_call_in_another_module() {
    let routes = format!("from fastapi import APIRouter\n{ADD}");
    for (import, call) in [
        ("from .crud import add", "add(api)"),
        ("from app.crud import add as attach", "attach(api)"),
        ("from . import crud", "crud.add(router=api)"),
        ("import app.crud", "app.crud.add(api)"),
    ] {
        let main = format!(
            "from fastapi import APIRouter, FastAPI\n{import}\n\nserver = FastAPI()\napi = APIRouter(prefix='/api')\n{call}\nserver.include_router(api)\n"
        );
        check(
            import,
            &[
                ("app/__init__.py", ""),
                ("app/crud.py", &routes),
                ("app/main.py", &main),
            ],
            &[("/api/me", Edge("read_me")), ("/me", Nothing)],
        );
    }
    // The application comes from a third module, and the calling file builds
    // no router.
    for (name, call) in [("app", "add(app.router)"), ("server", "add(server)")] {
        let server = format!("from fastapi import FastAPI\n{name} = FastAPI()\n");
        let main = format!("from .server import {name}\nfrom .crud import add\n{call}\n");
        check(
            call,
            &[
                ("app/crud.py", &routes),
                ("app/server.py", &server),
                ("app/main.py", &main),
            ],
            &[("/me", Edge("read_me"))],
        );
    }
    // There, a parameter still hides the import of the same name.
    check(
        "a parameter of the caller",
        &[
            ("app/crud.py", &routes),
            (
                "app/server.py",
                "from fastapi import FastAPI\napp = FastAPI()\n",
            ),
            (
                "app/main.py",
                "from .server import app\nfrom .crud import add\ndef go(app):\n    add(app)\n",
            ),
        ],
        &[("/me", Refused)],
    );
}

/// Unless every call is read and passes a router whose prefix is known, the
/// route's path is not.
#[test]
#[allow(clippy::too_many_lines)] // one table of source forms
fn a_route_on_a_parameter_is_refused_when_a_call_is_not_read() {
    for (tag, rest) in [
        ("no call", String::new()),
        ("an argument that is not followed", "add(pick())\n".to_owned()),
        ("one call read, one not", "add(api)\nadd(pick())\n".to_owned()),
        ("unpacked arguments", "add(*ROUTERS)\n".to_owned()),
        ("unpacked keywords", "add(api, **OPTIONS)\n".to_owned()),
        ("an argument left out", "add()\n".to_owned()),
        ("a loop variable", "for r in ROUTERS:\n    add(r)\n".to_owned()),
        ("a value as well", "add(api)\nHOOKS = [add]\n".to_owned()),
        ("an alias", "add(api)\nattach = add\nattach(app)\n".to_owned()),
        ("an argument of another call", "add(api)\nlater(add)\n".to_owned()),
        ("run later", "add(api)\nhook = lambda: add(app)\n".to_owned()),
        (
            "a router whose prefix is not known",
            "r = APIRouter(prefix=PREFIX)\napp.include_router(r)\nadd(r)\n".to_owned(),
        ),
        (
            "a router mounted twice",
            "r = APIRouter()\napp.include_router(r, prefix='/a')\napp.include_router(r, prefix='/b')\nadd(r)\n".to_owned(),
        ),
        ("only itself", "def go(router):\n    go(router)\n    add(router)\n".to_owned()),
    ] {
        let source = format!("{HEAD}{ADD}{API}{rest}");
        check(
            tag,
            &[("app/main.py", &source)],
            &[("/me", Refused), ("/api/me", Nothing)],
        );
    }
    let decorated = format!("{HEAD}{API}@hook\n{ADD}add(api)\n");
    let coroutine = format!("{HEAD}{API}async {ADD}add(api)\n");
    let twice = format!("{HEAD}{API}{ADD}{ADD}add(api)\n");
    let rebound = format!(
        "{HEAD}{API}def add(router=None):\n    router = router or APIRouter()\n    @router.get('/me')\n    def read_me(): ...\nadd(api)\n"
    );
    let unknown_object = format!("{HEAD}{API}{METHOD}def go(users):\n    users.add(api)\n");
    let subclass =
        format!("{HEAD}{API}{METHOD}class More(Users): ...\nMore().add(api)\nUsers().add(api)\n");
    for (tag, source) in [
        ("decorated", &decorated),
        ("a coroutine", &coroutine),
        ("declared twice", &twice),
        ("rebound", &rebound),
        ("a method of an unknown object", &unknown_object),
        ("a method of a subclass", &subclass),
    ] {
        check(
            tag,
            &[("app/main.py", source)],
            &[("/me", Refused), ("/api/me", Nothing)],
        );
    }
}

#[test]
fn a_route_on_a_parameter_is_refused_when_another_module_keeps_the_function() {
    let main = format!("{HEAD}{ADD}{API}add(api)\n");
    for (tag, path, other, expect) in [
        (
            "named",
            "app/hooks.py",
            "from .main import add\nHOOKS = [add]\n",
            Refused,
        ),
        (
            "through its module",
            "app/hooks.py",
            "from . import main\nHOOKS = [main.add]\n",
            Refused,
        ),
        (
            "called unread",
            "app/hooks.py",
            "from .main import add\nadd(pick())\n",
            Refused,
        ),
        // A test's own application says nothing about the deployed path.
        (
            "in a test",
            "tests/test_main.py",
            "from app.main import add\nadd(pick())\nHOOKS = [add]\n",
            Nothing,
        ),
        (
            "re-exported",
            "app/hooks.py",
            "from .main import add\n__all__ = ['add']\n",
            Nothing,
        ),
    ] {
        let served = if matches!(expect, Refused) {
            Nothing
        } else {
            Edge("read_me")
        };
        check(
            tag,
            &[("app/main.py", &main), (path, other)],
            &[("/me", expect), ("/api/me", served)],
        );
    }
    // Called by a test only.
    check(
        "only in a test",
        &[
            ("app/main.py", &format!("{HEAD}{ADD}{API}")),
            (
                "tests/test_main.py",
                "from app.main import add, api\nadd(api)\n",
            ),
        ],
        &[("/me", Refused), ("/api/me", Nothing)],
    );
}

/// A parameter that is neither annotated nor named as a router is taken for
/// the application, until a call shows it given a router with a path of its
/// own.
#[test]
fn a_parameter_that_says_nothing_is_refused_once_it_is_given_a_mounted_router() {
    let add = ADD
        .replace("router: APIRouter", "target")
        .replace("@router", "@target");
    for (tag, calls, expect) in [
        ("no call", "", Edge("read_me")),
        ("a call that is not read", "add(pick())\n", Edge("read_me")),
        ("one read, one not", "add(api)\nadd(pick())\n", Refused),
        ("one not read, one read", "add(pick())\nadd(api)\n", Refused),
    ] {
        let source = format!("{HEAD}{add}{API}{calls}");
        check(
            tag,
            &[("app/main.py", &source)],
            &[("/me", expect), ("/api/me", Nothing)],
        );
    }
}
