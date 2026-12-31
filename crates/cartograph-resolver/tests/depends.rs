//! The functions `FastAPI` calls before an endpoint (#318): the projects of
//! `depends/cases.txt`, each with every `Call` edge it has.

use std::fmt::Write as _;

use cartograph_core::EdgeKind;
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{
    Dependencies, HandlerIndex, ModuleIndex, OrmAnalysis, RouterIndex, add_orm_edges,
    add_python_call_edges,
};

const CASES: &str = include_str!("depends/cases.txt");

/// In every project: models, a session, and functions that query.
const MODELS: &str = "\
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column

class Base(DeclarativeBase): pass

class User(Base):
    __tablename__ = 'users'
    id: Mapped[int] = mapped_column(primary_key=True)
";

const DATA: &str = "\
from models import User

def user(db): return db.query(User).first()
def role(db): return db.query(User).first()
def key(db): return db.query(User).first()
def idle(db): return db
";

/// What a line `$` of a case stands for.
const HEAD: &str = "\
from typing import Annotated
from fastapi import APIRouter, Depends, FastAPI, Security
from data import idle, key, role, user
app = FastAPI()
";

/// One edge of a graph, for a test to compare.
struct Edge {
    from: String,
    to: String,
    at: String,
    evidence: String,
}

fn edges(files: &[FileAnalysis]) -> Vec<Edge> {
    let modules = ModuleIndex::build(files);
    let orm = OrmAnalysis::build(files);
    let handlers = HandlerIndex::build(files, &modules);
    let routers = RouterIndex::build(files, &modules);
    let dependencies = Dependencies::find(files, &modules, &handlers, &routers);
    let mut graph = ArchitectureGraph::new();
    add_orm_edges(&mut graph, &orm, None).expect("endpoints exist");
    add_python_call_edges(&mut graph, files, &modules, &orm, &dependencies, None)
        .expect("endpoints exist");
    let name = |id| graph.node(id).expect("a node").name().to_owned();
    let calls = graph.edges().filter(|e| e.kind() == EdgeKind::Call);
    calls
        .map(|e| Edge {
            from: name(e.source()),
            to: name(e.target()),
            at: format!("{}:{}", e.location().file(), e.location().line()),
            evidence: e.evidence().to_string(),
        })
        .collect()
}

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut parser = Analyzer::new().expect("grammars load");
    let given = |path: &str| files.iter().any(|(given, _)| *given == path);
    let shared = [("models.py", MODELS), ("data.py", DATA)];
    let shared = shared.into_iter().filter(|(path, _)| !given(path));
    shared
        .chain(files.iter().copied())
        .map(|(path, source)| parser.analyze_source(path, source).expect("a valid path"))
        .collect()
}

#[test]
fn every_project_has_the_edges_the_cases_say() {
    let mut wrong = String::new();
    let (_, cases) = CASES.split_once("\n### ").expect("there are cases");
    let mut count = 0;
    for case in cases.split("\n### ") {
        count += 1;
        let (title, files) = case.split_once('\n').expect("a case has files");
        let (_, expected) = title.rsplit_once(": ").expect("a case says its edges");
        let mut expected: Vec<&str> = match expected {
            "none" => Vec::new(),
            edges => edges.split(", ").collect(),
        };
        // The text before the first file is `main.py`.
        let files = files.replace("$\n", HEAD);
        let sources: Vec<(&str, &str)> = files
            .split("--- ")
            .enumerate()
            .map(|(place, file)| match place {
                0 => ("main.py", file),
                _ => file.split_once('\n').unwrap_or((file, "")),
            })
            .collect();
        let parsed = analyze(&sources);
        for file in &parsed {
            assert!(file.diagnostics.is_empty(), "{title}: {}", file.path);
        }
        let found = edges(&parsed);
        let mut found: Vec<String> = found
            .iter()
            .map(|e| format!("{} -> {}", e.from, e.to))
            .collect();
        found.sort_unstable();
        expected.sort_unstable();
        if found != expected {
            let _ = writeln!(wrong, "{title}\n    found {found:?}");
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
    assert!(count > 75, "{count}");
}

/// The evidence says who calls, for what, through which names, where the
/// function is and how it reaches a model; the place is where the dependency is
/// stated.
#[test]
fn the_evidence_says_what_is_stated_where() {
    let main = "\
from fastapi import APIRouter, Depends, FastAPI
from app.deps import COMMON, CurrentUser, Filter, admin, audit, need
app = FastAPI(
    dependencies=[
        Depends(audit),
    ],
)
router = APIRouter(dependencies=COMMON)
app.include_router(router, dependencies=[Depends(need('x'))])
def local(user: CurrentUser): ...
@router.get('/x')
@limit
@cached(1)
def x(
    user: CurrentUser,
    own=Depends(local), chosen: Filter = Depends(),
): ...
@app.get('/y', dependencies=[Depends(admin)])
def y(): ...
";
    let deps = "\
from typing import Annotated
from fastapi import Depends
from models import User
def load(db): return db.query(User).first()
def audit(db): return load(db)
class Base:
    def __init__(self, db): db.query(User)
    def __call__(self, db): db.query(User)
class Filter(Base): ...
def need(role):
    def check(db): db.query(User)
    return check
admin = Filter(1)
CurrentUser = Annotated[User, Depends(load)]
COMMON = [Depends(load)]
";
    let files = analyze(&[
        ("main.py", main),
        ("app/__init__.py", ""),
        ("app/deps.py", deps),
    ]);
    let mut found: Vec<String> = edges(&files)
        .iter()
        .filter(|e| e.evidence.starts_with("FastAPI"))
        .map(|e| format!("{} {}", e.at, e.evidence))
        .collect();
    found.sort_unstable();
    let expected = [
        "main.py:10 FastAPI calls load for `user` of local, through `CurrentUser` at \
         app/deps.py:14, declared at app/deps.py:4, which uses a model through the ORM",
        "main.py:16 FastAPI calls Base.__init__ for `chosen` of x, of the class declared at \
         app/deps.py:9 via `from app.deps import Filter`, inherited from `Base`, which uses a \
         model through the ORM [assumes `@limit` and `@cached` keep the function's parameters]",
        "main.py:16 FastAPI calls local for `own` of x, declared in the same file at line 10, \
         which reaches one through a dependency of its own [assumes `@limit` and `@cached` keep \
         the function's parameters]",
        "main.py:18 FastAPI calls Base.__call__ before y, by `dependencies` of the route, of the \
         class declared at app/deps.py:9, inherited from `Base`, which uses a model through the \
         ORM",
        "main.py:5 FastAPI calls audit before x, by `dependencies` of the application at \
         main.py:3, declared at app/deps.py:5 via `from app.deps import audit`, which reaches \
         one through a call it makes",
        "main.py:5 FastAPI calls audit before y, by `dependencies` of the application at \
         main.py:3, declared at app/deps.py:5 via `from app.deps import audit`, which reaches \
         one through a call it makes",
        "main.py:8 FastAPI calls load before x, by `dependencies` of the router at main.py:8, \
         through `COMMON` at app/deps.py:15, declared at app/deps.py:4, which uses a model \
         through the ORM",
        "main.py:9 FastAPI calls need.check before x, by `dependencies` of the inclusion at \
         main.py:9, which `need`, declared at app/deps.py:10 via `from app.deps import need`, \
         returns, which uses a model through the ORM",
    ];
    assert_eq!(found, expected, "{found:#?}");
}

/// What replaces a dependency by a name that is not read may replace any: the
/// links stay, and each says so.
#[test]
fn a_replacement_that_is_not_read_is_stated() {
    let source = "\
from fastapi import Depends, FastAPI
from fastapi.security import HTTPBearer
from data import user
app = FastAPI()
bearer = HTTPBearer()
app.dependency_overrides[HTTPBearer] = other
";
    let route = "@app.get('/x')\ndef x(u=Depends(user)): ...\n";
    let assumed = " [assumes `dependency_overrides` at main.py:7 does not replace it]";
    for (unread, assumes) in [
        ("def put(f, g): app.dependency_overrides[f] = g\n", assumed),
        ("app.dependency_overrides.update(given)\n", assumed),
        ("prepare(app.dependency_overrides)\n", assumed),
        ("print(app.dependency_overrides)\n", ""),
    ] {
        let found = edges(&analyze(&[(
            "main.py",
            &format!("{source}{unread}{route}"),
        )]));
        assert_eq!(found.len(), 1, "{unread}");
        let ending = format!("which uses a model through the ORM{assumes}");
        assert!(
            found[0].evidence.ends_with(&ending),
            "{}",
            found[0].evidence
        );
    }
}

/// An inclusion whose router is not identified may mount any of them without the
/// list (#318). The link stays, and says so where that would make it untrue.
#[test]
fn an_inclusion_of_a_router_that_is_not_known_is_stated() {
    let users = "\
from fastapi import APIRouter, Depends
from data import role
router = APIRouter(dependencies=[Depends(role)])
@router.get('/x')
def x(): ...
";
    let items = "from fastapi import APIRouter\nrouter = APIRouter()\n";
    let head = "\
import routes
from fastapi import APIRouter, Depends, FastAPI
from data import key, user
from elsewhere import theirs
from routes import items, users
app = FastAPI(dependencies=[Depends(key)])
other = FastAPI()
";
    let listed = "app.include_router(users.router, dependencies=[Depends(user)])\n";
    let on_other = "other.include_router(users.router, dependencies=[Depends(user)])\n";
    let assumed = " [assumes the `include_router` at main.py:9 does not mount the router \
                   without them]";
    // What the project adds, its own inclusion, and what is said beside the edges
    // by the inclusion's list and by the application's.
    let cases = [
        // In the same application, which adds its own to whichever it is.
        (
            "for r in [users.router, items.router]:\n    app.include_router(r)\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", assumed)],
        ),
        (
            "for m in (users, items):\n    app.include_router(m.router)\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", assumed)],
        ),
        // The router that is protected is not in the loop, and the link is true.
        (
            "for r in [items.router]:\n    app.include_router(r)\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", assumed)],
        ),
        (
            "versions = {'v1': users.router}\napp.include_router(versions['v1'])\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", assumed)],
        ),
        (
            "\napp.include_router(getattr(routes, 'users').router)\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", assumed)],
        ),
        // Of another application.
        (
            "for r in [users.router]:\n    other.include_router(r)\n",
            listed,
            vec![("key", assumed), ("role", ""), ("user", assumed)],
        ),
        (
            "def mount(target, r):\n    target.include_router(r)\nmount(other, users.router)\n",
            listed,
            vec![("key", assumed), ("role", ""), ("user", assumed)],
        ),
        (
            "for r in [items.router]:\n    app.include_router(r)\n",
            on_other,
            vec![("role", ""), ("user", assumed)],
        ),
        // Each of these is known not to be the router.
        ("", listed, vec![("key", ""), ("role", ""), ("user", "")]),
        (
            "app.include_router(theirs)\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", "")],
        ),
        (
            "def make():\n    made = APIRouter()\n    return made\napp.include_router(make())\n",
            listed,
            vec![("key", ""), ("role", ""), ("user", "")],
        ),
        // A second mount that is known, and has no list.
        (
            "app.include_router(users.router, prefix='/public')\n",
            listed,
            vec![("key", ""), ("role", "")],
        ),
    ];
    for (added, own, expected) in cases {
        let main = format!("{head}{added}{own}");
        let files = analyze(&[
            ("main.py", &main),
            ("routes/__init__.py", ""),
            ("routes/users.py", users),
            ("routes/items.py", items),
        ]);
        let mut found: Vec<(String, String)> = edges(&files)
            .into_iter()
            .map(|e| {
                let (_, ending) = e.evidence.split_once("through the ORM").expect("a model");
                (e.to, ending.to_owned())
            })
            .collect();
        found.sort_unstable();
        let found: Vec<(&str, &str)> = found.iter().map(|(a, b)| (&**a, &**b)).collect();
        assert_eq!(found, expected, "{added}{own}");
    }
}

/// Of two places that state one dependency, the edge cites what holds for sure.
#[test]
fn a_parameter_is_cited_before_a_list_that_may_not_hold() {
    let source = "\
from fastapi import APIRouter, Depends, FastAPI
from data import user
app = FastAPI()
router = APIRouter()
for r in given:
    app.include_router(r)
app.include_router(router, dependencies=[Depends(user)])
@router.get('/x')
def x(u=Depends(user)): ...
";
    let found = edges(&analyze(&[("main.py", source)]));
    assert_eq!(found.len(), 1);
    let evidence = &found[0].evidence;
    assert!(evidence.contains("for `u` of x"), "{evidence}");
    assert!(!evidence.contains("assumes"), "{evidence}");
}
