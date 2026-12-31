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
    AccessKind, Ancestor, OrmFlavor, OrmModel, bound_in_an_enclosing_function, class_at,
    class_bindings, import_binds, linearize, module_is_in, resolves_to_the_model, shadows_model,
    within,
};

/// `Django` queryset methods that express a query. Those that begin with `a`
/// are the asynchronous forms.
const DJANGO_QUERY_METHODS: [&str; 54] = [
    "aaggregate",
    "acontains",
    "acount",
    "aearliest",
    "aexists",
    "aexplain",
    "afirst",
    "aget",
    "aget_by_natural_key",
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
    "get_by_natural_key",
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
    "with_perm",
];

/// `Django` queryset methods that write, and `UserManager`'s.
const DJANGO_WRITE_METHODS: [&str; 18] = [
    "abulk_create",
    "abulk_update",
    "acreate",
    "acreate_superuser",
    "acreate_user",
    "adelete",
    "aget_or_create",
    "aupdate",
    "aupdate_or_create",
    "bulk_create",
    "bulk_update",
    "create",
    "create_superuser",
    "create_user",
    "delete",
    "get_or_create",
    "update",
    "update_or_create",
];

/// What a `Django` manager has besides that asks the database nothing: what
/// the class is built with, and `UserManager`'s helpers.
const NO_QUERY_METHODS: [&str; 7] = [
    "as_manager",
    "check",
    "contribute_to_class",
    "deconstruct",
    "from_queryset",
    "make_random_password",
    "normalize_email",
];

/// The names `Django` itself gives a model's manager.
const MANAGERS: [&str; 3] = ["objects", "_default_manager", "_base_manager"];

/// The methods that make an instance of a `SQLModel` from something else (#321).
/// The last four are the names of the first pydantic.
const MAKES_ONE: [&str; 7] = [
    "model_validate",
    "model_validate_json",
    "model_construct",
    "from_orm",
    "parse_obj",
    "parse_raw",
    "construct",
];

/// The packages whose `select`, `func` and the like build a `SQLAlchemy` query.
const SQLALCHEMY: [&str; 2] = ["sqlalchemy", "sqlmodel"];

/// The modules that export `get_object_or_404`.
const SHORTCUTS: [&str; 2] = ["django.shortcuts", "rest_framework.generics"];

/// What a value is said to be that is no session, whatever its name.
const NO_SESSION: [&str; 19] = [
    "dict",
    "Dict",
    "Mapping",
    "MutableMapping",
    "OrderedDict",
    "defaultdict",
    "TypedDict",
    "list",
    "List",
    "Sequence",
    "set",
    "Set",
    "frozenset",
    "tuple",
    "Tuple",
    "str",
    "bytes",
    "int",
    "float",
];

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
        shadows_model(self.file, name, at)
            || self.is_bound_by_the_module(name)
            || !self.bindings(name, at).is_empty()
    }

    /// Whether the module binds `name` other than by an assignment, an import
    /// or a definition: `for Order in kinds:`, `with registry() as Order:`.
    fn is_bound_by_the_module(&self, name: &str) -> bool {
        let mut bindings = self.file.module_facts.bindings.iter();
        bindings.any(|binding| binding.name == name)
    }

    /// Where the function `at` is in, or else the nearest around it, binds
    /// `name`, in source order.
    fn bindings(&self, name: &str, at: Span) -> Vec<Span> {
        let functions = self.file.symbols.iter().filter(|symbol| {
            matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
                && within(at, symbol.span)
        });
        let mut around: Vec<&Symbol> = functions.collect();
        around.sort_by_key(|function| std::cmp::Reverse(function.span.start_line));
        let bound = around.into_iter().map(|function| {
            let bindings = self.file.query_facts.bindings.iter();
            let mut bound: Vec<Span> = bindings
                .filter(|binding| {
                    binding.name == name
                        && binding.function.as_deref() == Some(function.name.as_str())
                        && within(binding.span, function.span)
                })
                .map(|binding| binding.span)
                .collect();
            bound.sort_by_key(|span| (span.start_line, span.start_column));
            bound
        });
        let mut bound = bound.filter(|bound| !bound.is_empty());
        bound.next().unwrap_or_default()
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
        let rest = &path[place + 1..];
        let made_by = match rest {
            [method] if MAKES_ONE.contains(&method.as_str()) => Some(method.as_str()),
            _ => None,
        };
        let kind = match rest {
            [] => AccessKind::Persist,
            // `Order.model_validate(data)` is `Order(...)` in other words.
            [_] if made_by.is_some() => AccessKind::Persist,
            [manager, method] if MANAGERS.contains(&manager.as_str()) => {
                if DJANGO_WRITE_METHODS.contains(&method.as_str()) {
                    AccessKind::Persist
                } else if DJANGO_QUERY_METHODS.contains(&method.as_str()) {
                    AccessKind::Query
                } else if NO_QUERY_METHODS.contains(&method.as_str()) {
                    return None;
                } else {
                    // The project's own. It goes through the model's manager,
                    // and what it does there is not read (#334).
                    AccessKind::Unknown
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
        if made_by.is_some_and(|method| !self.is_made_by(&reached.model, method, deps)) {
            return None;
        }
        // `objects` is Django's manager on a Django model only.
        if kind == AccessKind::Unknown && !self.is_of(&reached.model, OrmFlavor::Django) {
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
        self.models
            .get(model)
            // A SQLModel has no `query`; what is called so is a column, which
            // its base may declare.
            .filter(|model| matches!(model.flavor, OrmFlavor::SqlAlchemy | OrmFlavor::Unspecified))
            .and_then(|model| Some((model, self.index.file(&model.file)?)))
            .is_some_and(|(model, declaring)| {
                !declaring.symbols.iter().any(|symbol| {
                    symbol.name == "query"
                        && symbol.enclosing.as_deref() == Some(model.name.as_str())
                        && within(symbol.span, model.span)
                })
            })
    }

    /// Whether `method` of a model is the one of `SQLModel` that makes an
    /// instance: not on another ORM's model, and not where the model or a class
    /// of the project that it inherits from declares its own.
    fn is_made_by(&self, model: &str, method: &str, deps: &mut ResolutionContext) -> bool {
        let Some(model) = self.models.get(model) else {
            return false;
        };
        let declared = self.index.file(&model.file).and_then(|file| {
            let class = class_at(file, &model.name, model.span.start_line)?;
            Some((file, class))
        });
        let Some((file, class)) = declared.filter(|_| model.flavor == OrmFlavor::SqlModel) else {
            return false;
        };
        let me = Ancestor::Class(file.path.clone(), class.name.clone(), class.span.start_line);
        let (mut stack, mut memo) = (Vec::new(), HashMap::new());
        let order = linearize(self.index, file, class, &me, &mut stack, deps, &mut memo);
        order.is_some_and(|(order, _)| {
            !order.iter().any(|ancestor| {
                let Ancestor::Class(path, name, line) = ancestor else {
                    return false;
                };
                self.index
                    .file(path)
                    .and_then(|file| Some((file, class_at(file, name, *line)?)))
                    .is_some_and(|(file, class)| {
                        class_bindings(file, class, method).next().is_some()
                    })
            })
        })
    }

    /// Whether a model is, or may be, one of this ORM's.
    pub(crate) fn is_of(&self, model: &str, flavor: OrmFlavor) -> bool {
        self.models
            .get(model)
            .is_some_and(|model| match model.flavor {
                OrmFlavor::Unspecified => true,
                // `SQLAlchemy` runs a SQLModel's queries.
                OrmFlavor::SqlModel => flavor == OrmFlavor::SqlAlchemy,
                own => own == flavor,
            })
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
                self.is_from(callee, at, &known)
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
            | "bulk_update_mappings" => (!owner.is_empty()
                && self.is_a_session(owner, method, at, deps))
            .then_some(())
            .and(sql(kind)),
            // `select`, `func.count` and the like.
            _ => {
                let of = |module: &str| SQLALCHEMY.iter().any(|p| module_is_in(module, p));
                let from = self.is_from(callee, at, &of)
                    || self.is_of_the_extension(owner, method, at, deps);
                from.then_some(()).and(sql(kind))
            }
        }
    }

    /// Whether the first name of `callee` is imported from a module that
    /// `known` accepts, or is such a module: `select`, `sa.select`,
    /// `func.count`, `sqlalchemy.orm.aliased`.
    ///
    /// Not where the name is something else: a parameter, a function declared
    /// here, or what another module exports under it.
    fn is_from(&self, callee: &[String], at: Span, known: &dyn Fn(&str) -> bool) -> bool {
        let Some(first) = callee.first() else {
            return false;
        };
        let first = first.trim_end_matches("()");
        let mut symbols = self.file.symbols.iter();
        let is_another = symbols.any(|symbol| symbol.enclosing.is_none() && symbol.name == first)
            || self.is_bound_by_the_module(first)
            || bound_in_an_enclosing_function(self.file, first, at)
            || !self.bindings(first, at).is_empty();
        if is_another {
            return false;
        }
        let imports = self.file.imports.iter();
        let mut binding = imports
            .filter(|import| import_binds(import, first))
            .peekable();
        binding.peek().is_some()
            && binding.all(|import| {
                let module = import.specifier.as_str();
                // `from django import shortcuts`, `import django.shortcuts`.
                known(module)
                    || import.named.iter().any(|named| {
                        named.local.as_ref().unwrap_or(&named.imported) == first
                            && known(&format!("{module}.{}", named.imported))
                    })
            })
    }

    /// Whether `owner` is Flask-SQLAlchemy's `db`, or its `db.func`: the
    /// module's own or imported, and not known to be anything else.
    fn is_of_the_extension(
        &self,
        owner: &[String],
        method: &str,
        at: Span,
        deps: &mut ResolutionContext,
    ) -> bool {
        let (db, method) = match owner {
            [db] => (db, method),
            [db, func] if func == "func" => (db, "func"),
            _ => return false,
        };
        (db == "db" || db.ends_with("_db"))
            && self.bindings(db, at).is_empty()
            && self.holds(db, method, at, deps) != Some(false)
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

    /// Whether a value that is asked for a model is a session: by what it is
    /// said to be (`s: Session`, `with Session(engine) as s`, `db = {}`), and
    /// where nothing says, by its name (`session`, `self.db_session`, `db`,
    /// `get_session()`).
    fn is_a_session(
        &self,
        owner: &[String],
        method: &str,
        at: Span,
        deps: &mut ResolutionContext,
    ) -> bool {
        let Some(last) = owner.last() else {
            return false;
        };
        if let Some(called) = last.strip_suffix("()") {
            return is_called_a_session(called)
                && !(owner.len() == 1 && self.is_the_projects_own(called, method, deps));
        }
        let name = last
            .trim_matches('_')
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .to_lowercase();
        let named =
            name.ends_with("session") || name == "db" || name.ends_with("_db") || name == "sess";
        if owner.len() > 1 {
            return named;
        }
        self.holds(last, method, at, deps).unwrap_or(named)
    }

    /// Whether what `name` holds where `at` is, is a session, `None` when
    /// nothing says: the last value it was given before in the function that
    /// binds it, or in the module, this one or the one it is imported from.
    fn holds(
        &self,
        name: &str,
        method: &str,
        at: Span,
        deps: &mut ResolutionContext,
    ) -> Option<bool> {
        let bound = self.bindings(name, at);
        if !bound.is_empty() {
            let place = |span: &Span| (span.start_line, span.start_column);
            let before = bound.partition_point(|span| place(span) < place(&at));
            // Further down, in a loop, when nothing is before.
            let bound = &bound[..if before == 0 { bound.len() } else { before }];
            let held = &self.file.query_facts.held;
            let words = bound.iter().rev().map(|bound| {
                let mut held = held.iter();
                held.find(|(span, _)| span == bound)
                    .map_or(&[][..], |(_, words)| words)
            });
            return self.judged_by(words, method, deps);
        }
        let of = |file: &'q FileAnalysis, name: &str| {
            let name = name.to_owned();
            let held = file.query_facts.module_held.iter().rev();
            held.filter(move |(held, _)| *held == name)
                .map(|(_, words)| words.as_slice())
        };
        if of(self.file, name).next().is_some() {
            return self.judged_by(of(self.file, name), method, deps);
        }
        let Resolution::Declared {
            file, name: there, ..
        } = self.index.resolve_python_tracked(self.file, name, deps)
        else {
            return None;
        };
        deps.record_file(&file);
        let declaring = self.index.file(&file)?;
        let queries = Queries {
            file: declaring,
            models: self.models,
            index: self.index,
            aliases: Vec::new(),
        };
        queries.judged_by(of(declaring, &there), method, deps)
    }

    /// [`Self::holds`], by the words of each value, the last given first.
    fn judged_by<'w>(
        &self,
        values: impl Iterator<Item = &'w [String]>,
        method: &str,
        deps: &mut ResolutionContext,
    ) -> Option<bool> {
        // `s = None`, until it is given one.
        let mut values = values.filter(|words| !matches!(words, [none] if none == "None"));
        let words = values.next()?;
        self.judged_words(words, method, deps).or_else(|| {
            let mut words = words.iter();
            words.find_map(|word| self.judged_alias(word, method, deps))
        })
    }

    /// [`Self::judged_words`], for a word that is the project's name for
    /// another type: `DatabaseDep = Annotated[Session, Depends(get_db)]`, here
    /// or in the module it is imported from (#321). An alias of an alias is not
    /// followed.
    fn judged_alias(&self, word: &str, method: &str, deps: &mut ResolutionContext) -> Option<bool> {
        let (declaring, name) = match self.index.resolve_python_tracked(self.file, word, deps) {
            Resolution::Local { .. } => (self.file, word.to_owned()),
            Resolution::Declared { file, name, .. } => {
                deps.record_file(&file);
                (self.index.file(&file)?, name)
            }
            _ => return None,
        };
        let mut aliases = declaring.query_facts.annotated.iter().rev();
        let (_, words) = aliases.find(|(alias, _)| *alias == name)?;
        let queries = Queries {
            file: declaring,
            models: self.models,
            index: self.index,
            aliases: Vec::new(),
        };
        queries.judged_words(words, method, deps)
    }

    /// Whether a value that these words annotate or make is a session, `None`
    /// when they do not say.
    fn judged_words(
        &self,
        words: &[String],
        method: &str,
        deps: &mut ResolutionContext,
    ) -> Option<bool> {
        if words.iter().any(|word| {
            NO_SESSION.contains(&word.as_str()) || word.to_lowercase().contains("cache")
        }) || words
            .iter()
            .any(|word| self.is_the_projects_own(word, method, deps))
        {
            return Some(false);
        }
        words
            .iter()
            .any(|word| is_called_a_session(word) || word == "SQLAlchemy")
            .then_some(true)
    }

    /// Whether a name is a class of the project that declares `method` itself,
    /// and is no session by its bases.
    fn is_the_projects_own(&self, word: &str, method: &str, deps: &mut ResolutionContext) -> bool {
        let declared = match self.index.resolve_python_tracked(self.file, word, deps) {
            Resolution::Local { .. } => Some((self.file.path.clone(), word.to_owned())),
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
                    && !class
                        .bases
                        .iter()
                        .any(|base| base.contains("Session") || base.contains("SQLAlchemy"))
                    && file.symbols.iter().any(|member| {
                        member.name == method
                            && member.enclosing.as_deref() == Some(name.as_str())
                            && within(member.span, class.span)
                    })
            })
        })
    }
}

/// Whether a class or a function makes a session, by its name:
/// `AsyncSession`, `SessionLocal`, `get_session`.
fn is_called_a_session(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("session") && !name.ends_with("sessions")
}
