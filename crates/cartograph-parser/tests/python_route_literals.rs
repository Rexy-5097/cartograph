//! Python string literals where a route path or request URL is read:
//! implicit concatenation (#195), `FastAPI`'s `path=` keyword and `api_route`
//! (#196), and f-string brace syntax (#216).
//!
//! Each reproduction from the issue is here, beside the refusals that must
//! stay refusals.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{
    FileAnalysis, HttpMethodHint, IncludedUrlConf, RouteDeclarationStyle, RouteObservation,
    StringFact, TemplatePart, UrlObservation,
};

fn analyze_source(source: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_source("app/views.py", source)
        .expect("fixture parses")
}

fn route_for<'a>(analysis: &'a FileAnalysis, handler: &str) -> &'a RouteObservation {
    analysis
        .routes
        .iter()
        .find(|r| r.handler.as_deref() == Some(handler))
        .unwrap_or_else(|| panic!("no route for `{handler}`: {:#?}", analysis.routes))
}

fn literal(value: &str) -> UrlObservation {
    UrlObservation::Literal {
        value: value.to_owned(),
    }
}

/// A template's parts as `(is_expression, text)`, spans left out.
fn shape(parts: &[TemplatePart]) -> Vec<(bool, String)> {
    parts
        .iter()
        .map(|part| match part {
            TemplatePart::Text { value } => (false, value.clone()),
            TemplatePart::Expression { source, .. } => (true, source.clone()),
        })
        .collect()
}

fn template_shape(url: &UrlObservation) -> Vec<(bool, String)> {
    match url {
        UrlObservation::Template { parts } => shape(parts),
        other => panic!("expected a template, got {other:?}"),
    }
}

fn text(value: &str) -> (bool, String) {
    (false, value.to_owned())
}

fn expression(source: &str) -> (bool, String) {
    (true, source.to_owned())
}

// ── #195: adjacent string literals are one string ───────────────────

#[test]
fn a_route_path_split_over_adjacent_literals_is_one_literal() {
    let analysis = analyze_source(
        r#"
from fastapi import FastAPI
app = FastAPI()

@app.get("/api/organisations/{org_id}/"
         "members")
def list_members(org_id: int):
    return []
"#,
    );
    let route = route_for(&analysis, "list_members");
    assert_eq!(route.style, RouteDeclarationStyle::VerbDecorator);
    assert_eq!(route.methods, [HttpMethodHint::Get]);
    assert_eq!(route.path, literal("/api/organisations/{org_id}/members"));
}

#[test]
fn a_request_url_split_over_adjacent_literals_is_one_literal() {
    let analysis = analyze_source(
        "import requests\n\ndef items():\n    return requests.get(\"/api/\" \"items/\")\n",
    );
    assert_eq!(analysis.http_calls.len(), 1, "{:#?}", analysis.http_calls);
    assert_eq!(analysis.http_calls[0].url, literal("/api/items/"));
}

/// The issue's note: with a receiver that is not a known client, the URL is
/// the only evidence, and adjacent literals are as much a path as one.
#[test]
fn adjacent_literals_are_path_evidence_for_an_unknown_receiver() {
    let analysis = analyze_source("def f(foo):\n    return foo.get(\"/api/\" \"x/\")\n");
    assert_eq!(analysis.http_calls.len(), 1, "{:#?}", analysis.http_calls);
    assert_eq!(analysis.http_calls[0].url, literal("/api/x/"));
}

/// A known client's argument with no `/` is a key, however it is spelt.
#[test]
fn adjacent_literals_with_no_slash_stay_a_dictionary_key() {
    let analysis =
        analyze_source("def f(request):\n    return request.session.get(\"u\" \"id\")\n");
    assert!(analysis.http_calls.is_empty(), "{:#?}", analysis.http_calls);
}

#[test]
fn an_f_string_piece_makes_the_whole_a_template() {
    let analysis = analyze_source(
        "import requests\n\ndef items(v):\n    return requests.get(\"/api/\" f\"{v}/items\" \"/all\")\n",
    );
    assert_eq!(analysis.http_calls.len(), 1, "{:#?}", analysis.http_calls);
    assert_eq!(
        template_shape(&analysis.http_calls[0].url),
        [text("/api/"), expression("v"), text("/items/all")]
    );
}

#[test]
fn an_f_string_piece_keeps_its_formatted_substitution_whole() {
    let analysis = analyze_source(
        "import requests\n\ndef items(n):\n    return requests.get(\"/api/\" f\"{n:03d}/\")\n",
    );
    assert_eq!(
        template_shape(&analysis.http_calls[0].url),
        [text("/api/"), expression("n:03d"), text("/")]
    );
}

#[test]
fn a_decorator_with_adjacent_path_literals_is_a_route_on_any_receiver() {
    let analysis =
        analyze_source("@health_blueprint.get(\"/he\" \"alth\")\ndef health():\n    return 'ok'\n");
    assert_eq!(route_for(&analysis, "health").path, literal("/health"));
}

#[test]
fn adjacent_literals_that_are_not_a_path_are_still_no_route() {
    let analysis = analyze_source(
        "@mock.patch(\"app.core.\" \"settings\")\ndef test_x():\n    pass\n\n@cache.get(\"user\" \"s\")\ndef cached():\n    pass\n",
    );
    assert!(analysis.routes.is_empty(), "{:#?}", analysis.routes);
}

#[test]
fn django_patterns_and_mounts_read_adjacent_literals() {
    let analysis = analyze_source(
        r#"
from django.urls import include, path, re_path
from . import views

urlpatterns = [
    path("api/" "orders/", views.orders),
    re_path(r"^api/" r"items/$", views.items),
    path("v1/" "nested/", include("shop." "urls")),
]
"#,
    );
    assert_eq!(
        route_for(&analysis, "views.orders").path,
        literal("api/orders/")
    );
    assert_eq!(
        route_for(&analysis, "views.items").path,
        literal("^api/items/$")
    );
    assert_eq!(analysis.url_inclusions.len(), 1);
    let mount = &analysis.url_inclusions[0];
    assert_eq!(mount.prefix.as_deref(), Some("v1/nested/"));
    assert!(!mount.prefix_unresolved);
    assert_eq!(
        mount.target,
        IncludedUrlConf::Module {
            specifier: "shop.urls".to_owned()
        }
    );
}

#[test]
fn a_router_prefix_of_adjacent_literals_is_read() {
    let analysis = analyze_source(
        "from fastapi import APIRouter\nrouter = APIRouter(prefix=\"/api\" \"/v1\")\nchild = APIRouter(prefix=\"/api/\" f\"{VERSION}\")\n",
    );
    let router = &analysis.routers[0];
    assert_eq!(router.prefix.as_deref(), Some("/api/v1"));
    assert!(!router.prefix_unresolved);
    // A substitution in any piece is a prefix this analysis cannot read.
    let child = &analysis.routers[1];
    assert_eq!(child.prefix, None);
    assert!(child.prefix_unresolved);
}

#[test]
fn a_mount_prefix_of_adjacent_literals_is_read() {
    let analysis = analyze_source(
        "app.include_router(orders, prefix=\"/api\" \"/orders\")\napp.include_router(items, prefix=\"/api/\" f\"{v}\")\n",
    );
    let orders = &analysis.router_inclusions[0];
    assert_eq!(orders.prefix.as_deref(), Some("/api/orders"));
    assert!(!orders.prefix_unresolved);
    let items = &analysis.router_inclusions[1];
    assert_eq!(items.prefix, None);
    assert!(items.prefix_unresolved);
}

/// An inclusion is recorded whatever its child is (#251), and an expression's
/// arguments, which may hold a credential, are not copied into the document.
#[test]
fn an_inclusion_whose_child_is_no_name_is_recorded_without_its_text() {
    let analysis = analyze_source(
        "app.include_router(router=items.router)\napp.include_router(build('s3cret', deps))\napp.include_router(TABLE['s3cret'])\napp.include_router()\n",
    );
    let children: Vec<_> = analysis
        .router_inclusions
        .iter()
        .map(|i| i.child.as_str())
        .collect();
    assert_eq!(children, ["items.router", "build()", "(expression)"]);
    let document = serde_json::to_string(&analysis.router_inclusions).expect("serialises");
    assert!(!document.contains("s3cret"), "{document}");
}

#[test]
fn routers_built_in_functions_and_on_self_are_declared() {
    let analysis = analyze_source(
        "def build():\n    r = APIRouter(prefix='/a')\nclass S:\n    def __init__(self):\n        self.router = APIRouter(prefix='/b')\n        self.x.router = APIRouter()\n        other.router = APIRouter()\n",
    );
    let routers: Vec<_> = analysis
        .routers
        .iter()
        .map(|r| (r.name.as_str(), r.prefix.as_deref()))
        .collect();
    assert_eq!(routers, [("r", Some("/a")), ("self.router", Some("/b"))]);
}

// ── #196: `path=` keyword and `api_route` ───────────────────────────

const ISSUE_196: &str = r#"
from fastapi import APIRouter
router = APIRouter()

@router.get(path="/api/kw")
def kw(): ...

@router.api_route("/api/sync", methods=["GET", "POST"])
def sync(): ...

@router.get("/api/pos")
def pos(): ...
"#;

#[test]
fn a_path_keyword_declares_the_route() {
    let analysis = analyze_source(ISSUE_196);
    let route = route_for(&analysis, "kw");
    assert_eq!(route.style, RouteDeclarationStyle::VerbDecorator);
    assert_eq!(route.methods, [HttpMethodHint::Get]);
    assert_eq!(route.path, literal("/api/kw"));
    assert_eq!(route.receiver.as_deref(), Some("router"));
}

#[test]
fn api_route_declares_its_methods() {
    let analysis = analyze_source(ISSUE_196);
    let route = route_for(&analysis, "sync");
    assert_eq!(route.style, RouteDeclarationStyle::RouteDecorator);
    assert_eq!(route.methods, [HttpMethodHint::Get, HttpMethodHint::Post]);
    assert_eq!(route.path, literal("/api/sync"));
    assert_eq!(analysis.routes.len(), 3, "{:#?}", analysis.routes);
}

#[test]
fn api_route_with_a_path_keyword_declares_the_route() {
    let analysis =
        analyze_source("@router.api_route(methods=[\"PUT\"], path=\"/api/kw\")\ndef put(): ...\n");
    let route = route_for(&analysis, "put");
    assert_eq!(route.methods, [HttpMethodHint::Put]);
    assert_eq!(route.path, literal("/api/kw"));
}

/// Flask names the parameter `rule`.
#[test]
fn a_flask_rule_keyword_declares_the_route() {
    let analysis =
        analyze_source("@bp.route(rule=\"/orders\", methods=[\"POST\"])\ndef create(): ...\n");
    let route = route_for(&analysis, "create");
    assert_eq!(route.style, RouteDeclarationStyle::RouteDecorator);
    assert_eq!(route.methods, [HttpMethodHint::Post]);
    assert_eq!(route.path, literal("/orders"));
}

/// A method list this analysis cannot read in full says nothing it can
/// trust: the route is kept, its methods are unknown, never a subset.
#[test]
fn api_route_methods_that_are_not_all_literal_are_unknown() {
    let analysis = analyze_source(
        r#"
@router.api_route("/a", methods=METHODS)
def a(): ...

@router.api_route("/b", methods=["GET", verb])
def b(): ...

@router.api_route("/c", methods=["GET", *EXTRA])
def c(): ...

@router.api_route("/d")
def d(): ...
"#,
    );
    for handler in ["a", "b", "c", "d"] {
        let route = route_for(&analysis, handler);
        assert_eq!(route.style, RouteDeclarationStyle::RouteDecorator);
        assert!(route.methods.is_empty(), "{handler}: {:?}", route.methods);
    }
}

#[test]
fn a_path_keyword_that_is_not_a_path_declares_no_route_on_an_unknown_receiver() {
    let analysis = analyze_source(
        r#"
@cache.get(path=key)
def a(): ...

@cache.get(key="/x")
def b(): ...

@cache.get(path="users")
def c(): ...

@cache.api_route(path="users")
def d(): ...
"#,
    );
    assert!(analysis.routes.is_empty(), "{:#?}", analysis.routes);
}

#[test]
fn a_dynamic_path_keyword_on_a_known_router_is_a_dynamic_route() {
    let analysis = analyze_source("@router.get(path=PATH)\ndef a(): ...\n");
    let route = route_for(&analysis, "a");
    assert!(
        matches!(route.path, UrlObservation::Dynamic { .. }),
        "{:?}",
        route.path
    );
}

#[test]
fn a_path_keyword_never_becomes_an_http_request() {
    let analysis = analyze_source(ISSUE_196);
    assert!(analysis.http_calls.is_empty(), "{:#?}", analysis.http_calls);
}

// ── #216: f-string brace syntax ─────────────────────────────────────

/// The template facts recorded for `source`, in order.
fn template_facts(analysis: &FileAnalysis) -> Vec<Vec<(bool, String)>> {
    analysis
        .strings
        .iter()
        .filter_map(|fact| match fact {
            StringFact::Template { parts, .. } => Some(shape(parts)),
            _ => None,
        })
        .collect()
}

const ISSUE_216: &str = r#"
import requests

def b(x):
    requests.get(f"/api/{{literal}}/{x}/")

def e(x):
    requests.get(f"/api/{x:>{10}}/")
"#;

#[test]
fn an_f_string_brace_escape_is_one_brace_in_the_text() {
    let analysis = analyze_source(ISSUE_216);
    assert_eq!(
        template_shape(&analysis.http_calls[0].url),
        [text("/api/{literal}/"), expression("x"), text("/")]
    );
    assert_eq!(
        template_facts(&analysis)[0],
        [text("/api/{literal}/"), expression("x"), text("/")]
    );
}

#[test]
fn a_nested_format_spec_keeps_its_closing_brace() {
    let analysis = analyze_source(ISSUE_216);
    assert_eq!(
        template_shape(&analysis.http_calls[1].url),
        [text("/api/"), expression("x:>{10}"), text("/")]
    );
    assert_eq!(
        template_facts(&analysis)[1],
        [text("/api/"), expression("x:>{10}"), text("/")]
    );
}

#[test]
fn f_string_substitution_forms_keep_their_source() {
    let analysis = analyze_source(
        "def f(x, w, p):\n    return [f\"{x!r}\", f\"{x=}\", f\"{x:{w}.{p}f}\", f\"{x}}}\", f\"{{{x}}}\"]\n",
    );
    assert_eq!(
        template_facts(&analysis),
        [
            vec![expression("x!r")],
            vec![expression("x=")],
            vec![expression("x:{w}.{p}f")],
            vec![expression("x"), text("}")],
            vec![text("{"), expression("x"), text("}")],
        ]
    );
}

/// Only an f-string has brace escapes: in a plain string `{{` is two braces.
#[test]
fn a_plain_string_keeps_doubled_braces() {
    let analysis = analyze_source(
        "import requests\n\ndef f():\n    return requests.get(\"/api/{{literal}}/\")\n",
    );
    assert_eq!(analysis.http_calls[0].url, literal("/api/{{literal}}/"));
}

/// With no substitution an f-string is a literal, and its value is the one
/// Python builds: `FastAPI` reads `/items/{item_id}` as a parameter route.
#[test]
fn an_f_string_with_only_brace_escapes_is_the_literal_python_builds() {
    let analysis = analyze_source(
        "@app.get(f\"/items/{{item_id}}\")\ndef read(item_id): ...\nx = rf\"/a/{{b}}\\d\"\n",
    );
    assert_eq!(
        route_for(&analysis, "read").path,
        literal("/items/{item_id}")
    );
    let literals: Vec<&str> = analysis
        .strings
        .iter()
        .filter_map(|fact| match fact {
            StringFact::Literal { value, .. } => Some(value.as_str()),
            _ => None,
        })
        .collect();
    assert!(literals.contains(&"/a/{b}\\d"), "{literals:?}");
}

// ── Review follow-ups ───────────────────────────────────────────────

/// An f-string prefix with a substitution is not its text without the
/// substitution: `/api/` composed onto `/items` was a route the request
/// `/api/items` matched, while the real path is `/api/v1/items`.
#[test]
fn a_prefix_with_a_substitution_is_unresolved() {
    let analysis = analyze_source(
        r#"
from fastapi import APIRouter
r1 = APIRouter(prefix=f"/api/{V}")
r2 = APIRouter(prefix=f"/api/{{v}}")
app.include_router(r1, prefix=f"/x/{V}")
app.include_router(r2, prefix=f"/y")
"#,
    );
    let r1 = &analysis.routers[0];
    assert_eq!(r1.prefix, None);
    assert!(r1.prefix_unresolved);
    // Escapes only: a literal, the text Python builds.
    let r2 = &analysis.routers[1];
    assert_eq!(r2.prefix.as_deref(), Some("/api/{v}"));
    assert!(!r2.prefix_unresolved);

    let mount = &analysis.router_inclusions[0];
    assert_eq!(mount.prefix, None);
    assert!(mount.prefix_unresolved);
    let plain = &analysis.router_inclusions[1];
    assert_eq!(plain.prefix.as_deref(), Some("/y"));
    assert!(!plain.prefix_unresolved);
}

/// A route path, a Django mount and an `include()` module written as an
/// f-string with a substitution are never read as their text.
#[test]
fn f_string_paths_mounts_and_modules_are_not_read_as_text() {
    let analysis = analyze_source(
        r#"
from django.urls import include, path

urlpatterns = [
    path(f"api/{V}/", include("shop.urls")),
    path("v1/", include(f"shop.{NAME}")),
]

@router.get(f"/items/{V}")
def items(): ...
"#,
    );
    assert!(
        matches!(
            route_for(&analysis, "items").path,
            UrlObservation::Template { .. }
        ),
        "{:?}",
        route_for(&analysis, "items").path
    );
    let mounted = &analysis.url_inclusions[0];
    assert_eq!(mounted.prefix, None);
    assert!(mounted.prefix_unresolved);
    let module = &analysis.url_inclusions[1];
    assert!(
        matches!(module.target, IncludedUrlConf::Other { .. }),
        "{:?}",
        module.target
    );
}

/// Each keyword is its own decorator's parameter: Flask's `route` takes
/// `rule`, `FastAPI`'s verbs and `api_route` take `path`.
#[test]
fn a_path_keyword_counts_only_under_its_own_decorator() {
    let analysis = analyze_source(
        r#"
@bp.route(path="/x")
def a(): ...

@app.get(rule="/x")
def b(): ...

@router.api_route(rule="/x")
def c(): ...

@app.middleware(path="/x")
def d(): ...
"#,
    );
    assert!(analysis.routes.is_empty(), "{:#?}", analysis.routes);
}

#[test]
fn a_method_list_with_an_unknown_name_or_joined_literals_is_unknown() {
    let analysis = analyze_source(
        r#"
@app.route("/a", methods=["GET", "BOGUS"])
def a(): ...

@app.route("/b", methods=["GET" "POST", "PUT"])
def b(): ...

@router.api_route("/c", methods=("GET", f"{M}"))
def c(): ...

@app.route("/d", methods=["get", "POST"])
def d(): ...
"#,
    );
    for handler in ["a", "b", "c"] {
        let route = route_for(&analysis, handler);
        assert!(route.methods.is_empty(), "{handler}: {:?}", route.methods);
    }
    assert_eq!(
        route_for(&analysis, "d").methods,
        [HttpMethodHint::Get, HttpMethodHint::Post]
    );
}
