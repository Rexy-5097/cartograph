//! Python call edges: a function to the helper that reaches a model (#163).
//!
//! Every refusal asserts that no `Call` edge is produced, not merely that a
//! collection is empty: a call drawn to the wrong function connects a view to
//! a table it never touches.

use std::fmt::Write as _;

use cartograph_core::EdgeKind;
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{
    Dependencies, ModuleIndex, OrmAnalysis, add_orm_edges, add_python_call_edges,
};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

const MODELS: &str = r#"
from django.db import models

class Order(models.Model):
    class Meta:
        db_table = "orders"
"#;

/// A helper module whose function queries the model.
const HELPERS: &str = r"
from app.models import Order

def load_orders():
    return Order.objects.all()
";

/// `Call` edges as `file:caller -> file:callee`, with `app/models.py` and
/// `app/helpers.py` (the latter only when `helpers` is set) added.
fn calls_with(files: &[(&str, &str)], helpers: bool) -> Vec<String> {
    let mut all: Vec<(&str, &str)> = vec![("app/models.py", MODELS)];
    if helpers {
        all.push(("app/helpers.py", HELPERS));
    }
    all.extend_from_slice(files);
    let parsed = analyze(&all);
    let modules = ModuleIndex::build(&parsed);
    let orm = OrmAnalysis::build(&parsed);
    let mut graph = ArchitectureGraph::new();
    add_orm_edges(&mut graph, &orm, None).expect("endpoints exist");
    let added = add_python_call_edges(
        &mut graph,
        &parsed,
        &modules,
        &orm,
        &Dependencies::default(),
        None,
    )
    .expect("endpoints exist");
    let describe = |id| {
        let node = graph.node(id).expect("node");
        format!(
            "{}:{}",
            node.location().map_or("?", |l| l.file()),
            node.name()
        )
    };
    let mut out: Vec<String> = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::Call)
        .map(|e| format!("{} -> {}", describe(e.source()), describe(e.target())))
        .collect();
    assert_eq!(added, out.len(), "the count returned is the edges added");
    out.sort();
    out
}

fn calls(files: &[(&str, &str)]) -> Vec<String> {
    calls_with(files, true)
}

const VIEW_EDGE: &str = "app/views.py:orders_view -> app/helpers.py:load_orders";

// ── What resolves ───────────────────────────────────────────────────

#[test]
fn a_helper_in_the_same_module_is_followed_when_its_result_is_assigned() {
    let edges = calls(&[(
        "app/views.py",
        r"
from app.models import Order

def load_orders():
    return Order.objects.all()

def orders_view(request):
    rows = load_orders()
    return rows
",
    )]);
    assert_eq!(
        edges,
        ["app/views.py:orders_view -> app/views.py:load_orders"]
    );
}

#[test]
fn an_imported_helper_is_followed_through_every_import_form() {
    for views in [
        "from app.helpers import load_orders\ndef orders_view(r):\n    return load_orders()\n",
        "from .helpers import load_orders\ndef orders_view(r):\n    return load_orders()\n",
        "from app.helpers import load_orders as load\ndef orders_view(r):\n    return load()\n",
        "import app.helpers as h\ndef orders_view(r):\n    return h.load_orders()\n",
        "from app import helpers\ndef orders_view(r):\n    return helpers.load_orders()\n",
        "from . import helpers as hp\ndef orders_view(r):\n    return hp.load_orders()\n",
        "import app.helpers\ndef orders_view(r):\n    return app.helpers.load_orders()\n",
        // An import in the calling function binds the name there.
        "def orders_view(r):\n    from app.helpers import load_orders\n    return load_orders()\n",
    ] {
        assert_eq!(calls(&[("app/views.py", views)]), [VIEW_EDGE], "{views}");
    }
}

#[test]
fn a_re_exported_helper_is_followed_to_its_declaration() {
    let edges = calls_with(
        &[
            (
                "app/services/orders.py",
                "from app.models import Order\n\ndef load_orders():\n    return Order.objects.all()\n",
            ),
            (
                "app/services/__init__.py",
                "from .orders import load_orders\n",
            ),
            (
                "app/views.py",
                "from app.services import load_orders\n\ndef orders_view(r):\n    return load_orders()\n",
            ),
        ],
        false,
    );
    assert_eq!(
        edges,
        ["app/views.py:orders_view -> app/services/orders.py:load_orders"]
    );
}

#[test]
fn a_chain_of_helpers_is_followed_hop_by_hop() {
    let edges = calls(&[
        (
            "app/services.py",
            "from app.helpers import load_orders\n\ndef open_orders():\n    return load_orders().filter(open=True)\n",
        ),
        (
            "app/views.py",
            "from app.services import open_orders\n\nclass OrderView:\n    def get(self, request):\n        return open_orders()\n\nasync def orders_view(r):\n    return await open_orders()\n",
        ),
    ]);
    assert_eq!(
        edges,
        [
            "app/services.py:open_orders -> app/helpers.py:load_orders",
            "app/views.py:OrderView.get -> app/services.py:open_orders",
            "app/views.py:orders_view -> app/services.py:open_orders",
        ]
    );
}

#[test]
fn an_async_helper_is_a_callee_like_any_other() {
    let edges = calls(&[(
        "app/views.py",
        "from app.models import Order\n\nasync def load_orders():\n    return Order.objects.all()\n\nasync def orders_view(r):\n    return await load_orders()\n",
    )]);
    assert_eq!(
        edges,
        ["app/views.py:orders_view -> app/views.py:load_orders"]
    );
}

#[test]
fn a_call_that_reaches_no_model_produces_no_edge() {
    let edges = calls(&[(
        "app/views.py",
        "def helper():\n    return 1\n\ndef orders_view(r):\n    return helper()\n",
    )]);
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn a_long_chain_stops_after_the_hop_limit() {
    let mut source =
        String::from("from app.models import Order\n\ndef f0():\n    return Order.objects.all()\n");
    for i in 1..8 {
        writeln!(source, "\ndef f{i}():\n    return f{}()", i - 1).expect("a String accepts");
    }
    // The functions are declared callee-first, so a single pass over the
    // calls in source order would chain all seven.
    let edges = calls(&[("app/chain.py", &source)]);
    assert_eq!(
        edges,
        [
            "app/chain.py:f1 -> app/chain.py:f0",
            "app/chain.py:f2 -> app/chain.py:f1",
            "app/chain.py:f3 -> app/chain.py:f2",
            "app/chain.py:f4 -> app/chain.py:f3",
        ],
        "four call hops from the access, and no more"
    );
}

// ── What refuses: the name may not mean the helper ──────────────────

#[test]
fn a_name_shadowed_where_the_call_is_made_is_not_followed() {
    for views in [
        // A parameter.
        "from app.helpers import load_orders\ndef orders_view(load_orders):\n    return load_orders()\n",
        // A local assignment, before or after the call.
        "from app.helpers import load_orders\ndef orders_view(r):\n    rows = load_orders()\n    load_orders = None\n    return rows\n",
        // A nested definition.
        "from app.helpers import load_orders\ndef orders_view(r):\n    def load_orders():\n        return []\n    return load_orders()\n",
        // A lambda parameter.
        "from app.helpers import load_orders\ndef orders_view(r):\n    return (lambda load_orders: load_orders())(r)\n",
        // A comprehension target.
        "from app.helpers import load_orders\ndef orders_view(r):\n    return [load_orders() for load_orders in r]\n",
        // A module-scope loop target.
        "from app.helpers import load_orders\nfor load_orders in []:\n    pass\ndef orders_view(r):\n    return load_orders()\n",
        // A module-scope rebinding of the alias.
        "import app.helpers as h\nh = None\ndef orders_view(r):\n    return h.load_orders()\n",
        // A `global` rebinding in another function.
        "from app.helpers import load_orders\ndef reset():\n    global load_orders\n    load_orders = None\ndef orders_view(r):\n    return load_orders()\n",
        // An import inside another function binds nothing here.
        "def setup():\n    from app.helpers import load_orders\ndef orders_view(r):\n    return load_orders()\n",
    ] {
        assert_eq!(
            calls(&[("app/views.py", views)]),
            [] as [&str; 0],
            "{views}"
        );
    }
}

#[test]
fn a_name_that_is_not_one_plain_module_function_is_not_followed() {
    for views in [
        // Declared twice at module level.
        "from app.models import Order\ndef load_orders():\n    return Order.objects.all()\ndef load_orders():\n    return []\ndef orders_view(r):\n    return load_orders()\n",
        // Defined again by a function that declares it `global`.
        "from app.models import Order\ndef load_orders():\n    return Order.objects.all()\ndef reset():\n    global load_orders\n    def load_orders():\n        return []\ndef orders_view(r):\n    return load_orders()\n",
        // Declared where the call is made: the nested one is called.
        "from app.models import Order\ndef load_orders():\n    return Order.objects.all()\ndef orders_view(r):\n    def load_orders():\n        return []\n    return load_orders()\n",
        // Rebound at module scope after the definition.
        "from app.models import Order\ndef load_orders():\n    return Order.objects.all()\nload_orders = wrap(load_orders)\ndef orders_view(r):\n    return load_orders()\n",
        // Declared and imported.
        "from app.models import Order\nfrom app.helpers import load_orders\ndef load_orders():\n    return Order.objects.all()\ndef orders_view(r):\n    return load_orders()\n",
        // Decorated: the name is bound to whatever the decorator returns.
        "from app.models import Order\n@cached\ndef load_orders():\n    return Order.objects.all()\ndef orders_view(r):\n    return load_orders()\n",
        // A star import may rebind any name.
        "from app.models import Order\nfrom app.other import *\ndef load_orders():\n    return Order.objects.all()\ndef orders_view(r):\n    return load_orders()\n",
    ] {
        assert_eq!(
            calls(&[("app/views.py", views)]),
            [] as [&str; 0],
            "{views}"
        );
    }
}

/// Issue #301: only the module's own `load_orders` is what the name means there.
#[test]
fn a_helper_is_followed_beside_a_method_or_a_nested_function_of_its_name() {
    let helper =
        "from app.models import Order\ndef load_orders():\n    return Order.objects.all()\n";
    for (beside, caller) in [
        (
            "class K:\n    def load_orders(self):\n        return []\n",
            "def orders_view(r):\n    return load_orders()\n",
        ),
        (
            "def other():\n    def load_orders():\n        return []\n    return load_orders\n",
            "def orders_view(r):\n    return load_orders()\n",
        ),
    ] {
        let views = format!("{helper}{beside}{caller}");
        assert_eq!(
            calls(&[("app/views.py", &views)]),
            ["app/views.py:orders_view -> app/views.py:load_orders"],
            "{views}"
        );
    }
    // In another file, where nothing calls the name.
    let caller = "from app.lib import load_orders\ndef orders_view(r):\n    return load_orders()\n";
    let nested = "class K:\n    def load_orders(self): ...\n";
    let global =
        "def reset():\n    global load_orders\n    def load_orders():\n        return []\n";
    for (beside, followed) in [(nested, true), (global, false)] {
        let library = format!("{helper}{beside}");
        let edges = calls(&[("app/lib.py", &library), ("app/views.py", caller)]);
        assert_eq!(edges.len(), usize::from(followed), "{beside}");
    }
    // The method of the name calls the function of the name.
    let views =
        format!("{helper}class K:\n    def load_orders(self):\n        return load_orders()\n");
    assert_eq!(
        calls(&[("app/views.py", &views)]),
        ["app/views.py:K.load_orders -> app/views.py:load_orders"]
    );
}

#[test]
fn a_star_import_in_the_declaring_module_refuses_the_helper() {
    let edges = calls_with(
        &[
            (
                "app/helpers.py",
                "from app.models import Order\nfrom app.compat import *\n\ndef load_orders():\n    return Order.objects.all()\n",
            ),
            (
                "app/views.py",
                "from app.helpers import load_orders\ndef orders_view(r):\n    return load_orders()\n",
            ),
        ],
        false,
    );
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn methods_classes_and_unresolvable_names_are_not_followed() {
    for views in [
        // A method on `self` or on an instance needs the receiver's type.
        "from app.models import Order\nclass V:\n    def load(self):\n        return Order.objects.all()\n    def get(self, r):\n        return self.load()\n",
        "from app.models import Order\ndef orders_view(r):\n    return r.load_orders()\n",
        // A class is constructed, not called; the ORM handles a model.
        "from app.models import Order\ndef orders_view(r):\n    return Order()\n",
        // A builtin, a third-party module, a dynamic lookup.
        "def orders_view(r):\n    return len(r)\n",
        "import requests\ndef orders_view(r):\n    return requests.get('/x')\n",
        "from app import helpers\ndef orders_view(r):\n    return getattr(helpers, 'load_orders')()\n",
        // A module attribute that is not a function.
        "from app import models\ndef orders_view(r):\n    return models.Order.objects.all()\n",
    ] {
        let edges = calls(&[("app/views.py", views)]);
        assert!(edges.is_empty(), "{views}: {edges:?}");
    }
}

#[test]
fn an_ambiguous_module_path_is_not_followed() {
    let edges = calls_with(
        &[
            ("a/helpers.py", HELPERS),
            ("b/helpers.py", HELPERS),
            (
                "app/views.py",
                "from helpers import load_orders\ndef orders_view(r):\n    return load_orders()\n",
            ),
        ],
        false,
    );
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn a_call_outside_any_function_has_no_caller() {
    let edges = calls(&[(
        "app/views.py",
        "from app.helpers import load_orders\nROWS = load_orders()\nclass V:\n    rows = load_orders()\n",
    )]);
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn a_call_deferred_into_a_lambda_or_generator_is_not_made_by_the_function() {
    for views in [
        "from app.helpers import load_orders\ndef orders_view(r):\n    return (lambda: load_orders())\n",
        "from app.helpers import load_orders\ndef orders_view(r):\n    return (load_orders() for _ in r)\n",
    ] {
        assert_eq!(
            calls(&[("app/views.py", views)]),
            [] as [&str; 0],
            "{views}"
        );
    }
}

#[test]
fn a_call_in_a_comprehension_or_a_generators_first_iterable_is_made_at_once() {
    for views in [
        "from app.helpers import load_orders\ndef orders_view(r):\n    return [load_orders() for _ in r]\n",
        "from app.helpers import load_orders\ndef orders_view(r):\n    return {load_orders() for _ in r}\n",
        "from app.helpers import load_orders\ndef orders_view(r):\n    return {k: load_orders() for k in r}\n",
        "from app.helpers import load_orders\ndef orders_view(r):\n    return (o for o in load_orders())\n",
    ] {
        assert_eq!(calls(&[("app/views.py", views)]), [VIEW_EDGE], "{views}");
    }
}

// ── Star re-exports (#190) ──────────────────────────────────────────

#[test]
fn a_helper_re_exported_by_a_star_import_in_its_package_is_followed() {
    // #190 C: `app/services/__init__.py: from .orders import *`.
    let edges = calls_with(
        &[
            ("app/services/__init__.py", "from .orders import *\n"),
            ("app/services/orders.py", HELPERS),
            (
                "app/views.py",
                "from app.services import load_orders\n\ndef orders_view(request):\n    return load_orders()\n",
            ),
        ],
        false,
    );
    assert_eq!(
        edges,
        ["app/views.py:orders_view -> app/services/orders.py:load_orders"]
    );
    // #335: the same by the package's name.
    let edges = calls_with(
        &[
            ("app/services/__init__.py", "from .orders import *\n"),
            ("app/services/orders.py", HELPERS),
            (
                "app/views.py",
                "from app import services\n\ndef orders_view(request):\n    return services.load_orders()\n",
            ),
        ],
        false,
    );
    assert_eq!(
        edges,
        ["app/views.py:orders_view -> app/services/orders.py:load_orders"]
    );
}

#[test]
fn a_helper_behind_an_undecidable_star_import_is_not_followed() {
    for init in [
        // Two star modules both declare it.
        "from .orders import *\nfrom .legacy import *\n",
        // A star import leaving the project may bind it.
        "from .orders import *\nfrom extlib.services import *\n",
    ] {
        let edges = calls_with(
            &[
                ("app/services/__init__.py", init),
                ("app/services/orders.py", HELPERS),
                (
                    "app/services/legacy.py",
                    "def load_orders():\n    return []\n",
                ),
                (
                    "app/views.py",
                    "from app.services import load_orders\n\ndef orders_view(request):\n    return load_orders()\n",
                ),
            ],
            false,
        );
        assert!(edges.is_empty(), "{init}: {edges:?}");
    }
}

// ── A helper imported in several functions (#204) ───────────────────

/// A module that declares a second, unrelated `load_orders` that also queries
/// the model, so a call wrongly resolved to it would show as an edge.
const OTHER: &str = r"
from app.models import Order

def load_orders():
    return Order.objects.none()

def thing():
    return Order.objects.none()
";

#[test]
fn a_helper_imported_locally_in_each_of_two_functions_is_followed_from_both() {
    // #204 case 1, and the same with other import forms that bind the same
    // target in each function.
    for views in [
        "def orders_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n\n\ndef other_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n",
        "def orders_view(request):\n    from .helpers import load_orders\n    return load_orders()\n\n\ndef other_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n",
        "def orders_view(request):\n    import app.helpers as h\n    return h.load_orders()\n\n\ndef other_view(request):\n    import app.helpers as h\n    return h.load_orders()\n",
        "def orders_view(request):\n    from app import helpers\n    return helpers.load_orders()\n\n\ndef other_view(request):\n    from app import helpers\n    return helpers.load_orders()\n",
    ] {
        assert_eq!(
            calls(&[("app/views.py", views)]),
            [
                "app/views.py:orders_view -> app/helpers.py:load_orders",
                "app/views.py:other_view -> app/helpers.py:load_orders",
            ],
            "{views}"
        );
    }
}

#[test]
fn a_module_import_is_still_seen_when_another_function_repeats_it_locally() {
    // #204 case 2.
    for views in [
        "from app.helpers import load_orders\n\n\ndef orders_view(request):\n    return load_orders()\n\n\ndef export_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n",
        "import app.helpers as h\n\n\ndef orders_view(request):\n    return h.load_orders()\n\n\ndef export_view(request):\n    import app.helpers as h\n    return h.load_orders()\n",
        "import app.helpers\n\n\ndef orders_view(request):\n    return app.helpers.load_orders()\n\n\ndef export_view(request):\n    import app.helpers\n    return app.helpers.load_orders()\n",
    ] {
        assert_eq!(
            calls(&[("app/views.py", views)]),
            [
                "app/views.py:export_view -> app/helpers.py:load_orders",
                "app/views.py:orders_view -> app/helpers.py:load_orders",
            ],
            "{views}"
        );
    }
}

#[test]
fn an_import_in_an_enclosing_function_is_seen_by_a_nested_one() {
    let edges = calls(&[(
        "app/views.py",
        "def orders_view(request):\n    from app.helpers import load_orders\n    def inner():\n        return load_orders()\n    return inner()\n\n\ndef other_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n",
    )]);
    assert_eq!(
        edges,
        [
            "app/views.py:orders_view.inner -> app/helpers.py:load_orders",
            "app/views.py:other_view -> app/helpers.py:load_orders",
        ]
    );
}

#[test]
fn local_imports_of_different_targets_still_refuse() {
    for views in [
        // A module import, and another function's import of another helper
        // under the same name.
        "from app.helpers import load_orders\n\n\ndef orders_view(request):\n    return load_orders()\n\n\ndef export_view(request):\n    from app.other import load_orders\n    return load_orders()\n",
        // The same, by an alias.
        "from app.helpers import load_orders\n\n\ndef orders_view(request):\n    return load_orders()\n\n\ndef export_view(request):\n    from app.other import thing as load_orders\n    return load_orders()\n",
        // Two functions, each importing a different helper.
        "def orders_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n\n\ndef export_view(request):\n    from app.other import load_orders\n    return load_orders()\n",
        // A module alias bound to another module in another function.
        "import app.helpers as h\n\n\ndef orders_view(request):\n    return h.load_orders()\n\n\ndef export_view(request):\n    import app.other as h\n    return h.load_orders()\n",
    ] {
        let edges = calls(&[("app/other.py", OTHER), ("app/views.py", views)]);
        let from_views: Vec<&String> = edges
            .iter()
            .filter(|e| e.starts_with("app/views.py:"))
            .collect();
        assert!(from_views.is_empty(), "{views}: {edges:?}");
    }
    // The same module bound by two different forms is not proven the same
    // binding, so only the function whose own import the call sees resolves.
    let edges = calls(&[(
        "app/views.py",
        "from app import helpers\n\n\ndef orders_view(request):\n    return helpers.load_orders()\n\n\ndef export_view(request):\n    import app.helpers as helpers\n    return helpers.load_orders()\n",
    )]);
    assert_eq!(
        edges,
        ["app/views.py:export_view -> app/helpers.py:load_orders"]
    );
}

#[test]
fn an_import_the_call_cannot_see_still_binds_nothing_there() {
    for views in [
        // Imported in two other functions, never where the call is.
        "def setup():\n    from app.helpers import load_orders\n\n\ndef teardown():\n    from app.helpers import load_orders\n\n\ndef orders_view(request):\n    return load_orders()\n",
        // A class body's import is an attribute of the class, not seen by
        // its methods.
        "class V:\n    from app.helpers import load_orders\n    def get(self, request):\n        return load_orders()\n\n\ndef setup():\n    from app.helpers import load_orders\n",
        // An import in a function nested in the caller.
        "def orders_view(request):\n    def setup():\n        from app.helpers import load_orders\n    return load_orders()\n\n\ndef other(request):\n    from app.helpers import load_orders\n",
    ] {
        let edges = calls(&[("app/views.py", views)]);
        let wrong: Vec<&String> = edges
            .iter()
            .filter(|e| {
                e.starts_with("app/views.py:orders_view") || e.starts_with("app/views.py:get")
            })
            .collect();
        assert!(wrong.is_empty(), "{views}: {edges:?}");
    }
}

#[test]
fn a_local_import_does_not_lift_another_refusal() {
    for views in [
        // A parameter shadows it in the calling function.
        "def orders_view(load_orders):\n    return load_orders()\n\n\ndef export_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n",
        // A module-scope rebinding.
        "from app.helpers import load_orders\nload_orders = None\n\n\ndef orders_view(request):\n    return load_orders()\n\n\ndef export_view(request):\n    from app.helpers import load_orders\n    return load_orders()\n",
    ] {
        let edges = calls(&[("app/views.py", views)]);
        assert!(
            !edges
                .iter()
                .any(|e| e.starts_with("app/views.py:orders_view")),
            "{views}: {edges:?}"
        );
    }
}

#[test]
fn a_package_import_reaches_only_the_submodule_the_call_can_see_imported() {
    // `import app.models` and `import app.helpers` both bind `app`, but only
    // the second makes `app.helpers` reachable, and only where it is seen.
    for views in [
        // Review of #204: the module imports another submodule.
        "import app.models\n\n\ndef v1(request):\n    return app.helpers.load_orders()\n\n\ndef v2(request):\n    import app.helpers\n    return app.helpers.load_orders()\n",
        // The calling function's own import is of another submodule.
        "def v1(request):\n    import app.models\n    return app.helpers.load_orders()\n\n\ndef v2(request):\n    import app.helpers\n    return app.helpers.load_orders()\n",
    ] {
        assert_eq!(
            calls(&[("app/views.py", views)]),
            ["app/views.py:v2 -> app/helpers.py:load_orders"],
            "{views}"
        );
    }
    // The module's import is of the submodule called, and another function
    // imports a different one of the same package.
    let edges = calls(&[(
        "app/views.py",
        "import app.helpers\n\n\ndef v1(request):\n    return app.helpers.load_orders()\n\n\ndef v2(request):\n    import app.models\n    return app.helpers.load_orders()\n",
    )]);
    assert_eq!(
        edges,
        [
            "app/views.py:v1 -> app/helpers.py:load_orders",
            "app/views.py:v2 -> app/helpers.py:load_orders",
        ]
    );
}

// ── #252: a package's own attribute is not its submodule ────────────

#[test]
fn a_name_the_package_binds_is_not_its_submodule() {
    let absolute =
        "from app import helpers\n\n\ndef v(request):\n    return helpers.load_orders()\n";
    let relative = "from . import helpers\n\n\ndef v(request):\n    return helpers.load_orders()\n";
    let base = ("app/base.py", "helpers = make()\n");
    for (init, followed) in [
        ("", true),
        ("VERSION = 1\n", true),
        // The submodule itself, however the package imports it.
        ("from . import helpers\n", true),
        ("from app import helpers\n", true),
        ("import app.helpers as helpers\n", true),
        ("from .models import *\n", true),
        // An object of that name.
        ("helpers = make()\n", false),
        ("def helpers():\n    pass\n", false),
        ("from .base import helpers\n", false),
        ("from .models import Order as helpers\n", false),
        ("import json as helpers\n", false),
        ("from .base import *\n", false),
        // Bound by something other than a plain assignment, and called by
        // nothing in the package.
        ("helpers, other = make()\n", false),
        ("[other, *helpers] = make()\n", false),
        ("for helpers in ():\n    pass\n", false),
        ("with open('x') as helpers:\n    pass\n", false),
        ("if (helpers := make()):\n    pass\n", false),
        (
            "try:\n    pass\nexcept OSError as helpers:\n    pass\n",
            false,
        ),
        ("match make():\n    case helpers:\n        pass\n", false),
        (
            "def setup():\n    global helpers\n    helpers = object()\n",
            false,
        ),
        ("from .unpacked import *\n", false),
        ("import helpers\n", false),
        // Nothing here binds the package's attribute when it runs.
        ("helpers: object\n", true),
        (
            "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from .base import helpers\n",
            true,
        ),
        (
            "import typing\nif typing.TYPE_CHECKING:\n    helpers = 1\n",
            true,
        ),
        (
            "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    pass\nelse:\n    helpers = 1\n",
            false,
        ),
        (
            "def setup():\n    from .base import helpers\n    helpers = 1\n",
            true,
        ),
        (
            "class Config:\n    helpers = 1\n    a, helpers = 1, 2\n",
            true,
        ),
        ("x = [helpers for helpers in ()]\n", true),
        // `__all__` decides what a star import takes.
        ("from .listed import *\n", true),
        ("from .listing import *\n", false),
        ("from .extended import *\n", false),
        ("from .private import *\n", true),
        // Outside the project: it is assumed not to bind the name.
        ("from toolkit import *\n", true),
        ("from .outside import *\n", true),
        ("from .outside_listed import *\n", true),
    ] {
        for views in [absolute, relative] {
            let edges = calls(&[
                ("app/__init__.py", init),
                ("app/views.py", views),
                base,
                ("app/unpacked.py", "helpers, other = make()\n"),
                (
                    "app/listed.py",
                    "__all__ = ['other']\nhelpers = other = 1\n",
                ),
                ("app/listing.py", "__all__ = ['helpers']\nhelpers = 1\n"),
                (
                    "app/extended.py",
                    "__all__ = ['other']\n__all__.extend(names)\nhelpers = other = 1\n",
                ),
                ("app/private.py", "helpers: object\n_helpers = 1\n"),
                ("app/outside.py", "from toolkit import *\n"),
                (
                    "app/outside_listed.py",
                    "from toolkit import *\n__all__ = ['other']\n",
                ),
            ]);
            let expected: &[&str] = if followed {
                &["app/views.py:v -> app/helpers.py:load_orders"]
            } else {
                &[]
            };
            assert_eq!(edges, expected, "{init} {views}");
        }
    }
}

#[test]
fn a_method_of_an_object_is_not_a_module_function_of_that_name() {
    // The Python form of #252, which was already refused.
    let helpers = "from app.models import Order\n\nclient = make()\n\ndef load_orders():\n    return Order.objects.all()\n\ndef here(request):\n    return client.load_orders()\n";
    for views in [
        "from app.store import client\n\ndef v(request):\n    return client.load_orders()\n",
        "from app import store\n\ndef v(request):\n    return store.client.load_orders()\n",
        "from app import store\n\ndef v(store):\n    return store.load_orders()\n",
    ] {
        let edges = calls_with(&[("app/store.py", helpers), ("app/views.py", views)], false);
        assert!(edges.is_empty(), "{views}: {edges:?}");
    }
}

/// Two services each have a package `app`, and one `app/helpers.py` exists.
/// When the other `app` binds `helpers` itself, the import may mean that
/// object (#252, #254).
#[test]
fn a_name_one_of_several_matching_packages_binds_is_not_the_submodule() {
    for (init, reached) in [("", true), ("helpers = make()\n", false)] {
        let edges = calls(&[
            ("svc_a/app/__init__.py", init),
            ("app/__init__.py", ""),
            (
                "svc_a/use.py",
                "from app import helpers\ndef v():\n    return helpers.load_orders()\n",
            ),
        ]);
        assert_eq!(!edges.is_empty(), reached, "{init:?}: {edges:?}");
    }
}

/// Where the importing file's place settles which `app` is imported, that
/// package's `__init__.py` alone says what `helpers` is, and the submodule is
/// one of its own.
#[test]
fn the_package_the_importing_file_reaches_is_the_one_asked() {
    let binds = "helpers = make()\n";
    let view = "from app import helpers\ndef v():\n    return helpers.load_orders()\n";
    let own = "svc_b/pkg/use.py:v -> svc_b/app/helpers.py:load_orders";
    for (init_a, init_b, helpers_in, expected) in [
        ("", "", &["svc_a", "svc_b"][..], &[own][..]),
        (binds, "", &["svc_a", "svc_b"], &[own]),
        ("", binds, &["svc_a", "svc_b"], &[]),
        // `svc_b/app` is loaded, and has no `helpers`.
        ("", "", &["svc_a"], &[]),
        // It adds directories to its path, so `helpers` may be in another.
        (
            "",
            "__path__ = extend_path(__path__, __name__)\n",
            &["svc_a"],
            &["svc_b/pkg/use.py:v -> svc_a/app/helpers.py:load_orders"],
        ),
    ] {
        // Each service has a model of its own name: `Order` twice is ambiguous.
        let own_files: Vec<(String, String)> = helpers_in
            .iter()
            .flat_map(|service| {
                let model = service.replace("svc_", "Order");
                [
                    (format!("{service}/app/helpers.py"), HELPERS),
                    (format!("{service}/app/models.py"), MODELS),
                ]
                .map(|(path, source)| (path, source.replace("Order", &model)))
            })
            .collect();
        let mut files = vec![
            ("svc_a/app/__init__.py", init_a),
            ("svc_b/app/__init__.py", init_b),
            ("svc_b/pkg/__init__.py", ""),
            ("svc_b/pkg/use.py", view),
        ];
        files.extend(own_files.iter().map(|(p, s)| (p.as_str(), s.as_str())));
        let edges = calls_with(&files, false);
        assert_eq!(edges, expected, "{init_a:?} {init_b:?} {helpers_in:?}");
    }
    // The only `app` with an `__init__.py` is not on the importing file's
    // path, so it does not stand for the one that is.
    let edges = calls_with(
        &[
            ("tests/app/__init__.py", ""),
            ("src/app/helpers.py", HELPERS),
            ("src/use.py", view),
        ],
        false,
    );
    assert_eq!(edges, ["src/use.py:v -> src/app/helpers.py:load_orders"]);
}

/// What a star import takes from a module with an `__all__` is read once, for
/// the names it binds and for the submodules it leaves alone.
#[test]
fn an_all_that_is_not_all_literal_may_bind_the_name() {
    for (all, reached) in [
        ("['other']", true),
        ("('other',  # why\n)", true),
        ("['other', *more]", false),
        ("['other', NAME]", false),
        ("['other', f'{x}']", false),
        ("['other'] + more", false),
    ] {
        let star = format!("__all__ = {all}\nhelpers = other = 1\n");
        let edges = calls(&[
            ("app/__init__.py", "from .star import *\n"),
            ("app/star.py", star.as_str()),
            (
                "app/views.py",
                "from app import helpers\ndef v():\n    return helpers.load_orders()\n",
            ),
        ]);
        assert_eq!(!edges.is_empty(), reached, "{all}: {edges:?}");
    }
}
