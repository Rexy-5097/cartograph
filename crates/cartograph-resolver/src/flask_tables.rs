//! The table of a Flask-SQLAlchemy model that does not name it (#329).
//!
//! ```text
//! db = SQLAlchemy(app)
//! class BlogPost(db.Model): ...      the table `blog_post`
//! ```
//!
//! The library names it after the class, unless something in the class's bases
//! names it, the class is abstract, or it shares the table of a model it
//! inherits from, which [`crate::shared_table`] decides. So the name is derived only where all of its bases can be
//! read and `db` is traced to `SQLAlchemy(...)`. A `db.Model` that is one by
//! its spelling alone, and any other declarative base, name no table.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{FileAnalysis, Symbol, SymbolKind};

use crate::imports::ModuleIndex;
use crate::model_base::ModelTrace;
use crate::orm::{
    BaseKind, OrmFlavor, OrmModel, TableName, class_bindings, classify_base, module_is_in,
    object_module, table_member,
};

/// What the `Model` of a database object does for a class that does not name
/// its table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TableNames {
    /// Flask-SQLAlchemy names it after the class. With the bases of its
    /// `model_class` that are outside the project, and taken not to name one.
    AfterTheClass(Vec<String>),
    /// Not known to, and why.
    NotKnown(String),
}

/// Gives a model the table Flask-SQLAlchemy names after it, or says why that
/// is not known. Leaves alone a model that says anything of its table itself,
/// and one whose base is not traced to a database object.
pub(crate) fn derive_default_table<'f>(
    model: &mut OrmModel,
    index: &ModuleIndex<'f>,
    trace: &mut ModelTrace<'_, 'f>,
) {
    if model.flavor != OrmFlavor::SqlAlchemy || !matches!(model.table, TableName::Unresolved { .. })
    {
        return;
    }
    let Some(file) = index.file(&model.file) else {
        return;
    };
    let mut classes = file.symbols.iter();
    let Some(class) = classes.find(|s| s.kind == SymbolKind::Class && s.span == model.span) else {
        return;
    };
    if table_member(file, class).is_some() {
        return;
    }
    let mut above = Above::default();
    above.visit(file, class, index, trace);
    let Some(names) = above.names else {
        return;
    };
    let own = match is_abstract(file, class) {
        Some(false) => None,
        Some(true) => Some("the class says `__abstract__ = True`, so it has no table".to_owned()),
        None => Some("whether the class is abstract is not known".to_owned()),
    };
    let not_known = |why: String| TableName::Unresolved {
        reason: format!("no __tablename__ declared; {why}"),
    };
    model.table = match (own.or(above.refusal), names) {
        (Some(why), _) | (None, TableNames::NotKnown(why)) => not_known(why),
        (None, TableNames::AfterTheClass(unread)) => {
            let mut outside = above.outside;
            outside.extend(unread);
            outside.sort();
            outside.dedup();
            let assumes = if outside.is_empty() {
                String::new()
            } else {
                let outside = outside.join(", ");
                format!("; assumes {outside} (outside the project) set no __tablename__")
            };
            TableName::Derived {
                name: snake_case(&model.name),
                rule: format!("Flask-SQLAlchemy's default, the class name in snake case{assumes}"),
            }
        }
    };
}

/// What the bases of a class, to the end, say of its table.
#[derive(Default)]
struct Above {
    /// What the database objects reached do; the first that refuses.
    names: Option<TableNames>,
    /// Why the class may not be named after itself.
    refusal: Option<String>,
    /// Bases outside the project, which are not read.
    outside: Vec<String>,
    /// The project classes read, and whether each is a model.
    seen: HashMap<(String, String), bool>,
}

/// The most classes read above one. Nobody writes as many, and each is a level
/// of recursion.
pub(crate) const MOST_BASES: usize = 200;

impl Above {
    fn refuse(&mut self, why: String) {
        self.refusal.get_or_insert(why);
    }

    /// Reads the bases of `class`, and answers whether one is a database
    /// object's `Model`, or derives from one.
    fn visit<'f>(
        &mut self,
        at: &'f FileAnalysis,
        class: &'f Symbol,
        index: &ModuleIndex<'f>,
        trace: &mut ModelTrace<'_, 'f>,
    ) -> bool {
        let mut is_a_model = false;
        if !class.other_bases.is_empty() {
            let name = &class.name;
            self.refuse(format!("a base or metaclass of `{name}` is not a name"));
        }
        for base in class.bases.iter().filter(|base| *base != "object") {
            if let Some(names) = trace.table_names(at, base) {
                is_a_model = true;
                if !matches!(self.names, Some(TableNames::NotKnown(_))) {
                    self.names = Some(names);
                }
                continue;
            }
            let (path, name) = match classify_base(index, at, base) {
                BaseKind::Project(path, name) => (path, name),
                BaseKind::External => {
                    let theirs = |module: String| module_is_in(&module, "sqlalchemy");
                    if !imported_path(at, base).is_some_and(theirs) && !self.outside.contains(base)
                    {
                        self.outside.push(base.clone());
                    }
                    continue;
                }
                BaseKind::Unreadable => {
                    self.refuse(format!("base `{base}` does not resolve to one class"));
                    continue;
                }
            };
            let key = (path, name);
            if let Some(known) = self.seen.get(&key) {
                is_a_model |= known;
                continue;
            }
            let Some((holder, parent)) = index
                .file(&key.0)
                .and_then(|holder| Some((holder, only_class(holder, &key.1)?)))
                .filter(|_| self.seen.len() < MOST_BASES)
            else {
                self.refuse(format!("base `{base}` does not resolve to one class"));
                continue;
            };
            let name = &parent.name;
            // A cycle of bases adds nothing.
            self.seen.insert(key.clone(), false);
            let derives = self.visit(holder, parent, index, trace);
            self.seen.insert(key, derives);
            is_a_model |= derives;
            if table_member(holder, parent).is_some() {
                self.refuse(format!("its base `{name}` says what a table is called"));
            } else if names_its_subclasses(holder, parent) {
                self.refuse(format!(
                    "its base `{name}` has an `__init_subclass__`, which may name the table"
                ));
            } else if derives && is_abstract(holder, parent) != Some(true) {
                self.refuse(format!(
                    "it inherits from the model `{name}`, and whether it shares that one's table \
                     is not read"
                ));
            }
        }
        is_a_model
    }
}

/// The one class of a file with this name, when nothing else in it has it.
pub(crate) fn only_class<'f>(file: &'f FileAnalysis, name: &str) -> Option<&'f Symbol> {
    let mut named = file
        .symbols
        .iter()
        .filter(|s| s.enclosing.is_none() && s.name == name);
    named
        .next()
        .filter(|only| only.kind == SymbolKind::Class && named.next().is_none())
}

/// Whether a class runs code of its own when it is subclassed, before the
/// library looks for a name.
pub(crate) fn names_its_subclasses(file: &FileAnalysis, class: &Symbol) -> bool {
    let mut own = class_bindings(file, class, "__init_subclass__");
    own.next().is_some()
}

/// Whether a class says it is abstract itself, which its subclasses do not
/// inherit. `None` when what it says is not `True` or `False`.
pub(crate) fn is_abstract(file: &FileAnalysis, class: &Symbol) -> Option<bool> {
    let mut says = class_bindings(file, class, "__abstract__");
    match (says.next(), says.next()) {
        (None, _) => Some(false),
        (Some(only), None) => only.value_bool,
        _ => None,
    }
}

/// The path a base is imported by: `sqlalchemy.orm.DeclarativeBase`.
pub(crate) fn imported_path(file: &FileAnalysis, base: &str) -> Option<String> {
    let names: Vec<String> = base.split('.').map(str::to_owned).collect();
    object_module(file, &names)
}

const UNREAD: &str = "is not a class this analysis can read";

/// Whether Flask-SQLAlchemy names the tables of models built on
/// `model_class`: `SQLAlchemy(model_class=Base)`.
///
/// It does when that derives from `DeclarativeBase` or the library's own
/// `Model`, and when it is a plain class. One that is declarative already, by
/// `declarative_base()`, it takes as it is.
pub(crate) fn on_a_model_class(
    index: Option<&ModuleIndex<'_>>,
    file: &FileAnalysis,
    model_class: &str,
) -> TableNames {
    let not_known = |why: &str| {
        TableNames::NotKnown(format!(
            "the `model_class` of the database object, `{model_class}`, {why}"
        ))
    };
    let Some(index) = index else {
        return not_known(UNREAD);
    };
    let mut outside: Vec<String> = Vec::new();
    let mut is_theirs = false;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut pending: Vec<(&FileAnalysis, String)> = vec![(file, model_class.to_owned())];
    while let Some((at, base)) = pending.pop() {
        let path = imported_path(at, &base).unwrap_or_default();
        if module_is_in(&path, "sqlalchemy") || module_is_in(&path, "flask_sqlalchemy") {
            is_theirs |= path.ends_with(".DeclarativeBase")
                || path.ends_with(".DeclarativeBaseNoMeta")
                || (path.starts_with("flask_") && path.ends_with(".Model"));
            continue;
        }
        let (path, name) = match classify_base(index, at, &base) {
            BaseKind::Project(path, name) => (path, name),
            BaseKind::External if base == "object" => continue,
            BaseKind::External => {
                outside.push(base);
                continue;
            }
            BaseKind::Unreadable => return not_known(UNREAD),
        };
        if !seen.insert((path.clone(), name.clone())) {
            continue;
        }
        let Some((holder, class)) = index
            .file(&path)
            .and_then(|holder| Some((holder, only_class(holder, &name)?)))
            // `@as_declarative()` makes it declarative already.
            .filter(|(_, class)| class.other_bases.is_empty() && class.decorators.is_empty())
        else {
            return not_known(UNREAD);
        };
        if table_member(holder, class).is_some() || names_its_subclasses(holder, class) {
            return not_known("says what a table is called");
        }
        pending.extend(class.bases.iter().map(|base| (holder, base.clone())));
    }
    // One that is not read may be declarative already.
    if is_theirs || outside.is_empty() {
        TableNames::AfterTheClass(outside)
    } else {
        not_known(UNREAD)
    }
}

/// Whether the objects of a class deriving from `SQLAlchemy` name tables as
/// that class's do: not known when it says itself how one is made or what its
/// `Model` is, or has another base, which may.
pub(crate) fn of_a_subclass(file: &FileAnalysis, class: &Symbol, names: &TableNames) -> TableNames {
    const DECIDES: [&str; 5] = [
        "__init__",
        "__new__",
        "Model",
        "make_declarative_base",
        "_make_declarative_base",
    ];
    let own = |name| class_bindings(file, class, name).next().is_some();
    let is_plain = class.bases.len() == 1 && class.other_bases.is_empty();
    match names {
        TableNames::AfterTheClass(_) if !is_plain || DECIDES.into_iter().any(own) => {
            TableNames::NotKnown(format!(
                "`{}` may give the database object a `Model` of its own",
                class.name
            ))
        }
        names => names.clone(),
    }
}

/// A class name as Flask-SQLAlchemy writes it: `BlogPost` is `blog_post`,
/// `HTTPServer` is `http_server` and `OAuth2Token` is `o_auth2_token`.
pub(crate) fn snake_case(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (at, letter) in letters.iter().enumerate() {
        let after_small =
            at > 0 && (letters[at - 1].is_ascii_lowercase() || letters[at - 1].is_ascii_digit());
        let before_small = at > 0 && letters.get(at + 1).is_some_and(char::is_ascii_lowercase);
        if letter.is_ascii_uppercase() && (after_small || before_small) {
            out.push('_');
        }
        out.extend(letter.to_lowercase());
    }
    out.trim_start_matches('_').to_owned()
}

#[cfg(test)]
mod tests {
    use super::snake_case;

    /// What the library's own expression makes of each.
    #[test]
    fn a_class_name_is_written_as_the_library_writes_it() {
        for (class, table) in [
            ("BlogPost", "blog_post"),
            ("User", "user"),
            ("HTTPServer", "http_server"),
            ("UserID", "user_id"),
            ("OAuth2Token", "o_auth2_token"),
            ("User2FA", "user2_fa"),
            ("_Draft", "draft"),
            ("Order_Line", "order__line"),
            ("lower", "lower"),
        ] {
            assert_eq!(snake_case(class), table, "{class}");
        }
    }
}
