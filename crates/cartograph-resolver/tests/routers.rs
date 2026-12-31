//! Router prefix composition: the path a route is actually served on.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{FileAnalysis, UrlObservation};
use cartograph_resolver::{ModuleIndex, PrefixResolution, RouterIndex, with_composed_prefix};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

/// The composed served path of the first route in `file`.
fn served(files: &[(&str, &str)], file: &str) -> Option<String> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let routers = RouterIndex::build(&parsed, &modules);
    let target = parsed.iter().find(|a| a.path == file)?;
    let route = target.routes.first()?;
    let resolution = routers.prefixes_for_route(&target.path, route).next()?;
    let composed = with_composed_prefix(route, resolution)?;
    match composed.path {
        UrlObservation::Literal { value } => Some(value),
        other => Some(format!("{other:?}")),
    }
}

fn resolution(files: &[(&str, &str)], file: &str, router: &str) -> PrefixResolution {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let routers = RouterIndex::build(&parsed, &modules);
    routers
        .prefix_for(file, router)
        .cloned()
        .unwrap_or(PrefixResolution::Unresolved {
            reason: "no such router".into(),
            ends_with: String::new(),
        })
}

// ── Positive ────────────────────────────────────────────────────────

#[test]
fn a_routers_own_prefix_is_applied() {
    let served = served(
        &[(
            "api/items.py",
            r#"
router = APIRouter(prefix="/items")

@router.get("/{id}")
def read_item(id):
    pass
"#,
        )],
        "api/items.py",
    );
    assert_eq!(served.as_deref(), Some("/items/{id}"));
}

/// Airflow: `pools_router` under `public_router`, decorator states `""`.
///
/// The acceptance target's fourth step, reduced. Two levels of composition
/// across two files, and a decorator whose own path is empty.
#[test]
fn a_nested_router_composes_across_files() {
    let served = served(
        &[
            (
                "api/routes/pools.py",
                r#"
pools_router = AirflowRouter(tags=["Pool"], prefix="/pools")

@pools_router.post("")
def post_pool(body):
    pass
"#,
            ),
            (
                "api/routes/__init__.py",
                r#"
from api.routes.pools import pools_router

public_router = AirflowRouter(prefix="/api/v2")
authenticated_router = AirflowRouter()

authenticated_router.include_router(pools_router)
public_router.include_router(authenticated_router)
"#,
            ),
        ],
        "api/routes/pools.py",
    );
    assert_eq!(
        served.as_deref(),
        Some("/api/v2/pools"),
        "the served path must compose every enclosing router"
    );
}

#[test]
fn a_prefix_stated_at_the_inclusion_site_is_composed() {
    let served = served(
        &[
            (
                "api/items.py",
                r#"
router = APIRouter()

@router.get("/list")
def read_items():
    pass
"#,
            ),
            (
                "api/main.py",
                r#"
from api.items import router

app_router = APIRouter(prefix="/api/v1")
app_router.include_router(router, prefix="/items")
"#,
            ),
        ],
        "api/items.py",
    );
    assert_eq!(served.as_deref(), Some("/api/v1/items/list"));
}

#[test]
fn a_trailing_slash_survives_composition() {
    // M03 keeps `/items` and `/items/` distinct; composition must not blur
    // them.
    let served = served(
        &[(
            "api/items.py",
            r#"
router = APIRouter(prefix="/items")

@router.get("/")
def read_items():
    pass
"#,
        )],
        "api/items.py",
    );
    assert_eq!(served.as_deref(), Some("/items/"));
}

#[test]
fn a_templated_route_path_keeps_its_unknown_parts() {
    let files = [(
        "api/items.py",
        r#"
router = APIRouter(prefix="/items")

@router.get(f"/{PREFIX}/detail")
def detail():
    pass
"#,
    )];
    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    let routers = RouterIndex::build(&parsed, &modules);
    let target = &parsed[0];
    if let Some(route) = target.routes.first() {
        if let Some(receiver) = &route.receiver {
            if let Some(r) = routers.prefix_for(&target.path, receiver) {
                if let Some(composed) = with_composed_prefix(route, r) {
                    assert!(
                        !matches!(composed.path, UrlObservation::Literal { .. }),
                        "an interpolated path must not become a literal: {:?}",
                        composed.path
                    );
                }
            }
        }
    }
}

// ── Negative ────────────────────────────────────────────────────────

#[test]
fn a_dynamic_prefix_refuses_rather_than_composing_as_empty() {
    let r = resolution(
        &[(
            "api/items.py",
            r"
router = APIRouter(prefix=settings.API_PREFIX)

@router.get('/list')
def read_items():
    pass
",
        )],
        "api/items.py",
        "router",
    );
    assert!(
        matches!(r, PrefixResolution::Unresolved { .. }),
        "a prefix that is not a literal must not compose: {r:?}"
    );
    assert!(r.known().is_none());
}

#[test]
fn a_dynamic_prefix_at_the_inclusion_site_also_refuses() {
    let r = resolution(
        &[
            ("api/items.py", "router = APIRouter()\n"),
            (
                "api/main.py",
                r"
from api.items import router

app_router = APIRouter(prefix='/api')
app_router.include_router(router, prefix=settings.ITEMS)
",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert!(matches!(r, PrefixResolution::Unresolved { .. }), "{r:?}");
}

#[test]
fn an_unresolved_prefix_leaves_the_route_path_untouched() {
    // The safety property: composition can only make a path more complete.
    let served = served(
        &[(
            "api/items.py",
            r"
router = APIRouter(prefix=settings.API_PREFIX)

@router.get('/list')
def read_items():
    pass
",
        )],
        "api/items.py",
    );
    assert_eq!(served, None, "no composed path is produced at all");
}

#[test]
fn a_receiver_that_names_no_router_composes_nothing() {
    let files = [(
        "api/items.py",
        r"
@some_object.get('/list')
def read_items():
    pass
",
    )];
    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    let routers = RouterIndex::build(&parsed, &modules);
    assert!(
        routers.prefix_for("api/items.py", "some_object").is_none(),
        "an undeclared receiver must not resolve to a prefix"
    );
}

// ── Ambiguity ───────────────────────────────────────────────────────

#[test]
fn a_router_mounted_twice_is_ambiguous_and_composes_nothing() {
    let r = resolution(
        &[
            ("api/items.py", "router = APIRouter(prefix='/items')\n"),
            (
                "api/main.py",
                r"
from api.items import router

v1 = APIRouter(prefix='/api/v1')
v2 = APIRouter(prefix='/api/v2')
v1.include_router(router)
v2.include_router(router)
",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert!(
        matches!(r, PrefixResolution::Ambiguous { parents: 2 }),
        "a router served on two paths must not be given one: {r:?}"
    );
    assert!(r.known().is_none());
}

#[test]
fn an_inclusion_cycle_terminates_without_a_prefix() {
    let r = resolution(
        &[(
            "api/main.py",
            r"
a = APIRouter(prefix='/a')
b = APIRouter(prefix='/b')
a.include_router(b)
b.include_router(a)
",
        )],
        "api/main.py",
        "a",
    );
    assert!(
        r.known().is_none(),
        "a cycle must not produce a prefix: {r:?}"
    );
}

// ── Evidence ────────────────────────────────────────────────────────

#[test]
fn a_composed_prefix_explains_the_chain_it_came_from() {
    let r = resolution(
        &[
            (
                "api/routes/pools.py",
                "pools_router = AirflowRouter(prefix='/pools')\n",
            ),
            (
                "api/routes/__init__.py",
                r"
from api.routes.pools import pools_router

public_router = AirflowRouter(prefix='/api/v2')
public_router.include_router(pools_router)
",
            ),
        ],
        "api/routes/pools.py",
        "pools_router",
    );
    assert_eq!(r.known(), Some("/api/v2/pools"));
    let text = r.explain();
    assert!(text.contains("public_router"), "{text}");
    assert!(text.contains("pools_router"), "{text}");
}

// ── Aliases (out of sample: polarsource/polar) ──────────────────────
//
// Found on polarsource/polar `773cfcf`, a repository the authors never
// tested: `from polar.customer.endpoints import router as customer_router`
// was looked up in the declaring module by its alias, `customer_router`, so
// the inclusion and its `/v1` prefix were dropped. 380 of 401 front-end
// `/v1/…` calls then matched nothing. Airflow names its routers uniquely,
// which is why the benchmark never caught it.

/// The Polar shape: a router imported under an alias.
#[test]
fn an_aliased_router_is_found_by_the_name_its_module_declares() {
    let served = served(
        &[
            (
                "polar/customer/endpoints.py",
                r#"
router = APIRouter(prefix="/customers")

@router.get("/{id}")
def get_customer(id):
    pass
"#,
            ),
            (
                "polar/api.py",
                r#"
from polar.customer.endpoints import router as customer_router

router = APIRouter(prefix="/v1")
router.include_router(customer_router)
"#,
            ),
        ],
        "polar/customer/endpoints.py",
    );
    assert_eq!(served.as_deref(), Some("/v1/customers/{id}"));
}

/// The application must be imported from the framework and own the mount.
#[test]
fn literal_application_prefix_is_composed_for_an_imported_router() {
    let served = served(
        &[
            (
                "app/users.py",
                r#"
router = APIRouter(prefix="/users")

@router.get("/me")
def read_me():
    pass
"#,
            ),
            (
                "app/main.py",
                r#"
from fastapi import FastAPI
from app.users import router as users_router

app = FastAPI()
app.include_router(users_router, prefix="/api/v1")
"#,
            ),
        ],
        "app/users.py",
    );
    assert_eq!(served.as_deref(), Some("/api/v1/users/me"),);
}

/// An alias names one router; the module's other router is not it.
#[test]
fn an_alias_resolves_to_the_router_it_names_not_another_in_its_module() {
    let files = [
        (
            "api/orders.py",
            r#"
router = APIRouter(prefix="/orders")
admin_router = APIRouter(prefix="/admin/orders")
"#,
        ),
        (
            "api/main.py",
            r#"
from api.orders import admin_router as orders_admin

root = APIRouter(prefix="/api")
root.include_router(orders_admin)
"#,
        ),
    ];
    assert_eq!(
        resolution(&files, "api/orders.py", "admin_router").known(),
        Some("/api/admin/orders"),
    );
    assert_eq!(
        resolution(&files, "api/orders.py", "router").known(),
        Some("/orders"),
        "the router the alias does not name stays unmounted",
    );
}

/// An alias at the inclusion site, through a package that re-exports the
/// router under an alias of its own.
#[test]
fn an_alias_through_an_aliasing_re_export_reaches_the_declaration() {
    let served = served(
        &[
            (
                "shop/cart/endpoints.py",
                r#"
router = APIRouter(prefix="/cart")

@router.post("")
def add_to_cart(item):
    pass
"#,
            ),
            (
                "shop/cart/__init__.py",
                "from shop.cart.endpoints import router as cart_router\n",
            ),
            (
                "shop/api.py",
                r#"
from shop.cart import cart_router as cart

api = APIRouter(prefix="/v2")
api.include_router(cart)
"#,
            ),
        ],
        "shop/cart/endpoints.py",
    );
    assert_eq!(served.as_deref(), Some("/v2/cart"));
}

#[test]
fn audit_generated_sdk_dotted_router_ignores_test_app_but_refuses_dynamic_mount() {
    let routes = "router=APIRouter(prefix='/items')\n@router.get('/')\ndef items(): pass";
    for prefix in ["'/api/v1'", "settings.API_V1_STR"] {
        let main = format!(
            "from fastapi import FastAPI\nfrom api.routes import items\napp=FastAPI()\napp.include_router(items.router,prefix={prefix})"
        );
        let resolved = resolution(
            &[
                ("api/routes/items.py", routes),
                ("main.py", &main),
                (
                    "tests/example.py",
                    "from fastapi import FastAPI\nfrom api.routes import items\napp=FastAPI()\napp.include_router(items.router,prefix='/test')",
                ),
            ],
            "api/routes/items.py",
            "router",
        );
        if prefix.starts_with("settings") {
            assert!(resolved.known().is_none());
        } else {
            assert_eq!(resolved.known(), Some("/api/v1/items"));
        }
    }
}

// ── Unidentified mounts (issues #189 and #201) ──────────────────────

const ITEMS: &str =
    "router = APIRouter(prefix='/items')\n@router.get('/count')\ndef count(): pass\n";

/// A router from a package the project does not contain serves no route this
/// analysis observes; including it says nothing about the project's own
/// routers.
#[test]
fn an_external_child_leaves_the_projects_own_routers_alone() {
    let r = resolution(
        &[
            ("api/items.py", ITEMS),
            (
                "main.py",
                "from fastapi import FastAPI\nfrom fastapi_users import users_router\nimport plugin.admin as admin\napp = FastAPI()\napp.include_router(users_router)\napp.include_router(admin.router, prefix='/admin')\n",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert_eq!(r.known(), Some("/items"), "{r:?}");
}

/// An unidentified child in a test file is not evidence about production
/// routers, as a test file's identified mounts are not.
#[test]
fn an_unidentified_child_in_a_test_file_refuses_nothing() {
    let r = resolution(
        &[
            ("api/items.py", ITEMS),
            (
                "tests/test_app.py",
                "from fastapi import FastAPI\napp = FastAPI()\nfor r in routers:\n    app.include_router(r)\n",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert_eq!(r.known(), Some("/items"), "{r:?}");
}

/// An unidentified child refuses every router not visibly mounted, but not
/// one whose mount is known, and not the application.
#[test]
fn an_unidentified_child_refuses_only_routers_mounted_nowhere() {
    let files = [
        ("api/items.py", ITEMS),
        ("api/users.py", "router = APIRouter(prefix='/users')\n"),
        (
            "main.py",
            "from fastapi import FastAPI\nfrom api import users\napp = FastAPI()\napp.include_router(users.router, prefix='/v1')\nfor r in extra_routers():\n    app.include_router(r)\n",
        ),
    ];
    let items = resolution(&files, "api/items.py", "router");
    assert!(items.known().is_none(), "{items:?}");
    assert!(items.explain().contains("cannot identify"), "{items:?}");
    assert_eq!(
        resolution(&files, "api/users.py", "router").known(),
        Some("/v1/users")
    );
    assert_eq!(resolution(&files, "main.py", "app").known(), Some(""));
}

/// A parent named through an object attribute is not identified, so what it
/// mounts refuses.
#[test]
fn a_child_of_an_unidentified_parent_refuses() {
    for main in [
        "from api.items import router\nclass Server:\n    def setup(self):\n        self.app.include_router(router, prefix='/api')\n",
        "from api.items import router\nget_app().include_router(router, prefix='/api')\n",
    ] {
        let r = resolution(
            &[("api/items.py", ITEMS), ("main.py", main)],
            "api/items.py",
            "router",
        );
        assert!(
            matches!(&r, PrefixResolution::Unresolved { reason, .. } if reason.contains("parent")),
            "{main}: {r:?}"
        );
    }
}

/// A router built inside a function mounts what it includes, like one built
/// at module scope (issue #251).
#[test]
fn a_child_of_a_router_built_in_a_function_composes() {
    let r = resolution(
        &[
            ("api/items.py", ITEMS),
            (
                "main.py",
                "from fastapi import FastAPI, APIRouter\nfrom api.items import router as items_router\ndef create_app():\n    app = FastAPI()\n    api = APIRouter(prefix='/api')\n    api.include_router(items_router)\n    app.include_router(api)\n    return app\n",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert_eq!(r.known(), Some("/api/items"), "{r:?}");
}

/// One module name built twice with different prefixes: which one a route is
/// on is not decided by the order they are written in.
#[test]
fn a_router_built_twice_with_different_prefixes_refuses() {
    let main = |second: &str| {
        format!(
            "if LEGACY:\n    router = APIRouter(prefix='/v1')\nelse:\n    router = APIRouter(prefix='{second}')\n"
        )
    };
    let r = resolution(&[("api/a.py", &main("/v2"))], "api/a.py", "router");
    assert!(r.known().is_none(), "{r:?}");
    let same = resolution(&[("api/a.py", &main("/v1"))], "api/a.py", "router");
    assert_eq!(same.known(), Some("/v1"), "{same:?}");
}

/// An identified parent and unidentified ones are each a mount: a name bound
/// to something else and an expression no name identifies.
#[test]
fn a_known_and_an_unknown_parent_are_ambiguous() {
    let r = resolution(
        &[
            ("api/items.py", ITEMS),
            (
                "main.py",
                "from fastapi import FastAPI\nfrom api.items import router\napp = FastAPI()\napp.include_router(router, prefix='/v1')\nget_app().include_router(router, prefix='/v2')\nlegacy = make_app()\nlegacy.include_router(router, prefix='/v0')\n",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert!(
        matches!(r, PrefixResolution::Ambiguous { parents: 3 }),
        "{r:?}"
    );
}

/// A decorator's receiver imported from the module that declares the router
/// resolves to that router (issue #201), and the application declared with
/// `fastapi.FastAPI()` mounts it (issue #189).
#[test]
fn a_route_on_an_imported_router_composes_through_the_declaring_module() {
    let served = served(
        &[
            (
                "server/api/items.py",
                "from server.api.base import router as items\n@items.get('/stats')\ndef stats(): pass\n",
            ),
            (
                "server/api/base.py",
                "router = APIRouter(prefix='/items')\n",
            ),
            (
                "server/main.py",
                "import fastapi\nfrom server.api import base\napp = fastapi.FastAPI()\napp.include_router(base.router, prefix='/api')\n",
            ),
        ],
        "server/api/items.py",
    );
    assert_eq!(served.as_deref(), Some("/api/items/stats"));
}

/// `FastAPI` named through a module that is not `fastapi` is not the
/// application.
#[test]
fn only_the_fastapi_module_builds_an_application() {
    let r = resolution(
        &[
            ("api/items.py", ITEMS),
            (
                "main.py",
                "import other\nfrom api.items import router\napp = other.FastAPI()\napp.include_router(router, prefix='/api')\n",
            ),
        ],
        "api/items.py",
        "router",
    );
    assert!(r.known().is_none(), "{r:?}");
}

/// A child named through a submodule of an imported package
/// (`from app import routers`, then `routers.items.router`) is not followed:
/// which object `routers.items` is depends on what the package binds at run
/// time. The inclusion is kept as an unidentified child, so the router it may
/// name, and every other router mounted nowhere, refuses rather than being
/// matched at its own path; a visibly mounted router still composes.
#[test]
fn a_child_named_through_a_submodule_attribute_refuses_unmounted_routers() {
    let files = [
        ("app/routers/__init__.py", ""),
        ("app/routers/items.py", ITEMS),
        ("app/users.py", "router = APIRouter(prefix='/users')\n"),
        (
            "app/main.py",
            "from fastapi import FastAPI\nfrom app import routers, users\napp = FastAPI()\napp.include_router(routers.items.router, prefix='/api')\napp.include_router(users.router, prefix='/v1')\n",
        ),
    ];
    let items = resolution(&files, "app/routers/items.py", "router");
    assert!(items.known().is_none(), "{items:?}");
    assert!(items.explain().contains("cannot identify"), "{items:?}");
    assert_eq!(
        resolution(&files, "app/users.py", "router").known(),
        Some("/v1/users")
    );
}

// ── flask-restx (#326) ──────────────────────────────────────────────

/// Why a flask-restx object has no prefix, for each way there is to have none.
#[test]
fn a_restx_prefix_that_is_not_known_says_why() {
    let head = "from flask import Flask\nfrom flask_restx import Api, Namespace\n\
                app = Flask(__name__)\napi = Api(app)\n";
    for (source, name, why) in [
        (
            "ns = Namespace('users')",
            "ns",
            "`ns` is added to no `Api` this analysis can see",
        ),
        (
            "ns = Namespace('users')\nTABLE['x'].add_namespace(ns)",
            "ns",
            "`ns` is added to an `Api` this analysis cannot identify",
        ),
        (
            "ns = Namespace('users')\napi.add_namespace(ns, path=PATH)",
            "ns",
            "`ns` is added with a path that is not known: it cannot be told what PATH is",
        ),
        (
            "ns = Namespace('users')\napi.add_namespace(ns, path=path_of('users'))",
            "ns",
            "`ns` is added with a path that is not a string literal",
        ),
        (
            "ns = Namespace(NAME)\napi.add_namespace(ns)",
            "ns",
            "`ns` has a prefix that is not a string literal",
        ),
        (
            "v1 = Api(blueprint_for('v1'))",
            "v1",
            "`v1` is made on an application or a blueprint this analysis cannot identify",
        ),
        (
            "class OwnApi(Api):\n    def __init__(self): ...\nv1 = OwnApi()",
            "v1",
            "`v1` is built by a class of this project, which may set its prefix",
        ),
    ] {
        let source = format!("{head}{source}\n");
        match resolution(&[("app.py", &source)], "app.py", name) {
            PrefixResolution::Unresolved { reason, .. } => assert_eq!(reason, why, "{source}"),
            other => panic!("{source}: {other:?}"),
        }
    }
}

/// The routers a prefix came from are named, outermost first.
#[test]
fn a_restx_prefix_names_what_it_was_composed_from() {
    let source = "from flask import Blueprint\nfrom flask_restx import Api, Namespace\n\
                  bp = Blueprint('b', __name__, url_prefix='/api/')\n\
                  api = Api(bp, prefix='/v1')\nns = Namespace('users')\n\
                  api.add_namespace(ns, '/people/')\n";
    let expected = PrefixResolution::Known {
        prefix: "/api/v1/people/".to_owned(),
        chain: vec!["bp".to_owned(), "api".to_owned(), "ns".to_owned()],
        rests_on: Vec::new(),
    };
    assert_eq!(resolution(&[("app.py", source)], "app.py", "ns"), expected);
}

/// `Api`, `Namespace` and `.namespace()` of a project that does not use
/// flask-restx are not its routers.
#[test]
fn nothing_is_a_restx_object_without_the_library() {
    let files = analyze(&[(
        "app.py",
        "from flask_smorest import Api\nfrom argparse import Namespace\nfrom kinds import OwnApi\n\
         api = Api(app)\nargs = Namespace(a=1)\nown = OwnApi()\nns = store.namespace('x')\n",
    )]);
    let modules = ModuleIndex::build(&files);
    assert!(RouterIndex::build(&files, &modules).is_empty());
}
