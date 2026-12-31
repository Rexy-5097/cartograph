//! What a router prefix that is no string literal says (#328).
//!
//! ```text
//! PREFIX = "/internal"
//! app.include_router(jobs, prefix=PREFIX)                 "/internal", proved
//! class Settings(BaseSettings):
//!     API_V1_STR: str = "/api/v1"
//! settings = Settings()
//! app.include_router(api, prefix=settings.API_V1_STR)     "/api/v1", a default
//! ```
//!
//! A name is followed to what it is bound to, as a router's name is, and what it
//! holds is put together from [`cartograph_parser::settings`]. A constant counts
//! when one statement binds it. A setting and an environment variable have a
//! value the code states and the deployment may change: that is a default, and
//! what is composed from it says so ([`PrefixDefault`]). Neither the environment
//! nor an env file is ever read.
//!
//! Whatever may give a setting another value in the code itself makes it
//! doubtful: an assignment to it, a validator on it, a constructor that sets it.
//! Its default is then only good enough for a candidate.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_core::prefix_default::{DefaultKind, PrefixDefault};
use cartograph_parser::model::{FileAnalysis, Import, Span, StringFact, Symbol, SymbolKind};
use cartograph_parser::settings::{
    AttributeWrite, EnvironmentRead, FieldDefault, ObjectCall, ReadRoot, SettingClass,
    SettingField, StatedValue, TextExpression, TextPart, ValueRead,
};

use super::{Bound, MAX_VALUE_HOPS, Names, PythonModule, RouterBinding, contains, is_class, start};
use crate::dispatch::is_named_as_a_test;
use crate::evaluator::Scope;
use crate::imports::import_binds;

/// How many names are looked up for one prefix. A name may stand in a text many
/// times, and what it holds may name others as often.
const MAX_STEPS: usize = 500;

/// A prefix that is known, or that none is given.
#[derive(Clone, Copy, Default)]
pub(super) struct Given<'s> {
    pub(super) text: Option<&'s str>,
    /// The defaults that text rests on.
    pub(super) rests_on: &'s [PrefixDefault],
}

impl<'s> Given<'s> {
    /// The text, empty when none is given.
    pub(super) fn text(self) -> &'s str {
        self.text.unwrap_or_default()
    }
}

/// Adds the defaults of `more` that are not in `all` yet.
pub(super) fn add_defaults(all: &mut Vec<PrefixDefault>, more: &[PrefixDefault]) {
    for default in more {
        if !all.contains(default) {
            all.push(default.clone());
        }
    }
}

/// The prefix a router or a mount is given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Stated {
    /// What it is. `None` when none is given or it is not known.
    text: Option<String>,
    /// The defaults that text rests on.
    rests_on: Vec<PrefixDefault>,
    /// Why it is not known, as the end of a sentence. With a text, that is the
    /// one a default gives that may not hold.
    unread: Option<String>,
    /// Whether it is written as something else than a literal.
    pub(super) written: bool,
}

impl Stated {
    /// The prefix and the defaults it rests on, or why it is not known.
    /// `trusting` takes a doubtful default for what it is.
    pub(super) fn read(&self, trusting: bool) -> Result<Given<'_>, &str> {
        match self.unread.as_deref() {
            Some(why) if !trusting || self.text.is_none() => Err(why),
            _ => Ok(Given {
                text: self.text.as_deref(),
                rests_on: &self.rests_on,
            }),
        }
    }

    /// Whether it is none, or an empty text that nothing can change.
    pub(super) fn adds_nothing(&self) -> bool {
        self.text.as_deref().unwrap_or_default().is_empty()
            && self.unread.is_none()
            && self.rests_on.is_empty()
    }

    /// Whether one is given, an empty one too.
    pub(super) fn is_given(&self) -> bool {
        self.text.is_some() || self.unread.is_some()
    }

    /// One that is not the same each time the router is built.
    pub(super) fn that_differs() -> Self {
        Self {
            written: true,
            ..Self::unknown("that is not the same each time it is built".to_owned())
        }
    }

    fn unknown(why: String) -> Self {
        Self {
            unread: Some(why),
            ..Self::default()
        }
    }

    /// A path without the slashes at its end, as a mount and a namespace take
    /// it.
    pub(super) fn trimmed(mut self) -> Self {
        if let Some(text) = &mut self.text {
            text.truncate(text.trim_end_matches('/').len());
        }
        self
    }

    /// One that must be a path: an empty text is another thing there.
    pub(super) fn or_unknown_if_empty(self) -> Self {
        if self.text.as_deref() == Some("") {
            return Self {
                written: self.written,
                ..Self::unknown("that is empty".to_owned())
            };
        }
        self
    }
}

/// Text, and how sure it is.
#[derive(Debug, Clone, Default)]
struct Reading {
    text: String,
    rests_on: Vec<PrefixDefault>,
    /// Why a default in it may not hold.
    doubt: Option<String>,
}

impl Reading {
    fn proved(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            ..Self::default()
        }
    }

    fn push(&mut self, more: Self) {
        self.text.push_str(&more.text);
        add_defaults(&mut self.rests_on, &more.rests_on);
        self.doubt = self.doubt.take().or(more.doubt);
    }
}

/// A class of the project, and the file that declares it.
type Class<'a> = (&'a FileAnalysis, &'a Symbol);

/// What a name or an attribute holds.
enum Held<'a> {
    Text(Reading),
    /// A member of an enumeration whose value is text.
    Member(Reading, MemberIs),
    Object(Thing<'a>),
}

/// What a member of an enumeration is beside that, which decides where it stands
/// for its value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MemberIs {
    /// Not text: `class Prefix(Enum)`.
    Plain,
    /// Text, but an f-string writes `Prefix.API`: `class Prefix(str, Enum)`.
    Str,
    /// Text everywhere: `class Prefix(StrEnum)`.
    StrEnum,
}

/// Something that has attributes.
struct Thing<'a> {
    what: What<'a>,
    /// Why it may be another one.
    doubt: Option<String>,
}

enum What<'a> {
    Class(Class<'a>),
    /// What calling a class makes, with that call when it is given anything.
    Instance(Class<'a>, Option<(&'a FileAnalysis, &'a ObjectCall)>),
    /// `types.SimpleNamespace(API="/api")`.
    Namespace(&'a FileAnalysis, &'a ObjectCall),
}

/// Where something is read.
#[derive(Clone, Copy)]
struct Place<'a> {
    file: &'a FileAnalysis,
    at: Span,
    hops: usize,
    /// Whether an assignment from elsewhere counts. Not when what an assignment
    /// is on is looked up: the two would ask each other.
    heeds_writes: bool,
}

impl<'a> Place<'a> {
    fn new(file: &'a FileAnalysis, at: Span) -> Self {
        Self {
            file,
            at,
            hops: 0,
            heeds_writes: true,
        }
    }

    fn within(self, file: &'a FileAnalysis, at: Span) -> Self {
        Self {
            file,
            at,
            hops: self.hops + 1,
            ..self
        }
    }
}

/// What is read, or why it is not. An empty reason is for what is no name at
/// all.
type Read<T> = Result<T, String>;

/// The names one module binds.
pub(super) struct ModuleValues<'a> {
    /// The string literals of the variables that have one.
    literals: HashMap<&'a str, &'a str>,
    /// The variables that only one statement can bind.
    once: HashSet<&'a str>,
}

/// Every attribute that is set in the application's code, by its name.
#[derive(Default)]
pub(super) struct Writes<'a> {
    named: HashMap<&'a str, Vec<(&'a FileAnalysis, &'a AttributeWrite)>>,
    /// Those whose name is not written: `setattr(settings, name, value)`.
    any: Vec<(&'a FileAnalysis, &'a AttributeWrite)>,
    /// The environment variables that are set, `os.environ["API"] = "/v2"`.
    environment: Vec<(&'a FileAnalysis, &'a (String, Span))>,
}

/// What was asked of a class's attributes already, by the class and the name.
pub(super) type Doubts<'a> = HashMap<(&'a str, Span, String), Option<String>>;

/// The line of a statement in a class, as a place in the class.
fn on_line(line: u32) -> Span {
    Span {
        start_line: line,
        start_column: 1,
        end_line: line,
        end_column: 1,
    }
}

fn first(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// What the class `symbol` says of its attributes.
fn facts_of((file, symbol): Class<'_>) -> Read<&SettingClass> {
    let mut classes = file.setting_facts.classes.iter();
    classes
        .find(|class| class.span == symbol.span)
        .ok_or_else(|| format!("the class `{}` is not read", symbol.name))
}

/// The one symbol of the module that gives `name` a value. `name: str` gives
/// it none.
fn declared_once<'a>(file: &'a FileAnalysis, name: &str) -> Read<&'a Symbol> {
    let mut symbols = file.symbols.iter().filter(|s| {
        s.name == name
            && s.enclosing.is_none()
            && (s.kind != SymbolKind::Variable || s.value_span.is_some())
    });
    match (symbols.next(), symbols.next()) {
        (Some(only), None) => Ok(only),
        (None, _) => Err(format!("{name} is given no value")),
        _ => Err(format!("{name} is given more than one value")),
    }
}

fn is_simple_namespace(file: &FileAnalysis, callee: &str) -> bool {
    super::own_name(file, callee) == "SimpleNamespace" && super::is_from(file, callee, &["types"])
}

/// Refuses a class whose attributes something else than its body decides.
fn is_a_plain_class(class: Class<'_>) -> Read<()> {
    let (_, symbol) = class;
    let is_known = |decorator: &String| matches!(last(decorator), "dataclass" | "final" | "unique");
    let hooks = ["__new__", "__getattribute__"];
    let facts = facts_of(class)?;
    if !symbol.decorators.iter().all(is_known)
        || !symbol.other_bases.is_empty()
        || facts.others.iter().any(|o| hooks.contains(&o.as_str()))
    {
        return Err(format!("the class `{}` is not read", symbol.name));
    }
    Ok(())
}

/// Whether the environment may give the attributes of a class their values.
fn is_a_setting(lineage: &[Class<'_>]) -> bool {
    let mut bases = lineage.iter().flat_map(|(_, class)| &class.bases);
    bases.any(|base| last(base) == "BaseSettings")
}

/// How a member of `class` stands for its value, when it is an enumeration's.
fn enumeration((file, symbol): Class<'_>) -> Option<MemberIs> {
    let from_enum = |base: &str| {
        file.imports
            .iter()
            .any(|import| import.specifier == "enum" && import_binds(import, first(base)))
    };
    let mut is = None;
    for base in &symbol.bases {
        match last(base) {
            "StrEnum" if from_enum(base) => return Some(MemberIs::StrEnum),
            "Enum" if from_enum(base) => is = is.or(Some(MemberIs::Plain)),
            _ => {}
        }
    }
    let is_text = symbol.bases.iter().any(|base| base == "str");
    is.map(|is| if is_text { MemberIs::Str } else { is })
}

impl<'a> Names<'a> {
    /// The prefix written as `literal`, or as `expression` when it is no
    /// literal, at `at`.
    pub(super) fn stated(
        &self,
        file: &'a FileAnalysis,
        literal: Option<&String>,
        unresolved: bool,
        expression: Option<&TextExpression>,
        at: Span,
    ) -> Stated {
        if !unresolved {
            return Stated {
                text: literal.cloned(),
                ..Stated::default()
            };
        }
        let not_a_literal = || "that is not a string literal".to_owned();
        let Some(expression) = expression else {
            return Stated {
                written: true,
                ..Stated::unknown(not_a_literal())
            };
        };
        self.steps.set(0);
        let read = self.text(expression, Place::new(file, at));
        let read = read.and_then(|text| {
            // What a deployment may change is not checked by it being served.
            let is_path = text.text.is_empty()
                || (text.text.starts_with('/') && !text.text.starts_with("//"));
            match text.rests_on.first() {
                Some(default) if !is_path => {
                    Err(format!("the default of {} is no path", default.setting))
                }
                _ => Ok(text),
            }
        });
        let stated = match read {
            Ok(text) => Stated {
                text: Some(text.text),
                unread: text.doubt.map(|why| format!("that is not known: {why}")),
                rests_on: text.rests_on,
                written: true,
            },
            Err(why) if why.is_empty() => Stated::unknown(not_a_literal()),
            Err(why) => Stated::unknown(format!("that is not known: {why}")),
        };
        Stated {
            written: true,
            ..stated
        }
    }

    /// The text of `expression`.
    fn text(&self, expression: &TextExpression, place: Place<'a>) -> Read<Reading> {
        let mut whole = Reading::default();
        for part in &expression.parts {
            whole.push(match part {
                TextPart::Text(text) => Reading::proved(text),
                TextPart::Environment(read) => self.environment(read, place)?,
                TextPart::Read(read) => match self.held(read, place)? {
                    Held::Text(text) | Held::Member(text, MemberIs::StrEnum) => text,
                    Held::Member(text, MemberIs::Str) if !read.formatted => text,
                    Held::Member(..) | Held::Object(_) => {
                        return Err(format!("{} is no text", read.written()));
                    }
                },
                TextPart::Unread => return Err(String::new()),
            });
        }
        Ok(whole)
    }

    /// `os.getenv("API_PREFIX", "/api")`: the default, never the variable.
    fn environment(&self, read: &EnvironmentRead, place: Place<'a>) -> Read<Reading> {
        if !self.is_of_os(&read.function, place) {
            return Err(format!("`{}` is not read", read.function));
        }
        let variable = &read.variable;
        let Some(default) = &read.default else {
            return Err(format!(
                "the environment variable {variable} has no default"
            ));
        };
        Ok(Reading {
            text: default.clone(),
            rests_on: vec![PrefixDefault {
                setting: variable.clone(),
                value: default.clone(),
                file: place.file.path.clone(),
                line: place.at.start_line,
                kind: DefaultKind::EnvironmentVariable,
            }],
            doubt: self.set_in_environment(&|set| set == variable),
        })
    }

    /// Whether `function` is `os.getenv` or `os.environ.get`, by whatever name.
    fn is_of_os(&self, function: &str, place: Place<'a>) -> bool {
        let root = first(function);
        let rest = &function[root.len()..];
        let mut imports = place.file.imports.iter().filter(|i| import_binds(i, root));
        let (Some(import), None) = (imports.next(), imports.next()) else {
            return false;
        };
        if import.specifier != "os" {
            return false;
        }
        let named = import
            .named
            .iter()
            .find(|n| n.local.as_deref().unwrap_or(&n.imported) == root);
        // What a parameter of that name is, is not known.
        let (whole, bound) = match named {
            Some(named) => (format!("os.{}{rest}", named.imported), root.to_owned()),
            None => (format!("os{rest}"), format!("{root}.getenv")),
        };
        matches!(whole.as_str(), "os.getenv" | "os.environ.get")
            && matches!(self.bind(place.file, &bound, place.at), Bound::External)
    }

    /// What `read` holds.
    fn held(&self, read: &ValueRead, place: Place<'a>) -> Read<Held<'a>> {
        self.steps.set(self.steps.get() + 1);
        if place.hops > MAX_VALUE_HOPS || self.steps.get() > MAX_STEPS {
            return Err(format!(
                "{} is defined through more names than are followed",
                read.written()
            ));
        }
        let attributes = read.attributes.as_slice();
        let (mut held, taken) = match &read.root {
            ReadRoot::Call(callee) => (self.made(callee, None, place)?, 0),
            ReadRoot::Name(name) => self.named(name, attributes, place)?,
        };
        let mut written = ValueRead {
            root: read.root.clone(),
            attributes: attributes[..taken].to_vec(),
            formatted: false,
        };
        for attribute in &attributes[taken..] {
            written.attributes.push(attribute.clone());
            held = self.attribute(held, attribute, &written.written(), place)?;
        }
        Ok(held)
    }

    /// What `name` holds, or what a module it leads to binds the first of
    /// `attributes` to: `config.API` when `config` is a module. How many of them
    /// were used is told with it.
    fn named(
        &self,
        name: &str,
        attributes: &[String],
        place: Place<'a>,
    ) -> Read<(Held<'a>, usize)> {
        if let Some(sibling) = self.sibling(name, place)? {
            return Ok((sibling, 0));
        }
        let Place { file, at, .. } = place;
        let mut dotted = name.to_owned();
        for used in 0..=attributes.len() {
            if used > 0 {
                dotted.push('.');
                dotted.push_str(&attributes[used - 1]);
            }
            match self.bind(file, &dotted, at) {
                Bound::Local(_, binding) => {
                    return Ok((self.local(name, binding, place)?, used));
                }
                Bound::Module(module, declared_as) => {
                    self.is_handed_on(file, &dotted)?;
                    return Ok((self.value_of(module, &declared_as, place)?, used));
                }
                Bound::OneOf(_) => {
                    return Err(format!(
                        "the import of {name} matches more than one file in this project"
                    ));
                }
                Bound::Router(_) => return Err(format!("{dotted} is a router")),
                Bound::External | Bound::Unknown | Bound::Unbound => {}
            }
        }
        Err(format!("it cannot be told what {name} is"))
    }

    /// The value of a name that one statement of a function binds.
    fn local(
        &self,
        name: &str,
        binding: Option<&'a RouterBinding>,
        place: Place<'a>,
    ) -> Read<Held<'a>> {
        let not_read = || format!("what the function gives {name} is not read");
        let binding = binding.ok_or_else(not_read)?;
        let mut assigned = place.file.setting_facts.assigned.iter();
        let (at, value) = assigned
            .find(|(at, _)| start(*at) == start(binding.span))
            .ok_or_else(not_read)?;
        self.given_value(value, place.within(place.file, *at))
    }

    /// What the body of the class around `place` binds `name` to: a class body
    /// sees its own names, and the functions in it do not.
    fn sibling(&self, name: &str, place: Place<'a>) -> Read<Option<Held<'a>>> {
        let Some(class) = self.class_of(place.file, place.at) else {
            return Ok(None);
        };
        let function = self.function_of(place.file, place.at);
        if function.is_some_and(|function| !contains(function, class)) {
            return Ok(None);
        }
        let mut symbols = place.file.symbols.iter();
        let Some(symbol) = symbols.find(|s| is_class(s.kind) && s.span == class) else {
            return Ok(None);
        };
        let facts = facts_of((place.file, symbol))?;
        // Its own name in its own line is the module's: `API = API + "/v1"`.
        let mut fields = facts.fields.iter();
        let field = fields.find(|field| field.name == name && field.line != place.at.start_line);
        if facts.others.iter().any(|other| other == name) {
            return Err(format!("{name} may be given another value in its class"));
        }
        let Some(field) = field else {
            return Ok(None);
        };
        match &field.default {
            FieldDefault::Stated(value) => self
                .given_value(value, place.within(place.file, on_line(field.line)))
                .map(Some),
            _ => Err(format!("what its class gives {name} is not read")),
        }
    }

    /// Refuses a name that a later statement of the module, or another import,
    /// may bind again, and one that only a star import can bring in.
    fn is_bound_by_one_statement(&self, file: &FileAnalysis, name: &str) -> Read<()> {
        let mut rebinds = file.module_facts.bindings.iter();
        if rebinds.any(|b| b.name == name) {
            return Err(format!("{name} is given more than one value"));
        }
        let is_of_module = |import: &&Import| self.function_of(file, import.span).is_none();
        let mut imports = file.imports.iter().filter(|i| import_binds(i, name));
        let symbols = file.symbols.iter();
        let mut declared = symbols.filter(|s| s.name == name && s.enclosing.is_none());
        let bound_at = imports.clone().filter(is_of_module).map(|i| i.span);
        let bound_at = bound_at.chain(declared.clone().map(|symbol| symbol.span));
        if let Some(line) = bound_at.map(|at| at.start_line).max() {
            if self.modules.may_be_star_bound_after(file, name, line) {
                return Err(format!("{name} may be given another value"));
            }
        }
        let is_declared = declared.next().is_some();
        if is_declared && imports.clone().any(|import| is_of_module(&import)) {
            return Err(format!("{name} is given more than one value"));
        }
        let Some(first) = imports.next() else {
            return if is_declared {
                Ok(())
            } else {
                Err(format!("{name} comes from a star import"))
            };
        };
        let may_not_run = |import: &Import| import.span.start_column != 1 && is_of_module(&import);
        if may_not_run(first) || imports.any(may_not_run) {
            return Err(format!("the import of {name} may not run"));
        }
        Ok(())
    }

    /// Refuses `dotted`, a name or an attribute of a module, when `file` or a
    /// module that hands it on may bind it again:
    /// `from .config import PREFIX`, then `from .local import *`.
    fn is_handed_on(&self, file: &'a FileAnalysis, dotted: &str) -> Read<()> {
        self.is_bound_by_one_statement(file, first(dotted))?;
        let (mut file, mut name) = match dotted.rsplit_once('.') {
            None => (file, dotted),
            Some((module, attribute)) => match self.module_with(file, module, attribute, 0) {
                Ok(module) => (module, attribute),
                Err(_) => return Ok(()),
            },
        };
        let mut handed_on;
        for _ in 0..=MAX_VALUE_HOPS {
            // One that only a star import brings is followed, or refused, by the
            // module index.
            let mut imports = file.imports.iter();
            let Some(import) =
                imports.find(|i| import_binds(i, name) && self.function_of(file, i.span).is_none())
            else {
                break;
            };
            self.is_bound_by_one_statement(file, name)?;
            let mut named = import.named.iter();
            let named = named.find(|n| n.local.as_ref().unwrap_or(&n.imported) == name);
            let module = match self.modules.python_module(&import.specifier, &file.path) {
                PythonModule::File(path) => self.modules.file(&path),
                _ => None,
            };
            let (Some(named), Some(module)) = (named, module) else {
                break;
            };
            handed_on = named.imported.clone();
            (file, name) = (module, handed_on.as_str());
        }
        Ok(())
    }

    /// What the module `file` binds `name` to.
    fn value_of(&self, file: &'a FileAnalysis, name: &str, place: Place<'a>) -> Read<Held<'a>> {
        let symbol = declared_once(file, name)?;
        match symbol.kind {
            SymbolKind::Class => {
                is_a_plain_class((file, symbol))?;
                return Ok(Held::Object(Thing {
                    what: What::Class((file, symbol)),
                    doubt: None,
                }));
            }
            SymbolKind::Variable => {}
            _ => return Err(format!("{name} is no value")),
        }
        if place.heeds_writes {
            if let Some(why) = self.set_from_outside(file, name) {
                return Err(why);
            }
        }
        self.is_bound_by_one_statement(file, name)?;
        let values = self.values_of(file);
        if !values.once.contains(name) {
            return Err(format!("{name} may be given another value"));
        }
        if let Some(text) = values.literals.get(name) {
            return Ok(Held::Text(Reading::proved(text)));
        }
        let mut assigned = file.setting_facts.assigned.iter();
        let (at, value) = assigned
            .find(|(at, _)| start(*at) == start(symbol.span))
            .ok_or_else(|| format!("the value of {name} is not read"))?;
        self.given_value(value, place.within(file, *at))
    }

    fn values_of(&self, file: &'a FileAnalysis) -> Rc<ModuleValues<'a>> {
        if let Some(known) = self.module_values.borrow().get(file.path.as_str()) {
            return Rc::clone(known);
        }
        let scope = Scope::from_analysis(file);
        let literals: HashMap<Span, &str> = file
            .strings
            .iter()
            .filter_map(|fact| match fact {
                StringFact::Literal { value, span } => Some((*span, value.as_str())),
                _ => None,
            })
            .collect();
        let rebound: HashSet<&str> = file
            .name_bindings
            .iter()
            .filter(|b| b.function.is_none() && b.class.is_none())
            .map(|b| b.name.as_str())
            .collect();
        let variables = file.symbols.iter().filter(|s| {
            s.kind == SymbolKind::Variable && s.enclosing.is_none() && s.value_span.is_some()
        });
        let mut values = ModuleValues {
            literals: HashMap::new(),
            once: HashSet::new(),
        };
        for variable in variables {
            let name = variable.name.as_str();
            // Further in than the first column is under an `if` or a `try`.
            if variable.span.start_column == 1
                && scope.is_bound_once(name)
                && !rebound.contains(name)
            {
                values.once.insert(name);
            }
            let literal = variable.value_span.and_then(|at| literals.get(&at));
            values.literals.extend(literal.map(|text| (name, *text)));
        }
        let values = Rc::new(values);
        self.module_values
            .borrow_mut()
            .insert(&file.path, Rc::clone(&values));
        values
    }

    /// What a statement gives a name.
    fn given_value(&self, value: &'a StatedValue, place: Place<'a>) -> Read<Held<'a>> {
        match value {
            StatedValue::Object(call) => self.made(&call.callee, Some(call), place),
            // `settings = other`: an object as well as text.
            StatedValue::Text(text) => match text.parts.as_slice() {
                [TextPart::Read(read)] => self.held(read, place.within(place.file, place.at)),
                _ => self
                    .text(text, place.within(place.file, place.at))
                    .map(Held::Text),
            },
        }
    }

    /// What calling `callee` gives. `call` is that call, when it may be given
    /// anything.
    fn made(&self, callee: &str, call: Option<&'a ObjectCall>, place: Place<'a>) -> Read<Held<'a>> {
        let given = call.filter(|call| call.others || !call.keywords.is_empty());
        let (file, name) = match self.bind(place.file, callee, place.at) {
            Bound::Module(file, name) => (file, name),
            Bound::External => {
                let namespace = given.filter(|_| is_simple_namespace(place.file, callee));
                return namespace.map_or_else(
                    || Err(format!("`{callee}` is not a part of this project")),
                    |call| {
                        Ok(Held::Object(Thing {
                            what: What::Namespace(place.file, call),
                            doubt: None,
                        }))
                    },
                );
            }
            _ => return Err(format!("what `{callee}` gives is not read")),
        };
        self.is_handed_on(place.file, callee)?;
        let symbol = declared_once(file, &name)?;
        match symbol.kind {
            SymbolKind::Class => {
                is_a_plain_class((file, symbol))?;
                Ok(Held::Object(Thing {
                    what: What::Instance((file, symbol), given.map(|call| (place.file, call))),
                    doubt: None,
                }))
            }
            SymbolKind::Function => {
                let is_plain = !symbol.is_async
                    && given.is_none()
                    && symbol
                        .decorators
                        .iter()
                        .all(|d| matches!(last(d), "lru_cache" | "cache"));
                let mut returned = file.setting_facts.returned.iter();
                returned
                    .find(|(at, _)| *at == symbol.span)
                    .filter(|_| is_plain)
                    .ok_or_else(|| format!("what `{name}` returns is not read"))
                    .and_then(|(_, value)| self.given_value(value, place.within(file, symbol.span)))
            }
            _ => Err(format!("what `{callee}` gives is not read")),
        }
    }

    /// The classes of the project that `class` derives from.
    fn bases(&self, class: Class<'a>) -> Read<Vec<Class<'a>>> {
        let (file, symbol) = class;
        let mut bases = Vec::new();
        for base in &symbol.bases {
            match self.bind(file, base, symbol.span) {
                Bound::Module(module, name) => {
                    let base = (module, declared_once(module, &name)?);
                    is_a_plain_class(base)?;
                    bases.push(base);
                }
                Bound::External | Bound::Unbound
                    if matches!(last(base), "BaseSettings" | "BaseModel" | "object") => {}
                _ => {
                    return Err(format!(
                        "the class `{}` derives from `{base}`, which is not read",
                        symbol.name
                    ));
                }
            }
        }
        Ok(bases)
    }

    /// `class` and every class of the project it derives from.
    fn lineage(&self, class: Class<'a>) -> Read<Vec<Class<'a>>> {
        let mut found = vec![class];
        let mut next = 0;
        while let Some(&class) = found.get(next) {
            next += 1;
            for base in self.bases(class)? {
                if !found.iter().any(|(_, known)| std::ptr::eq(*known, base.1)) {
                    found.push(base);
                }
            }
        }
        Ok(found)
    }

    /// What states the attribute `name` of `class`: its own body, or that of the
    /// one class above it that does. `None` when none does.
    fn stated_by(
        &self,
        class: Class<'a>,
        name: &str,
    ) -> Read<Option<(Class<'a>, &'a SettingField)>> {
        let mut found: Option<(Class<'a>, &SettingField)> = None;
        let mut waiting = vec![class];
        let mut seen: Vec<*const Symbol> = Vec::new();
        while let Some(class) = waiting.pop() {
            if seen.contains(&std::ptr::from_ref(class.1)) {
                continue;
            }
            seen.push(class.1);
            let facts = facts_of(class)?;
            if facts.others.iter().any(|other| other == name) {
                return Err(format!(
                    "the class `{}` works {name} out, or gives it more than one value",
                    class.1.name
                ));
            }
            let Some(field) = facts.fields.iter().find(|field| field.name == name) else {
                waiting.extend(self.bases(class)?);
                continue;
            };
            if found.is_some() {
                return Err(format!("two classes give {name} a value"));
            }
            found = Some((class, field));
        }
        Ok(found)
    }

    /// The attribute `name` of `held`, `written` where it is read.
    fn attribute(
        &self,
        held: Held<'a>,
        name: &str,
        written: &str,
        place: Place<'a>,
    ) -> Read<Held<'a>> {
        let thing = match held {
            Held::Member(text, _) if name == "value" => return Ok(Held::Text(text)),
            Held::Member(..) | Held::Text(_) => return Err(format!("{written} is not read")),
            Held::Object(thing) => thing,
        };
        let (class, call) = match thing.what {
            What::Class(class) => match enumeration(class) {
                Some(is) => return self.member(class, name, is, written, place),
                None => (class, None),
            },
            What::Instance(class, call) => (class, call),
            What::Namespace(file, call) => {
                return self.of_a_namespace(file, call, name, written, place);
            }
        };
        let (stater, field) = self
            .stated_by(class, name)?
            .ok_or_else(|| format!("no class states {written}"))?;
        let given = match call {
            Some((file, call)) => self
                .argument_of(class, call, name)?
                .map(|v| (file, call, v)),
            None => None,
        };
        let doubt = thing.doubt.or_else(|| {
            let alias = given.is_some() && field.has_alias;
            alias
                .then(|| format!("{written} is given its value under another name"))
                .or_else(|| self.doubt(class, field, place))
        });
        let (value, file, line, kind) = if let Some((file, call, value)) = given {
            let text = self.text(value, place.within(file, on_line(call.line)))?;
            (Held::Text(text), file, call.line, DefaultKind::Argument)
        } else {
            let FieldDefault::Stated(value) = &field.default else {
                return Err(match field.default {
                    FieldDefault::Absent => format!("{written} has no default"),
                    _ => format!("the default of {written} is not read"),
                });
            };
            let at = on_line(field.line);
            let kind = if is_a_setting(&self.lineage(class)?) {
                DefaultKind::Setting
            } else {
                DefaultKind::Attribute
            };
            let value = self.given_value(value, place.within(stater.0, at))?;
            (value, stater.0, field.line, kind)
        };
        // One default, however many the text of it rests on.
        let resting = |text: Reading| {
            let from_environment = |default: &PrefixDefault| {
                matches!(
                    default.kind,
                    DefaultKind::EnvironmentVariable | DefaultKind::Setting
                )
            };
            let kind = if text.rests_on.iter().any(from_environment) {
                DefaultKind::Setting
            } else {
                kind
            };
            Reading {
                rests_on: vec![PrefixDefault {
                    setting: written.to_owned(),
                    value: text.text.clone(),
                    file: file.path.clone(),
                    line,
                    kind,
                }],
                text: text.text,
                doubt: doubt.clone().or(text.doubt),
            }
        };
        Ok(match value {
            Held::Object(inner) => Held::Object(Thing {
                doubt: doubt.clone().or(inner.doubt),
                ..inner
            }),
            Held::Member(text, is) => Held::Member(resting(text), is),
            Held::Text(text) => Held::Text(resting(text)),
        })
    }

    /// `Prefix.API`, a member of an enumeration, which nothing can change.
    fn member(
        &self,
        class: Class<'a>,
        name: &str,
        is: MemberIs,
        written: &str,
        place: Place<'a>,
    ) -> Read<Held<'a>> {
        let facts = facts_of(class)?;
        let decided_elsewhere = |other: &String| {
            other == name
                || matches!(
                    other.as_str(),
                    "value" | "_value_" | "__init__" | "__str__" | "__format__"
                )
        };
        let not_read = || format!("the value of {written} is not read");
        if facts.others.iter().any(decided_elsewhere) {
            return Err(not_read());
        }
        let field = facts.fields.iter().find(|field| field.name == name);
        let Some(FieldDefault::Stated(value @ StatedValue::Text(_))) =
            field.map(|field| &field.default)
        else {
            return Err(not_read());
        };
        let line = field.map_or(class.1.span.start_line, |field| field.line);
        match self.given_value(value, place.within(class.0, on_line(line)))? {
            Held::Text(text) => Ok(Held::Member(text, is)),
            _ => Err(not_read()),
        }
    }

    /// The text the call that makes an object of `class` gives its field `name`.
    fn argument_of(
        &self,
        class: Class<'a>,
        call: &'a ObjectCall,
        name: &str,
    ) -> Read<Option<&'a TextExpression>> {
        let unread = || format!("what `{}(…)` is given is not read", call.callee);
        if call.others {
            return Err(unread());
        }
        let mut given = None;
        for (keyword, value) in &call.keywords {
            if keyword == name {
                given = Some(value.as_ref().ok_or_else(unread)?);
            } else if !keyword.starts_with('_') && self.stated_by(class, keyword)?.is_none() {
                // An alias, or what a constructor makes something of.
                return Err(unread());
            }
        }
        Ok(given)
    }

    fn of_a_namespace(
        &self,
        file: &'a FileAnalysis,
        call: &'a ObjectCall,
        name: &str,
        written: &str,
        place: Place<'a>,
    ) -> Read<Held<'a>> {
        let mut keywords = call.keywords.iter();
        let value = keywords
            .find(|(keyword, _)| keyword == name)
            .and_then(|(_, value)| value.as_ref())
            .filter(|_| !call.others)
            .ok_or_else(|| format!("the value of {written} is not read"))?;
        let text = self.text(value, place.within(file, on_line(call.line)))?;
        let is_it = |thing: &What<'_>, _| matches!(thing, What::Namespace(_, other) if std::ptr::eq(*other, call));
        let doubt = place
            .heeds_writes
            .then(|| self.set_elsewhere(name, &is_it))
            .flatten();
        Ok(Held::Text(Reading {
            rests_on: vec![PrefixDefault {
                setting: written.to_owned(),
                value: text.text.clone(),
                file: file.path.clone(),
                line: call.line,
                kind: DefaultKind::Argument,
            }],
            text: text.text,
            doubt: doubt.or(text.doubt),
        }))
    }

    /// Why the attribute `field` of an object of `class` may have another value
    /// than the code states.
    fn doubt(&self, class: Class<'a>, field: &SettingField, place: Place<'a>) -> Option<String> {
        if !place.heeds_writes {
            return None;
        }
        let asked = (class.0.path.as_str(), class.1.span, field.name.clone());
        if let Some(known) = self.doubts.borrow().get(&asked) {
            return known.clone();
        }
        // The writes looked at have steps of their own.
        let steps = self.steps.get();
        let doubt = self.find_doubt(class, field);
        self.steps.set(steps);
        self.doubts.borrow_mut().insert(asked, doubt.clone());
        doubt
    }

    fn find_doubt(&self, class: Class<'a>, field: &SettingField) -> Option<String> {
        let name = field.name.as_str();
        if field.is_converted {
            return Some(format!("the type of {name} may change it"));
        }
        let lineage = self.lineage(class).unwrap_or_else(|_| vec![class]);
        for (file, symbol) in &lineage {
            let Ok(facts) = facts_of((file, symbol)) else {
                continue;
            };
            if facts.changes_any || facts.changed.iter().any(|changed| changed == name) {
                return Some(format!("the class `{}` may change {name}", symbol.name));
            }
        }
        let is_it = |thing: &What<'a>, is_named: bool| match thing {
            What::Class(other) | What::Instance(other, _) => {
                let is = |one: &Symbol, other: &Symbol| std::ptr::eq(one, other);
                lineage.iter().any(|(_, one)| is(one, other.1))
                    || match self.lineage(*other) {
                        Ok(all) => all.iter().any(|(_, one)| is(one, class.1)),
                        Err(_) => is_named || self.may_derive_from(*other, class.1),
                    }
            }
            What::Namespace(..) => false,
        };
        // `API`, or `APP_API` with a prefix, in capitals or not.
        let is_its_variable = |variable: &str| {
            let (variable, name) = (variable.to_lowercase(), name.to_lowercase());
            let prefix = variable.strip_suffix(&name);
            prefix.is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('_'))
        };
        self.set_elsewhere(name, &is_it).or_else(|| {
            is_a_setting(&lineage)
                .then(|| self.set_in_environment(&is_its_variable))
                .flatten()
        })
    }

    /// Whether `class`, of which some base is not read, derives from `other` as
    /// far as its bases are. One of a library, `SQLModel` or what
    /// `declarative_base()` gives, does not.
    fn may_derive_from(&self, class: Class<'a>, other: &Symbol) -> bool {
        let mut waiting = vec![class];
        let mut seen: Vec<*const Symbol> = Vec::new();
        while let Some((file, symbol)) = waiting.pop() {
            if std::ptr::eq(symbol, other) {
                return true;
            }
            if seen.contains(&std::ptr::from_ref(symbol)) {
                continue;
            }
            seen.push(symbol);
            for base in &symbol.bases {
                match self.bind(file, base, symbol.span) {
                    Bound::External | Bound::Unbound => {}
                    Bound::Module(module, name) => match declared_once(module, &name) {
                        Ok(base) if base.kind == SymbolKind::Class => waiting.push((module, base)),
                        Ok(base) if self.is_made_by_a_library(module, base.span) => {}
                        _ => return true,
                    },
                    _ => return true,
                }
            }
        }
        false
    }

    // ── What is set elsewhere ────────────────────────────────────────

    /// Every attribute set in the project, but for its tests.
    fn writes(&self) -> &Writes<'a> {
        self.writes.get_or_init(|| {
            let mut writes = Writes::default();
            for file in self.files.iter().filter(|f| !is_named_as_a_test(&f.path)) {
                for write in &file.setting_facts.writes {
                    match &write.attribute {
                        Some(name) => writes.named.entry(name).or_default().push((file, write)),
                        None => writes.any.push((file, write)),
                    }
                }
                let set = file.setting_facts.environment_writes.iter();
                writes.environment.extend(set.map(|set| (file, set)));
            }
            writes
        })
    }

    fn writes_of(
        &self,
        name: &str,
    ) -> impl Iterator<Item = &(&'a FileAnalysis, &'a AttributeWrite)> {
        let writes = self.writes();
        let named = writes.named.get(name).into_iter().flatten();
        named.chain(&writes.any)
    }

    /// Where an environment variable that `is_it` says yes to is set.
    fn set_in_environment(&self, is_it: &dyn Fn(&str) -> bool) -> Option<String> {
        let mut set = self.writes().environment.iter();
        let (file, (variable, at)) = set.find(|(_, (variable, _))| is_it(variable))?;
        Some(format!(
            "{variable} is set in {}:{}",
            file.path, at.start_line
        ))
    }

    /// Where the attribute `name` is set on something `is_it` says yes to, or on
    /// something this analysis cannot tell. `is_it` is told whether the write
    /// names the attribute.
    fn set_elsewhere(&self, name: &str, is_it: &dyn Fn(&What<'a>, bool) -> bool) -> Option<String> {
        let may_be_it = |(file, write): &&(&'a FileAnalysis, &'a AttributeWrite)| {
            let Some(object) = &write.object else {
                return true;
            };
            self.steps.set(0);
            let place = Place {
                heeds_writes: false,
                ..Place::new(file, write.span)
            };
            let is_named = write.attribute.is_some();
            match self.held(object, place) {
                Ok(Held::Object(thing)) => is_it(&thing.what, is_named),
                Ok(_) => false,
                // `row = session.get(Hero, id)`, then `setattr(row, key, value)`
                // for each value of a form: an update of a row, in nearly every
                // application. A parameter there is not counted either.
                Err(_) if !is_named && matches!(object.root, ReadRoot::Call(_)) => false,
                Err(_) => !self.is_another_object(object, name, place),
            }
        };
        let (file, write) = self.writes_of(name).find(may_be_it)?;
        Some(format!(
            "{name} is set in {}:{}",
            file.path, write.span.start_line
        ))
    }

    /// Whether what `object` names is known to be no object of the project's
    /// classes: a library's, a function, a router, or a module that has the
    /// attribute itself.
    fn is_another_object(&self, object: &ValueRead, attribute: &str, place: Place<'a>) -> bool {
        let is_a_librarys =
            |file, callee: &str, at| matches!(self.bind(file, callee, at), Bound::External);
        let made_by_a_library = |file, at| self.is_made_by_a_library(file, at);
        let Place { file, at, .. } = place;
        let root = match &object.root {
            ReadRoot::Call(callee) => return is_a_librarys(file, callee, at),
            ReadRoot::Name(name) => name,
        };
        let is = match self.bind(file, root, at) {
            Bound::External | Bound::Router(_) => true,
            Bound::Local(_, Some(binding)) => made_by_a_library(file, binding.span),
            Bound::Module(module, name) => declared_once(module, &name).is_ok_and(|symbol| {
                symbol.kind == SymbolKind::Function || made_by_a_library(module, symbol.span)
            }),
            _ => false,
        };
        let whole = format!("{}.{attribute}", object.written());
        // `flask.g.API`, of which `flask.g` says whose it is.
        let within = object.attributes.first().map_or(attribute, String::as_str);
        is || matches!(
            self.bind(file, &whole, at),
            Bound::Module(..) | Bound::Router(_)
        ) || is_a_librarys(file, &format!("{root}.{within}"), at)
    }

    /// Whether the name that is assigned at `at` is given what a call into a
    /// library makes.
    fn is_made_by_a_library(&self, file: &'a FileAnalysis, at: Span) -> bool {
        let mut assigned = file.setting_facts.assigned.iter();
        let value = assigned.find(|(given, _)| start(*given) == start(at));
        matches!(value, Some((at, StatedValue::Object(call)))
            if matches!(self.bind(file, &call.callee, *at), Bound::External))
    }

    /// Where another module gives `name` of `module` a value:
    /// `config.API_PREFIX = "/v2"`.
    fn set_from_outside(&self, module: &FileAnalysis, name: &str) -> Option<String> {
        let sets_it = |(file, write): &&(&'a FileAnalysis, &'a AttributeWrite)| {
            let Some(object) = &write.object else {
                return false;
            };
            let whole = format!("{}.{name}", object.written());
            matches!(object.root, ReadRoot::Name(_))
                && matches!(self.bind(file, &whole, write.span),
                    Bound::Module(other, declared_as) if other.path == module.path && declared_as == name)
        };
        let (file, write) = self.writes_of(name).find(sets_it)?;
        Some(format!(
            "{name} is set in {}:{}",
            file.path, write.span.start_line
        ))
    }
}
