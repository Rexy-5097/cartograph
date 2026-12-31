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
        "from pydantic import BaseModel as Model",
        "from torch.nn import Module as Model",
        "from mesa import Model",
        "from lmfit import Model",
        "from peewee import Model",
        // Django's, but not its model base.
        "from django.db.models import Manager as Model",
        // SQLAlchemy's, but not a declarative base.
        "from sqlalchemy.orm import Session as Model",
        "class Model:\n    pass",
        "class Model(object):\n    pass",
        "import torch\n\nclass Model(torch.nn.Module):\n    pass",
        "def Model():\n    pass",
        "Model = object",
        "import keras\n\nclass Net(keras.Model):\n    pass\n\nclass Model(Net):\n    pass",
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
    for db in ["from keras import Model\n", "class Model:\n    pass\n"] {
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
    // Nothing binds it then, and a class that does not say it has a table is
    // no model.
    assert_candidate(
        "from .db import *\n\nclass Row(Model):\n    pass\n",
        &[("app/db.py", &unlisted)],
    );
}

#[test]
fn issue_255_star_imports_that_import_each_other_terminate() {
    assert_candidate(
        "from .a import *\n\nclass Row(Model):\n    pass\n",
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
fn issue_255_a_django_field_under_a_model_from_outside_the_tree_is_a_candidate() {
    // It says something only a Django model says, but names no table, and its
    // base cannot be read: neither a model nor left out silently.
    for (binding, others) in [
        ("from corp.library import Model", vec![]),
        (
            "from .db import Model",
            vec![("app/db.py", "from corp.library import Model\n")],
        ),
    ] {
        let source = format!(
            "{binding}\nfrom django.db import models\n\nclass Row(Model):\n    n = models.IntegerField()\n"
        );
        assert_no_row(&source, &others);
        let (flavor, reason) = candidate(&row_in(&source, &others), "Row");
        assert_eq!(flavor, OrmFlavor::Django);
        assert!(
            reason.contains("base `Model` (imported from `corp.library`)"),
            "{reason}"
        );
    }
}

#[test]
fn issue_255_a_tablename_with_no_base_outside_the_tree_is_no_candidate() {
    for source in [
        "class Row:\n    __tablename__ = \"rows\"\n".to_owned(),
        row_with_tablename("class Model:\n    pass"),
    ] {
        let a = row_in(&source, &[]);
        assert!(a.models.is_empty(), "{source}");
        assert!(a.unresolved_candidates.is_empty(), "{source}");
    }
}

#[test]
fn issue_255_a_tablename_is_a_candidate_whatever_the_outside_base_is_called() {
    let a = row_in(
        "from tables import TableModel\n\nclass Row(TableModel):\n    __tablename__ = \"rows\"\n",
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

// ── Review of the first fix: true models kept, and the same bug respelled ──

fn candidate(a: &OrmAnalysis, name: &str) -> (OrmFlavor, String) {
    let found: Vec<_> = a
        .unresolved_candidates
        .iter()
        .filter(|c| c.name == name)
        .collect();
    let [only] = found.as_slice() else {
        panic!(
            "one candidate `{name}` expected: {:?}",
            a.unresolved_candidates
        );
    };
    let TableName::Unresolved { reason } = &only.table else {
        panic!("{only:?}");
    };
    (only.flavor, reason.clone())
}

/// Refused, and said so.
fn assert_candidate(source: &str, others: &[(&str, &str)]) {
    assert_no_row(source, others);
    let (_, reason) = candidate(&row_in(source, others), "Row");
    assert!(reason.contains("base"), "{reason}");
}

#[test]
fn issue_255_a_database_object_is_followed_whatever_it_is_called() {
    let ext = "from flask_sqlalchemy import SQLAlchemy\ndatabase = SQLAlchemy()\ndb = database\n";
    let base = "from flask_appbuilder import Model\n";
    for (binding, extra) in [
        ("from .extensions import Model", "Model = database.Model\n"),
        (
            "from .extensions import database\nModel = database.Model",
            "",
        ),
        (
            "from .extensions import database\n\nclass Model(database.Model):\n    __abstract__ = True",
            "",
        ),
        ("from . import extensions\nModel = extensions.db.Model", ""),
        ("import app.extensions\nModel = app.extensions.db.Model", ""),
        ("import app.extensions as e\nModel = e.db.Model", ""),
        (
            "from app import extensions as e\nModel = e.database.Model",
            "",
        ),
        ("from . import base\nModel = base.Model", ""),
        (
            "from . import base\n\nclass Model(base.Model):\n    __abstract__ = True",
            "",
        ),
        (
            "from flask_sqlalchemy import SQLAlchemy as SA\nstore = SA()\nModel = store.Model",
            "",
        ),
        (
            "import flask_sqlalchemy\nstore = flask_sqlalchemy.SQLAlchemy()\nModel = store.Model",
            "",
        ),
        (
            "from flask_sqlalchemy import SQLAlchemy\n\nclass SA(SQLAlchemy):\n    pass\n\nstore = SA()\nModel = store.Model",
            "",
        ),
        (
            "from flask_appbuilder import SQLA\nstore = SQLA()\nModel = store.Model",
            "",
        ),
        (
            "from .extensions import database\nModel = database.make_declarative_base()",
            "",
        ),
        (
            "from sqlalchemy.orm import declarative_base\n\nclass Model(declarative_base()):\n    __abstract__ = True",
            "",
        ),
    ] {
        let ext = format!("{ext}{extra}");
        assert_row(
            &row_with_tablename(binding),
            &[("app/extensions.py", &ext), ("app/base.py", base)],
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        );
    }
}

#[test]
fn issue_255_a_package_without_an_init_file_is_followed() {
    let a = orm(&[
        (
            "app/ext/data.py",
            "from flask_sqlalchemy import SQLAlchemy\nstore = SQLAlchemy()\n",
        ),
        (
            "app/models.py",
            "import app.ext.data\nModel = app.ext.data.store.Model\n\nclass Row(Model):\n    __tablename__ = \"rows\"\n",
        ),
    ]);
    assert_eq!(a.models["Row"].table.name(), Some("rows"));
}

#[test]
fn issue_255_a_star_import_binds_an_imported_name_dunder_all_lists() {
    for (all, bound) in [
        ("[\"Model\"]", true),
        ("(\"Model\",)", true),
        ("[\"x\"]", false),
    ] {
        let db = format!("from flask_appbuilder import Model\n__all__ = {all}\n");
        let source = "from .db import *\n\nclass Row(Model):\n    pass\n";
        let others = [("app/db.py", db.as_str())];
        if bound {
            assert_row(source, &others, OrmFlavor::SqlAlchemy, None);
        } else {
            assert_candidate(source, &others);
        }
    }
}

#[test]
fn issue_255_keras_models_model_does_not_remove_a_django_namesake() {
    for network in [
        "from tensorflow.keras import models\n\nclass Forecast(models.Model):\n    pass\n",
        "from keras import models\n\nModel = models.Model\n\nclass Forecast(Model):\n    pass\n",
        "from keras import *\n\nclass Forecast(models.Model):\n    pass\n",
        "import keras.models as models\n\nclass Forecast(models.Model):\n    pass\n",
        "from .layers import models\n\nclass Forecast(models.Model):\n    pass\n",
        "from . import plain as models\n\nclass Forecast(models.Model):\n    pass\n",
        "import peewee as db\n\nclass Forecast(db.Model):\n    pass\n",
        "from google.appengine.ext import db\n\nclass Forecast(db.Model):\n    pass\n",
    ] {
        let a = orm(&[
            ("ml/__init__.py", ""),
            ("ml/layers.py", "from tensorflow.keras import models\n"),
            ("ml/plain.py", "class Model:\n    pass\n"),
            ("ml/network.py", network),
            ("shop/__init__.py", ""),
            ("shop/models.py", SHOP_MODELS),
            ("shop/views.py", SHOP_VIEWS),
        ]);
        assert!(a.ambiguous.is_empty(), "{network}");
        assert_eq!(a.models["Forecast"].file, "shop/models.py", "{network}");
        assert_eq!(accessed(&a), vec!["save_forecast -> Forecast"]);
        assert!(a.unresolved_candidates.is_empty(), "{network}");
    }
}

#[test]
fn issue_255_a_dotted_base_from_an_unread_library_is_judged_by_what_it_names() {
    // `models` names a module, and this one is not Django's: refused, said so.
    assert_candidate(
        "from corp.library import models\n\nclass Row(models.Model):\n    pass\n",
        &[],
    );
    // `db` names an object whose type the import does not say: as before.
    assert_row(
        "from corp.library import db\n\nclass Row(db.Model):\n    __tablename__ = \"rows\"\n",
        &[],
        OrmFlavor::SqlAlchemy,
        Some("rows"),
    );
}

#[test]
fn issue_255_a_dotted_base_that_cannot_be_followed_is_read_as_before() {
    for binding in [
        "",
        "from django.db import models",
        "from django.contrib.gis.db import models",
        "from djongo import models",
        "import django.db.models as models",
        "from .missing import models",
        "from .helpers import *",
        "from corp.library import *",
        "models = load()",
        "from .compat import models",
        "try:\n    from django.db import models\nexcept ImportError:\n    models = None",
        "try:\n    from django.contrib.gis.db import models\nexcept ImportError:\n    from django.db import models",
    ] {
        assert_row(
            &format!(
                "{binding}\n\nclass Row(models.Model):\n    class Meta:\n        db_table = \"rows\"\n"
            ),
            &[
                ("app/compat.py", "from django.db import models\n"),
                ("app/helpers.py", "from corp.library import *\n"),
            ],
            OrmFlavor::Django,
            Some("rows"),
        );
    }
    for binding in [
        "",
        "db = make_db()",
        "from .ext import db",
        "from .ext import make\ndb = make()",
        "from .missing import db",
    ] {
        assert_row(
            &format!("{binding}\n\nclass Row(db.Model):\n    __tablename__ = \"rows\"\n"),
            &[(
                "app/ext.py",
                "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\ndef make():\n    return db\n",
            )],
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        );
    }
}

#[test]
fn issue_255_a_dotted_base_through_the_project_takes_the_orm_found_there() {
    // A project module called `models` that holds a SQLAlchemy base.
    assert_row(
        "from . import models\n\nclass Row(models.Model):\n    __tablename__ = \"rows\"\n",
        &[("app/base.py", "")],
        OrmFlavor::Django,
        None,
    );
    assert_row(
        "from .core import models\n\nclass Row(models.Model):\n    __tablename__ = \"rows\"\n",
        &[
            ("app/core/__init__.py", ""),
            ("app/core/models.py", "from flask_appbuilder import Model\n"),
        ],
        OrmFlavor::SqlAlchemy,
        Some("rows"),
    );
}

#[test]
fn issue_255_a_placeholder_beside_an_orm_base_is_no_rival() {
    let sql = "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\n";
    for binding in [
        "try:\n    from flask_appbuilder import Model\nexcept ImportError:\n    Model = object"
            .to_owned(),
        "Model = None\ntry:\n    from flask_appbuilder import Model\nexcept ImportError:\n    pass"
            .to_owned(),
        format!("{sql}Model = db.Model if db else object"),
        format!("from typing import Any, cast\n{sql}Model: Any = cast(Any, db.Model)"),
        format!("import typing as t\n{sql}Model = t.cast(\"t.Any\", db.Model)"),
    ] {
        assert_row(
            &row_with_tablename(&binding),
            &[],
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        );
    }
    // Rebound for certain: the placeholder is what runs.
    assert_no_row(
        &row_with_tablename("from flask_appbuilder import Model\nModel = object"),
        &[],
    );
}

/// Bindings of `Model` that neither show an ORM's base nor rule one out.
const UNREAD: [&str; 20] = [
    "",
    "Model = Model",
    "Model = make_base()",
    "from corp.library import Model",
    "from corp.library import Base as Model",
    "from corp.library import *",
    "from .missing import Model",
    "def cast(a, b):\n    return b\n\nModel = cast(None, db.Model)",
    "Model = db.Model or object",
    "db, Model = pair()",
    "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\ndb, Model = db, db.Model",
    "from corp.library import Stamped\n\nclass Model(Stamped):\n    __abstract__ = True",
    "class Model(make_base()):\n    pass",
    "class Model(metaclass=make_meta()):\n    pass",
    "@registered\nclass Model:\n    pass",
    "from flask_appbuilder import Model\nModel = wrap(Model)",
    "try:\n    from corp.compat import Model\nexcept ImportError:\n    from keras import Model",
    "try:\n    from django.db.models import Model\nexcept ImportError:\n    from keras import Model",
    "from django.db.models import *\nfrom keras.models import *",
    "from django.db.models import Model\nModel = wrap(Model)\ntry:\n    from corp.compat import Model\nexcept ImportError:\n    pass",
];

#[test]
fn issue_255_a_model_that_cannot_be_proved_is_never_dropped_silently() {
    for binding in UNREAD {
        assert_candidate(&format!("{binding}\n\nclass Row(Model):\n    pass\n"), &[]);
    }
}

#[test]
fn issue_255_a_class_that_names_its_table_is_a_model_under_an_unread_model() {
    for binding in UNREAD {
        assert_row(
            &row_with_tablename(binding),
            &[],
            OrmFlavor::SqlAlchemy,
            Some("rows"),
        );
        assert_row(
            &format!(
                "{binding}\n\nclass Row(Model):\n    class Meta:\n        db_table = \"rows\"\n"
            ),
            &[],
            OrmFlavor::Django,
            Some("rows"),
        );
        // It says it has a table, which this analysis does not read.
        for (declared, attribute) in [
            ("    __table__ = Table(\"rows\", metadata)\n", "__table__"),
            (
                "    @declared_attr\n    def __tablename__(cls):\n        return \"rows\"\n",
                "__tablename__",
            ),
        ] {
            let source = format!("{binding}\n\nclass Row(Model):\n{declared}");
            assert_row(&source, &[], OrmFlavor::SqlAlchemy, None);
            let TableName::Unresolved { reason } = &row_in(&source, &[]).models["Row"].table else {
                panic!("{source}");
            };
            assert_eq!(reason, &format!("{attribute} is not a string literal"));
        }
    }
    // Reached through the project, renamed on import, or written dotted.
    for (source, db) in [
        (row_with_tablename("from .db import Model"), "from corp.library import Model\n"),
        (row_with_tablename("from .db import Model"), "from corp.library import Stamped\n\nclass Model(Stamped):\n    __abstract__ = True\n"),
        (row_with_tablename("from .db import *"), "from corp.library import Model\n"),
        ("from corp.library import Model as M\n\nclass Row(M):\n    __tablename__ = \"rows\"\n".to_owned(), ""),
        ("from corp.library import models\n\nclass Row(models.Model):\n    __tablename__ = \"rows\"\n".to_owned(), ""),
    ] {
        assert_row(&source, &[("app/db.py", db)], OrmFlavor::SqlAlchemy, Some("rows"));
    }
}

#[test]
fn issue_255_only_the_class_naming_its_own_table_is_evidence() {
    let head = "from corp.library import Model\n\nclass Row(Model):\n";
    for body in [
        "    def f(self):\n        __tablename__ = \"rows\"\n",
        "    class Inner:\n        __tablename__ = \"rows\"\n",
        "    class Options:\n        db_table = \"rows\"\n",
        "    db_table = \"rows\"\n",
        "    pass\n\nclass Other:\n    __tablename__ = \"rows\"\n",
    ] {
        assert_candidate(&format!("{head}{body}"), &[]);
    }
}

#[test]
fn issue_255_a_subclass_of_a_class_that_names_its_table_is_a_model() {
    let parent =
        "from corp.library import Model\n\nclass User(Model):\n    __tablename__ = \"users\"\n";
    for (source, others) in [
        (format!("{parent}\nclass Row(User):\n    pass\n"), vec![]),
        (
            "from .users import User\n\nclass Row(User):\n    pass\n".to_owned(),
            vec![("app/users.py", parent)],
        ),
    ] {
        assert_row(&source, &others, OrmFlavor::SqlAlchemy, None);
        let a = row_in(&source, &others);
        assert_eq!(a.models["User"].table.name(), Some("users"));
        assert!(
            a.unresolved_candidates.is_empty(),
            "{:?}",
            a.unresolved_candidates
        );
    }
    // Under a Keras `Model` neither is.
    let keras = "from keras import Model\n\nclass User(Model):\n    __tablename__ = \"users\"\n\nclass Row(User):\n    pass\n";
    assert_no_row(keras, &[]);
    assert!(row_in(keras, &[]).models.is_empty());
}

#[test]
fn issue_255_one_branch_that_is_an_orms_base_is_enough() {
    let django = "from django.db.models import Model";
    for binding in [
        format!("try:\n    {django}\nexcept ImportError:\n    from corp.compat import Model"),
        format!("try:\n    {django}\nexcept ImportError:\n    class Model:\n        pass"),
        format!("try:\n    from corp.compat import Model\nexcept ImportError:\n    {django}"),
        format!("{django}\ntry:\n    from corp.compat import Model\nexcept ImportError:\n    pass"),
        "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\nfrom corp.library import Lite\nModel = db.Model if FULL else Lite".to_owned(),
    ] {
        let class = format!("{binding}\n\nclass Row(Model):\n");
        assert_row(&format!("{class}    __tablename__ = \"rows\"\n"), &[], OrmFlavor::SqlAlchemy, Some("rows"));
        assert_row(&format!("{class}    class Meta:\n        db_table = \"rows\"\n"), &[], OrmFlavor::Django, Some("rows"));
        // Which ORM's it is stays open, and so does the table.
        let apps = ("app/apps.py", "from django.apps import AppConfig\nclass C(AppConfig):\n    name = \"app\"\n");
        assert_row(&format!("{class}    pass\n"), &[apps], OrmFlavor::Unspecified, None);
    }
}

#[test]
fn issue_255_subclasses_of_an_unproven_model_are_candidates_too() {
    let a = row_in(
        "from corp.library import models\n\nclass Stamped(models.Model):\n    class Meta:\n        abstract = True\n\nclass Row(Stamped):\n    pass\n",
        &[],
    );
    assert!(a.models.is_empty());
    let (flavor, reason) = candidate(&a, "Row");
    assert_eq!(flavor, OrmFlavor::Django);
    assert!(reason.contains("inherited through `Stamped`"), "{reason}");
    // An abstract class has no table, so it is not listed itself.
    assert_eq!(a.unresolved_candidates.len(), 1);

    let a = row_in(
        "Model = make_base()\n\nclass Stamped(Model):\n    pass\n\nclass Row(Stamped):\n    pass\n",
        &[],
    );
    let (flavor, reason) = candidate(&a, "Row");
    assert_eq!(flavor, OrmFlavor::Unspecified);
    assert!(
        reason.contains("base `Model` (inherited through `Stamped`) is not shown"),
        "{reason}"
    );
}

#[test]
fn issue_255_a_subclass_of_a_candidate_takes_its_orm() {
    let a = row_in(
        "from tables import TableModel\n\nclass User(TableModel):\n    __tablename__ = \"u\"\n\nclass Row(User):\n    pass\n",
        &[],
    );
    assert_eq!(candidate(&a, "User").0, OrmFlavor::SqlAlchemy);
    assert_eq!(candidate(&a, "Row").0, OrmFlavor::SqlAlchemy);
}

#[test]
fn issue_255_an_unread_base_is_not_called_an_inherited_meta_option() {
    for binding in [
        "from django.db.models import *",
        "from django.db import models\nModel = models.Model",
    ] {
        let a = row_in(
            &format!("{binding}\n\nclass Row(Model):\n    pass\n"),
            &[(
                "app/apps.py",
                "from django.apps import AppConfig\nclass C(AppConfig):\n    name = \"app\"\n",
            )],
        );
        let TableName::Unresolved { reason } = &a.models["Row"].table else {
            panic!("{:?}", a.models["Row"]);
        };
        assert!(
            reason.starts_with("base `Model` does not resolve to one class"),
            "{reason}"
        );
    }
}

#[test]
fn issue_255_a_project_package_named_like_a_library_is_the_projects() {
    let files = |package: &str| {
        orm(&[
            (
                &format!("{package}/__init__.py"),
                "from django.db import models\n",
            ),
            (
                "shop/models.py",
                "from mesa import models\n\nclass Row(models.Model):\n    class Meta:\n        db_table = \"rows\"\n",
            ),
        ])
    };
    for package in ["mesa", "src/mesa"] {
        assert_eq!(
            files(package).models["Row"].table.name(),
            Some("rows"),
            "{package}"
        );
    }
    // A package deeper down is not what `from mesa import models` names.
    assert!(files("shop/ext/mesa").models.is_empty());
}

#[test]
fn issue_255_a_library_known_to_have_its_own_model_leaves_nothing_to_report() {
    for library in [
        "keras",
        "tf_keras",
        "tensorflow.keras",
        "torch",
        "torchvision",
        "pydantic",
        "mesa",
        "lmfit",
        "gurobipy",
        "peewee",
        "tortoise",
        "odoo",
        "openerp",
        "mongoengine",
        "pynamodb",
        "cassandra.cqlengine",
        "google.appengine.ext",
    ] {
        for source in [
            format!("from {library} import Model\n\nclass Row(Model):\n    pass\n"),
            format!("from {library}.models import Model\n\nclass Row(Model):\n    pass\n"),
            format!("from {library} import models\n\nclass Row(models.Model):\n    pass\n"),
            format!("from {library} import db\n\nclass Row(db.Model):\n    pass\n"),
        ] {
            assert_no_row(&source, &[]);
            assert!(
                row_in(&source, &[]).unresolved_candidates.is_empty(),
                "{source}"
            );
        }
    }
}

#[test]
fn issue_255_packages_that_hand_on_djangos_model_are_django() {
    for binding in [
        "from djongo.models import Model",
        "from django_mysql.models import Model",
        "from djongo import models\nModel = models.Model",
        "from django_mysql import models\nModel = models.Model",
    ] {
        assert_row(
            &format!(
                "{binding}\n\nclass Row(Model):\n    class Meta:\n        db_table = \"rows\"\n"
            ),
            &[],
            OrmFlavor::Django,
            Some("rows"),
        );
    }
}

// ── A base whose import matches several project files (#254 follow-up) ──

const ABSTRACT: &str = "from django.db import models\n\nclass Stamped(models.Model):\n    at = models.DateTimeField()\n    class Meta:\n        abstract = True\n";
const PLAIN: &str = "class Stamped:\n    pass\n";
const FIELD: &str = "    total = models.IntegerField()\n";

/// `shop/models.py` holding `source`, beside two files that are both
/// `core.base`.
fn beside_two_bases(source: &str, one: &str, two: &str) -> OrmAnalysis {
    orm(&[
        ("svc_a/core/__init__.py", ""),
        ("svc_a/core/base.py", one),
        ("svc_b/core/__init__.py", ""),
        ("svc_b/core/base/__init__.py", two),
        ("shop/__init__.py", ""),
        ("shop/models.py", source),
    ])
}

/// The name, ORM and reason of each candidate.
fn candidates(a: &OrmAnalysis) -> Vec<(&str, OrmFlavor, &str)> {
    a.unresolved_candidates
        .iter()
        .map(|c| match &c.table {
            TableName::Unresolved { reason } => (c.name.as_str(), c.flavor, reason.as_str()),
            table => panic!("{} has a table: {table:?}", c.name),
        })
        .collect()
}

fn ambiguous_reason(base: &str, module: &str) -> String {
    format!(
        "base `{base}` is imported from `{module}`, which matches more than one file in this \
         project, so whether the class is a model, and its table, are unknown"
    )
}

#[test]
fn a_class_whose_base_matches_two_project_files_is_a_candidate_that_says_so() {
    for (binding, base) in [
        ("from core.base import Stamped", "Stamped"),
        ("from core.base import Stamped as S", "S"),
        ("from core import base", "base.Stamped"),
        ("import core.base as b", "b.Stamped"),
        ("import core.base", "core.base.Stamped"),
    ] {
        let django = format!("from django.db import models\n{binding}\n\nclass Order({base}):\n");
        let reason = ambiguous_reason(base, "core.base");
        // It says something only a model says, whatever the two files hold.
        for (one, two) in [(ABSTRACT, ABSTRACT), (PLAIN, ""), ("", "")] {
            let a = beside_two_bases(&format!("{django}{FIELD}"), one, two);
            assert!(!a.models.contains_key("Order"), "{binding}");
            assert_eq!(
                candidates(&a),
                vec![("Order", OrmFlavor::Django, reason.as_str())],
                "{binding}"
            );
            assert_eq!(edges(&a), 0, "{binding}");
        }
        // It says nothing itself, but one of the two bases is a model.
        for (one, two) in [(ABSTRACT, ABSTRACT), (ABSTRACT, PLAIN), (PLAIN, ABSTRACT)] {
            let a = beside_two_bases(&format!("{django}    pass\n"), one, two);
            assert_eq!(
                candidates(&a),
                vec![("Order", OrmFlavor::Django, reason.as_str())],
                "{binding}"
            );
        }
        // Neither is: an ordinary class, as with any other base.
        let a = beside_two_bases(&format!("{django}    pass\n"), PLAIN, PLAIN);
        assert!(candidates(&a).is_empty(), "{binding}");
    }
}

#[test]
fn a_class_whose_base_only_another_service_has_is_a_candidate_that_says_so() {
    let source = |binding: &str, base: &str| {
        format!("from django.db import models\n{binding}\n\nclass Order({base}):\n{FIELD}")
    };
    for (binding, base) in [
        ("from core.base import Stamped", "Stamped"),
        ("from core import base", "base.Stamped"),
        ("import core.base as b", "b.Stamped"),
    ] {
        let source = source(binding, base);
        for from in ["svc_b/core/models.py", "svc_b/shop/models.py"] {
            let a = orm(&[
                ("svc_a/core/__init__.py", ""),
                ("svc_a/core/base.py", ABSTRACT),
                ("svc_b/core/__init__.py", ""),
                ("svc_b/shop/__init__.py", ""),
                (from, source.as_str()),
            ]);
            assert!(!a.models.contains_key("Order"), "{from}: {binding}");
            let reason = format!(
                "base `{base}` is imported from `core.base`, which matches only a file in another \
                 directory tree of this project, so whether the class is a model, and its table, \
                 are unknown"
            );
            assert_eq!(
                candidates(&a),
                vec![("Order", OrmFlavor::Django, reason.as_str())],
                "{from}: {binding}"
            );
        }
        // The application's base, from a test package of the same name.
        let a = orm(&[
            ("core/__init__.py", ""),
            ("core/base.py", ABSTRACT),
            ("tests/core/__init__.py", ""),
            ("tests/core/models.py", source.as_str()),
        ]);
        assert_eq!(a.models["Order"].flavor, OrmFlavor::Django, "{binding}");
        assert!(candidates(&a).is_empty(), "{binding}");
    }
}

#[test]
fn a_base_that_is_one_project_file_is_still_a_model() {
    let source = format!(
        "from django.db import models\nfrom svc_a.core.base import Stamped\n\nclass Order(Stamped):\n{FIELD}"
    );
    let a = beside_two_bases(&source, ABSTRACT, ABSTRACT);
    assert_eq!(a.models["Order"].flavor, OrmFlavor::Django);
    assert!(candidates(&a).is_empty());
}

#[test]
fn what_inherits_from_a_class_with_an_ambiguous_base_is_a_candidate_too() {
    let a = beside_two_bases(
        "from core.base import Stamped\n\nclass Order(Stamped):\n    pass\n\nclass Rush(Order):\n    pass\n",
        ABSTRACT,
        PLAIN,
    );
    let through = "base `Stamped` (inherited through `Order`) is imported from `core.base`, which \
                   matches more than one file in this project, so whether the class is a model, and its \
                   table, are unknown";
    assert_eq!(
        candidates(&a),
        vec![
            (
                "Order",
                OrmFlavor::Django,
                ambiguous_reason("Stamped", "core.base").as_str()
            ),
            ("Rush", OrmFlavor::Django, through),
        ]
    );
}

#[test]
fn an_ambiguous_import_behind_a_re_export_names_the_module_that_is_ambiguous() {
    let a = orm(&[
        ("svc_a/core/base.py", ABSTRACT),
        ("svc_b/core/base.py", ABSTRACT),
        ("shop/__init__.py", ""),
        ("shop/mixins.py", "from core.base import Stamped\n"),
        (
            "shop/models.py",
            "from .mixins import Stamped\n\nclass Order(Stamped):\n    pass\n",
        ),
    ]);
    assert_eq!(
        candidates(&a),
        vec![(
            "Order",
            OrmFlavor::Django,
            ambiguous_reason("Stamped", "core.base").as_str()
        )]
    );
}

#[test]
fn a_base_outside_the_tree_and_an_ambiguous_one_are_each_said_as_they_are() {
    let a = beside_two_bases(
        &format!(
            "from django.db import models\nfrom auditlog.models import Entry\nfrom core.base import Stamped\n\nclass Order(Entry, Stamped):\n{FIELD}"
        ),
        PLAIN,
        PLAIN,
    );
    assert_eq!(
        candidates(&a),
        vec![(
            "Order",
            OrmFlavor::Django,
            "base `Entry` (imported from `auditlog.models`) is not in the analysed tree, and base \
             `Stamped` is imported from `core.base`, which matches more than one file in this project, so \
             whether the class is a model, and its table, are unknown"
        )]
    );
}

#[test]
fn an_ambiguous_model_or_declarative_base_is_reported_as_ambiguous() {
    let flask = "from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\nModel = db.Model\n";
    let a = beside_two_bases(
        "from core.base import Model\n\nclass Order(Model):\n    pass\n",
        flask,
        flask,
    );
    assert_eq!(
        candidates(&a)
            .iter()
            .map(|(name, _, reason)| (*name, *reason))
            .collect::<Vec<_>>(),
        vec![("Order", ambiguous_reason("Model", "core.base").as_str())]
    );

    let declarative = "from sqlalchemy.orm import declarative_base\nBase = declarative_base()\n";
    for body in ["    __tablename__ = \"orders\"\n", "    pass\n"] {
        let a = beside_two_bases(
            &format!("from core.base import Base\n\nclass Order(Base):\n{body}"),
            declarative,
            "",
        );
        assert!(a.models.is_empty(), "{body}");
        assert_eq!(
            candidates(&a),
            vec![(
                "Order",
                OrmFlavor::SqlAlchemy,
                ambiguous_reason("Base", "core.base").as_str()
            )],
            "{body}"
        );
    }
}

/// A second `core/base.py` leaves a class a model when the importing file's
/// place says which one is meant, and a candidate when it does not.
#[test]
fn the_importing_files_place_decides_a_base_that_several_files_match() {
    let models = "from core.base import Stamped\n\nclass Order(Stamped):\n    pass\n";
    let with = |paths: &[&str], from: &str| {
        let bases = paths.iter().map(|path| (*path, ABSTRACT));
        orm(&bases.chain([(from, models)]).collect::<Vec<_>>())
    };
    for (paths, from) in [
        // A copy beside the real tree.
        (["core/base.py", "docs/core/base.py"], "shop/models.py"),
        // Each service has its own.
        (
            ["svc_a/core/base.py", "svc_b/core/base.py"],
            "svc_b/shop/models.py",
        ),
        // Beside the importing file only.
        (["shop/core/base.py", "docs/core/base.py"], "shop/models.py"),
    ] {
        let a = with(&paths, from);
        assert_eq!(a.models["Order"].flavor, OrmFlavor::Django, "{paths:?}");
        assert!(candidates(&a).is_empty(), "{paths:?}");
    }
    let reason = ambiguous_reason("Stamped", "core.base");
    for (paths, from) in [
        // In trees that do not hold the importing file.
        (
            ["svc_a/core/base.py", "svc_b/core/base.py"],
            "shop/models.py",
        ),
        // Two directories above it.
        (["core/base.py", "svc/core/base.py"], "svc/shop/models.py"),
        // Beside it and above it.
        (["core/base.py", "shop/core/base.py"], "shop/models.py"),
    ] {
        let a = with(&paths, from);
        assert!(!a.models.contains_key("Order"), "{paths:?}");
        assert_eq!(
            candidates(&a),
            vec![("Order", OrmFlavor::Django, reason.as_str())],
            "{paths:?}"
        );
    }
}

#[test]
fn a_base_star_imported_from_a_module_that_lists_it_in_dunder_all_is_followed() {
    let files = |all: &str| {
        orm(&[
            ("core/__init__.py", ""),
            ("core/stamped.py", ABSTRACT),
            (
                "core/base.py",
                &format!("from .stamped import Stamped\n\n__all__ = {all}\n"),
            ),
            ("shop/__init__.py", ""),
            (
                "shop/models.py",
                "from core.base import *\n\nclass Order(Stamped):\n    pass\n",
            ),
        ])
    };
    assert_eq!(
        files("[\"Stamped\"]").models["Order"].flavor,
        OrmFlavor::Django
    );
    assert!(!files("[\"other\"]").models.contains_key("Order"));
}

#[test]
fn an_ambiguous_base_of_a_namespace_package_is_not_said_to_be_outside() {
    // No `core/__init__.py`, so `core` itself is no file, in either form.
    let files = |source: &str| {
        orm(&[
            ("svc_a/core/base.py", ABSTRACT),
            ("svc_b/core/base.py", ABSTRACT),
            ("shop/__init__.py", ""),
            ("shop/models.py", source),
        ])
    };
    let a = files(&format!(
        "from django.db import models\nfrom core import base\n\nclass Order(base.Stamped):\n{FIELD}"
    ));
    let reason = ambiguous_reason("base.Stamped", "core.base");
    assert_eq!(
        candidates(&a),
        vec![("Order", OrmFlavor::Django, reason.as_str())]
    );
    // Beside a model base it leaves the class a model with no default table.
    let a = files(
        "from django.db import models\nfrom core import base\n\nclass Order(base.Stamped, models.Model):\n    pass\n",
    );
    assert_eq!(a.models["Order"].table.name(), None);
}

#[test]
fn an_abstract_class_with_an_ambiguous_base_passes_the_doubt_on() {
    let a = beside_two_bases(
        "from core.base import Stamped\n\nclass Shared(Stamped):\n    class Meta:\n        abstract = True\n\nclass Order(Shared):\n    pass\n",
        ABSTRACT,
        PLAIN,
    );
    let listed = candidates(&a);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].0, "Order");
    assert!(
        listed[0].2.starts_with(
            "base `Stamped` (inherited through `Shared`) is imported from `core.base`"
        ),
        "{listed:?}"
    );
}

#[test]
fn a_base_from_an_ambiguous_star_import_leaves_no_candidate() {
    let source = format!(
        "from django.db import models\nfrom core.base import *\n\nclass Order(Stamped):\n{FIELD}"
    );
    assert!(candidates(&beside_two_bases(&source, ABSTRACT, ABSTRACT)).is_empty());
}

#[test]
fn an_ambiguous_base_that_is_a_candidate_in_one_file_makes_a_candidate() {
    let entry = format!(
        "from django.db import models\nfrom auditlog.models import Entry\n\nclass Stamped(Entry):\n{FIELD}"
    );
    let a = beside_two_bases(
        "from core.base import Stamped\n\nclass Order(Stamped):\n    pass\n",
        &entry,
        PLAIN,
    );
    let names: Vec<&str> = candidates(&a).iter().map(|c| c.0).collect();
    assert_eq!(names, vec!["Order", "Stamped"]);
}

#[test]
fn models_of_other_python_orms_are_not_recognised() {
    for import in [
        "from tortoise.models import Model",
        "from peewee import Model",
        "import peewee\nModel = peewee.Model",
        "from playhouse.signals import Model",
        "from ormar import Model",
        "from pynamodb.models import Model",
        "from cassandra.cqlengine.models import Model",
        "from umongo import Model",
        "from redis_om import HashModel as Model",
    ] {
        assert_no_row(&format!("{import}\n\nclass Row(Model):\n    pass\n"), &[]);
        assert_no_row(
            &format!("{import}\n\nclass Base(Model):\n    pass\n\nclass Row(Base):\n    pass\n"),
            &[],
        );
    }
    // Peewee took `Meta.db_table` as Django does.
    for import in [
        "from peewee import Model",
        "from playhouse.signals import Model",
    ] {
        assert_no_row(
            &format!(
                "{import}\n\nclass Row(Model):\n    class Meta:\n        db_table = \"rows\"\n"
            ),
            &[],
        );
    }
    // Written `models.Model`, with an `apps.py` that would name a Django table.
    let apps = (
        "app/apps.py",
        "from django.apps import AppConfig\nclass C(AppConfig):\n    name = \"app\"\n",
    );
    for source in [
        "from tortoise import fields, models\n\nclass Row(models.Model):\n    id = fields.IntField(primary_key=True)\n    class Meta:\n        table = \"rows\"\n",
        "from odoo import fields, models\n\nclass Row(models.Model):\n    _name = \"res.row\"\n    name = fields.Char()\n",
    ] {
        assert_no_row(source, &[]);
        assert_no_row(source, &[apps]);
    }
}

#[test]
fn issue_255_a_tablename_under_a_keras_model_is_a_candidate_and_no_model() {
    assert_candidate(&row_with_tablename("from keras import Model"), &[]);
    let plain = row_in(&row_with_tablename("class Model:\n    pass"), &[]);
    assert!(plain.models.is_empty() && plain.unresolved_candidates.is_empty());
}

// ── a base written `<object>.Model` (#343) ──────────────────────────────

/// The database object need not be called `db`, nor be imported by itself.
#[test]
fn issue_343_the_model_of_a_database_object_is_a_base_whatever_the_object_is_called() {
    let ext = [(
        "app/extensions.py",
        "from flask_sqlalchemy import SQLAlchemy\ndatabase = SQLAlchemy()\ndb = database\n",
    )];
    for (binding, base) in [
        ("from app.extensions import db", "db.Model"),
        ("from app.extensions import database", "database.Model"),
        ("from app import extensions", "extensions.db.Model"),
        ("import app.extensions", "app.extensions.db.Model"),
        ("from app.extensions import db as sa_db", "sa_db.Model"),
        ("from . import extensions as ext", "ext.db.Model"),
        ("from app.extensions import *", "database.Model"),
        (
            "from flask_sqlalchemy import SQLAlchemy\nstore = SQLAlchemy()",
            "store.Model",
        ),
        (
            "from flask_sqlalchemy import SQLAlchemy\n\nclass Pooled(SQLAlchemy): pass\n\n\
             store = Pooled()",
            "store.Model",
        ),
        (
            "from flask_sqlalchemy import SQLAlchemy\ntry:\n    store = SQLAlchemy(app)\n\
             except RuntimeError:\n    store = SQLAlchemy()",
            "store.Model",
        ),
    ] {
        let source = |body: &str| format!("{binding}\n\nclass Row({base}):\n    {body}\n");
        assert_row(&source("pass"), &ext, OrmFlavor::SqlAlchemy, Some("row"));
        let named = source("__tablename__ = \"rows\"");
        assert_row(&named, &ext, OrmFlavor::SqlAlchemy, Some("rows"));
        // Through a base class of the project's.
        let abstract_base = format!(
            "{binding}\n\nclass Kept({base}):\n    __abstract__ = True\n\nclass Row(Kept): pass\n"
        );
        assert_row(&abstract_base, &ext, OrmFlavor::SqlAlchemy, Some("row"));
    }
    let appbuilder = "from flask_appbuilder import SQLA\nstore = SQLA()\n\n\
                      class Row(store.Model):\n    __tablename__ = \"rows\"\n";
    assert_row(appbuilder, &[], OrmFlavor::SqlAlchemy, Some("rows"));
}

/// `Model` after a dot says nothing of itself.
#[test]
fn issue_343_the_model_of_anything_else_is_no_base() {
    let others = [
        ("app/ml.py", "class Model:\n    pass\n"),
        (
            "app/half.py",
            "from flask_sqlalchemy import SQLAlchemy\n\nclass Fake: pass\n\nif FLAG:\n    \
             store = SQLAlchemy()\nelse:\n    store = Fake()\n",
        ),
        (
            "app/held.py",
            "from flask_sqlalchemy import SQLAlchemy\n\nclass Ext:\n    db = SQLAlchemy()\n\n\
             ext = Ext()\n",
        ),
    ];
    for (binding, base) in [
        ("from corp import make\nstore = make()", "store.Model"),
        ("import keras", "keras.Model"),
        ("from tensorflow import keras as nn", "nn.Model"),
        ("from app import ml", "ml.Model"),
        ("from app.half import store", "store.Model"),
        ("from app.held import ext", "ext.db.Model"),
        ("from app.missing import database", "database.Model"),
        ("", "database.Model"),
    ] {
        let source = format!("{binding}\n\nclass Row({base}):\n    pass\n");
        assert_no_row(&source, &others);
    }
    // One that names a table under an unread base is still only reported.
    let a = orm(&[(
        "app/models.py",
        "from corp.db import database\n\nclass Row(database.Model):\n    __tablename__ = \"rows\"\n",
    )]);
    assert!(a.models.is_empty(), "{:?}", a.models);
    assert_eq!(a.unresolved_candidates.len(), 1);
}

/// Two services with a `User` each: which one a query means is not known,
/// however the base is spelled, so neither is a model (#343).
#[test]
fn issue_343_a_model_of_any_database_object_is_the_rival_of_its_namesake() {
    let plain = "from sqlalchemy.orm import DeclarativeBase\n\nclass Base(DeclarativeBase): pass\n\n\
                 class User(Base):\n    __tablename__ = \"users\"\n";
    let django = "from django.db import models\n\nclass User(models.Model): pass\n";
    let query = "from svc.models import User\n\ndef listed(session):\n    \
                 return session.query(User).all()\n";
    for object in ["db", "database"] {
        let web = format!(
            "from flask_sqlalchemy import SQLAlchemy\n{object} = SQLAlchemy()\n\n\
             class User({object}.Model): pass\n"
        );
        for other in [plain, django] {
            let a = orm(&[
                ("svc/models.py", other),
                ("svc/api.py", query),
                ("web/models.py", &web),
            ]);
            let mut rivals: Vec<_> = a.rivals.iter().map(|m| m.file.as_str()).collect();
            rivals.sort_unstable();
            assert_eq!(rivals, ["svc/models.py", "web/models.py"], "{object}");
            assert_eq!(a.ambiguous, ["User"], "{object}");
            assert!(a.models.is_empty() && a.accesses.is_empty(), "{object}");
        }
    }
}
