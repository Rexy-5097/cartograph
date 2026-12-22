//! Import resolution: a name, the module it came from, and the declaration.
//!
//! Every supported form has a positive fixture, a negative fixture and an
//! ambiguity fixture, and the forms that exist because a real repository
//! needed them say which repository.

use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{ModuleIndex, PythonModule, Resolution};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

fn resolve(files: &[(&str, &str)], from: &str, name: &str) -> Resolution {
    let analyses = analyze(files);
    let index = ModuleIndex::build(&analyses);
    let file = index.file(from).expect("the using file was analysed");
    index.resolve_python(file, name)
}

const MODELS: &str = r"
from django.db import models

class Order(models.Model):
    class Meta:
        db_table = 'orders'
";

// ── Positive ────────────────────────────────────────────────────────

#[test]
fn an_absolute_import_resolves_to_its_declaration() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            (
                "app/views.py",
                "from app.models import Order\n\ndef create():\n    return Order()\n",
            ),
        ],
        "app/views.py",
        "Order",
    );
    let Resolution::Declared { file, line, .. } = &r else {
        panic!("expected a declaration, got {r:?}");
    };
    assert_eq!(file, "app/models.py");
    assert_eq!(*line, 4, "the class declaration's own line");
}

#[test]
fn a_relative_import_resolves_within_the_package() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            (
                "app/views.py",
                "from .models import Order\n\ndef create():\n    return Order()\n",
            ),
        ],
        "app/views.py",
        "Order",
    );
    assert_eq!(r.declared_in(), Some("app/models.py"), "{r:?}");
}

#[test]
fn a_parent_relative_import_climbs_one_package() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            (
                "app/api/views.py",
                "from ..models import Order\n\ndef create():\n    return Order()\n",
            ),
        ],
        "app/api/views.py",
        "Order",
    );
    assert_eq!(r.declared_in(), Some("app/models.py"), "{r:?}");
}

#[test]
fn a_package_resolves_through_its_init() {
    let r = resolve(
        &[
            ("app/models/__init__.py", MODELS),
            ("app/views.py", "from app.models import Order\n"),
        ],
        "app/views.py",
        "Order",
    );
    assert_eq!(r.declared_in(), Some("app/models/__init__.py"), "{r:?}");
}

#[test]
fn an_alias_resolves_to_the_exported_name() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            (
                "app/views.py",
                "from app.models import Order as OrderModel\n",
            ),
        ],
        "app/views.py",
        "OrderModel",
    );
    assert_eq!(r.declared_in(), Some("app/models.py"), "{r:?}");
}

/// Onyx, `backend/onyx/db/search_settings.py`.
///
/// The module a use site imports from is often not the module that declares
/// the symbol; a package re-exports it. Refusing that would trade M07's false
/// positives for false negatives.
#[test]
fn a_re_export_is_followed_to_the_real_declaration() {
    let r = resolve(
        &[
            ("backend/onyx/db/models.py", MODELS),
            (
                "backend/onyx/db/search_settings.py",
                "from onyx.db.models import Order\n",
            ),
            (
                "backend/onyx/service.py",
                "from onyx.db.search_settings import Order\n",
            ),
        ],
        "backend/onyx/service.py",
        "Order",
    );
    assert_eq!(r.declared_in(), Some("backend/onyx/db/models.py"), "{r:?}");
    assert!(
        r.explain().contains("onyx.db.search_settings"),
        "{}",
        r.explain()
    );
}

#[test]
fn a_project_rooted_under_a_source_directory_still_resolves() {
    // Airflow declares `airflow.models` in airflow-core/src/airflow/models.py.
    let r = resolve(
        &[
            ("airflow-core/src/airflow/models.py", MODELS),
            (
                "airflow-core/src/airflow/api/routes.py",
                "from airflow.models import Order\n",
            ),
        ],
        "airflow-core/src/airflow/api/routes.py",
        "Order",
    );
    assert_eq!(
        r.declared_in(),
        Some("airflow-core/src/airflow/models.py"),
        "{r:?}"
    );
}

// ── Negative ────────────────────────────────────────────────────────

/// Airflow, `airflow-core/docs/img/diagram_*_architecture.py`.
///
/// The defect this whole module exists for: a third-party symbol sharing a
/// model's name. 218 of these were attributed to the Flask-AppBuilder model.
#[test]
fn a_third_party_module_is_unresolved_not_guessed() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            (
                "docs/diagram.py",
                "from diagrams.onprem.client import Order\n",
            ),
        ],
        "docs/diagram.py",
        "Order",
    );
    let Resolution::Unresolved { module, .. } = &r else {
        panic!("expected Unresolved, got {r:?}");
    };
    assert_eq!(module, "diagrams.onprem.client");
    assert!(!r.is_definite());
}

#[test]
fn a_module_that_does_not_export_the_name_is_unresolved() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            ("app/other.py", "SOMETHING = 1\n"),
            ("app/views.py", "from app.other import Order\n"),
        ],
        "app/views.py",
        "Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
}

#[test]
fn a_name_nothing_binds_is_reported_as_unbound() {
    // A star import, a conditional import or a builtin lands here. It is not
    // a refusal on its own — the caller decides.
    let r = resolve(
        &[(
            "app/views.py",
            "from app.models import *\n\ndef f():\n    return Order()\n",
        )],
        "app/views.py",
        "Order",
    );
    assert_eq!(r, Resolution::NotBound, "{r:?}");
}

#[test]
fn a_similar_module_path_does_not_satisfy_an_import() {
    // `ics.models` must not be answered by `analytics/models.py`. Matching is
    // anchored at a path separator.
    let r = resolve(
        &[
            ("analytics/models.py", MODELS),
            ("app/views.py", "from ics.models import Order\n"),
        ],
        "app/views.py",
        "Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
}

// ── Ambiguity ───────────────────────────────────────────────────────

#[test]
fn a_dotted_path_matching_two_files_is_refused() {
    // A monorepo where two source roots both contain `app/models.py`. Which
    // one `from app.models import Order` meant is unanswerable.
    let r = resolve(
        &[
            ("services/a/app/models.py", MODELS),
            ("services/b/app/models.py", MODELS),
            ("jobs/views.py", "from app.models import Order\n"),
        ],
        "jobs/views.py",
        "Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
    assert!(
        !r.is_definite(),
        "an unanswerable import must never be definite"
    );
}

#[test]
fn a_local_declaration_wins_over_any_import() {
    let r = resolve(
        &[
            ("app/models.py", MODELS),
            (
                "app/views.py",
                "from app.models import Order\n\nclass Order:\n    pass\n",
            ),
        ],
        "app/views.py",
        "Order",
    );
    assert!(matches!(r, Resolution::Local { .. }), "{r:?}");
}

#[test]
fn a_re_export_cycle_terminates() {
    let r = resolve(
        &[
            ("app/a.py", "from app.b import Order\n"),
            ("app/b.py", "from app.a import Order\n"),
            ("app/views.py", "from app.a import Order\n"),
        ],
        "app/views.py",
        "Order",
    );
    assert!(
        !r.is_definite(),
        "a cycle must not produce a declaration: {r:?}"
    );
}

// ── Evidence ────────────────────────────────────────────────────────

#[test]
fn every_resolution_explains_itself_without_quoting_source() {
    let files = [
        ("app/models.py", MODELS),
        ("app/views.py", "from app.models import Order\n"),
        (
            "docs/diagram.py",
            "from diagrams.onprem.client import Order\n",
        ),
    ];
    for (from, name) in [("app/views.py", "Order"), ("docs/diagram.py", "Order")] {
        let r = resolve(&files, from, name);
        let text = r.explain();
        assert!(!text.trim().is_empty(), "empty explanation for {from}");
        assert!(
            !text.contains("class Order") && !text.contains("db_table"),
            "evidence must not quote source (RULE 015): {text}"
        );
    }
}

// ── T-009: one name imported as two different things in one file ────

const TWO_FILTERS: [(&str, &str); 3] = [
    (
        "shop/models.py",
        "from django.db import models\n\n\nclass Filter(models.Model):\n    class Meta:\n        db_table = 'filters'\n",
    ),
    ("shop/params.py", "class Filter:\n    pass\n"),
    (
        "shop/tests.py",
        "def uses_the_model():\n    from shop.models import Filter\n    return Filter.objects.create()\n\n\ndef uses_the_other_class():\n    from shop.params import Filter\n    return Filter(value=1)\n",
    ),
];

#[test]
fn a_name_imported_as_two_different_things_is_ambiguous() {
    // Imports are recorded per file, not per function, so which `Filter` a
    // given use sees is not known. The first import must not win.
    let resolution = resolve(&TWO_FILTERS, "shop/tests.py", "Filter");
    assert!(
        matches!(&resolution, Resolution::Ambiguous { candidates } if candidates.len() == 2),
        "got {resolution:?}"
    );
}

#[test]
fn the_same_import_repeated_in_several_functions_is_one_binding() {
    let files = [
        TWO_FILTERS[0],
        (
            "shop/tests.py",
            "def a():\n    from shop.models import Filter\n    return Filter.objects.all()\n\n\ndef b():\n    from shop.models import Filter\n    return Filter.objects.count()\n",
        ),
    ];
    let resolution = resolve(&files, "shop/tests.py", "Filter");
    assert_eq!(
        resolution.declared_in(),
        Some("shop/models.py"),
        "got {resolution:?}"
    );
}

#[test]
fn two_aliases_of_one_declaration_do_not_conflict_with_each_other() {
    // `Filter` and `F` are different local names; each is bound once.
    let files = [
        TWO_FILTERS[0],
        (
            "shop/tests.py",
            "from shop.models import Filter\nfrom shop.models import Filter as F\n",
        ),
    ];
    for name in ["Filter", "F"] {
        let resolution = resolve(&files, "shop/tests.py", name);
        assert_eq!(
            resolution.declared_in(),
            Some("shop/models.py"),
            "{name}: {resolution:?}"
        );
    }
}

#[test]
fn one_module_imported_relatively_and_absolutely_is_one_binding() {
    // Found on Label Studio: `from .models import ConvertedFormat` at the top
    // of data_export/api.py and `from data_export.models import
    // ConvertedFormat` inside a function are the same class.
    let files = [
        TWO_FILTERS[0],
        (
            "shop/api.py",
            "from .models import Filter


def later():
    from shop.models import Filter
    return Filter.objects.all()
",
        ),
    ];
    let resolution = resolve(&files, "shop/api.py", "Filter");
    assert_eq!(
        resolution.declared_in(),
        Some("shop/models.py"),
        "got {resolution:?}"
    );
}

#[test]
fn a_module_imported_under_a_models_name_conflicts_with_it() {
    // Third review, U-11: `import shop.legacy as Order` rebinds `Order`.
    let files = [
        TWO_FILTERS[0],
        ("shop/legacy.py", "X = 1\n"),
        (
            "shop/views.py",
            "from shop.models import Filter\nimport shop.legacy as Filter\n\n\ndef v(request):\n    return Filter.objects.all()\n",
        ),
    ];
    let resolution = resolve(&files, "shop/views.py", "Filter");
    assert!(
        matches!(resolution, Resolution::Ambiguous { .. }),
        "got {resolution:?}"
    );
}

// ── Star re-exports (#190, #203) ────────────────────────────────────

/// `from shop.models import <name>` in `shop/views.py`, with `shop/models/`
/// a package whose `__init__.py` is `init`.
fn through_package(init: &str, extra: &[(&str, &str)], name: &str) -> Resolution {
    let views = format!("from shop.models import {name}\n");
    let mut files: Vec<(&str, &str)> = vec![
        ("shop/models/__init__.py", init),
        ("shop/views.py", views.as_str()),
    ];
    files.extend_from_slice(extra);
    resolve(&files, "shop/views.py", name)
}

const ORDER_MODULE: (&str, &str) = (
    "shop/models/order.py",
    "from django.db import models\n\nclass Order(models.Model):\n    pass\n",
);

#[test]
fn a_star_re_export_in_a_package_init_is_followed() {
    // #190: the common Django layout `models/__init__.py: from .order import *`.
    let r = through_package("from .order import *\n", &[ORDER_MODULE], "Order");
    let Resolution::Declared {
        file,
        name,
        line,
        route,
    } = &r
    else {
        panic!("expected a declaration, got {r:?}");
    };
    assert_eq!(file, "shop/models/order.py");
    assert_eq!(name, "Order");
    assert_eq!(*line, 3);
    assert!(
        route.contains("`from shop.models import Order`")
            && route.contains("`from .order import *`"),
        "the route names every hop: {route}"
    );
}

#[test]
fn a_star_chain_through_two_packages_is_followed() {
    let r = through_package(
        "from .sales import *\n",
        &[
            ("shop/models/sales/__init__.py", "from .order import *\n"),
            ("shop/models/sales/order.py", "class Order:\n    pass\n"),
        ],
        "Order",
    );
    assert_eq!(r.declared_in(), Some("shop/models/sales/order.py"), "{r:?}");
}

#[test]
fn a_star_re_export_respects_a_literal_dunder_all() {
    let listed = through_package(
        "from .order import *\n",
        &[(
            "shop/models/order.py",
            "__all__ = [\"Order\"]\n\nclass Order:\n    pass\n",
        )],
        "Order",
    );
    assert_eq!(
        listed.declared_in(),
        Some("shop/models/order.py"),
        "{listed:?}"
    );
    // A module whose `__all__` does not list a name it declares: `__all__` is
    // not read in full, so the name is refused rather than claimed.
    let omitted = through_package(
        "from .order import *\n",
        &[(
            "shop/models/order.py",
            "__all__ = [\"Other\"]\n\nclass Other:\n    pass\n\nclass Order:\n    pass\n",
        )],
        "Order",
    );
    assert!(
        matches!(omitted, Resolution::Unresolved { .. }),
        "{omitted:?}"
    );
}

#[test]
fn a_star_re_export_with_a_computed_dunder_all_is_refused() {
    for order in [
        "from shop.models.base import __all__ as BASE\n__all__ = BASE + [\"Order\"]\n\nclass Order:\n    pass\n",
        "__all__ = names()\n\nclass Order:\n    pass\n",
        "import os\nif os.environ.get(\"X\"):\n    __all__ = [\"Order\"]\n\nclass Order:\n    pass\n",
    ] {
        let r = through_package(
            "from .order import *\n",
            &[("shop/models/order.py", order)],
            "Order",
        );
        assert!(matches!(r, Resolution::Unresolved { .. }), "{order}: {r:?}");
    }
}

#[test]
fn a_private_name_is_not_bound_by_a_star_import() {
    let r = through_package(
        "from .order import *\n",
        &[("shop/models/order.py", "class _Order:\n    pass\n")],
        "_Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
}

#[test]
fn a_name_two_star_modules_declare_is_ambiguous() {
    let r = through_package(
        "from .order import *\nfrom .legacy import *\n",
        &[
            ORDER_MODULE,
            ("shop/models/legacy.py", "class Order:\n    pass\n"),
        ],
        "Order",
    );
    assert!(matches!(r, Resolution::Ambiguous { .. }), "{r:?}");
}

#[test]
fn a_star_import_that_leaves_the_project_is_refused() {
    // `extlib` may bind `Order` too, and which one wins is not known.
    let r = through_package(
        "from .order import *\nfrom extlib.models import *\n",
        &[ORDER_MODULE],
        "Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
}

#[test]
fn a_star_module_that_may_rebind_its_own_declaration_is_refused() {
    // `class Order` then `from .legacy import *`: the star import runs last.
    let r = through_package(
        "from .order import *\n",
        &[
            (
                "shop/models/order.py",
                "class Order:\n    pass\n\nfrom .legacy import *\n",
            ),
            ("shop/models/legacy.py", "class Order:\n    pass\n"),
        ],
        "Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
}

#[test]
fn a_star_module_that_imports_the_name_is_followed_to_its_declaration() {
    let r = through_package(
        "from .order import *\n",
        &[
            ("shop/models/order.py", "from shop.core import Order\n"),
            ("shop/core.py", "class Order:\n    pass\n"),
        ],
        "Order",
    );
    assert_eq!(r.declared_in(), Some("shop/core.py"), "{r:?}");
}

#[test]
fn a_name_no_star_module_binds_is_still_not_re_exported() {
    let r = through_package("from .order import *\n", &[ORDER_MODULE], "Invoice");
    let Resolution::Unresolved { reason, .. } = &r else {
        panic!("expected a refusal, got {r:?}");
    };
    assert!(reason.contains("does not declare or re-export"), "{reason}");
}

#[test]
fn a_star_import_in_the_using_file_still_leaves_the_name_unbound() {
    // The ORM resolver treats this as permissive, and the call resolver
    // refuses the whole file; following it here would change both.
    let r = resolve(
        &[
            ORDER_MODULE,
            ("shop/views.py", "from shop.models.order import *\n"),
        ],
        "shop/views.py",
        "Order",
    );
    assert_eq!(r, Resolution::NotBound);
}

#[test]
fn a_star_import_in_the_using_file_is_followed_on_request() {
    let analyses = analyze(&[
        ORDER_MODULE,
        ("shop/views.py", "from shop.models.order import *\n"),
    ]);
    let index = ModuleIndex::build(&analyses);
    let views = index.file("shop/views.py").expect("analysed");
    let r = index.resolve_python_star(views, "Order");
    assert_eq!(r.declared_in(), Some("shop/models/order.py"), "{r:?}");
    assert_eq!(
        index.resolve_python_star(views, "Invoice"),
        Resolution::NotBound
    );
}

#[test]
fn a_star_import_cycle_terminates() {
    let r = through_package(
        "from .a import *\n",
        &[
            ("shop/models/a.py", "from .b import *\n"),
            (
                "shop/models/b.py",
                "from .a import *\nfrom shop.models import *\n",
            ),
        ],
        "Order",
    );
    assert!(matches!(r, Resolution::Unresolved { .. }), "{r:?}");
}

#[test]
fn a_name_a_star_module_re_exports_through_its_dunder_all_is_followed() {
    // A literal `__all__` says what the star import binds, whether the module
    // declares the name, imports it, or star-imports it in turn.
    for import in ["from .order import Order\n", "from .order import *\n"] {
        let resolved = |all: &str| {
            through_package(
                "from .a import *\n",
                &[
                    ("shop/models/a.py", &format!("{import}\n{all}")),
                    ORDER_MODULE,
                ],
                "Order",
            )
        };
        for all in ["__all__ = [\"Order\"]\n", "__all__ = (\"x\", \"Order\")\n"] {
            let r = resolved(all);
            assert_eq!(
                r.declared_in(),
                Some("shop/models/order.py"),
                "{import}{all}{r:?}"
            );
        }
        // Not listed, or not a list that is read.
        for all in [
            "__all__ = [\"x\"]\n",
            "__all__ = names() + [\"Order\"]\n",
            "__all__ = [\"Order\"]\n__all__ = [\"x\"]\n",
            "__all__ = [\"Order\"]\n__all__ += names()\n",
            "if x:\n    __all__ = [\"Order\"]\n",
            "__all__ = names()\n\nclass C:\n    __all__ = [\"Order\"]\n",
        ] {
            let r = resolved(all);
            assert!(
                matches!(r, Resolution::Unresolved { .. }),
                "{import}{all}{r:?}"
            );
        }
    }
}

#[test]
fn a_named_import_deep_in_a_star_chain_is_bounded_by_the_re_export_limit() {
    // The star limit counts every hop from the use, and a named import is
    // followed only within the first four of them. Three star hops then a
    // named import resolve; five star hops then a named import do not.
    let shallow = through_package(
        "from .s1 import *\n",
        &[
            ("shop/models/s1.py", "from .s2 import *\n"),
            ("shop/models/s2.py", "from .order import Order\n"),
            ORDER_MODULE,
        ],
        "Order",
    );
    assert_eq!(
        shallow.declared_in(),
        Some("shop/models/order.py"),
        "{shallow:?}"
    );
    let deep = through_package(
        "from .s1 import *\n",
        &[
            ("shop/models/s1.py", "from .s2 import *\n"),
            ("shop/models/s2.py", "from .s3 import *\n"),
            ("shop/models/s3.py", "from .s4 import *\n"),
            ("shop/models/s4.py", "from .order import Order\n"),
            ORDER_MODULE,
        ],
        "Order",
    );
    assert!(matches!(deep, Resolution::Unresolved { .. }), "{deep:?}");
}

// ── Which file a specifier names (#253, #254) ───────────────────────

/// The file `specifier`, written in `from`, resolves to among empty `paths`.
fn module_of(paths: &[&str], specifier: &str, from: &str) -> Option<String> {
    let files: Vec<(&str, &str)> = paths.iter().map(|p| (*p, "")).collect();
    let analyses = analyze(&files);
    ModuleIndex::build(&analyses).resolve_python_module(specifier, from)
}

#[test]
fn a_relative_import_names_the_file_beside_it_whatever_else_exists() {
    // `examples/shop` holds every form `shop` does and more, so a match by
    // path ending would be ambiguous or land in the copy.
    let paths = [
        "shop/__init__.py",
        "shop/urls.py",
        "shop/models.py",
        "shop/views/__init__.py",
        "shop/views/billing.py",
        "shop/a/__init__.py",
        "shop/a/b.py",
        "examples/shop/__init__.py",
        "examples/shop/urls.py",
        "examples/shop/models.py",
        "examples/shop/views.py",
        "examples/shop/a/b.py",
        "examples/shop/only_here.py",
    ];
    for (specifier, from, expected) in [
        (".", "shop/urls.py", Some("shop/__init__.py")),
        (".views", "shop/urls.py", Some("shop/views/__init__.py")),
        (".models", "shop/urls.py", Some("shop/models.py")),
        ("..", "shop/views/billing.py", Some("shop/__init__.py")),
        ("..models", "shop/views/billing.py", Some("shop/models.py")),
        ("..a.b", "shop/views/billing.py", Some("shop/a/b.py")),
        // In an `__init__.py` one dot is the package it initialises.
        (
            ".",
            "shop/views/__init__.py",
            Some("shop/views/__init__.py"),
        ),
        (
            ".billing",
            "shop/views/__init__.py",
            Some("shop/views/billing.py"),
        ),
        ("..models", "shop/views/__init__.py", Some("shop/models.py")),
        // The copy resolves within itself.
        (
            ".views",
            "examples/shop/urls.py",
            Some("examples/shop/views.py"),
        ),
        // Missing beside the importer: the copy's file is not it.
        (".only_here", "shop/urls.py", None),
        ("..urls", "shop/urls.py", None),
        // More dots than directories.
        ("...models", "shop/urls.py", None),
        ("....models", "shop/views/billing.py", None),
    ] {
        assert_eq!(
            module_of(&paths, specifier, from).as_deref(),
            expected,
            "`{specifier}` in {from}"
        );
    }
}

#[test]
fn a_relative_import_at_the_repository_root_stays_at_the_root() {
    let paths = ["urls.py", "views.py", "shop/views.py", "shop/__init__.py"];
    assert_eq!(
        module_of(&paths, ".views", "urls.py").as_deref(),
        Some("views.py")
    );
    assert_eq!(
        module_of(&paths, "..views", "shop/views.py").as_deref(),
        Some("views.py")
    );
    assert_eq!(module_of(&paths, "..views", "urls.py"), None);
    // The root is a package only when it holds an `__init__.py`.
    assert_eq!(module_of(&paths, ".", "urls.py"), None);
    assert_eq!(
        module_of(&["__init__.py", "urls.py"], ".", "urls.py").as_deref(),
        Some("__init__.py")
    );
}

#[test]
fn a_relative_import_does_not_stand_in_another_file_for_a_missing_one() {
    // A stub only, and a directory without an `__init__.py`: no file to name.
    let paths = [
        "shop/urls.py",
        "shop/stub.pyi",
        "shop/space/inner.py",
        "lib/shop/stub.py",
        "lib/shop/space.py",
    ];
    assert_eq!(module_of(&paths, ".stub", "shop/urls.py"), None);
    assert_eq!(module_of(&paths, ".space", "shop/urls.py"), None);
    assert_eq!(
        module_of(&paths, ".space.inner", "shop/urls.py").as_deref(),
        Some("shop/space/inner.py")
    );
    // `from . import x` names the directory, never a module `shop.py`.
    assert_eq!(
        module_of(&["shop.py", "shop/urls.py"], ".", "shop/urls.py"),
        None
    );
}

#[test]
fn a_module_and_a_package_in_trees_without_the_importer_are_ambiguous() {
    let a = "svc_a/app/services.py";
    let b = "svc_b/app/services/__init__.py";
    let from = "tools/run.py";
    assert_eq!(module_of(&[a, b, from], "app.services", from), None);
    // Alone, each resolves.
    for only in [a, b] {
        assert_eq!(
            module_of(&[only, from], "app.services", from).as_deref(),
            Some(only)
        );
    }
    // The same form twice, as before.
    for twice in [
        ["svc_a/app/x.py", "svc_b/app/x.py"],
        ["svc_a/app/x/__init__.py", "svc_b/app/x/__init__.py"],
    ] {
        assert_eq!(module_of(&twice, "app.x", "main.py"), None, "{twice:?}");
    }
}

/// (what it shows, the project's files, the importer, the module, the file).
type Placed = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
    Option<&'static str>,
);

fn check_placed(cases: &[Placed]) {
    for (tag, paths, from, module, expected) in cases {
        let with: Vec<&str> = paths.iter().copied().chain([*from]).collect();
        assert_eq!(
            module_of(&with, module, from).as_deref(),
            *expected,
            "{tag}"
        );
    }
}

#[test]
fn an_import_of_the_importers_own_package_stays_in_that_package() {
    check_placed(&[
        (
            "a copy under examples/",
            &[
                "app/__init__.py",
                "app/routes.py",
                "examples/basic/app/routes/__init__.py",
            ],
            "app/main.py",
            "app.routes",
            Some("app/routes.py"),
        ),
        (
            "two services, the package",
            &[
                "a/app/__init__.py",
                "a/app/s.py",
                "b/app/__init__.py",
                "b/app/s/__init__.py",
            ],
            "b/app/views.py",
            "app.s",
            Some("b/app/s/__init__.py"),
        ),
        (
            "two services, the module",
            &[
                "a/app/__init__.py",
                "a/app/s.py",
                "b/app/__init__.py",
                "b/app/s/__init__.py",
            ],
            "a/app/views.py",
            "app.s",
            Some("a/app/s.py"),
        ),
        (
            "from a subpackage",
            &[
                "b/app/__init__.py",
                "b/app/api/__init__.py",
                "b/app/db.py",
                "a/app/db.py",
            ],
            "b/app/api/v1.py",
            "app.db",
            Some("b/app/db.py"),
        ),
        (
            "a src/ layout",
            &["src/app/__init__.py", "src/app/db.py", "docs/app/db.py"],
            "src/app/main.py",
            "app.db",
            Some("src/app/db.py"),
        ),
        (
            "tests/ with its own copy of the package",
            &[
                "app/__init__.py",
                "app/db.py",
                "tests/app/__init__.py",
                "tests/app/db.py",
            ],
            "tests/app/main.py",
            "app.db",
            Some("tests/app/db.py"),
        ),
        (
            "a module that package does not have is not another tree's",
            &["app/__init__.py", "examples/app/routes.py"],
            "app/main.py",
            "app.routes",
            None,
        ),
        (
            "the package itself",
            &["app/__init__.py", "examples/app/__init__.py"],
            "app/main.py",
            "app",
            Some("app/__init__.py"),
        ),
        (
            "a directory of the package without an __init__.py",
            &["app/__init__.py", "app/api/v1.py", "examples/app/api/v1.py"],
            "app/main.py",
            "app.api.v1",
            Some("app/api/v1.py"),
        ),
    ]);
}

/// `app` is loaded from the importing file's own root, and has no `helpers`:
/// that of a tree the file is not in is not what the import gets, and is
/// still not a name from outside the project.
#[test]
fn a_module_the_importers_own_root_lacks_is_not_taken_from_another_tree() {
    let elsewhere: &[&[&str]] = &[
        &["svc_a/app/helpers.py"],
        &["svc_a/app/helpers/__init__.py"],
        &["svc_a/app/helpers.py", "svc_c/app/helpers/__init__.py"],
    ];
    let place = |matching: &[&str], from: &str, inits: &[&str], module: &str| {
        let paths: Vec<&str> = [matching, inits, &[from]].concat();
        let files: Vec<(&str, &str)> = paths.iter().map(|p| (*p, "")).collect();
        ModuleIndex::build(&analyze(&files)).python_module(module, from)
    };
    let refused =
        |paths: &[&str]| PythonModule::Ambiguous(paths.iter().map(|p| (*p).to_owned()).collect());
    for matching in elsewhere {
        for (from, inits) in [
            ("svc_b/app/views.py", &["svc_b/app/__init__.py"][..]),
            (
                "svc_b/app/api/v1.py",
                &["svc_b/app/__init__.py", "svc_b/app/api/__init__.py"],
            ),
            (
                "svc_b/pkg/use.py",
                &["svc_b/app/__init__.py", "svc_b/pkg/__init__.py"],
            ),
            ("svc_b/run.py", &["svc_b/app/__init__.py"]),
        ] {
            assert_eq!(
                place(matching, from, inits, "app.helpers"),
                refused(matching),
                "{from} {matching:?}"
            );
        }
        // Without the `__init__.py`, `app` may be both directories.
        let namespace = place(matching, "svc_b/app/views.py", &[], "app.helpers");
        assert_eq!(
            namespace == refused(matching),
            matching.len() > 1,
            "{matching:?}"
        );
    }
    // Nothing matches: the module is not the project's.
    assert_eq!(
        place(
            &[],
            "svc_b/app/views.py",
            &["svc_b/app/__init__.py"],
            "app.x"
        ),
        PythonModule::Outside
    );
}

/// `tests/app/__init__.py` makes `tests/app` the file's own package `app`, but
/// tests run from the directory above, whose `app` is the one imported.
#[test]
fn a_module_the_importers_own_package_lacks_may_be_further_up() {
    check_placed(&[
        (
            "tests/ mirroring the application",
            &["app/__init__.py", "app/helpers.py", "tests/app/__init__.py"],
            "tests/app/test_h.py",
            "app.helpers",
            Some("app/helpers.py"),
        ),
        (
            "beside a copy in another tree",
            &[
                "app/helpers.py",
                "tests/app/__init__.py",
                "examples/app/helpers.py",
            ],
            "tests/app/test_h.py",
            "app.helpers",
            Some("app/helpers.py"),
        ),
        (
            "a sibling of the package",
            &[
                "app/helpers.py",
                "tests/app/__init__.py",
                "tests/pkg/__init__.py",
            ],
            "tests/pkg/test_h.py",
            "app.helpers",
            Some("app/helpers.py"),
        ),
        (
            "in one service of several",
            &[
                "svc_a/app/helpers.py",
                "svc_b/app/helpers.py",
                "svc_b/tests/app/__init__.py",
            ],
            "svc_b/tests/app/test_h.py",
            "app.helpers",
            Some("svc_b/app/helpers.py"),
        ),
        (
            "two further up",
            &[
                "app/helpers.py",
                "svc/app/helpers.py",
                "svc/tests/app/__init__.py",
            ],
            "svc/tests/app/test_h.py",
            "app.helpers",
            None,
        ),
    ]);
}

#[test]
fn a_package_that_extends_its_path_may_have_modules_in_another_tree() {
    // Airflow: every provider's distribution holds a part of `airflow`.
    for init in [
        "__path__ = __import__(\"pkgutil\").extend_path(__path__, __name__)\n",
        "__import__(\"pkg_resources\").declare_namespace(__name__)\n",
        "import pkg_resources\npkg_resources.declare_namespace(__name__)\n",
    ] {
        let parsed = analyze(&[
            ("providers/x/air/__init__.py", init),
            ("providers/x/air/providers/x.py", ""),
            ("core/air/__init__.py", init),
            ("core/air/models.py", ""),
        ]);
        assert_eq!(
            ModuleIndex::build(&parsed)
                .resolve_python_module("air.models", "providers/x/air/providers/x.py")
                .as_deref(),
            Some("core/air/models.py"),
            "{init}"
        );
    }
}

#[test]
fn an_import_from_the_importers_own_root_wins() {
    check_placed(&[
        (
            "flat files",
            &["database.py", "libs/orm/database/__init__.py"],
            "models.py",
            "database",
            Some("database.py"),
        ),
        (
            "a package beside a module",
            &["app/__init__.py", "common.py", "vendor/common/__init__.py"],
            "app/main.py",
            "common",
            Some("common.py"),
        ),
        (
            "a flat module and tests/routers/",
            &["routers.py", "tests/routers/__init__.py"],
            "main.py",
            "routers",
            Some("routers.py"),
        ),
        (
            "the module beside a script",
            &["deploy/config.py", "examples/config/__init__.py"],
            "deploy/run.py",
            "config",
            Some("deploy/config.py"),
        ),
        (
            "a dotted name below a script",
            &["x/a/b.py", "y/a/b/__init__.py"],
            "x/run.py",
            "a.b",
            Some("x/a/b.py"),
        ),
        (
            "a package's directory is not a root",
            &[
                "plugin/__init__.py",
                "plugin/worker/plugin.py",
                "plugin/worker/__init__.py",
            ],
            "plugin/worker/run.py",
            "plugin",
            Some("plugin/__init__.py"),
        ),
    ]);
}

/// Run as a script it gets the module beside it, run from the directory above
/// (`python -m app.main`) the other one, and nothing says which it is.
#[test]
fn a_module_beside_a_file_in_no_package_and_another_above_are_both_possible() {
    check_placed(&[
        (
            "a flat application directory",
            &["app/config.py", "config.py"],
            "app/main.py",
            "config",
            None,
        ),
        (
            "two directories further up",
            &["services/api/config.py", "config/__init__.py"],
            "services/api/main.py",
            "config",
            None,
        ),
        (
            "the directory above is a package, and may be run from too",
            &[
                "backend/__init__.py",
                "backend/config.py",
                "backend/app/config.py",
            ],
            "backend/app/main.py",
            "config",
            None,
        ),
        (
            "a package around the module beside it",
            &["plugin/__init__.py", "plugin/worker/plugin.py"],
            "plugin/worker/run.py",
            "plugin",
            None,
        ),
        (
            "a dotted name",
            &["a/b/__init__.py", "a/b/x/a/b.py"],
            "a/b/x/run.py",
            "a.b",
            None,
        ),
    ]);
}

#[test]
fn the_one_directory_above_the_importer_that_holds_the_module_wins() {
    check_placed(&[
        (
            "no __init__.py anywhere",
            &["svc_a/app/s.py", "svc_b/app/s/__init__.py"],
            "svc_b/app/views.py",
            "app.s",
            Some("svc_b/app/s/__init__.py"),
        ),
        (
            "a service's script",
            &[
                "services/api/app/db.py",
                "services/worker/app/db/__init__.py",
            ],
            "services/api/scripts/seed.py",
            "app.db",
            Some("services/api/app/db.py"),
        ),
        (
            // The installed package or an example's: neither tree holds the
            // test.
            "tests beside src/",
            &["src/app/db.py", "examples/app/db/__init__.py"],
            "tests/unit/test_db.py",
            "app.db",
            None,
        ),
        (
            "a src/ beside the importer's own tree",
            &["app/db.py", "src/app/db.py"],
            "app/views.py",
            "app.db",
            Some("app/db.py"),
        ),
        // Nothing says which of two source roots the importer runs under.
        (
            "two directories above hold it",
            &["app/db.py", "services/api/app/db.py"],
            "services/api/scripts/seed.py",
            "app.db",
            None,
        ),
        // `pkg/models.py` is `pkg.models`: its directory is no source root.
        (
            "the directory above is a package",
            &["pkg/__init__.py", "pkg/models.py", "other/models.py"],
            "pkg/scripts/run.py",
            "models",
            None,
        ),
    ]);
}

#[test]
fn a_file_that_imports_relatively_is_not_a_script() {
    // `from .x import` only works in a package, so `app/` is not on the path
    // and `config` is not the file beside it. Without one, either may be.
    let files = |body: &'static str| {
        analyze(&[
            ("app/main.py", body),
            ("app/config.py", ""),
            ("app/x.py", ""),
            ("config.py", ""),
        ])
    };
    let of = |body| ModuleIndex::build(&files(body)).resolve_python_module("config", "app/main.py");
    assert_eq!(of("import config\n"), None);
    assert_eq!(
        of("from .x import y\nimport config\n").as_deref(),
        Some("config.py")
    );
}

#[test]
fn a_module_inside_the_package_that_matches_does_not_compete_with_it() {
    // InvenTree: `from plugin import registry` is `plugin/__init__.py`;
    // `plugin/plugin.py` is `plugin.plugin`, and was taken instead.
    let paths = [
        "src/plugin/__init__.py",
        "src/plugin/plugin.py",
        "src/plugin/base/plugin.py",
        "src/part/models.py",
    ];
    for from in ["src/part/models.py", "src/plugin/plugin.py"] {
        assert_eq!(
            module_of(&paths, "plugin", from).as_deref(),
            Some("src/plugin/__init__.py"),
            "{from}"
        );
    }
    assert_eq!(
        module_of(&paths, "plugin.plugin", "src/part/models.py").as_deref(),
        Some("src/plugin/plugin.py")
    );
    // Rivals in a tree that does not hold the importer decide nothing here,
    // and leave an importer from yet another tree with no answer.
    for rival in ["tools/plugin.py", "src/plugin/plugin/__init__.py"] {
        let with: Vec<&str> = paths.iter().copied().chain([rival]).collect();
        assert_eq!(
            module_of(&with, "plugin", "src/part/models.py").as_deref(),
            Some("src/plugin/__init__.py"),
            "{rival}"
        );
        assert_eq!(
            module_of(&with, "plugin", "docs/conf/x.py"),
            None,
            "{rival}"
        );
    }
}

#[test]
fn a_name_re_exported_from_a_same_named_module_is_still_found() {
    // `app/__init__.py` re-exporting from `app/app.py`: the declaration
    // reached before is still reached, now through the package.
    let r = resolve(
        &[
            ("app/__init__.py", "from .app import db\n"),
            ("app/app.py", "def db():\n    pass\n"),
            ("app/routes.py", "from app import db\n"),
        ],
        "app/routes.py",
        "db",
    );
    assert_eq!(r.declared_in(), Some("app/app.py"), "{r:?}");
}

#[test]
fn a_name_a_relative_import_takes_from_the_package_init_is_found() {
    let r = resolve(
        &[
            ("shop/__init__.py", "def helper():\n    pass\n"),
            ("shop/views.py", "from . import helper as h\n"),
            ("examples/shop/__init__.py", "def helper():\n    pass\n"),
        ],
        "shop/views.py",
        "h",
    );
    assert_eq!(r.declared_in(), Some("shop/__init__.py"), "{r:?}");
}

#[test]
fn a_module_name_written_with_spaces_is_the_same_name() {
    let models = ("shop/models.py", "class Order:\n    pass\n");
    for import in [
        "from . models import Order\n",
        "from .  models import Order\n",
        "from .. shop . models import Order\n",
        "from . . shop.models import Order\n",
        "from shop . models import Order\n",
        "from . \\\n    models import Order\n",
    ] {
        let r = resolve(
            &[models, ("shop/views.py", import)],
            "shop/views.py",
            "Order",
        );
        assert_eq!(r.declared_in(), Some("shop/models.py"), "{import:?}: {r:?}");
    }
    let analyses = analyze(&[(
        "shop/views.py",
        "import shop . models\nimport shop . models as m\nfrom . . import x\n",
    )]);
    let specifiers: Vec<&str> = analyses[0]
        .imports
        .iter()
        .map(|i| i.specifier.as_str())
        .collect();
    assert_eq!(specifiers, ["shop.models", "shop.models", ".."]);
}

#[test]
fn an_ambiguous_module_is_told_apart_from_one_outside_the_project() {
    let analyses = analyze(&[
        ("a/app/x.py", ""),
        ("b/app/x/__init__.py", ""),
        ("a/cfg.py", ""),
        ("a/cfg/__init__.py", ""),
        (
            "c/use.py",
            "from app.x import f\nfrom requests import get\n",
        ),
    ]);
    let index = ModuleIndex::build(&analyses);
    let ambiguous = |paths: [&str; 2]| PythonModule::Ambiguous(paths.map(str::to_owned).to_vec());
    assert_eq!(
        index.python_module("app.x", "c/use.py"),
        ambiguous(["a/app/x.py", "b/app/x/__init__.py"])
    );
    assert_eq!(
        index.python_module(".cfg", "a/use.py"),
        ambiguous(["a/cfg.py", "a/cfg/__init__.py"])
    );
    for outside in ["requests", ".missing", "....x"] {
        assert_eq!(
            index.python_module(outside, "a/use.py"),
            PythonModule::Outside,
            "{outside}"
        );
    }
    // And the reason a name is refused says which it was.
    let file = index.file("c/use.py").expect("analysed");
    for (name, reason) in [
        ("f", "matches more than one file in this project"),
        ("get", "is not a module this project contains"),
    ] {
        let explained = index.resolve_python(file, name).explain();
        assert!(explained.contains(reason), "{name}: {explained}");
    }
}
