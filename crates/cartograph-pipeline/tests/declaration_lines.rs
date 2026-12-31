//! Issue #343: a function's node is at the line that declares it, whichever
//! analysis saw it first, and the edges stay where their claims were seen.
//!
//! In the sources below, a comment `is NAME` marks the line a node must be at.

use std::path::PathBuf;

use cartograph_core::{Node, NodeKind};
use cartograph_graph::ArchitectureGraph;
use cartograph_pipeline::pipeline::{self, Options};

/// A throwaway repository, removed when the test finishes.
struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-declaration-lines-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for (path, source) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
            std::fs::write(path, source).expect("write source");
        }
        Self(root)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn graph_of(tag: &str, files: &[(&str, &str)]) -> ArchitectureGraph {
    let repo = TempRepo::new(tag, files);
    pipeline::run(&repo.0, Options { quiet: true })
        .expect("the tree analyses")
        .graph
}

/// The number of the line of `source` that holds `text`.
fn line_with(source: &str, text: &str) -> u32 {
    let mut lines = source.lines().zip(1..).filter(|(l, _)| l.contains(text));
    let (_, number) = lines
        .next()
        .unwrap_or_else(|| panic!("nothing holds {text:?}"));
    assert!(lines.next().is_none(), "several lines hold {text:?}");
    number
}

fn node<'g>(graph: &'g ArchitectureGraph, file: &str, name: &str) -> &'g Node {
    let mut found = graph
        .nodes()
        .filter(|node| node.name() == name && node.location().is_some_and(|l| l.file() == file));
    let node = found
        .next()
        .unwrap_or_else(|| panic!("no node for {name} in {file}"));
    assert!(found.next().is_none(), "several nodes for {name}");
    node
}

fn line_of(graph: &ArchitectureGraph, file: &str, name: &str) -> u32 {
    node(graph, file, name)
        .location()
        .expect("a location")
        .line()
}

/// Every name marked in `source` is at its mark.
fn assert_marked(graph: &ArchitectureGraph, file: &str, source: &str) {
    let mut marks = 0;
    for (text, number) in source.lines().zip(1..) {
        if let Some((_, name)) = text.split_once(" is ") {
            assert_eq!(line_of(graph, file, name), number, "{name} in {file}");
            marks += 1;
        }
    }
    assert!(marks > 0, "nothing is marked in {file}");
}

const MODELS: &str = "\
from django.db import models


class Order(models.Model):  # is Order
    total = models.IntegerField()
";

const ROUTES: &str = r#"from fastapi import FastAPI

from .models import Order

app = FastAPI()


@app.get("/one")
def one():  # is one
    return 1


@app.get("/two")
@cached(60)
def two():  # is two
    return 2


@app.get(
    "/long",
    tags=["a"],
)
async def long():  # is long
    return 3


@login_required
@app.get("/second")
def second():  # is second
    return 4


@app.get("/query")
def query():  # is query
    """Lists them."""

    return Order.objects.all()


def find():  # is find
    """Finds them."""
    return Order.objects.all()


@app.get("/calls")
def calls():  # is calls
    return find()
"#;

#[test]
fn a_python_function_is_at_its_def() {
    let paths = [
        "one",
        "two",
        "long",
        "second",
        "query",
        "calls",
        "reference",
    ];
    let client: Vec<String> = paths
        .iter()
        .map(|p| format!("export const c_{p} = () => fetch('/{p}');\n"))
        .collect();
    let graph = graph_of(
        "routes",
        &[
            ("shop/models.py", MODELS),
            ("shop/main.py", ROUTES),
            ("web/client.ts", &client.concat()),
        ],
    );
    assert_marked(&graph, "shop/main.py", ROUTES);
    assert_marked(&graph, "shop/models.py", MODELS);
}

const SERVICES: &str = r#"from .models import Order


class Store:
    kind = "store"

    def save(self):  # is Store.save
        """Saves it."""
        return Order.objects.create()

    @staticmethod
    def count():  # is Store.count
        total = 0
        return total + Order.objects.count()


class Archive:
    def purge(self):
        return None


class Shelf:
    def purge(self):  # is Shelf.purge
        if self:
            return Order.objects.all().delete()


def outer():
    def inner():  # is outer.inner
        value = 1
        return Order.objects.get(id=value)

    return inner
"#;

#[test]
fn a_method_and_a_nested_function_are_at_their_def() {
    let files = [("shop/models.py", MODELS), ("shop/services.py", SERVICES)];
    let graph = graph_of("services", &files);
    assert_marked(&graph, "shop/services.py", SERVICES);
}

const CLIENT: &str = "\
export async function listOrders() { // is listOrders
  const query = '';
  return fetch('/a');
}

export const getOrder = async () => { // is getOrder
  return fetch('/b');
};

export class Orders {
  async remove() { // is Orders.remove
    const query = '';
    return fetch('/c');
  }
}

export const api = {
  create() { // is api.create
    return fetch('/d');
  },
  update: async () => { // is api.update
    return fetch('/e');
  },
};

export default function save() { // is save
  return fetch('/f');
}
";

#[test]
fn a_typescript_function_is_at_its_declaration() {
    let server: String = std::iter::once("from fastapi import FastAPI\napp = FastAPI()\n".into())
        .chain(["a", "b", "c", "d", "e", "f"].map(|p| {
            format!("@app.get('/{p}')\n@app.post('/{p}')\ndef h_{p}():  # is h_{p}\n    pass\n")
        }))
        .collect();
    let files = [("api/main.py", server.as_str()), ("web/client.ts", CLIENT)];
    let graph = graph_of("client", &files);
    assert_marked(&graph, "web/client.ts", CLIENT);
    assert_marked(&graph, "api/main.py", &server);
}

/// The claim was seen at the request, and its evidence says where the route
/// is: neither is about where a function starts.
#[test]
fn an_edge_and_its_evidence_do_not_move() {
    let server =
        "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get('/a')\ndef a():\n    pass\n";
    let client = "export function load() {\n  const x = 1;\n  return fetch('/a');\n}\n";
    let files = [("api/main.py", server), ("web/client.ts", client)];
    let graph = graph_of("edges", &files);
    assert_eq!(line_of(&graph, "web/client.ts", "load"), 1);
    assert_eq!(line_of(&graph, "api/main.py", "a"), 5);
    let edge = graph.edges().next().expect("the request is matched");
    assert_eq!(edge.location().line(), line_with(client, "fetch"));
    let evidence = edge.evidence().as_str();
    assert!(evidence.contains("api/main.py:4"), "{evidence}");
}

/// Two functions of one name in one file are two nodes (#301). The route ends at the one it
/// is written on, not at the first or the last.
#[test]
fn the_decorator_says_which_of_two_functions_it_is() {
    let server = r#"from fastapi import FastAPI

app = FastAPI()


def dup():
    return 0


@app.get("/dup")
def dup():  # is dup#2
    return 1


def dup():
    return 2
"#;
    let client = "export const load = () => fetch('/dup');\n";
    let files = [("api/main.py", server), ("web/client.ts", client)];
    assert_marked(&graph_of("dup", &files), "api/main.py", server);
}

/// A route whose view is not found has no function to point at, and a request
/// outside every function belongs to its file: neither moves, although a method
/// of the view's name is declared further down.
#[test]
fn a_route_and_a_file_keep_their_line() {
    let urls = r#"from django.urls import path
from missing_package import index

urlpatterns = [
    path("orders/", index),
]


class Panel:
    def index(self):
        return 1
"#;
    let client = "\n\nfetch('/orders/');\n";
    let files = [("shop/urls.py", urls), ("web/client.ts", client)];
    let graph = graph_of("route", &files);
    let mut seen: Vec<(NodeKind, u32)> = graph
        .nodes()
        .map(|node| (node.kind(), node.location().expect("a location").line()))
        .collect();
    seen.sort_by_key(|(_, line)| *line);
    let route = (NodeKind::Route, line_with(urls, "path(\""));
    assert_eq!(seen, [(NodeKind::File, 1), route]);
}
