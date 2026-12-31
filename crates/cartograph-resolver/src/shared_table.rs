//! The table of a `SQLAlchemy` model that inherits from another model and does
//! not name one itself (#343).
//!
//! ```text
//! class Employee(Base): __tablename__ = "employees"
//! class Manager(Employee): ...            the table `employees` too
//! ```
//!
//! `SQLAlchemy` calls it single-table inheritance: a class that ends up with no
//! table of its own uses its parent's. Flask-SQLAlchemy gives one that has a
//! primary key of its own a table named after it, and any other its parent's.
//! Which of these it is, is decided by everything the class inherits from, so
//! the table is stated only where all of that can be read, and otherwise the
//! reason says what cannot.

use std::collections::{BTreeSet, HashMap};

use cartograph_parser::model::{ClassKeys, FileAnalysis, Symbol};

use crate::dependencies::ResolutionContext;
use crate::flask_tables::{
    MOST_BASES, TableNames, imported_path, is_abstract, names_its_subclasses, only_class,
    snake_case,
};
use crate::imports::{ModuleIndex, Resolution};
use crate::model_base::ModelTrace;
use crate::orm::{
    Ancestor, BaseKind, Linearized, OrmFlavor, OrmModel, TableName, both_assumed, class_at,
    class_bindings, classify_base, is_sqlalchemys_own_base, linearize, module_is_in, object_module,
    table_member, traces_to_declarative_base,
};

/// Where each model is in the list: by file, name and line, as [`Ancestor`] is.
type Places = HashMap<(String, String, u32), usize>;

/// Gives each model that shares its parent's table that table, or says why it
/// is not known to. Leaves alone a model that says anything of its table
/// itself, and one with no other model among the classes it inherits from.
pub(crate) fn share_tables<'f>(
    models: &mut [OrmModel],
    index: &ModuleIndex<'f>,
    trace: &mut ModelTrace<'_, 'f>,
) {
    let places: Places = models
        .iter()
        .enumerate()
        .map(|(at, m)| ((m.file.clone(), m.name.clone(), m.span.start_line), at))
        .collect();
    let mut memo: HashMap<Ancestor, Linearized> = HashMap::new();
    let mut deps = ResolutionContext::new();
    let mut waiting: Vec<(usize, Linearized)> = Vec::new();
    for (at, model) in models.iter().enumerate() {
        let is_open = matches!(model.table, TableName::Unresolved { .. });
        if model.flavor != OrmFlavor::SqlAlchemy || !is_open {
            continue;
        }
        let Some((file, class)) = declaration(index, model) else {
            continue;
        };
        if table_member(file, class).is_some() || is_abstract(file, class) != Some(false) {
            continue;
        }
        let me = Ancestor::Class(file.path.clone(), class.name.clone(), class.span.start_line);
        let order = linearize(
            index,
            file,
            class,
            &me,
            &mut Vec::new(),
            &mut deps,
            &mut memo,
        );
        waiting.extend(order.map(|order| (at, order)));
    }
    // A parent inherits from fewer classes than its child, so it comes first.
    waiting.sort_by_key(|(at, (order, _))| (order.len(), *at));
    for (at, (order, assumed)) in waiting {
        let Some(parent) = Family::of(at, &order, models, &places, index, &memo) else {
            continue;
        };
        let table = match parent.and_then(|family| family.table(index, trace)) {
            Ok(Some(table)) => table,
            Ok(None) => continue,
            Err(why) => TableName::Unresolved {
                reason: format!("no __tablename__ declared; {why}"),
            },
        };
        let is_known = table.name().is_some();
        models[at].table = table;
        if is_known {
            models[at].assumes = assumed.iter().fold(models[at].assumes.take(), |all, one| {
                both_assumed(all, Some(one))
            });
        }
    }
}

fn declaration<'f>(
    index: &ModuleIndex<'f>,
    model: &OrmModel,
) -> Option<(&'f FileAnalysis, &'f Symbol)> {
    let file = index.file(&model.file)?;
    let class = class_at(file, &model.name, model.span.start_line)?;
    Some((file, class))
}

/// A class with the file that declares it.
type Declared<'f> = (&'f FileAnalysis, &'f Symbol);

/// A model, the model it inherits from, and the classes around them.
struct Family<'m, 'f> {
    models: &'m [OrmModel],
    places: &'m Places,
    child: &'m OrmModel,
    parent: &'m OrmModel,
    me: Declared<'f>,
    /// What the child inherits from and the parent does not, nearest first, and
    /// whether each goes before the parent.
    beside: Vec<(Declared<'f>, bool)>,
    /// The parent, and what it inherits from.
    above: Vec<Declared<'f>>,
}

/// Which library decides about the table of a class that names none.
enum Library {
    SqlAlchemy,
    /// Flask-SQLAlchemy, with what it takes for granted about the bases of its
    /// `model_class`.
    Flask(Vec<String>),
    /// Flask-SQLAlchemy, and why its rule may not be the one in use.
    Unsure(String),
    /// Not known.
    Other,
}

/// Whether a class has a primary key that its parent does not give it.
enum OwnKey {
    Yes,
    No,
    Unknown(String),
}

impl<'m, 'f> Family<'m, 'f> {
    /// `None` when no other model is among the ancestors; an error when it is
    /// not known which one is the parent.
    fn of(
        at: usize,
        order: &[Ancestor],
        models: &'m [OrmModel],
        places: &'m Places,
        index: &ModuleIndex<'f>,
        memo: &HashMap<Ancestor, Linearized>,
    ) -> Option<Result<Self, String>> {
        let model = |ancestor: &Ancestor| {
            let Ancestor::Class(path, name, line) = ancestor else {
                return None;
            };
            places
                .get(&(path.clone(), name.clone(), *line))
                .map(|at| &models[*at])
        };
        // An abstract model has no table to share, and is looked through.
        let has_a_table = |ancestor: &Ancestor| {
            let model = model(ancestor)?;
            let (file, class) = declaration(index, model)?;
            (is_abstract(file, class) != Some(true)).then_some((model, is_abstract(file, class)))
        };
        let (_, ancestors) = order.split_first()?;
        let (place, (parent, is_concrete)) = ancestors
            .iter()
            .enumerate()
            .find_map(|(place, ancestor)| Some((place, has_a_table(ancestor)?)))?;
        if is_concrete.is_none() {
            let parent = &parent.name;
            return Some(Err(format!("whether `{parent}` is abstract is not known")));
        }
        let (parents, _) = memo.get(&ancestors[place])?;
        let class = |ancestor: &Ancestor| {
            let Ancestor::Class(path, name, line) = ancestor else {
                return None;
            };
            let file = index.file(path)?;
            Some((file, class_at(file, name, *line)?))
        };
        let mut beside = Vec::new();
        for (at, ancestor) in ancestors.iter().enumerate() {
            if parents.contains(ancestor) {
                continue;
            }
            if let Some((other, _)) = has_a_table(ancestor) {
                let (one, other) = (&parent.name, &other.name);
                return Some(Err(format!(
                    "it inherits from two models, `{one}` and `{other}`"
                )));
            }
            beside.extend(class(ancestor).map(|declared| (declared, at < place)));
        }
        Some(Ok(Self {
            models,
            places,
            child: &models[at],
            parent,
            me: declaration(index, &models[at])?,
            beside,
            above: parents.iter().filter_map(class).collect(),
        }))
    }

    /// The table of the child. `None` to leave what is said of it as it is.
    fn table(
        &self,
        index: &ModuleIndex<'f>,
        trace: &mut ModelTrace<'_, 'f>,
    ) -> Result<Option<TableName>, String> {
        let parent = &self.parent.name;
        let library = self.library(index, trace);
        match &library {
            Library::Other => return Ok(None),
            Library::Unsure(why) => {
                return Err(format!(
                    "it inherits from the model `{parent}`, and whether it shares that one's \
                     table is not known: {why}"
                ));
            }
            Library::SqlAlchemy | Library::Flask(_) => {}
        }
        self.nothing_else_names_it()?;
        let mut outside = self.bases_outside(index, trace)?;
        let mut no_key = "";
        if let Library::Flask(unread) = library {
            outside.extend(unread);
            match self.own_key(index) {
                OwnKey::Unknown(why) => {
                    return Err(format!(
                        "it inherits from the model `{parent}`, and has a table of its own only \
                         with a primary key of its own, which is not known: {why}"
                    ));
                }
                OwnKey::Yes => {
                    self.a_name_can_be_given()?;
                    return Ok(Some(TableName::Derived {
                        name: snake_case(&self.child.name),
                        rule: format!(
                            "Flask-SQLAlchemy's default, the class name in snake case; it has a \
                             primary key of its own, so it does not share the table of \
                             `{parent}`{}",
                            assuming(&outside, "__tablename__")
                        ),
                    }));
                }
                OwnKey::No => no_key = ", with no primary key of its own",
            }
        }
        let Some(name) = self.parent.table.name() else {
            let TableName::Unresolved { reason } = &self.parent.table else {
                return Ok(None);
            };
            return Err(format!(
                "its parent `{parent}` has no known table: {reason}"
            ));
        };
        let may_say = if no_key.is_empty() {
            "__tablename__"
        } else {
            "__tablename__ and no primary key"
        };
        Ok(Some(TableName::Shared {
            name: name.to_owned(),
            with: format!(
                "`{parent}` ({}:{}), which it inherits from{no_key}{}",
                self.parent.file,
                self.parent.span.start_line,
                assuming(&outside, may_say)
            ),
        }))
    }

    /// Which library the models stand on, followed from the child through the
    /// base that makes each one a model.
    fn library(&self, index: &ModuleIndex<'f>, trace: &mut ModelTrace<'_, 'f>) -> Library {
        let mut model = self.child;
        for _ in 0..MOST_BASES {
            let Some(file) = index.file(&model.file) else {
                return Library::Other;
            };
            let base = model.base.as_str();
            match trace.table_names(file, base) {
                Some(TableNames::AfterTheClass(unread)) => return Library::Flask(unread),
                Some(TableNames::NotKnown(why)) => return Library::Unsure(why),
                None => {}
            }
            if is_sqlalchemys_own_base(file, base)
                || traces_to_declarative_base(file, base, Some(index), 0)
            {
                return Library::SqlAlchemy;
            }
            let BaseKind::Project(path, name) = classify_base(index, file, base) else {
                return Library::Other;
            };
            let Some((holder, class)) = index
                .file(&path)
                .and_then(|holder| Some((holder, only_class(holder, &name)?)))
            else {
                return Library::Other;
            };
            let place = (path, name, class.span.start_line);
            if let Some(next) = self.places.get(&place) {
                model = &self.models[*next];
                continue;
            }
            // `class Base(DeclarativeBase)`, which is no model.
            let mut bases = class.bases.iter();
            return if bases.any(|base| is_sqlalchemys_own_base(holder, base)) {
                Library::SqlAlchemy
            } else {
                Library::Other
            };
        }
        Library::Other
    }

    /// Refuses when a class says what a table is called, or runs code that may.
    fn nothing_else_names_it(&self) -> Result<(), String> {
        for ((file, class), _) in &self.beside {
            let name = &class.name;
            if table_member(file, class).is_some() {
                return Err(format!("its base `{name}` says what a table is called"));
            }
            if is_abstract(file, class).is_none() {
                return Err(format!("whether `{name}` is abstract is not known"));
            }
        }
        let beside = self.beside.iter().map(|(declared, _)| declared);
        for (place, (file, class)) in std::iter::once(&self.me)
            .chain(beside)
            .chain(&self.above)
            .enumerate()
        {
            let name = &class.name;
            if !class.other_bases.is_empty() {
                return Err(format!("a base or metaclass of `{name}` is not a name"));
            }
            // What the child itself says is for its own subclasses.
            if place > 0 && names_its_subclasses(file, class) {
                return Err(format!(
                    "its base `{name}` has an `__init_subclass__`, which may name the table"
                ));
            }
        }
        Ok(())
    }

    /// The bases from outside the project that only the child has, which are
    /// not read. Refuses when a base does not resolve to one class.
    fn bases_outside(
        &self,
        index: &ModuleIndex<'f>,
        trace: &mut ModelTrace<'_, 'f>,
    ) -> Result<BTreeSet<String>, String> {
        let mut outside = BTreeSet::new();
        let beside = self.beside.iter().map(|(declared, _)| declared);
        for (file, class) in std::iter::once(&self.me).chain(beside) {
            for base in class.bases.iter().filter(|base| *base != "object") {
                if trace.table_names(file, base).is_some()
                    || traces_to_declarative_base(file, base, Some(index), 0)
                {
                    continue;
                }
                match classify_base(index, file, base) {
                    BaseKind::Project(path, name)
                        if index
                            .file(&path)
                            .is_some_and(|holder| only_class(holder, &name).is_some()) => {}
                    BaseKind::External => {
                        let theirs = |module: String| module_is_in(&module, "sqlalchemy");
                        if !imported_path(file, base).is_some_and(theirs) {
                            outside.insert(base.clone());
                        }
                    }
                    BaseKind::Project(..) | BaseKind::Unreadable => {
                        return Err(format!("base `{base}` does not resolve to one class"));
                    }
                }
            }
        }
        Ok(outside)
    }

    /// Whether the child has a primary key that is not its parent's.
    ///
    /// Its own body and the mixins and abstract models beside the parent can
    /// give it one. What is above the parent gives its columns to the parent,
    /// and the child has them from there, except what says it is for every
    /// subclass.
    fn own_key(&self, index: &ModuleIndex<'_>) -> OwnKey {
        let mut unread: Option<String> = None;
        let mut nearer: Vec<Declared<'_>> = Vec::new();
        let own = std::iter::once((self.me, true)).chain(self.beside.iter().copied());
        for ((file, class), before) in own {
            let name = &class.name;
            if let Some(says) = keys_of(file, class) {
                for key in &says.keys {
                    // `id = None` in a nearer class takes the place of this one.
                    let hidden = nearer
                        .iter()
                        .any(|(file, class)| class_bindings(file, class, key).next().is_some());
                    if before && !hidden {
                        return OwnKey::Yes;
                    }
                    unread.get_or_insert(format!(
                        "whether `{key}` of `{name}` is replaced is not read"
                    ));
                }
                let member = says.unread.as_ref();
                let member = member.or_else(|| {
                    let mut types = says.types.iter();
                    types.find(|written| !is_a_plain_type(index, file, written))
                });
                if let Some(member) = member {
                    unread.get_or_insert(format!("`{member}` in `{name}` is not read"));
                }
            }
            nearer.push((file, class));
        }
        for (file, class) in &self.above {
            let is_a_model = self.places.contains_key(&(
                file.path.clone(),
                class.name.clone(),
                class.span.start_line,
            )) && is_abstract(file, class) == Some(false);
            if keys_of(file, class).is_some_and(|says| {
                says.reaches_subclasses || (says.args_may_hold_one && !is_a_model)
            }) {
                let name = &class.name;
                unread.get_or_insert(format!("`{name}` may give one to each of its subclasses"));
            }
        }
        unread.map_or(OwnKey::No, OwnKey::Unknown)
    }

    /// Whether Flask-SQLAlchemy names the child after itself: not when the
    /// nearest class that says what a table is called says it with a method, or
    /// is no model with a table.
    fn a_name_can_be_given(&self) -> Result<(), String> {
        let mut above = self.above.iter();
        let Some((file, class)) = above.find(|(file, class)| table_member(file, class).is_some())
        else {
            return Ok(());
        };
        let place = (file.path.clone(), class.name.clone(), class.span.start_line);
        let is_a_literal = self.places.get(&place).is_some_and(|at| {
            matches!(self.models[*at].table, TableName::Declared { .. })
                && is_abstract(file, class) == Some(false)
        });
        if is_a_literal {
            Ok(())
        } else {
            let name = &class.name;
            Err(format!("its base `{name}` says what a table is called"))
        }
    }
}

/// `; assumes Extra (outside the project) set no __tablename__`.
pub(crate) fn assuming(outside: &BTreeSet<String>, what: &str) -> String {
    if outside.is_empty() {
        return String::new();
    }
    let outside: Vec<&str> = outside.iter().map(String::as_str).collect();
    let outside = outside.join(", ");
    format!("; assumes {outside} (outside the project) set no {what}")
}

fn keys_of<'f>(file: &'f FileAnalysis, class: &Symbol) -> Option<&'f ClassKeys> {
    let mut keys = file.module_facts.class_keys.iter();
    keys.find(|keys| keys.class == class.span)
}

/// Whether a name in `Mapped[...]` is a type and nothing more, so that it does
/// not make the column a primary key as `Annotated[int, mapped_column(...)]`
/// under a name of its own can.
fn is_a_plain_type(index: &ModuleIndex<'_>, file: &FileAnalysis, written: &str) -> bool {
    /// Modules whose names are classes, or ways to combine them.
    const MODULES: [&str; 10] = [
        "collections",
        "datetime",
        "decimal",
        "enum",
        "ipaddress",
        "pathlib",
        "typing",
        "typing_extensions",
        "uuid",
        "sqlalchemy",
    ];
    const BUILTINS: [&str; 15] = [
        "None",
        "bool",
        "bytes",
        "complex",
        "dict",
        "float",
        "frozenset",
        "int",
        "list",
        "object",
        "set",
        "str",
        "tuple",
        "type",
        "bytearray",
    ];
    let names: Vec<String> = written.split('.').map(str::to_owned).collect();
    let is_theirs = object_module(file, &names).is_some_and(|path| {
        !path.ends_with(".Annotated") && MODULES.iter().any(|module| module_is_in(&path, module))
    });
    if is_theirs {
        return true;
    }
    if let Some((path, name, _, _)) = crate::handlers::resolve_reference(index, file, written) {
        return index
            .file(&path)
            .is_some_and(|holder| only_class(holder, &name).is_some());
    }
    BUILTINS.contains(&written)
        && matches!(index.resolve_python(file, written), Resolution::NotBound)
}
