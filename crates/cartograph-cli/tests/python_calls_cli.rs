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

/// A Django model `name` stored in `table`.
fn django_model(name: &str, table: &str) -> String {
    format!(
        "from django.db import models\n\nclass {name}(models.Model):\n    class Meta:\n        db_table = \"{table}\"\n"
    )
}

#[test]
fn a_relative_import_is_not_bound_to_a_copy_of_the_package_elsewhere() {
    // Issue #253: `examples/shop` holds a second `shop`.
    for urls in [
        "from django.urls import path\nfrom . import views\nurlpatterns = [path(\"invoices/\", views.invoice_list)]\n",
        "from django.urls import path\nfrom . import views as v\nurlpatterns = [path(\"invoices/\", v.invoice_list)]\n",
        "from django.urls import path\nfrom .views import invoice_list\nurlpatterns = [path(\"invoices/\", invoice_list)]\n",
    ] {
        let tree = Tree::new("relative-copy");
        tree.write("shop/__init__.py", "");
        tree.write("shop/models.py", &django_model("Invoice", "invoices"));
        tree.write("shop/urls.py", urls);
        tree.write(
            "shop/views/__init__.py",
            "from .billing import invoice_list\n",
        );
        tree.write(
            "shop/views/billing.py",
            "from ..models import Invoice\n\ndef invoice_list(request):\n    return Invoice.objects.all()\n",
        );
        tree.write("examples/shop/__init__.py", "");
        tree.write("examples/shop/models.py", &django_model("Order", "orders"));
        tree.write(
            "examples/shop/views.py",
            "from .models import Order\n\ndef invoice_list(request):\n    return Order.objects.all()\n",
        );
        tree.write(
            "web/api.ts",
            "export async function loadInvoices() {\n  return fetch(\"/invoices/\");\n}\n",
        );
        let trace = tree.json(&["trace", "loadInvoices"]);
        // One step per hop, each holding the next: a single path.
        let mut reached = Vec::new();
        let mut steps = &trace["result"]["steps"];
        while let Some([step]) = steps.as_array().map(Vec::as_slice) {
            reached.push(step["to"]["name"].as_str().expect("a name"));
            steps = &step["next"];
        }
        assert_eq!(
            reached,
            ["invoice_list", "Invoice", "invoices"],
            "{urls}: {trace}"
        );
        assert_eq!(
            trace["result"]["steps"][0]["to"]["file"], "shop/views/billing.py",
            "{trace}"
        );
    }
}

#[test]
fn an_absolute_import_reaches_the_importers_own_service_only() {
    // Issue #254: `app.services` is a module in one service, a package in the
    // other. Every spelling of the import is followed to the importer's own.
    for view in [
        "from app.services import load_orders\n\ndef invoice_list(request):\n    return load_orders()\n",
        "import app.services\n\ndef invoice_list(request):\n    return app.services.load_orders()\n",
        "import app.services as s\n\ndef invoice_list(request):\n    return s.load_orders()\n",
        "from app import services\n\ndef invoice_list(request):\n    return services.load_orders()\n",
    ] {
        let tree = Tree::new("module-and-package");
        for service in ["svc_a", "svc_b"] {
            tree.write(&format!("{service}/app/__init__.py"), "");
        }
        tree.write("svc_a/app/models.py", &django_model("Order", "orders"));
        tree.write(
            "svc_a/app/services.py",
            "from .models import Order\n\ndef load_orders():\n    return Order.objects.all()\n",
        );
        tree.write("svc_b/app/views.py", view);
        // Before the package exists `svc_b`'s `app` has no `services`, and
        // `svc_a`'s is not what the import means.
        let alone = tree.json(&["trace", "invoice_list"]);
        assert_eq!(
            alone["errors"][0]["code"], "symbol-not-found",
            "{view}: {alone}"
        );

        tree.write("svc_b/app/models.py", &django_model("Invoice", "invoices"));
        tree.write(
            "svc_b/app/services/__init__.py",
            "from .billing import load_orders\n",
        );
        tree.write(
            "svc_b/app/services/billing.py",
            "from ..models import Invoice\n\ndef load_orders():\n    return Invoice.objects.all()\n",
        );
        let trace = tree.json(&["trace", "invoice_list"])["result"].to_string();
        assert!(trace.contains("\"reaches_table\":true"), "{view}: {trace}");
        assert!(trace.contains("svc_b/app/services/billing.py"), "{trace}");
        assert!(!trace.contains("svc_a"), "{view}: {trace}");
        // Without an `__init__.py` anywhere the service is still its own tree.
        for service in ["svc_a", "svc_b"] {
            std::fs::remove_file(tree.root.join(service).join("app/__init__.py")).expect("delete");
        }
        let trace = tree.json(&["trace", "invoice_list"])["result"].to_string();
        assert!(trace.contains("\"reaches_table\":true"), "{view}: {trace}");
        assert!(!trace.contains("svc_a"), "{view}: {trace}");
        // The relative imports inside each service still reach its own table.
        let blast = tree.json(&["blast", "table:invoices"]).to_string();
        assert!(blast.contains("svc_b/app/services/billing.py"), "{blast}");
    }
}
