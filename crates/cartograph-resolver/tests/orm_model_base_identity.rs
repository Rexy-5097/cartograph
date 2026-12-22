//! A bare `Model` base is ORM evidence only when the name is bound to an
//! ORM's base (#255).
//!
//! `Model` is the base Django, Flask-SQLAlchemy and Flask-AppBuilder share,
//! and equally what Keras calls a neural network, Mesa a simulation and lmfit
//! a curve. Reading it by spelling made each of those an ORM model, and one
//! sharing a real model's name removed the real model as ambiguous.

use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_resolver::{OrmAnalysis, OrmFlavor, TableName, add_orm_edges};

fn orm(files: &[(&str, &str)]) -> OrmAnalysis {
    let mut a = Analyzer::new().expect("grammars load");
    let files: Vec<_> = files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect();
    OrmAnalysis::build(&files)
}

fn edges(analysis: &OrmAnalysis) -> usize {
    let mut g = ArchitectureGraph::new();
    add_orm_edges(&mut g, analysis, None).expect("graph accepts its own nodes")
}

fn accessed(a: &OrmAnalysis) -> Vec<String> {
    a.accesses
        .iter()
        .map(|x| format!("{} -> {}", x.handler.as_deref().unwrap_or("?"), x.model))
        .collect()
}

/// `app/models.py` holding `source`, beside a call that constructs `Row`.
fn row_in<'a>(source: &'a str, others: &[(&'a str, &'a str)]) -> OrmAnalysis {
    let mut files = vec![
        ("app/__init__.py", ""),
        ("app/models.py", source),
        (
            "app/make.py",
            "from .models import Row\n\ndef make():\n    return Row()\n",
        ),
    ];
    files.extend_from_slice(others);
    orm(&files)
}

/// `binding`, then `class Row(Model)` declaring what `SQLAlchemy` asks for.
fn row_with_tablename(binding: &str) -> String {
    format!("{binding}\n\nclass Row(Model):\n    __tablename__ = \"rows\"\n")
}

fn assert_row(source: &str, others: &[(&str, &str)], flavor: OrmFlavor, table: Option<&str>) {
    let a = row_in(source, others);
    let row = a
        .models
        .get("Row")
        .unwrap_or_else(|| panic!("not a model:\n{source}\n{others:?}\n{:?}", a.models));
    assert_eq!(row.flavor, flavor, "{source}\n{others:?}");
    assert_eq!(row.table.name(), table, "{source}\n{others:?}\n{row:?}");
    assert_eq!(accessed(&a), vec!["make -> Row"], "{source}");
}

fn assert_no_row(source: &str, others: &[(&str, &str)]) {
    let a = row_in(source, others);
    assert!(
        !a.models.contains_key("Row") && !a.ambiguous.contains(&"Row".to_owned()),
        "a model:\n{source}\n{others:?}\n{:?}",
        a.models
    );
    assert!(accessed(&a).is_empty(), "{source}\n{:?}", a.accesses);
}

// ── The issue ───────────────────────────────────────────────────────────

const SHOP_MODELS: &str = "from django.db import models


class Forecast(models.Model):
    value = models.FloatField()

    class Meta:
        db_table = \"forecasts\"
";

const SHOP_VIEWS: &str = "from .models import Forecast


def save_forecast(request):
    return Forecast.objects.create(value=1.0)
";

fn issue_255(class: &str) -> OrmAnalysis {
    let network = format!(
        "from tensorflow.keras import Model\nfrom tensorflow.keras.layers import Dense\n\n\nclass {class}(Model):\n    def __init__(self):\n        super().__init__()\n        self.d1 = Dense(128, activation=\"relu\")\n\n    def call(self, x):\n        return self.d1(x)\n"
    );
    let train = format!(
        "from .network import {class}\n\n\ndef train(dataset):\n    encoder = {class}()\n    return encoder.fit(dataset)\n"
    );
    orm(&[
        ("ml/__init__.py", ""),
        ("shop/__init__.py", ""),
        ("shop/models.py", SHOP_MODELS),
        ("shop/views.py", SHOP_VIEWS),
        ("ml/network.py", &network),
        ("ml/train.py", &train),
    ])
}

#[test]
fn issue_255_a_keras_model_is_not_an_orm_model() {
    let a = issue_255("Encoder");
    assert!(!a.models.contains_key("Encoder"), "{:?}", a.models);
    assert_eq!(accessed(&a), vec!["save_forecast -> Forecast"]);
    assert_eq!(edges(&a), 2);
    assert!(a.unresolved_candidates.is_empty());
}

#[test]
fn issue_255_a_keras_model_does_not_remove_its_django_namesake() {
    let a = issue_255("Forecast");
    assert!(a.ambiguous.is_empty(), "{:?}", a.ambiguous);
    assert_eq!(a.models["Forecast"].file, "shop/models.py");
    assert_eq!(a.models["Forecast"].table.name(), Some("forecasts"));
    // `train` constructs the Keras class, so it reaches no model.
    assert_eq!(accessed(&a), vec!["save_forecast -> Forecast"]);
    assert_eq!(edges(&a), 2);
}

// ── Bindings that are not an ORM's base ─────────────────────────────────

#[test]
fn issue_255_a_model_bound_to_anything_but_an_orm_base_is_not_evidence() {
    for binding in [
        "from tensorflow.keras import Model",
        "from keras.models import Model",
        "from keras import models\n\nModel = models.Sequential",
        "import keras\n\nModel = keras.Model",
        "from keras.models import *",
        "from django.db.models import *\nfrom keras.models import *",
        "from pydantic import BaseModel as Model",
        "from torch.nn import Module as Model",
        "from mesa import Model",
        "from lmfit import Model",
        "from peewee import Model",
        "from corp.library import Model",
        // Django's, but not its model base.
        "from django.db.models import Manager as Model",
        // SQLAlchemy's, but not a declarative base.
        "from sqlalchemy.orm import Session as Model",
        // Bound to nothing.
        "",
        "class Model:\n    pass",
        "class Model(object):\n    pass",
        "import torch\n\nclass Model(torch.nn.Module):\n    pass",
        "def Model():\n    pass",
        "Model = object",
        "Model = make_base()",
        "Model = Model",
        // One binding that is an ORM's and one that is not.
        "try:\n    from django.db.models import Model\nexcept ImportError:\n    from keras import Model",
        "try:\n    from django.db.models import Model\nexcept ImportError:\n    Model = object",
        // Django's for the type checker only.
        "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from django.db.models import Model\nelse:\n    from keras import Model",
    ] {
        assert_no_row(&row_with_tablename(binding), &[]);
        assert_no_row(&format!("{binding}\n\nclass Row(Model):\n    pass\n"), &[]);
    }
}

#[test]
fn issue_255_a_keras_model_under_another_spelling_is_still_not_evidence() {
    for source in [
        "import keras\n\nclass Row(keras.Model):\n    pass\n",
        "import tensorflow as tf\n\nclass Row(tf.keras.Model):\n    pass\n",
        "from keras import Model as M\n\nclass Row(M):\n    pass\n",
        "from tensorflow.keras import Model\n\nclass Base(Model):\n    pass\n\nclass Row(Base):\n    pass\n",
    ] {
        assert_no_row(source, &[]);
    }
}

#[test]
fn issue_255_a_project_module_is_followed_to_what_binds_model_there() {
    let source = row_with_tablename("from app.db import Model");
    for db in [
        "from keras import Model\n",
        "from corp.library import Model\n",
        "class Model:\n    pass\n",
        "from app.db import Model\n",
        "",
    ] {
        assert_no_row(&source, &[("app/db.py", db)]);
        let star = row_with_tablename("from app.db import *");
        assert_no_row(&star, &[("app/db.py", db)]);
    }
}

// ── Bindings that are ───────────────────────────────────────────────────

#[test]
fn issue_255_django_model_bindings_are_django() {
    for binding in [
        "from django.db.models import Model",
        "from django.db.models.base import Model",
        "from django.contrib.gis.db.models import Model",
        "from django.db.models import *",
        // A star import before Django's cannot rebind what it binds.
        "from corp.library import *\nfrom django.db.models import *",
        "from django.db import models\n\nModel = models.Model",
        "import django.db.models\n\nModel = django.db.models.Model",
        "from django.db.models import Model as DjangoModel\n\nclass Model(DjangoModel):\n    class Meta:\n        abstract = True",
        "from django.db.models import Model\n\nclass Model(Model):\n    class Meta:\n        abstract = True",
        "from django.db import models\n\nclass Model(models.Model):\n    class Meta:\n        abstract = True",
        "try:\n    from django.contrib.gis.db.models import Model\nexcept ImportError:\n    from django.db.models import Model",
        // Another function's import binds nothing at module level.
        "from django.db.models import Model\n\ndef train():\n    from keras import Model\n    return Model()",
    ] {
        let source = format!(
            "{binding}\n\nclass Row(Model):\n    class Meta:\n        db_table = \"rows\"\n"
        );
        assert_row(&source, &[], OrmFlavor::Django, Some("rows"));
        // `__tablename__` means nothing to Django, and is not read.
        assert_row(&row_with_tablename(binding), &[], OrmFlavor::Django, None);
    }
}

#[test]
fn issue_255_sqlalchemy_model_bindings_are_sqlalchemy() {
    for binding in [
        "from flask_appbuilder import Model",
        "from flask_appbuilder.models.sqla import Model",
        "from flask_appbuilder import *",
        "from flask_sqlalchemy.model import Model",
        "from flask_sqlalchemy import SQLAlchemy\n\ndb = SQLAlchemy()\nModel = db.Model",
        "from flask_sqlalchemy import SQLAlchemy\n\ndb = SQLAlchemy()\nModel: type = (db.Model)",
        "from sqlalchemy.orm import DeclarativeBase as Model",
        "from sqlalchemy.orm import declarative_base\n\nModel = declarative_base()",
        "from sqlalchemy.orm import registry\n\nModel = registry().generate_base()",
        "from sqlalchemy.ext.declarative import as_declarative\n\n@as_declarative()\nclass Model:\n    pass",
        "from sqlalchemy.orm import DeclarativeBase\n\nclass Model(DeclarativeBase):\n    pass",
        "from sqlalchemy import orm\n\nclass Model(orm.DeclarativeBase):\n    pass",
        "from sqlalchemy.orm import declarative_base\n\nSqlBase = declarative_base()\n\nclass Model(SqlBase):\n    __abstract__ = True",
    ] {
        assert_row(
            &row_with_tablename(binding),
            &[],
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        );
    }
}

#[test]
fn issue_255_an_orm_model_base_is_followed_through_project_modules() {
    for (db, flavor, table) in [
        (
            "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\nModel = db.Model\n",
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        ),
        (
            "from flask_appbuilder import Model\n",
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        ),
        (
            "from app.ext import db\n\nclass Model(db.Model):\n    __abstract__ = True\n",
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        ),
        (
            "from .orm import Model\n",
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        ),
        (
            "from django.db.models import Model\n",
            OrmFlavor::Django,
            None,
        ),
    ] {
        let others = [
            ("app/db.py", db),
            (
                "app/orm.py",
                "from sqlalchemy.orm import declarative_base\nModel = declarative_base()\n",
            ),
        ];
        for binding in ["from app.db import Model", "from .db import *"] {
            assert_row(&row_with_tablename(binding), &others, flavor, table);
        }
    }
}

#[test]
fn issue_255_a_star_import_respects_the_modules_dunder_all() {
    let source = row_with_tablename("from .db import *");
    let db = "from sqlalchemy.orm import declarative_base\nModel = declarative_base()\n";
    let listed = format!("__all__ = [\"Model\"]\n{db}");
    let unlisted = format!("__all__ = [\"other\"]\n{db}");
    assert_row(
        &source,
        &[("app/db.py", &listed)],
        OrmFlavor::SqlAlchemy,
        Some("rows"),
    );
    assert_no_row(&source, &[("app/db.py", &unlisted)]);
}

#[test]
fn issue_255_star_imports_that_import_each_other_terminate() {
    let source = row_with_tablename("from .a import *");
    assert_no_row(
        &source,
        &[
            ("app/a.py", "from .b import *\nfrom .models import *\n"),
            ("app/b.py", "from .a import *\n"),
        ],
    );
}

#[test]
fn issue_255_model_renamed_on_import_is_read_by_what_it_is() {
    assert_row(
        "from django.db.models import Model as M\n\nclass Row(M):\n    class Meta:\n        db_table = \"rows\"\n",
        &[],
        OrmFlavor::Django,
        Some("rows"),
    );
    // Even as `Base`, which is otherwise SQLAlchemy's or nothing (#202).
    assert_row(
        "from django.db.models import Model as Base\n\nclass Row(Base):\n    class Meta:\n        db_table = \"rows\"\n",
        &[],
        OrmFlavor::Django,
        Some("rows"),
    );
    // And SQLAlchemy's `Base`, imported as `Model`.
    assert_row(
        &row_with_tablename("from .db import Base as Model"),
        &[(
            "app/db.py",
            "from sqlalchemy.orm import declarative_base\nBase = declarative_base()\n",
        )],
        OrmFlavor::SqlAlchemy,
        Some("rows"),
    );
}

#[test]
fn issue_255_model_is_found_among_several_bases_and_through_subclasses() {
    let a = orm(&[
        (
            "app/models.py",
            "from flask_appbuilder import Model\nfrom .mixins import AuditMixin\n\nclass Audited(AuditMixin, Model):\n    __abstract__ = True\n\nclass Row(Audited):\n    __tablename__ = \"rows\"\n",
        ),
        ("app/mixins.py", "class AuditMixin:\n    pass\n"),
        (
            "app/more.py",
            "from .models import Row\n\nclass SubRow(Row):\n    __tablename__ = \"sub_rows\"\n",
        ),
        // The ORM base decides whatever stands beside it.
        (
            "app/both.py",
            "from keras import Model\nfrom django.db import models\n\nclass Both(Model, models.Model):\n    class Meta:\n        db_table = \"both\"\n",
        ),
    ]);
    for (name, table) in [("Row", "rows"), ("SubRow", "sub_rows"), ("Both", "both")] {
        assert_eq!(a.models[name].table.name(), Some(table), "{name}");
    }
    assert!(!a.models.contains_key("AuditMixin"));
}

#[test]
fn issue_255_a_django_model_base_imported_by_name_gets_its_default_table() {
    let apps = [(
        "app/apps.py",
        "from django.apps import AppConfig\nclass C(AppConfig):\n    name = \"app\"\n",
    )];
    for (binding, table) in [
        // Which ORM it is, is now known, so the table Django derives is too.
        ("from django.db.models import Model", Some("app_row")),
        (
            "from django.db import models\n\nclass Model(models.Model):\n    class Meta:\n        abstract = True",
            Some("app_row"),
        ),
        // Whether this base sets a table option is not read: refused.
        ("from django.db.models import *", None),
        ("from django.db import models\n\nModel = models.Model", None),
    ] {
        assert_row(
            &format!("{binding}\n\nclass Row(Model):\n    pass\n"),
            &apps,
            OrmFlavor::Django,
            table,
        );
    }
}

#[test]
fn issue_255_a_base_bound_to_either_orm_is_decided_by_what_the_class_declares() {
    let binding = "if USE_DJANGO:\n    from django.db.models import Model\nelse:\n    from flask_appbuilder import Model";
    assert_row(
        &row_with_tablename(binding),
        &[],
        OrmFlavor::SqlAlchemy,
        Some("rows"),
    );
    assert_row(
        &format!("{binding}\n\nclass Row(Model):\n    class Meta:\n        db_table = \"rows\"\n"),
        &[],
        OrmFlavor::Django,
        Some("rows"),
    );
    assert_row(
        &format!("{binding}\n\nclass Row(Model):\n    pass\n"),
        &[],
        OrmFlavor::Unspecified,
        None,
    );
}

// ── The refusal is visible ──────────────────────────────────────────────

#[test]
fn issue_255_a_tablename_under_a_model_from_outside_the_tree_is_a_candidate() {
    // It says something only a SQLAlchemy model says, but its base cannot be
    // read: neither a model nor left out silently.
    for (source, others) in [
        (row_with_tablename("from corp.library import Model"), vec![]),
        (
            row_with_tablename("from .db import Model"),
            vec![("app/db.py", "from corp.library import Model\n")],
        ),
    ] {
        let a = row_in(&source, &others);
        assert!(a.models.is_empty(), "{:?}", a.models);
        assert!(a.accesses.is_empty());
        let [candidate] = a.unresolved_candidates.as_slice() else {
            panic!("one candidate expected: {:?}", a.unresolved_candidates);
        };
        assert_eq!(candidate.name, "Row");
        assert_eq!(candidate.flavor, OrmFlavor::SqlAlchemy);
        let TableName::Unresolved { reason } = &candidate.table else {
            panic!("{:?}", candidate.table);
        };
        assert!(
            reason.contains("base `Model` (imported from `corp.library`)"),
            "{reason}"
        );
    }
    // A Django field says the same for Django, as before.
    let a = row_in(
        "from corp.library import Model\nfrom django.db import models\n\nclass Row(Model):\n    n = models.IntegerField()\n",
        &[],
    );
    assert!(a.models.is_empty());
    assert_eq!(a.unresolved_candidates[0].flavor, OrmFlavor::Django);
}

#[test]
fn issue_255_a_tablename_with_no_base_outside_the_tree_is_no_candidate() {
    for source in [
        "class Row:\n    __tablename__ = \"rows\"\n".to_owned(),
        row_with_tablename("class Model:\n    pass"),
        row_with_tablename("Model = make_base()"),
    ] {
        let a = row_in(&source, &[]);
        assert!(a.models.is_empty(), "{source}");
        assert!(a.unresolved_candidates.is_empty(), "{source}");
    }
}

#[test]
fn issue_255_a_tablename_is_a_candidate_whatever_the_outside_base_is_called() {
    let a = row_in(
        "from sqlmodel import SQLModel\n\nclass Row(SQLModel):\n    __tablename__ = \"rows\"\n",
        &[],
    );
    assert!(a.models.is_empty() && a.accesses.is_empty());
    assert_eq!(a.unresolved_candidates.len(), 1);
    assert_eq!(a.unresolved_candidates[0].flavor, OrmFlavor::SqlAlchemy);
    assert_eq!(a.unresolved_candidates[0].table.name(), None);
}

#[test]
fn issue_255_a_subclass_of_a_model_with_an_imported_django_base_is_found() {
    let a = row_in(
        "from .base import Stamped\n\nclass Row(Stamped):\n    class Meta:\n        db_table = \"rows\"\n",
        &[(
            "app/base.py",
            "from django.db.models import Model\n\nclass Stamped(Model):\n    class Meta:\n        abstract = True\n",
        )],
    );
    assert_eq!(a.models["Row"].flavor, OrmFlavor::Django);
    assert_eq!(a.models["Row"].table.name(), Some("rows"));
}

// ── Unchanged ───────────────────────────────────────────────────────────

#[test]
fn issue_255_a_dotted_db_model_base_is_read_as_before() {
    assert_row(
        "from app.ext import db\n\nclass Row(db.Model):\n    __tablename__ = \"rows\"\n",
        &[],
        OrmFlavor::SqlAlchemy,
        Some("rows"),
    );
}
