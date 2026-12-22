//! A package that star-imports a library, through the real binary (#252).
//!
//! `from app import client` means the attribute `client` of `app` when the
//! package has one, and `from decimal import *` in `app/__init__.py` could
//! give it one that nothing in the project shows. The submodule is taken, as
//! it was before #252, and the edge says what that assumes.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

const MODEL: &str = "from django.db import models\nclass Order(models.Model):\n    name = models.CharField(max_length=3)\n    class Meta:\n        db_table = 'orders'\n";

/// Every edge of the graph of `files`, as `source -kind-> target`, with its
/// evidence.
fn edges(tag: &str, files: &[(&str, &str)]) -> Vec<(String, String)> {
    let root: PathBuf = std::env::temp_dir().join(format!(
        "cartograph-star-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for (path, contents) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .arg(&root)
        .arg("--json")
        .output()
        .expect("the binary runs");
    let _ = std::fs::remove_dir_all(&root);
    let json: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let nodes = json["nodes"].as_array().expect("nodes");
    let name = |id: &Value| {
        let node = nodes.iter().find(|n| &n["id"] == id).expect("node");
        node["name"].as_str().expect("name").to_owned()
    };
    let mut out: Vec<(String, String)> = json["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .map(|e| {
            (
                format!(
                    "{} -{}-> {}",
                    name(&e["source"]),
                    e["kind"].as_str().expect("kind"),
                    name(&e["target"])
                ),
                e["evidence"].as_str().expect("evidence").to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

fn evidence<'e>(edges: &'e [(String, String)], edge: &str) -> &'e str {
    edges.iter().find(|(e, _)| e == edge).map_or_else(
        || panic!("no {edge} in {edges:#?}"),
        |(_, evidence)| evidence,
    )
}

/// The packages of the tests below, and what their edges must assume of the
/// name each asks for.
fn outside_stars(package: &str) -> [(String, String, String); 2] {
    let init = format!("{package}/__init__.py");
    let star = format!("{package}/constants.py");
    [
        (
            "from decimal import *\n".to_owned(),
            "from toolkit import *\n".to_owned(),
            format!("assumes `from decimal import *` in {init} (outside the project) does"),
        ),
        (
            "from .constants import *\n".to_owned(),
            "from decimal import *\nfrom enum import *\nLIMIT = 1\n".to_owned(),
            format!(
                "assumes `from decimal import *` in {star} and `from enum import *` in {star} \
                 (outside the project) do"
            ),
        ),
    ]
}

#[test]
fn a_view_and_a_helper_reached_past_an_outside_star_say_so() {
    for (i, (init, constants, assumes)) in outside_stars("shop").into_iter().enumerate() {
        let edges = edges(
            &format!("view{i}"),
            &[
                ("shop/__init__.py", &init),
                ("shop/constants.py", &constants),
                ("shop/models.py", MODEL),
                (
                    "shop/services.py",
                    "from shop.models import Order\ndef fetch():\n    return Order.objects.all()\n",
                ),
                (
                    "shop/views.py",
                    "from shop import services\ndef list_orders(request):\n    return services.fetch()\n",
                ),
                (
                    "urls.py",
                    "from django.urls import path\nfrom shop import views\nurlpatterns = [path('api/orders/', views.list_orders)]\n",
                ),
                (
                    "web/a.ts",
                    "export function load() { return fetch('/api/orders/'); }\n",
                ),
            ],
        );
        let found = evidence(&edges, "load -http-call-> list_orders");
        assert!(
            found.contains(&format!("{assumes} not define `views`")),
            "{found}"
        );
        let found = evidence(&edges, "list_orders -call-> fetch");
        assert!(
            found.contains(&format!("{assumes} not define `services`")),
            "{found}"
        );
        // Nothing is assumed for the model, imported from its own module.
        let found = evidence(&edges, "fetch -orm-access-> Order");
        assert!(!found.contains("assumes"), "{found}");
    }
}

#[test]
fn a_model_whose_base_is_reached_past_an_outside_star_says_so() {
    let base = "from django.db import models\nclass Stamped(models.Model):\n    class Meta:\n        abstract = True\n";
    for (i, (init, constants, assumes)) in outside_stars("core").into_iter().enumerate() {
        let edges = edges(
            &format!("base{i}"),
            &[
                ("core/__init__.py", &init),
                ("core/constants.py", &constants),
                ("core/base.py", base),
                ("shop/__init__.py", ""),
                (
                    "shop/models.py",
                    "from core import base\nclass Order(base.Stamped):\n    class Meta:\n        db_table = 'orders'\nclass Rush(Order):\n    class Meta:\n        db_table = 'rush'\n",
                ),
                (
                    "shop/views.py",
                    "from shop.models import Order, Rush\ndef list_orders(request):\n    return Order.objects.all()\ndef list_rush(request):\n    return Rush.objects.all()\n",
                ),
            ],
        );
        for edge in [
            "list_orders -orm-access-> Order",
            "list_rush -orm-access-> Rush",
            "Order -queries-> orders",
            "Rush -queries-> rush",
        ] {
            let found = evidence(&edges, edge);
            assert!(
                found.contains(&format!("{assumes} not define `base`")),
                "{edge}: {found}"
            );
        }
    }
}

#[test]
fn a_class_level_queryset_reached_past_an_outside_star_says_so() {
    for (i, (init, constants, assumes)) in outside_stars("shop").into_iter().enumerate() {
        let edges = edges(
            &format!("queryset{i}"),
            &[
                ("shop/__init__.py", &init),
                ("shop/constants.py", &constants),
                ("shop/models.py", MODEL),
                (
                    "shop/mixins.py",
                    "from shop.models import Order\nclass Orders:\n    queryset = Order.objects.all()\n",
                ),
                (
                    "shop/views.py",
                    "from shop import mixins, models\nclass Direct:\n    queryset = models.Order.objects.all()\nclass Inherited(mixins.Orders):\n    pass\n",
                ),
            ],
        );
        for (edge, name) in [
            ("Direct -orm-access-> Order", "models"),
            ("Inherited -orm-access-> Order", "mixins"),
        ] {
            let found = evidence(&edges, edge);
            assert!(
                found.contains(&format!("{assumes} not define `{name}`")),
                "{edge}: {found}"
            );
        }
    }
}

/// What the project shows still decides, and nothing is assumed where nothing
/// outside could bind the name.
#[test]
fn a_binding_the_project_shows_still_refuses() {
    for (i, (init, constants, kept)) in [
        ("from decimal import *\nservices = make()\n", "", false),
        ("services = make()\nfrom decimal import *\n", "", false),
        (
            "from .constants import *\nfrom decimal import *\n",
            "services = 1\n",
            false,
        ),
        (
            "from .constants import *\n",
            "from decimal import *\nservices, x = make()\n",
            false,
        ),
        (
            "from .constants import *\n",
            "from decimal import *\n__all__ = ['services']\n",
            false,
        ),
        (
            "from decimal import *\nfrom .constants import x as services\n",
            "x = 1\n",
            false,
        ),
        // The library cannot bind it for this module.
        (
            "from .constants import *\n",
            "from decimal import *\n__all__ = ['LIMIT']\nLIMIT = 1\n",
            true,
        ),
        ("def setup():\n    from decimal import Decimal\n", "", true),
    ]
    .into_iter()
    .enumerate()
    {
        let edges = edges(
            &format!("shown{i}"),
            &[
                ("shop/__init__.py", init),
                ("shop/constants.py", constants),
                ("shop/models.py", MODEL),
                (
                    "shop/services.py",
                    "from shop.models import Order\ndef fetch():\n    return Order.objects.all()\n",
                ),
                (
                    "shop/views.py",
                    "from shop import services\ndef list_orders(request):\n    return services.fetch()\n",
                ),
            ],
        );
        let call = edges.iter().find(|(e, _)| e == "list_orders -call-> fetch");
        assert_eq!(call.is_some(), kept, "{init} {constants}");
        if let Some((_, evidence)) = call {
            assert!(!evidence.contains("assumes"), "{init}: {evidence}");
        }
    }
}
