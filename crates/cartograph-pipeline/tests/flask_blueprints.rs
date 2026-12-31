//! Issue #285, through the real pipeline: a route on a Flask blueprint is
//! joined to the path the application serves it on, or refused as an
//! unresolved mount. Every expectation is what Flask 3.0.3 answers for the same
//! source; a refusal is a prefix this analysis does not read.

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
            "cartograph-flask-blueprints-{}-{}-{:?}",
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

/// `app.py`: the imports, a blueprint made by `blueprint` with a `/login`
/// route, an application, and `rest`.
fn module(blueprint: &str, rest: &str) -> String {
    format!(
        "from flask import Blueprint, Flask\n\n{blueprint}\n\n@bp.route('/login')\ndef login(): ...\n\napp = Flask(__name__)\n{rest}\n"
    )
}

const PLAIN: &str = "bp = Blueprint('auth', __name__)";
const PREFIXED: &str = "bp = Blueprint('auth', __name__, url_prefix='/auth')";

fn check_module(tag: &str, blueprint: &str, rest: &str, expected: &[(&str, Expect)]) {
    check(tag, &[("app.py", &module(blueprint, rest))], expected);
}

const UNDER_AUTH: &[(&str, Expect)] = &[("/auth/login", Edge("login")), ("/login", Nothing)];
const AT_ROOT: &[(&str, Expect)] = &[("/login", Edge("login")), ("/auth/login", Nothing)];
const REFUSED: &[(&str, Expect)] = &[("/login", Refused), ("/auth/login", Nothing)];

// ── The prefix ──────────────────────────────────────────────────────

/// The issue's two forms, and every way of writing the same thing.
#[test]
fn a_blueprint_is_served_under_its_url_prefix() {
    let registered = "app.register_blueprint(bp, url_prefix='/auth')";
    let bare = "app.register_blueprint(bp)";
    for (tag, blueprint, rest) in [
        ("registration", PLAIN, registered),
        ("constructor", PREFIXED, bare),
        (
            "none",
            PREFIXED,
            "app.register_blueprint(bp, url_prefix=None)",
        ),
        (
            "keyword child",
            PLAIN,
            "app.register_blueprint(url_prefix='/auth', blueprint=bp)",
        ),
        (
            "positional",
            "bp = Blueprint('auth', __name__, None, None, None, '/auth')",
            bare,
        ),
        (
            "trailing slash",
            PLAIN,
            "app.register_blueprint(bp, url_prefix='/auth/')",
        ),
        (
            "adjacent literals",
            PLAIN,
            "app.register_blueprint(bp, url_prefix='/au' 'th')",
        ),
        (
            "annotated",
            "bp: Blueprint = Blueprint('auth', __name__, url_prefix='/auth')",
            bare,
        ),
        (
            "own class",
            "class ApiBlueprint(Blueprint):\n    pass\n\nbp = ApiBlueprint('auth', __name__, url_prefix='/auth')",
            bare,
        ),
        (
            "module class",
            "import flask\nbp = flask.Blueprint('auth', __name__, url_prefix='/auth')",
            bare,
        ),
        (
            "renamed class",
            "from flask import Blueprint as BP\nbp = BP('auth', __name__, url_prefix='/auth')",
            bare,
        ),
        ("never registered in sight", PREFIXED, ""),
    ] {
        check_module(tag, blueprint, rest, UNDER_AUTH);
    }
    check_module("no prefix", PLAIN, bare, AT_ROOT);
}

/// A registration's prefix replaces the blueprint's; `FastAPI` joins the two.
#[test]
fn a_registration_replaces_the_blueprints_own_prefix() {
    check_module(
        "replaced",
        PREFIXED,
        "app.register_blueprint(bp, url_prefix='/two')",
        &[
            ("/two/login", Edge("login")),
            ("/two/auth/login", Nothing),
            ("/auth/login", Nothing),
            ("/login", Nothing),
        ],
    );
    check_module(
        "emptied",
        PREFIXED,
        "app.register_blueprint(bp, url_prefix='')",
        AT_ROOT,
    );
    check_module(
        "an unread one replaced",
        "import os\nbp = Blueprint('auth', __name__, url_prefix=os.environ['P'])",
        "app.register_blueprint(bp, url_prefix='/auth')",
        UNDER_AUTH,
    );
}

/// A prefix that is not read refuses. The route is not left at `/login`.
#[test]
fn a_prefix_that_is_not_read_refuses() {
    let bare = "app.register_blueprint(bp)";
    for (tag, blueprint, rest) in [
        (
            "variable",
            PLAIN,
            "app.register_blueprint(bp, url_prefix=PREFIX)",
        ),
        (
            "format",
            PLAIN,
            "app.register_blueprint(bp, url_prefix=f'/{NAME}')",
        ),
        ("options", PLAIN, "app.register_blueprint(bp, **OPTIONS)"),
        (
            "constructor variable",
            "bp = Blueprint('auth', __name__, url_prefix=PREFIX)",
            bare,
        ),
        (
            "constructor options",
            "bp = Blueprint('auth', __name__, **OPTIONS)",
            bare,
        ),
        ("constructor arguments", "bp = Blueprint(*ARGUMENTS)", bare),
        (
            "helper",
            "def make():\n    return Blueprint('auth', __name__, url_prefix='/auth')\n\nbp = make()",
            bare,
        ),
        (
            "class with its own prefix",
            "class ApiBlueprint(Blueprint):\n    def __init__(self, name):\n        super().__init__(name, __name__, url_prefix='/auth')\n\nbp = ApiBlueprint('auth')",
            bare,
        ),
        (
            "two prefixes",
            PLAIN,
            "app.register_blueprint(bp, url_prefix='/v1', name='v1')\napp.register_blueprint(bp, url_prefix='/v2')",
        ),
        (
            "one of two names",
            "bp = Blueprint('auth', __name__, url_prefix='/a')\nbp = Blueprint('auth', __name__, url_prefix='/b')",
            bare,
        ),
    ] {
        check_module(tag, blueprint, rest, REFUSED);
    }
}

/// An empty rule is served at the prefix as written, and `/` below it.
#[test]
fn an_empty_rule_is_served_at_the_prefix() {
    let source = "from flask import Blueprint, Flask\nbp = Blueprint('a', __name__, url_prefix='/items')\n@bp.route('')\ndef items(): ...\nb2 = Blueprint('b', __name__, url_prefix='/users')\n@b2.route('/')\ndef users(): ...\napp = Flask(__name__)\napp.register_blueprint(bp)\napp.register_blueprint(b2)\n";
    check(
        "empty rule",
        &[("app.py", source)],
        &[
            ("/items", Edge("items")),
            ("/users/", Edge("users")),
            ("/", Nothing),
        ],
    );
}

// ── Nesting ─────────────────────────────────────────────────────────

#[test]
fn a_nested_blueprint_has_its_parents_prefix_before_it() {
    let nested = |own: &str, inner: &str, outer: &str| {
        format!(
            "api = Blueprint('api', __name__{own})\napi.register_blueprint(bp{inner})\napp.register_blueprint(api{outer})"
        )
    };
    let path = |served: &'static str| {
        [
            (served, Edge("login")),
            ("/login", Nothing),
            ("/auth/login", Nothing),
        ]
    };
    for (tag, own, inner, outer, served) in [
        (
            "both constructors",
            ", url_prefix='/api'",
            "",
            "",
            "/api/auth/login",
        ),
        (
            "both registrations",
            ", url_prefix='/api'",
            ", url_prefix='/b'",
            ", url_prefix='/v2'",
            "/v2/b/login",
        ),
        (
            "one slash",
            ", url_prefix='/api/'",
            ", url_prefix='b'",
            "",
            "/api/b/login",
        ),
    ] {
        check_module(tag, PREFIXED, &nested(own, inner, outer), &path(served));
    }
    check_module(
        "parent without one",
        PREFIXED,
        &nested("", "", ""),
        UNDER_AUTH,
    );
    check_module(
        "parent with an unread one",
        PREFIXED,
        &nested(", url_prefix=PREFIX", "", ""),
        REFUSED,
    );
}

/// `app` in the function is the blueprint its call passes.
#[test]
fn a_parameter_is_the_blueprint_its_calls_pass() {
    let attach = "def attach(app):\n    app.register_blueprint(bp)\n\napi = Blueprint('api', __name__, url_prefix='/api')\nattach(api)\napp.register_blueprint(api)";
    check_module(
        "passed blueprint",
        PREFIXED,
        attach,
        &[
            ("/api/auth/login", Edge("login")),
            ("/auth/login", Nothing),
            ("/login", Nothing),
        ],
    );
    check_module(
        "a call that is not seen",
        PREFIXED,
        "def attach(parent):\n    parent.register_blueprint(bp)",
        REFUSED,
    );
}

// ── What registers it ───────────────────────────────────────────────

/// Registering is nearly always done in a function, on an application that is
/// handed to it, held by an object or made by a call.
#[test]
fn the_application_is_known_by_what_it_is_or_its_name() {
    let register = "register_blueprint(bp, url_prefix='/auth')";
    for (tag, rest) in [
        (
            "factory",
            format!(
                "def create_app():\n    web = Flask(__name__)\n    web.{register}\n    return web"
            ),
        ),
        (
            "two factories",
            format!(
                "def one():\n    app = Flask('a')\n    app.{register}\n\ndef two():\n    app = Flask('b')\n    app.{register}"
            ),
        ),
        (
            "parameter",
            format!("def init_app(app):\n    app.{register}"),
        ),
        (
            "parameter by its call",
            format!("def attach(target):\n    target.{register}\n\nattach(app)"),
        ),
        (
            "held by an object",
            format!("class Server:\n    def run(self):\n        self.app.{register}"),
        ),
        (
            "subclass",
            format!("class Web(Flask):\n    def setup(self):\n        self.{register}"),
        ),
        (
            "current_app",
            format!("from flask import current_app\ncurrent_app.{register}"),
        ),
        ("made by a call", format!("create_app().{register}")),
        (
            "flask-smorest",
            format!("from flask_smorest import Api\napi = Api(app)\napi.{register}"),
        ),
    ] {
        check_module(tag, PLAIN, &rest, UNDER_AUTH);
    }
}

const AUTH: &str = "from flask import Blueprint
bp = Blueprint('auth', __name__, url_prefix='/auth')
@bp.route('/login')
def login(): ...
";
const PAGES: &str = "from flask import Blueprint
bp = Blueprint('pages', __name__)
@bp.route('/about')
def about(): ...
";

/// One package of two modules, registered by `app/__init__.py`.
fn check_package(tag: &str, init: &str, expected: &[(&str, Expect)]) {
    let init = format!("from flask import Flask\n{init}");
    let files = [
        ("app/__init__.py", init.as_str()),
        ("app/auth.py", AUTH),
        ("app/pages.py", PAGES),
    ];
    check(tag, &files, expected);
}

/// A registration that adds no prefix leaves every blueprint at its own,
/// whichever it is of. One that adds one may be of any not seen registered.
#[test]
fn an_unidentified_registration_refuses_only_when_it_adds_a_prefix() {
    let kept = [
        ("/auth/login", Edge("login")),
        ("/login", Nothing),
        ("/about", Edge("about")),
    ];
    for (tag, init) in [
        (
            "loop",
            "from app import auth, pages\napp = Flask(__name__)\nfor b in (auth.bp, pages.bp):\n    app.register_blueprint(b)\n",
        ),
        (
            "one name twice",
            "app = Flask(__name__)\nfrom app.auth import bp\napp.register_blueprint(bp)\nfrom app.pages import bp\napp.register_blueprint(bp)\n",
        ),
        (
            "import_module",
            "from importlib import import_module\ndef create_app():\n    app = Flask(__name__)\n    for name in ('auth', 'pages'):\n        app.register_blueprint(import_module(f'app.{name}').bp)\n    return app\n",
        ),
    ] {
        check_package(tag, init, &kept);
    }
    check_package(
        "prefixed loop",
        "from app import auth, pages\napp = Flask(__name__)\nfor b in (auth.bp, pages.bp):\n    app.register_blueprint(b, url_prefix='/x')\n",
        &[
            ("/login", Refused),
            ("/auth/login", Nothing),
            ("/about", Refused),
        ],
    );
    check_package(
        "one seen",
        "from app.pages import bp as pages\nfrom app import others\napp = Flask(__name__)\napp.register_blueprint(pages, url_prefix='/p')\napp.register_blueprint(others[0], url_prefix='/x')\n",
        &[
            ("/p/about", Edge("about")),
            ("/about", Nothing),
            ("/login", Refused),
        ],
    );
}

/// The blueprint and its routes in different modules of a package, and a
/// submodule named through the package that imports it.
#[test]
fn a_blueprint_is_followed_across_modules() {
    let factory = "from flask import Flask\n\ndef create_app():\n    app = Flask(__name__)\n    from app.auth import bp as auth_bp\n    app.register_blueprint(auth_bp, url_prefix='/auth')\n    return app\n";
    check(
        "package",
        &[
            ("app/__init__.py", factory),
            (
                "app/auth/__init__.py",
                "from flask import Blueprint\nbp = Blueprint('auth', __name__)\nfrom app.auth import routes\n",
            ),
            (
                "app/auth/routes.py",
                "from app.auth import bp\n@bp.route('/login')\ndef login(): ...\n",
            ),
        ],
        UNDER_AUTH,
    );
    let through = "from flask import Flask\nfrom app import auth, pages\n\ndef register_blueprints(app):\n    app.register_blueprint(auth.views.bp, url_prefix='/v')\n    app.register_blueprint(pages.views.bp)\n";
    let expected = [
        ("/v/login", Edge("login")),
        ("/auth/login", Nothing),
        ("/login", Nothing),
        ("/about", Edge("about")),
    ];
    let views = |auth: &'static str| {
        [
            ("app/__init__.py", through),
            ("app/auth/__init__.py", auth),
            ("app/auth/views.py", AUTH),
            ("app/pages/__init__.py", "from . import views\n"),
            ("app/pages/views.py", PAGES),
        ]
    };
    check("submodule", &views("from . import views\n"), &expected);
    // `auth.views` is something else here, so which blueprint is registered
    // under `/v` is not known.
    check(
        "not the submodule",
        &views("from . import views\nviews = other\n"),
        &[
            ("/v/login", Nothing),
            ("/login", Refused),
            ("/about", Edge("about")),
        ],
    );
}

/// Neither framework's unidentified mounts say anything of the other's.
#[test]
fn flask_and_fastapi_do_not_refuse_each_other() {
    let api = "from fastapi import APIRouter, FastAPI\nrouter = APIRouter(prefix='/items')\n@router.get('/count')\ndef count(): ...\nserver = FastAPI()\n";
    let flask = module(PREFIXED, "");
    check(
        "unidentified router",
        &[
            ("web.py", &flask),
            (
                "api.py",
                &format!("{api}for r in ROUTERS:\n    server.include_router(r)\n"),
            ),
        ],
        &[("/auth/login", Edge("login")), ("/count", Refused)],
    );
    let flask = module(
        PREFIXED,
        "for b in BLUEPRINTS:\n    app.register_blueprint(b, url_prefix='/x')",
    );
    check(
        "unidentified blueprint",
        &[("web.py", &flask), ("api.py", api)],
        &[("/login", Refused), ("/items/count", Edge("count"))],
    );
}

/// A test's own application says nothing of where the blueprint is served.
#[test]
fn a_registration_in_a_test_does_not_count() {
    check(
        "test application",
        &[
            (
                "app.py",
                &module(PLAIN, "app.register_blueprint(bp, url_prefix='/auth')"),
            ),
            (
                "tests/test_auth.py",
                "from flask import Flask\nfrom app import bp\n\ndef client():\n    app = Flask(__name__)\n    app.register_blueprint(bp, url_prefix='/t')\n    return app\n",
            ),
        ],
        &[
            ("/auth/login", Edge("login")),
            ("/t/login", Nothing),
            ("/login", Nothing),
        ],
    );
}

/// Sanic's blueprints follow other rules, and stay as they were.
#[test]
fn sanic_blueprints_are_left_alone() {
    let source = "from sanic import Blueprint, Sanic\nbp = Blueprint('auth')\n@bp.get('/login')\nasync def login(request): ...\napp = Sanic('x')\napp.blueprint(bp)\n";
    check("sanic", &[("app.py", source)], &[("/login", Edge("login"))]);
}

// ── Found in review ─────────────────────────────────────────────────

/// What comes from outside the project, or from a class derived from a
/// blueprint's however far, may have a prefix, and is not the application.
#[test]
fn a_parent_that_may_be_a_blueprint_refuses() {
    let register = "api.register_blueprint(bp)\napp.register_blueprint(api)";
    let deep = "class Base(Blueprint):\n    pass\n\nclass Group(Base):\n    pass\n";
    for (tag, rest) in [
        ("imported", format!("from extlib import api\n{register}")),
        (
            "made by a library",
            format!("from extlib import make_group\napi = make_group('/api')\n{register}"),
        ),
        (
            "made by a library's module",
            format!("import extlib\napi = extlib.make_group('/api')\n{register}"),
        ),
        (
            "derived twice",
            format!("{deep}api = Group('api', __name__, url_prefix='/api')\n{register}"),
        ),
        (
            "self, derived twice",
            format!(
                "{deep}class Api(Group):\n    def setup(self):\n        self.register_blueprint(bp)"
            ),
        ),
    ] {
        check_module(tag, PREFIXED, &rest, REFUSED);
    }
}

/// A loop's or a comprehension's `bp` is not the module's.
#[test]
fn a_loop_variable_is_not_the_blueprint_of_that_name() {
    let other = "other = Blueprint('o', __name__)\n@other.route('/o')\ndef o(): ...\n";
    for (tag, each) in [
        (
            "loop",
            "for bp in (other,):\n    app.register_blueprint(bp, url_prefix='/x')",
        ),
        (
            "comprehension",
            "[app.register_blueprint(bp, url_prefix='/x') for bp in (other,)]",
        ),
        (
            "assigned again",
            "bp = pick(other)\napp.register_blueprint(bp, url_prefix='/x')",
        ),
    ] {
        check_module(
            tag,
            PLAIN,
            &format!("{other}{each}"),
            &[("/x/login", Nothing), ("/login", Refused), ("/o", Refused)],
        );
        // Registered before the name was given to another.
        check_module(
            &format!("{tag}, registered first"),
            PLAIN,
            &format!("{other}app.register_blueprint(bp)\n{each}"),
            &[
                ("/login", Edge("login")),
                ("/x/login", Nothing),
                ("/o", Refused),
            ],
        );
    }
}

/// A constructor of the project's may set the prefix, wherever it is found.
#[test]
fn a_constructor_that_may_set_the_prefix_refuses() {
    check_module(
        "mixin",
        "class Mix:\n    def __init__(self, *a, **k):\n        k['url_prefix'] = '/api'\n        super().__init__(*a, **k)\n\nclass ApiBlueprint(Mix, Blueprint):\n    pass\n\nbp = ApiBlueprint('auth', __name__)",
        "app.register_blueprint(bp)",
        REFUSED,
    );
    let kinds = "from flask import Blueprint\nclass ApiBlueprint(Blueprint):\n    def __init__(self, name):\n        super().__init__(name, __name__, url_prefix='/api')\n";
    let views = "from app import kinds\nbp = kinds.ApiBlueprint('auth')\n@bp.route('/login')\ndef login(): ...\n";
    let files = |register: &'static str| {
        [
            ("app/__init__.py", register),
            ("app/kinds.py", kinds),
            ("app/views.py", views),
        ]
    };
    check(
        "through its module",
        &files(
            "from flask import Flask\ndef create_app():\n    app = Flask(__name__)\n    from app.views import bp\n    app.register_blueprint(bp)\n",
        ),
        &[("/login", Refused), ("/api/login", Nothing)],
    );
    check(
        "replaced",
        &files(
            "from flask import Flask\ndef create_app():\n    app = Flask(__name__)\n    from app.views import bp\n    app.register_blueprint(bp, url_prefix='/auth')\n",
        ),
        UNDER_AUTH,
    );
}

/// `bp` says nothing in a project without blueprints.
#[test]
fn the_name_bp_means_nothing_without_flask() {
    let source = "def register(api_bp):\n    @api_bp.get('/me')\n    def read_me(): ...\n";
    check(
        "no flask",
        &[("app.py", source)],
        &[("/me", Edge("read_me"))],
    );
}

/// Blueprints that each register several others are met many times, and
/// composed once: asked anew each time, these take minutes.
#[test]
fn blueprints_registered_on_many_others_are_composed_once() {
    use std::fmt::Write as _;
    let mut source = String::from("from flask import Blueprint, Flask\napp = Flask(__name__)\n");
    for level in 0..11 {
        for n in 0..5 {
            let _ = writeln!(
                source,
                "b{level}_{n} = Blueprint('b{level}_{n}', __name__, url_prefix='/l{level}')"
            );
            for parent in 0..5 {
                let _ = match level {
                    0 => writeln!(source, "app.register_blueprint(b0_{n})"),
                    _ => writeln!(
                        source,
                        "b{}_{parent}.register_blueprint(b{level}_{n})",
                        level - 1
                    ),
                };
            }
        }
    }
    source.push_str("@b1_0.route('/login')\ndef login(): ...\n");
    let started = std::time::Instant::now();
    check(
        "many parents",
        &[("app.py", &source)],
        &[("/l0/l1/login", Edge("login")), ("/login", Nothing)],
    );
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

/// Each registered on the other is served nowhere, and does not hang.
#[test]
fn blueprints_registered_on_each_other_refuse() {
    check_module(
        "cycle",
        PREFIXED,
        "api = Blueprint('api', __name__, url_prefix='/api')\napi.register_blueprint(bp)\nbp.register_blueprint(api)",
        REFUSED,
    );
}
