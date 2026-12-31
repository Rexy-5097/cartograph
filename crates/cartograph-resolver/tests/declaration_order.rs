//! Which of two routes its framework tries first (issue #323).

use cartograph_graph::names::own_name;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{ModuleIndex, Place, RouterIndex, UrlConfIndex};

/// The place of the route that `handler` serves, a function of the module or of
/// another function.
fn place(files: &[FileAnalysis], handler: &str) -> Option<Place> {
    let modules = ModuleIndex::build(files);
    let (file, route) = files
        .iter()
        .flat_map(|file| file.routes.iter().map(move |route| (file, route)))
        .find(|(_, route)| route.handler.as_deref().map(own_name) == Some(handler))
        .unwrap_or_else(|| panic!("no route is served by {handler}"));
    let urlconfs = UrlConfIndex::build(files, &modules);
    let routers = RouterIndex::build(files, &modules);
    let named = routers.place_of(&file.path, route).cloned();
    named.or_else(|| urlconfs.place_of(&file.path, route.span))
}

/// Whether the route of `a` is tried before that of `b`, with the answer for
/// the two the other way round checked against it.
fn order(files: &[(&str, &str)]) -> Option<bool> {
    let mut analyzer = Analyzer::new().expect("the grammars load");
    let files: Vec<_> = files
        .iter()
        .map(|(path, source)| {
            analyzer
                .analyze_source(path, source)
                .expect("the file parses")
        })
        .collect();
    let (a, b) = (place(&files, "a")?, place(&files, "b")?);
    let order = a.is_before(&b);
    assert_eq!(b.is_before(&a), order.map(|before| !before));
    order
}

const URLS: &str = "from django.urls import include, path\nfrom views import a, b, c\n";

/// The order in one `urls.py`.
fn listed(statements: &str) -> Option<bool> {
    order(&[("urls.py", &format!("{URLS}{statements}"))])
}

#[test]
fn a_url_conf_is_read_in_the_order_of_its_list() {
    let (first, second) = (Some(true), Some(false));
    for (statements, expected) in [
        ("urlpatterns = [path('a', a), path('b', b)]", first),
        (
            "urlpatterns = [path('b', b)]\nurlpatterns += [path('a', a)]",
            second,
        ),
        ("urlpatterns = [path('a', a)] + [path('b', b)]", first),
        (
            "urlpatterns = [path('a', a)]\nif DEBUG:\n    urlpatterns.append(path('b', b))",
            first,
        ),
        (
            "urlpatterns = [path('a', a)]\nurlpatterns = urlpatterns + [path('b', b)]",
            first,
        ),
        // Put in front, or in the place of what was there.
        (
            "urlpatterns = [path('a', a)]\nurlpatterns = [path('b', b)] + urlpatterns",
            None,
        ),
        (
            "urlpatterns = [path('a', a)]\nurlpatterns.insert(0, path('b', b))",
            None,
        ),
        (
            "if X:\n    urlpatterns = [path('a', a)]\nelse:\n    urlpatterns = [path('b', b)]",
            None,
        ),
        (
            "urlpatterns = [path('a', a)] if X else [path('b', b)]",
            None,
        ),
        (
            "urlpatterns = (X and [path('a', a)] or []) + [path('b', b)]",
            None,
        ),
        // Put into another order.
        (
            "urlpatterns = [path('a', a), path('b', b)]\nurlpatterns.sort(key=k)",
            None,
        ),
        (
            "urlpatterns = [path('a', a), path('b', b)]\nurlpatterns.reverse()",
            None,
        ),
        (
            "urlpatterns = list(reversed([path('a', a), path('b', b)]))",
            None,
        ),
        (
            "urls = [path('a', a), path('b', b)]\nurlpatterns = sorted(urls, key=k)",
            None,
        ),
        // Another list, and what is added afterwards.
        (
            "urlpatterns = [path('a', a), path('b', b)]\nnames.sort()\nx = sorted(names)",
            first,
        ),
        (
            "urlpatterns = [path('c', c)]\nurlpatterns.sort()\nurlpatterns += [path('a', a), path('b', b)]",
            first,
        ),
        // The list that is spliced decides, not where it is written.
        (
            "late = [path('a', a)]\nurlpatterns = [path('b', b)] + late",
            second,
        ),
        (
            "late = [path('a', a)]\nurlpatterns = [path('b', b), *late]",
            second,
        ),
        (
            "late = [path('a', a)]\nurlpatterns = [path('b', b), path('x/', include(late))]",
            second,
        ),
        // How the two lists are put together is not read.
        (
            "x = [path('a', a)]\ny = [path('b', b)]\nurlpatterns = join(y, x)",
            None,
        ),
        (
            "def more():\n    return [path('b', b)]\nurlpatterns = [path('a', a)] + more()",
            None,
        ),
    ] {
        assert_eq!(listed(statements), expected, "{statements}");
    }
}

#[test]
fn a_module_stands_where_it_is_included() {
    let root = "urlpatterns = [path('x/', include('late')), path('', include('early'))]";
    let files = [
        ("urls.py", format!("{URLS}{root}")),
        ("early.py", format!("{URLS}urlpatterns = [path('b', b)]")),
        (
            "late.py",
            format!("{URLS}\n\n\nurlpatterns = [path('a', a)]"),
        ),
    ];
    let files: Vec<_> = files.iter().map(|(p, s)| (*p, s.as_str())).collect();
    assert_eq!(order(&files), Some(true));
    let twice = format!(
        "{URLS}urlpatterns = [path('', include('early')), path('y/', include('early')), path('a', a)]"
    );
    assert_eq!(order(&[("urls.py", &twice), files[1]]), None);
}

const FAST: &str = "from fastapi import APIRouter, FastAPI\napp = FastAPI()\n";

/// The order in one `main.py`.
fn registered(statements: &str) -> Option<bool> {
    order(&[("main.py", &format!("{FAST}{statements}"))])
}

#[test]
fn a_fastapi_route_stands_where_it_is_added_to_the_application() {
    let (first, second) = (Some(true), Some(false));
    let a = "@app.get('/a')\ndef a(): ...\n";
    let b = "@app.get('/b')\ndef b(): ...\n";
    let on_router = "r = APIRouter()\n@r.get('/a')\ndef a(): ...\n";
    for (statements, expected) in [
        (format!("{a}{b}"), first),
        (format!("{b}{a}"), second),
        (
            format!("def b(): ...\napp.add_api_route('/b', b)\n{a}"),
            second,
        ),
        // A router's routes are added when it is included.
        (format!("{on_router}{b}app.include_router(r)\n"), second),
        (format!("{on_router}app.include_router(r)\n{b}"), first),
        (
            format!("sub = FastAPI()\n{b}@sub.get('/a')\ndef a(): ...\napp.mount('/s', sub)\n"),
            second,
        ),
        // A decorator is applied after the one below it.
        (format!("@app.get('/x')\n{a}{b}"), first),
        // Not included where it is seen, or at a time that is not known.
        (format!("{on_router}{b}"), None),
        (
            format!("def more():\n    @app.get('/a')\n    def a(): ...\n{b}"),
            None,
        ),
        (
            "from flask import Flask\napp = Flask(__name__)\n".to_owned() + a + b,
            None,
        ),
    ] {
        assert_eq!(registered(&statements), expected, "{statements}");
    }
}
