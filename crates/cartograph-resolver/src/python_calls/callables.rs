//! What `Depends(…)` is given, followed to the function that runs (#318).
//!
//! `FastAPI` calls whatever object it is handed. A function runs itself, a
//! class its `__init__`, an instance the `__call__` of its class, and a factory,
//! `require_role("admin")`, has returned a function of its own. Each is followed
//! by binding, as the calls of [`super`] are, and refused when a name on the way
//! may mean something else.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_parser::depends::DependsCallable;
use cartograph_parser::model::{Callee, FileAnalysis, Span, Symbol, SymbolKind};

use super::{FileIndex, FunctionId, Indexes, Site, declared_by, is_scope, lines_contain};
use crate::dependencies::ResolutionContext;
use crate::imports::{ModuleIndex, PythonModule};
use crate::orm::{Ancestor, Linearized, checker_only, class_at, linearize};
use crate::urlconf::contains;

/// Library bases that define none of the methods looked for here.
const HARMLESS_BASES: [&str; 5] = [
    "abc.ABC",
    "typing.Generic",
    "typing.Protocol",
    "typing_extensions.Generic",
    "typing_extensions.Protocol",
];

/// The one thing at module level that a name stands for.
#[derive(Clone)]
pub(super) struct Declared<'a> {
    pub(super) file: &'a FileAnalysis,
    pub(super) symbol: &'a Symbol,
    /// How it was reached: `declared at app/deps.py:4`, and `via` which imports.
    how: String,
}

/// An object that `FastAPI` may be given to call.
#[derive(Clone)]
pub(super) struct Callable<'a> {
    /// What `dependency_overrides` knows it by. `None` for one made on the
    /// spot, which no other expression names.
    pub(super) known_by: Option<FunctionId>,
    /// The function that runs when it is called, when that is certain.
    pub(super) runs: Option<Runs<'a>>,
}

/// A function of the project, and how it was reached.
#[derive(Clone)]
pub(super) struct Runs<'a> {
    pub(super) file: &'a FileAnalysis,
    pub(super) symbol: &'a Symbol,
    pub(super) how: String,
}

/// What a call at module level or in a `Depends(…)` gives.
#[derive(Clone)]
enum Made<'a> {
    Instance(Declared<'a>),
    Function(Runs<'a>),
}

/// What is known of one file's symbols and calls by where they are.
#[derive(Default)]
struct Places<'a> {
    functions: HashMap<Span, &'a Symbol>,
    calls: HashMap<Span, &'a Callee>,
    handed_out: HashMap<Span, Span>,
}

/// Follows the names in `FastAPI`'s signatures. What a name means in a file is
/// worked out once; whether it means that where it is read, each time.
pub(super) struct Callables<'a, 'i> {
    pub(super) modules: &'i ModuleIndex<'a>,
    indexes: Indexes<'a>,
    places: HashMap<&'a str, Rc<Places<'a>>>,
    declared: HashMap<(&'a str, String), Option<Declared<'a>>>,
    named: HashMap<(&'a str, String), Option<Callable<'a>>>,
    /// Whether a module binds a name in one way.
    settled: HashMap<(&'a str, String), bool>,
    linearized: HashMap<Ancestor, Linearized>,
}

impl<'a, 'i> Callables<'a, 'i> {
    pub(super) fn new(modules: &'i ModuleIndex<'a>) -> Self {
        Self {
            modules,
            indexes: Indexes::default(),
            places: HashMap::new(),
            declared: HashMap::new(),
            named: HashMap::new(),
            settled: HashMap::new(),
            linearized: HashMap::new(),
        }
    }

    /// The object `written`, read at `site`, is. `class` is the one that
    /// `Depends()` leaves out, with where it is written.
    pub(super) fn callable(
        &mut self,
        (file, written, site): (&'a FileAnalysis, &'a DependsCallable, Site),
        class: Option<(&'a FileAnalysis, &'a str, Site)>,
    ) -> Option<Callable<'a>> {
        match written {
            DependsCallable::Annotation => {
                let (file, name, site) = class?;
                let is_class = self
                    .declared(file, name, site)
                    .is_some_and(|d| d.symbol.kind == SymbolKind::Class);
                is_class.then(|| self.named(file, name, site)).flatten()
            }
            DependsCallable::Name(name) => self.named(file, name, site),
            DependsCallable::Made { callee, attribute } => {
                let runs = match (self.made(file, callee, site)?, attribute) {
                    (Made::Function(function), None) => Some(function),
                    (Made::Function(_), Some(_)) => None,
                    (Made::Instance(class), method) => {
                        let method = method.as_deref().unwrap_or("__call__");
                        self.method(&class, method, Through::Instance)
                    }
                };
                Some(Callable {
                    known_by: None,
                    runs,
                })
            }
            DependsCallable::Unread => None,
        }
    }

    /// The function or method whose definition is at `span`.
    pub(super) fn function_at(&mut self, file: &'a FileAnalysis, span: Span) -> Option<&'a Symbol> {
        self.places(file).functions.get(&span).copied()
    }

    /// Whether the first name of `reference` comes from outside the project.
    pub(super) fn is_foreign(&mut self, file: &'a FileAnalysis, reference: &'a str) -> bool {
        let root = root_of(reference);
        let index = self.indexes.of(file);
        let mut imports = index.imports_of(root).peekable();
        imports.peek().is_some()
            && index.symbols_named(root).next().is_none()
            && imports.all(|import| {
                let module = self.modules.python_module(&import.specifier, &file.path);
                matches!(module, PythonModule::Outside)
            })
    }

    // ── Names ────────────────────────────────────────────────────────

    /// The declaration `reference`, read at `site`, names.
    pub(super) fn declared(
        &mut self,
        file: &'a FileAnalysis,
        reference: &str,
        site: Site,
    ) -> Option<Declared<'a>> {
        self.is_seen(file, reference, site)
            .then(|| self.declaration(file, reference))
            .flatten()
    }

    /// Whether the first name of `reference` means at `site` what the module
    /// binds it to, and the module binds it in one way.
    pub(super) fn is_seen(&mut self, file: &'a FileAnalysis, reference: &str, site: Site) -> bool {
        let root = root_of(reference);
        let key = (file.path.as_str(), root.to_owned());
        let settled = if let Some(settled) = self.settled.get(&key) {
            *settled
        } else {
            let settled = self.indexes.of(file).is_settled(self.modules, root);
            self.settled.insert(key, settled);
            settled
        };
        if !settled {
            return false;
        }
        let index = self.indexes.of(file);
        // The file's own spelling of the name, which lives as long as it does.
        let imported = index.imports.get_key_value(root).map(|(name, _)| *name);
        !index.is_bound_around(root, site)
            && !imported.is_some_and(|root| {
                index.import_unseen_or_disputed(self.modules, root, &callee_of(reference), site)
            })
    }

    /// The declaration `reference` names at the top level of `file`, when the
    /// module that has it binds the name once.
    fn declaration(&mut self, file: &'a FileAnalysis, reference: &str) -> Option<Declared<'a>> {
        let key = (file.path.as_str(), reference.to_owned());
        if let Some(known) = self.declared.get(&key) {
            return known.clone();
        }
        let callee = callee_of(reference);
        let found = declared_by(self.modules, &mut self.indexes, file, &callee, reference)
            .and_then(|(at, name, line, mut how)| {
                // The name may be read in one file for an endpoint in another.
                if at == file.path {
                    how = format!("declared at {at}:{line}");
                }
                let file = self.modules.file(&at)?;
                let symbol = self.indexes.of(file).only_declaration(&name)?;
                let mut otherwise = file.module_facts.bindings.iter();
                let once = !otherwise.any(|binding| binding.name == name)
                    && !checker_only(file, symbol.span);
                once.then_some(Declared { file, symbol, how })
            });
        self.declared.insert(key, found.clone());
        found
    }

    /// The object `reference`, read at `site`, names.
    fn named(
        &mut self,
        file: &'a FileAnalysis,
        reference: &str,
        site: Site,
    ) -> Option<Callable<'a>> {
        if !self.is_seen(file, reference, site) {
            return None;
        }
        let key = (file.path.as_str(), reference.to_owned());
        if let Some(known) = self.named.get(&key) {
            return known.clone();
        }
        let found = match self.declaration(file, reference) {
            Some(declared) => Some(self.object(&declared)),
            // `service.get`, `Service.count`: a method of what the rest names.
            None => reference
                .rsplit_once('.')
                .and_then(|(of, method)| self.method_of(file, of, method)),
        };
        self.named.insert(key, found.clone());
        found
    }

    fn object(&mut self, declared: &Declared<'a>) -> Callable<'a> {
        let Declared { file, symbol, how } = declared;
        let runs = match symbol.kind {
            SymbolKind::Function if symbol.decorators.is_empty() => Some(Runs {
                file,
                symbol,
                how: how.clone(),
            }),
            SymbolKind::Class => self.method(declared, "__init__", Through::Construction),
            SymbolKind::Variable => match self.held_by(declared) {
                Some(Made::Function(function)) => Some(function),
                Some(Made::Instance(class)) => self.method(&class, "__call__", Through::Instance),
                None => None,
            },
            _ => None,
        };
        Callable {
            known_by: Some((file.path.clone(), symbol.name.clone())),
            runs,
        }
    }

    fn method_of(
        &mut self,
        file: &'a FileAnalysis,
        of: &str,
        method: &str,
    ) -> Option<Callable<'a>> {
        let declared = self.declaration(file, of)?;
        let runs = match declared.symbol.kind {
            SymbolKind::Class => self.method(&declared, method, Through::Class),
            SymbolKind::Variable => match self.held_by(&declared)? {
                Made::Instance(class) => self.method(&class, method, Through::Instance),
                Made::Function(_) => None,
            },
            _ => return None,
        };
        let name = format!("{}.{method}", declared.symbol.name);
        Some(Callable {
            known_by: Some((declared.file.path.clone(), name)),
            runs,
        })
    }

    // ── What a call gives ────────────────────────────────────────────

    /// What the module gives a variable, when that is a call.
    fn held_by(&mut self, variable: &Declared<'a>) -> Option<Made<'a>> {
        let value = variable.symbol.value_span?;
        let callee = *self.places(variable.file).calls.get(&value)?;
        self.made(variable.file, &reference_of(callee), Site::of(value))
    }

    fn made(&mut self, file: &'a FileAnalysis, callee: &str, site: Site) -> Option<Made<'a>> {
        let declared = self.declared(file, callee, site)?;
        let Declared { file, symbol, how } = &declared;
        if !symbol.decorators.is_empty() {
            return None;
        }
        match symbol.kind {
            SymbolKind::Class => Some(Made::Instance(declared)),
            SymbolKind::Function => {
                let places = self.places(file);
                let inner = places.handed_out.get(&symbol.span)?;
                Some(Made::Function(Runs {
                    file,
                    symbol: places.functions.get(inner).copied()?,
                    how: format!("which `{}`, {how}, returns", symbol.name),
                }))
            }
            _ => None,
        }
    }

    // ── Methods ──────────────────────────────────────────────────────

    /// The function `name` of `class`, taken `through` it or an instance: its
    /// own, or the first one its ancestors define.
    fn method(&mut self, class: &Declared<'a>, name: &str, through: Through) -> Option<Runs<'a>> {
        let Declared { file, symbol, how } = class;
        if is_made_otherwise(file, symbol) {
            return None;
        }
        let runs = |file: &'a FileAnalysis, method: &'a Symbol, inherited: Option<&str>| {
            let from = inherited.map(|base| format!(", inherited from `{base}`"));
            let from = from.unwrap_or_default();
            Runs {
                file,
                symbol: method,
                how: format!("of the class {how}{from}"),
            }
        };
        match self.own(file, symbol, name) {
            Own::One(method) => {
                return through.takes(method).then(|| runs(file, method, None));
            }
            Own::Unclear => return None,
            Own::Absent => {}
        }
        // `linearize` leaves out a base that is no name, `Base[T]`.
        if !symbol.other_bases.is_empty() || symbol.bases.is_empty() {
            return None;
        }
        let line = symbol.span.start_line;
        let me = Ancestor::Class(file.path.clone(), symbol.name.clone(), line);
        let (order, assumed) = linearize(
            self.modules,
            file,
            symbol,
            &me,
            &mut Vec::new(),
            &mut ResolutionContext::new(),
            &mut self.linearized,
        )?;
        if !assumed.is_empty() {
            return None;
        }
        for ancestor in order.iter().skip(1) {
            let (path, base, line) = match ancestor {
                Ancestor::Class(path, base, line) => (path, base, *line),
                Ancestor::Opaque(base) if HARMLESS_BASES.contains(&base.as_str()) => continue,
                Ancestor::Opaque(_) => return None,
            };
            let holder = self.modules.file(path)?;
            let declared = class_at(holder, base, line)?;
            if is_made_otherwise(holder, declared) {
                return None;
            }
            match self.own(holder, declared, name) {
                Own::One(method) => {
                    return through
                        .takes(method)
                        .then(|| runs(holder, method, Some(base)));
                }
                Own::Absent if declared.other_bases.is_empty() => {}
                Own::Unclear | Own::Absent => return None,
            }
        }
        None
    }

    /// What the body of a class itself says of `name`. With a `__new__`, what
    /// calling the class gives is not known.
    fn own(&mut self, file: &'a FileAnalysis, class: &Symbol, name: &str) -> Own<'a> {
        let index = self.indexes.of(file);
        let of_the_class = |name: &str| {
            let named = index.symbols_named(name);
            named
                .filter(|s| s.container == Some(class.span))
                .collect::<Vec<_>>()
        };
        if !of_the_class("__new__").is_empty() {
            return Own::Unclear;
        }
        match of_the_class(name)[..] {
            [] if index.is_bound_in_the_body_of(class, name) => Own::Unclear,
            [] => Own::Absent,
            [only] if only.kind == SymbolKind::Method => Own::One(only),
            _ => Own::Unclear,
        }
    }

    fn places(&mut self, file: &'a FileAnalysis) -> Rc<Places<'a>> {
        let places = self.places.entry(&file.path).or_insert_with(|| {
            let functions = file.symbols.iter();
            Rc::new(Places {
                functions: functions
                    .filter(|s| is_scope(s) && s.kind != SymbolKind::Class)
                    .map(|s| (s.span, s))
                    .collect(),
                calls: file.calls.iter().map(|c| (c.span, &c.callee)).collect(),
                handed_out: file.depends.handed_out.iter().copied().collect(),
            })
        });
        Rc::clone(places)
    }
}

/// What a class body says of one name.
enum Own<'a> {
    Absent,
    One(&'a Symbol),
    Unclear,
}

/// What a method is taken from.
#[derive(Clone, Copy)]
enum Through {
    /// The class is called.
    Construction,
    Instance,
    /// `Service.count`: only a static or a class method needs no instance.
    Class,
}

impl Through {
    /// Whether calling what is taken runs the method as it is written.
    fn takes(self, method: &Symbol) -> bool {
        let bound = matches!(&method.decorators[..], [one]
            if matches!(one.as_str(), "staticmethod" | "classmethod"));
        match self {
            Self::Construction => method.decorators.is_empty(),
            Self::Instance => method.decorators.is_empty() || bound,
            Self::Class => bound,
        }
    }
}

/// Whether something else than the class decides what calling it gives.
fn is_made_otherwise(file: &FileAnalysis, class: &Symbol) -> bool {
    !class.decorators.is_empty() || file.depends.metaclasses.contains(&class.span)
}

fn root_of(reference: &str) -> &str {
    reference.split('.').next().unwrap_or(reference)
}

fn callee_of(reference: &str) -> Callee {
    match reference.rsplit_once('.') {
        Some((object, property)) => Callee::Member {
            object: object.split('.').map(str::to_owned).collect(),
            property: property.to_owned(),
        },
        None => Callee::Identifier {
            name: reference.to_owned(),
        },
    }
}

fn reference_of(callee: &Callee) -> String {
    match callee {
        Callee::Identifier { name } => name.clone(),
        Callee::Member { object, property } => format!("{}.{property}", object.join(".")),
    }
}

impl FileIndex<'_> {
    /// Whether the module binds `name` in one way, and says so in a form that is
    /// read: by one declaration, or by imports of the same thing.
    fn is_settled(&self, modules: &ModuleIndex<'_>, name: &str) -> bool {
        let mut otherwise = self.file.module_facts.bindings.iter();
        if self.has_star_import || otherwise.any(|binding| binding.name == name) {
            return false;
        }
        let of_the_module = self.symbols_named(name).filter(|s| s.enclosing.is_none());
        let declared = of_the_module.count();
        let targets: HashSet<String> = self
            .imports_of(name)
            .map(|import| super::import_target(modules, self.file, import, name))
            .collect();
        let runs = self
            .imports_of(name)
            .any(|import| !checker_only(self.file, import.span));
        match declared {
            0 => targets.len() == 1 && runs,
            1 => targets.is_empty(),
            _ => false,
        }
    }

    /// Whether a function or a class around `site` binds `name` for it.
    fn is_bound_around(&self, name: &str, site: Site) -> bool {
        let at = site.at;
        let around: Vec<_> = self
            .covering(at.start_line)
            .map(|(_, scope)| scope)
            .filter(|scope| contains(scope.span, at) && site.sees(scope))
            .collect();
        if around.is_empty() {
            return false;
        }
        if self.bound_in_an_enclosing_function(name, site) {
            return true;
        }
        let bindings = || {
            let bindings = self.dependency_bindings.get(name).into_iter().flatten();
            bindings.map(|&i| &self.file.depends.bindings[i])
        };
        // A class's names are seen in its body only, not in its methods.
        let directly_in = around
            .iter()
            .max_by_key(|s| (s.span.start_line, s.span.start_column));
        let in_the_class = directly_in.is_some_and(|scope| {
            scope.kind == SymbolKind::Class
                && (self
                    .symbols_named(name)
                    .any(|s| s.container == Some(scope.span))
                    || self.is_bound_in_the_body_of(scope, name))
        });
        in_the_class
            || around.iter().any(|scope| {
                scope.kind != SymbolKind::Class
                    && bindings().any(|b| {
                        b.function.as_deref() == Some(scope.name.as_str())
                            && lines_contain(scope.span, b.span)
                    })
            })
    }

    /// Whether the body of `class` binds `name` in a way that declares nothing.
    fn is_bound_in_the_body_of(&self, class: &Symbol, name: &str) -> bool {
        let indexes = self.dependency_bindings.get(name).into_iter().flatten();
        indexes
            .map(|&i| &self.file.depends.bindings[i])
            .chain(self.bindings_named(name))
            .any(|b| {
                b.class.as_deref() == Some(class.name.as_str()) && lines_contain(class.span, b.span)
            })
    }
}
