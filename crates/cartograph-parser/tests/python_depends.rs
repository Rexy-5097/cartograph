//! What is read of `FastAPI`'s `Depends` (#318): signatures, lists, the names
//! that hold a dependency, factories and overrides.

use cartograph_parser::Analyzer;
use cartograph_parser::depends::{DependsCallable, DependsValue, EndpointHandler};
use cartograph_parser::model::{FileAnalysis, Span, SymbolKind};

fn analyze(source: &str) -> FileAnalysis {
    let analysis = Analyzer::new()
        .expect("grammars load")
        .analyze_source("app.py", source)
        .expect("fixture parses");
    assert!(analysis.diagnostics.is_empty(), "{source}");
    analysis
}

fn callable(callable: &DependsCallable) -> String {
    match callable {
        DependsCallable::Annotation => String::new(),
        DependsCallable::Name(name) => name.clone(),
        DependsCallable::Made { callee, attribute } => match attribute {
            Some(attribute) => format!("{callee}().{attribute}"),
            None => format!("{callee}()"),
        },
        DependsCallable::Unread => "?".to_owned(),
    }
}

/// `Depends(f)`, `{name}`, `User & …`, `[…]`, and `?` for what is not read.
fn value(it: &DependsValue) -> String {
    let all = |of: &[DependsValue]| of.iter().map(value).collect::<Vec<_>>().join(", ");
    match it {
        DependsValue::Marker { called, .. } => format!("Depends({})", callable(called)),
        DependsValue::Name { name, .. } => format!("{{{name}}}"),
        DependsValue::Annotated { of, rest } => {
            format!("{} & {}", of.as_deref().unwrap_or("?"), all(rest))
        }
        DependsValue::List(items) => format!("[{}]", all(items)),
        DependsValue::Unread => "?".to_owned(),
    }
}

/// `name = default : annotation` for each parameter kept.
fn parameters(source: &str) -> Vec<String> {
    let facts = analyze(source).depends;
    let shown = facts.parameters.iter().map(|p| {
        let default = p.default.as_ref().map(|d| format!(" = {}", value(d)));
        let annotation = p.annotation.as_ref().map(|a| format!(": {}", value(a)));
        [Some(p.name.clone()), annotation, default]
            .into_iter()
            .flatten()
            .collect::<String>()
    });
    shown.collect()
}

fn names(source: &str) -> Vec<String> {
    let facts = analyze(source).depends;
    let shown = facts.names.iter();
    shown
        .map(|n| format!("{} = {}", n.name, value(&n.value)))
        .collect()
}

const IMPORTS: &str = "\
import typing as t
from typing import Annotated, Optional
import fastapi
from fastapi import Depends, Depends as Needs, Query, Security, param_functions
from app.deps import CurrentUser, admin_only
from app import deps
from datetime import datetime
";

#[test]
fn the_forms_a_parameter_states_a_dependency_in() {
    for (written, read) in [
        // A default.
        ("x=Depends(f)", "x = Depends(f)"),
        ("x: int = Depends(f)", "x = Depends(f)"),
        (
            "x=Security(f, scopes=['a'])",
            "x = Depends(f)", // one meaning
        ),
        ("x=Depends(use_cache=False, dependency=f)", "x = Depends(f)"),
        ("x=Needs(m.n.f)", "x = Depends(m.n.f)"),
        ("x=fastapi.Depends(f)", "x = Depends(f)"),
        ("x=fastapi.params.Depends(f)", "x = Depends(f)"),
        ("x=param_functions.Depends(f)", "x = Depends(f)"),
        ("x=(Depends(f))", "x = Depends(f)"),
        ("x=admin_only", "x = {admin_only}"),
        ("x=deps.admin_only", "x = {deps.admin_only}"),
        ("*, x=Depends(f)", "x = Depends(f)"),
        // What it is given.
        ("x=Depends(Role('a'))", "x = Depends(Role())"),
        ("x=Depends(m.Role('a').get)", "x = Depends(m.Role().get)"),
        ("x=Depends(lambda: 1)", "x = Depends(?)"),
        ("x=Depends(fs[0])", "x = Depends(?)"),
        ("x=Depends(make(1)(2))", "x = Depends(?)"),
        ("x=Depends(*fs)", "x = Depends(?)"),
        // The parameter's type stands in for a dependency that is left out.
        ("x: Filter = Depends()", "x: {Filter} = Depends()"),
        ("x: m.Filter = Depends(None)", "x: {m.Filter} = Depends()"),
        (
            "x: Annotated[Filter, 'text'] = Depends()",
            "x: Filter &  = Depends()",
        ),
        ("x=Depends()", "x = Depends()"),
        // An annotation.
        ("x: Annotated[User, Depends(f)]", "x: User & Depends(f)"),
        (
            "x: t.Annotated[User, 'text', Depends(f)] = None",
            "x: User & Depends(f)",
        ),
        (
            "x: Annotated[User | None, Depends(f), Doc('text')]",
            "x: ? & Depends(f)",
        ),
        ("x: Annotated[Filter, Depends()]", "x: Filter & Depends()"),
        (
            "x: Annotated[Annotated[User, Depends(f)], Depends(g)]",
            "x: User & Depends(f), Depends(g)",
        ),
        (
            "x: Annotated[User, Depends(f), Query()]",
            "x: User & Depends(f), ?",
        ),
        (
            "x: Annotated[User, *rest, admin_only]",
            "x: User & ?, {admin_only}",
        ),
        ("x: CurrentUser", "x: {CurrentUser}"),
        ("x: deps.CurrentUser = None", "x: {deps.CurrentUser}"),
    ] {
        let source = format!("{IMPORTS}def view(a, {written}): ...\n");
        assert_eq!(parameters(&source), [read], "{written}");
    }
}

#[test]
fn what_states_no_dependency_is_not_kept() {
    for written in [
        "x",
        "x=1",
        "x=Query(1)",
        "x: int = Query()",
        "x: Annotated[int, Query()]",
        "x: datetime",
        "x: Local",
        "x: Optional[CurrentUser] = None",
        "x: CurrentUser | None = None",
        "x: Optional[Annotated[User, Depends(f)]] = None",
        "x: 'CurrentUser'",
        "x: list[CurrentUser]",
        "x=[Depends(f)]",
        "*x: CurrentUser",
        "**x: CurrentUser",
    ] {
        let source = format!("{IMPORTS}def view(a, {written}): ...\n");
        let read = parameters(&source);
        let undecided = read == ["x: int & ?"];
        assert!(read.is_empty() || undecided, "{written}: {read:?}");
    }
}

#[test]
fn a_marker_is_fastapis_and_nothing_else() {
    let use_it = "def view(x=Depends(f)): ...\n";
    for (imports, is_one) in [
        ("from fastapi import Depends", true),
        ("from fastapi.param_functions import Depends", true),
        ("from fastapi.params import Depends", true),
        (
            "from fastapi import Depends\nfrom fastapi import Depends",
            true,
        ),
        ("from fastapi import Security as Depends", true),
        ("from fast_depends import Depends", false),
        ("from app.compat import Depends", false),
        ("from fastapi import Query as Depends", false),
        ("from fastapi import *", false),
        ("def Depends(f): ...", false),
        (
            "try:\n    from fastapi import Depends\nexcept ImportError:\n    from app import Depends",
            false,
        ),
        (
            "from fastapi import Depends\nDepends = wrap(Depends)",
            false,
        ),
        (
            "from fastapi import Depends\ndef build(Depends): ...",
            false,
        ),
        ("", false),
    ] {
        let read = parameters(&format!("{imports}\n{use_it}"));
        assert_eq!(read, ["x = Depends(f)"][..usize::from(is_one)], "{imports}");
    }
}

#[test]
fn the_modules_names_that_hold_one() {
    let source = format!(
        "{IMPORTS}
User1 = Annotated[User, Depends(f)]
User2: t.TypeAlias = Annotated[User, Depends(f)]
type User3 = Annotated[User, Depends(f)]
type Page[T] = Annotated[T, Depends(page)]
Again = User1
Imported = CurrentUser
Described = Annotated[CurrentUser, Doc('text')]
only = Depends(f)
COMMON = [Depends(f), only, *OTHERS, a if x else b]
MORE = COMMON + (only,)
Number = Annotated[int, Ge(1)]
LIMIT = 10
NAMES = ['a', LIMIT]
if x:
    Late = Annotated[User, Depends(f)]
def build():
    Inner = Annotated[User, Depends(f)]
class K:
    attribute = Depends(f)
"
    );
    assert_eq!(
        names(&source),
        [
            "User1 = User & Depends(f)",
            "User2 = User & Depends(f)",
            "User3 = User & Depends(f)",
            "Page = T & Depends(page)",
            "Again = {User1}",
            "Imported = {CurrentUser}",
            "Described = CurrentUser & ",
            "only = Depends(f)",
            "COMMON = [Depends(f), {only}, {OTHERS}, ?]",
            "MORE = [{COMMON}, [{only}]]",
            "Late = User & Depends(f)",
        ]
    );
}

/// An import of the name has to find what declares it.
#[test]
fn a_type_statement_declares_its_name_as_an_assignment_does() {
    let analysis = analyze(
        "type A = int\ntype B[T] = list[T]\nC = int\ndef f():\n    type D = int\n    D()\n",
    );
    let symbols: Vec<_> = analysis
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.kind))
        .collect();
    assert_eq!(
        symbols,
        [
            ("A", SymbolKind::Variable),
            ("B", SymbolKind::Variable),
            ("C", SymbolKind::Variable),
            ("f", SymbolKind::Function),
        ]
    );
    let bound: Vec<_> = analysis.name_bindings.iter().map(|b| &b.name).collect();
    assert_eq!(bound, ["D"], "a local of `f`, which a call goes through");
}

const ROUTES: &str = "
from fastapi import APIRouter, FastAPI
router = APIRouter(prefix='/x', dependencies=[Depends(a)])
app: FastAPI = FastAPI(dependencies=COMMON)
app.include_router(router, dependencies=[Depends(b), *COMMON] + MORE)
get_app().include_router(router, dependencies=(Depends(c),))
app.include_router(router, dependencies=pick())
app.include_router(router)

@router.get('/a', dependencies=[Depends(d), pick()])
@limiter.limit('1/s')
@router.post('/a')
def one(): ...

@router.websocket('/ws', dependencies=None)
async def two(): ...

@app.route('/b')
@app.on_event('startup')
@app.middleware('http')
def three(): ...

@app.api_route('/d')
@wrap[0]
def four(): ...

class Views:
    @router.delete('/e')
    def five(self): ...

app.add_api_route('/f', views.six, dependencies=[Depends(e)])
app.router.add_api_websocket_route(path='/g', endpoint=seven)
app.add_api_route('/h', make())
";

#[test]
fn the_endpoints_and_the_lists() {
    let analysis = analyze(&format!("{IMPORTS}{ROUTES}"));
    let facts = &analysis.depends;
    let lists: Vec<_> = facts.lists.iter().map(|l| value(&l.value)).collect();
    assert_eq!(
        lists,
        [
            "[Depends(a)]",
            "{COMMON}",
            "[[Depends(b), {COMMON}], {MORE}]",
            "[Depends(c)]",
            "?",
        ]
    );
    // The spans are the ones the declarations and the inclusions have.
    let made: Vec<Span> = analysis.routers.iter().map(|r| r.span).collect();
    let included: Vec<Span> = analysis.router_inclusions.iter().map(|i| i.span).collect();
    let on: Vec<Span> = facts.lists.iter().map(|l| l.on).collect();
    assert_eq!(on[..2], made);
    assert_eq!(on[2..], included[..3]);

    let endpoints: Vec<_> = facts
        .endpoints
        .iter()
        .map(|e| {
            let handler = match &e.handler {
                EndpointHandler::Function(at) => {
                    let mut symbols = analysis.symbols.iter();
                    let symbol = symbols.find(|s| s.span == *at).expect("a symbol is there");
                    symbol.qualified.clone()
                }
                EndpointHandler::Reference(name) => format!("-> {name}"),
            };
            let list = e.dependencies.as_ref().map_or("-".to_owned(), value);
            let wrapped = e.wrapped_by.join(",");
            format!("{} {handler} {list} {wrapped}", e.receiver)
        })
        .collect();
    assert_eq!(
        endpoints,
        [
            "router one [Depends(d), ?] limiter.limit",
            "router one - ",
            "router two - ",
            "app four - …",
            "router Views.five - ",
            "app -> views.six [Depends(e)] ",
            "app.router -> seven - ",
        ]
    );
    // Every HTTP route is one of them, and a websocket is no route.
    let at: Vec<Span> = facts.endpoints.iter().map(|e| e.at).collect();
    let routes: Vec<_> = analysis.routes.iter().collect();
    assert_eq!(routes.len(), 7, "{routes:?}");
    let known = routes.iter().filter(|r| at.contains(&r.span)).count();
    assert_eq!(known, 5, "all but `route` and the call `make()`");
}

#[test]
fn the_functions_that_return_the_one_they_define() {
    let given_out = |source: &str| {
        let analysis = analyze(source);
        let name = |at: Span| {
            let mut symbols = analysis.symbols.iter();
            let symbol = symbols.find(|s| s.span == at).expect("a symbol is there");
            symbol.qualified.clone()
        };
        let facts = analysis.depends.handed_out.iter();
        facts
            .map(|(outer, inner)| format!("{} -> {}", name(*outer), name(*inner)))
            .collect::<Vec<_>>()
    };
    let inner = "    def check(): ...\n";
    for (source, found) in [
        (
            format!("def need(role):\n    '''text'''\n{inner}    return check\n"),
            true,
        ),
        (
            "def need():\n    async def check():\n        x = check\n        return 1\n    return (check)\n"
                .to_owned(),
            true,
        ),
        (
            format!("def need(a):\n{inner}    if a:\n        return check\n    return check\n"),
            true,
        ),
        // It may give something else, or nothing.
        (
            format!("def need(a):\n{inner}    if a:\n        return a\n    return check\n"),
            false,
        ),
        (
            format!("def need(a):\n{inner}    if a:\n        return check\n"),
            false,
        ),
        (format!("def need():\n{inner}    return wrap(check)\n"), false),
        (format!("def need():\n{inner}    return other\n"), false),
        // It is not the function that is written there.
        (
            format!("def need():\n{inner}    check = wrap(check)\n    return check\n"),
            false,
        ),
        (format!("def need():\n{inner}{inner}    return check\n"), false),
        (
            "def need(f):\n    @wraps(f)\n    def check(): ...\n    return check\n".to_owned(),
            false,
        ),
        (
            format!(
                "def need():\n{inner}    def other():\n        nonlocal check\n        check = 1\n    return check\n"
            ),
            false,
        ),
        (
            format!("def need():\n{inner}    from a import check\n    return check\n"),
            false,
        ),
        // Calling it does not give the function.
        (format!("async def need():\n{inner}    return check\n"), false),
        (format!("def need():\n{inner}    yield 1\n    return check\n"), false),
    ] {
        let expected = ["need -> need.check"];
        assert_eq!(given_out(&source), expected[..usize::from(found)], "{source}");
    }
}

#[test]
fn what_replaces_a_dependency() {
    for (written, read) in [
        ("app.dependency_overrides[f] = g", &["f"][..]),
        ("app.dependency_overrides[m.f] = lambda: 1", &["m.f"]),
        ("app.dependency_overrides[fs[0]] = g", &["?"]),
        ("app.dependency_overrides = {f: g, m.h: g}", &["f", "m.h"]),
        ("app.dependency_overrides = {**others}", &["?"]),
        ("app.dependency_overrides = others", &["?"]),
        ("app.dependency_overrides |= {f: g}", &["f"]),
        ("app.dependency_overrides.update({f: g})", &["f"]),
        ("app.dependency_overrides.update(others)", &["?"]),
        ("app.dependency_overrides.setdefault(f, g)", &["f"]),
        ("replace(app.dependency_overrides)", &["?"]),
        ("replace(on=app.dependency_overrides)", &["?"]),
        ("held = app.dependency_overrides", &["?"]),
        ("a.b.app.dependency_overrides[f] = g", &["f"]),
        // These replace nothing.
        ("app.dependency_overrides = {}", &[]),
        ("app.dependency_overrides.clear()", &[]),
        ("app.dependency_overrides.pop(f, None)", &[]),
        ("del app.dependency_overrides[f]", &[]),
        ("held = app.dependency_overrides[f]", &[]),
        ("held = app.dependency_overrides.copy()", &[]),
        ("held = f in app.dependency_overrides", &[]),
        ("print(len(app.dependency_overrides))", &[]),
        ("app.my_dependency_overrides[f] = g", &[]),
    ] {
        let facts = analyze(&format!("{written}\n")).depends;
        let found: Vec<_> = facts.overrides.iter().map(|o| callable(&o.of)).collect();
        assert_eq!(found, read, "{written}");
    }
}

/// A name nothing calls is not among the file's bindings, and may be shadowed
/// all the same.
#[test]
fn the_bindings_of_the_names_used_are_kept() {
    let analysis = analyze(
        "from fastapi import Depends\nfrom app import load, other\n\
         def build(load, unused):\n    @app.get('/x')\n    def view(x=Depends(load)): ...\n",
    );
    let kept: Vec<_> = analysis.depends.bindings.iter().collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].name, "load");
    assert_eq!(kept[0].function.as_deref(), Some("build"));
    assert!(analysis.name_bindings.is_empty(), "no call goes through it");
}

/// What a request is matched with, and what a call is resolved from, do not
/// depend on these facts.
#[test]
fn nothing_else_of_the_file_changes() {
    let with = analyze(&format!("{IMPORTS}{ROUTES}"));
    assert!(with.http_calls.is_empty());
    let document = serde_json::to_string(&with).expect("serialises");
    assert!(!document.contains("depends"), "{document}");
    let in_signatures =
        analyze("from fastapi import Depends\n@app.get('/x')\ndef f(x=Depends(g())): ...\n");
    assert!(in_signatures.calls.is_empty());
}

#[test]
fn a_metaclass_decides_what_calling_the_class_does() {
    let analysis = analyze(
        "class A(metaclass=Singleton): ...\nclass B(Base, metaclass=ABCMeta): ...\n\
         class C(Generic[T]): ...\nclass D(Base, metaclass=m.Meta): ...\n",
    );
    let classes = analysis.depends.metaclasses.iter();
    let lines: Vec<_> = classes.map(|class| class.start_line).collect();
    assert_eq!(lines, [1, 4]);
}

/// `patch` and `get` are methods of more than a router.
#[test]
fn a_decorator_that_gives_no_path_makes_no_endpoint() {
    for (decorator, found) in [
        ("mock.patch('app.x')", false),
        ("registry.get('name')", false),
        ("registry.get('na' 'me')", false),
        ("cache.delete()", false),
        ("server.get('/x')", true),
        ("server.get('')", true),
        ("server.get(path='/x')", true),
        ("server.get(PATH)", true),
        ("server.get(f'{PATH}/x')", true),
        ("router.get('x')", true),
    ] {
        let source = format!("{IMPORTS}@{decorator}\ndef view(a=Depends(b)): ...\n");
        let endpoints = analyze(&source).depends.endpoints;
        assert_eq!(!endpoints.is_empty(), found, "{decorator}");
    }
}
