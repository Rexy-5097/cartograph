//! Issues #250 and #251, through the real pipeline: a router reached through
//! a re-export, and a router built inside a function, is joined to the path
//! the application serves it on, or refused as an unresolved mount. It is
//! never left at the path in its decorator.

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

// ── Documented limits (docs/resolver/routers.md) ────────────────────

/// A route added by a call is not read, so nothing is claimed for it.
#[test]
fn a_route_added_by_a_call_is_not_observed() {
    check(
        "add_api_route",
        &[(
            "app/main.py",
            "from fastapi import APIRouter, FastAPI\n\ndef read_me(): ...\n\ndef create_app():\n    app = FastAPI()\n    users = APIRouter(prefix='/users')\n    users.add_api_route('/me', read_me)\n    app.include_router(users, prefix='/api')\n    return app\n",
        )],
        &[("/api/users/me", Nothing), ("/me", Nothing)],
    );
}

/// Flask's `url_prefix` and `register_blueprint` are not read, at module
/// scope or in a factory: the route keeps the path in its decorator.
#[test]
fn a_flask_blueprint_prefix_is_not_read() {
    for source in [
        "from flask import Blueprint, Flask\n\nbp = Blueprint('users', __name__, url_prefix='/users')\n\n@bp.route('/me')\ndef read_me(): ...\n",
        "from flask import Blueprint, Flask\n\ndef create_app():\n    app = Flask(__name__)\n    bp = Blueprint('users', __name__, url_prefix='/users')\n    @bp.route('/me')\n    def read_me(): ...\n    app.register_blueprint(bp)\n    return app\n",
    ] {
        check(
            "blueprint",
            &[("app/main.py", source)],
            &[("/me", Edge("read_me")), ("/users/me", Nothing)],
        );
    }
}
