//! ORM and database resolution: model classes to tables, handlers to models.
//!
//! ```text
//! class Order(Base)          ─► OrmModel ─► table "orders"
//! Order.objects.create(...)  ─► handler ──OrmAccess──► Order ──Queries──► orders
//! ```
//!
//! Static source analysis only. Nothing here executes Python, imports a
//! module, connects to a database, reads the environment, or runs an ORM.
//!
//! # The rule that decides every case
//!
//! **A class is a model only when the source says so.** Inheriting from a
//! recognised ORM base is the evidence; a name that looks like a model is not.
//! `class Plain: label = "orders"` is not a table, and a local variable named
//! `Order` is not the model.
//!
//! Table names follow the same discipline. An explicit `__tablename__` or
//! `Meta.db_table` is read from the source. A *derived* name is produced only
//! where the framework's convention is deterministic and documented. Django's
//! `applabel_modelname` needs the app label, which the model file does not
//! hold: it is read from the app package's own `apps.py` (BUG-0009), and the
//! table stays [`TableName::Unresolved`] when that configuration is missing,
//! contradictory or not a literal, or when the model is abstract or a proxy.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};

use cartograph_core::{CommitId, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};

use crate::access_cache::{AccessCache, AccessCacheError, GlobalFingerprints};
use crate::dependencies::ResolutionContext;
use crate::flask_tables::derive_default_table;
use crate::generic_views::{LibraryBase, library_base, named_by_model};
use crate::imports::{ModuleIndex, PythonModule, Resolution};
use crate::model_base::{
    BaseEvidence, BaseVerdict, ModelTrace, conventional_evidence, is_model_spelling,
};
use crate::model_queries::{Access, Queries};
use crate::shared_table::share_tables;
use crate::sqlmodel::{self, says_it_is_a_table};
use cartograph_parser::model::{
    AssignedValue, CallSite, Callee, FileAnalysis, Import, SourceLanguage, Span, StringFact,
    Symbol, SymbolKind, TypeCheckingBlock,
};
use cartograph_parser::names::Scopes;
use serde::{Deserialize, Serialize};

/// Which ORM a model was recognised from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum OrmFlavor {
    /// A `SQLAlchemy` declarative model.
    SqlAlchemy,
    /// A `SQLModel` class that says `table=True` (#321). `SQLAlchemy` runs its
    /// queries, but names its table differently.
    SqlModel,
    /// A `Django` model.
    Django,
    /// A model whose base is bound to more than one ORM's, declaring neither
    /// ORM's table attribute.
    ///
    /// `Model` imported from `Django` in one branch and from
    /// `Flask-AppBuilder` in the other is a model either way. When a class
    /// inheriting it declares neither `__tablename__` nor `Meta.db_table`,
    /// the source does not say which ORM it belongs to, and naming one would
    /// be a guess.
    Unspecified,
}

/// The base name whose meaning [`is_declarative_base`] traces rather than
/// reads.
///
/// `Base` is the near-universal name for `declarative_base()`'s result, and
/// just as natural a name for a Django abstract model or a plugin class. Read
/// by its spelling, it made Django models `SQLAlchemy` ones without a table,
/// and made a plain class a phantom model that removed a real namesake as
/// ambiguous (#202). What a base written `Model`, `models.Model` or
/// `db.Model` is, [`crate::model_base`] traces.
const TRACED_BASE: &str = "Base";

/// `SQLAlchemy` functions whose result is a declarative base:
/// `Base = declarative_base()`, `Base = automap_base()`.
const DECLARATIVE_FACTORIES: [&str; 2] = ["declarative_base", "automap_base"];

/// The `SQLAlchemy` class decorator that makes a class a declarative base:
/// `@as_declarative() class Base: ...`.
const DECLARATIVE_DECORATOR: &str = "as_declarative";

/// How a model's table name was determined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TableName {
    /// The source stated the name.
    Declared {
        /// The table name, exactly as written.
        name: String,
        /// The attribute that stated it — `__tablename__` or `db_table`.
        attribute: String,
    },
    /// The framework's convention determines it deterministically.
    Derived {
        /// The derived name.
        name: String,
        /// The rule that produced it, for the evidence record.
        rule: String,
    },
    /// The class names no table and has the one of the model it inherits
    /// from: single-table inheritance (#343).
    Shared {
        /// The table name.
        name: String,
        /// The model that has it, and why it is shared, for the evidence
        /// record.
        with: String,
    },
    /// The name could not be determined safely.
    ///
    /// Preferred over a guess: a wrong table is worse than a missing one,
    /// because everything downstream inherits it.
    Unresolved {
        /// Why, for the evidence record.
        reason: String,
    },
}

impl TableName {
    /// The table name, if one was determined.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Declared { name, .. }
            | Self::Derived { name, .. }
            | Self::Shared { name, .. } => Some(name),
            Self::Unresolved { .. } => None,
        }
    }

    /// How this name was arrived at, for an edge's evidence.
    #[must_use]
    pub fn explain(&self) -> String {
        match self {
            Self::Declared { name, attribute } => format!("{attribute} = \"{name}\""),
            Self::Derived { name, rule } => format!("derived \"{name}\" by {rule}"),
            Self::Shared { name, with } => format!("shares \"{name}\" with {with}"),
            Self::Unresolved { reason } => format!("table not resolved: {reason}"),
        }
    }
}

/// An ORM model class discovered in source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrmModel {
    /// The class name.
    pub name: String,
    /// Which ORM recognised it.
    pub flavor: OrmFlavor,
    /// The base class that provided the evidence.
    pub base: String,
    /// The table it maps to, or why that is unknown.
    pub table: TableName,
    /// Repository-relative file.
    pub file: String,
    /// Where the class is declared.
    pub span: Span,
    /// What reaching its base took for granted, as a clause of the evidence
    /// (#252). `None` when the project's files show all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumes: Option<String>,
}

/// Where an ORM model was used, and how.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrmAccessSite {
    /// The model's class name, as written at the access site.
    pub model: String,
    /// The full name of the enclosing function or method, when there is one:
    /// `OrderRepo.create` (#301).
    ///
    /// `None` at module scope: attributing a module-level access to a handler
    /// would be a guess.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// What is called, e.g. `Order.objects.create`. For a call that is given
    /// the model, the argument too: `session.get(Order)`. For a view's `model`
    /// attribute, the assignment: `model = Order`.
    pub expression: String,
    /// Whether the access reads or writes through a query.
    pub kind: AccessKind,
    /// Repository-relative file.
    pub file: String,
    /// Where the access is.
    pub span: Span,
    /// What `handler` names: a function or method, or a class whose body
    /// assigns `queryset` (a Django or DRF class-based view, issue #126) or
    /// `model` (a Django generic view, #333).
    #[serde(default, skip_serializing_if = "AccessOwner::is_function")]
    pub owner: AccessOwner,
    /// For a class that inherits its `queryset` or `model`, the class body
    /// that assigns it. `None` when the access is written where `handler` is declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited_from: Option<InheritedQueryset>,
    /// What reaching the model, or the class the `queryset` is inherited
    /// from, took for granted; see [`OrmModel::assumes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumes: Option<String>,
}

impl OrmAccessSite {
    /// The call, with `arguments` standing for what it is given unless
    /// [`expression`](Self::expression) says it.
    #[must_use]
    pub fn call(&self, arguments: &str) -> String {
        let written = &self.expression;
        if written.ends_with(')') || written.contains(" = ") {
            written.clone()
        } else {
            format!("{written}{arguments}")
        }
    }
}

/// What an [`OrmAccessSite`]'s `handler` names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccessOwner {
    /// A function or method that makes the call.
    #[default]
    Function,
    /// A class whose `queryset` or `model` attribute is the access. `line` is where the
    /// class is declared, which is where its graph node is.
    Class {
        /// Line the class declaration starts on.
        line: u32,
    },
}

impl AccessOwner {
    /// Whether this is the default, a function or method.
    #[must_use]
    pub const fn is_function(&self) -> bool {
        matches!(self, Self::Function)
    }
}

/// Where an inherited `queryset` is assigned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedQueryset {
    /// The class whose body assigns it.
    pub class: String,
    /// Repository-relative file declaring that class.
    pub file: String,
    /// Line of the assignment's call.
    pub line: u32,
}

/// What an access does, as far as the syntax says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum AccessKind {
    /// A query against the model's table: `filter`, `get`, `all`, `query`.
    Query,
    /// Construction or persistence: `Order(...)`, `session.add`, `create`.
    Persist,
    /// Through a manager method of the project's own, which is not read:
    /// `Order.objects.published()`.
    Unknown,
}

/// One file's ORM access contribution, with what producing it depended on.
///
/// The unit a future Stage C cache would key. The accesses are exactly what
/// the flattened `OrmAnalysis::accesses` contains for this file — the same
/// values, grouped rather than recomputed — and `dependencies` describes every
/// repository read that produced them.
#[derive(Debug, Clone)]
pub struct PerFileAccessAnalysis {
    /// Repository-relative path of the file these accesses came from.
    pub file: String,
    /// The accesses found in it, in source order.
    pub accesses: Vec<OrmAccessSite>,
    /// What resolving them read. Never reusable while `is_complete` is false.
    pub dependencies: ResolutionContext,
}

/// Identity of the merged model set **as Stage C sees it**.
///
/// Deliberately narrow. Tracing `discover_accesses` proves that access
/// resolution consults exactly three things about a model: whether its name is
/// a key of the merged map, which file declares it (`resolves_to_the_model`,
/// comparing `declared.file`), and which ORM it is of, since `select(Order)`
/// reads only a `SQLAlchemy` model (#309). It never reads `base` or `table`.
/// The one use of the model's span is with the declaring file, which is
/// recorded as read.
///
/// So the fingerprint covers `(name, declaring file, ORM)` and nothing else.
/// Including the table would be an oversized dependency: renaming a table
/// changes the model-to-table edge, which `add_table_edges` builds, but cannot
/// change which accesses resolve — and folding it in would spuriously
/// invalidate every access entry on an unrelated rename.
///
/// Ambiguity needs no field of its own: an ambiguous name is *removed* from
/// the merged map, so it simply stops appearing here.
///
/// An internal invalidation identity, not a security primitive — `SipHash` via
/// `DefaultHasher`, no collision-resistance claim.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ModelSetFingerprint(u64);

impl ModelSetFingerprint {
    /// Fingerprints the merged model map.
    #[must_use]
    pub fn of<S: BuildHasher>(models: &HashMap<String, OrmModel, S>) -> Self {
        let canonical = canonical_model_set(models);
        let mut hasher = DefaultHasher::new();
        // The count first, so no set can hash as a prefix of a larger one.
        canonical.len().hash(&mut hasher);
        for entry in &canonical {
            entry.hash(&mut hasher);
        }
        Self(hasher.finish())
    }

    /// The raw value, for logging and tests.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The merged model set in canonical form: `name@file (ORM)`, sorted.
///
/// Sorted rather than map-ordered, so two runs over the same repository agree
/// regardless of hash iteration order. Repository-relative paths only.
#[must_use]
pub fn canonical_model_set<S: BuildHasher>(models: &HashMap<String, OrmModel, S>) -> Vec<String> {
    let mut out: Vec<String> = models
        .values()
        .map(|m| format!("{}@{} ({:?})", m.name, m.file, m.flavor))
        .collect();
    out.sort();
    out
}

/// Everything M06 found in one project.
#[derive(Debug, Default, Clone)]
pub struct OrmAnalysis {
    /// Models, keyed by class name.
    ///
    /// A name declared by more than one class is **removed** rather than
    /// arbitrarily resolved — see [`OrmAnalysis::ambiguous`].
    pub models: HashMap<String, OrmModel>,
    /// Model names that more than one class claimed.
    pub ambiguous: Vec<String>,
    /// The classes behind [`ambiguous`](Self::ambiguous): every model whose
    /// name another shares, sorted by name, file and line. Kept so that the
    /// refusal can say which classes it is about (#302); nothing resolves to
    /// one, and they get no node or edge.
    pub rivals: Vec<OrmModel>,
    /// Classes that may be models, but whose base is outside the analysed
    /// tree, so whether they are cannot be read (issue #162).
    ///
    /// Each has the shape of a model with a [`TableName::Unresolved`] table
    /// whose reason names the unread base. They are kept apart from
    /// [`models`](Self::models) because nothing here is proven: they make no
    /// name ambiguous, no access resolves to them, and they get no node or
    /// edge. Listed so that a refusal is visible rather than silent. Sorted
    /// by file, then line.
    ///
    /// A `SQLModel` that shares its name with one model of another ORM is here
    /// too, with that as the reason (#321).
    pub unresolved_candidates: Vec<OrmModel>,
    /// Access sites whose model resolved.
    pub accesses: Vec<OrmAccessSite>,
    /// The same accesses, grouped by file with their dependency context.
    ///
    /// Files that produced no access are present with an empty list: editing
    /// one is exactly what could introduce an access, so it still has a
    /// dependency set worth recording.
    pub per_file: Vec<PerFileAccessAnalysis>,
    /// Identity of the merged model set the accesses were resolved against.
    pub model_fingerprint: ModelSetFingerprint,
}

impl OrmAnalysis {
    /// Discovers models and accesses across a project's analysed files.
    ///
    /// # Panics
    ///
    /// Never in practice: the no-cache path has no failure source, and the
    /// `expect` below documents that rather than hiding it behind a `Result`
    /// every existing caller would have to unwrap.
    #[must_use]
    pub fn build(files: &[FileAnalysis]) -> Self {
        Self::build_inner::<std::collections::hash_map::RandomState>(files, None)
            .expect("a build without a cache has no failure path")
    }

    /// [`build`](Self::build), reusing per-file Stage C results that are still
    /// valid.
    ///
    /// `identities` maps repository-relative paths to content identities — the
    /// parse cache's hashes. Deliberately the same code path as the clean
    /// build: two implementations of Stage C is how `incremental == clean`
    /// would quietly stop being true.
    ///
    /// # Errors
    ///
    /// Propagates a Stage C recomputation failure. When one occurs the cache
    /// publishes nothing: the previous generation stays intact, and no
    /// analysis is returned for the new repository state.
    pub fn build_cached<S: std::hash::BuildHasher>(
        files: &[FileAnalysis],
        cache: &mut AccessCache,
        identities: &HashMap<String, u64, S>,
    ) -> Result<Self, AccessCacheError> {
        Self::build_inner(files, Some((cache, identities)))
    }

    fn build_inner<S: std::hash::BuildHasher>(
        files: &[FileAnalysis],
        cache: Option<(&mut AccessCache, &HashMap<String, u64, S>)>,
    ) -> Result<Self, AccessCacheError> {
        let mut analysis = Self::default();
        let mut by_name: BTreeMap<String, Vec<OrmModel>> = BTreeMap::new();

        // A Python ORM model cannot be declared in, or used from, a
        // TypeScript file. Before this filter `new Theme({...})` in a Superset
        // .tsx file and `new Event(...)` in a Zulip web module produced
        // OrmAccess edges to Python models that share the name.
        let python: Vec<&FileAnalysis> = files
            .iter()
            .filter(|f| f.language == SourceLanguage::Python)
            .collect();
        // Names at an access site are resolved through the project's imports,
        // not matched against a global map of every model name.
        let index = ModuleIndex::build(files);

        // A `.pyi` stub declares types for a checker; nothing in it runs, so
        // it declares no model. Counted, `class Order(models.Model): ...` in
        // `models.pyi` was a second `Order` that removed the real one from
        // `models.py` as ambiguous, with its table and every edge (#199).
        // Stubs are already never a module an import resolves to.
        let declaring: Vec<&FileAnalysis> = python
            .iter()
            .copied()
            .filter(|f| !is_stub(&f.path))
            .collect();
        let mut trace = ModelTrace::new(Some(&index));
        let mut discovered = discover_project_models(&declaring, &index, &mut trace);
        let sqlmodel = sqlmodel::discover(&declaring, &index, &mut trace);
        for model in sqlmodel.models {
            let same = |known: &OrmModel| known.file == model.file && known.span == model.span;
            if !discovered.iter().any(same) {
                discovered.push(model);
            }
        }
        let recognised: HashMap<(String, String), OrmFlavor> = discovered
            .iter()
            .map(|m| ((m.file.clone(), m.name.clone()), m.flavor))
            .collect();
        analysis.unresolved_candidates =
            discover_unresolved_candidates(&declaring, &index, &recognised, &mut trace);
        analysis.unresolved_candidates.extend(sqlmodel.refused);
        let mut models = discovered;
        models.retain(|model| !is_the_declarative_base(model, &index));
        for model in &mut models {
            derive_django_default_table(model, &python, &index);
            derive_default_table(model, &index, &mut trace);
        }
        // Before rivals are left out: a parent is found by its file and name,
        // also when another class has the name.
        share_tables(&mut models, &index, &mut trace);
        for model in models {
            by_name.entry(model.name.clone()).or_default().push(model);
        }
        for (name, mut classes) in by_name {
            analysis
                .unresolved_candidates
                .extend(sqlmodel::giving_way(&mut classes));
            match classes.pop() {
                Some(only) if classes.is_empty() => {
                    analysis.models.insert(name, only);
                }
                last => {
                    // A class name claimed twice cannot identify one table.
                    classes.extend(last);
                    classes.sort_by(|a, b| {
                        (&a.file, a.span.start_line).cmp(&(&b.file, b.span.start_line))
                    });
                    analysis.rivals.extend(classes);
                    analysis.ambiguous.push(name);
                }
            }
        }

        analysis
            .unresolved_candidates
            .sort_by(|a, b| (&a.file, a.span.start_line).cmp(&(&b.file, b.span.start_line)));

        analysis.model_fingerprint = ModelSetFingerprint::of(&analysis.models);

        // Grouped per file so each contribution carries its own dependency
        // context; `accesses` stays the flattened list in the same order, so
        // every existing consumer sees exactly what it saw before.
        let contributions: Vec<(Vec<OrmAccessSite>, ResolutionContext)> = match cache {
            Some((cache, identities)) => {
                let global = GlobalFingerprints {
                    model_set: analysis.model_fingerprint.get(),
                    path_set: index.python_path_set_fingerprint().get(),
                    alias_set: index.alias_set_fingerprint().get(),
                };
                cache.analyze(&python, &analysis.models, &index, identities, global)?
            }
            None => python
                .iter()
                .map(|file| {
                    let mut dependencies = ResolutionContext::new();
                    let accesses = discover_accesses_tracked(
                        file,
                        &analysis.models,
                        &index,
                        &mut dependencies,
                    );
                    (accesses, dependencies)
                })
                .collect(),
        };

        for (file, (accesses, dependencies)) in python.iter().zip(contributions) {
            analysis.accesses.extend(accesses.iter().cloned());
            analysis.per_file.push(PerFileAccessAnalysis {
                file: file.path.clone(),
                accesses,
                dependencies,
            });
        }
        Ok(analysis)
    }
}

/// Whether `path` is a Python type stub (`.pyi`, in any case, as
/// [`SourceLanguage::from_path`] reads extensions).
fn is_stub(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pyi"))
}

/// Whether a class found as a model is the base that models are built on:
/// `class Base(DeclarativeBase)` (#343). `SQLAlchemy` maps no class that derives
/// from `DeclarativeBase` directly, so it is no model, and two services that
/// each have a `Base` do not have two models of one name.
///
/// It is discovered all the same, since its subclasses are found through it.
/// One that names a table keeps it: that is written as a model.
fn is_the_declarative_base(model: &OrmModel, index: &ModuleIndex<'_>) -> bool {
    model.table.name().is_none()
        && index
            .file(&model.file)
            .and_then(|file| Some((file, class_at(file, &model.name, model.span.start_line)?)))
            .is_some_and(|(file, class)| {
                class
                    .bases
                    .iter()
                    .any(|base| is_sqlalchemys_own_base(file, base))
            })
}

/// Whether `base`, as written in `file`, is `DeclarativeBase` itself, by the
/// file's imports. A project's own `DeclarativeBase = automap_base()` is not.
pub(crate) fn is_sqlalchemys_own_base(file: &FileAnalysis, base: &str) -> bool {
    let written: Vec<String> = base.split('.').map(str::to_owned).collect();
    object_module(file, &written)
        .as_deref()
        .and_then(|path| path.rsplit_once('.'))
        .is_some_and(|(module, name)| {
            module_is_in(module, "sqlalchemy")
                && matches!(name, "DeclarativeBase" | "DeclarativeBaseNoMeta")
        })
}

/// R7-C4: Django's documented default table, `<app_label>_<modelname>`, for a
/// model that declares no `Meta.db_table`.
///
/// The app label is read from the app package's own `apps.py`: the `label` its
/// `AppConfig` subclass states, else the last component of its `name`. The
/// derivation is refused, and the table stays unresolved with the reason, when
/// the package has no `apps.py`, when its configs disagree, when a value is not
/// a literal, or when `name` does not end with the package's directory name
/// (the config then describes some other app).
fn derive_django_default_table(
    model: &mut OrmModel,
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
) {
    if model.flavor != OrmFlavor::Django || !matches!(model.table, TableName::Unresolved { .. }) {
        return;
    }
    if model_meta_option(python, model, "db_table").is_some() {
        return; // declared but not a literal: unresolved stays unresolved
    }
    // R7-C4 iteration 2: an abstract model has no table, a proxy model shares
    // its parent's. Only the model's own `Meta` is read: Django resets
    // `abstract` on an abstract base's `Meta`, so a subclass — with no `Meta`
    // or one extending the base's — is concrete unless it says otherwise.
    for flag in ["abstract", "proxy"] {
        if let Some(refusal) = meta_flag_refusal(python, model, flag) {
            model.table = TableName::Unresolved { reason: refusal };
            return;
        }
    }
    // `Meta` options are inherited: a model with no `Meta` of its own takes
    // its abstract base's, and `class Meta(Base.Meta)` extends it. A base
    // that sets `app_label`, `db_table` or `proxy` therefore decides this
    // model's table too, and neither this file's `Meta` nor the package's apps.py
    // says what it is (review R-12). Refused rather than derived wrongly.
    if let Some(reason) = inherited_table_options(model, python, index) {
        model.table = TableName::Unresolved { reason };
        return;
    }
    // `Meta.app_label` overrides the app the model's module belongs to, so it
    // is read before the package's apps.py. Deriving from apps.py while the
    // model states another label names a table that does not exist (T-007).
    let label = match meta_app_label(python, model) {
        Some(Ok(label)) => Ok((label, "Meta.app_label")),
        Some(Err(reason)) => Err(reason),
        None => django_app_label(&model.file, python).map(|label| (label, "the package's apps.py")),
    };
    match label {
        Ok((label, source)) => {
            let external = external_bases(model, python, index);
            let assumption = if external.is_empty() {
                String::new()
            } else {
                format!(
                    "; assumes {} (outside the project) set no Meta.app_label or db_table",
                    external.join(", ")
                )
            };
            model.table = TableName::Derived {
                name: format!("{label}_{}", model.name.to_lowercase()),
                rule: format!(
                    "Django default <app_label>_<modelname>; app label `{label}` from {source}{assumption}"
                ),
            };
        }
        Err(reason) => {
            model.table = TableName::Unresolved {
                reason: format!("no Meta.db_table; {reason}"),
            };
        }
    }
}

/// The app label a model's own `Meta` states, if it states one.
///
/// `Some(Err(..))` when `app_label` is assigned something other than a string
/// literal: the label is then known to be overridden, and not known to what.
fn meta_app_label(python: &[&FileAnalysis], model: &OrmModel) -> Option<Result<String, String>> {
    let file = python.iter().find(|f| f.path == model.file)?;
    let literal = match model_meta_option(python, model, "app_label")? {
        Ok(declaration) => assigned_literal(file, declaration),
        Err(reason) => return Some(Err(format!("Meta.{reason}"))),
    };
    Some(match literal {
        Some(label) if !label.is_empty() => Ok(label),
        _ => Err("Meta.app_label is not a string literal".to_owned()),
    })
}

/// Why a boolean `Meta` option (`abstract`, `proxy`) leaves the model without
/// a table of its own, or `None` when the model's own `Meta` leaves it off.
///
/// Decided by the value, not by the assignment (issue #161): only a literal
/// `True` turns the option on, and a literal `False` — like no assignment —
/// leaves it off. Anything else (a name, a call, `not x`, `1`) is refused as
/// unknown, since reading it either way would claim a table, or deny one,
/// that the source does not settle. So is an option assigned twice: which
/// assignment Django sees depends on control flow.
fn meta_flag_refusal(python: &[&FileAnalysis], model: &OrmModel, flag: &str) -> Option<String> {
    let declaration = match model_meta_option(python, model, flag)? {
        Ok(declaration) => declaration,
        Err(reason) => {
            return Some(format!(
                "Meta.{reason}: whether the model has a table of its own is unknown"
            ));
        }
    };
    match declaration.value_bool {
        Some(true) => Some(format!(
            "Meta declares `{flag} = True`: no table of its own is derived"
        )),
        Some(false) => None,
        None => Some(format!(
            "Meta.{flag} is not a literal `True` or `False`: whether the model has a table of its own is unknown"
        )),
    }
}

/// The string literal an assignment assigns, when the literal is the whole
/// value.
///
/// `db_table = "orders"` is one. `LABELS["billing"]`, `label("fallback")` and
/// `"one" if FLAG else "two"` each *contain* a literal and are not one; taking
/// the first literal on the line read them as `billing`, `fallback` and `one`
/// (review R-13). The literal must be the only string in the assignment,
/// start straight after `name =` and end where the assignment ends.
fn assigned_literal(file: &FileAnalysis, declaration: &Symbol) -> Option<String> {
    // The literal is the whole value when its span is the value's span, which
    // the parser records from the syntax (T-010). Positions alone mistook
    // `N*"t"` for `"t"` and refused `db_table     = "x"`.
    let value = declaration.value_span?;
    file.strings.iter().find_map(|fact| match fact {
        // An escape (`"ord\x65rs"`) is not interpreted here, so the text is
        // not the name (second review, S-18).
        StringFact::Literal { value: text, span } if *span == value && !text.contains('\\') => {
            Some(text.clone())
        }
        _ => None,
    })
}

/// Whether the table options a model inherits cannot be shown to be its own.
///
/// `Meta` options are inherited, so the default table depends on every class
/// the model inherits from. This walks them and answers `true` — refuse the
/// default table — when any of these holds:
///
/// - a base's `Meta` sets `app_label` or `db_table`, or `proxy` to anything
///   but a literal `False` (Django does not reset `proxy` as it does
///   `abstract`, so the subclass inherits it);
/// - a `Meta` in the chain (the model's own included) extends anything other
///   than its owner's own base's `Meta`, which the walk reads anyway
///   (`class Meta(CommonMeta)` brings in options from a class not walked;
///   second review, S-03);
/// - a class in the chain binds `Meta` by assignment (`Meta = CommonMeta`);
/// - a base inside the project cannot be resolved to one class: a star import,
///   a `try`/`except` import, an ambiguous one (S-04).
///
/// A base whose import leaves the project (`models.Model`, `AbstractUser`, a
/// third-party mixin) cannot be read. It is **assumed** to set no table
/// option, and the derived table's rule says so ([`external_bases`]).
fn inherited_table_options(
    model: &OrmModel,
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
) -> Option<String> {
    let unread = |base: &str| {
        Some(format!(
            "base `{base}` does not resolve to one class, so whether a Meta option that names \
             or decides the table is inherited is unknown"
        ))
    };
    let inherited = || {
        Some("Meta options that name or decide the table are inherited from a base class".into())
    };
    let Some(file) = python.iter().find(|f| f.path == model.file) else {
        return inherited();
    };
    let Some(class) = file
        .symbols
        .iter()
        .find(|s| s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == model.name)
    else {
        return inherited();
    };

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut pending: Vec<(&FileAnalysis, &Symbol, bool)> = vec![(file, class, false)];
    while let Some((at, current, is_base)) = pending.pop() {
        if meta_is_unreadable(at, current) {
            return inherited();
        }
        if is_base && meta_sets_table_option(at, current) {
            return inherited();
        }
        for base in &current.bases {
            match classify_base(index, at, base) {
                BaseKind::External => {}
                BaseKind::Unreadable => return unread(base),
                BaseKind::Project(declared_in, name) => {
                    if !seen.insert((declared_in.clone(), name.clone())) {
                        continue;
                    }
                    let Some(base_file) = python.iter().find(|f| f.path == declared_in) else {
                        return unread(base);
                    };
                    let mut declarations = base_file.symbols.iter().filter(|s| {
                        s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == name
                    });
                    // Declared twice (`if …: class X … else: class X …`), the
                    // base is whichever runs; neither can be read as the one
                    // (third review, U-08). Not declared as a class, it is an
                    // assignment (`Model = models.Model`).
                    let (Some(base_class), None) = (declarations.next(), declarations.next())
                    else {
                        return unread(base);
                    };
                    pending.push((base_file, base_class, true));
                }
            }
        }
    }
    None
}

/// What a base class written in `at` refers to.
pub(crate) enum BaseKind {
    /// Declared in the project: walk it.
    Project(String, String),
    /// Bound by an import that leaves the project: not readable here.
    External,
    /// In the project, but not resolvable to one class.
    Unreadable,
}

pub(crate) fn classify_base(index: &ModuleIndex<'_>, at: &FileAnalysis, base: &str) -> BaseKind {
    if let Some((declared_in, name, _, _)) = crate::handlers::resolve_reference(index, at, base) {
        return BaseKind::Project(declared_in, name);
    }
    if base == "object" {
        return BaseKind::External;
    }
    // `from netbox.models.features import *` then `class M(ChangeLoggingMixin)`:
    // the name is bound by the star import to whichever module declares it.
    match star_imported_base(index, at, base) {
        StarBase::Class(declared_in, name) => return BaseKind::Project(declared_in, name),
        StarBase::Unreadable => return BaseKind::Unreadable,
        StarBase::NotStarImported => {}
    }
    // `from core import base`, where two directories hold a `core/base.py`,
    // is not an import that leaves the project.
    if index.ambiguous_python(at, base).is_some() {
        return BaseKind::Unreadable;
    }
    let head = base.split('.').next().unwrap_or(base);
    match index.resolve_python(at, head) {
        Resolution::Unresolved { reason, .. }
            if reason.contains("not a module this project contains") =>
        {
            BaseKind::External
        }
        _ => BaseKind::Unreadable,
    }
}

/// What a base bound only by a star import is.
enum StarBase {
    /// Not a bare name left unbound by the file's own declarations and named
    /// imports: the question does not arise.
    NotStarImported,
    /// Exactly one class in the project.
    Class(String, String),
    /// Anything else: a star import leaving the project, two modules
    /// declaring it, an `__all__` not read, a variable. It must not be
    /// ignored, or another star module's class would win (third review, U-07).
    Unreadable,
}

/// The class a base bound only by a star import in `at` is, through
/// [`ModuleIndex::resolve_python_star`].
fn star_imported_base(index: &ModuleIndex<'_>, at: &FileAnalysis, base: &str) -> StarBase {
    if base.contains('.')
        || base == "object"
        || !matches!(index.resolve_python(at, base), Resolution::NotBound)
    {
        return StarBase::NotStarImported;
    }
    let Resolution::Declared { file, name, .. } = index.resolve_python_star(at, base) else {
        return StarBase::Unreadable;
    };
    let is_class = index.file(&file).is_some_and(|declaring| {
        declaring
            .symbols
            .iter()
            .any(|s| s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == name)
    });
    if is_class {
        StarBase::Class(file, name)
    } else {
        StarBase::Unreadable
    }
}

/// A project class, as its file and name, and what reaching it assumes.
type ProjectBase = ((String, String), Option<String>);

/// `first` and `second`, as one clause of an edge's evidence.
pub(crate) fn both_assumed(first: Option<String>, second: Option<&String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) if !first.contains(second.as_str()) => {
            Some(format!("{first}; {second}"))
        }
        (first, second) => first.or_else(|| second.cloned()),
    }
}

/// The project class a base written in `at` resolves to: by its import, or
/// through a star import (#203).
///
/// The same answer [`classify_base`] gives, so that whether a class is a
/// model and whether it is a candidate whose base is outside the analysed
/// tree are never decided by two resolvers that disagree. They did: the
/// candidate walk followed a star import to a project model that model
/// discovery could not reach, and reported Django's own `models.Model`,
/// one class further on, as the base outside the tree.
fn project_base(index: &ModuleIndex<'_>, at: &FileAnalysis, base: &str) -> Option<ProjectBase> {
    crate::handlers::resolve_reference(index, at, base)
        .map(|(declared_in, name, _, route)| ((declared_in, name), route.assumes))
        .or_else(|| match star_imported_base(index, at, base) {
            StarBase::Class(declared_in, name) => Some(((declared_in, name), None)),
            StarBase::NotStarImported | StarBase::Unreadable => None,
        })
}

/// Bases of a model whose import leaves the project, other than Django's own
/// model bases. Their `Meta` cannot be read.
fn external_bases(
    model: &OrmModel,
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
) -> Vec<String> {
    let Some(file) = python.iter().find(|f| f.path == model.file) else {
        return Vec::new();
    };
    let Some(class) = file
        .symbols
        .iter()
        .find(|s| s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == model.name)
    else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut pending: Vec<(&FileAnalysis, &Symbol)> = vec![(file, class)];
    while let Some((at, current)) = pending.pop() {
        for base in &current.bases {
            match classify_base(index, at, base) {
                BaseKind::External => {
                    // Silent only for Django's own bases, judged by the module
                    // the name is imported from, not by the name (U-13).
                    let head = base.split('.').next().unwrap_or(base);
                    let django = base == "object" || imported_from_django(at, head);
                    if !django && !out.contains(base) {
                        out.push(base.clone());
                    }
                }
                BaseKind::Unreadable => {}
                BaseKind::Project(declared_in, name) => {
                    if !seen.insert((declared_in.clone(), name.clone())) {
                        continue;
                    }
                    let Some(base_file) = python.iter().find(|f| f.path == declared_in) else {
                        continue;
                    };
                    if let Some(base_class) = base_file.symbols.iter().find(|s| {
                        s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == name
                    }) {
                        pending.push((base_file, base_class));
                    }
                }
            }
        }
    }
    out.sort();
    out
}

/// Whether `name` is bound in `file` by an import from a `django` module.
fn imported_from_django(file: &FileAnalysis, name: &str) -> bool {
    imported_from_package(file, name, "django")
}

/// Whether `name` is bound in `file` by an import from `package` or one of
/// its submodules.
fn imported_from_package(file: &FileAnalysis, name: &str, package: &str) -> bool {
    file.imports
        .iter()
        .any(|import| import_is_from(import, package) && import_binds(import, name))
}

/// Whether `import` imports from `package` or one of its submodules.
fn import_is_from(import: &Import, package: &str) -> bool {
    module_is_in(&import.specifier, package)
}

/// Whether `module` is `package` or one of its submodules.
pub(crate) fn module_is_in(module: &str, package: &str) -> bool {
    module
        .strip_prefix(package)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Whether `import` binds `name`: by name or alias, as a namespace, or as the
/// root of a plain `import a.b`.
pub(crate) fn import_binds(import: &Import, name: &str) -> bool {
    import
        .named
        .iter()
        .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
        || import.namespace_name.as_deref() == Some(name)
        || (import.named.is_empty()
            && import.namespace_name.is_none()
            && import.specifier.split('.').next() == Some(name))
}

/// The `Meta` classes nested directly in `class`.
fn metas_of<'f>(file: &'f FileAnalysis, class: &'f Symbol) -> impl Iterator<Item = &'f Symbol> {
    class_bindings(file, class, "Meta").filter(|s| s.kind == SymbolKind::Class)
}

/// A `Meta` this analysis cannot read completely: one that extends a class
/// other than its owner's own base's `Meta`, or `Meta` bound by assignment.
fn meta_is_unreadable(file: &FileAnalysis, class: &Symbol) -> bool {
    // `class Meta` under an `if` is recorded as a variable too, inside it. Its
    // options are read, and refused one by one (`meta_option`).
    let assigned = class_bindings(file, class, "Meta").any(|s| {
        s.kind == SymbolKind::Variable
            && !metas_of(file, class).any(|meta| within(s.span, meta.span))
    });
    assigned
        || metas_of(file, class).any(|meta| {
            meta.bases.iter().any(|meta_base| {
                // `class Meta(object):` is the Python 2 spelling of no base
                // (third review, U-09).
                meta_base != "object"
                    && meta_base
                        .strip_suffix(".Meta")
                        .is_none_or(|owner| !class.bases.iter().any(|base| base == owner))
            })
        })
}

/// Whether a class's own `Meta` assigns `app_label` or `db_table`, or binds
/// `proxy` to anything but a literal `False`.
///
/// `proxy` is here and `abstract` is not: Django resets `abstract` on an
/// abstract base's `Meta`, but not `proxy`, so a subclass with no `Meta`, or
/// with `class Meta(Base.Meta)`, inherits it and has no table of its own.
fn meta_sets_table_option(file: &FileAnalysis, class: &Symbol) -> bool {
    metas_of(file, class).any(|meta| {
        let binds = |option| class_bindings(file, meta, option);
        binds("app_label").chain(binds("db_table")).next().is_some()
            || binds("proxy").any(|s| s.value_bool != Some(false))
    })
}

/// The one assignment that gives a `Meta` option its value in the class's own
/// `Meta`; see [`one_assignment`]. An error too when which `Meta` the class
/// has is not known: two of them, or one under an `if`.
///
/// Inside `Meta`, not merely inside the model: a *field* called `abstract`,
/// `proxy` or `app_label` is a column, and says nothing about the table.
fn meta_option<'f>(
    file: &'f FileAnalysis,
    class: &'f Symbol,
    option: &'f str,
) -> Option<Result<&'f Symbol, String>> {
    let bindings = metas_of(file, class).flat_map(|meta| class_bindings(file, meta, option));
    let assignment = one_assignment(option, bindings)?;
    if class_bindings(file, class, "Meta").nth(1).is_some() {
        return Some(Err(format!(
            "{option} is in a Meta bound conditionally or more than once"
        )));
    }
    Some(assignment)
}

/// The assignment a class body gives `name` its value with, out of every
/// binding of it there; `None` when there is none.
///
/// An error, saying why, when the value is not that of one plain assignment.
/// Bound twice, the value is whatever the last one to run says, and reading
/// the first named a table Django does not use (second review, S-06). The
/// parser records a binding it does not read (under `if`/`try`, a tuple
/// target, `:=`, `+=`, `del`) with no value at all.
fn one_assignment<'f>(
    name: &str,
    mut bindings: impl Iterator<Item = &'f Symbol>,
) -> Option<Result<&'f Symbol, String>> {
    let first = bindings.next()?;
    Some(if bindings.next().is_some() {
        Err(format!("{name} is assigned more than once"))
    } else if first.value_span.is_none() {
        Err(format!(
            "{name} is bound conditionally or in a form not read"
        ))
    } else {
        Ok(first)
    })
}

/// [`meta_option`] of a model's class.
fn model_meta_option<'f>(
    python: &[&'f FileAnalysis],
    model: &OrmModel,
    option: &'f str,
) -> Option<Result<&'f Symbol, String>> {
    let file = python.iter().copied().find(|f| f.path == model.file)?;
    let class = file
        .symbols
        .iter()
        .find(|s| s.kind == SymbolKind::Class && s.name == model.name && s.span == model.span)?;
    meta_option(file, class, option)
}

fn django_app_label(model_file: &str, python: &[&FileAnalysis]) -> Result<String, String> {
    let parent = |p: &str| {
        p.rsplit_once('/')
            .map(|(d, _)| d.to_owned())
            .unwrap_or_default()
    };
    let mut dir = parent(model_file);
    if dir.ends_with("/models") || dir == "models" {
        dir = parent(&dir); // models/ package: the app is its parent
    }
    let dir_name = dir.rsplit('/').next().unwrap_or(&dir).to_owned();
    let apps_path = if dir.is_empty() {
        "apps.py".to_owned()
    } else {
        format!("{dir}/apps.py")
    };
    let Some(apps) = python.iter().find(|f| f.path == apps_path) else {
        return Err(format!(
            "the app package has no apps.py stating its label ({apps_path})"
        ));
    };
    // The value must *be* a literal: `LABELS["store"]` and `pick("store")` are
    // not `store` (second review, S-07; the rule R-13 set for Meta options).
    let literal_of = |decl: &Symbol| assigned_literal(apps, decl);
    let mut labels: Vec<String> = Vec::new();
    for config in apps.symbols.iter().filter(|s| {
        s.kind == SymbolKind::Class
            && s.enclosing.is_none()
            && s.bases.iter().any(|b| b.ends_with("AppConfig"))
    }) {
        // Assigned twice, the label is whatever the last assignment says;
        // which one that is depends on control flow, so two refuse.
        let attr = |name| {
            let mut found = class_bindings(apps, config, name);
            match (found.next(), found.next()) {
                (Some(only), None) => Some(Ok(only)),
                (Some(_), Some(_)) => Some(Err(())),
                _ => None,
            }
        };
        if let Some(decl) = attr("label") {
            let Ok(decl) = decl else {
                return Err(format!("{apps_path} assigns `label` more than once"));
            };
            match literal_of(decl) {
                Some(l) if !l.is_empty() => labels.push(l),
                _ => return Err(format!("{apps_path} states a label that is not a literal")),
            }
        } else if let Some(decl) = attr("name") {
            let Ok(decl) = decl else {
                return Err(format!("{apps_path} assigns `name` more than once"));
            };
            match literal_of(decl) {
                Some(n) if n.rsplit('.').next() == Some(dir_name.as_str()) => {
                    labels.push(dir_name.clone());
                }
                Some(n) => {
                    return Err(format!(
                        "{apps_path} names app `{n}`, not the package `{dir_name}`"
                    ));
                }
                None => return Err(format!("{apps_path} states a name that is not a literal")),
            }
        }
    }
    labels.sort();
    labels.dedup();
    match labels.len() {
        1 => Ok(labels.remove(0)),
        0 => Err(format!(
            "{apps_path} has no AppConfig stating a name or label"
        )),
        _ => Err(format!("{apps_path} has AppConfigs with different labels")),
    }
}

/// Finds ORM model classes in one file (slices 1 and 3), plus (R7-C6) Django
/// models that inherit from another Django model class defined in the same
/// file — typically an abstract base such as `TimestampedModel` — and models
/// deriving from `AbstractUser`/`AbstractBaseUser` imported from
/// `django.contrib.auth.models`.
#[must_use]
pub fn discover_models(file: &FileAnalysis) -> Vec<OrmModel> {
    discover_file_models(file, &mut ModelTrace::new(None))
}

/// [`discover_models`], with what the bases are bound to followed by `trace`.
fn discover_file_models(file: &FileAnalysis, trace: &mut ModelTrace<'_, '_>) -> Vec<OrmModel> {
    let mut models = discover_direct_models(file, trace);
    let auth_bases: Vec<String> = file
        .imports
        .iter()
        .filter(|i| i.specifier == "django.contrib.auth.models")
        .flat_map(|i| i.named.iter())
        .filter(|n| n.imported == "AbstractUser" || n.imported == "AbstractBaseUser")
        .map(|n| n.local.clone().unwrap_or_else(|| n.imported.clone()))
        .collect();
    loop {
        let django: HashSet<String> = models
            .iter()
            .filter(|m| m.flavor == OrmFlavor::Django)
            .map(|m| m.name.clone())
            .collect();
        let known: HashSet<String> = models.iter().map(|m| m.name.clone()).collect();
        let added: Vec<OrmModel> = file
            .symbols
            .iter()
            .filter(|s| {
                s.kind == SymbolKind::Class && s.enclosing.is_none() && !known.contains(&s.name)
            })
            .filter_map(|class| {
                let base = class.bases.iter().find(|b| {
                    let tail = b.rsplit('.').next().unwrap_or(b);
                    (django.contains(tail) && !b.contains('.')) || auth_bases.contains(b)
                })?;
                Some(OrmModel {
                    name: class.name.clone(),
                    flavor: OrmFlavor::Django,
                    base: base.clone(),
                    table: resolve_table(file, class, OrmFlavor::Django),
                    file: file.path.clone(),
                    span: class.span,
                    assumes: None,
                })
            })
            .collect();
        if added.is_empty() {
            return models;
        }
        models.extend(added);
    }
}

/// Every model in the project: each file's own ([`discover_models`]), plus
/// classes whose base is a model declared **in another file** (T-007).
///
/// `class Order(TimeStamped)` with `from .base import TimeStamped` is the
/// ordinary Django layout: one abstract base, shared by every app. A class is
/// a model when one of its bases *resolves*, through the file's own imports
/// or a star import [`project_base`] can follow, to a class already known to
/// be a model; it takes that model's flavour.
/// The step repeats until nothing is added, so a chain of bases across
/// several files is followed. A base that is merely *named* like a model, or
/// whose import is ambiguous or leaves the project, makes nothing a model.
fn discover_project_models(
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
    trace: &mut ModelTrace<'_, '_>,
) -> Vec<OrmModel> {
    let mut models: Vec<OrmModel> = python
        .iter()
        .flat_map(|file| discover_file_models(file, trace))
        .collect();
    // What a base resolves to does not change between rounds; only which
    // classes are known to be models does. Resolved once per (file, base).
    let mut resolved: HashMap<(usize, String), Option<ProjectBase>> = HashMap::new();
    // Whether each file's `Base` is a declarative base, likewise fixed.
    let mut declarative: HashMap<usize, bool> = HashMap::new();
    loop {
        let known: HashMap<(&str, &str), &OrmModel> = models
            .iter()
            .filter(|model| model.flavor != OrmFlavor::Unspecified)
            .map(|model| ((model.file.as_str(), model.name.as_str()), model))
            .collect();
        let is_model: HashSet<(&str, &str)> = models
            .iter()
            .map(|model| (model.file.as_str(), model.name.as_str()))
            .collect();

        let mut added: Vec<OrmModel> = Vec::new();
        for (file_index, file) in python.iter().enumerate() {
            for class in &file.symbols {
                if class.kind != SymbolKind::Class
                    || class.enclosing.is_some()
                    || is_model.contains(&(file.path.as_str(), class.name.as_str()))
                {
                    continue;
                }
                let inherited = class.bases.iter().find_map(|base| {
                    if let Some(((declared_in, name), assumes)) = resolved
                        .entry((file_index, base.clone()))
                        .or_insert_with(|| project_base(index, file, base))
                        .as_ref()
                    {
                        let parent = known.get(&(declared_in.as_str(), name.as_str()));
                        let evidence = parent.and_then(|parent| match parent.flavor {
                            OrmFlavor::Django => Some(BaseEvidence::Django),
                            OrmFlavor::SqlAlchemy => Some(BaseEvidence::SqlAlchemy),
                            // `table=True` is not inherited.
                            OrmFlavor::SqlModel | OrmFlavor::Unspecified => None,
                        });
                        if let Some(evidence) = evidence {
                            let inherited = parent.and_then(|parent| parent.assumes.as_ref());
                            let assumes = both_assumed(assumes.clone(), inherited);
                            return Some((base.clone(), evidence, assumes));
                        }
                    }
                    // `from app.db import Base`, where `app/db.py` says
                    // `Base = declarative_base()`, or re-exports one from
                    // `sqlalchemy`: not a model itself, but what makes its
                    // subclasses SQLAlchemy ones (#202).
                    (base == TRACED_BASE
                        && *declarative.entry(file_index).or_insert_with(|| {
                            traces_to_declarative_base(file, TRACED_BASE, Some(index), 0)
                        }))
                    .then(|| (base.clone(), BaseEvidence::SqlAlchemy, None))
                });
                if let Some((base, evidence, assumes)) = inherited {
                    added.push(OrmModel {
                        assumes,
                        ..model_with_base(file, class, evidence, base)
                    });
                }
            }
        }
        if added.is_empty() {
            return models;
        }
        models.extend(added);
    }
}

// ── Possible models whose base cannot be read (issue #162) ──────────
//
// `class AuditLogEntry(AbstractLogEntry)`, the base from django-auditlog, is a
// model only if the library's class is one, and the library is not in the
// analysed tree. Claiming a table would be a guess, but saying nothing hid the
// class entirely: it was in neither `models` nor `ambiguous`. It is reported
// as a candidate whose table is unresolved, with the unread base named.
//
// Which classes qualify is deliberately narrow. Forms, serializers, filter
// sets, factories, enums, exceptions and test cases all subclass an imported
// name, so that alone says nothing. A candidate must also say something only a
// model says: assign a field class from `django.db.models` in its body, set a
// `Meta` option only a model's `Meta` takes, or assign SQLAlchemy's
// `__tablename__` (#255). A bare `Meta` does not count — forms, serializers,
// filter sets and factories each have one — and neither does use with
// `.objects`, which mongoengine documents share. A class inheriting, inside
// the project, from a candidate is one too: it inherits the fields that made
// its base one.

/// `Meta` options that only a Django model's `Meta` takes.
///
/// `abstract` is absent because `factory_boy` factories take it too, and
/// `model`, `fields` and `ordering` because forms, serializers, filter sets
/// and tables declare them.
const MODEL_ONLY_META_OPTIONS: [&str; 14] = [
    "db_table",
    "db_tablespace",
    "managed",
    "proxy",
    "app_label",
    "indexes",
    "constraints",
    "unique_together",
    "index_together",
    "default_related_name",
    "get_latest_by",
    "order_with_respect_to",
    "base_manager_name",
    "default_manager_name",
];

/// Modules a model field class is imported from by name
/// (`from django.db.models import ForeignKey`), submodules included.
const MODEL_FIELD_MODULES: [&str; 4] = [
    "django.db.models",
    "django.contrib.gis.db.models",
    "django.contrib.postgres.fields",
    "django.contrib.contenttypes.fields",
];

/// What [`discover_unresolved_candidates`] knows about a class it took.
struct Taken {
    flavor: OrmFlavor,
    /// The base written `Model`, `models.Model` or `db.Model` that is not
    /// shown to be an ORM's, and the class inheriting it directly when that is
    /// not this one.
    unproven: Option<(String, Option<String>)>,
    /// Taken for a base that may be a model, because its import matches a
    /// file where it is one and another file too.
    ambiguous: bool,
}

/// Classes that may be models although nothing proves it, each as an
/// [`OrmModel`] whose table is unresolved with the reason: those that speak a
/// model's vocabulary and inherit from a class outside the analysed tree
/// (#162) or from one that several project files may hold, those whose base is
/// spelled as an ORM's but not shown to be one (#255), and those with a base
/// that is a model in one of the files its import matches.
///
/// `recognised` holds every class already found to be a model, which is never
/// also a candidate.
fn discover_unresolved_candidates(
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
    recognised: &HashMap<(String, String), OrmFlavor>,
    trace: &mut ModelTrace<'_, '_>,
) -> Vec<OrmModel> {
    let mut candidates: Vec<OrmModel> = Vec::new();
    let mut taken: HashMap<(String, String), Taken> = HashMap::new();

    // Classes that are candidates by what they say themselves.
    for file in python {
        for class in top_level(file) {
            let key = (file.path.clone(), class.name.clone());
            if recognised.contains_key(&key) || taken.contains_key(&key) {
                continue;
            }
            let Some(this) = taken_for_itself(file, class, trace) else {
                continue;
            };
            let candidate = unresolved_candidate(python, index, file, class, &this);
            // An abstract class is not listed, but what inherits from it is
            // no more proven than it is.
            if candidate.is_some() || this.unproven.is_some() {
                taken.insert(key, this);
            }
            candidates.extend(candidate);
        }
    }

    // Classes inheriting, through the project's imports, from a candidate, or
    // from what may be one or a model, repeated until nothing is added. Each
    // base is resolved once.
    let mut resolved: HashMap<(usize, String), Option<ProjectBase>> = HashMap::new();
    let mut possible: HashMap<(usize, String), Vec<(String, String)>> = HashMap::new();
    loop {
        let mut added: Vec<((String, String), Taken, Option<OrmModel>)> = Vec::new();
        for (file_index, file) in python.iter().enumerate() {
            for class in top_level(file) {
                let key = (file.path.clone(), class.name.clone());
                if recognised.contains_key(&key) || taken.contains_key(&key) {
                    continue;
                }
                let parent = class.bases.iter().find_map(|base| {
                    let (target, _) = resolved
                        .entry((file_index, base.clone()))
                        .or_insert_with(|| project_base(index, file, base))
                        .as_ref()?;
                    Some((target.1.clone(), taken.get(target)?))
                });
                // Whatever such a base is, its schemas have no table (#321).
                let is_a_schema = |flavor: OrmFlavor| {
                    flavor == OrmFlavor::SqlModel && !says_it_is_a_table(file, class)
                };
                if parent
                    .as_ref()
                    .is_some_and(|(_, parent)| is_a_schema(parent.flavor))
                {
                    continue;
                }
                let this = if let Some((parent_name, parent)) = parent {
                    Taken {
                        flavor: spoken_orm(file, class).unwrap_or(parent.flavor),
                        unproven: parent.unproven.as_ref().map(|(base, through)| {
                            let through = through.clone().unwrap_or(parent_name);
                            (base.clone(), Some(through))
                        }),
                        ambiguous: parent.ambiguous,
                    }
                } else {
                    let flavor = class.bases.iter().find_map(|base| {
                        let declarations = possible
                            .entry((file_index, base.clone()))
                            .or_insert_with(|| {
                                index
                                    .ambiguous_python(file, base)
                                    .map_or_else(Vec::new, |found| found.declarations)
                            });
                        possible_flavor(declarations, index, recognised, &taken)
                    });
                    let Some(flavor) = flavor.filter(|flavor| !is_a_schema(*flavor)) else {
                        continue;
                    };
                    Taken {
                        flavor: spoken_orm(file, class).unwrap_or(flavor),
                        unproven: None,
                        ambiguous: true,
                    }
                };
                if trace.sqlmodel_base(file, class).is_some() {
                    continue;
                }
                let candidate = unresolved_candidate(python, index, file, class, &this);
                if candidate.is_some() || this.unproven.is_some() || this.ambiguous {
                    added.push((key, this, candidate));
                }
            }
        }
        let mut grew = false;
        for (key, this, candidate) in added {
            if let std::collections::hash_map::Entry::Vacant(entry) = taken.entry(key) {
                entry.insert(this);
                candidates.extend(candidate);
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    candidates.sort_by(|a, b| (&a.file, a.span.start_line).cmp(&(&b.file, b.span.start_line)));
    candidates
}

/// What makes a class a candidate whatever its bases turn out to be: it speaks
/// a model's vocabulary, or has a base spelled as an ORM's and not shown to be
/// one.
fn taken_for_itself(
    file: &FileAnalysis,
    class: &Symbol,
    trace: &mut ModelTrace<'_, '_>,
) -> Option<Taken> {
    let is_a_table = says_it_is_a_table(file, class);
    let unproven = class
        .bases
        .iter()
        .find(|base| {
            if is_a_table {
                trace.verdict(file, base) == BaseVerdict::Unproven
            } else {
                is_model_spelling(base) && trace.base(file, base) == Some(BaseVerdict::Unproven)
            }
        })
        .cloned();
    // `table=True` means nothing where every base is known to be another
    // library's or the project's own.
    if is_a_table && unproven.is_none() {
        return None;
    }
    let flavor = match (spoken_orm(file, class), &unproven) {
        (Some(flavor), _) => flavor,
        (None, Some(base)) => match conventional_evidence(base) {
            Some(BaseEvidence::Django) => OrmFlavor::Django,
            Some(BaseEvidence::SqlAlchemy) => OrmFlavor::SqlAlchemy,
            _ => OrmFlavor::Unspecified,
        },
        (None, None) => return None,
    };
    // `crate::sqlmodel` has decided what this is.
    if trace.sqlmodel_base(file, class).is_some() {
        return None;
    }
    Some(Taken {
        flavor,
        unproven: unproven.map(|base| (base, None)),
        ambiguous: false,
    })
}

/// The ORM of the models among `declarations`, each a class a base may be;
/// `None` when none is a model or a candidate. `SQLAlchemy`'s when one is a
/// declarative base, which is no model but makes its subclasses ones.
fn possible_flavor(
    declarations: &[(String, String)],
    index: &ModuleIndex<'_>,
    recognised: &HashMap<(String, String), OrmFlavor>,
    taken: &HashMap<(String, String), Taken>,
) -> Option<OrmFlavor> {
    let mut flavors = declarations.iter().filter_map(|at| {
        recognised
            .get(at)
            .copied()
            .or_else(|| taken.get(at).map(|t| t.flavor))
            .or_else(|| {
                index
                    .file(&at.0)
                    .is_some_and(|file| traces_to_declarative_base(file, &at.1, Some(index), 0))
                    .then_some(OrmFlavor::SqlAlchemy)
            })
    });
    let first = flavors.next()?;
    Some(if flavors.all(|flavor| flavor == first) {
        first
    } else {
        OrmFlavor::Unspecified
    })
}

/// The module-level classes of a file.
pub(crate) fn top_level(file: &FileAnalysis) -> impl Iterator<Item = &Symbol> {
    file.symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Class && s.enclosing.is_none())
}

/// The candidate `class` is, when some class it inherits from is outside the
/// analysed tree or in one of several files, or its base is not shown to be an
/// ORM's.
fn unresolved_candidate(
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
    file: &FileAnalysis,
    class: &Symbol,
    taken: &Taken,
) -> Option<OrmModel> {
    // An abstract class never has a table, so listing it says nothing. Its
    // subclasses are judged on their own evidence.
    if declares_abstract(file, class) {
        return None;
    }
    let outside = unread_bases(python, index, file, class);
    let (base, reason) = match &taken.unproven {
        // A base that is not read says it better, unless it stands beside the
        // unproven one: a library mixin.
        Some((base, through))
            if !outside
                .iter()
                .any(|o| o.base == *base || (through.is_none() && o.through.is_some())) =>
        {
            let through = through
                .as_ref()
                .map(|class| format!(" (inherited through `{class}`)"))
                .unwrap_or_default();
            (
                base.clone(),
                format!(
                    "base `{base}`{through} is not shown to be an ORM's model base, so whether \
                     the class is a model, and its table, are unknown"
                ),
            )
        }
        _ => (outside.first()?.base.clone(), unread_reason(&outside)),
    };
    Some(OrmModel {
        name: class.name.clone(),
        // Whose vocabulary or base made it a candidate; whether it is a model
        // at all is what the reason leaves open.
        flavor: taken.flavor,
        base,
        table: TableName::Unresolved { reason },
        file: file.path.clone(),
        span: class.span,
        assumes: None,
    })
}

/// Whether a class's own `Meta` sets `abstract` to a literal `True`.
///
/// Read by value, as `meta_flag_refusal` reads it (#161). Anything else — a
/// literal `False`, a name, a conditional binding — leaves the class reported.
fn declares_abstract(file: &FileAnalysis, class: &Symbol) -> bool {
    metas_of(file, class).any(|meta| {
        file.symbols.iter().any(|s| {
            s.kind == SymbolKind::Variable
                && s.name == "abstract"
                && s.enclosing.as_deref() == Some("Meta")
                && s.span.start_line >= meta.span.start_line
                && s.span.end_line <= meta.span.end_line
                && s.value_bool == Some(true)
        })
    })
}

/// A base class whose import leaves the project, or matches several files in
/// it.
struct UnreadBase {
    /// The base as written where it is inherited.
    base: String,
    /// The module its import names.
    module: String,
    /// The project class that inherits it directly — the nearest one to the
    /// unread base — when that is not the class itself.
    through: Option<String>,
    /// Why that module is refused, when files in the project match it.
    ambiguous: Option<&'static str>,
}

/// Every base, at any depth through classes in the project, whose import
/// leaves the project or matches several files in it; in the order Python
/// lists them, nearest first.
///
/// `object` is not one: it is the absence of a base. A base that does not
/// resolve to one class for any other reason is not followed, and is not
/// named either, since neither is known of it.
fn unread_bases(
    python: &[&FileAnalysis],
    index: &ModuleIndex<'_>,
    file: &FileAnalysis,
    class: &Symbol,
) -> Vec<UnreadBase> {
    let mut out: Vec<UnreadBase> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut pending: std::collections::VecDeque<(&FileAnalysis, &Symbol, Option<String>)> =
        std::collections::VecDeque::from([(file, class, None)]);
    while let Some((at, current, through)) = pending.pop_front() {
        for base in current.bases.iter().filter(|b| b.as_str() != "object") {
            let mut add = |module: String, ambiguous: Option<&'static str>| {
                if !out.iter().any(|o| o.base == *base && o.module == module) {
                    out.push(UnreadBase {
                        base: base.clone(),
                        module,
                        through: through.clone(),
                        ambiguous,
                    });
                }
            };
            match classify_base(index, at, base) {
                BaseKind::External => {
                    let head = base.split('.').next().unwrap_or(base);
                    if let Resolution::Unresolved { module, .. } = index.resolve_python(at, head) {
                        add(module, None);
                    }
                }
                BaseKind::Unreadable => {
                    if let Some(found) = index.ambiguous_python(at, base) {
                        add(found.module, Some(found.reason));
                    } else if let Some(module) = outside_module_import(index, at, base) {
                        // `import polymorphic.models as poly` then
                        // `class M(poly.PolymorphicModel)`: a module import,
                        // which `classify_base` does not follow, of a module
                        // the project does not contain.
                        add(module, None);
                    }
                }
                BaseKind::Project(declared_in, name) => {
                    if !seen.insert((declared_in.clone(), name.clone())) {
                        continue;
                    }
                    let Some(base_file) = python.iter().find(|f| f.path == declared_in) else {
                        continue;
                    };
                    if let Some(base_class) = base_file.symbols.iter().find(|s| {
                        s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == name
                    }) {
                        pending.push_back((base_file, base_class, Some(name.clone())));
                    }
                }
            }
        }
    }
    out
}

/// The module a dotted base's head is bound to by a plain `import`, when that
/// module is not in the project.
///
/// Only an unambiguous binding answers: one `import` statement binding the
/// head, and neither a `from … import` nor a module-level declaration of the
/// same name.
fn outside_module_import(index: &ModuleIndex<'_>, at: &FileAnalysis, base: &str) -> Option<String> {
    let (head, _) = base.split_once('.')?;
    let binds = |import: &cartograph_parser::model::Import| {
        import.named.is_empty()
            && match import.namespace_name.as_deref() {
                Some(alias) => alias == head,
                None => import.specifier.split('.').next() == Some(head),
            }
    };
    let named_elsewhere = at.imports.iter().any(|import| {
        import
            .named
            .iter()
            .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == head)
    }) || at
        .symbols
        .iter()
        .any(|s| s.enclosing.is_none() && s.name == head);
    let mut bindings = at.imports.iter().filter(|import| binds(import));
    let (Some(import), None, false) = (bindings.next(), bindings.next(), named_elsewhere) else {
        return None;
    };
    (index.python_module(&import.specifier, &at.path) == PythonModule::Outside)
        .then(|| import.specifier.clone())
}

/// Why a candidate's table, and whether it is a model, are unknown.
fn unread_reason(unread: &[UnreadBase]) -> String {
    let outside: Vec<String> = unread
        .iter()
        .filter(|o| o.ambiguous.is_none())
        .map(|o| match &o.through {
            None => format!("`{}` (imported from `{}`)", o.base, o.module),
            Some(via) => format!(
                "`{}` (imported from `{}`, inherited through `{via}`)",
                o.base, o.module
            ),
        })
        .collect();
    let mut clauses: Vec<String> = Vec::new();
    match outside.split_last() {
        Some((only, [])) => clauses.push(format!("base {only} is not in the analysed tree")),
        Some((last, init)) => clauses.push(format!(
            "bases {} and {last} are not in the analysed tree",
            init.join(", ")
        )),
        None => {}
    }
    clauses.extend(unread.iter().filter_map(|o| {
        let refused = o.ambiguous?;
        let through = o
            .through
            .as_ref()
            .map(|class| format!(" (inherited through `{class}`)"))
            .unwrap_or_default();
        Some(format!(
            "base `{}`{through} is imported from `{}`, which {refused}",
            o.base, o.module
        ))
    }));
    format!(
        "{}, so whether the class is a model, and its table, are unknown",
        clauses.join(", and ")
    )
}

/// The ORM only whose models say what a class says of itself:
/// `table=True` is `SQLModel`'s, `__tablename__` `SQLAlchemy`'s, a model field or
/// a model-only `Meta` option Django's.
fn spoken_orm(file: &FileAnalysis, class: &Symbol) -> Option<OrmFlavor> {
    if says_it_is_a_table(file, class) {
        Some(OrmFlavor::SqlModel)
    } else if declares_tablename(file, class) {
        Some(OrmFlavor::SqlAlchemy)
    } else {
        speaks_django_vocabulary(file, class).then_some(OrmFlavor::Django)
    }
}

/// Whether a class says something only a Django model says: a model field
/// assigned in its body, or a model-only option in its own `Meta`.
fn speaks_django_vocabulary(file: &FileAnalysis, class: &Symbol) -> bool {
    let declares_field = file
        .symbols
        .iter()
        .filter(|s| {
            s.kind == SymbolKind::Variable
                && s.enclosing.as_deref() == Some(class.name.as_str())
                && within(s.span, class.span)
        })
        .filter_map(|s| s.value_span)
        .any(|value| {
            file.calls.iter().any(|call| {
                (call.span.start_line, call.span.start_column)
                    == (value.start_line, value.start_column)
                    && within(call.span, value)
                    && is_model_field(file, &call.callee)
            })
        });
    declares_field
        || metas_of(file, class).any(|meta| {
            file.symbols.iter().any(|s| {
                s.kind == SymbolKind::Variable
                    && MODEL_ONLY_META_OPTIONS.contains(&s.name.as_str())
                    && binds_in(file, meta, s)
            })
        })
}

/// Whether a class assigns `__tablename__` in its body.
fn declares_tablename(file: &FileAnalysis, class: &Symbol) -> bool {
    class_bindings(file, class, "__tablename__").any(|s| s.kind == SymbolKind::Variable)
}

/// Whether a call constructs a Django model field: `models.CharField(…)`,
/// `pg.ArrayField(…)` or `django.db.models.CharField(…)` whose object is bound
/// to a module of model fields, or `ForeignKey(…)` imported from one.
///
/// Judged by the import, not the name: `forms.CharField`,
/// `serializers.CharField`, mongoengine's `StringField` and mptt's
/// `TreeForeignKey` are not counted.
fn is_model_field(file: &FileAnalysis, callee: &Callee) -> bool {
    let field_class = |name: &str| name.ends_with("Field") || name.ends_with("ForeignKey");
    match callee {
        Callee::Member { object, property } => {
            field_class(property)
                && object_module(file, object).is_some_and(|module| is_field_module(&module))
        }
        Callee::Identifier { name } => file.imports.iter().any(|import| {
            is_field_module(&import.specifier)
                && import.named.iter().any(|n| {
                    n.local.as_deref().unwrap_or(n.imported.as_str()) == name
                        && field_class(&n.imported)
                })
        }),
    }
}

/// Whether `module` is one of [`MODEL_FIELD_MODULES`] or inside one.
fn is_field_module(module: &str) -> bool {
    MODEL_FIELD_MODULES
        .iter()
        .any(|fields| module_is_in(module, fields))
}

/// The module a dotted callee's object names, through the file's imports:
/// `models` after `from django.db import models` is `django.db.models`, `pg`
/// after `from django.contrib.postgres import fields as pg` is
/// `django.contrib.postgres.fields`, and `django.db.models` after
/// `import django.db.models` is itself.
///
/// `None` unless exactly one import binds the object's first name and no
/// module-level declaration rebinds it.
pub(crate) fn object_module(file: &FileAnalysis, object: &[String]) -> Option<String> {
    let (head, rest) = object.split_first()?;
    if file
        .symbols
        .iter()
        .any(|s| s.enclosing.is_none() && s.name == *head)
    {
        return None;
    }
    let mut bound: Vec<String> = Vec::new();
    for import in &file.imports {
        for n in &import.named {
            if n.local.as_deref().unwrap_or(n.imported.as_str()) == head {
                bound.push(format!("{}.{}", import.specifier, n.imported));
            }
        }
        if import.named.is_empty() {
            match import.namespace_name.as_deref() {
                Some(alias) if alias == head => bound.push(import.specifier.clone()),
                // `import django.db.models` binds `django`.
                None if import.specifier.split('.').next() == Some(head.as_str()) => {
                    bound.push(head.clone());
                }
                _ => {}
            }
        }
    }
    bound.sort();
    bound.dedup();
    let [module] = bound.as_slice() else {
        return None;
    };
    let mut path = module.clone();
    for part in rest {
        path.push('.');
        path.push_str(part);
    }
    Some(path)
}

fn discover_direct_models(file: &FileAnalysis, trace: &mut ModelTrace<'_, '_>) -> Vec<OrmModel> {
    file.symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Class && s.enclosing.is_none())
        .filter_map(|class| {
            let (evidence, base) = model_base(file, class, trace)?;
            Some(model_with_base(file, class, evidence, base))
        })
        .collect()
}

/// The model `class` is, given what its base proves.
fn model_with_base(
    file: &FileAnalysis,
    class: &Symbol,
    evidence: BaseEvidence,
    base: String,
) -> OrmModel {
    let (flavor, table) = match evidence {
        BaseEvidence::Django => (
            OrmFlavor::Django,
            resolve_table(file, class, OrmFlavor::Django),
        ),
        BaseEvidence::SqlAlchemy => (
            OrmFlavor::SqlAlchemy,
            resolve_table(file, class, OrmFlavor::SqlAlchemy),
        ),
        BaseEvidence::Either => resolve_shared_base(file, class),
    };
    OrmModel {
        name: class.name.clone(),
        flavor,
        base,
        table,
        file: file.path.clone(),
        span: class.span,
        assumes: None,
    }
}

/// The ORM base a class inherits from, if any.
///
/// Only an exact base name counts: a class named `OrderBase` is not a model,
/// and neither is one inheriting from an unrelated class. A base written
/// `Base` counts only when this file shows it is a declarative base
/// ([`is_declarative_base`]), one imported from elsewhere in the project being
/// traced by [`discover_project_models`]; one written `Model`, `models.Model`
/// or `db.Model` only as [`ModelTrace::base`] reads it, or, where that neither
/// shows an ORM's base nor rules one out, when the class names its own table.
/// A base that says which ORM by its own spelling goes before a bare `Model`.
fn model_base(
    file: &FileAnalysis,
    class: &Symbol,
    trace: &mut ModelTrace<'_, '_>,
) -> Option<(BaseEvidence, String)> {
    let mut found: Option<(u8, BaseEvidence, &String)> = None;
    for base in &class.bases {
        let evidence = match trace.base(file, base) {
            Some(BaseVerdict::Orm(evidence)) => evidence,
            Some(BaseVerdict::Unproven) if names_its_table(file, class) => BaseEvidence::Either,
            None if base == TRACED_BASE && is_declarative_base(file, base) => {
                BaseEvidence::SqlAlchemy
            }
            _ => continue,
        };
        let rank = match (conventional_evidence(base), evidence) {
            (Some(BaseEvidence::Django), _) => 0,
            (Some(_), _) => 1,
            (None, _) if base == TRACED_BASE => 1,
            (None, _) => 2,
        };
        if found.is_none_or(|(known, _, _)| rank < known) {
            found = Some((rank, evidence, base));
        }
    }
    found.map(|(_, evidence, base)| (evidence, base.clone()))
}

/// Whether a class itself says it has a table: `__tablename__` or `__table__`
/// in its body, or `db_table` in its `Meta`.
fn names_its_table(file: &FileAnalysis, class: &Symbol) -> bool {
    table_member(file, class).is_some()
        || (metas_of(file, class).next().is_some()
            && declared_table(file, class, OrmFlavor::Django).is_some())
}

/// The `__tablename__` or `__table__` a class body binds, by assignment or by
/// a method (`@declared_attr`).
pub(crate) fn table_member<'f>(file: &'f FileAnalysis, class: &'f Symbol) -> Option<&'f Symbol> {
    class_bindings(file, class, "__tablename__")
        .chain(class_bindings(file, class, "__table__"))
        .min_by_key(|s| (s.span.start_line, s.span.start_column))
}

/// Whether `name`, as bound in `file`, is a `SQLAlchemy` declarative base
/// (#202), judged from this file alone. See [`traces_to_declarative_base`].
fn is_declarative_base(file: &FileAnalysis, name: &str) -> bool {
    traces_to_declarative_base(file, name, None, 0)
}

/// How many project modules a `Base` import is followed through.
const MAX_BASE_HOPS: usize = 8;

/// Whether `name`, as bound in `file`, is a `SQLAlchemy` declarative base
/// (#202).
///
/// Read from what binds the name, never from the name. Every binding that
/// runs must be one, and there must be at least one; a binding inside an
/// `if TYPE_CHECKING:` block does not run and is not counted, so
/// `Base = Any` for the checker beside the real `Base` decides nothing. A
/// binding is a declarative base when it is:
///
/// - an import from a `sqlalchemy` module
///   (`from sqlalchemy.orm import DeclarativeBase as Base`);
/// - with `index`, an import from a project module, followed to what binds
///   the name there, a `sqlalchemy` re-export included;
/// - the result of `declarative_base()` or `automap_base()`, aliases
///   included, or of `.generate_base()` on a `registry(...)`, called
///   directly or through a module-level name bound to one;
/// - a class decorated `@as_declarative()` or
///   `@<registry>.as_declarative_base()`.
///
/// Each function, class or module named must itself be imported from
/// `sqlalchemy`. A class *inheriting* `DeclarativeBase` needs nothing here:
/// it is a model by its own base, and its subclasses are found through it.
/// Not proof: a name both declared and imported (which runs last is not
/// recorded), assigned some other value, produced by a project function that
/// happens to be called `declarative_base`, bound by a star import, or not
/// bound at all.
pub(crate) fn traces_to_declarative_base(
    file: &FileAnalysis,
    name: &str,
    index: Option<&ModuleIndex<'_>>,
    hop: usize,
) -> bool {
    let declarations: Vec<&Symbol> = runtime_declarations(file, name).collect();
    let imports: Vec<&Import> = file
        .imports
        .iter()
        .filter(|import| import_binds(import, name) && !checker_only(file, import.span))
        .collect();
    match (declarations.is_empty(), imports.is_empty()) {
        (false, true) => declarations
            .iter()
            .all(|declaration| declares_declarative_base(file, declaration)),
        (true, false) => {
            if imports
                .iter()
                .all(|import| import_is_from(import, "sqlalchemy"))
            {
                return true;
            }
            let Some(index) = index else {
                return false;
            };
            if hop >= MAX_BASE_HOPS {
                return false;
            }
            match index.resolve_python(file, name) {
                Resolution::Declared {
                    file: declared_in,
                    name: declared,
                    ..
                } => index.file(&declared_in).is_some_and(|declaring| {
                    traces_to_declarative_base(declaring, &declared, Some(index), hop + 1)
                }),
                // The chain left the project at a `sqlalchemy` import.
                Resolution::Unresolved { module, .. } => {
                    module == "sqlalchemy" || module.starts_with("sqlalchemy.")
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Module-level declarations of `name` in `file` that run: those outside an
/// `if TYPE_CHECKING:` block.
pub(crate) fn runtime_declarations<'f>(
    file: &'f FileAnalysis,
    name: &'f str,
) -> impl Iterator<Item = &'f Symbol> {
    file.symbols.iter().filter(move |s| {
        s.enclosing.is_none()
            && s.name == name
            && matches!(
                s.kind,
                SymbolKind::Class | SymbolKind::Function | SymbolKind::Variable
            )
            && !checker_only(file, s.span)
    })
}

/// Whether `span` lies inside an `if TYPE_CHECKING:` block whose guard is
/// `typing`'s (or `typing_extensions`'), by the file's imports.
pub(crate) fn checker_only(file: &FileAnalysis, span: Span) -> bool {
    file.type_checking_blocks
        .iter()
        .any(|block| within(span, block.body) && is_typing_guard(file, block))
}

fn is_typing_guard(file: &FileAnalysis, block: &TypeCheckingBlock) -> bool {
    let root = block.guard.split('.').next().unwrap_or(&block.guard);
    ["typing", "typing_extensions"]
        .iter()
        .any(|package| imported_from_package(file, root, package))
}

/// Every binding of `name` in the body of the class `owner`, of any kind: an
/// assignment, a method, a nested class, or one recorded with no value.
pub(crate) fn class_bindings<'f>(
    file: &'f FileAnalysis,
    owner: &'f Symbol,
    name: &'f str,
) -> impl Iterator<Item = &'f Symbol> {
    file.symbols
        .iter()
        .filter(move |s| s.name == name && binds_in(file, owner, s))
}

/// Whether `symbol` is bound in the body of the class `owner` when that runs.
///
/// One in an `if TYPE_CHECKING:` block of the body never is
/// (`__tablename__: str`, for the checker, beside the real one).
fn binds_in(file: &FileAnalysis, owner: &Symbol, symbol: &Symbol) -> bool {
    symbol.enclosing.as_deref() == Some(owner.name.as_str())
        && within(symbol.span, owner.span)
        && !file.type_checking_blocks.iter().any(|block| {
            within(block.body, owner.span)
                && within(symbol.span, block.body)
                && is_typing_guard(file, block)
        })
}

/// Whether a module-level declaration in `file` is a declarative base.
pub(crate) fn declares_declarative_base(file: &FileAnalysis, declaration: &Symbol) -> bool {
    match declaration.kind {
        SymbolKind::Variable => {
            let Some(value) = declaration.value_span else {
                return false;
            };
            is_declarative_call(file, value)
        }
        SymbolKind::Class => declaration.decorators.iter().any(|decorator| {
            let object: Vec<String> = decorator.split('.').map(str::to_owned).collect();
            match object.split_last() {
                Some((property, [])) => {
                    sqlalchemy_original(file, property) == Some(DECLARATIVE_DECORATOR)
                }
                Some((property, object)) => {
                    (property == DECLARATIVE_DECORATOR && sqlalchemy_root(file, object))
                        || (property == "as_declarative_base" && is_registry(file, object))
                }
                None => false,
            }
        }),
        _ => false,
    }
}

/// Whether calling `callee` returns a declarative base.
pub(crate) fn is_declarative_callee(file: &FileAnalysis, callee: &Callee) -> bool {
    match callee {
        Callee::Identifier { name } => sqlalchemy_original(file, name)
            .is_some_and(|original| DECLARATIVE_FACTORIES.contains(&original)),
        Callee::Member { object, property } => {
            (DECLARATIVE_FACTORIES.contains(&property.as_str()) && sqlalchemy_root(file, object))
                || (property == "generate_base" && is_registry(file, object))
        }
    }
}

/// Whether the call at `value` returns a declarative base.
fn is_declarative_call(file: &FileAnalysis, value: Span) -> bool {
    let direct = file
        .calls
        .iter()
        .any(|call| call.span == value && is_declarative_callee(file, &call.callee));
    // `registry(metadata=m).generate_base()`.
    direct
        || file.chained_calls.iter().any(|chained| {
            chained.span == value
                && chained.property == "generate_base"
                && file
                    .calls
                    .iter()
                    .any(|call| call.span == chained.receiver && is_registry_call(file, call))
        })
}

/// The name a `sqlalchemy` import gave `local`, when every import binding it
/// is a named import from `sqlalchemy` of that one name and nothing in the
/// file declares it: `db_base` after
/// `from sqlalchemy.orm import declarative_base as db_base`.
fn sqlalchemy_original<'f>(file: &'f FileAnalysis, local: &str) -> Option<&'f str> {
    if runtime_declarations(file, local).next().is_some() {
        return None;
    }
    let mut original: Option<&str> = None;
    for import in file.imports.iter().filter(|i| import_binds(i, local)) {
        let named = import
            .named
            .iter()
            .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == local)?;
        if !import_is_from(import, "sqlalchemy")
            || original.is_some_and(|o| o != named.imported.as_str())
        {
            return None;
        }
        original = Some(named.imported.as_str());
    }
    original
}

/// Whether a dotted receiver starts with a name bound by a `sqlalchemy`
/// import: `orm` after `from sqlalchemy import orm`, `sqlalchemy` after
/// `import sqlalchemy.orm`.
fn sqlalchemy_root(file: &FileAnalysis, object: &[String]) -> bool {
    object
        .first()
        .is_some_and(|root| imported_from_package(file, root, "sqlalchemy"))
}

/// Whether `object` is a module-level name every running binding of which
/// is a `registry(...)` call: `mapper_registry` after
/// `mapper_registry = registry(metadata=metadata)`.
fn is_registry(file: &FileAnalysis, object: &[String]) -> bool {
    let [name] = object else {
        return false;
    };
    let mut declarations = runtime_declarations(file, name).peekable();
    declarations.peek().is_some()
        && declarations.all(|declaration| {
            declaration.kind == SymbolKind::Variable
                && declaration.value_span.is_some_and(|value| {
                    file.calls
                        .iter()
                        .any(|call| call.span == value && is_registry_call(file, call))
                })
        })
}

/// Whether `call` constructs `sqlalchemy.orm`'s `registry`.
fn is_registry_call(file: &FileAnalysis, call: &CallSite) -> bool {
    match &call.callee {
        Callee::Identifier { name } => sqlalchemy_original(file, name) == Some("registry"),
        Callee::Member { object, property } => {
            property == "registry" && sqlalchemy_root(file, object)
        }
    }
}

/// Decides a shared-base class's ORM from what it declares.
///
/// `__tablename__` is `SQLAlchemy`'s and `Meta.db_table` is Django's, so either
/// one settles the question the base left open. When the class declares
/// neither, the flavour stays [`OrmFlavor::Unspecified`] rather than being
/// guessed, and the table is unresolved either way.
fn resolve_shared_base(file: &FileAnalysis, class: &Symbol) -> (OrmFlavor, TableName) {
    if let Some(table) = declared_table(file, class, OrmFlavor::SqlAlchemy) {
        return (OrmFlavor::SqlAlchemy, table);
    }
    if let Some(table) = declared_table(file, class, OrmFlavor::Django) {
        return (OrmFlavor::Django, table);
    }
    if let Some(member) = table_member(file, class) {
        let reason = format!("{} is not a string literal", member.name);
        return (OrmFlavor::SqlAlchemy, TableName::Unresolved { reason });
    }
    (
        OrmFlavor::Unspecified,
        TableName::Unresolved {
            reason: "the base is not shown to be Django's or SQLAlchemy's alone, and the class \
                     declares neither __tablename__ nor Meta.db_table"
                .into(),
        },
    )
}

/// Resolves a model's table name (slices 2 and 4).
fn resolve_table(file: &FileAnalysis, class: &Symbol, flavor: OrmFlavor) -> TableName {
    // An explicit declaration always wins over any convention.
    if let Some(declared) = declared_table(file, class, flavor) {
        return declared;
    }
    match flavor {
        // SQLAlchemy 2.0 requires __tablename__ on a declarative model; a
        // model without one is either abstract or uses a naming callback this
        // analysis cannot see.
        OrmFlavor::SqlAlchemy | OrmFlavor::SqlModel => TableName::Unresolved {
            reason: "no __tablename__ declared".into(),
        },
        // Django derives `applabel_modelname`, and the app label comes from
        // the app's configuration rather than this file. Deriving from the
        // class name alone would produce a wrong table for every app, so this
        // per-file answer stays Unresolved; `derive_django_default_table`
        // replaces it when the package's `apps.py` states the label.
        OrmFlavor::Django => TableName::Unresolved {
            reason: "no Meta.db_table; Django's default needs the app label".into(),
        },
        OrmFlavor::Unspecified => TableName::Unresolved {
            reason: "the ORM this class belongs to is not determined".into(),
        },
    }
}

/// An explicitly declared table name, if the class states one.
pub(crate) fn declared_table(
    file: &FileAnalysis,
    class: &Symbol,
    flavor: OrmFlavor,
) -> Option<TableName> {
    // SQLAlchemy declares on the class; Django declares inside a nested Meta.
    let (attribute, assignment) = match flavor {
        // A method alone (`@declared_attr`) declares no name to read.
        OrmFlavor::SqlAlchemy | OrmFlavor::SqlModel if !declares_tablename(file, class) => {
            return None;
        }
        OrmFlavor::SqlAlchemy | OrmFlavor::SqlModel => (
            "__tablename__",
            one_assignment(
                "__tablename__",
                class_bindings(file, class, "__tablename__"),
            )?,
        ),
        OrmFlavor::Django => ("db_table", meta_option(file, class, "db_table")?),
        OrmFlavor::Unspecified => return None,
    };
    let declaration = match assignment {
        Ok(declaration) => declaration,
        Err(reason) => return Some(TableName::Unresolved { reason }),
    };

    // The value must *be* a string literal, not merely contain one.
    let literal = assigned_literal(file, declaration);

    Some(match literal {
        Some(name) if !name.is_empty() => TableName::Declared {
            name,
            attribute: attribute.to_owned(),
        },
        // The attribute exists but its value is not a literal — an f-string, a
        // call, a settings lookup. Evaluating it would need to run Python.
        _ => TableName::Unresolved {
            reason: format!("{attribute} is not a string literal"),
        },
    })
}

/// Finds handler-to-model accesses in one file (slice 5).
///
/// Only calls whose receiver is a *known model name* are recorded, so an
/// unrelated `Plain.objects.get()` produces nothing.
#[must_use]
pub fn discover_accesses<S: std::hash::BuildHasher>(
    file: &FileAnalysis,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
) -> Vec<OrmAccessSite> {
    discover_accesses_tracked(file, models, index, &mut ResolutionContext::new())
}

/// [`discover_accesses`], recording every repository read it performed.
///
/// The untracked form delegates here, so the accesses a run produces and the
/// dependencies it reports come from one traversal and cannot disagree.
///
/// `deps` accumulates across every access site in the file, so the result is
/// the dependency set of the file's *whole* Stage C contribution — which is
/// the unit a future cache would key. Reading the file's own facts is recorded
/// unconditionally: its calls decide which names are even candidates.
pub fn discover_accesses_tracked<S: std::hash::BuildHasher>(
    file: &FileAnalysis,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
) -> Vec<OrmAccessSite> {
    deps.record_file(&file.path);
    let mut sites = class_queryset_sites(file, models, index, deps);
    // The calls those sites already account for. Left in the loop below they
    // would be recorded again, as module-scope accesses that name no handler.
    let claimed: HashSet<(u32, u32)> = sites
        .iter()
        .filter(|s| s.inherited_from.is_none())
        .map(|s| (s.span.start_line, s.span.start_column))
        .collect();

    let queries = Queries::new(file, models, index);
    let mut accesses: Vec<(Span, Access)> = Vec::new();
    for call in &file.calls {
        // `[Order(1) for Order in kinds]` calls what `kinds` holds (#343).
        if call.bound_in_expression
            || claimed.contains(&(call.span.start_line, call.span.start_column))
        {
            continue;
        }
        let Some(access) = queries.on_a_model(&call.callee, call.span, deps) else {
            continue;
        };
        if matches!(&call.callee, Callee::Identifier { name }
            if is_the_builtin(file, name, models, index, deps))
        {
            continue;
        }
        accesses.push((call.span, access));
    }
    for call in &file.query_facts.calls {
        let given = queries.given_a_model(call, deps);
        accesses.extend(given.into_iter().map(|access| (call.span, access)));
    }
    if accesses.is_empty() {
        return sites;
    }
    accesses.sort_by_key(|(span, _)| (span.start_line, span.start_column));
    let scopes = Scopes::of(file);
    // The innermost function or method, by its full name (#301): the methods
    // `create` of two classes are two handlers.
    let handler = |span| {
        let mut around = scopes.around(span);
        let function = around.find(|scope| scope.kind != SymbolKind::Class)?;
        Some(function.qualified.clone())
    };
    sites.extend(accesses.into_iter().map(|(span, access)| OrmAccessSite {
        handler: handler(span),
        expression: access.expression,
        model: access.model,
        kind: access.kind,
        file: file.path.clone(),
        span,
        owner: AccessOwner::Function,
        inherited_from: None,
        assumes: access.assumes,
    }));
    sites
}

// ── Class-level `queryset` (issue #126) ─────────────────────────────
//
// A Django or DRF class-based view names its model on the class:
// `queryset = Company.objects.all()`, often on a mixin it inherits. That
// assignment is how the view reaches its table, and the class is the node a
// URL conf's `CompanyList.as_view()` already resolves to, so the access is
// drawn from the class. A Django generic view may say `model = Company`
// instead, which `crate::generic_views` reads.

/// The deepest inheritance chain followed before giving up.
const MAX_INHERITANCE_DEPTH: usize = 24;

/// What a class body says about `queryset`.
pub(crate) enum OwnQueryset {
    /// The body does not assign it.
    Absent,
    /// It assigns `None`: the class has none, whatever its bases assign.
    Nothing,
    /// It assigns a queryset of a known model, in one statement.
    Model {
        model: String,
        expression: String,
        span: Span,
        assumes: Option<String>,
    },
    /// It assigns something this analysis cannot read: another expression,
    /// a name that is not the model, or more than one assignment.
    Unknown,
}

/// The `queryset` a class body assigns.
///
/// Only a value that *starts* with `Model.objects.<method>(…)` counts, so
/// `queryset = Company.objects.select_related("x").all()` is Company, and
/// `queryset = wrap(Company.objects.all())` is unknown: what `wrap` returns
/// is not read here. Any manager method counts, `none()` included: the
/// attribute names the view's model whatever the view later does with it.
pub(crate) fn own_queryset<S: BuildHasher>(
    file: &FileAnalysis,
    class: &Symbol,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
) -> OwnQueryset {
    // Every member named `queryset`: an assignment, one under an `if` or
    // `try` (recorded with no value), or a method or property that overrides
    // the attribute. Only a single plain assignment is read.
    let mut members = file.symbols.iter().filter(|s| {
        s.name == "queryset"
            && s.enclosing.as_deref() == Some(class.name.as_str())
            && within(s.span, class.span)
    });
    let assignment = match (members.next(), members.next()) {
        (None, _) => return OwnQueryset::Absent,
        (Some(only), None) if only.kind == SymbolKind::Variable => only,
        _ => return OwnQueryset::Unknown,
    };
    let Some(value) = assignment.value_span else {
        return OwnQueryset::Unknown;
    };
    if matches!(&assignment.assigned, Some(AssignedValue::Name { name }) if name == "None") {
        return OwnQueryset::Nothing;
    }
    let root = file.calls.iter().find(|call| {
        (call.span.start_line, call.span.start_column) == (value.start_line, value.start_column)
            && within(call.span, value)
            && matches!(&call.callee, Callee::Member { object, .. }
                if object.len() >= 2 && object.last().is_some_and(|o| o == "objects"))
    });
    let Some(call) = root else {
        return OwnQueryset::Unknown;
    };
    let Callee::Member { object, .. } = &call.callee else {
        return OwnQueryset::Unknown;
    };
    // `A.objects.all() if c else B.objects.all()`, `… or …`: a second manager
    // call standing in the value on its own means the value is not one
    // queryset. One that is an argument of another call is not a rival, such
    // as `.prefetch_related(Prefetch("x", queryset=B.objects.all()))`.
    let is_argument = |inner: &cartograph_parser::model::CallSite| {
        file.calls.iter().any(|outer| {
            !std::ptr::eq(outer, inner)
                && outer.span != inner.span
                && within(inner.span, outer.span)
                && within(outer.span, value)
        })
    };
    let another = file.calls.iter().any(|other| {
        !std::ptr::eq(other, call)
            && within(other.span, value)
            && matches!(&other.callee, Callee::Member { object, .. }
                if object.last().is_some_and(|o| o == "objects"))
            && !is_argument(other)
    });
    if another {
        return OwnQueryset::Unknown;
    }
    // `Company.objects`, or `models.Company.objects`: the rule every other
    // access follows.
    let named = &object[..object.len() - 1];
    let Some(reached) = Queries::new(file, models, index)
        .reached(named, call.span, deps)
        .filter(|reached| reached.names == named.len())
    else {
        return OwnQueryset::Unknown;
    };
    OwnQueryset::Model {
        model: reached.model,
        expression: call.callee.to_string(),
        span: call.span,
        assumes: reached.assumes,
    }
}

/// Every class in `file` whose `queryset`, its own or inherited, is a
/// queryset of a known model.
fn class_queryset_sites<S: BuildHasher>(
    file: &FileAnalysis,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
) -> Vec<OrmAccessSite> {
    let mut sites = Vec::new();
    let mut memo = HashMap::new();
    // Module-level classes only: a class in a function or another class is
    // not what a URL conf names, and its calls stay with the enclosing
    // function. A name declared twice is refused: Python binds the last one,
    // and the node `(kind, name, file)` would merge them.
    for class in file
        .symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Class && s.enclosing.is_none())
        .filter(|s| declared_once(file, &s.name))
    {
        let owner = AccessOwner::Class {
            line: class.span.start_line,
        };
        match own_queryset(file, class, models, index, deps) {
            OwnQueryset::Model {
                model,
                expression,
                span,
                assumes,
            } => sites.push(OrmAccessSite {
                model,
                handler: Some(class.name.clone()),
                expression,
                kind: AccessKind::Query,
                file: file.path.clone(),
                span,
                owner,
                inherited_from: None,
                assumes,
            }),
            OwnQueryset::Unknown => {}
            own @ (OwnQueryset::Absent | OwnQueryset::Nothing) => {
                let inherited = matches!(own, OwnQueryset::Absent)
                    .then(|| inherited_queryset(file, class, models, index, deps, &mut memo));
                let site = inherited
                    .flatten()
                    .or_else(|| named_by_model(file, class, models, index, deps, &mut memo));
                sites.extend(site);
            }
        }
    }
    sites
}

/// A class in the inheritance walk: one this analysis can read, or a base it
/// cannot (a library class, a dotted name, a name it cannot resolve).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Ancestor {
    /// Keyed by file, name and declaration line.
    Class(String, String, u32),
    /// A base whose attributes are not read: the path it is imported by, or as
    /// written when no one import says.
    Opaque(String),
}

/// The `queryset` a class inherits, found the way Python finds it: in the
/// class's method resolution order (C3), the first ancestor whose body
/// assigns it.
///
/// Refused — `None` — when an ancestor this analysis cannot read comes first:
/// DRF's `GenericAPIView` assigns `queryset = None`, so a library base ahead
/// of a mixin hides the mixin's queryset. One of Django's own that is known to
/// have none, `LoginRequiredMixin`, does not. Also refused when the first
/// ancestor that assigns it assigns something unreadable, when the order is
/// inconsistent, and past [`MAX_INHERITANCE_DEPTH`].
fn inherited_queryset<S: BuildHasher>(
    file: &FileAnalysis,
    class: &Symbol,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
    memo: &mut HashMap<Ancestor, Linearized>,
) -> Option<OrmAccessSite> {
    if class.bases.is_empty() {
        return None;
    }
    let me = Ancestor::Class(file.path.clone(), class.name.clone(), class.span.start_line);
    let (order, reached) = linearize(index, file, class, &me, &mut Vec::new(), deps, memo)?;
    for ancestor in order.iter().skip(1) {
        let (path, name, line) = match ancestor {
            Ancestor::Class(path, name, line) => (path, name, line),
            Ancestor::Opaque(base) if library_base(base) == LibraryBase::HasNoModel => continue,
            Ancestor::Opaque(_) => return None,
        };
        let holder = index.file(path)?;
        deps.record_file(path);
        let declared = class_at(holder, name, *line)?;
        match own_queryset(holder, declared, models, index, deps) {
            OwnQueryset::Absent => {}
            OwnQueryset::Nothing | OwnQueryset::Unknown => return None,
            OwnQueryset::Model {
                model,
                expression,
                span,
                assumes,
            } => {
                return Some(OrmAccessSite {
                    model,
                    handler: Some(class.name.clone()),
                    expression,
                    kind: AccessKind::Query,
                    file: file.path.clone(),
                    span: class.span,
                    owner: AccessOwner::Class {
                        line: class.span.start_line,
                    },
                    inherited_from: Some(InheritedQueryset {
                        class: declared.name.clone(),
                        file: holder.path.clone(),
                        line: span.start_line,
                    }),
                    // Which class comes first rests on every base having been
                    // reached, not only on those leading to this one.
                    assumes: reached
                        .iter()
                        .fold(assumes, |all, one| both_assumed(all, Some(one))),
                });
            }
        }
    }
    None
}

/// A class's ancestors in order, itself first, and what reaching them assumes.
pub(crate) type Linearized = (Vec<Ancestor>, BTreeSet<String>);

/// The C3 linearisation of a class, with unreadable bases as opaque leaves.
pub(crate) fn linearize(
    index: &ModuleIndex<'_>,
    file: &FileAnalysis,
    class: &Symbol,
    me: &Ancestor,
    stack: &mut Vec<Ancestor>,
    deps: &mut ResolutionContext,
    memo: &mut HashMap<Ancestor, Linearized>,
) -> Option<Linearized> {
    // A class's order does not depend on who asks, so each is computed once:
    // without this a ladder of diamonds is exponential in its depth. Only a
    // success is kept, since a refusal may come from the depth of the caller.
    if let Some(order) = memo.get(me) {
        return Some(order.clone());
    }
    if stack.len() > MAX_INHERITANCE_DEPTH || stack.contains(me) {
        return None;
    }
    stack.push(me.clone());
    let mut lists = Vec::new();
    let mut direct = Vec::new();
    let mut assumed = BTreeSet::new();
    for base in class.bases.iter().filter(|b| b.as_str() != "object") {
        let (ancestor, declared, taken) = resolve_base(index, file, base, deps);
        assumed.extend(taken);
        let order = match declared {
            Some((holder, symbol)) => {
                let (order, above) =
                    linearize(index, holder, symbol, &ancestor, stack, deps, memo)?;
                assumed.extend(above);
                order
            }
            None => vec![ancestor.clone()],
        };
        lists.push(order);
        direct.push(ancestor);
    }
    stack.pop();
    lists.push(direct);
    let mut order = vec![me.clone()];
    order.extend(merge(lists)?);
    memo.insert(me.clone(), (order.clone(), assumed.clone()));
    Some((order, assumed))
}

/// C3's merge step: `None` when the bases' orders cannot be reconciled.
fn merge(mut lists: Vec<Vec<Ancestor>>) -> Option<Vec<Ancestor>> {
    let mut out = Vec::new();
    loop {
        lists.retain(|l| !l.is_empty());
        if lists.is_empty() {
            return Some(out);
        }
        let head = lists
            .iter()
            .map(|l| &l[0])
            .find(|candidate| !lists.iter().any(|l| l[1..].contains(candidate)))?
            .clone();
        for list in &mut lists {
            if list.first() == Some(&head) {
                list.remove(0);
            }
        }
        out.push(head);
    }
}

/// A base class as written, resolved to its declaration when it is a class
/// this analysis can read, with what reaching it assumes.
fn resolve_base<'a>(
    index: &ModuleIndex<'a>,
    file: &'a FileAnalysis,
    base: &str,
    deps: &mut ResolutionContext,
) -> (
    Ancestor,
    Option<(&'a FileAnalysis, &'a Symbol)>,
    Option<String>,
) {
    // `ListView` and `generic.ListView` are one class.
    let opaque = || {
        let names: Vec<String> = base.split('.').map(str::to_owned).collect();
        let path = object_module(file, &names).unwrap_or_else(|| base.to_owned());
        (Ancestor::Opaque(path), None, None)
    };
    // `Mixin` and `mixins.Mixin` alike; a library base such as
    // `generics.ListAPIView` names no file in the repository and stays opaque.
    let Some((path, name, line, route)) =
        crate::handlers::resolve_reference_tracked(index, file, base, deps)
            .or_else(|| crate::handlers::star_imported(index, file, base, deps))
    else {
        return opaque();
    };
    let Some(holder) = index.file(&path) else {
        return opaque();
    };
    deps.record_file(&path);
    match class_at(holder, &name, line).filter(|s| declared_once(holder, &s.name)) {
        Some(symbol) => (
            Ancestor::Class(holder.path.clone(), symbol.name.clone(), line),
            Some((holder, symbol)),
            route.assumes,
        ),
        None => opaque(),
    }
}

/// The module-level class `name` declared on `line` of `file`.
pub(crate) fn class_at<'f>(file: &'f FileAnalysis, name: &str, line: u32) -> Option<&'f Symbol> {
    file.symbols.iter().find(|s| {
        s.kind == SymbolKind::Class
            && s.name == name
            && s.enclosing.is_none()
            && s.span.start_line == line
    })
}

/// Whether `name` is bound by exactly one module-level declaration in `file`.
fn declared_once(file: &FileAnalysis, name: &str) -> bool {
    file.symbols
        .iter()
        .filter(|s| {
            s.enclosing.is_none()
                && s.name == name
                && matches!(
                    s.kind,
                    SymbolKind::Class | SymbolKind::Function | SymbolKind::Variable
                )
        })
        .count()
        == 1
}

/// Whether `inner` lies inside `outer`.
pub(crate) fn within(inner: Span, outer: Span) -> bool {
    (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
        && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
}

/// Does the name at this access site resolve to this model's declaration?
///
/// Answered by [`ModuleIndex::resolve_python`], which walks the file's own
/// imports to a declaration rather than trusting that a matching name is a
/// matching symbol.
///
/// The one permissive case is [`Resolution::NotBound`]: a star import, a
/// conditional import or a name bound by machinery this analysis does not
/// model. Refusing those would trade M07's false positives for false
/// negatives, so they are allowed and the reason is recorded here. There are
/// two exceptions: a builtin's name, see [`is_the_builtin`], and a name that a
/// star import is known to bind to another class, see [`star_brings_another`].
pub(crate) fn resolves_to_the_model<S: std::hash::BuildHasher>(
    file: &FileAnalysis,
    model: &str,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
) -> bool {
    let Some(declared) = models.get(model) else {
        return false;
    };
    // The declaring file's identity participates in the answer, so it is a
    // dependency even when resolution stops before reaching it.
    deps.record_file(&declared.file);
    match index.resolve_python_tracked(file, model, deps) {
        // Declared here. Only this model if this is the file that declares it;
        // otherwise the local declaration is a different symbol of the same
        // name, and attributing the access would be exactly the M07 defect.
        Resolution::Local { .. } => declared.file == file.path,
        // The declaration must be this model, not merely in its file:
        // `from shop.models import Ledger as Order` makes `Order` mean Ledger
        // (second review, S-09).
        Resolution::Declared { file: at, name, .. } => at == declared.file && name == declared.name,
        // An unresolvable module, or several equally good ones. Neither
        // answers which symbol was meant. A module is no model.
        Resolution::Unresolved { .. }
        | Resolution::Ambiguous { .. }
        | Resolution::Module { .. } => false,
        Resolution::NotBound => !star_brings_another(file, declared, index, deps),
    }
}

/// Whether the star imports of `file` bind the name of `model` to another
/// class: `from app.schemas import *`, where `schemas` has a `User` of its own
/// (#321).
///
/// Only a class says so. What a variable of that name holds is not read, and
/// `User = get_user_model()` is the model itself.
fn star_brings_another(
    file: &FileAnalysis,
    model: &OrmModel,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
) -> bool {
    let Resolution::Declared { file: at, name, .. } =
        index.resolve_python_star_tracked(file, &model.name, deps)
    else {
        return false;
    };
    let is_a_class = |module: &FileAnalysis| {
        let mut symbols = module.symbols.iter();
        symbols.any(|s| s.kind == SymbolKind::Class && s.enclosing.is_none() && s.name == name)
    };
    (at != model.file || name != model.name) && index.file(&at).is_some_and(is_a_class)
}

/// Whether `name(...)` in `file` calls Python's builtin of that name rather
/// than the model: `raise Warning("...")`, where a model is called `Warning`
/// (#266).
///
/// A builtin needs no import, so nothing in the file binding the name, which
/// [`resolves_to_the_model`] lets through for any other name, means the
/// builtin here. Only a star import that brings the model in says otherwise.
/// `Warning.objects` is not asked: the builtin has no `objects`.
fn is_the_builtin<S: std::hash::BuildHasher>(
    file: &FileAnalysis,
    name: &str,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
) -> bool {
    if PYTHON_BUILTINS.binary_search(&name).is_err()
        || index.resolve_python_tracked(file, name, deps) != Resolution::NotBound
    {
        return false;
    }
    let Some(model) = models.get(name) else {
        return true;
    };
    match index.resolve_python_star_tracked(file, name, deps) {
        Resolution::Declared {
            file: at,
            name: declared,
            ..
        } => model.file != at || model.name != declared,
        Resolution::NotBound => true,
        // Another star import may bind the name too, or an `__all__` cannot be
        // read. The model is still taken when its module is star-imported.
        _ => !star_imports(file, &model.file, index, &mut HashSet::new(), deps),
    }
}

/// Whether the star imports of `file`, and of the modules they name, lead to
/// the module at `target`.
fn star_imports(
    file: &FileAnalysis,
    target: &str,
    index: &ModuleIndex<'_>,
    visited: &mut HashSet<String>,
    deps: &mut ResolutionContext,
) -> bool {
    deps.record_file(&file.path);
    deps.record_path_set();
    file.imports
        .iter()
        .filter(|import| import.namespace_name.as_deref() == Some("*"))
        .filter_map(|import| index.resolve_python_module(&import.specifier, &file.path))
        .any(|path| {
            path == target
                || visited.insert(path.clone())
                    && index
                        .file(&path)
                        .is_some_and(|module| star_imports(module, target, index, visited, deps))
        })
}

/// The names in Python 3.13's `builtins` module, with the ones `site` adds
/// and Windows' `WindowsError`. Sorted.
#[rustfmt::skip]
const PYTHON_BUILTINS: [&str; 148] = [
    "ArithmeticError", "AssertionError", "AttributeError", "BaseException",
    "BaseExceptionGroup", "BlockingIOError", "BrokenPipeError", "BufferError", "BytesWarning",
    "ChildProcessError", "ConnectionAbortedError", "ConnectionError",
    "ConnectionRefusedError", "ConnectionResetError", "DeprecationWarning", "EOFError",
    "Ellipsis", "EncodingWarning", "EnvironmentError", "Exception", "ExceptionGroup",
    "FileExistsError", "FileNotFoundError", "FloatingPointError", "FutureWarning",
    "GeneratorExit", "IOError", "ImportError", "ImportWarning", "IndentationError",
    "IndexError", "InterruptedError", "IsADirectoryError", "KeyError", "KeyboardInterrupt",
    "LookupError", "MemoryError", "ModuleNotFoundError", "NameError", "NotADirectoryError",
    "NotImplemented", "NotImplementedError", "OSError", "OverflowError",
    "PendingDeprecationWarning", "PermissionError", "ProcessLookupError",
    "PythonFinalizationError", "RecursionError", "ReferenceError", "ResourceWarning",
    "RuntimeError", "RuntimeWarning", "StopAsyncIteration", "StopIteration", "SyntaxError",
    "SyntaxWarning", "SystemError", "SystemExit", "TabError", "TimeoutError", "TypeError",
    "UnboundLocalError", "UnicodeDecodeError", "UnicodeEncodeError", "UnicodeError",
    "UnicodeTranslateError", "UnicodeWarning", "UserWarning", "ValueError", "Warning",
    "WindowsError", "ZeroDivisionError", "abs", "aiter", "all", "anext", "any", "ascii",
    "bin", "bool", "breakpoint", "bytearray", "bytes", "callable", "chr", "classmethod",
    "compile", "complex", "copyright", "credits", "delattr", "dict", "dir", "divmod",
    "enumerate", "eval", "exec", "exit", "filter", "float", "format", "frozenset", "getattr",
    "globals", "hasattr", "hash", "help", "hex", "id", "input", "int", "isinstance",
    "issubclass", "iter", "len", "license", "list", "locals", "map", "max", "memoryview",
    "min", "next", "object", "oct", "open", "ord", "pow", "print", "property", "quit",
    "range", "repr", "reversed", "round", "set", "setattr", "slice", "sorted", "staticmethod",
    "str", "sum", "super", "tuple", "type", "vars", "zip",
];

/// Is a model name rebound where this access can see it?
///
/// Two ways:
///
/// - Conservative: any module-scope binding of the model's name — a variable,
///   a tuple or loop target, or a `global` declaration in a function — or a
///   class-scope variable disqualifies accesses in the file, because the
///   analysis cannot tell which binding a call site sees.
/// - Exact: the name bound directly in a function containing the access, by a
///   `class` or `def` (#155) or by an assignment, loop or `with` target,
///   parameter or the like (#167). Python makes a name bound anywhere in a
///   function local to all of it, before the binding as well as after, and to
///   the functions nested in it, so the access reaches that binding, never
///   the model. A tuple or loop target in a class body hides the model only
///   from that body's own statements. Module-scope resolution cannot see it. It attributed
///   `def test(): class Element: ...; Element()` to `PostHog`'s `Element`
///   model (M08's one false positive, FW-12), and `InvenTree`'s migration
///   tests' `Part = self.old_state.apps.get_model("part", "part")` to the
///   current `Part` model.
///
/// Either way the access is dropped, not refused with a reason: the call is
/// not an access to any model this analysis knows.
///
/// Nothing here is specific to models: [`crate::python_calls`] asks the same
/// question of a helper's name, so one binding model serves both.
pub(crate) fn shadows_model(file: &FileAnalysis, model: &str, at: Span) -> bool {
    file.symbols
        .iter()
        .any(|s| s.kind == SymbolKind::Variable && s.name == model)
        || file
            .name_bindings
            .iter()
            .any(|b| b.name == model && b.function.is_none() && b.class.is_none())
        || bound_in_an_enclosing_function(file, model, at)
        || bound_in_the_class_body(file, model, at)
}

/// Is `name` bound in the body of a class, by a tuple, loop or similar target,
/// and is `at` written directly in that body rather than in a method or class
/// nested in it?
///
/// A class body's names are attributes of the class: Python resolves a name
/// in a method, or in the function around the class, without looking at
/// them. So `class K: Part, z = …` hides the model only from the body's own
/// statements, such as a `queryset = Part.objects.all()` after it. A plain
/// `Part = …` in a class body is a variable and stays file-wide, the older
/// and wider rule above.
fn bound_in_the_class_body(file: &FileAnalysis, name: &str, at: Span) -> bool {
    let contains = |outer: Span, inner: Span| {
        outer.start_line <= inner.start_line && outer.end_line >= inner.end_line
    };
    file.symbols
        .iter()
        .filter(|c| c.kind == SymbolKind::Class && contains(c.span, at))
        .filter(|c| {
            file.name_bindings.iter().any(|b| {
                b.name == name
                    && b.class.as_deref() == Some(c.name.as_str())
                    && contains(c.span, b.span)
            })
        })
        .any(|c| {
            // Directly in the body: no definition nested in the class holds
            // the access.
            !file.symbols.iter().any(|s| {
                !std::ptr::eq(s, c)
                    && matches!(
                        s.kind,
                        SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
                    )
                    && contains(c.span, s.span)
                    && contains(s.span, at)
            })
        })
}

/// Is `name` bound directly in a function or method whose body contains
/// `at`?
///
/// "Directly": the binding's own scope is that function. A class nested in a
/// class body inside it binds an attribute of that class, not a local, and the
/// parser records a binding in a class body against the class, not the
/// function.
/// Models are module-scope classes, so a model's own declaration never
/// matches. Scope names alone cannot tell two same-named methods apart, so
/// the binding must also lie inside the function's span.
pub(crate) fn bound_in_an_enclosing_function(file: &FileAnalysis, name: &str, at: Span) -> bool {
    let contains = |outer: Span, inner: Span| {
        outer.start_line <= inner.start_line && outer.end_line >= inner.end_line
    };
    file.symbols
        .iter()
        .filter(|f| matches!(f.kind, SymbolKind::Function | SymbolKind::Method))
        .filter(|f| contains(f.span, at))
        .any(|f| {
            let declared = file.symbols.iter().any(|s| {
                s.name == name
                    && matches!(s.kind, SymbolKind::Class | SymbolKind::Function)
                    && s.enclosing.as_deref() == Some(f.name.as_str())
                    && contains(f.span, s.span)
            });
            declared
                || file.name_bindings.iter().any(|b| {
                    b.name == name
                        && b.function.as_deref() == Some(f.name.as_str())
                        && contains(f.span, b.span)
                })
        })
}

/// Adds the `OrmAccess` and `Queries` edges for one analysis.
///
/// Slices 6 and 7. Two distinct relationships, never conflated:
///
/// - **handler → model**, `OrmAccess`, evidenced by the call as written.
/// - **model → table**, `Queries`, evidenced by the declaration that named the
///   table.
///
/// A model whose table is [`TableName::Unresolved`] gets **no** table edge:
/// the access is still a fact, but the table is not.
///
/// Equivalent facts are normalised — several call sites touching one model
/// produce one access edge per *handler*, not one per syntactic node, so a
/// handler querying a model three times does not triple-count.
///
/// # Errors
///
/// Propagates [`GraphError`] if the graph rejects an endpoint, which cannot
/// happen for nodes created here.
pub fn add_orm_edges(
    graph: &mut ArchitectureGraph,
    analysis: &OrmAnalysis,
    commit: Option<&CommitId>,
) -> Result<usize, GraphError> {
    let mut nodes = OrmNodes::default();
    let mut added = add_table_edges(graph, analysis, commit, &mut nodes)?;
    added += add_access_edges(graph, analysis, commit, &mut nodes)?;
    Ok(added)
}

/// Nodes created while building ORM edges, so one artefact is created once.
#[derive(Default)]
struct OrmNodes {
    models: HashMap<String, NodeId>,
    tables: HashMap<String, NodeId>,
    handlers: HashMap<(NodeKind, String, String), NodeId>,
}

fn bad_node() -> GraphError {
    GraphError::UnknownNode {
        id: NodeId::from_raw(u64::MAX),
    }
}

/// The model node for a model, created once per graph.
fn model_node(
    graph: &mut ArchitectureGraph,
    nodes: &mut OrmNodes,
    model: &OrmModel,
) -> Result<NodeId, GraphError> {
    if let Some(id) = nodes.models.get(&model.name) {
        return Ok(*id);
    }
    let id = graph
        .node_for(
            NodeKind::Class,
            model.name.clone(),
            SourceLocation::new(model.file.clone(), model.span.start_line).ok(),
        )
        .map_err(|_| bad_node())?;
    nodes.models.insert(model.name.clone(), id);
    Ok(id)
}

/// What an edge assumes, ready to follow the rest of its evidence.
fn clause(assumes: Option<&String>) -> String {
    assumes.map_or_else(String::new, |assumes| format!("; {assumes}"))
}

/// model → table, one edge per model that resolved a table (slice 6).
fn add_table_edges(
    graph: &mut ArchitectureGraph,
    analysis: &OrmAnalysis,
    commit: Option<&CommitId>,
    nodes: &mut OrmNodes,
) -> Result<usize, GraphError> {
    let mut models: Vec<&OrmModel> = analysis.models.values().collect();
    models.sort_by(|a, b| a.name.cmp(&b.name));

    let mut added = 0;
    for model in models {
        let Some(table) = model.table.name() else {
            continue; // no table was declared, so no table edge
        };
        let source = model_node(graph, nodes, model)?;
        let target = if let Some(id) = nodes.tables.get(table) {
            *id
        } else {
            let id = graph
                .node_for(NodeKind::Table, table.to_owned(), None)
                .map_err(|_| bad_node())?;
            nodes.tables.insert(table.to_owned(), id);
            id
        };

        graph.add_edge(EdgeSpec {
            source,
            target,
            kind: EdgeKind::Queries,
            confidence: Provenance::OrmResolution.prior_confidence(),
            provenance: Provenance::OrmResolution,
            evidence: Evidence::new(format!(
                "{} maps to table \"{}\"; {}{}",
                model.name,
                table,
                model.table.explain(),
                clause(model.assumes.as_ref())
            ))
            .map_err(|_| bad_node())?,
            location: SourceLocation::new(model.file.clone(), model.span.start_line)
                .map_err(|_| bad_node())?,
            commit: commit.cloned(),
        })?;
        added += 1;
    }
    Ok(added)
}

/// handler → model, deduplicated per (file, handler, model) (slice 5).
fn add_access_edges(
    graph: &mut ArchitectureGraph,
    analysis: &OrmAnalysis,
    commit: Option<&CommitId>,
    nodes: &mut OrmNodes,
) -> Result<usize, GraphError> {
    let mut accesses: Vec<&OrmAccessSite> = analysis.accesses.iter().collect();
    accesses.sort_by(|a, b| {
        (&a.file, a.span.start_line, &a.model).cmp(&(&b.file, b.span.start_line, &b.model))
    });

    let mut seen: HashSet<(NodeKind, String, String, String)> = HashSet::new();
    let mut added = 0;
    for access in accesses {
        let Some(handler) = access.handler.as_deref() else {
            continue; // a module-scope access names no handler
        };
        let Some(model) = analysis.models.get(&access.model) else {
            continue;
        };
        // A class-based view's node is the class, at its declaration: the
        // node a URL conf's `View.as_view()` resolves to (issue #126).
        let (kind, line) = match access.owner {
            AccessOwner::Function => (NodeKind::Function, access.span.start_line),
            AccessOwner::Class { line } => (NodeKind::Class, line),
        };
        if !seen.insert((
            kind,
            access.file.clone(),
            handler.to_owned(),
            access.model.clone(),
        )) {
            continue; // the same fact, stated again
        }

        let key = (kind, access.file.clone(), handler.to_owned());
        let source = if let Some(id) = nodes.handlers.get(&key) {
            *id
        } else {
            let id = graph
                .node_for(
                    kind,
                    handler.to_owned(),
                    SourceLocation::new(access.file.clone(), line).ok(),
                )
                .map_err(|_| bad_node())?;
            nodes.handlers.insert(key, id);
            id
        };
        let target = model_node(graph, nodes, model)?;
        let assumes = both_assumed(access.assumes.clone(), model.assumes.as_ref());
        let assumes = clause(assumes.as_ref());

        graph.add_edge(EdgeSpec {
            source,
            target,
            kind: EdgeKind::OrmAccess,
            confidence: Provenance::OrmResolution.prior_confidence(),
            provenance: Provenance::OrmResolution,
            evidence: Evidence::new(match &access.inherited_from {
                None => format!(
                    "{} in {} at {}:{}{assumes}",
                    access.call("(...)"),
                    handler,
                    access.file,
                    access.span.start_line
                ),
                Some(from) => format!(
                    "{} in {} at {}:{}, inherited by {}{assumes}",
                    access.call("(...)"),
                    from.class,
                    from.file,
                    from.line,
                    handler
                ),
            })
            .map_err(|_| bad_node())?,
            location: SourceLocation::new(access.file.clone(), access.span.start_line)
                .map_err(|_| bad_node())?,
            commit: commit.cloned(),
        })?;
        added += 1;
    }
    Ok(added)
}
