//! What is read of flask-restx (#326): the declarations, `add_namespace`, one
//! route for each URL, and the methods a resource defines.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{FileAnalysis, HttpMethodHint, RouterDeclaration, UrlObservation};

fn analyze(source: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_source("app.py", source)
        .expect("fixture parses")
}

const IMPORT: &str = "from flask_restx import Api, Namespace, Resource\n";

/// Name, constructor, prefix, whether that is unread, and what it is made on.
type Read<'a> = (&'a str, &'a str, Option<&'a str>, bool, Option<&'a str>);

fn read(router: &RouterDeclaration) -> Read<'_> {
    assert!(router.flask_restx, "{router:?}");
    (
        &router.name,
        &router.constructor,
        router.prefix.as_deref(),
        router.prefix_unresolved,
        router.made_on.as_deref(),
    )
}

#[test]
fn an_api_and_a_namespace_are_declared_with_their_paths() {
    let analysis = analyze(&format!(
        "{IMPORT}import flask_restx as rx\n\
         a = Api(app, prefix='/v1')\n\
         b = rx.Api(app=create_app('s3cret'))\n\
         c = Api(None, **options)\n\
         d = Api(prefix=PREFIX)\n\
         e = Namespace('users')\n\
         f = Namespace('users', 'text', '/u/')\n\
         g = Namespace('users', path='')\n\
         h = Namespace(name=NAME)\n\
         i = api.namespace('todos')\n\
         j = get_api('s3cret').namespace('todos', path='/')\n\
         k = api.namespace()\n"
    ));
    let routers: Vec<_> = analysis.routers.iter().map(read).collect();
    assert_eq!(
        routers,
        [
            ("a", "Api", Some("/v1"), false, Some("app")),
            ("b", "rx.Api", None, false, Some("create_app()")),
            ("c", "Api", None, true, None),
            ("d", "Api", None, true, None),
            ("e", "Namespace", Some("/users"), false, None),
            ("f", "Namespace", Some("/u"), false, None),
            ("g", "Namespace", Some("/users"), false, None),
            ("h", "Namespace", None, true, None),
            ("i", "namespace", Some("/todos"), false, Some("api")),
            ("j", "namespace", Some(""), false, Some("get_api()")),
        ]
    );
    let document = serde_json::to_string(&analysis.routers).expect("serialises");
    assert!(!document.contains("s3cret"), "{document}");
}

/// Any class may have such a name, so without the import it is kept for the
/// resolver only, and is not in the document.
#[test]
fn without_the_import_nothing_is_added_to_the_routers() {
    let analysis = analyze(
        "client = StripeAPI(key)\napi = HttpsApi(app)\nns = redis.namespace('x')\n\
         args = Namespace(a=1)\nrouter = SomeRouter()\n",
    );
    let routers: Vec<_> = analysis.routers.iter().map(|r| &*r.name).collect();
    assert_eq!(routers, ["router"]);
    let kept = &analysis.router_facts.restx;
    let names: Vec<_> = kept.iter().map(|r| read(r).0).collect();
    assert_eq!(names, ["client", "api", "ns", "args"]);
}

#[test]
fn an_api_that_is_returned_is_kept() {
    let source = "def make(app):\n    return Api(app, prefix='/v1')\n";
    let analysis = analyze(&format!("{IMPORT}{source}"));
    let kept: Vec<_> = analysis.router_facts.restx.iter().map(read).collect();
    assert_eq!(kept, [("return", "Api", Some("/v1"), false, Some("app"))]);
    assert_eq!(analysis.router_facts.returns.len(), 1);
    assert!(analyze(source).router_facts.restx.is_empty());
}

#[test]
fn add_namespace_is_an_inclusion() {
    let analysis = analyze(
        "api.add_namespace(users)\napi.add_namespace(ns=cats.ns, path='/cats')\n\
         api.add_namespace(dogs, PATH)\nget_api('s3cret').add_namespace(birds, '')\n\
         [api.add_namespace(n) for n in names]\napi.add_namespace()\n",
    );
    let read: Vec<_> = analysis
        .router_inclusions
        .iter()
        .map(|i| {
            assert!(i.adds_namespace && !i.registers_blueprint && !i.adds_ninja_router);
            let prefix = i.prefix.as_deref();
            (&*i.parent, &*i.child, prefix, i.prefix_unresolved)
        })
        .collect();
    assert_eq!(
        read,
        [
            ("api", "users", None, false),
            ("api", "cats.ns", Some("/cats"), false),
            ("api", "dogs", None, true),
            ("get_api()", "birds", Some(""), false),
            ("api", "(expression)", None, false),
        ]
    );
}

/// The path and the methods of every route.
fn routes(source: &str) -> Vec<(String, Vec<HttpMethodHint>)> {
    let analysis = analyze(source);
    let routes = analysis.routes.into_iter();
    routes
        .map(|r| match r.path {
            UrlObservation::Literal { value } => (value, r.methods),
            other => (format!("{other:?}"), r.methods),
        })
        .collect()
}

#[test]
fn a_resource_has_a_route_for_each_url() {
    use HttpMethodHint::{Get, Post};
    let class = "class Me(Resource):\n    def get(self): ...\n    def post(self): ...\n";
    let several = format!("@ns.route('/me', '', 'word', URL, '/self', doc=False)\n{class}");
    let expected = ["/me", "", "/self"].map(|path| (path.to_owned(), vec![Get, Post]));
    assert_eq!(routes(&format!("{IMPORT}{several}")), expected);
    // Without the import it is the decorator of any library, and so it is on a
    // function.
    let first = [("/me".to_owned(), Vec::new())];
    assert_eq!(routes(&several), first);
    let function = "@ns.route('/me')\ndef get(): ...\n";
    assert_eq!(routes(&format!("{IMPORT}{function}")), first);
}

#[test]
fn only_a_class_that_can_have_no_other_methods_states_them() {
    let methods = |bases: &str, body: &str| {
        let source = format!("{IMPORT}@ns.route('/me')\nclass Me({bases}):\n{body}\n");
        let [(_, methods)]: [_; 1] = routes(&source).try_into().expect("one route");
        methods
    };
    let get = "    def get(self): ...\n";
    let none: Vec<HttpMethodHint> = Vec::new();
    assert_eq!(methods("Resource", get), [HttpMethodHint::Get]);
    let documented = format!("    '''Text.'''\n    limit = 3\n{get}");
    assert_eq!(methods("Resource", &documented), [HttpMethodHint::Get]);
    for bases in ["", "Base", "Mixin, Resource", "Resource, metaclass=M", "*B"] {
        assert_eq!(methods(bases, get), none, "{bases}");
    }
    for other in [
        "post = get",
        "get = post = view",
        "a, post = views",
        "methods = ['POST']",
        "post: object = view",
        "if X: post = get",
        "from views import post",
        "locals()['post'] = view",
        "add_methods(locals())",
    ] {
        let body = format!("{get}    {other}");
        assert_eq!(methods("Resource", &body), none, "{other}");
    }
    // The file's own class of that name may define some.
    let own = "class Resource(Resource):\n    def post(self): ...\n";
    let source = format!("{IMPORT}{own}@ns.route('/me')\nclass Me(Resource):\n{get}");
    assert_eq!(routes(&source), [("/me".to_owned(), none)]);
}
