//! The models of `SQLModel`, and the tables they have (#321).
//!
//! ```text
//! class UserBase(SQLModel): ...              a schema, no table
//! class User(UserBase, table=True): ...      the table `user`
//! class UserPublic(UserBase): ...            a schema again
//! ```
//!
//! Only `table=True` in the class statement makes a table, and a class does not
//! inherit it. So the schemas beside a model, which share its base and often its
//! name, are no models and no rivals of one.
//!
//! The table is `__tablename__`, the class's own or that of the nearest base
//! that has one, and else the class name in lower case, with no underscores.
//! These are `SQLModel`'s rules as documented; the library is not run.

use std::collections::{BTreeSet, HashMap, HashSet};

use cartograph_parser::model::{ClassTable, FileAnalysis, Symbol, TableKeyword};

use crate::dependencies::ResolutionContext;
use crate::flask_tables::{
    MOST_BASES, imported_path, is_abstract, names_its_subclasses, only_class,
};
use crate::imports::ModuleIndex;
use crate::model_base::ModelTrace;
use crate::orm::{
    Ancestor, BaseKind, Linearized, OrmFlavor, OrmModel, TableName, both_assumed, checker_only,
    class_at, classify_base, declared_table, linearize, module_is_in, table_member, top_level,
};
use crate::shared_table::assuming;

/// Libraries whose classes, as a base beside `SQLModel`, name no table.
const NAME_NO_TABLE: [&str; 7] = [
    "abc",
    "enum",
    "pydantic",
    "sqlalchemy",
    "sqlmodel",
    "typing",
    "typing_extensions",
];

/// The `SQLModel` classes of a project that are, or may be, a table.
#[derive(Default)]
pub(crate) struct Found {
    /// Those that say `table=True`.
    pub(crate) models: Vec<OrmModel>,
    /// Those whose `table` is not read, each with the reason.
    pub(crate) refused: Vec<OrmModel>,
}

/// Takes the `SQLModel` classes out of `classes`, which all have one name, when
/// exactly one other is left: a project on its way from `SQLAlchemy` to
/// `SQLModel`, or one with a service of each.
///
/// One name is one model here. Refusing them all would lose what is known of
/// the other one; an import that leads to the `SQLModel` is still no access to
/// it. Each is given back with the reason, to be listed.
pub(crate) fn giving_way(classes: &mut Vec<OrmModel>) -> Vec<OrmModel> {
    let is_sqlmodel = |model: &OrmModel| model.flavor == OrmFlavor::SqlModel;
    let mut others = classes.iter().filter(|model| !is_sqlmodel(model));
    let (Some(used), None) = (others.next(), others.next()) else {
        return Vec::new();
    };
    let reason = format!(
        "another model is called `{}`, at {}:{}, and only that one is used",
        used.name, used.file, used.span.start_line
    );
    let (mut refused, used): (Vec<_>, Vec<_>) = classes.drain(..).partition(is_sqlmodel);
    *classes = used;
    for model in &mut refused {
        model.table = TableName::Unresolved {
            reason: reason.clone(),
        };
    }
    refused
}

/// What the keywords of a class statement say of a table, when they say
/// anything.
fn keywords<'f>(file: &'f FileAnalysis, class: &Symbol) -> Option<&'f ClassTable> {
    let mut tables = file.module_facts.class_tables.iter();
    tables.find(|table| table.class == class.span)
}

/// Whether a class statement says `table=True`.
pub(crate) fn says_it_is_a_table(file: &FileAnalysis, class: &Symbol) -> bool {
    keywords(file, class).is_some_and(|says| says.table == TableKeyword::Is(true))
}

/// Finds the `SQLModel` tables of `files`. A class without a `table` keyword is
/// never followed, so a project that has none pays nothing.
pub(crate) fn discover<'f>(
    files: &[&'f FileAnalysis],
    index: &ModuleIndex<'f>,
    trace: &mut ModelTrace<'_, 'f>,
) -> Found {
    let mut found = Found::default();
    let mut orders: HashMap<Ancestor, Linearized> = HashMap::new();
    for file in files {
        for says in &file.module_facts.class_tables {
            let mut classes = top_level(file);
            let Some(class) = classes.find(|class| class.span == says.class) else {
                continue;
            };
            if checker_only(file, class.span) {
                continue;
            }
            let Some(base) = trace.sqlmodel_base(file, class) else {
                continue;
            };
            let model = |table, assumes| OrmModel {
                name: class.name.clone(),
                flavor: OrmFlavor::SqlModel,
                base: base.clone(),
                table,
                file: file.path.clone(),
                span: class.span,
                assumes,
            };
            match &says.table {
                TableKeyword::Is(true) => {
                    let (table, assumes) =
                        match table_of(file, class, says, index, trace, &mut orders) {
                            Ok(known) => known,
                            Err(reason) => (TableName::Unresolved { reason }, None),
                        };
                    found.models.push(model(table, assumes));
                }
                // One that has no table whatever `table` is says nothing.
                TableKeyword::Unread(given)
                    if !says.has_registry && is_abstract(file, class) != Some(true) =>
                {
                    let reason = unread(given.as_deref());
                    found
                        .refused
                        .push(model(TableName::Unresolved { reason }, None));
                }
                _ => {}
            }
        }
    }
    found
}

/// Why it is not known whether a class with this `table` is a model.
fn unread(given: Option<&str>) -> String {
    let given = match given {
        Some(options) if options.starts_with("**") => {
            format!("the class is given `{options}`, which may hold `table`")
        }
        Some(name) => {
            format!("`table` is given `{name}`, which is not a literal `True` or `False`")
        }
        None => "`table` is given an expression that is not read".to_owned(),
    };
    format!("{given}, so whether the class is a model, and its table, are unknown")
}

/// The table of a class that says `table=True`, with what finding it takes for
/// granted, or why it is not known.
fn table_of<'f>(
    file: &'f FileAnalysis,
    class: &'f Symbol,
    says: &ClassTable,
    index: &ModuleIndex<'f>,
    trace: &mut ModelTrace<'_, 'f>,
    orders: &mut HashMap<Ancestor, Linearized>,
) -> Result<(TableName, Option<String>), String> {
    if says.has_registry {
        return Err("the class is given `registry=`, which makes it a base and not a table".into());
    }
    match is_abstract(file, class) {
        Some(false) => {}
        Some(true) => return Err("the class says `__abstract__ = True`, so it has no table".into()),
        None => return Err("whether the class is abstract is not known".into()),
    }
    let above = Above::of(file, class, index, trace);
    if let Some(why) = above.under_a_table {
        return Err(why);
    }
    if let Some(declared) = declared_table(file, class, OrmFlavor::SqlModel) {
        return Ok((declared, None));
    }
    if let Some(member) = table_member(file, class) {
        return Err(format!("{} is not a string literal", member.name));
    }
    if let Some(why) = above.refusal {
        return Err(why);
    }
    let me = Ancestor::Class(file.path.clone(), class.name.clone(), class.span.start_line);
    let mut deps = ResolutionContext::new();
    let (order, reached) = linearize(index, file, class, &me, &mut Vec::new(), &mut deps, orders)
        .ok_or("the order of its bases is not known")?;
    let assumes = reached
        .iter()
        .fold(None, |all, one| both_assumed(all, Some(one)));
    let assuming = assuming(&above.outside, "__tablename__");
    // Python takes `__tablename__` from the nearest class that has one, and
    // SQLModel itself, which names a table after its class, is the furthest.
    let nearest = order.iter().skip(1).find_map(|ancestor| {
        let Ancestor::Class(path, name, line) = ancestor else {
            return None;
        };
        let holder = index.file(path)?;
        let parent = class_at(holder, name, *line)?;
        table_member(holder, parent).map(|_| (holder, parent))
    });
    let Some((holder, parent)) = nearest else {
        let table = TableName::Derived {
            name: class.name.to_lowercase(),
            rule: format!("SQLModel's default, the class name in lower case{assuming}"),
        };
        return Ok((table, assumes));
    };
    let name = &parent.name;
    // A plain mixin may stand after SQLModel, whose own name then goes first.
    let declared = trace
        .sqlmodel_base(holder, parent)
        .and_then(|_| declared_table(holder, parent, OrmFlavor::SqlModel));
    let Some(TableName::Declared { name: table, .. }) = declared else {
        return Err(format!(
            "no __tablename__ declared; its base `{name}` says what a table is called"
        ));
    };
    let table = TableName::Derived {
        name: table,
        rule: format!(
            "the __tablename__ of its base `{name}` ({}:{}){assuming}",
            holder.path, parent.span.start_line
        ),
    };
    Ok((table, assumes))
}

/// What the classes a table inherits from, to the end, say of its table.
#[derive(Default)]
struct Above {
    /// One of them is, or may be, a table itself.
    under_a_table: Option<String>,
    /// Why the table is not known unless the class states it.
    refusal: Option<String>,
    /// Bases outside the project, which are not read.
    outside: BTreeSet<String>,
}

impl Above {
    fn of<'f>(
        file: &'f FileAnalysis,
        class: &'f Symbol,
        index: &ModuleIndex<'f>,
        trace: &mut ModelTrace<'_, 'f>,
    ) -> Self {
        let mut above = Self::default();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut pending = vec![(file, class)];
        while let Some((at, current)) = pending.pop() {
            if !current.other_bases.is_empty() {
                above.refuse(format!(
                    "a base or metaclass of `{}` is not a name",
                    current.name
                ));
            }
            for base in current.bases.iter().filter(|base| *base != "object") {
                let declared = match classify_base(index, at, base) {
                    BaseKind::Project(path, name) => {
                        if !seen.insert((path.clone(), name.clone())) {
                            continue;
                        }
                        index
                            .file(&path)
                            .and_then(|holder| Some((holder, only_class(holder, &name)?)))
                            .filter(|_| seen.len() < MOST_BASES)
                    }
                    BaseKind::External | BaseKind::Unreadable => None,
                };
                let Some((holder, parent)) = declared else {
                    above.unread(at, base, index, trace);
                    continue;
                };
                above.read(holder, parent);
                pending.push((holder, parent));
            }
        }
        above
    }

    /// Notes a base that is no class of the project that can be read.
    fn unread<'f>(
        &mut self,
        at: &FileAnalysis,
        base: &str,
        index: &ModuleIndex<'f>,
        trace: &mut ModelTrace<'_, 'f>,
    ) {
        // Also where the project hands it on: `from app.db import SQLModel`.
        if trace.is_sqlmodel_itself(at, base) {
            return;
        }
        if !matches!(classify_base(index, at, base), BaseKind::External) {
            self.refuse(format!("base `{base}` does not resolve to one class"));
            return;
        }
        let path = imported_path(at, base).unwrap_or_default();
        if !NAME_NO_TABLE.iter().any(|known| module_is_in(&path, known)) {
            self.outside.insert(base.to_owned());
        }
    }

    fn refuse(&mut self, why: String) {
        self.refusal.get_or_insert(why);
    }

    fn read(&mut self, holder: &FileAnalysis, parent: &Symbol) {
        let name = &parent.name;
        let table = keywords(holder, parent).map(|says| &says.table);
        match table {
            Some(TableKeyword::Is(true)) => {
                self.under_a_table.get_or_insert(format!(
                    "it inherits from the table model `{name}`, and whether it has a table of \
                     its own is not known"
                ));
            }
            Some(TableKeyword::Unread(_)) => {
                self.under_a_table.get_or_insert(format!(
                    "it inherits from `{name}`, and whether that is a table model is not known"
                ));
            }
            _ => {}
        }
        if names_its_subclasses(holder, parent) {
            self.refuse(format!(
                "its base `{name}` has an `__init_subclass__`, which may name the table"
            ));
        }
    }
}
