//! ORM and database resolution: what resolves, and what must refuse.
//!
//! Fifteen mandated refusal cases assert **no edge is produced**, not merely an
//! empty collection. A resolver that maps every class to a table is worse than
//! useless, because a wrong table poisons everything downstream.

use std::collections::HashMap;

use cartograph_core::{EdgeKind, NodeKind, Provenance};
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{
    AccessKind, AccessOwner, OrmAnalysis, OrmFlavor, TableName, add_orm_edges,
};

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

/// Builds the graph and returns (edge count, graph).
fn graph_of(files: &[(&str, &str)]) -> (usize, ArchitectureGraph) {
    let analysis = orm(files);
    let mut g = ArchitectureGraph::new();
    let n = add_orm_edges(&mut g, &analysis, None).expect("graph accepts its own nodes");
    (n, g)
}

const SQLALCHEMY_MODELS: &str = r#"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class Order(Base):
    __tablename__ = "orders"

class LineItem(Base):
    __tablename__ = "order_records"
"#;

const DJANGO_MODELS: &str = r#"
from django.db import models

class Invoice(models.Model):
    class Meta:
        db_table = "invoices"

class Receipt(models.Model):
    pass
"#;

// ── Slices 1–2: SQLAlchemy ──────────────────────────────────────────

#[test]
fn sqlalchemy_models_are_discovered_by_their_base() {
    let a = orm(&[("api/models.py", SQLALCHEMY_MODELS)]);
    let order = a.models.get("Order").expect("Order discovered");
    assert_eq!(order.flavor, OrmFlavor::SqlAlchemy);
    assert_eq!(order.base, "Base");
}

#[test]
fn an_explicit_tablename_is_read_exactly() {
    let a = orm(&[("api/models.py", SQLALCHEMY_MODELS)]);
    assert_eq!(a.models["Order"].table.name(), Some("orders"));
    assert_eq!(
        a.models["LineItem"].table.name(),
        Some("order_records"),
        "the declared name wins; it is not derived from the class name"
    );
    assert!(matches!(
        a.models["Order"].table,
        TableName::Declared { ref attribute, .. } if attribute == "__tablename__"
    ));
}

#[test]
fn a_sqlalchemy_model_without_a_tablename_is_unresolved_not_guessed() {
    let a = orm(&[(
        "api/models.py",
        r"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class Order(Base):
    pass
",
    )]);
    assert_eq!(
        a.models["Order"].table.name(),
        None,
        "deriving \"orders\" from the class name would be a guess"
    );
    assert!(matches!(
        a.models["Order"].table,
        TableName::Unresolved { .. }
    ));
}

// ── Slices 3–4: Django ──────────────────────────────────────────────

#[test]
fn django_models_are_discovered_and_meta_db_table_is_read() {
    let a = orm(&[("api/models.py", DJANGO_MODELS)]);
    let invoice = a.models.get("Invoice").expect("Invoice discovered");
    assert_eq!(invoice.flavor, OrmFlavor::Django);
    assert_eq!(invoice.table.name(), Some("invoices"));
}

#[test]
fn a_django_model_without_db_table_is_unresolved_because_the_app_label_is_unknown() {
    let a = orm(&[("api/models.py", DJANGO_MODELS)]);
    assert_eq!(
        a.models["Receipt"].table.name(),
        None,
        "Django's default is app_model; the app label is not in this file"
    );
}

#[test]
fn the_meta_collision_never_regresses() {
    // The exact construction that exposed the defect. Every Django model nests
    // a class called `Meta`, so matching the attribute by its owner's *name*
    // gave model B model A's table. The assertion is not merely that B has no
    // name — it is that B produces NO EDGE.
    let files = [(
        "api/models.py",
        r#"
from django.db import models

class ModelA(models.Model):
    class Meta:
        db_table = "invoice_records"

class ModelB(models.Model):
    class Meta:
        db_table = settings.TABLE
"#,
    )];
    let a = orm(&files);
    assert_eq!(a.models["ModelA"].table.name(), Some("invoice_records"));
    assert_eq!(
        a.models["ModelB"].table.name(),
        None,
        "ModelB must not inherit ModelA's table"
    );
    assert!(
        matches!(a.models["ModelB"].table, TableName::Unresolved { ref reason }
                 if reason.contains("not a string literal")),
        "the refusal must be classified, not merely empty: {:?}",
        a.models["ModelB"].table
    );

    let (_, graph) = graph_of(&files);
    let tables: Vec<&str> = graph
        .nodes()
        .filter(|n| n.kind() == NodeKind::Table)
        .map(cartograph_core::Node::name)
        .collect();
    assert_eq!(
        tables,
        ["invoice_records"],
        "exactly one table node; ModelB produced NO EDGE"
    );
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::Queries)
            .count(),
        1
    );
}

#[test]
fn a_dynamic_db_table_expression_is_refused() {
    // The defect this test was written for: `Meta` is a universal Django class
    // name, so matching the attribute by name alone attributed the first
    // db_table in the file to every model.
    let a = orm(&[(
        "api/models.py",
        r#"
from django.db import models

class Invoice(models.Model):
    class Meta:
        db_table = "invoices"

class Dynamic(models.Model):
    class Meta:
        db_table = settings.TABLE_NAME
"#,
    )]);
    assert_eq!(a.models["Invoice"].table.name(), Some("invoices"));
    assert_eq!(
        a.models["Dynamic"].table.name(),
        None,
        "a dynamic db_table must not inherit another model's table"
    );
}

#[test]
fn a_malformed_meta_produces_no_table() {
    let a = orm(&[(
        "api/models.py",
        r"
from django.db import models

class Broken(models.Model):
    class Meta:
        pass
",
    )]);
    assert_eq!(a.models["Broken"].table.name(), None);
}

#[test]
fn a_conditionally_declared_table_name_is_not_read() {
    // `if DEBUG: __tablename__ = "..."` is not statically determined — the
    // attribute only exists on one branch. The parser records such a binding
    // with no value, so this resolves to Unresolved rather than picking a
    // branch.
    let a = orm(&[(
        "api/models.py",
        r#"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class Conditional(Base):
    if DEBUG:
        __tablename__ = "orders_debug"
    else:
        __tablename__ = "orders"
"#,
    )]);
    assert_eq!(
        a.models["Conditional"].table.name(),
        None,
        "choosing a branch would be a guess about configuration"
    );
}

#[test]
fn a_non_model_carrying_a_tablename_is_still_not_a_model() {
    // The attribute is extracted — it genuinely is a class attribute — but the
    // class has no recognised ORM base, so it is not a model and declares no
    // table.
    let a = orm(&[(
        "api/models.py",
        r#"
class NotAModel:
    name = "orders"
    __tablename__ = "orders"
"#,
    )]);
    assert!(
        !a.models.contains_key("NotAModel"),
        "a __tablename__ on an unrelated class is not a table declaration"
    );
    assert!(a.models.is_empty());
}

// ── NEGATIVE: what is not a model ───────────────────────────────────

#[test]
fn an_ordinary_class_is_not_a_model() {
    let a = orm(&[(
        "api/models.py",
        r#"
class Plain:
    label = "orders"

class Helper(object):
    __tablename__ = "orders"
"#,
    )]);
    assert!(
        a.models.is_empty(),
        "a class is a model only when it inherits a recognised ORM base: {:?}",
        a.models.keys().collect::<Vec<_>>()
    );
}

#[test]
fn a_similarly_named_base_does_not_make_a_model() {
    let a = orm(&[(
        "api/models.py",
        r#"
class OrderBase:
    pass

class Order(OrderBase):
    __tablename__ = "orders"
"#,
    )]);
    assert!(
        a.models.is_empty(),
        "`OrderBase` is not `Base`; a __tablename__ on it declares nothing"
    );
}

#[test]
fn a_string_containing_a_model_name_creates_nothing() {
    let a = orm(&[(
        "api/handlers.py",
        r#"
def log():
    message = "Order was created in orders"
    return message
"#,
    )]);
    assert!(a.models.is_empty() && a.accesses.is_empty());
}

#[test]
fn two_classes_claiming_one_name_are_ambiguous_and_produce_no_edge() {
    let (edges, graph) = graph_of(&[
        (
            "billing/models.py",
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase):\n    pass\nclass Order(Base):\n    __tablename__ = \"billing_orders\"\n",
        ),
        (
            "shipping/models.py",
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase):\n    pass\nclass Order(Base):\n    __tablename__ = \"shipping_orders\"\n",
        ),
    ]);
    let a = orm(&[
        (
            "billing/models.py",
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase):\n    pass\nclass Order(Base):\n    __tablename__ = \"billing_orders\"\n",
        ),
        (
            "shipping/models.py",
            "from sqlalchemy.orm import DeclarativeBase\nclass Base(DeclarativeBase):\n    pass\nclass Order(Base):\n    __tablename__ = \"shipping_orders\"\n",
        ),
    ]);

    assert!(a.ambiguous.contains(&"Order".to_string()));
    assert!(
        !a.models.contains_key("Order"),
        "an ambiguous name resolves to nothing"
    );
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.target() != e.source())
            .filter(|e| {
                graph.node(e.target()).map(cartograph_core::Node::name) == Some("billing_orders")
            })
            .count(),
        0
    );
    let _ = edges;
}

// ── Slice 5: handler → model access ─────────────────────────────────

#[test]
fn a_django_queryset_call_is_an_access_from_its_handler() {
    let a = orm(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            r"
def list_invoices():
    return Invoice.objects.filter(paid=True)
",
        ),
    ]);
    let access = a.accesses.first().expect("one access");
    assert_eq!(access.model, "Invoice");
    assert_eq!(access.handler.as_deref(), Some("list_invoices"));
    assert_eq!(access.kind, AccessKind::Query);
    assert_eq!(access.expression, "Invoice.objects.filter");
}

#[test]
fn a_write_method_is_recorded_as_persistence() {
    let a = orm(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            "def make():\n    return Invoice.objects.create(x=1)\n",
        ),
    ]);
    assert_eq!(a.accesses[0].kind, AccessKind::Persist);
}

#[test]
fn model_construction_is_an_access() {
    let a = orm(&[
        ("api/models.py", SQLALCHEMY_MODELS),
        (
            "api/handlers.py",
            "def create_order(p):\n    return Order(**p)\n",
        ),
    ]);
    assert_eq!(a.accesses[0].model, "Order");
    assert_eq!(a.accesses[0].kind, AccessKind::Persist);
}

#[test]
fn an_unrecognised_manager_method_produces_no_access() {
    let a = orm(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            "def weird():\n    return Invoice.objects.nonstandard()\n",
        ),
    ]);
    // Positive control: the model itself resolved, so the refusal is about the
    // method rather than a failure to find the model.
    assert!(a.models.contains_key("Invoice"), "the model was discovered");
    assert!(
        a.accesses.is_empty(),
        "the supported subset is deliberate; an unknown method is not evidence"
    );
}

#[test]
fn an_access_on_a_non_model_produces_nothing() {
    let a = orm(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            "def f():\n    return Plain.objects.get(1)\n",
        ),
    ]);
    assert!(a.accesses.is_empty());
}

#[test]
fn a_local_binding_shadowing_a_model_disqualifies_the_access() {
    let a = orm(&[
        ("api/models.py", SQLALCHEMY_MODELS),
        (
            "api/handlers.py",
            r"
Order = make_fake()

def create():
    return Order(x=1)
",
        ),
    ]);
    // Positive control: the model resolved and the call exists; only the
    // shadowing disqualifies the access.
    assert!(a.models.contains_key("Order"), "the model was discovered");
    assert!(
        a.accesses.is_empty(),
        "the analysis cannot tell which binding the call site sees"
    );
}

#[test]
fn a_module_scope_access_names_no_handler_and_creates_no_edge() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        ("api/handlers.py", "rows = Invoice.objects.all()\n"),
    ];
    let a = orm(&files);
    assert_eq!(a.accesses[0].handler, None);

    let (_, graph) = graph_of(&files);
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::OrmAccess)
            .count(),
        0,
        "attributing a module-level access to a handler would be a guess"
    );
}

// ── Slices 6–7: edges ───────────────────────────────────────────────

#[test]
fn a_resolved_model_produces_a_queries_edge_to_its_table() {
    let (_, graph) = graph_of(&[("api/models.py", SQLALCHEMY_MODELS)]);
    let edge = graph
        .edges()
        .find(|e| e.kind() == EdgeKind::Queries)
        .expect("a model→table edge");

    assert_eq!(edge.provenance(), Provenance::OrmResolution);
    assert_eq!(graph.node(edge.target()).unwrap().kind(), NodeKind::Table);
    assert!(edge.evidence().as_str().contains("__tablename__"));
}

#[test]
fn an_unresolved_table_produces_no_table_edge() {
    let (_, graph) = graph_of(&[(
        "api/models.py",
        "from django.db import models\nclass Receipt(models.Model):\n    pass\n",
    )]);
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::Queries)
            .count(),
        0,
        "NO EDGE IS PRODUCED when the table is unknown"
    );
}

#[test]
fn repeated_accesses_from_one_handler_produce_one_edge() {
    let (_, graph) = graph_of(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            r"
def report():
    a = Invoice.objects.filter(x=1)
    b = Invoice.objects.filter(x=2)
    c = Invoice.objects.all()
    return a, b, c
",
        ),
    ]);
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::OrmAccess)
            .count(),
        1,
        "the same fact stated three times is one fact"
    );
}

#[test]
fn access_and_table_relationships_stay_distinct() {
    let (_, graph) = graph_of(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            "def f():\n    return Invoice.objects.all()\n",
        ),
    ]);
    let access = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::OrmAccess)
        .count();
    let queries = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::Queries)
        .count();
    assert_eq!(
        (access, queries),
        (1, 1),
        "two relationships, not one merged claim"
    );
}

#[test]
fn every_orm_edge_carries_evidence_and_a_location() {
    let (_, graph) = graph_of(&[
        ("api/models.py", DJANGO_MODELS),
        (
            "api/handlers.py",
            "def f():\n    return Invoice.objects.all()\n",
        ),
    ]);
    for edge in graph.edges() {
        assert!(!edge.evidence().as_str().is_empty());
        assert_eq!(edge.provenance(), Provenance::OrmResolution);
        assert!(!edge.location().file().is_empty());
    }
}

#[test]
fn the_handler_to_table_chain_is_walkable() {
    let (_, graph) = graph_of(&[
        ("api/models.py", SQLALCHEMY_MODELS),
        (
            "api/handlers.py",
            "def create_order(p):\n    return Order(**p)\n",
        ),
    ]);

    let handler = graph
        .nodes()
        .find(|n| n.name() == "create_order")
        .expect("handler node");
    let to_model = graph
        .edges_from(handler.id())
        .next()
        .expect("handler→model");
    let model = graph.node(to_model.target()).unwrap();
    assert_eq!(model.name(), "Order");

    let to_table = graph.edges_from(model.id()).next().expect("model→table");
    let table = graph.node(to_table.target()).unwrap();
    assert_eq!(table.name(), "orders");
    assert_eq!(table.kind(), NodeKind::Table);
}

// ── Raw SQL ─────────────────────────────────────────────────────────

#[test]
fn raw_sql_is_not_linked_to_a_model() {
    let a = orm(&[
        ("api/models.py", SQLALCHEMY_MODELS),
        (
            "api/handlers.py",
            r#"
def raw():
    return execute("INSERT INTO orders (id) VALUES (1)")
"#,
        ),
    ]);
    // Positive control: `Order` is a discovered model, so the refusal is about
    // the SQL string rather than a missing model.
    assert!(a.models.contains_key("Order"), "the model was discovered");
    assert!(
        a.accesses.is_empty(),
        "a table name inside SQL text is not evidence of an ORM relationship"
    );
}

// ── M07 regression: defects found on real repositories ───────────────
//
// Each of these reproduces something the M07 corpus produced, reduced to the
// smallest source that still shows it. They run against fixtures rather than
// the repositories, so the lesson survives without the corpus.

/// Superset, `superset/connectors/sqla/models.py:1039`.
///
/// 32 of Superset's 33 models and 61 of Airflow's declare `__tablename__`
/// while inheriting a bare `Model` from Flask-AppBuilder. Reading `Model` as
/// Django sent table resolution looking for a `Meta.db_table` that is not
/// there: Superset resolved 3 tables out of 33.
#[test]
fn a_shared_model_base_with_a_tablename_is_sqlalchemy() {
    let analysis = orm(&[(
        "superset/models.py",
        r#"
from flask_appbuilder import Model

class TableColumn(AuditMixinNullable, ImportExportMixin, Model):
    __tablename__ = "table_columns"
"#,
    )]);
    let model = analysis.models.get("TableColumn").expect("a model");
    assert_eq!(model.flavor, OrmFlavor::SqlAlchemy, "{model:?}");
    assert_eq!(
        model.table,
        TableName::Declared {
            name: "table_columns".into(),
            attribute: "__tablename__".into()
        }
    );
}

#[test]
fn a_shared_model_base_with_meta_db_table_is_django() {
    let analysis = orm(&[(
        "app/models.py",
        r#"
from django.db.models import Model

class Invoice(Model):
    class Meta:
        db_table = "invoice_records"
"#,
    )]);
    let model = analysis.models.get("Invoice").expect("a model");
    assert_eq!(model.flavor, OrmFlavor::Django);
    assert_eq!(model.table.name(), Some("invoice_records"));
}

#[test]
fn a_shared_model_base_declaring_neither_table_attribute_says_so() {
    // `Model` is an ORM's either way, but not one ORM's, and neither
    // declaration is present. Naming one would be a guess, and the table
    // stays unresolved. Bound to no ORM's base, it is no evidence at all
    // (#255, `orm_model_base_identity.rs`).
    let analysis = orm(&[(
        "app/models.py",
        r"
if USE_DJANGO:
    from django.db.models import Model
else:
    from flask_appbuilder import Model

class Ambiguous(Model):
    pass
",
    )]);
    let model = analysis.models.get("Ambiguous").expect("a model");
    assert_eq!(model.flavor, OrmFlavor::Unspecified);
    assert!(model.table.name().is_none(), "{:?}", model.table);
    let TableName::Unresolved { reason } = &model.table else {
        panic!("expected Unresolved, got {:?}", model.table);
    };
    assert!(
        reason.contains("Django") && reason.contains("SQLAlchemy"),
        "the reason must name the ambiguity: {reason}"
    );
}

/// Superset, `superset-frontend/packages/superset-core/src/theme/Theme.tsx:101`,
/// and Zulip, `web/src/desktop_notifications.ts:41`.
///
/// A Python ORM model cannot be constructed from `TypeScript`. Before the
/// language filter, `new Theme({...})` in a .tsx file produced an `OrmAccess`
/// edge to Superset's Python `Theme` model — 33 such edges across the corpus.
#[test]
fn a_typescript_call_never_becomes_an_orm_access() {
    let (edges, graph) = graph_of(&[
        (
            "app/models.py",
            r#"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class Theme(Base):
    __tablename__ = "themes"
"#,
        ),
        (
            "web/src/theme.tsx",
            r"
export function build(config) {
  return new Theme({ config });
}
",
        ),
    ]);

    let accesses: Vec<_> = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::OrmAccess)
        .collect();
    assert!(
        accesses.is_empty(),
        "a TypeScript call produced an ORM access: {:?}",
        accesses
            .iter()
            .map(|e| e.evidence().as_str())
            .collect::<Vec<_>>()
    );
    // The model itself is still resolved; only the bogus access is gone.
    assert_eq!(edges, 1, "the model to table edge must survive");
}

/// Airflow, `airflow-core/docs/img/diagram_*_architecture.py`.
///
/// Those scripts call `User("DAG Author")` having imported `User` from the
/// `diagrams` package. Matching on the name alone attributed 218 of them to
/// the Flask-AppBuilder `User` model.
#[test]
fn a_name_imported_from_outside_the_project_is_not_the_model() {
    let analysis = orm(&[
        (
            "app/models.py",
            r#"
from django.db import models

class User(models.Model):
    class Meta:
        db_table = "users"
"#,
        ),
        (
            "docs/diagram.py",
            r#"
from diagrams.onprem.client import User

def draw():
    author = User("DAG Author")
"#,
        ),
    ]);
    assert!(
        analysis.accesses.is_empty(),
        "a third-party symbol was attributed to the project's model: {:?}",
        analysis.accesses
    );
}

#[test]
fn a_model_imported_from_a_project_module_is_still_attributed() {
    // The control for the test above. If this stops passing, the import rule
    // has traded false positives for false negatives.
    let analysis = orm(&[
        (
            "app/models.py",
            r#"
from django.db import models

class User(models.Model):
    class Meta:
        db_table = "users"
"#,
        ),
        (
            "app/service.py",
            r"
from app.models import User

def load():
    return User.objects.filter(active=True)
",
        ),
    ]);
    assert_eq!(analysis.accesses.len(), 1, "{:?}", analysis.accesses);
    assert_eq!(analysis.accesses[0].model, "User");
    assert_eq!(analysis.accesses[0].kind, AccessKind::Query);
}

#[test]
fn a_model_re_exported_by_another_project_module_is_still_attributed() {
    // Onyx imports SearchSettings from onyx.db.search_settings, which
    // re-exports it from onyx.db.models. The rule asks whether the module is
    // the project's, not whether it is the declaring one.
    let analysis = orm(&[
        (
            "backend/onyx/db/models.py",
            r#"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class SearchSettings(Base):
    __tablename__ = "search_settings"
"#,
        ),
        (
            "backend/onyx/db/search_settings.py",
            "from onyx.db.models import SearchSettings\n",
        ),
        (
            "backend/onyx/service.py",
            r"
from onyx.db.search_settings import SearchSettings

def load(row):
    return SearchSettings(**row)
",
        ),
    ]);
    let sites: Vec<_> = analysis
        .accesses
        .iter()
        .filter(|a| a.file == "backend/onyx/service.py")
        .collect();
    assert_eq!(sites.len(), 1, "{:?}", analysis.accesses);
}

#[test]
fn a_relative_import_is_treated_as_project_local() {
    let analysis = orm(&[
        (
            "app/models.py",
            r#"
from django.db import models

class Order(models.Model):
    class Meta:
        db_table = "orders"
"#,
        ),
        (
            "app/views.py",
            r"
from .models import Order

def create():
    return Order.objects.create()
",
        ),
    ]);
    assert_eq!(analysis.accesses.len(), 1, "{:?}", analysis.accesses);
}

// ── M07 remediation: import-resolved access attribution ──────────────

/// Onyx, `backend/onyx/connectors/airtable/airtable_connector.py:483`, and
/// Airflow, `providers/edge3/.../worker_api/routes/ui.py:135`.
///
/// A `Pydantic` model and an ORM model sharing a name is the commonest shape of
/// this defect. Onyx declares `Document(Base)` in db/models.py and
/// `Document(DocumentBase)` — a Pydantic model — in connectors/models.py; the
/// connector imports the second. Checking only that the module belongs to the
/// project accepted it, and 379 such accesses stood at M07.
#[test]
fn a_pydantic_model_sharing_an_orm_models_name_is_not_the_model() {
    let analysis = orm(&[
        (
            "app/db/models.py",
            r"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class Document(Base):
    __tablename__ = 'document'
",
        ),
        (
            "app/schemas.py",
            r"
from pydantic import BaseModel

class Document(BaseModel):
    title: str
",
        ),
        (
            "app/connector.py",
            r"
from app.schemas import Document

def load(row):
    return Document(title=row.title)
",
        ),
    ]);
    assert!(
        analysis.accesses.is_empty(),
        "a Pydantic model was attributed to the ORM model: {:?}",
        analysis.accesses
    );
}

#[test]
fn the_orm_model_itself_is_still_attributed_when_imported_directly() {
    // The control. Onyx's genuine chain — `from onyx.db.models import
    // UserGroup` then `UserGroup(...)` — must survive the rule above.
    let analysis = orm(&[
        (
            "app/db/models.py",
            r"
from sqlalchemy.orm import DeclarativeBase

class Base(DeclarativeBase):
    pass

class UserGroup(Base):
    __tablename__ = 'user_group'
",
        ),
        (
            "app/schemas.py",
            r"
from pydantic import BaseModel

class UserGroup(BaseModel):
    name: str
",
        ),
        (
            "app/api.py",
            r"
from app.db.models import UserGroup

def create_group(name):
    return UserGroup(name=name)
",
        ),
    ]);
    assert_eq!(analysis.accesses.len(), 1, "{:?}", analysis.accesses);
    assert_eq!(
        analysis.accesses[0].handler.as_deref(),
        Some("create_group")
    );
}

// ---- BUG-0009: Django's default table and models through abstract bases ----

const ENGINE_APPS: &str = "from django.apps import AppConfig

class EngineConfig(AppConfig):
    name = \"cvat.apps.engine\"
";

const ENGINE_MODELS: &str = r"
from django.db import models

class TimestampedModel(models.Model):
    created = models.DateTimeField(auto_now_add=True)

    class Meta:
        abstract = True

class Project(TimestampedModel):
    name = models.CharField(max_length=256)

class Task(TimestampedModel):
    name = models.CharField(max_length=256)

class Label(models.Model):
    name = models.CharField(max_length=64)

class ProjectProxy(Project):
    class Meta:
        proxy = True
";

#[test]
fn a_django_default_table_is_derived_from_the_label_its_apps_py_states() {
    let a = orm(&[
        ("cvat/apps/engine/apps.py", ENGINE_APPS),
        ("cvat/apps/engine/models.py", ENGINE_MODELS),
    ]);
    assert_eq!(a.models["Label"].table.name(), Some("engine_label"));
    assert!(matches!(a.models["Label"].table, TableName::Derived { .. }));
}

#[test]
fn an_explicit_app_label_wins_over_the_package_name() {
    let apps = "from django.apps import AppConfig

class C(AppConfig):
    name = \"shop.orders\"
    label = \"sales\"
";
    let models = "from django.db import models

class Order(models.Model):
    n = models.IntegerField()
";
    let a = orm(&[
        ("shop/orders/apps.py", apps),
        ("shop/orders/models.py", models),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("sales_order"));
}

#[test]
fn models_inheriting_an_abstract_base_in_the_same_file_are_models() {
    let a = orm(&[
        ("cvat/apps/engine/apps.py", ENGINE_APPS),
        ("cvat/apps/engine/models.py", ENGINE_MODELS),
    ]);
    assert_eq!(a.models["Project"].table.name(), Some("engine_project"));
    assert_eq!(a.models["Task"].table.name(), Some("engine_task"));
    assert_eq!(a.models["Task"].flavor, OrmFlavor::Django);
}

#[test]
fn an_abstract_or_proxy_model_gets_no_table_of_its_own() {
    let a = orm(&[
        ("cvat/apps/engine/apps.py", ENGINE_APPS),
        ("cvat/apps/engine/models.py", ENGINE_MODELS),
    ]);
    for name in ["TimestampedModel", "ProjectProxy"] {
        let model = a.models.get(name).expect("still discovered as a model");
        assert_eq!(
            model.table.name(),
            None,
            "{name} must have no derived table"
        );
    }
}

#[test]
fn a_custom_user_model_is_a_django_model_and_keeps_its_declared_table() {
    let apps = "from django.apps import AppConfig

class IamConfig(AppConfig):
    name = \"cvat.apps.iam\"
";
    let models = "from django.contrib.auth.models import AbstractUser

class User(AbstractUser):
    class Meta(AbstractUser.Meta):
        db_table = \"auth_user\"
";
    let a = orm(&[
        ("cvat/apps/iam/apps.py", apps),
        ("cvat/apps/iam/models.py", models),
    ]);
    assert_eq!(a.models["User"].table.name(), Some("auth_user"));
}

#[test]
fn a_same_named_base_not_imported_from_django_auth_is_not_a_model() {
    let models = "from mylib import AbstractUser

class Person(AbstractUser):
    pass
";
    let a = orm(&[("people/models.py", models)]);
    assert!(!a.models.contains_key("Person"));
}

#[test]
fn the_default_table_is_refused_when_apps_py_does_not_describe_this_package() {
    // No apps.py at all.
    let a = orm(&[("api/models.py", DJANGO_MODELS)]);
    assert_eq!(a.models["Receipt"].table.name(), None);
    // apps.py names a different app.
    let apps = "from django.apps import AppConfig

class C(AppConfig):
    name = \"something.else\"
";
    let a = orm(&[("api/apps.py", apps), ("api/models.py", DJANGO_MODELS)]);
    assert_eq!(a.models["Receipt"].table.name(), None);
    // A label that is not a literal.
    let apps = "from django.apps import AppConfig
PREFIX = make()

class C(AppConfig):
    name = \"api\"
    label = PREFIX
";
    let a = orm(&[("api/apps.py", apps), ("api/models.py", DJANGO_MODELS)]);
    assert_eq!(a.models["Receipt"].table.name(), None);
}

// ---- T-007: a model whose base is declared in another file ----------------

const SHOP_APPS: &str = "
from django.apps import AppConfig


class ShopConfig(AppConfig):
    name = \"shop\"
";

const CORE_BASE: &str = "
from django.db import models


class TimeStamped(models.Model):
    created = models.DateTimeField()

    class Meta:
        abstract = True


class Audited(TimeStamped):
    class Meta:
        abstract = True
";

#[test]
fn a_model_inheriting_an_imported_abstract_base_is_a_model() {
    let a = orm(&[
        ("core/base.py", CORE_BASE),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from core.base import TimeStamped\n\n\nclass Order(TimeStamped):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["Order"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    // The abstract base itself still has no table.
    assert_eq!(a.models["TimeStamped"].table.name(), None);
}

#[test]
fn every_way_of_importing_the_base_is_followed() {
    for (import, base) in [
        ("from core.base import TimeStamped", "TimeStamped"),
        ("from core.base import TimeStamped as Stamped", "Stamped"),
        ("from core import base", "base.TimeStamped"),
        ("import core.base", "core.base.TimeStamped"),
        ("import core.base as cb", "cb.TimeStamped"),
        // Two files away: `Audited` is itself a model only through its base.
        ("from core.base import Audited", "Audited"),
    ] {
        let models = format!("{import}\n\n\nclass Order({base}):\n    pass\n");
        let a = orm(&[
            ("core/base.py", CORE_BASE),
            ("shop/apps.py", SHOP_APPS),
            ("shop/models.py", models.as_str()),
        ]);
        assert_eq!(
            a.models.get("Order").and_then(|m| m.table.name()),
            Some("shop_order"),
            "`{import}` then `class Order({base})`"
        );
    }
}

#[test]
fn a_base_re_exported_by_a_models_package_is_followed() {
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models/__init__.py",
            "from .base import TimeStamped\nfrom .orders import Order\n",
        ),
        ("shop/models/base.py", CORE_BASE),
        (
            "shop/models/orders.py",
            "from . import TimeStamped\n\n\nclass Order(TimeStamped):\n    pass\n\n\nclass ArchivedOrder(Order):\n    class Meta:\n        proxy = True\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    // A proxy of a model found across files is a model, with no table of its own.
    assert_eq!(a.models["ArchivedOrder"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["ArchivedOrder"].table.name(), None);
}

#[test]
fn a_handler_reaches_a_model_found_through_an_imported_base() {
    let (edges, g) = graph_of(&[
        ("core/base.py", CORE_BASE),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from core.base import TimeStamped\n\n\nclass Order(TimeStamped):\n    pass\n",
        ),
        (
            "shop/views.py",
            "from .models import Order\n\n\ndef list_orders(request):\n    return Order.objects.all()\n",
        ),
    ]);
    assert_eq!(edges, 2, "one access edge and one table edge");
    assert!(g.nodes().any(|n| n.name() == "shop_order"));
}

#[test]
fn a_base_that_only_shares_a_models_name_makes_nothing_a_model() {
    // `TimeStamped` here is a plain class in another module, a name bound by
    // nothing, and a third-party import. None of them is the Django model.
    for models in [
        "from util.mixins import TimeStamped\n\n\nclass Order(TimeStamped):\n    pass\n",
        "class Order(TimeStamped):\n    pass\n",
        "from thirdparty.models import TimeStamped\n\n\nclass Order(TimeStamped):\n    pass\n",
    ] {
        let a = orm(&[
            ("core/base.py", CORE_BASE),
            ("util/mixins.py", "class TimeStamped:\n    pass\n"),
            ("shop/apps.py", SHOP_APPS),
            ("shop/models.py", models),
        ]);
        assert!(!a.models.contains_key("Order"), "not a model: {models}");
    }
}

#[test]
fn an_ambiguous_base_import_makes_nothing_a_model() {
    // `core.base` matches two files, so which `TimeStamped` is meant is open.
    let a = orm(&[
        ("a/core/base.py", CORE_BASE),
        ("b/core/base.py", "class TimeStamped:\n    pass\n"),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from core.base import TimeStamped\n\n\nclass Order(TimeStamped):\n    pass\n",
        ),
    ]);
    assert!(!a.models.contains_key("Order"));
}

#[test]
fn a_sqlalchemy_model_inheriting_an_imported_abstract_base_keeps_its_declared_table() {
    let a = orm(&[
        (
            "db/base.py",
            "from sqlalchemy.orm import DeclarativeBase\n\n\nclass Base(DeclarativeBase):\n    pass\n\n\nclass Tracked(Base):\n    __abstract__ = True\n",
        ),
        (
            "db/models.py",
            "from .base import Tracked\n\n\nclass Customer(Tracked):\n    __tablename__ = \"customers\"\n\n\nclass Draft(Tracked):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["Customer"].flavor, OrmFlavor::SqlAlchemy);
    assert_eq!(a.models["Customer"].table.name(), Some("customers"));
    // No `__tablename__`: a model, and no table is derived for it.
    assert_eq!(a.models["Draft"].table.name(), None);
}

// ---- T-007: Meta.app_label, and fields that only look like Meta options ----

#[test]
fn a_models_own_app_label_overrides_the_packages() {
    // Django names the table after Meta.app_label when a model states one.
    // Deriving `shop_relabelled` from apps.py named a table that does not exist.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Relabelled(models.Model):\n    class Meta:\n        app_label = \"warehouse\"\n\n\nclass Plain(models.Model):\n    pass\n",
        ),
    ]);
    assert_eq!(
        a.models["Relabelled"].table.name(),
        Some("warehouse_relabelled")
    );
    assert_eq!(a.models["Plain"].table.name(), Some("shop_plain"));
}

#[test]
fn a_models_own_app_label_is_enough_without_an_apps_py() {
    let a = orm(&[(
        "scripts/models.py",
        "from django.db import models\n\n\nclass Example(models.Model):\n    class Meta:\n        app_label = 'ml_models'\n",
    )]);
    assert_eq!(a.models["Example"].table.name(), Some("ml_models_example"));
}

#[test]
fn an_app_label_that_is_not_a_literal_refuses_the_default_table() {
    // The label is overridden, and not known to what: apps.py must not be
    // used in its place.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\nLABEL = compute()\n\n\nclass Dynamic(models.Model):\n    class Meta:\n        app_label = LABEL\n",
        ),
    ]);
    assert_eq!(a.models["Dynamic"].table.name(), None);
}

#[test]
fn a_field_named_like_a_meta_option_is_a_column_not_an_option() {
    // `abstract`, `proxy`, `app_label` and `db_table` as *fields* say nothing
    // about the table. `abstract = models.TextField()` used to refuse it.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Paper(models.Model):\n    abstract = models.TextField()\n    proxy = models.CharField(max_length=10)\n    app_label = models.CharField(max_length=10, default='x')\n    db_table = models.CharField(max_length=10)\n",
        ),
    ]);
    assert_eq!(a.models["Paper"].table.name(), Some("shop_paper"));
}

// ---- T-009: a name imported as two different things draws no access edge ---

#[test]
fn a_class_that_shares_a_models_name_is_not_an_access_to_the_model() {
    // Found on Label Studio: one test function imports the Django model
    // `Filter`, another imports an unrelated class called `Filter`, and the
    // second function's `Filter(...)` was drawn as an access to the model.
    let a = orm(&[
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Filter(models.Model):\n    class Meta:\n        db_table = 'filters'\n",
        ),
        ("shop/params.py", "class Filter:\n    pass\n"),
        (
            "shop/tests.py",
            "def uses_the_model():\n    from shop.models import Filter\n    return Filter.objects.create()\n\n\ndef uses_the_other_class():\n    from shop.params import Filter\n    return Filter(value=1)\n",
        ),
    ]);
    assert!(
        a.accesses.is_empty(),
        "which Filter each function sees is not known, so no access may be claimed: {:?}",
        a.accesses
    );
}

#[test]
fn a_model_imported_identically_in_two_functions_is_still_accessed_by_both() {
    let a = orm(&[
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Filter(models.Model):\n    class Meta:\n        db_table = 'filters'\n",
        ),
        (
            "shop/tests.py",
            "def a():\n    from shop.models import Filter\n    return Filter.objects.all()\n\n\ndef b():\n    from shop.models import Filter\n    return Filter.objects.count()\n",
        ),
    ]);
    let mut handlers: Vec<&str> = a
        .accesses
        .iter()
        .filter_map(|x| x.handler.as_deref())
        .collect();
    handlers.sort_unstable();
    assert_eq!(handlers, ["a", "b"]);
}

// ---- found by independent review -------------------------------------------

const BILLING_BASE: &str = "
from django.db import models


class BillingBase(models.Model):
    class Meta:
        abstract = True
        app_label = \"billing\"
";

#[test]
fn a_table_option_inherited_from_a_base_meta_refuses_the_default_table() {
    // R-12: Django names these `billing_invoice` and `billing_refund`. The
    // label is in the base's Meta, so `shop_invoice` would be wrong.
    let a = orm(&[
        ("core/models.py", BILLING_BASE),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models import BillingBase\n\n\nclass Invoice(BillingBase):\n    pass\n\n\nclass Refund(BillingBase):\n    class Meta(BillingBase.Meta):\n        ordering = ['id']\n\n\nclass Local(models.Model):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["Invoice"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["Invoice"].table.name(), None);
    assert_eq!(a.models["Refund"].table.name(), None);
    // A model with no such base is unaffected.
    assert_eq!(a.models["Local"].table.name(), Some("shop_local"));
}

#[test]
fn a_value_that_only_contains_a_literal_is_not_a_literal() {
    // R-13: each of these was read as its first string.
    for value in [
        "LABELS[\"billing\"]",
        "get_label(\"fallback\")",
        "\"one\" if FLAG else \"two\"",
        "FLAG or \"billing\"",
        "\"bill\" + \"ing\"",
        "f\"{PREFIX}billing\"",
    ] {
        for option in ["app_label", "db_table"] {
            let models = format!(
                "from django.db import models\n\n\nclass Entry(models.Model):\n    class Meta:\n        {option} = {value}\n"
            );
            let a = orm(&[
                ("shop/apps.py", SHOP_APPS),
                ("shop/models.py", models.as_str()),
            ]);
            assert_eq!(
                a.models["Entry"].table.name(),
                None,
                "`{option} = {value}` is not a string literal"
            );
        }
    }
}

#[test]
fn a_plain_literal_is_still_read_however_it_is_spaced() {
    for assignment in [
        "db_table = \"entries\"",
        "db_table=\"entries\"",
        "db_table = 'entries'",
    ] {
        let models = format!(
            "from django.db import models\n\n\nclass Entry(models.Model):\n    class Meta:\n        {assignment}\n"
        );
        let a = orm(&[("shop/models.py", models.as_str())]);
        assert_eq!(
            a.models["Entry"].table.name(),
            Some("entries"),
            "{assignment}"
        );
    }
}

#[test]
fn a_base_imported_twice_from_different_modules_makes_nothing_a_model() {
    // R-15: the second import, a plain class, is the one Python binds.
    let a = orm(&[
        ("core/stamped.py", CORE_BASE),
        ("core/plain.py", "class TimeStamped:\n    pass\n"),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from core.stamped import TimeStamped\nfrom core.plain import TimeStamped\n\n\nclass NotAModel(TimeStamped):\n    pass\n",
        ),
    ]);
    assert!(!a.models.contains_key("NotAModel"));
}

#[test]
fn a_meta_that_extends_a_base_meta_which_names_no_table_keeps_its_default() {
    // Narrowed after measuring on Paperless-ngx: `class Meta(Parent.Meta)` is
    // ordinary, and `Parent.Meta` here sets only `abstract` and `ordering`.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models


class Matching(models.Model):
    class Meta:
        abstract = True
        ordering = (\"name\",)


class Tag(Matching):
    class Meta(Matching.Meta):
        verbose_name = \"tag\"


class Odd(Matching):
    class Meta(SomethingElse):
        verbose_name = \"odd\"
",
        ),
    ]);
    assert_eq!(a.models["Tag"].table.name(), Some("shop_tag"));
    // A Meta extending a class that is not read still refuses.
    assert_eq!(a.models["Odd"].table.name(), None);
}

// ---- second independent review ---------------------------------------------

#[test]
fn a_meta_that_inherits_options_from_a_class_not_walked_refuses_the_table() {
    // S-03: `Root.Meta` extends `CommonMeta`, which sets the label. Django
    // names these `billing_i1` and `billing_i2`.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass CommonMeta:\n    app_label = \"billing\"\n\n\nclass Root(models.Model):\n    class Meta(CommonMeta):\n        abstract = True\n\n\nclass I1(Root):\n    pass\n\n\nclass I2(Root):\n    class Meta(Root.Meta):\n        ordering = [\"id\"]\n\n\nclass Assigned(models.Model):\n    Meta = CommonMeta\n",
        ),
    ]);
    for name in ["I1", "I2", "Assigned"] {
        assert_eq!(a.models[name].table.name(), None, "{name}");
    }
}

#[test]
fn a_base_inside_the_project_that_cannot_be_resolved_refuses_the_table() {
    // S-04: a try/except import and a star import leave the base unread.
    let a = orm(&[
        (
            "core/mixins.py",
            "class Labelled:\n    class Meta:\n        app_label = \"billing\"\n",
        ),
        ("core/compat.py", "class Labelled:\n    pass\n"),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\ntry:\n    from core.mixins import Labelled\nexcept ImportError:\n    from core.compat import Labelled\n\n\nclass I4(Labelled, models.Model):\n    pass\n",
        ),
        (
            "shop/star.py",
            "from django.db import models\nfrom core.mixins import *\n\n\nclass I5(Labelled, models.Model):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["I4"].table.name(), None);
    assert_eq!(a.models["I5"].table.name(), None);
}

#[test]
fn a_base_outside_the_project_is_assumed_and_the_rule_says_so() {
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom dirtyfields import DirtyFieldsMixin\n\n\nclass Order(DirtyFieldsMixin, models.Model):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    let TableName::Derived { rule, .. } = &a.models["Order"].table else {
        panic!("derived");
    };
    assert!(rule.contains("assumes DirtyFieldsMixin"), "{rule}");
}

#[test]
fn an_option_assigned_twice_refuses_the_table() {
    // S-06: the last assignment wins at runtime; the first was read.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\nOTHER = compute()\n\n\nclass A(models.Model):\n    class Meta:\n        db_table = \"first\"\n        db_table = \"second\"\n\n\nclass B(models.Model):\n    class Meta:\n        db_table = \"first\"\n        db_table = OTHER\n\n\nclass C(models.Model):\n    class Meta:\n        app_label = \"one\"\n        app_label = \"two\"\n",
        ),
    ]);
    for name in ["A", "B", "C"] {
        assert_eq!(a.models[name].table.name(), None, "{name}");
    }
}

#[test]
fn an_apps_py_label_that_only_contains_a_literal_is_not_a_label() {
    // S-07: the R-13 rule, applied to apps.py.
    for label in [
        "LABELS[\"store\"]",
        "\"one\" if FLAG else \"two\"",
        "pick(\"store\")",
    ] {
        let apps = format!(
            "from django.apps import AppConfig\n\n\nclass ShopConfig(AppConfig):\n    name = \"shop\"\n    label = {label}\n"
        );
        let a = orm(&[
            ("shop/apps.py", apps.as_str()),
            (
                "shop/models.py",
                "from django.db import models\n\n\nclass Item(models.Model):\n    pass\n",
            ),
        ]);
        assert_eq!(a.models["Item"].table.name(), None, "label = {label}");
    }
}

#[test]
fn a_literal_holding_an_escape_is_not_read_as_a_name() {
    // S-18: escapes are not interpreted, so the text is not the table.
    let a = orm(&[(
        "shop/models.py",
        "from django.db import models\n\n\nclass E(models.Model):\n    class Meta:\n        db_table = \"ord\\x65rs\"\n",
    )]);
    assert_eq!(a.models["E"].table.name(), None);
}

#[test]
fn an_alias_is_not_read_as_the_model_whose_name_it_reuses() {
    // S-09: `Ledger as Order` makes `Order` mean Ledger. The access is not
    // drawn to `Order`; drawing it to Ledger through the alias is not
    // supported (third review, U-12).
    let a = orm(&[
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n\n\nclass Ledger(models.Model):\n    class Meta:\n        db_table = 'ledgers'\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Ledger as Order\n\n\ndef v(request):\n    return Order.objects.all()\n",
        ),
    ]);
    assert!(
        a.accesses.iter().all(|x| x.model != "Order"),
        "an access to Ledger was attributed to Order: {:?}",
        a.accesses
    );
    assert!(
        a.accesses.iter().all(|x| x.model != "Ledger"),
        "the alias is now followed; update this test and the CHANGELOG: {:?}",
        a.accesses
    );
}

#[test]
fn a_base_bound_by_a_star_import_is_read() {
    // Found measuring NetBox: its model bases inherit mixins imported with
    // `from netbox.models.features import *`. Following the star import keeps
    // those models' tables; a mixin whose Meta sets a label still refuses.
    let a = orm(&[
        (
            "core/features.py",
            "class ChangeLogged:
    pass


class Labelled:
    class Meta:
        app_label = \"billing\"
",
        ),
        (
            "core/models.py",
            "from django.db import models
from core.features import *


class Root(ChangeLogged, models.Model):
    class Meta:
        abstract = True
",
        ),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models
from core.models import Root
from core.features import *


class Order(Root):
    pass


class Bill(Labelled, models.Model):
    pass
",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    assert_eq!(a.models["Bill"].table.name(), None);
}

#[test]
fn a_base_bound_by_a_star_import_from_two_modules_is_not_read() {
    let a = orm(&[
        (
            "core/a.py",
            "class Mixin:
    pass
",
        ),
        (
            "core/b.py",
            "class Mixin:
    class Meta:
        app_label = \"billing\"
",
        ),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models
from core.a import *
from core.b import *


class Order(Mixin, models.Model):
    pass
",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), None);
}

// ── Third review ─────────────────────────────────────────────────────────

#[test]
fn a_star_module_that_binds_a_base_by_assignment_is_not_skipped() {
    // U-07: `core/b.py` binds `Mixin` by assignment; it was read as "not here",
    // and `core/a.py`'s class won although `b`'s star import comes last.
    let a = orm(&[
        ("core/a.py", "class Mixin:\n    pass\n"),
        (
            "core/c.py",
            "class Labelled:\n    class Meta:\n        app_label = \"billing\"\n",
        ),
        (
            "core/b.py",
            "from core.c import Labelled\n\nMixin = Labelled\n",
        ),
        ("core/d.py", "from extlib.mixins import Mixin\n"),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.a import *\nfrom core.b import *\n\n\nclass S1(Mixin, models.Model):\n    pass\n",
        ),
        (
            "shop/more.py",
            "from django.db import models\nfrom core.a import *\nfrom core.d import *\n\n\nclass S19(Mixin, models.Model):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["S1"].table.name(), None);
    assert_eq!(a.models["S19"].table.name(), None);
}

#[test]
fn a_base_declared_twice_is_not_read() {
    // U-08: `if …: class Base … else: class Base …`.
    let a = orm(&[
        (
            "core/bases.py",
            "import os\n\nif os.environ.get('X'):\n    class Mixin:\n        pass\nelse:\n    class Mixin:\n        class Meta:\n            app_label = \"billing\"\n",
        ),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.bases import Mixin\n\n\nclass S15(Mixin, models.Model):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["S15"].table.name(), None);
}

#[test]
fn a_base_meta_extending_object_sets_nothing() {
    // U-09: `class Meta(object):` is the Python 2 spelling of a plain Meta.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Stamped(models.Model):\n    class Meta(object):\n        abstract = True\n\n\nclass S10(Stamped):\n    pass\n",
        ),
    ]);
    assert_eq!(a.models["S10"].table.name(), Some("shop_s10"));
}

#[test]
fn a_library_base_named_model_is_an_assumption_unless_it_is_djangos() {
    // U-13: only Django's own `Model` is silent.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom extlib.orm import Model\n\n\nclass E1(Model, models.Model):\n    pass\n\n\nclass E2(models.Model):\n    pass\n",
        ),
    ]);
    let TableName::Derived { rule, .. } = &a.models["E1"].table else {
        panic!("E1: {:?}", a.models["E1"].table);
    };
    assert!(rule.contains("assumes Model"), "{rule}");
    let TableName::Derived { rule, .. } = &a.models["E2"].table else {
        panic!("E2: {:?}", a.models["E2"].table);
    };
    assert!(!rule.contains("assumes"), "{rule}");
}

#[test]
fn an_option_is_read_whatever_its_spacing_or_form() {
    // U-16 and T-010: alignment, parentheses, annotations and a chained
    // assignment all leave the value a literal; `N*"t"` does not.
    let a = orm(&[(
        "shop/models.py",
        "from django.db import models\n\n\nclass Al(models.Model):\n    class Meta:\n        db_table     = \"aligned\"\n\n\nclass P(models.Model):\n    class Meta:\n        db_table = (\n            \"paren\"\n        )\n\n\nclass An(models.Model):\n    class Meta:\n        db_table: str = \"annotated\"\n\n\nclass Ch(models.Model):\n    class Meta:\n        db_table = x = \"chained\"\n\n\nclass Op(models.Model):\n    class Meta:\n        db_table = N*\"t\"\n",
    )]);
    assert_eq!(a.models["Al"].table.name(), Some("aligned"));
    assert_eq!(a.models["P"].table.name(), Some("paren"));
    assert_eq!(a.models["An"].table.name(), Some("annotated"));
    assert_eq!(a.models["Ch"].table.name(), Some("chained"));
    assert_ne!(a.models["Op"].table.name(), Some("t"));
}

// ── Class-level `queryset` on a class-based view (issue #126) ───────

const COMPANY_MODELS: &str = r#"
from django.db import models

class Company(models.Model):
    class Meta:
        db_table = "companies"

class Contact(models.Model):
    class Meta:
        db_table = "contacts"
"#;

fn class_accesses(a: &OrmAnalysis) -> Vec<(String, String, Option<String>)> {
    let mut out: Vec<_> = a
        .accesses
        .iter()
        .filter(|s| !s.owner.is_function())
        .map(|s| {
            (
                s.handler.clone().unwrap_or_default(),
                s.model.clone(),
                s.inherited_from.as_ref().map(|f| f.class.clone()),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_class_queryset_is_an_access_by_the_class() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from rest_framework import generics
from company.models import Company

class CompanyList(generics.ListAPIView):
    queryset = Company.objects.all()
",
        ),
    ]);
    let site = a
        .accesses
        .iter()
        .find(|s| s.handler.as_deref() == Some("CompanyList"))
        .expect("the class is the accessor");
    assert_eq!(site.model, "Company");
    assert_eq!(site.kind, AccessKind::Query);
    assert_eq!(site.owner, AccessOwner::Class { line: 5 });
    assert_eq!(site.inherited_from, None);
    // The call is attributed once, to the class, not again as a module-scope
    // access that names no handler.
    assert_eq!(a.accesses.len(), 1, "{:?}", a.accesses);
}

#[test]
fn a_chained_queryset_names_its_model_and_a_wrapped_one_does_not() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r#"
from company.models import Company, Contact

class Chained:
    queryset = Company.objects.select_related("owner").all()

class Empty:
    queryset = Contact.objects.none()

class Wrapped:
    queryset = only_active(Company.objects.all())

class NotAModel:
    queryset = Ledger.objects.all()
"#,
        ),
    ]);
    assert_eq!(
        class_accesses(&a),
        vec![
            ("Chained".into(), "Company".into(), None),
            ("Empty".into(), "Contact".into(), None),
        ]
    );
}

#[test]
fn a_queryset_inherited_from_a_mixin_is_an_access_by_the_subclass() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/mixins.py",
            r"
from company.models import Company

class CompanyMixin:
    queryset = Company.objects.all()
",
        ),
        (
            "company/api.py",
            r"
from rest_framework import generics
from company.mixins import CompanyMixin

class CompanyList(CompanyMixin, generics.ListAPIView):
    pass

class CompanyDetail(CompanyList):
    pass
",
        ),
    ]);
    assert_eq!(
        class_accesses(&a),
        vec![
            (
                "CompanyDetail".into(),
                "Company".into(),
                Some("CompanyMixin".into())
            ),
            (
                "CompanyList".into(),
                "Company".into(),
                Some("CompanyMixin".into())
            ),
            ("CompanyMixin".into(), "Company".into(), None),
        ]
    );
    let inherited = a
        .accesses
        .iter()
        .find(|s| s.handler.as_deref() == Some("CompanyList"))
        .and_then(|s| s.inherited_from.clone())
        .expect("inherited");
    assert_eq!(inherited.file, "company/mixins.py");
    assert_eq!(inherited.line, 5);
}

/// DRF's `GenericAPIView` assigns `queryset = None`. A library base listed
/// before the mixin comes first in the method resolution order, and what it
/// assigns is not read here, so the mixin's queryset is not claimed.
#[test]
fn a_library_base_ahead_of_the_mixin_hides_its_queryset() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from rest_framework import generics
from company.models import Company

class CompanyMixin:
    queryset = Company.objects.all()

class CompanyList(generics.ListAPIView, CompanyMixin):
    pass
",
        ),
    ]);
    assert_eq!(
        class_accesses(&a),
        vec![("CompanyMixin".into(), "Company".into(), None)]
    );
}

/// Python looks a class attribute up in C3 order, not depth-first: with a
/// diamond, a shared base comes after every class that derives from it.
#[test]
fn inheritance_follows_the_method_resolution_order() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from company.models import Company, Contact

class Base:
    queryset = Company.objects.all()

class Left(Base):
    pass

class Right(Base):
    queryset = Contact.objects.all()

class View(Left, Right):
    pass
",
        ),
    ]);
    let view = a
        .accesses
        .iter()
        .find(|s| s.handler.as_deref() == Some("View"))
        .expect("View inherits a queryset");
    // Depth-first would find Base's Company; the MRO is View, Left, Right,
    // Base, so Right's Contact is the one Python sees.
    assert_eq!(view.model, "Contact");
}

#[test]
fn an_unreadable_queryset_stops_the_search_rather_than_skipping_it() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from company.models import Company

class Base:
    queryset = Company.objects.all()

class Middle(Base):
    queryset = build_queryset()

class View(Middle):
    pass

class Cycle(Cycle):
    pass
",
        ),
    ]);
    assert_eq!(
        class_accesses(&a),
        vec![("Base".into(), "Company".into(), None)]
    );
}

#[test]
fn the_view_class_reaches_its_table() {
    let (_, g) = graph_of(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from company.models import Company

class CompanyMixin:
    queryset = Company.objects.all()

class CompanyList(CompanyMixin):
    pass
",
        ),
    ]);
    let class = g
        .nodes()
        .find(|n| n.kind() == NodeKind::Class && n.name() == "CompanyList")
        .expect("the view is a class node");
    assert_eq!(
        class.location().map(cartograph_core::SourceLocation::line),
        Some(7)
    );
    let model = g
        .edges_from(class.id())
        .find(|e| e.kind() == EdgeKind::OrmAccess)
        .map(cartograph_core::Edge::target)
        .expect("the class accesses its model");
    let table = g
        .edges_from(model)
        .find(|e| e.kind() == EdgeKind::Queries)
        .and_then(|e| g.node(e.target()))
        .expect("the model queries its table");
    assert_eq!(table.name(), "companies");
    let evidence = g
        .edges_from(class.id())
        .find(|e| e.kind() == EdgeKind::OrmAccess)
        .map(|e| e.evidence().as_str().to_owned())
        .expect("evidence");
    assert!(
        evidence.contains("in CompanyMixin at company/api.py:5, inherited by CompanyList"),
        "{evidence}"
    );
}

#[test]
fn a_module_qualified_model_and_base_are_followed() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/mixins.py",
            r"
from company import models

class CompanyMixin:
    queryset = models.Company.objects.all()

class NotAModel:
    queryset = models.Ledger.objects.all()
",
        ),
        (
            "company/api.py",
            r"
from rest_framework import generics
from company import mixins

class CompanyList(mixins.CompanyMixin, generics.ListAPIView):
    pass
",
        ),
    ]);
    assert_eq!(
        class_accesses(&a),
        vec![
            (
                "CompanyList".into(),
                "Company".into(),
                Some("CompanyMixin".into())
            ),
            ("CompanyMixin".into(), "Company".into(), None),
        ]
    );
}

#[test]
fn an_inherited_queryset_records_the_files_it_was_read_from() {
    let analyses = analyze(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/mixins.py",
            "from company.models import Company\n\nclass CompanyMixin:\n    queryset = Company.objects.all()\n",
        ),
        (
            "company/api.py",
            "from company.mixins import CompanyMixin\n\nclass CompanyList(CompanyMixin):\n    pass\n",
        ),
    ]);
    let orm = OrmAnalysis::build(&analyses);
    let index = cartograph_resolver::ModuleIndex::build(&analyses);
    let api = index.file("company/api.py").expect("analysed");
    let mut deps = cartograph_resolver::ResolutionContext::new();
    let sites = cartograph_resolver::discover_accesses_tracked(api, &orm.models, &index, &mut deps);
    assert_eq!(sites.len(), 1, "{sites:?}");
    // Editing the mixin or the model must invalidate the view's cached result.
    assert!(deps.reads("company/mixins.py"));
    assert!(deps.reads("company/models.py"));
    assert!(deps.is_complete());
}

// Independent review of the #126 fix.

/// Python binds the last of two classes of one name, and the graph node
/// `(kind, name, file)` would merge them: neither is read.
#[test]
fn a_class_declared_twice_is_refused_as_a_view_and_as_a_base() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from company.models import Company, Contact

class V:
    queryset = Company.objects.all()

class V:
    queryset = Contact.objects.all()

class B:
    queryset = Company.objects.all()

class B:
    queryset = Contact.objects.all()

class Child(B):
    pass
",
        ),
    ]);
    assert_eq!(class_accesses(&a), vec![]);
}

/// An override the parser cannot read stops the search: the base's
/// queryset is not this class's.
#[test]
fn an_unreadable_override_hides_the_base_queryset() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from company.models import Company, Contact

class B:
    queryset = Company.objects.all()

class Conditional(B):
    if FLAG:
        queryset = Contact.objects.all()

class Guarded(B):
    try:
        queryset = Contact.objects.all()
    except Exception:
        pass

class Pair(B):
    queryset, other = Contact.objects.all(), 1

class Method(B):
    def queryset(self):
        return Contact.objects.all()

class Property(B):
    @property
    def queryset(self):
        return Contact.objects.all()
",
        ),
    ]);
    assert_eq!(
        class_accesses(&a),
        vec![("B".into(), "Company".into(), None)]
    );
}

/// A class in a function is not what a URL conf names; its call stays the
/// function's access, as it was before #126.
#[test]
fn a_nested_class_keeps_its_call_with_the_enclosing_function() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r"
from company.models import Company

def make():
    class V:
        queryset = Company.objects.all()
    return V
",
        ),
    ]);
    assert_eq!(class_accesses(&a), vec![]);
    let site = a.accesses.first().expect("the function's access");
    assert_eq!(site.handler.as_deref(), Some("make"));
    assert!(site.owner.is_function());
}

#[test]
fn a_value_naming_two_models_names_neither() {
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        (
            "company/api.py",
            r#"
from company.models import Company, Contact

class Either:
    queryset = Company.objects.all() if FLAG else Contact.objects.all()

class Or:
    queryset = Company.objects.none() or Contact.objects.all()

class Prefetched:
    queryset = Company.objects.prefetch_related(
        Prefetch("contacts", queryset=Contact.objects.all())
    )

class Chained:
    queryset = (
        Company.objects.all()
        .order_by("name")
        .prefetch_related(Prefetch("contacts", queryset=Contact.objects.all()))
    )
"#,
        ),
    ]);
    // A manager call in an argument of the first one does not count.
    assert_eq!(
        class_accesses(&a),
        vec![
            ("Chained".into(), "Company".into(), None),
            ("Prefetched".into(), "Company".into(), None),
        ]
    );
}

/// A ladder of diamonds: without memoising each class's order, the work
/// doubles per level.
#[test]
fn a_ladder_of_diamonds_is_linear_not_exponential() {
    use std::fmt::Write as _;
    let mut source = String::from(
        "from company.models import Company\n\nclass A0:\n    queryset = Company.objects.all()\n\nclass B0:\n    pass\n",
    );
    for i in 1..=22 {
        let p = i - 1;
        writeln!(
            source,
            "\nclass A{i}(A{p}, B{p}):\n    pass\n\nclass B{i}(A{p}, B{p}):\n    pass"
        )
        .expect("writing to a String cannot fail");
    }
    let started = std::time::Instant::now();
    let a = orm(&[
        ("company/models.py", COMPANY_MODELS),
        ("company/api.py", &source),
    ]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(
        a.accesses
            .iter()
            .any(|s| s.handler.as_deref() == Some("A22") && s.model == "Company")
    );
}

// ── A class or function declared inside the calling function ────────
//
// Python makes a name bound anywhere in a function local to all of it, and
// visible to the functions nested in it. M08's one false positive (PostHog
// `products/batch_exports/backend/tests/temporal/destinations/workflows/
// test_utils.py:29`, recorded as FW-12) was a test that declared
// `class Element: pass` inside a function and constructed it: the access was
// attributed to PostHog's `Element` model, because a nested declaration is not
// a module-scope binding and the name fell through to the permissive branch.

/// (handler, expression) of every access the analysis attributes.
fn accesses(files: &[(&str, &str)]) -> Vec<(Option<String>, String)> {
    orm(files)
        .accesses
        .into_iter()
        .map(|a| (a.handler, a.expression))
        .collect()
}

#[test]
fn a_class_declared_in_the_calling_function_is_not_the_model() {
    // The PostHog shape: no import binds the name.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_utils.py",
            "def test_export():\n    class Invoice:\n        pass\n    return Invoice()\n",
        ),
    ];
    assert!(
        orm(&files).models.contains_key("Invoice"),
        "the model was discovered"
    );
    assert_eq!(
        accesses(&files),
        vec![],
        "`Invoice()` builds the local class"
    );
}

#[test]
fn a_class_declared_in_the_calling_function_wins_over_an_import() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_utils.py",
            "from api.models import Invoice\n\ndef test_export():\n    class Invoice:\n        pass\n    return Invoice()\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn a_function_declared_in_the_calling_function_is_not_the_model() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_utils.py",
            "def test_export():\n    def Invoice(**kw):\n        return kw\n    return Invoice(number=1)\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn a_class_declared_in_a_test_method_is_not_the_model() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_export.py",
            "class TestExport:\n    def test_a(self):\n        class Invoice:\n            pass\n        return Invoice()\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn a_class_declared_in_an_outer_function_shadows_in_a_nested_one() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_utils.py",
            "def outer():\n    class Invoice:\n        pass\n    def inner():\n        return Invoice()\n    return inner\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn a_class_declared_in_another_function_does_not_hide_the_model_here() {
    // Shadowing is per function, not per file: `real` still uses the model.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_utils.py",
            "from api.models import Invoice\n\ndef fake():\n    class Invoice:\n        pass\n    return Invoice()\n\ndef real():\n    return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(Some("real".to_owned()), "Invoice.objects.all".to_owned())]
    );
}

#[test]
fn a_class_nested_in_a_class_body_does_not_shadow_the_function() {
    // `class Invoice` inside `Holder` binds `Holder.Invoice`; in `build` the
    // name is still the imported model.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_utils.py",
            "from api.models import Invoice\n\ndef build():\n    class Holder:\n        class Invoice:\n            pass\n    return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(Some("build".to_owned()), "Invoice.objects.all".to_owned())]
    );
}

#[test]
fn a_class_declared_in_a_same_named_method_elsewhere_does_not_hide_the_model() {
    // Two test classes each with a `setup`: the local class lives in the
    // first, and the second still uses the model. Scope names alone cannot
    // tell them apart; where the declaration sits can.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_export.py",
            "from api.models import Invoice\n\nclass TestOne:\n    def setup(self):\n        class Invoice:\n            pass\n        return Invoice()\n\nclass TestTwo:\n    def setup(self):\n        return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(Some("setup".to_owned()), "Invoice.objects.all".to_owned())]
    );
}
// ---- issue #161: `Meta.abstract` and `Meta.proxy` are read by value --------

/// The reason a model's table was left unresolved, or a panic naming what it
/// was instead.
fn unresolved_reason(a: &OrmAnalysis, name: &str) -> String {
    match &a.models[name].table {
        TableName::Unresolved { reason } => reason.clone(),
        other => panic!("{name}: expected an unresolved table, got {other:?}"),
    }
}

#[test]
fn a_model_whose_meta_says_abstract_false_gets_its_default_table_and_edges() {
    // InvenTree `users/models.py:92`: `ApiToken`'s own `Meta` says
    // `abstract = False`. It was refused as abstract, and its table and every
    // access to it were missed.
    let files = [
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Token(models.Model):\n    key = models.CharField(max_length=40)\n\n    class Meta:\n        abstract = False\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Token\n\n\ndef list_tokens(request):\n    return Token.objects.all()\n",
        ),
    ];
    let a = orm(&files);
    assert_eq!(a.models["Token"].table.name(), Some("shop_token"));
    assert!(matches!(a.models["Token"].table, TableName::Derived { .. }));

    let (_, graph) = graph_of(&files);
    let tables: Vec<&str> = graph
        .nodes()
        .filter(|n| n.kind() == NodeKind::Table)
        .map(cartograph_core::Node::name)
        .collect();
    assert_eq!(tables, ["shop_token"]);
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::OrmAccess)
            .count(),
        1,
        "list_tokens reaches the model"
    );
}

#[test]
fn a_model_whose_meta_says_proxy_false_gets_its_default_table() {
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        proxy = False\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
}

#[test]
fn only_a_literal_true_makes_a_model_abstract_or_a_proxy() {
    for (flag, value) in [
        ("abstract", "True"),
        ("abstract", "(True)"),
        ("proxy", "True"),
    ] {
        let source = format!(
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        {flag} = {value}\n"
        );
        let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", &source)]);
        let reason = unresolved_reason(&a, "Order");
        assert!(
            reason.contains(&format!("Meta declares `{flag} = True`")),
            "{flag} = {value}: {reason}"
        );
    }
    // An annotation does not change the value.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        abstract: bool = True\n\n\nclass Line(models.Model):\n    class Meta:\n        abstract: bool = False\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), None);
    assert_eq!(a.models["Line"].table.name(), Some("shop_line"));
}

#[test]
fn an_abstract_or_proxy_value_that_is_not_a_literal_boolean_is_refused_as_unknown() {
    // Neither abstract nor concrete: the value is not known, so the table is
    // refused with a reason that says so rather than one claiming abstract.
    for (flag, value) in [
        ("abstract", "settings.ABSTRACT_TOKENS"),
        ("abstract", "CONCRETE"),
        ("abstract", "bool(1)"),
        ("abstract", "not CONCRETE"),
        ("abstract", "True if CONCRETE else False"),
        ("abstract", "1"),
        ("abstract", "0"),
        ("abstract", "\"True\""),
        ("abstract", "True,"),
        ("abstract", "None"),
        ("proxy", "PROXY"),
        ("proxy", "False or PROXY"),
    ] {
        let source = format!(
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        {flag} = {value}\n"
        );
        let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", &source)]);
        let reason = unresolved_reason(&a, "Order");
        assert!(
            reason.contains(&format!("Meta.{flag} is not a literal `True` or `False`")),
            "{flag} = {value}: {reason}"
        );
    }
}

#[test]
fn an_abstract_option_assigned_twice_is_refused() {
    // Which assignment Django sees depends on control flow, even when both
    // say `False`.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        abstract = False\n        abstract = True\n\n\nclass Line(models.Model):\n    class Meta:\n        abstract = False\n        abstract = False\n",
        ),
    ]);
    for name in ["Order", "Line"] {
        let reason = unresolved_reason(&a, name);
        assert!(
            reason.contains("Meta.abstract is assigned more than once"),
            "{name}: {reason}"
        );
    }
}

#[test]
fn abstract_is_not_inherited_from_a_base_meta() {
    // Django resets `abstract` to `False` on an abstract base's `Meta` once
    // the base is built, so neither a subclass without a `Meta` nor one whose
    // `Meta` extends the base's is abstract unless it says `abstract = True`
    // itself.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models


class Stamped(models.Model):
    class Meta:
        abstract = True
        ordering = (\"id\",)


class Plain(Stamped):
    pass


class Extended(Stamped):
    class Meta(Stamped.Meta):
        verbose_name = \"extended\"


class StillAbstract(Stamped):
    class Meta(Stamped.Meta):
        abstract = True


class SaysConcrete(Stamped):
    class Meta(Stamped.Meta):
        abstract = False


class Leaf(StillAbstract):
    pass
",
        ),
    ]);
    assert_eq!(a.models["Plain"].table.name(), Some("shop_plain"));
    assert_eq!(a.models["Extended"].table.name(), Some("shop_extended"));
    assert_eq!(
        a.models["SaysConcrete"].table.name(),
        Some("shop_saysconcrete")
    );
    assert_eq!(a.models["Leaf"].table.name(), Some("shop_leaf"));
    assert_eq!(a.models["Stamped"].table.name(), None);
    assert_eq!(a.models["StillAbstract"].table.name(), None);
}

#[test]
fn abstract_false_does_not_unlock_a_table_whose_options_are_inherited() {
    // `abstract = False` makes the model concrete; it says nothing about the
    // table options a `Meta` brings in from a class this analysis does not
    // walk, nor about a base that sets `app_label`. Both still refuse.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models


class CommonMeta:
    abstract = True


class Labelled(models.Model):
    class Meta:
        abstract = True
        app_label = \"billing\"


class Mixed(models.Model):
    class Meta(CommonMeta):
        abstract = False


class FromMixin(models.Model):
    class Meta(CommonMeta):
        ordering = [\"id\"]


class Child(Labelled):
    class Meta(Labelled.Meta):
        abstract = False
",
        ),
    ]);
    for name in ["Mixed", "FromMixin", "Child"] {
        let reason = unresolved_reason(&a, name);
        assert!(reason.contains("inherited"), "{name}: {reason}");
    }
}

#[test]
fn an_abstract_or_proxy_option_bound_in_a_form_not_read_is_refused_as_unknown() {
    // Review of #161: these bindings left no declaration, so the option read
    // as unset and a table was derived for what may be an abstract model.
    for (label, meta_body) in [
        ("if", "if ABSTRACT:\n            abstract = True"),
        (
            "try",
            "try:\n            abstract = compute()\n        except Exception:\n            abstract = True",
        ),
        ("tuple target", "abstract, ordering = True, [\"id\"]"),
        ("list target", "[proxy, ordering] = [True, [\"id\"]]"),
        ("walrus", "(abstract := True)"),
        ("augmented", "abstract |= ABSTRACT"),
        ("if with proxy", "if PROXY:\n            proxy = True"),
    ] {
        let source = format!(
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        {meta_body}\n"
        );
        let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", &source)]);
        let reason = unresolved_reason(&a, "Order");
        assert!(
            reason.contains("is bound conditionally or in a form not read")
                || reason.contains("is assigned more than once"),
            "{label}: {reason}"
        );
    }
    // A field or a method's local of that name is still not the option.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    if FLAG:\n        abstract = models.BooleanField()\n\n    def save(self):\n        abstract, proxy = True, True\n        (abstract := True)\n\n    class Meta:\n        ordering = [\"id\"]\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
}

/// The ways a class body binds a name other than by one plain assignment.
/// `NAME` stands for the name.
const UNREAD_BINDINGS: [(&str, &str); 18] = [
    ("augmented", "NAME = 'a'\n    NAME += '_x'"),
    ("tuple", "NAME, other = 'a', 1"),
    ("list", "[NAME, other] = 'a', 1"),
    ("starred", "other, *NAME = 'a', 'b'"),
    ("tuple after", "NAME = 'a'\n    NAME, other = 'b', 1"),
    ("walrus", "(NAME := 'a')"),
    ("chained", "other = NAME = 'a'"),
    ("if", "if DEBUG:\n        NAME = 'a'"),
    ("if after", "NAME = 'a'\n    if DEBUG:\n        NAME = 'b'"),
    (
        "try",
        "try:\n        NAME = 'a'\n    except E:\n        pass",
    ),
    ("with", "with ctx():\n        NAME = 'a'"),
    ("with target", "with ctx() as NAME:\n        pass"),
    ("for target", "for NAME in ('a', 'b'):\n        pass"),
    ("del", "NAME = 'a'\n    del NAME"),
    ("del of two", "NAME = other = 'a'\n    del (other, NAME)"),
    ("import", "from names import TABLE as NAME"),
    ("annotation alone", "NAME: str"),
    ("def after", "NAME = 'a'\n    def NAME(self): ..."),
];

#[test]
fn a_table_option_not_given_by_one_plain_assignment_is_refused() {
    let indented = |body: &str| body.replace('\n', "\n    ");
    for (label, binding) in UNREAD_BINDINGS {
        for option in ["db_table", "app_label"] {
            let body = indented(&binding.replace("NAME", option));
            let source = format!(
                "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        {body}\n"
            );
            let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", &source)]);
            let reason = unresolved_reason(&a, "Order");
            assert!(reason.contains(option), "{option}, {label}: {reason}");
        }
        let body = binding.replace("NAME", "__tablename__");
        let source = format!(
            "from sqlalchemy.orm import DeclarativeBase\n\n\nclass Base(DeclarativeBase):\n    pass\n\n\nclass Order(Base):\n    {body}\n"
        );
        let a = orm(&[("shop/models.py", &source)]);
        let reason = unresolved_reason(&a, "Order");
        assert!(reason.contains("__tablename__ is"), "{label}: {reason}");
    }
}

#[test]
fn an_app_label_not_given_by_one_plain_assignment_is_refused() {
    let models = "from django.db import models\n\n\nclass Order(models.Model):\n    pass\n";
    for (label, binding) in UNREAD_BINDINGS {
        for option in ["label", "name"] {
            let body = binding.replace("NAME", option).replace("'a'", "'shop'");
            let apps = format!(
                "from django.apps import AppConfig\n\n\nclass ShopConfig(AppConfig):\n    {body}\n"
            );
            let a = orm(&[("shop/apps.py", &apps), ("shop/models.py", models)]);
            let reason = unresolved_reason(&a, "Order");
            assert!(reason.contains("apps.py"), "{option}, {label}: {reason}");
        }
    }
}

#[test]
fn what_does_not_bind_a_table_option_in_its_class_body_leaves_the_table() {
    // Functions, nested classes, lambdas and comprehensions have scopes of
    // their own, `del x.db_table` deletes no name, and a block for the type
    // checker does not run.
    let body = "def save(self, NAME='x', *args):
        NAME, other = 'y', 1
        for NAME in (): pass
        del NAME
    class Inner:
        NAME = 'inner'
        if DEBUG: NAME = 'z'
    pick = lambda: (NAME := 1)
    names = [NAME for NAME in range(3)]
    del pick.NAME, names[NAME]
    if TYPE_CHECKING:
        NAME: str
    if typing.TYPE_CHECKING:
        NAME = 'checker'";
    let head = "import typing\nfrom typing import TYPE_CHECKING\n";
    let meta = body.replace("NAME", "db_table").replace('\n', "\n    ");
    let django = format!(
        "{head}from django.db import models\n\n\nclass Order(models.Model):\n    {}\n    class Meta:\n        db_table = 'orders'\n        {meta}\n\n\nclass Line(models.Model):\n    class Meta:\n        {meta}\n",
        body.replace("NAME", "db_table"),
    );
    let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", &django)]);
    assert_eq!(a.models["Order"].table.name(), Some("orders"));
    assert_eq!(a.models["Line"].table.name(), Some("shop_line"));

    let sqlalchemy = format!(
        "{head}from sqlalchemy.orm import DeclarativeBase\n\n\nclass Base(DeclarativeBase):\n    pass\n\n\nclass Order(Base):\n    __tablename__ = 'orders'\n    {}\n",
        body.replace("NAME", "__tablename__"),
    );
    let a = orm(&[("shop/models.py", &sqlalchemy)]);
    assert_eq!(a.models["Order"].table.name(), Some("orders"));
}

#[test]
fn a_block_guarded_by_a_name_that_is_not_typings_may_run() {
    let source = "from settings import TYPE_CHECKING\nfrom django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n        if TYPE_CHECKING:\n            db_table = 'other'\n";
    let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", source)]);
    let reason = unresolved_reason(&a, "Order");
    assert!(reason.contains("assigned more than once"), "{reason}");
}

#[test]
fn a_conditional_option_in_an_abstract_base_refuses_the_subclass() {
    let source = "from django.db import models\n\n\nclass Root(models.Model):\n    class Meta:\n        abstract = True\n        if BILLING:\n            app_label = 'billing'\n\n\nclass Order(Root):\n    pass\n";
    let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", source)]);
    let reason = unresolved_reason(&a, "Order");
    assert!(reason.contains("inherited"), "{reason}");
}

#[test]
fn a_table_option_in_a_meta_that_may_not_be_the_models_is_refused() {
    let table = |body: &str| {
        let source = format!(
            "from typing import TYPE_CHECKING\nfrom django.db import models\n\n\nclass Order(models.Model):\n{body}"
        );
        let a = orm(&[("shop/apps.py", SHOP_APPS), ("shop/models.py", &source)]);
        a.models["Order"].table.clone()
    };
    for body in [
        "    if DEBUG:\n        class Meta:\n            db_table = 'debug'\n",
        "    if DEBUG:\n        class Meta:\n            app_label = 'debug'\n",
        "    if DEBUG:\n        Meta = Other\n",
        "    class Meta:\n        db_table = 'a'\n    class Meta:\n        ordering = ['id']\n",
        "    class Meta:\n        db_table = 'a'\n    Meta = Other\n",
        "    if TYPE_CHECKING:\n        pass\n    elif DEBUG:\n        pass\n    else:\n        class Meta:\n            db_table = 'a'\n",
    ] {
        assert_eq!(table(body).name(), None, "{body}");
    }
    // Neither says anything of the table, and the last always runs.
    for (body, name) in [
        (
            "    if DEBUG:\n        class Meta:\n            ordering = ['id']\n",
            "shop_order",
        ),
        (
            "    if TYPE_CHECKING:\n        class Meta: ...\n    else:\n        class Meta:\n            db_table = 'orders'\n",
            "orders",
        ),
    ] {
        assert_eq!(table(body).name(), Some(name), "{body}");
    }
}

#[test]
fn proxy_inherited_from_an_abstract_base_meta_refuses_the_table() {
    // Django resets `abstract` on an abstract base's `Meta` but not `proxy`,
    // so a subclass with no `Meta`, or with `class Meta(Base.Meta)`, inherits
    // it.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models


class Proxied(models.Model):
    class Meta:
        abstract = True
        proxy = True


class NoMeta(Proxied):
    pass


class Extends(Proxied):
    class Meta(Proxied.Meta):
        ordering = [\"id\"]


class NotProxied(models.Model):
    class Meta:
        abstract = True
        proxy = False


class Plain(NotProxied):
    pass


class PlainExtends(NotProxied):
    class Meta(NotProxied.Meta):
        ordering = [\"id\"]
",
        ),
    ]);
    for name in ["NoMeta", "Extends"] {
        let reason = unresolved_reason(&a, name);
        assert!(reason.contains("inherited"), "{name}: {reason}");
    }
    assert_eq!(a.models["Plain"].table.name(), Some("shop_plain"));
    assert_eq!(
        a.models["PlainExtends"].table.name(),
        Some("shop_plainextends")
    );
}

// ── A name rebound inside the calling function (#167) ───────────────
//
// The same scoping rule as above, for the other ways Python binds a name. A
// Django migration test rebinds the model's name to the historical model:
// InvenTree `build/test_migrations.py:16` assigns
// `Part = self.old_state.apps.get_model('part', 'part')` and then calls
// `Part.objects.create(...)`. That is not the current `Part` class, so the
// access cannot be credited to it, whatever the file imports.

const MIGRATION_TEST: &str = "from api.models import Invoice

class TestInvoiceMigration(MigratorTestCase):
    def prepare(self):
        Invoice = self.old_state.apps.get_model('api', 'invoice')
        Invoice.objects.create(number=1)

    def test_current(self):
        return Invoice.objects.all()
";

#[test]
fn a_model_name_rebound_by_get_model_in_a_test_is_not_the_model() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        ("api/test_migrations.py", MIGRATION_TEST),
    ];
    assert!(
        orm(&files).models.contains_key("Invoice"),
        "the model was discovered"
    );
    // `prepare` uses the historical model; `test_current` still uses the
    // imported one, so a binding in one function does not shadow another.
    assert_eq!(
        accesses(&files),
        vec![(
            Some("test_current".to_owned()),
            "Invoice.objects.all".to_owned()
        )]
    );
}

#[test]
fn a_model_name_rebound_by_get_model_in_run_python_is_not_the_model() {
    // A migration's RunPython function imports nothing: the name would fall
    // through to the permissive not-bound branch.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/migrations/0002_backfill.py",
            "def forwards(apps, schema_editor):\n    Invoice = apps.get_model(\"api\", \"Invoice\")\n    for invoice in Invoice.objects.filter(number=None):\n        invoice.save()\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn a_rebinding_shadows_the_whole_function_not_only_what_follows_it() {
    // Python makes the name local to all of the function: the first call
    // raises UnboundLocalError rather than reaching the import.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_x.py",
            "from api.models import Invoice\n\ndef test_x(apps):\n    Invoice.objects.all()\n    Invoice = apps.get_model('api', 'invoice')\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn a_rebinding_in_an_outer_function_shadows_in_a_nested_one_but_not_back() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_x.py",
            "from api.models import Invoice\n\ndef outer(apps):\n    Invoice = apps.get_model('api', 'invoice')\n    def inner():\n        return Invoice.objects.all()\n    return inner\n\ndef other(apps):\n    def inner2():\n        Invoice = apps.get_model('api', 'invoice')\n        return Invoice\n    return Invoice.objects.count()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(Some("other".to_owned()), "Invoice.objects.count".to_owned())]
    );
}

#[test]
fn an_attribute_or_another_name_assigned_does_not_shadow_the_model() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_x.py",
            "from api.models import Invoice\n\nclass T:\n    def test_x(self, apps):\n        self.Invoice = apps.get_model('api', 'invoice')\n        Model = apps.get_model('api', 'invoice')\n        Model.objects.all()\n        return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(Some("test_x".to_owned()), "Invoice.objects.all".to_owned())]
    );
}

#[test]
fn a_tuple_or_augmented_rebinding_in_a_function_shadows_the_model() {
    for body in [
        "    Invoice, Receipt = get_models(apps)\n",
        "    (Other, [*Invoice]) = get_models(apps)\n",
        "    Invoice += 1\n",
        "    Invoice: type = apps.get_model('api', 'invoice')\n",
        "    for Invoice in get_models(apps):\n        pass\n",
        "    with historical(apps) as Invoice:\n        pass\n",
        "    if (Invoice := apps.get_model('api', 'invoice')):\n        pass\n",
        "    try:\n        pass\n    except Exception as Invoice:\n        pass\n",
    ] {
        let source = format!(
            "from api.models import Invoice, Receipt\n\ndef test_x(apps):\n{body}    Invoice.objects.all()\n    return Receipt.objects.all()\n"
        );
        let files = [
            ("api/models.py", DJANGO_MODELS),
            ("api/tests/test_x.py", source.as_str()),
        ];
        let found = accesses(&files);
        assert!(
            !found.iter().any(|(_, e)| e == "Invoice.objects.all"),
            "rebound by {body:?}: {found:?}"
        );
        // The same function's other model is still credited, unless the
        // statement rebound it too.
        let rebinds_receipt = body.contains("Receipt");
        assert_eq!(
            found.iter().any(|(_, e)| e == "Receipt.objects.all"),
            !rebinds_receipt,
            "{body:?}: {found:?}"
        );
    }
}

#[test]
fn a_parameter_named_like_the_model_shadows_it() {
    for signature in [
        "Invoice",
        "Invoice=None",
        "Invoice: type",
        "Invoice: type = None",
        "*Invoice",
        "**Invoice",
        "self, *, Invoice",
    ] {
        let source = format!(
            "from api.models import Invoice\n\ndef f({signature}):\n    return Invoice.objects.all()\n\ndef g():\n    return Invoice.objects.count()\n"
        );
        let files = [
            ("api/models.py", DJANGO_MODELS),
            ("api/tests/test_x.py", source.as_str()),
        ];
        assert_eq!(
            accesses(&files),
            vec![(Some("g".to_owned()), "Invoice.objects.count".to_owned())],
            "parameter {signature:?}"
        );
    }
}

#[test]
fn a_tuple_rebinding_at_module_scope_disqualifies_the_file() {
    // As a plain module-scope assignment already does: the analysis cannot
    // tell which binding a call site sees.
    for statement in [
        "Invoice, Receipt = get_models()\n",
        "for Invoice in get_models():\n    pass\n",
        "with historical() as Invoice:\n    pass\n",
    ] {
        let source = format!(
            "from api.models import Invoice\n\n{statement}\ndef f():\n    return Invoice.objects.all()\n"
        );
        let files = [
            ("api/models.py", DJANGO_MODELS),
            ("api/tests/test_x.py", source.as_str()),
        ];
        assert_eq!(accesses(&files), vec![], "{statement:?}");
    }
}

#[test]
fn a_global_rebinding_in_a_function_disqualifies_the_file() {
    // `global` makes the assignment rebind the module's name, which every
    // function in the file sees.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_x.py",
            "from api.models import Invoice\n\ndef setup_module(apps):\n    global Invoice\n    Invoice = apps.get_model('api', 'invoice')\n\ndef test_x():\n    return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
}

#[test]
fn an_import_of_the_model_inside_a_function_still_resolves_to_it() {
    // A local import binds the name too, but to the model itself; it is
    // resolved through the file's imports as before, not treated as a
    // rebinding.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/views.py",
            "def list_invoices():\n    from api.models import Invoice\n    return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(
            Some("list_invoices".to_owned()),
            "Invoice.objects.all".to_owned()
        )]
    );
}

#[test]
fn a_comprehension_variable_does_not_shadow_the_function() {
    // A comprehension's loop variable is local to the comprehension.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/views.py",
            "from api.models import Invoice\n\ndef f(xs):\n    names = [Invoice for Invoice in xs]\n    return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![(Some("f".to_owned()), "Invoice.objects.all".to_owned())]
    );
}

#[test]
fn a_class_body_binding_in_a_function_shadows_neither_the_function_nor_the_file() {
    // A class body's names are attributes of the class: `h` and `q` both see
    // the imported model.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/tests/test_x.py",
            "from api.models import Invoice\n\ndef h():\n    class K:\n        Invoice, z = 1, 2\n    return Invoice.objects.filter()\n\ndef q():\n    return Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![
            (Some("h".to_owned()), "Invoice.objects.filter".to_owned()),
            (Some("q".to_owned()), "Invoice.objects.all".to_owned()),
        ]
    );
}

#[test]
fn a_class_body_loop_target_shadows_neither_its_methods_nor_the_file() {
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/admin.py",
            "from api.models import Invoice\n\nclass Admin:\n    for Invoice in range(2):\n        pass\n    def get(self):\n        return Invoice.objects.all()\n\ndef q():\n    return Invoice.objects.count()\n",
        ),
    ];
    assert_eq!(
        accesses(&files),
        vec![
            (Some("get".to_owned()), "Invoice.objects.all".to_owned()),
            (Some("q".to_owned()), "Invoice.objects.count".to_owned()),
        ]
    );
}

#[test]
fn a_class_body_binding_shadows_the_class_bodys_own_queryset() {
    // The one place a class-body binding is seen: the body's own statements.
    let files = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/views.py",
            "from api.models import Invoice\n\nclass InvoiceList(ListAPIView):\n    Invoice, other = load()\n    queryset = Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(accesses(&files), vec![]);
    // Positive control: without the binding the queryset is the model's.
    let unbound = [
        ("api/models.py", DJANGO_MODELS),
        (
            "api/views.py",
            "from api.models import Invoice\n\nclass InvoiceList(ListAPIView):\n    queryset = Invoice.objects.all()\n",
        ),
    ];
    assert_eq!(accesses(&unbound).len(), 1, "{:?}", accesses(&unbound));
}

#[test]
fn a_parameter_named_like_a_sqlalchemy_model_is_not_the_model() {
    // Issue #178, verbatim: `render(Order)` constructs whatever it is given.
    const REPRO: &str = "from sqlalchemy.orm import DeclarativeBase
class Base(DeclarativeBase): pass
class Order(Base):
    __tablename__ = 'orders'
def render(Order):
    return Order()
";
    let files = [("api.py", REPRO)];
    let a = orm(&files);
    assert_eq!(
        a.models.get("Order").and_then(|m| m.table.name()),
        Some("orders"),
        "the model and its table are kept"
    );
    assert_eq!(accesses(&files), vec![], "no access from `render`");
    let (_, graph) = graph_of(&files);
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::Queries)
            .count(),
        1,
        "Order -> orders"
    );
    assert_eq!(
        graph
            .edges()
            .filter(|e| e.kind() == EdgeKind::OrmAccess)
            .count(),
        0
    );

    // Positive control: a sibling without the parameter still constructs the
    // model.
    let with_sibling = format!("{REPRO}def make():\n    return Order()\n");
    let files = [("api.py", with_sibling.as_str())];
    assert_eq!(
        accesses(&files),
        vec![(Some("make".to_owned()), "Order".to_owned())]
    );
}

// ---- issue #162: a class whose base is outside the analysed tree ----------

/// The possible models a run reported, by name, with the reason each was left
/// unresolved.
fn candidates(a: &OrmAnalysis) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = a
        .unresolved_candidates
        .iter()
        .map(|m| match &m.table {
            TableName::Unresolved { reason } => (m.name.clone(), reason.clone()),
            other => panic!(
                "{}: a candidate's table is never resolved, got {other:?}",
                m.name
            ),
        })
        .collect();
    out.sort();
    out
}

fn candidate_names(a: &OrmAnalysis) -> Vec<String> {
    candidates(a).into_iter().map(|(name, _)| name).collect()
}

const AUDIT_MODELS: &str = "from django.db import models
from auditlog.models import AbstractLogEntry


class AuditLogEntry(AbstractLogEntry):
    note = models.TextField()
";

const AUDIT_VIEWS: &str = "from rest_framework import generics

from audit.models import AuditLogEntry


def list_entries(request):
    return AuditLogEntry.objects.all()


class EntryList(generics.ListAPIView):
    queryset = AuditLogEntry.objects.all()
";

#[test]
fn a_model_whose_base_is_outside_the_tree_is_reported_with_the_base_not_silently_dropped() {
    // InvenTree `audit/models.py:322`: `AuditLogEntry(AbstractLogEntry)`,
    // from django-auditlog, was in neither `models` nor `ambiguous`.
    let files = [
        ("audit/models.py", AUDIT_MODELS),
        ("audit/views.py", AUDIT_VIEWS),
    ];
    let a = orm(&files);
    assert!(
        !a.models.contains_key("AuditLogEntry"),
        "not proven a model"
    );
    assert!(a.ambiguous.is_empty());
    let [candidate] = a.unresolved_candidates.as_slice() else {
        panic!("one candidate expected: {:?}", a.unresolved_candidates);
    };
    assert_eq!(candidate.name, "AuditLogEntry");
    assert_eq!(candidate.base, "AbstractLogEntry");
    assert_eq!(candidate.flavor, OrmFlavor::Django);
    assert_eq!(candidate.file, "audit/models.py");
    assert_eq!(candidate.span.start_line, 5);
    assert_eq!(
        candidate.table.explain(),
        "table not resolved: base `AbstractLogEntry` (imported from `auditlog.models`) is not \
         in the analysed tree, so whether the class is a model, and its table, are unknown"
    );

    // Its accesses are not ORM accesses: no table, and no model, is known.
    assert!(a.accesses.is_empty(), "{:?}", a.accesses);
    let (edges, graph) = graph_of(&files);
    assert_eq!(edges, 0);
    assert_eq!(graph.node_count(), 0, "no model or table node is drawn");
}

#[test]
fn only_a_class_that_speaks_djangos_model_vocabulary_is_a_candidate() {
    // Every class below has a base outside the tree, and none says anything
    // only a Django model says. Reporting them would bury the one that does.
    let a = orm(&[
        (
            "shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    pass\n",
        ),
        (
            "shop/forms.py",
            "from django import forms\n\n\nclass OrderForm(forms.Form):\n    name = forms.CharField()\n\n\nclass OrderModelForm(forms.ModelForm):\n    class Meta:\n        model = None\n        fields = ['name']\n",
        ),
        (
            "shop/serializers.py",
            "from rest_framework import serializers\n\nfrom shop.models import Order\n\n\nclass OrderSerializer(serializers.ModelSerializer):\n    name = serializers.CharField()\n\n    class Meta:\n        model = Order\n        fields = '__all__'\n        read_only_fields = ['id']\n",
        ),
        (
            "shop/filters.py",
            "import django_filters\n\nfrom shop.models import Order\n\n\nclass OrderFilter(django_filters.FilterSet):\n    class Meta:\n        model = Order\n        fields = ['name']\n",
        ),
        (
            "shop/factories.py",
            "import factory\n\nfrom shop.models import Order\n\n\nclass OrderFactory(factory.django.DjangoModelFactory):\n    name = factory.Faker('name')\n\n    class Meta:\n        model = Order\n        abstract = True\n        django_get_or_create = ('name',)\n",
        ),
        (
            "shop/types.py",
            "import enum\nfrom dataclasses import dataclass\nfrom enum import Enum\n\nfrom django.db import models\n\n\nclass Color(Enum):\n    RED = 1\n\n\nclass Size(enum.IntEnum):\n    SMALL = 1\n\n\nclass Kind(models.TextChoices):\n    A = 'a'\n\n\nclass OrderError(Exception):\n    pass\n\n\n@dataclass\nclass Line:\n    qty: int = 0\n\n\nclass Stamped:\n    created = models.DateTimeField()\n\n\nclass Old(object):\n    created = models.DateTimeField()\n",
        ),
        (
            "shop/documents.py",
            "from mongoengine import Document, StringField\n\n\nclass Note(Document):\n    text = StringField()\n\n\ndef notes():\n    return Note.objects.all()\n",
        ),
        (
            "shop/tests.py",
            "from django.test import TestCase\n\n\nclass OrderTests(TestCase):\n    fixtures = ['orders']\n\n    def test_list(self):\n        pass\n",
        ),
        (
            "shop/managers.py",
            "from django.db import models\n\n\nclass OrderManager(models.Manager):\n    pass\n",
        ),
    ]);
    assert_eq!(candidate_names(&a), Vec::<String>::new());
    assert_eq!(a.models.len(), 1, "only Order is a model");
}

#[test]
fn a_class_with_model_fields_or_model_meta_options_and_an_outside_base_is_a_candidate() {
    let a = orm(&[(
        "shop/models.py",
        "from django.db import models
from django.db.models import ForeignKey, CASCADE
from django.contrib.postgres.fields import ArrayField
from django.contrib.sessions.base_session import AbstractBaseSession
from mptt.models import MPTTModel
from taggit.models import TaggedItemBase
import polymorphic.models as poly


class Category(MPTTModel):
    parent = models.ForeignKey('self', null=True, on_delete=models.CASCADE)


class Tagged(TaggedItemBase):
    content_object = ForeignKey('Category', on_delete=CASCADE)


class Labels(poly.PolymorphicModel):
    names = ArrayField(models.CharField(max_length=10))


class Session(AbstractBaseSession):
    account = models.IntegerField()


class Unmanaged(MPTTModel):
    class Meta:
        managed = False


class Proxied(TaggedItemBase):
    class Meta:
        proxy = True


class Named(TaggedItemBase):
    class Meta:
        db_table = \"named\"
",
    )]);
    assert_eq!(
        candidate_names(&a),
        [
            "Category",
            "Labels",
            "Named",
            "Proxied",
            "Session",
            "Tagged",
            "Unmanaged"
        ]
    );
    let reasons: HashMap<String, String> = candidates(&a).into_iter().collect();
    assert!(
        reasons["Labels"].contains("`poly.PolymorphicModel` (imported from `polymorphic.models`)"),
        "{}",
        reasons["Labels"]
    );
    assert!(
        reasons["Session"].contains(
            "`AbstractBaseSession` (imported from `django.contrib.sessions.base_session`)"
        ),
        "{}",
        reasons["Session"]
    );
    // A declared `db_table` does not make the class a model: the table is
    // still not claimed while the base is unread.
    assert!(a.models.is_empty());
}

#[test]
fn a_base_left_open_through_project_classes_is_named_with_the_nearest_one() {
    // Child -> Entry -> LogBase -> AbstractLogEntry: depth two from Child.
    // The class named is the project class that inherits the unread base
    // itself, wherever the chain starts.
    let a = orm(&[
        (
            "audit/base.py",
            "from auditlog.models import AbstractLogEntry\n\n\nclass LogBase(AbstractLogEntry):\n    def describe(self):\n        return ''\n",
        ),
        (
            "audit/models.py",
            "from django.db import models\n\nfrom audit.base import LogBase\n\n\nclass Entry(LogBase):\n    note = models.TextField()\n\n\nclass Child(Entry):\n    pass\n\n\nclass Unrelated(LogBase):\n    pass\n",
        ),
    ]);
    // `LogBase` and `Unrelated` say nothing a model says; `Child` inherits
    // `Entry`'s fields, so it is as much a possible model as `Entry` is.
    let expected = "base `AbstractLogEntry` (imported from `auditlog.models`, inherited through \
                    `LogBase`) is not in the analysed tree, so whether the class is a model, and \
                    its table, are unknown";
    assert_eq!(
        candidates(&a),
        [
            ("Child".to_owned(), expected.to_owned()),
            ("Entry".to_owned(), expected.to_owned())
        ]
    );
}

#[test]
fn every_outside_base_is_named() {
    let a = orm(&[(
        "audit/models.py",
        "from django.db import models
from auditlog.models import AbstractLogEntry
from history.mixins import Tracked


class AuditLogEntry(Tracked, AbstractLogEntry):
    note = models.TextField()
",
    )]);
    let [(_, reason)] = candidates(&a).try_into().expect("one candidate");
    assert_eq!(
        reason,
        "bases `Tracked` (imported from `history.mixins`) and `AbstractLogEntry` (imported from \
         `auditlog.models`) are not in the analysed tree, so whether the class is a model, and \
         its table, are unknown"
    );
}

#[test]
fn a_recognised_model_is_never_also_a_candidate_and_a_candidate_never_makes_a_name_ambiguous() {
    let files = [
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom history.mixins import Tracked\n\n\nclass Order(Tracked, models.Model):\n    note = models.TextField()\n",
        ),
        (
            "audit/models.py",
            "from django.db import models\nfrom auditlog.models import AbstractLogEntry\n\n\nclass Order(AbstractLogEntry):\n    note = models.TextField()\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Order\n\n\ndef list_orders(request):\n    return Order.objects.all()\n",
        ),
        (
            "audit/views.py",
            "from audit.models import Order\n\n\ndef list_entries(request):\n    return Order.objects.all()\n",
        ),
    ];
    let a = orm(&files);
    assert!(a.ambiguous.is_empty(), "{:?}", a.ambiguous);
    assert_eq!(a.models["Order"].file, "shop/models.py");
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    let [candidate] = a.unresolved_candidates.as_slice() else {
        panic!("{:?}", a.unresolved_candidates);
    };
    assert_eq!(candidate.file, "audit/models.py");
    // Only the shop's view reaches the model; the audit view's access is not
    // attributed to a model of the same name.
    let handlers: Vec<Option<&str>> = a.accesses.iter().map(|s| s.handler.as_deref()).collect();
    assert_eq!(handlers, [Some("list_orders")]);
}

#[test]
fn a_base_reached_through_a_plain_module_import_is_named_by_that_module() {
    let a = orm(&[
        (
            "audit/models.py",
            "import auditlog.models
import core.base
from django.db import models


class Entry(auditlog.models.AbstractLogEntry):
    note = models.TextField()


class Local(core.base.Plain):
    note = models.TextField()
",
        ),
        ("core/__init__.py", ""),
        ("core/base.py", "class Plain:\n    pass\n"),
    ]);
    // `core.base` is in the project, and `Plain` is no model and leaves
    // nothing open, so `Local` is not a candidate.
    assert_eq!(
        candidates(&a),
        [(
            "Entry".to_owned(),
            "base `auditlog.models.AbstractLogEntry` (imported from `auditlog.models`) is not in \
             the analysed tree, so whether the class is a model, and its table, are unknown"
                .to_owned()
        )]
    );
}

#[test]
fn an_abstract_class_is_not_reported_but_a_concrete_subclass_with_fields_is() {
    let a = orm(&[(
        "audit/models.py",
        "from django.db import models
from auditlog.models import AbstractLogEntry


class TimestampMixin(AbstractLogEntry):
    created = models.DateTimeField()

    class Meta:
        abstract = True


class Named(AbstractLogEntry):
    class Meta:
        abstract = True
        db_table = \"named\"


class Both(TimestampMixin):
    pass


class Entry(TimestampMixin):
    note = models.TextField()


class Undecided(AbstractLogEntry):
    note = models.TextField()

    class Meta:
        abstract = False


class Unknown(AbstractLogEntry):
    note = models.TextField()

    class Meta:
        abstract = FLAG
",
    )]);
    // An abstract class never has a table: `TimestampMixin` and `Named` are
    // not listed, and `Both` has no evidence of its own. `Entry` declares a
    // field, and only a literal `True` makes a class abstract.
    assert_eq!(candidate_names(&a), ["Entry", "Undecided", "Unknown"]);
    let reasons: HashMap<String, String> = candidates(&a).into_iter().collect();
    assert!(
        reasons["Entry"].contains("inherited through `TimestampMixin`"),
        "{}",
        reasons["Entry"]
    );
}

#[test]
fn a_field_reached_through_a_module_alias_or_a_full_path_counts_and_mptts_does_not() {
    let a = orm(&[(
        "shop/models.py",
        "import django.db.models
from django.contrib.postgres import fields as pg
from mptt.models import MPTTModel, TreeForeignKey


class Labels(MPTTModel):
    names = pg.ArrayField(django.db.models.CharField(max_length=10))


class Dotted(MPTTModel):
    note = django.db.models.TextField()


class Tree(MPTTModel):
    parent = TreeForeignKey('self', null=True)
",
    )]);
    assert_eq!(candidate_names(&a), ["Dotted", "Labels"]);
}

// ── Star re-exports (#190, #203) ────────────────────────────────────

const CORE_APPS: &str = "from django.apps import AppConfig
class CoreConfig(AppConfig):
    name = \"core\"
";

const TIMESTAMPED: &str = "from django.db import models

class TimeStamped(models.Model):
    created = models.DateTimeField(auto_now_add=True)

    class Meta:
        abstract = True
";

/// The models an access was attributed to, as `handler -> model`.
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

#[test]
fn a_model_re_exported_by_a_star_import_in_its_package_is_accessed() {
    // #190 A: `Order` reached through `shop/models/__init__.py: from .order import *`.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        ("shop/models/__init__.py", "from .order import *\n"),
        (
            "shop/models/order.py",
            "from django.db import models\n\nclass Order(models.Model):\n    total = models.IntegerField()\n",
        ),
        (
            "blog/apps.py",
            "from django.apps import AppConfig\nclass BlogConfig(AppConfig):\n    name = \"blog\"\n",
        ),
        ("blog/models/__init__.py", "from .post import Post\n"),
        (
            "blog/models/post.py",
            "from django.db import models\n\nclass Post(models.Model):\n    title = models.CharField(max_length=3)\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Order\nfrom blog.models import Post\n\ndef v(request):\n    Post.objects.all()\n    return Order.objects.all()\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    assert_eq!(accessed(&a), ["v -> Order", "v -> Post"]);
}

#[test]
fn a_model_whose_base_is_re_exported_by_a_star_import_is_a_model() {
    // #190 B: `from core.models import TimeStamped`, the package star-importing `.base`.
    let a = orm(&[
        ("core/apps.py", CORE_APPS),
        ("core/models/__init__.py", "from .base import *\n"),
        ("core/models/base.py", TIMESTAMPED),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models import TimeStamped\n\nclass Order(TimeStamped):\n    total = models.IntegerField()\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Order\n\ndef v(request):\n    return Order.objects.all()\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    assert_eq!(a.models["Order"].base, "TimeStamped");
    assert!(
        a.unresolved_candidates.is_empty(),
        "{:?}",
        a.unresolved_candidates
    );
    assert_eq!(accessed(&a), ["v -> Order"]);
}

#[test]
fn a_model_whose_base_is_star_imported_in_its_own_file_is_a_model() {
    // #203: `from core.models.base import *` then `class Order(TimeStamped)`.
    // It was a candidate claiming Django's own `models.Model` was outside the
    // analysed tree.
    let a = orm(&[
        ("core/apps.py", CORE_APPS),
        ("core/models/__init__.py", "from .base import *\n"),
        ("core/models/base.py", TIMESTAMPED),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models.base import *\n\nclass Order(TimeStamped):\n    total = models.IntegerField()\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Order\n\ndef v(request):\n    return Order.objects.all()\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    assert_eq!(a.models["Order"].base, "TimeStamped");
    assert!(
        a.unresolved_candidates.is_empty(),
        "{:?}",
        a.unresolved_candidates
    );
    assert_eq!(accessed(&a), ["v -> Order"]);
    let (edges, _) = graph_of(&[
        ("core/apps.py", CORE_APPS),
        ("core/models/__init__.py", "from .base import *\n"),
        ("core/models/base.py", TIMESTAMPED),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models.base import *\n\nclass Order(TimeStamped):\n    total = models.IntegerField()\n",
        ),
        (
            "shop/views.py",
            "from shop.models import Order\n\ndef v(request):\n    return Order.objects.all()\n",
        ),
    ]);
    assert_eq!(edges, 2, "an orm-access edge and a queries edge");
}

#[test]
fn a_star_imported_base_through_the_package_is_a_model() {
    // #203 with the star import naming the package, as NetBox writes it.
    let a = orm(&[
        ("core/apps.py", CORE_APPS),
        ("core/models/__init__.py", "from .base import *\n"),
        ("core/models/base.py", TIMESTAMPED),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models import *\n\nclass Order(TimeStamped):\n    total = models.IntegerField()\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
    assert!(
        a.unresolved_candidates.is_empty(),
        "{:?}",
        a.unresolved_candidates
    );
}

#[test]
fn an_undecidable_star_imported_base_is_refused_and_not_called_outside_the_tree() {
    // The star module's `__all__` is computed, so whether it exports
    // `TimeStamped` is unknown: no model is claimed, and the class is not
    // reported as a candidate whose base (Django's own `models.Model`) is
    // outside the analysed tree.
    let base = format!("__all__ = names()\n{TIMESTAMPED}");
    let a = orm(&[
        ("core/apps.py", CORE_APPS),
        ("core/models/__init__.py", "from .base import *\n"),
        ("core/models/base.py", base.as_str()),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models.base import *\n\nclass Order(TimeStamped):\n    total = models.IntegerField()\n",
        ),
    ]);
    assert!(
        !a.models.contains_key("Order"),
        "{:?}",
        a.models.get("Order")
    );
    assert!(
        a.unresolved_candidates.iter().all(|c| c.name != "Order"),
        "{:?}",
        a.unresolved_candidates
    );
}

#[test]
fn a_star_imported_base_with_a_listing_dunder_all_is_a_model() {
    let base = format!("__all__ = (\"TimeStamped\",)\n{TIMESTAMPED}");
    let a = orm(&[
        ("core/apps.py", CORE_APPS),
        ("core/models/__init__.py", "from .base import *\n"),
        ("core/models/base.py", base.as_str()),
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\nfrom core.models.base import *\n\nclass Order(TimeStamped):\n    total = models.IntegerField()\n",
        ),
    ]);
    assert_eq!(a.models["Order"].table.name(), Some("shop_order"));
}

#[test]
fn a_star_re_exported_model_is_not_confused_with_a_namesake() {
    // `blog/models/__init__.py` star-imports its own `Order`: an access
    // through it is that model's, never `shop`'s.
    let a = orm(&[
        ("shop/apps.py", SHOP_APPS),
        (
            "shop/models.py",
            "from django.db import models\n\nclass Order(models.Model):\n    pass\n",
        ),
        (
            "blog/apps.py",
            "from django.apps import AppConfig\nclass BlogConfig(AppConfig):\n    name = \"blog\"\n",
        ),
        ("blog/models/__init__.py", "from .order import *\n"),
        ("blog/models/order.py", "class Order:\n    pass\n"),
        (
            "blog/views.py",
            "from blog.models import Order\n\ndef v(request):\n    return Order.objects.all()\n",
        ),
    ]);
    assert!(accessed(&a).is_empty(), "{:?}", accessed(&a));
}

// ── A model named like a Python builtin (#266) ──────────────────────

const WARNING_MODEL: &str = r#"
from django.db import models

class Warning(models.Model):
    message = models.TextField()

    class Meta:
        db_table = "alert_warnings"
"#;

/// The accesses recorded in `alerts/validation.py`.
fn warning_accesses(source: &str) -> usize {
    let analysis = orm(&[
        ("alerts/__init__.py", ""),
        ("alerts/models.py", WARNING_MODEL),
        ("alerts/other.py", "LIMIT = 10\n"),
        ("alerts/validation.py", source),
    ]);
    assert_eq!(analysis.models.len(), 1, "{:?}", analysis.models);
    analysis
        .accesses
        .iter()
        .filter(|a| a.file == "alerts/validation.py")
        .count()
}

#[test]
fn a_builtin_is_not_a_model_of_the_same_name() {
    for source in [
        "def check(value):\n    raise Warning('too high')\n",
        "import logging\n\ndef check(value):\n    return Warning('too high')\n",
        "from alerts.other import *\n\ndef check(value):\n    raise Warning('too high')\n",
        "from os.path import *\n\ndef check(value):\n    raise Warning('too high')\n",
    ] {
        assert_eq!(warning_accesses(source), 0, "{source}");
    }
}

#[test]
fn a_model_named_like_a_builtin_is_reached_where_it_is_bound() {
    for source in [
        "from alerts.models import Warning\n\ndef log():\n    Warning(message='x')\n",
        "from alerts.models import *\n\ndef log():\n    Warning(message='x')\n",
        "from os.path import *\nfrom alerts.models import *\n\ndef log():\n    Warning(message='x')\n",
        "from alerts.models import *\nfrom os.path import *\n\ndef log():\n    Warning(message='x')\n",
        "def log():\n    from alerts.models import Warning\n    Warning(message='x')\n",
        "def log():\n    return Warning.objects.all()\n",
    ] {
        assert_eq!(warning_accesses(source), 1, "{source}");
    }
    let in_its_own_file = format!("{WARNING_MODEL}\ndef log():\n    Warning(message='x')\n");
    let analysis = orm(&[("alerts/models.py", &in_its_own_file)]);
    assert_eq!(analysis.accesses.len(), 1, "{:?}", analysis.accesses);
}

/// A name that no builtin has is still taken for the model.
#[test]
fn an_unbound_name_that_is_no_builtin_is_still_the_model() {
    let analysis = orm(&[
        ("api/models.py", SQLALCHEMY_MODELS),
        (
            "api/handlers.py",
            "def create_order(p):\n    return Order(**p)\n",
        ),
    ]);
    assert_eq!(analysis.accesses.len(), 1, "{:?}", analysis.accesses);
}
