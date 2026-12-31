//! What a class's `Model` base is bound to (#255).
//!
//! `Model` is the base Django, Flask-SQLAlchemy and Flask-AppBuilder share,
//! and equally what Keras, Mesa and Peewee call theirs. Whether a base written
//! `Model`, `models.Model` or `db.Model` is an ORM's is read from what binds
//! it, followed through assignments, classes, project modules and star
//! imports, never from the name.

use std::collections::HashMap;

use cartograph_parser::model::{
    AssignedValue, Callee, FileAnalysis, Import, Span, Symbol, SymbolKind,
};

use crate::flask_tables::{TableNames, of_a_subclass, on_a_model_class};
use crate::handlers::join_specifier;
use crate::imports::ModuleIndex;
use crate::orm::{
    checker_only, declares_declarative_base, import_binds, is_declarative_callee, module_is_in,
    runtime_declarations, within,
};

/// The base name more than one ORM uses, and plenty of other libraries too,
/// so the name alone decides nothing.
///
/// `Model` is `Django`'s conventional import (`from django.db.models import
/// Model`) and equally `Flask-SQLAlchemy`'s and `Flask-AppBuilder`'s. Reading
/// it as `Django` cost every Superset and Airflow model its table at M07: the
/// class was searched for a `Meta.db_table` it does not have while its
/// `__tablename__` sat one line below. It is also what Keras calls a neural
/// network, and reading it as *some* ORM's made each of those a phantom model
/// that removed a real namesake as ambiguous (#255).
const SHARED_BASE: &str = "Model";

/// `Django`'s model base, as nearly every model file writes it.
const DJANGO_BASE: &str = "models.Model";

/// `Flask-SQLAlchemy`'s model base, as nearly every model file writes it.
const FLASK_SQLALCHEMY_BASE: &str = "db.Model";

/// `SQLAlchemy` 2.0's base class. No other library uses the name, so it is
/// read by its spelling.
const DECLARATIVE_BASE: &str = "DeclarativeBase";

/// Libraries known to have a `Model` that is neither Django's nor
/// `SQLAlchemy`'s.
///
/// A name imported from one is not an ORM base Cartograph reads, and nothing
/// is left to report. A library that is not listed is one this analysis knows
/// nothing about: a class under its `Model` is no model either, but is
/// reported as an unresolved candidate.
const OTHER_LIBRARIES: [&str; 18] = [
    "cassandra",
    "google.appengine",
    "gurobipy",
    "keras",
    "lmfit",
    "mesa",
    "mongoengine",
    "odoo",
    "openerp",
    "peewee",
    "playhouse",
    "pydantic",
    "pynamodb",
    "tensorflow",
    "tf_keras",
    "torch",
    "torchvision",
    "tortoise",
];

/// Packages whose model bases are all in [`exported_model_base`], so that any
/// other name they export is not one.
const ORM_LIBRARIES: [&str; 5] = [
    "django.db",
    "sqlalchemy",
    "sqlmodel",
    "flask_sqlalchemy",
    "flask_appbuilder",
];

/// Other modules that are never looked for in the project.
const KNOWN_MODULES: [&str; 4] = [
    "django.contrib.gis.db",
    "djongo",
    "typing",
    "typing_extensions",
];

/// Modules whose `import *` binds their ORM's `Model`. Exact, because a
/// submodule need not: `django.db.models.fields` lists only fields.
const MODEL_STAR_MODULES: [&str; 5] = [
    "django.db.models",
    "django.db.models.base",
    "django.contrib.gis.db.models",
    "flask_appbuilder",
    "flask_appbuilder.models.sqla",
];

/// How many names deep one is followed. A cycle ends by itself; this bounds
/// the recursion.
const MAX_TRACE_DEPTH: usize = 64;

/// What a recognised base tells us about which ORM a class belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaseEvidence {
    /// The base belongs to `Django` alone.
    Django,
    /// The base belongs to `SQLAlchemy` alone.
    SqlAlchemy,
    /// Not every binding says the same ORM: two name different ones, or one
    /// branch is an ORM's and another is not read. The class's own
    /// declarations decide.
    Either,
}

/// What a base turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaseVerdict {
    /// An ORM's model base.
    Orm(BaseEvidence),
    /// Shown to be something else.
    Other,
    /// Neither: some binding cannot be followed, or two disagree.
    Unproven,
}

/// One thing a name or an expression can be when the program runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Thing {
    /// An ORM's model base class.
    Orm(BaseEvidence),
    /// `Flask-SQLAlchemy`'s `SQLAlchemy` class, or a subclass of it.
    DatabaseClass(TableNames),
    /// An instance of that class, whose `Model` is a declarative base.
    Database(TableNames),
    /// That `Model`: `SQLAlchemy`'s declarative base, one that may name tables.
    DatabaseModel(TableNames),
    /// The `SQLModel` of `sqlmodel`, or a project class deriving from it.
    /// Deriving from it makes no model by itself, so to every other question it
    /// is something else; see [`crate::sqlmodel`] (#321).
    SqlModel { itself: bool },
    /// A module of the project, by path.
    Module(String),
    /// A dotted path inside the project that is no file: a package without an
    /// `__init__.py`.
    Package(String),
    /// A dotted path outside the analysed tree.
    Outside(String),
    /// A class of the project with no base at all.
    Bare,
    /// Any other class or function of the project that is no ORM's base.
    Plain,
    /// `object` or `None`, what stands in for a library that is missing.
    Placeholder,
    /// Not followed.
    Unknown,
}

impl Thing {
    /// Whether this is known not to be an ORM's model base.
    fn is_other(&self) -> bool {
        match self {
            Self::Bare
            | Self::Plain
            | Self::Module(_)
            | Self::SqlModel { .. }
            | Self::Database(_)
            | Self::DatabaseClass(_) => true,
            Self::Outside(path) => {
                is_in_any(path, &OTHER_LIBRARIES) || is_in_any(path, &ORM_LIBRARIES)
            }
            Self::Orm(_)
            | Self::DatabaseModel(_)
            | Self::Package(_)
            | Self::Placeholder
            | Self::Unknown => false,
        }
    }

    /// The ORM whose model base this is.
    fn evidence(&self) -> Option<BaseEvidence> {
        match self {
            Self::Orm(evidence) => Some(*evidence),
            Self::DatabaseModel(_) => Some(BaseEvidence::SqlAlchemy),
            _ => None,
        }
    }
}

fn is_in_any(module: &str, packages: &[&str]) -> bool {
    packages.iter().any(|package| module_is_in(module, package))
}

/// What `module` exports as `name`, when that is an ORM's model base or the
/// class whose instances have one.
///
/// `Flask-SQLAlchemy`'s and `Flask-AppBuilder`'s `Model` are `SQLAlchemy`'s
/// declarative base under their own name; `djongo` and `django_mysql` hand on
/// Django's.
fn exported_model_base(module: &str, name: &str) -> Option<Thing> {
    const DJANGO: [&str; 4] = [
        "django.db.models",
        "django.contrib.gis.db.models",
        "djongo.models",
        "django_mysql.models",
    ];
    const FLASK: [&str; 2] = ["flask_appbuilder", "flask_sqlalchemy"];
    match name {
        "Model" if is_in_any(module, &DJANGO) => Some(Thing::Orm(BaseEvidence::Django)),
        "Model" if is_in_any(module, &FLASK) => Some(Thing::Orm(BaseEvidence::SqlAlchemy)),
        "DeclarativeBase" | "DeclarativeBaseNoMeta" if module_is_in(module, "sqlalchemy") => {
            Some(Thing::Orm(BaseEvidence::SqlAlchemy))
        }
        "SQLAlchemy" if module_is_in(module, "flask_sqlalchemy") => {
            Some(Thing::DatabaseClass(TableNames::AfterTheClass(Vec::new())))
        }
        "SQLModel" if module_is_in(module, "sqlmodel") => Some(Thing::SqlModel { itself: true }),
        // Its `Model` named tables through Flask-SQLAlchemy's metaclass, and
        // since version 5 is a plain declarative base.
        "SQLA" if module_is_in(module, "flask_appbuilder") => Some(Thing::DatabaseClass(
            TableNames::NotKnown("not every version of Flask-AppBuilder names one".into()),
        )),
        _ => None,
    }
}

/// What all of `things` together prove. Every one must be an ORM's model base,
/// and there must be one; a placeholder beside something else is no rival,
/// because it only stands in while the library is missing.
fn judge(things: &[Thing]) -> BaseVerdict {
    let mut evidence: Option<BaseEvidence> = None;
    let (mut orm, mut other, mut count) = (0, 0, 0);
    for thing in things.iter().filter(|t| **t != Thing::Placeholder) {
        count += 1;
        if let Some(proven) = thing.evidence() {
            orm += 1;
            evidence = Some(match evidence {
                Some(known) if known != proven => BaseEvidence::Either,
                _ => proven,
            });
        } else if thing.is_other() {
            other += 1;
        }
    }
    match evidence {
        Some(evidence) if orm == count => BaseVerdict::Orm(evidence),
        None if other == count && !things.is_empty() => BaseVerdict::Other,
        _ => BaseVerdict::Unproven,
    }
}

/// Whether each of `things` is a `SQLModel`, and there is one.
fn are_sqlmodel(things: &[Thing]) -> bool {
    let mut bound = things
        .iter()
        .filter(|t| **t != Thing::Placeholder)
        .peekable();
    bound.peek().is_some() && bound.all(|t| matches!(t, Thing::SqlModel { .. }))
}

/// The things a name can be when only one of `branches` runs, as in a
/// `try`/`except ImportError` or an `a if x else b`.
///
/// One branch that is an ORM's model base is enough when nothing shows another
/// to be something else: a name from a library that is not read, or a class
/// with no base that stands in for the real one. Which ORM it is then stays
/// open.
fn alternatives(branches: Vec<Vec<Thing>>) -> Vec<Thing> {
    let is_orm = |branch: &Vec<Thing>| matches!(judge(branch), BaseVerdict::Orm(_));
    let things = || branches.iter().flatten();
    if branches.iter().any(is_orm)
        && things().any(|t| t.evidence().is_none() && *t != Thing::Placeholder)
        && things().all(|t| *t == Thing::Bare || !t.is_other())
    {
        return vec![Thing::Orm(BaseEvidence::Either)];
    }
    branches.into_iter().flatten().collect()
}

/// [`judge`], for a base as written.
///
/// `models.Model` and `db.Model` are the conventional spellings of Django's
/// and Flask-SQLAlchemy's, so where the binding cannot be followed they are
/// still read as those, unless something speaks against it: a binding known
/// to be something else, or, for `models`, every binding being a module of a
/// library other than Django. An import of `models` says which module it is;
/// one of `db` from an unread library does not say what the object is.
fn judge_written(written: &str, things: &[Thing]) -> BaseVerdict {
    let verdict = judge(things);
    let (BaseVerdict::Unproven | BaseVerdict::Orm(BaseEvidence::Either), Some(conventional)) =
        (verdict, conventional_evidence(written))
    else {
        return verdict;
    };
    let mut bound = things
        .iter()
        .filter(|t| **t != Thing::Placeholder)
        .peekable();
    let elsewhere = written == DJANGO_BASE
        && bound.peek().is_some()
        && bound.all(|t| matches!(t, Thing::Outside(_)));
    if elsewhere || things.iter().any(Thing::is_other) {
        BaseVerdict::Unproven
    } else {
        BaseVerdict::Orm(conventional)
    }
}

/// The ORM a base's spelling stands for by convention.
pub(crate) fn conventional_evidence(written: &str) -> Option<BaseEvidence> {
    match written {
        DJANGO_BASE => Some(BaseEvidence::Django),
        FLASK_SQLALCHEMY_BASE | DECLARATIVE_BASE => Some(BaseEvidence::SqlAlchemy),
        _ => None,
    }
}

/// Whether a class with this base was always taken for a model, so that not
/// taking it for one has to be reported.
pub(crate) fn is_model_spelling(base: &str) -> bool {
    base == SHARED_BASE || conventional_evidence(base).is_some()
}

type Key = (String, String);

/// Follows names to an ORM's model base.
///
/// Every module-level binding of a name that runs is one thing it can be. An
/// import inside a function or a class binds nothing at module level, and one
/// under `if TYPE_CHECKING:` does not run; neither is counted.
///
/// One value serves a whole analysis: each name of each file is worked out
/// once. Without an index only the file itself is read.
pub(crate) struct ModelTrace<'i, 'f> {
    index: Option<&'i ModuleIndex<'f>>,
    /// Answers that hold whoever asks.
    settled: HashMap<Key, Vec<Thing>>,
    /// Answers worked out inside a cycle, good only until the question that
    /// entered it is answered.
    passing: HashMap<Key, Vec<Thing>>,
    /// The names being worked out, outermost first.
    running: Vec<Key>,
    /// The outermost of `running` that the answer in progress read before it
    /// was known. `usize::MAX` for none.
    reached: usize,
    /// Every Python path of the project, for [`Self::in_project`].
    paths: Option<Vec<String>>,
}

impl<'i, 'f> ModelTrace<'i, 'f> {
    pub(crate) fn new(index: Option<&'i ModuleIndex<'f>>) -> Self {
        Self {
            index,
            settled: HashMap::new(),
            passing: HashMap::new(),
            running: Vec::new(),
            reached: usize::MAX,
            paths: None,
        }
    }

    /// What a class's base is, when it is one this module reads: written
    /// `Model`, `models.Model`, `db.Model` or `DeclarativeBase`, or imported
    /// as `Model` and renamed (`from django.db.models import Model as M`).
    ///
    /// Written `database.Model` or `extensions.db.Model`, it is one only when it
    /// is shown to be a database object's (#343). Anything else of that shape,
    /// `keras.Model` among it, was never taken for a model, and still says
    /// nothing.
    pub(crate) fn base(&mut self, file: &FileAnalysis, base: &str) -> Option<BaseVerdict> {
        let imported_as_model = || {
            file.imports
                .iter()
                .flat_map(|import| &import.named)
                .any(|n| n.imported == SHARED_BASE && n.local.as_deref() == Some(base))
        };
        if !is_model_spelling(base) && !imported_as_model() {
            let is_a_member = base
                .rsplit_once('.')
                .is_some_and(|(_, member)| member == SHARED_BASE);
            return (is_a_member && self.is_a_databases_model(file, base))
                .then_some(BaseVerdict::Orm(BaseEvidence::SqlAlchemy));
        }
        let things = self.written(file, base);
        Some(judge(&things))
    }

    /// Whether every binding of a base that runs is the `Model` of a
    /// Flask-SQLAlchemy database object, and there is one.
    fn is_a_databases_model(&mut self, file: &FileAnalysis, base: &str) -> bool {
        let things = self.written(file, base);
        let mut things = things
            .iter()
            .filter(|t| **t != Thing::Placeholder)
            .peekable();
        things.peek().is_some() && things.all(|t| matches!(t, Thing::DatabaseModel(_)))
    }

    /// Whether the base of a class is the `Model` of a Flask-SQLAlchemy database
    /// object, and whether that names the tables of its models (#329). `None`
    /// when it is not known to be one.
    pub(crate) fn table_names(&mut self, file: &FileAnalysis, base: &str) -> Option<TableNames> {
        let things = self.written(file, base);
        let mut things = things.iter().filter(|t| **t != Thing::Placeholder);
        let Thing::DatabaseModel(names) = things.next()? else {
            return None;
        };
        things
            .all(|t| matches!(t, Thing::DatabaseModel(other) if other == names))
            .then(|| names.clone())
    }

    /// Whether every binding of a base that runs is `sqlmodel`'s `SQLModel` or a
    /// class deriving from it, and there is one.
    fn is_sqlmodel(&mut self, file: &FileAnalysis, base: &str) -> bool {
        are_sqlmodel(&self.written(file, base))
    }

    /// Whether a base is `sqlmodel`'s `SQLModel`, not a class of the project that
    /// derives from it.
    pub(crate) fn is_sqlmodel_itself(&mut self, file: &FileAnalysis, base: &str) -> bool {
        let things = self.written(file, base);
        are_sqlmodel(&things) && !things.contains(&Thing::SqlModel { itself: false })
    }

    /// The base that makes a class a `SQLModel`, when one does (#321).
    pub(crate) fn sqlmodel_base(&mut self, file: &FileAnalysis, class: &Symbol) -> Option<String> {
        let mut bases = class.bases.iter();
        bases.find(|base| self.is_sqlmodel(file, base)).cloned()
    }

    /// What a base proves, however it is written.
    pub(crate) fn verdict(&mut self, file: &FileAnalysis, base: &str) -> BaseVerdict {
        judge(&self.written(file, base))
    }

    /// The things a name or dotted name written in `file` can be. A
    /// conventional spelling that [`judge_written`] accepts is what it says.
    fn written(&mut self, file: &FileAnalysis, written: &str) -> Vec<Thing> {
        if written == DECLARATIVE_BASE {
            return vec![Thing::Orm(BaseEvidence::SqlAlchemy)];
        }
        let mut parts = written.split('.');
        let head = parts.next().unwrap_or(written);
        let mut things = self.name(file, head);
        if things.is_empty() && matches!(written, "object" | "None") {
            return vec![Thing::Placeholder];
        }
        for part in parts {
            things = distinct(
                things
                    .iter()
                    .flat_map(|thing| self.attribute(file, thing, part))
                    .collect(),
            );
        }
        let is_a_databases = |t: &Thing| matches!(t, Thing::DatabaseModel(_));
        let traced = things.iter().any(is_a_databases)
            && things
                .iter()
                .all(|t| is_a_databases(t) || *t == Thing::Placeholder);
        if !traced
            && conventional_evidence(written).is_some()
            && let BaseVerdict::Orm(evidence) = judge_written(written, &things)
        {
            return vec![Thing::Orm(evidence)];
        }
        things
    }

    /// The things a module-level name of `file` can be; empty when nothing
    /// binds it.
    fn name(&mut self, file: &FileAnalysis, name: &str) -> Vec<Thing> {
        let key = (file.path.clone(), name.to_owned());
        if let Some(known) = self.settled.get(&key) {
            return known.clone();
        }
        if let Some(known) = self.passing.get(&key) {
            self.reached = 0;
            return known.clone();
        }
        if let Some(at) = self.running.iter().position(|running| *running == key) {
            // A cycle adds no binding.
            self.reached = self.reached.min(at);
            return Vec::new();
        }
        let at = self.running.len();
        if at >= MAX_TRACE_DEPTH {
            self.reached = 0;
            return vec![Thing::Unknown];
        }
        self.running.push(key.clone());
        let before = std::mem::replace(&mut self.reached, usize::MAX);
        let things = distinct(self.bindings(file, name));
        self.running.pop();
        if self.reached >= at {
            self.settled.insert(key, things.clone());
            self.reached = before;
        } else {
            self.passing.insert(key, things.clone());
            self.reached = self.reached.min(before);
        }
        if at == 0 {
            self.passing.clear();
            self.reached = usize::MAX;
        }
        things
    }

    fn bindings(&mut self, file: &FileAnalysis, name: &str) -> Vec<Thing> {
        let mut found: Vec<(Span, Vec<Thing>)> = Vec::new();
        for declaration in runtime_declarations(file, name) {
            // `class Model(Model)` and `Model = Model` extend whatever bound
            // the name before, so the other bindings decide.
            let extends = declaration.bases.iter().any(|base| base == name)
                || matches!(&declaration.assigned, Some(AssignedValue::Name { name: n }) if n == name);
            if !extends {
                found.push((declaration.span, self.declaration(file, declaration)));
            }
        }
        for import in module_imports(file).filter(|import| import_binds(import, name)) {
            found.push((import.span, self.import(file, import, name)));
        }
        if file
            .name_bindings
            .iter()
            .any(|b| b.name == name && b.function.is_none() && b.class.is_none())
        {
            return vec![Thing::Unknown];
        }
        if found.is_empty() {
            return self.star(file, name);
        }
        // `Model = object` as the last word, not under an `except` or an `if`,
        // is what runs.
        if let Some((span, things)) = found.iter().max_by_key(|(span, _)| span.start_line)
            && span.start_column == 1
            && things.as_slice() == [Thing::Placeholder]
        {
            return vec![Thing::Placeholder];
        }
        found.sort_by_key(|(span, _)| (span.start_line, span.start_column));
        // Written at column 1 after another, a binding replaces it.
        let one_runs = found.iter().skip(1).all(|(span, _)| span.start_column > 1);
        let branches = found.into_iter().map(|(_, things)| things);
        if one_runs {
            alternatives(branches.collect())
        } else {
            branches.flatten().collect()
        }
    }

    fn declaration(&mut self, file: &FileAnalysis, declaration: &Symbol) -> Vec<Thing> {
        if declares_declarative_base(file, declaration) {
            return vec![Thing::Orm(BaseEvidence::SqlAlchemy)];
        }
        match declaration.kind {
            SymbolKind::Class => vec![self.class(file, declaration)],
            SymbolKind::Variable => match (&declaration.assigned, declaration.value_span) {
                (Some(value), _) => self.value(file, value),
                (None, Some(value)) => file
                    .calls
                    .iter()
                    .find(|call| call.span == value)
                    .map_or_else(
                        || vec![Thing::Unknown],
                        |call| vec![self.call(file, &call.callee, Some(value))],
                    ),
                (None, None) => vec![Thing::Unknown],
            },
            _ => vec![Thing::Plain],
        }
    }

    /// A class is what its bases make it. One this analysis cannot read, or a
    /// decorator, may make it anything.
    fn class(&mut self, file: &FileAnalysis, class: &Symbol) -> Thing {
        let mut plain = class.decorators.is_empty();
        for base in &class.bases {
            let things = self.written(file, base);
            if let [Thing::DatabaseClass(names)] = things.as_slice() {
                return Thing::DatabaseClass(of_a_subclass(file, class, names));
            }
            if are_sqlmodel(&things) {
                return Thing::SqlModel { itself: false };
            }
            match judge(&things) {
                BaseVerdict::Orm(evidence) => return Thing::Orm(evidence),
                BaseVerdict::Other => {}
                BaseVerdict::Unproven => plain = false,
            }
        }
        for base in &class.other_bases {
            // `class Model(declarative_base())`.
            if let Some(callee) = base
                && let made @ Thing::Orm(_) = self.call(file, callee, None)
            {
                return made;
            }
            plain = false;
        }
        match plain {
            true if class.bases.iter().all(|base| base == "object") => Thing::Bare,
            true => Thing::Plain,
            false => Thing::Unknown,
        }
    }

    fn value(&mut self, file: &FileAnalysis, value: &AssignedValue) -> Vec<Thing> {
        match value {
            AssignedValue::Name { name } => match self.written(file, name) {
                things if things.is_empty() => vec![Thing::Unknown],
                things => things,
            },
            AssignedValue::Choice { values } => {
                alternatives(values.iter().map(|value| self.value(file, value)).collect())
            }
            // `typing.cast` returns its second argument.
            AssignedValue::Cast { function, value } => {
                let called = self.written(file, function);
                if matches!(called.as_slice(), [Thing::Outside(path)]
                    if path == "typing.cast" || path == "typing_extensions.cast")
                {
                    self.value(file, value)
                } else {
                    vec![Thing::Unknown]
                }
            }
        }
    }

    /// What calling `callee` returns: a declarative base from
    /// `declarative_base()` or a database object's `make_declarative_base()`,
    /// a database object from `SQLAlchemy()`. `at` is the call.
    fn call(&mut self, file: &FileAnalysis, callee: &Callee, at: Option<Span>) -> Thing {
        if is_declarative_callee(file, callee) {
            return Thing::Orm(BaseEvidence::SqlAlchemy);
        }
        if let Callee::Member { object, property } = callee
            && property == "make_declarative_base"
            && matches!(
                self.written(file, &object.join(".")).as_slice(),
                [Thing::Database(_)]
            )
        {
            return Thing::Orm(BaseEvidence::SqlAlchemy);
        }
        match self.written(file, &callee.to_string()).as_slice() {
            [Thing::DatabaseClass(names)] => Thing::Database(self.told(file, at, names)),
            _ => Thing::Unknown,
        }
    }

    /// Whether a database object names tables, given what the call that makes
    /// it is told: `SQLAlchemy(model_class=Base, disable_autonaming=True)`.
    fn told(&self, file: &FileAnalysis, call: Option<Span>, names: &TableNames) -> TableNames {
        let not_known = |why: &str| TableNames::NotKnown(why.to_owned());
        let options = file.module_facts.model_options.iter();
        let mut names = names.clone();
        for option in options.filter(|option| Some(option.call) == call) {
            if matches!(names, TableNames::NotKnown(_)) {
                break;
            }
            names = match (option.name.as_str(), option.value.as_deref()) {
                ("disable_autonaming", Some("False")) => continue,
                ("disable_autonaming", Some("True")) => {
                    not_known("the database object is made with `disable_autonaming=True`")
                }
                ("model_class", Some(class)) => on_a_model_class(self.index, file, class),
                _ => not_known("what the database object is made with is not read"),
            };
        }
        names
    }

    fn attribute(&mut self, file: &FileAnalysis, thing: &Thing, name: &str) -> Vec<Thing> {
        match thing {
            Thing::Module(path) => {
                let Some(module) = self.index.and_then(|index| index.file(path)) else {
                    return vec![Thing::Unknown];
                };
                let bound = self.name(module, name);
                if !bound.is_empty() {
                    return bound;
                }
                // `extensions` of the package `app/__init__.py`.
                path.strip_suffix("__init__.py")
                    .and_then(|dir| {
                        [
                            format!("{dir}{name}.py"),
                            format!("{dir}{name}/__init__.py"),
                        ]
                        .into_iter()
                        .find(|path| self.index.is_some_and(|index| index.file(path).is_some()))
                    })
                    .map_or_else(|| vec![Thing::Unknown], |path| vec![Thing::Module(path)])
            }
            Thing::Package(path) | Thing::Outside(path) => self.member(file, path, name),
            Thing::Database(names) if name == SHARED_BASE => {
                vec![Thing::DatabaseModel(names.clone())]
            }
            Thing::Placeholder => vec![Thing::Placeholder],
            _ => vec![Thing::Unknown],
        }
    }

    fn import(&mut self, file: &FileAnalysis, import: &Import, name: &str) -> Vec<Thing> {
        if let Some(named) = import
            .named
            .iter()
            .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
        {
            return self.member(file, &import.specifier, &named.imported);
        }
        // `import a.b as name` binds that module, `import name.b` its root.
        if import.namespace_name.is_some() {
            vec![self.module(file, &import.specifier)]
        } else {
            vec![self.module(file, name)]
        }
    }

    /// `name` of the module an import in `file` calls `module`.
    fn member(&mut self, file: &FileAnalysis, module: &str, name: &str) -> Vec<Thing> {
        if let Some(known) = exported_model_base(module, name) {
            return vec![known];
        }
        let joined = join_specifier(module, name);
        if self.is_library(module) {
            return vec![Thing::Outside(joined)];
        }
        let found = self
            .index
            .and_then(|index| index.file(&index.resolve_python_module(module, &file.path)?));
        if let Some(found) = found {
            let bound = self.name(found, name);
            if !bound.is_empty() {
                return bound;
            }
        }
        match self.module(file, &joined) {
            // A module of the project that is read, or that several files
            // could be, does not bind the name: that is not the outside.
            Thing::Outside(_) if found.is_some() || self.in_project(module) => {
                vec![Thing::Unknown]
            }
            thing => vec![thing],
        }
    }

    /// What an import of `module` in `file` binds.
    fn module(&mut self, file: &FileAnalysis, module: &str) -> Thing {
        if self.is_library(module) {
            return Thing::Outside(module.to_owned());
        }
        let Some(index) = self.index else {
            return Thing::Unknown;
        };
        if let Some(path) = index.resolve_python_module(module, &file.path) {
            return Thing::Module(path);
        }
        if module.starts_with('.') {
            Thing::Unknown
        } else if self.in_project(module) {
            Thing::Package(module.to_owned())
        } else {
            Thing::Outside(module.to_owned())
        }
    }

    /// Whether `module` belongs to a library this analysis knows, so that it is
    /// not looked for in the project. One of [`OTHER_LIBRARIES`] is looked for
    /// when the project itself is that package or has one of its name at its
    /// root.
    fn is_library(&mut self, module: &str) -> bool {
        is_in_any(module, &ORM_LIBRARIES)
            || is_in_any(module, &KNOWN_MODULES)
            || (is_in_any(module, &OTHER_LIBRARIES) && !self.at_root(module))
    }

    /// Whether the first package of `module` lies at the project's root, or in
    /// its `src`.
    fn at_root(&mut self, module: &str) -> bool {
        let package = module.split('.').next().unwrap_or(module);
        self.paths().iter().any(|path| {
            path.strip_prefix("src/")
                .unwrap_or(path)
                .strip_prefix(package)
                .is_some_and(|rest| rest == ".py" || rest.starts_with('/'))
        })
    }

    fn paths(&mut self) -> &[String] {
        let index = self.index;
        self.paths.get_or_insert_with(|| {
            index.map_or_else(Vec::new, ModuleIndex::canonical_python_path_set)
        })
    }

    /// Whether some file of the project is `module` or lies in it, although
    /// the name does not lead to one file.
    fn in_project(&mut self, module: &str) -> bool {
        let path = module.replace('.', "/");
        self.paths().iter().any(|known| {
            known.match_indices(&path).any(|(at, _)| {
                let rest = &known[at + path.len()..];
                (at == 0 || known.as_bytes()[at - 1] == b'/')
                    && (rest == ".py" || rest.starts_with('/'))
            })
        })
    }

    /// What the star imports of `file` can bind `name` to, the last first, as
    /// far back as one that binds it for certain.
    fn star(&mut self, file: &FileAnalysis, name: &str) -> Vec<Thing> {
        let mut stars: Vec<&Import> = module_imports(file)
            .filter(|import| import.namespace_name.as_deref() == Some("*"))
            .collect();
        stars.sort_by_key(|import| std::cmp::Reverse(import.span.start_line));
        let mut things: Vec<Thing> = Vec::new();
        // Known not to be an ORM's, if it binds the name at all.
        let mut perhaps: Vec<Thing> = Vec::new();
        for import in stars {
            let module = import.specifier.as_str();
            let bound = if (name == SHARED_BASE && MODEL_STAR_MODULES.contains(&module))
                || (name == "SQLModel" && module == "sqlmodel")
            {
                exported_model_base(module, name).into_iter().collect()
            } else if is_in_any(module, &OTHER_LIBRARIES) && self.is_library(module) {
                perhaps.push(Thing::Outside(join_specifier(module, name)));
                continue;
            } else {
                let library = self.is_library(module);
                let found = self.index.filter(|_| !library).and_then(|index| {
                    index.file(&index.resolve_python_module(module, &file.path)?)
                });
                let Some(found) = found else {
                    things.push(Thing::Unknown);
                    continue;
                };
                let bound = self.name(found, name);
                if bound.is_empty() {
                    continue;
                }
                if !star_exports(found, name) {
                    things.push(Thing::Unknown);
                    continue;
                }
                bound
            };
            things.extend(bound);
            // Under an `if` or a `try` it may not run.
            if import.span.start_column == 1 {
                break;
            }
        }
        if things.is_empty() {
            return perhaps;
        }
        if !perhaps.is_empty() {
            things.push(Thing::Unknown);
        }
        things
    }
}

fn distinct(things: Vec<Thing>) -> Vec<Thing> {
    let mut out: Vec<Thing> = Vec::new();
    for thing in things {
        if !out.contains(&thing) {
            out.push(thing);
        }
    }
    out
}

/// The imports that run at a file's module level: not those inside a function
/// or a class, nor those under `if TYPE_CHECKING:`.
fn module_imports(file: &FileAnalysis) -> impl Iterator<Item = &Import> {
    file.imports.iter().filter(|import| {
        !checker_only(file, import.span)
            && !file.symbols.iter().any(|s| {
                matches!(
                    s.kind,
                    SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
                ) && within(import.span, s.span)
            })
    })
}

/// Whether `from <module> import *` is known to bind `name`, which the module
/// binds: it has no `__all__`, or a literal one that lists the name.
fn star_exports(module: &FileAnalysis, name: &str) -> bool {
    let has_dunder_all = module
        .symbols
        .iter()
        .any(|s| s.enclosing.is_none() && s.name == "__all__")
        || module
            .imports
            .iter()
            .any(|import| import_binds(import, "__all__"));
    if has_dunder_all {
        module.dunder_all.iter().any(|listed| listed == name)
    } else {
        !name.starts_with('_')
    }
}
