//! A declaration is named by what contains it, in every edge (issue #301).
//!
//! `one_name/cases.txt` lists each edge of small projects. A function that one
//! part of the analysis names plainly and another in full would be two nodes,
//! and its row would be missing the other's edges.

use std::path::{Path, PathBuf};

use cartograph_core::{EdgeKind, NodeId};
use cartograph_graph::{ArchitectureGraph, diff};
use cartograph_pipeline::incremental::IncrementalState;
use cartograph_pipeline::pipeline::{self, Options};
use cartograph_testkit::canonical::assert_graphs_equal;

const CASES: &str = include_str!("one_name/cases.txt");

/// What every Python file of a case starts with.
const HEAD: &str = "\
from fastapi import APIRouter, FastAPI
from models import AuditLog, Order
app = FastAPI()
";

const MODELS: &str = "\
from sqlalchemy.orm import DeclarativeBase
class Base(DeclarativeBase): ...
class Order(Base):
    __tablename__ = 'orders'
class AuditLog(Base):
    __tablename__ = 'audit_log'
";

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let name = format!("cartograph-one-name-{tag}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        Self(root)
    }

    fn write(&self, path: &str, source: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder is made");
        std::fs::write(path, source).expect("a file is written");
    }

    fn graph(&self) -> ArchitectureGraph {
        graph_of(&self.0)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn graph_of(root: &Path) -> ArchitectureGraph {
    let analysis = pipeline::run(root, Options { quiet: true });
    analysis.expect("the tree analyses").graph
}

/// The edges as `from -> to`, without those of a model to its table.
fn edges(graph: &ArchitectureGraph) -> Vec<String> {
    let name = |id: NodeId| graph.node(id).expect("an endpoint").name().to_owned();
    let mut edges: Vec<String> = graph
        .edges()
        .filter(|edge| edge.kind() != EdgeKind::Queries)
        .map(|edge| format!("{} -> {}", name(edge.source()), name(edge.target())))
        .collect();
    edges.sort();
    edges
}

#[test]
fn every_edge_of_a_function_is_at_its_own_node() {
    let mut wrong = Vec::new();
    let cases = CASES.split("\n### ").skip(2);
    for (n, case) in cases.enumerate() {
        let (name, body) = case.split_once('\n').expect("a case has files");
        let repo = TempRepo::new(&format!("case-{n}"));
        repo.write("models.py", MODELS);
        let (mut expected, mut files) = (Vec::new(), Vec::<(&str, String)>::new());
        for line in body.lines() {
            if let Some(path) = line.strip_prefix("--- ") {
                let is_python = path.rsplit('.').next() == Some("py");
                files.push((path, if is_python { HEAD } else { "" }.to_owned()));
            } else if let Some(edge) = line.strip_prefix("=> ") {
                expected.extend((edge != "nothing").then_some(edge));
            } else {
                let (_, source) = files.last_mut().expect("a line is in a file");
                source.push_str(line);
                source.push('\n');
            }
        }
        for (path, source) in &files {
            repo.write(path, source);
        }
        let found = edges(&repo.graph());
        if found != expected {
            wrong.push(format!("{name}:\n  {}", found.join("\n  ")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const SHOP: &str = "\
class AuditRepo:
    def create(self, s):
        s.add(AuditLog())
@app.post('/api/orders')
def create(s):
    s.add(Order())
";

fn shop(tag: &str, main: &str) -> TempRepo {
    let repo = TempRepo::new(tag);
    repo.write("models.py", MODELS);
    repo.write("main.py", &format!("{HEAD}{main}"));
    repo.write(
        "web/api.ts",
        "export const send = () => fetch('/api/orders', { method: 'POST' });\n",
    );
    repo
}

/// What `diff` says changed between two trees: added, removed and changed.
fn changes(before: &TempRepo, after: &TempRepo) -> [usize; 3] {
    let changed = diff::diff(&before.graph(), &after.graph());
    [
        changed.added.len(),
        changed.removed.len(),
        changed.changed.len(),
    ]
}

#[test]
fn a_change_beside_a_function_does_not_rename_it() {
    let before = shop("before", SHOP);
    assert_eq!(changes(&before, &shop("same", SHOP)), [0; 3]);
    // A class of the same method, which uses no model, before and after.
    let unrelated = "class Unrelated:\n    def create(self):\n        return 1\n";
    let first = shop("first", &format!("{unrelated}{SHOP}"));
    assert_eq!(changes(&before, &first), [0; 3]);
    let last = shop("last", &format!("{SHOP}{unrelated}"));
    assert_eq!(changes(&before, &last), [0; 3]);
    // One that does use one is one relationship more.
    let used = "class Used:\n    def create(self, s):\n        s.add(Order())\n";
    let more = shop("more", &format!("{used}{SHOP}"));
    assert_eq!(changes(&before, &more), [1, 0, 0]);
    // The other order of the two.
    let (class, function) = SHOP.split_at(SHOP.find("@app").expect("a route"));
    let turned = shop("turned", &format!("{function}{class}"));
    assert_eq!(changes(&before, &turned), [0; 3]);
}

/// The same in TypeScript: neither the object's requests nor the URL that a
/// function of the module makes depend on a class beside them.
#[test]
fn a_class_beside_a_client_changes_none_of_its_requests() {
    let client = "\
export const path = (id: string) => `/api/orders`;
export const api = { send: () => fetch('/api/orders', { method: 'POST' }) };
export const again = () => api.send();
export const other = () => fetch(path('1'), { method: 'POST' });
";
    let class = "export class Unrelated { send() { return 1; } path() { return 2; } again() {} }\n";
    let trees = ["", class].map(|class| {
        let repo = shop(&format!("client-{}", class.len()), SHOP);
        repo.write("web/client.ts", &format!("{client}{class}"));
        repo
    });
    let found = edges(&trees[0].graph());
    assert!(found.contains(&"again -> api.send".to_owned()), "{found:?}");
    assert!(found.contains(&"other -> create".to_owned()), "{found:?}");
    assert_eq!(changes(&trees[0], &trees[1]), [0; 3]);
}

/// What a function is called depends on the whole of its file, and on no other.
#[test]
fn an_incremental_run_names_what_a_clean_one_does() {
    let repo = shop("incremental", SHOP);
    let mut state = IncrementalState::new();
    let (class, function) = SHOP.split_at(SHOP.find("@app").expect("a route"));
    let steps = [
        ("as it is", SHOP.to_owned()),
        ("without the class", function.to_owned()),
        ("a second function", format!("{function}{function}")),
        (
            "the class renamed",
            SHOP.replace("class AuditRepo", "class Repo"),
        ),
        ("only the class", class.to_owned()),
        ("as it was", SHOP.to_owned()),
    ];
    for (step, main) in steps {
        repo.write("main.py", &format!("{HEAD}{main}"));
        let options = Options { quiet: true };
        let incremental = pipeline::run_with_cache(&repo.0, options, &mut state);
        let incremental = incremental.expect("the tree analyses");
        assert_graphs_equal(&incremental.graph, &repo.graph(), step);
    }
    let found = edges(&repo.graph());
    assert_eq!(found[0], "AuditRepo.create -> AuditLog", "{found:?}");
}
