//! Which ORM a base belongs to is read from what the base *is*, never from
//! what it is called (#202), and a `.pyi` stub declares no model (#199).
//!
//! `Base` is the near-universal name for `declarative_base()`'s result, but it
//! is just as natural a name for a Django abstract model or a plugin class.
//! Reading it by spelling made Django models `SQLAlchemy` ones (and lost their
//! tables), and made plain classes phantom models whose name then removed the
//! real model as ambiguous.

use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{OrmAnalysis, OrmFlavor, add_orm_edges};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

fn orm(files: &[(&str, &str)]) -> OrmAnalysis {
    OrmAnalysis::build(&analyze(files))
}

fn edges(analysis: &OrmAnalysis) -> usize {
    let mut g = ArchitectureGraph::new();
    add_orm_edges(&mut g, analysis, None).expect("graph accepts its own nodes")
}

fn accessed(a: &OrmAnalysis) -> Vec<String> {
    let mut out: Vec<String> = a
        .accesses
        .iter()
        .map(|x| format!("{} -> {}", x.handler.as_deref().unwrap_or("?"), x.model))
        .collect();
    out.sort();
    out.dedup();
    out
}

const SHOP_APPS: &str =
    "from django.apps import AppConfig\nclass ShopConfig(AppConfig):\n    name = \"shop\"\n";

// ── #202: a Django abstract model named `Base` ──────────────────────────

const DJANGO_BASE_MODELS: &str = "from django.db import models

class Base(models.Model):
    created = models.DateTimeField(auto_now_add=True)

    class Meta:
        abstract = True

class Order(Base):
    total = models.IntegerField()

class Invoice(Base):
    class Meta:
        db_table = \"invoices\"
";

const DJANGO_BASE_VIEWS: &str = "from shop.models import Order, Invoice

def v(request):
    Order.objects.all()
    return Invoice.objects.all()
";

#[test]
fn issue_202_a_django_abstract_model_named_base_keeps_its_subclasses_django() {
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        ("shop/models.py", DJANGO_BASE_MODELS),
        ("shop/views.py", DJANGO_BASE_VIEWS),
    ]);
    assert_eq!(a.models["Order"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["Invoice"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    assert_eq!(a.models["Invoice"].table.name(), Some("invoices"));
    assert_eq!(a.models["Base"].table.name(), None, "abstract: no table");
    assert_eq!(accessed(&a), vec!["v -> Invoice", "v -> Order"]);
    // Two accesses and two `queries` edges, as with any other base name.
    assert_eq!(edges(&a), 4);
}

#[test]
fn issue_202_the_same_files_with_another_base_name_agree() {
    let renamed = DJANGO_BASE_MODELS.replace("Base", "TimeStamped");
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        ("shop/models.py", renamed.as_str()),
        ("shop/views.py", DJANGO_BASE_VIEWS),
    ]);
    let b = orm(&[
        ("shop/apps.py", SHOP_APPS),
        ("shop/models.py", DJANGO_BASE_MODELS),
        ("shop/views.py", DJANGO_BASE_VIEWS),
    ]);
    for name in ["Order", "Invoice"] {
        assert_eq!(a.models[name].flavor, b.models[name].flavor, "{name}");
        assert_eq!(a.models[name].table, b.models[name].table, "{name}");
    }
    assert_eq!(edges(&a), edges(&b));
}

#[test]
fn issue_202_a_django_model_inheriting_an_imported_django_base_keeps_its_db_table() {
    let a = orm(&[
        (
            "core/models.py",
            "from django.db import models\n\nclass Base(models.Model):\n    class Meta:\n        abstract = True\n",
        ),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models import Base\n\nclass Order(Base):\n    total = models.IntegerField()\n\n    class Meta:\n        db_table = \"orders\"\n",
        ),
    ]);
    assert_eq!(a.models["Order"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["Order"].table.name(), Some("orders"));
}

// ── #202: an unrelated class named `Base` ───────────────────────────────

#[test]
fn issue_202_a_plain_class_named_base_makes_nothing_a_model() {
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\nclass Event(models.Model):\n    name = models.CharField(max_length=10)\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Event\n\ndef v(request):\n    return Event.objects.all()\n",
        ),
        (
            "plugins/base.py",
            "class Base:\n    def run(self):\n        return None\n",
        ),
        (
            "plugins/events.py",
            "from plugins.base import Base\n\nclass Event(Base):\n    pass\n",
        ),
    ]);
    assert!(a.ambiguous.is_empty(), "{:?}", a.ambiguous);
    let event = &a.models["Event"];
    assert_eq!(event.file, "shop/models.py");
    assert_eq!(event.table.name(), Some("shop_event"));
    assert_eq!(accessed(&a), vec!["v -> Event"]);
    assert_eq!(edges(&a), 2);
}

#[test]
fn issue_202_a_base_bound_by_nothing_is_not_read_as_sqlalchemy() {
    let a = orm(&[(
        "app/models.py",
        "class Order(Base):\n    __tablename__ = \"orders\"\n",
    )]);
    assert!(a.models.is_empty(), "{:?}", a.models);
}

#[test]
fn issue_202_a_base_imported_from_outside_sqlalchemy_is_not_read_as_sqlalchemy() {
    let a = orm(&[(
        "app/plugins.py",
        "from pluginlib import Base\n\nclass Event(Base):\n    __tablename__ = \"events\"\n",
    )]);
    assert!(a.models.is_empty(), "{:?}", a.models);
}

#[test]
fn issue_202_a_base_assigned_something_else_is_not_a_declarative_base() {
    for source in [
        "Base = object\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from app.factory import make\nBase = make()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        // A project function that happens to be called `declarative_base`.
        "from app.helpers import declarative_base\nBase = declarative_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
    ] {
        let a = orm(&[
            (
                "app/helpers.py",
                "def declarative_base():\n    return object\n",
            ),
            ("app/models.py", source),
        ]);
        assert!(a.models.is_empty(), "{source}\n{:?}", a.models);
    }
}

#[test]
fn issue_202_a_base_declared_twice_is_not_read_as_either() {
    let a = orm(&[(
        "app/models.py",
        "from sqlalchemy.orm import declarative_base\n\nif FLAG:\n    Base = declarative_base()\nelse:\n    Base = object\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
    )]);
    assert!(!a.models.contains_key("Order"), "{:?}", a.models);
}

// ── #202: what still is a SQLAlchemy base, by what it is ───────────────

#[test]
fn issue_202_declarative_base_in_the_same_file_is_sqlalchemy() {
    for source in [
        "from sqlalchemy.orm import declarative_base\n\nBase = declarative_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from sqlalchemy.ext.declarative import declarative_base\n\nBase = declarative_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from typing import Any\nfrom sqlalchemy.orm import declarative_base\n\nBase: Any = declarative_base(metadata=None)\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "import sqlalchemy.orm\n\nBase = sqlalchemy.orm.declarative_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from sqlalchemy import orm\n\nBase = orm.declarative_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from sqlalchemy.ext.automap import automap_base\n\nBase = automap_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from sqlalchemy.orm import as_declarative\n\n@as_declarative()\nclass Base:\n    pass\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
        "from sqlalchemy.orm import DeclarativeBase as Base\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
    ] {
        let a = orm(&[("app/models.py", source)]);
        let order = a
            .models
            .get("Order")
            .unwrap_or_else(|| panic!("{source}\n{:?}", a.models));
        assert_eq!(order.flavor, OrmFlavor::SqlAlchemy, "{source}");
        assert_eq!(order.table.name(), Some("orders"), "{source}");
        assert_eq!(order.base, "Base", "{source}");
    }
}

#[test]
fn issue_202_declarative_base_imported_from_another_project_module_is_sqlalchemy() {
    for db in [
        "from sqlalchemy.orm import declarative_base\n\nBase = declarative_base()\n",
        "from sqlalchemy.orm import DeclarativeBase\n\nclass Base(DeclarativeBase):\n    pass\n",
        "from sqlalchemy.orm import as_declarative\n\n@as_declarative()\nclass Base:\n    pass\n",
    ] {
        let a = orm(&[
            ("app/__init__.py", ""),
            ("app/db.py", db),
            (
                "app/models.py",
                "from app.db import Base\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
            ),
            (
                "app/views.py",
                "from app.models import Order\n\ndef create():\n    return Order(total=1)\n",
            ),
        ]);
        let order = a
            .models
            .get("Order")
            .unwrap_or_else(|| panic!("{db}\n{:?}", a.models));
        assert_eq!(order.flavor, OrmFlavor::SqlAlchemy, "{db}");
        assert_eq!(order.table.name(), Some("orders"), "{db}");
        assert_eq!(accessed(&a), vec!["create -> Order"], "{db}");
    }
}

#[test]
fn issue_202_the_declarative_base_itself_is_reported_as_before() {
    // `class Base(DeclarativeBase)` is recognised by its own base, as before;
    // a `Base = declarative_base()` variable is not a class and never was.
    let a = orm(&[(
        "app/models.py",
        "from sqlalchemy.orm import DeclarativeBase\n\nclass Base(DeclarativeBase):\n    pass\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
    )]);
    assert_eq!(a.models["Base"].flavor, OrmFlavor::SqlAlchemy);
    assert_eq!(a.models["Base"].table.name(), None);
    assert_eq!(a.models["Order"].table.name(), Some("orders"));

    let b = orm(&[(
        "app/models.py",
        "from sqlalchemy.orm import declarative_base\n\nBase = declarative_base()\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
    )]);
    assert!(!b.models.contains_key("Base"), "{:?}", b.models);
}

// ── #199: a `.pyi` stub declares no model ──────────────────────────────

const STUBBED_MODELS: &str = "from django.db import models\n\nclass Order(models.Model):\n    class Meta:\n        db_table = \"orders\"\n";
const STUB: &str = "from django.db import models\n\nclass Order(models.Model): ...\n";
const STUBBED_VIEWS: &str =
    "from .models import Order\n\ndef list_orders(request):\n    return Order.objects.all()\n";

#[test]
fn issue_199_a_stub_beside_the_models_module_changes_nothing() {
    let with_stub = orm(&[
        ("shop/__init__.py", ""),
        ("shop/models.py", STUBBED_MODELS),
        ("shop/models.pyi", STUB),
        ("shop/views.py", STUBBED_VIEWS),
    ]);
    let without = orm(&[
        ("shop/__init__.py", ""),
        ("shop/models.py", STUBBED_MODELS),
        ("shop/views.py", STUBBED_VIEWS),
    ]);
    assert!(with_stub.ambiguous.is_empty(), "{:?}", with_stub.ambiguous);
    assert_eq!(with_stub.models, without.models);
    assert_eq!(with_stub.models["Order"].file, "shop/models.py");
    assert_eq!(with_stub.models["Order"].table.name(), Some("orders"));
    assert_eq!(accessed(&with_stub), vec!["list_orders -> Order"]);
    assert_eq!(edges(&with_stub), 2);
    assert_eq!(edges(&with_stub), edges(&without));
}

#[test]
fn issue_199_a_stub_alone_declares_no_model() {
    // A stub describes types for a checker; nothing in it runs, so it is no
    // evidence that a table exists. Upper-case extensions are stubs too.
    for path in ["shop/models.pyi", "shop/models.PYI"] {
        let a = orm(&[("shop/apps.py", SHOP_APPS), (path, STUB)]);
        assert!(a.models.is_empty(), "{path}: {:?}", a.models);
        assert!(a.ambiguous.is_empty(), "{path}: {:?}", a.ambiguous);
        assert!(
            a.unresolved_candidates.is_empty(),
            "{path}: {:?}",
            a.unresolved_candidates
        );
    }
}

#[test]
fn issue_199_a_stubbed_subclass_does_not_become_a_model_or_candidate() {
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        ("shop/models.py", STUBBED_MODELS),
        (
            "shop/extra.pyi",
            "from django.db import models\nfrom shop.models import Order\nfrom auditlog.models import LogEntry\n\nclass Special(Order): ...\nclass Audit(LogEntry):\n    note = models.TextField()\n",
        ),
    ]);
    assert!(!a.models.contains_key("Special"), "{:?}", a.models);
    assert!(
        a.unresolved_candidates.is_empty(),
        "{:?}",
        a.unresolved_candidates
    );
}
