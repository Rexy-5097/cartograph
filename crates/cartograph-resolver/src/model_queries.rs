//! Calls that reach a model through a name, a module or an argument (#308,
//! #309).
//!
//! ```text
//! models.Order(id=1)                 the module's `Order`
//! session.scalars(select(Order))     SQLAlchemy's `select`
//! session.get(Order, pk)             a session's `get`
//! get_object_or_404(Order, pk=pk)    Django's shortcut
//! ```
//!
//! An argument alone proves nothing: `cache.get(Order, key)` reads no table.
//! So the call has to be the ORM's: a function imported from it, or a method
//! of something that is a session by its name, its annotation or its value.
//! And the name has to be a model of that ORM, found through the imports of
//! the file, as for a model that is called.

use std::collections::HashMap;
use std::hash::BuildHasher;

use cartograph_parser::model::{Callee, FileAnalysis, QueryCall, Span, Symbol, SymbolKind};

use crate::dependencies::ResolutionContext;
use crate::imports::{ModuleIndex, Resolution};
use crate::orm::{
    AccessKind, OrmFlavor, OrmModel, import_binds, module_is_in, resolves_to_the_model,
    shadows_model, within,
};

/// `Django` queryset methods that express a query. Those that begin with `a`
/// are the asynchronous forms.
const DJANGO_QUERY_METHODS: [&str; 51] = [
    "aaggregate",
    "acontains",
    "acount",
    "aearliest",
    "aexists",
    "aexplain",
    "afirst",
    "aget",
    "aggregate",
    "ain_bulk",
    "aiterator",
    "alast",
    "alatest",
    "alias",
    "all",
    "annotate",
    "complex_filter",
    "contains",
    "count",
    "dates",
    "datetimes",
    "db_manager",
    "defer",
    "difference",
    "distinct",
    "earliest",
    "exclude",
    "exists",
    "explain",
    "extra",
    "filter",
    "first",
    "get",
    "get_queryset",
    "in_bulk",
    "intersection",
    "iterator",
    "last",
    "latest",
    "none",
    "only",
    "order_by",
    "prefetch_related",
    "raw",
    "reverse",
    "select_for_update",
    "select_related",
    "union",
    "using",
    "values",
    "values_list",
];

/// `Django` queryset methods that write.
const DJANGO_WRITE_METHODS: [&str; 14] = [
    "abulk_create",
    "abulk_update",
    "acreate",
    "adelete",
    "aget_or_create",
    "aupdate",
    "aupdate_or_create",
    "bulk_create",
    "bulk_update",
    "create",
    "delete",
    "get_or_create",
    "update",
    "update_or_create",
];

/// The names `Django` itself gives a model's manager.
const MANAGERS: [&str; 3] = ["objects", "_default_manager", "_base_manager"];

/// The packages whose `select`, `func` and the like build a `SQLAlchemy` query.
const SQLALCHEMY: [&str; 2] = ["sqlalchemy", "sqlmodel"];

/// The modules that export `get_object_or_404`.
const SHORTCUTS: [&str; 2] = ["django.shortcuts", "rest_framework.generics"];

/// A model a call reaches.
pub(crate) struct Reached {
    /// The model's name, where it is declared.
    pub(crate) model: String,
    /// How many names of the path name it: two for `models.Order.objects`.
    pub(crate) names: usize,
    /// What finding it took for granted; see [`OrmModel::assumes`].
    pub(crate) assumes: Option<String>,
}

/// One access by a call.
pub(crate) struct Access {
    pub(crate) model: String,
    pub(crate) kind: AccessKind,
    pub(crate) expression: String,
    pub(crate) assumes: Option<String>,
}

/// Finds the accesses of one file's calls.
pub(crate) struct Queries<'q, 'f, S> {
    file: &'q FileAnalysis,
    models: &'q HashMap<String, OrmModel, S>,
    index: &'q ModuleIndex<'f>,
    /// The names imported `as` another, and the model each may be.
    aliases: Vec<&'q str>,
}

impl<'q, 'f, S: BuildHasher> Queries<'q, 'f, S> {
    pub(crate) fn new(
        file: &'q FileAnalysis,
        models: &'q HashMap<String, OrmModel, S>,
        index: &'q ModuleIndex<'f>,
    ) -> Self {
        let aliases = file
            .imports
            .iter()
            .flat_map(|import| &import.named)
            .filter(|named| models.contains_key(&named.imported))
            .filter_map(|named| named.local.as_deref())
            .collect();
        Self {
            file,
            models,
            index,
            aliases,
        }
    }

    /// The model a chain of names starts with: `Order.id`, `models.Order.id`,
    /// or `UserModel` after `from models import User as UserModel`.
    pub(crate) fn reached(
        &self,
        path: &[String],
        at: Span,
        deps: &mut ResolutionContext,
    ) -> Option<Reached> {
        let (first, rest) = path.split_first()?;
        if self.aliases.contains(&first.as_str()) {
            if self.is_shadowed(first, at) {
                return None;
            }
            let Resolution::Declared { file, name, .. } =
                self.index.resolve_python_tracked(self.file, first, deps)
            else {
                return None;
            };
            let model = self.models.get(&name)?;
            return (model.file == file).then_some(Reached {
                model: name,
                names: 1,
                assumes: None,
            });
        }
        if self.models.contains_key(first) {
            // A local binding of the same name shadows the model; the access
            // can no longer be attributed to it safely.
            //
            // The name has to resolve to *this* model's declaration. Airflow's
            // architecture diagrams call `User("DAG Author")` having imported
            // User from the `diagrams` package; matching on the name alone
            // attributed 218 of those to the Flask-AppBuilder User model.
            let is_it = !self.is_shadowed(first, at)
                && resolves_to_the_model(self.file, first, self.models, self.index, deps);
            return is_it.then(|| Reached {
                model: first.clone(),
                names: 1,
                assumes: None,
            });
        }
        // `models.Order`: the module, then the model inside it.
        let place = rest
            .iter()
            .position(|name| self.models.contains_key(name))?;
        if self.is_shadowed(first, at) {
            return None;
        }
        let names = place + 2;
        let (file, name, _, route) = crate::handlers::resolve_reference_tracked(
            self.index,
            self.file,
            &path[..names].join("."),
            deps,
        )?;
        let model = self.models.get(&name)?;
        (model.file == file).then_some(Reached {
            model: name,
            names,
            assumes: route.assumes,
        })
    }

    /// Whether `name` is something else where `at` is; see [`shadows_model`].
    /// A name that is only given to a call is bound as far as the file's query
    /// facts say.
    fn is_shadowed(&self, name: &str, at: Span) -> bool {
        shadows_model(self.file, name, at) || self.binding(name, at).is_some()
    }

    /// Where the function `at` is in, or one around it, binds `name`.
    fn binding(&self, name: &str, at: Span) -> Option<Span> {
        let functions = self.file.symbols.iter().filter(|symbol| {
            matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
                && within(at, symbol.span)
        });
        let mut around: Vec<&Symbol> = functions.collect();
        around.sort_by_key(|function| std::cmp::Reverse(function.span.start_line));
        around.into_iter().find_map(|function| {
            let mut bindings = self.file.query_facts.bindings.iter();
            let bound = bindings.find(|binding| {
                binding.name == name
                    && binding.function.as_deref() == Some(function.name.as_str())
                    && within(binding.span, function.span)
            });
            bound.map(|binding| binding.span)
        })
    }

    /// What a call *on* a model, or *of* one, does:
    /// `Order.objects.filter(…)`, `Order.query.all()`, `models.Order(…)`.
    pub(crate) fn on_a_model(
        &self,
        callee: &Callee,
        at: Span,
        deps: &mut ResolutionContext,
    ) -> Option<Access> {
        let path: Vec<String> = match callee {
            Callee::Identifier { name } => vec![name.clone()],
            Callee::Member { object, property } => {
                object.iter().chain([property]).cloned().collect()
            }
        };
        let may_be_one =
            |name: &String| self.models.contains_key(name) || self.aliases.contains(&name.as_str());
        // Cheap, and answers for nearly every call there is.
        let place = path.iter().position(may_be_one)?;
        let kind = match &path[place + 1..] {
            [] => AccessKind::Persist,
            [manager, method] if MANAGERS.contains(&manager.as_str()) => {
                if DJANGO_WRITE_METHODS.contains(&method.as_str()) {
                    AccessKind::Persist
                } else if DJANGO_QUERY_METHODS.contains(&method.as_str()) {
                    AccessKind::Query
                } else {
                    // An unrecognised manager method: what it does is the
                    // project's own, and not read.
                    return None;
                }
            }
            // Flask-SQLAlchemy's `Order.query`, or a scoped session's
            // `query_property()`.
            [query, method] if query == "query" => {
                if matches!(method.as_str(), "delete" | "update") {
                    AccessKind::Persist
                } else {
                    AccessKind::Query
                }
            }
            _ => return None,
        };
        let reached = self.reached(&path, at, deps)?;
        if reached.names != place + 1 {
            return None;
        }
        if path.get(place + 1).is_some_and(|name| name == "query")
            && !self.has_a_query(&reached.model)
        {
            return None;
        }
        Some(Access {
            model: reached.model,
            kind,
            expression: callee.to_string(),
            assumes: reached.assumes,
        })
    }

    /// Whether `query` of a model is its query: the model is `SQLAlchemy`'s,
    /// and has no column of that name (`SearchLog.query.desc()`).
    fn has_a_query(&self, model: &str) -> bool {
        self.is_of(model, OrmFlavor::SqlAlchemy)
            && self
                .models
                .get(model)
                .and_then(|model| Some((model, self.index.file(&model.file)?)))
                .is_some_and(|(model, declaring)| {
                    !declaring.symbols.iter().any(|symbol| {
                        symbol.name == "query"
                            && symbol.enclosing.as_deref() == Some(model.name.as_str())
                            && within(symbol.span, model.span)
                    })
                })
    }

    /// Whether a model is, or may be, one of this ORM's.
    fn is_of(&self, model: &str, flavor: OrmFlavor) -> bool {
        self.models
            .get(model)
            .is_some_and(|model| model.flavor == flavor || model.flavor == OrmFlavor::Unspecified)
    }

    /// What a call does with the models it is given: `select(Order)`,
    /// `session.get(Order, pk)`, `get_object_or_404(Order, pk=pk)`.
    pub(crate) fn given_a_model(
        &self,
        call: &QueryCall,
        deps: &mut ResolutionContext,
    ) -> Vec<Access> {
        // The models first: most calls named `get` or `update` are given none,
        // and that is a look at a map.
        let mut found: Vec<(Reached, &[String])> = Vec::new();
        for path in &call.given {
            if !path
                .iter()
                .any(|name| self.models.contains_key(name) || self.aliases.contains(&name.as_str()))
            {
                continue;
            }
            if let Some(reached) = self.reached(path, call.span, deps) {
                if !found.iter().any(|(other, _)| other.model == reached.model) {
                    found.push((reached, path));
                }
            }
        }
        if found.is_empty() {
            return Vec::new();
        }
        let Some((kind, flavor)) = self.judged(&call.callee, call.span, deps) else {
            return Vec::new();
        };
        // `session.get(Order.id, …)` is no such call, while `select(Order.id)`
        // reads the table.
        let whole = matches!(
            self.original(&call.callee),
            "get" | "get_one" | "get_or_404" | "bulk_insert_mappings" | "bulk_update_mappings"
        );
        found
            .into_iter()
            .filter(|(reached, path)| {
                let rest = &path[reached.names..];
                let is_manager = |name: &String| MANAGERS.contains(&name.as_str());
                self.is_of(&reached.model, flavor)
                    && match rest {
                        [] => true,
                        [name] if flavor == OrmFlavor::Django => is_manager(name),
                        _ => flavor == OrmFlavor::SqlAlchemy && !whole,
                    }
            })
            .map(|(reached, path)| Access {
                expression: format!(
                    "{}({})",
                    call.callee.join(".").replace("()", "(...)"),
                    path.join(".")
                ),
                model: reached.model,
                kind,
                assumes: reached.assumes,
            })
            .collect()
    }

    /// The name of what is called where it was imported from: `select` for
    /// `sa_select` after `from sqlalchemy import select as sa_select`.
    fn original<'n>(&'n self, callee: &'n [String]) -> &'n str {
        let last = callee.last().map_or("", |name| name.trim_end_matches("()"));
        if callee.len() > 1 {
            return last;
        }
        self.file
            .imports
            .iter()
            .flat_map(|import| &import.named)
            .find(|named| named.local.as_deref() == Some(last))
            .map_or(last, |named| named.imported.as_str())
    }

    /// Whether what is called is an ORM's, what it then does, and whose.
    fn judged(
        &self,
        callee: &[String],
        at: Span,
        deps: &mut ResolutionContext,
    ) -> Option<(AccessKind, OrmFlavor)> {
        let (_, owner) = callee.split_last()?;
        let method = self.original(callee);
        let sql = |kind| Some((kind, OrmFlavor::SqlAlchemy));
        let kind = match method {
            "insert" | "update" | "delete" | "bulk_insert_mappings" | "bulk_update_mappings" => {
                AccessKind::Persist
            }
            _ => AccessKind::Query,
        };
        match method {
            "get_object_or_404" | "get_list_or_404" | "aget_object_or_404" | "aget_list_or_404" => {
                let known = |module: &str| SHORTCUTS.contains(&module);
                self.is_from(callee, &known)
                    .then_some((kind, OrmFlavor::Django))
            }
            "join" | "outerjoin" | "select_from" | "with_entities" | "add_columns"
            | "add_entity" => self
                .goes_on_from_a_query(owner, at, deps)
                .then_some(())
                .and(sql(kind)),
            "query"
            | "get"
            | "get_one"
            | "get_or_404"
            | "bulk_insert_mappings"
            | "bulk_update_mappings" => (!owner.is_empty() && self.is_a_session(owner, at, deps))
                .then_some(())
                .and(sql(kind)),
            // `select`, `func.count` and the like.
            _ => {
                let of = |module: &str| SQLALCHEMY.iter().any(|p| module_is_in(module, p));
                let from = self.is_from(callee, &of)
                    // Flask-SQLAlchemy's `db.select`, `db.func.count`.
                    || matches!(owner, [.., db] if db == "db" || db.ends_with("_db"))
                    || matches!(owner, [db, func] if func == "func" && (db == "db" || db.ends_with("_db")));
                from.then_some(()).and(sql(kind))
            }
        }
    }

    /// Whether the first name of `callee` is imported from a module that
    /// `known` accepts, or is such a module: `select`, `sa.select`,
    /// `func.count`, `sqlalchemy.orm.aliased`.
    fn is_from(&self, callee: &[String], known: &dyn Fn(&str) -> bool) -> bool {
        let Some(first) = callee.first() else {
            return false;
        };
        let first = first.trim_end_matches("()");
        let declared = self
            .file
            .symbols
            .iter()
            .any(|symbol| symbol.enclosing.is_none() && symbol.name == first);
        !declared
            && self.file.imports.iter().any(|import| {
                if !import_binds(import, first) {
                    return false;
                }
                let module = import.specifier.as_str();
                if known(module) {
                    return true;
                }
                // `from django import shortcuts`, `import django.shortcuts`.
                import.named.iter().any(|named| {
                    named.local.as_ref().unwrap_or(&named.imported) == first
                        && known(&format!("{module}.{}", named.imported))
                })
            })
    }

    /// Whether a chain is a query so far: `select(Order.id).where(…)`,
    /// `session.query(Order)`, `Order.query`.
    fn goes_on_from_a_query(
        &self,
        owner: &[String],
        at: Span,
        deps: &mut ResolutionContext,
    ) -> bool {
        let starts = (0..owner.len()).find(|&i| {
            matches!(
                self.original(&owner[..=i]),
                "select" | "query" | "update" | "delete" | "exists"
            )
        });
        let Some(start) = starts else {
            return false;
        };
        let begun = &owner[..=start];
        if begun[start].ends_with("()") {
            return self.judged(begun, at, deps).is_some();
        }
        begun[start] == "query"
            && self
                .reached(&begun[..start], at, deps)
                .is_some_and(|model| model.names == start && self.has_a_query(&model.model))
    }

    /// Whether a value that is asked for a model is a session: by its name
    /// (`session`, `self.db_session`, `db`, `get_session()`), or by what the
    /// function says it is (`s: Session`, `with Session(engine) as s`).
    ///
    /// Not when the function or the module says it is a class of the project
    /// that has such a method of its own.
    fn is_a_session(&self, owner: &[String], at: Span, deps: &mut ResolutionContext) -> bool {
        let Some(last) = owner.last() else {
            return false;
        };
        let name = last
            .trim_end_matches("()")
            .trim_start_matches('_')
            .to_lowercase();
        let named =
            name.contains("session") || name == "db" || name.ends_with("_db") || name == "sess";
        if owner.len() > 1 || last.ends_with("()") {
            return named;
        }
        let says = self.says(last, at);
        if says
            .iter()
            .any(|word| word.to_lowercase().contains("session") || word == "SQLAlchemy")
        {
            return !self.is_the_projects_own(says, deps);
        }
        named && !self.is_the_projects_own(says, deps)
    }

    /// The names that say what `name` holds where `at` is: its annotation, or
    /// what makes its value.
    fn says(&self, name: &str, at: Span) -> &[String] {
        let facts = &self.file.query_facts;
        let bound = self.binding(name, at);
        facts
            .held
            .iter()
            .find(|(span, _)| Some(*span) == bound)
            .map_or(&[], |(_, words)| words)
    }

    /// Whether one of these names is a class of the project that declares
    /// `get` or `query` itself, and is no session by its bases.
    fn is_the_projects_own(&self, says: &[String], deps: &mut ResolutionContext) -> bool {
        says.iter().any(|word| {
            let declared = match self.index.resolve_python_tracked(self.file, word, deps) {
                Resolution::Local { .. } => Some((self.file.path.clone(), word.clone())),
                Resolution::Declared { file, name, .. } => Some((file, name)),
                _ => None,
            };
            let Some((path, name)) = declared else {
                return false;
            };
            deps.record_file(&path);
            self.index.file(&path).is_some_and(|file| {
                let mut classes = file.symbols.iter();
                classes.any(|class| {
                    class.kind == SymbolKind::Class
                        && class.name == name
                        && !class.bases.iter().any(|base| base.contains("Session"))
                        && file.symbols.iter().any(|member| {
                            matches!(member.name.as_str(), "get" | "query")
                                && member.enclosing.as_deref() == Some(name.as_str())
                                && within(member.span, class.span)
                        })
                })
            })
        })
    }
}
