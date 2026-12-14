//! Python call edges, exercised through the real binary (issue #163).
//!
//! A Django view that calls a helper which queries a model used to stop at
//! the view: the graph held no call edge between Python functions, so
//! `trace` from the view found no node and `blast` on the table missed it.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn cartograph() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
}

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-pycalls-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = cartograph()
            .args(args)
            .arg("--path")
            .arg(&self.root)
            .arg("--json")
            .output()
            .expect("the binary runs");
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "{args:?} did not emit JSON: {e}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const MODELS: &str = r#"
from django.db import models

class Order(models.Model):
    class Meta:
        db_table = "orders"
"#;

const URLS: &str = r#"
from django.urls import path
from app import views

urlpatterns = [path("orders/", views.orders_view)]
"#;

/// The issue's reproduction, plus `views` written in `variant`.
fn repro(tag: &str, views: &str, extra: &[(&str, &str)]) -> Tree {
    let tree = Tree::new(tag);
    tree.write("app/__init__.py", "");
    tree.write("app/models.py", MODELS);
    tree.write("app/urls.py", URLS);
    tree.write("app/views.py", views);
    for (path, contents) in extra {
        tree.write(path, contents);
    }
    tree
}

/// The names `blast` reports as dependents of `target`.
fn dependents(tree: &Tree, target: &str) -> Vec<String> {
    let report = tree.json(&["blast", target]);
    let mut names: Vec<String> = report["result"]["reached"]
        .as_array()
        .unwrap_or_else(|| panic!("no reached array: {report}"))
        .iter()
        .map(|entry| entry["node"]["name"].as_str().expect("name").to_owned())
        .collect();
    names.sort();
    names
}

const SAME_MODULE: &str = r"
from app.models import Order

def load_orders():
    return Order.objects.all()

def orders_view(request):
    rows = load_orders()
    return rows
";

#[test]
fn a_view_reaches_the_table_through_a_helper_in_its_own_module() {
    let tree = repro("same-module", SAME_MODULE, &[]);

    let trace = tree.json(&["trace", "app/views.py:orders_view"]);
    assert_eq!(trace["result"]["reaches_table"], true, "{trace}");
    let first = &trace["result"]["steps"][0];
    assert_eq!(first["edge"]["kind"], "call", "{trace}");
    assert_eq!(first["to"]["name"], "load_orders", "{trace}");

    assert_eq!(
        dependents(&tree, "orders"),
        ["Order", "load_orders", "orders_view"],
        "blast on the table must cross the helper"
    );
}

#[test]
fn a_view_reaches_the_table_through_a_helper_it_imports() {
    let helpers = r"
from app.models import Order

def load_orders():
    return Order.objects.all()
";
    for (tag, views) in [
        (
            "absolute",
            "from app.helpers import load_orders\n\ndef orders_view(request):\n    rows = load_orders()\n    return rows\n",
        ),
        (
            "relative",
            "from .helpers import load_orders\n\ndef orders_view(request):\n    rows = load_orders()\n    return rows\n",
        ),
        (
            "module-alias",
            "import app.helpers as h\n\ndef orders_view(request):\n    rows = h.load_orders()\n    return rows\n",
        ),
        (
            "module-from",
            "from app import helpers\n\ndef orders_view(request):\n    return helpers.load_orders()\n",
        ),
    ] {
        let tree = repro(tag, views, &[("app/helpers.py", helpers)]);
        let trace = tree.json(&["trace", "app/views.py:orders_view"]);
        assert_eq!(trace["result"]["reaches_table"], true, "{tag}: {trace}");
        let callee = &trace["result"]["steps"][0]["to"];
        assert_eq!(callee["name"], "load_orders", "{tag}: {trace}");
        assert_eq!(callee["file"], "app/helpers.py", "{tag}: {trace}");
    }
}

#[test]
fn a_shadowed_or_doubly_declared_helper_is_not_followed() {
    for (tag, views) in [
        // A parameter of the same name is what the call reaches.
        (
            "parameter",
            "from app.models import Order\n\ndef load_orders():\n    return Order.objects.all()\n\ndef orders_view(load_orders):\n    return load_orders()\n",
        ),
        // Two module-level definitions: which one runs is not knowable here.
        (
            "twice",
            "from app.models import Order\n\ndef load_orders():\n    return Order.objects.all()\n\ndef load_orders():\n    return []\n\ndef orders_view(request):\n    return load_orders()\n",
        ),
        // The decorator's return value is what the name is bound to.
        (
            "decorated",
            "from app.models import Order\nfrom functools import wraps\n\n@cache_it\ndef load_orders():\n    return Order.objects.all()\n\ndef orders_view(request):\n    return load_orders()\n",
        ),
    ] {
        let tree = repro(tag, views, &[]);
        let trace = tree.json(&["trace", "app/views.py:orders_view"]);
        assert_eq!(
            trace["errors"][0]["code"], "symbol-not-found",
            "{tag}: orders_view must have no edge: {trace}"
        );
    }
}
