//! The function a `TypeScript` member call reaches: `api.users.list()`.
//!
//! The member belongs to the receiver, so the receiver's value decides what is
//! called. `client.get()` on an axios instance is no call to a function of the
//! module that happens to be called `get` (#252).
//!
//! # What resolves
//!
//! The first name is resolved as any other, through the file's declarations
//! and imports. Its members are known when it is:
//!
//! - a **module**: `import * as api from "./api"`, or `export * as api`
//!   re-exported; the member is what the module exports under that name;
//! - a **class**, for its static methods;
//! - a variable holding `new Service()`, for the class's instance methods;
//! - a variable holding an **object literal**, for the functions written in
//!   it and for the names it holds (`{ get, list: fetchList, users: usersApi }`);
//! - a variable holding another of these by name.
//!
//! A class's members include those of the class it extends. A member an object
//! literal or a function lacks is known too when one statement of the module's
//! top level gives it (`const api = {}; api.get = get`) and nothing else does.
//!
//! A receiver may have several values: either side of `??`, each value a `let`
//! or a class field is given, each `return` of a function called. It resolves
//! when every one of them leads to the same function, `null` aside.
//!
//! # What refuses
//!
//! Every other receiver: what a library's call returned (`axios.create()`),
//! `this`, a package, anything one value of which is not known. A member that
//! is not there, that a later spread or a computed key may replace, or that the
//! file assigns to (`api.get = other`).

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    ClassShape, FileAnalysis, FunctionResult, MemberWrite, ObjectMember, Span, Symbol, SymbolKind,
    ValueShape,
};

use crate::imports::{ModuleIndex, Resolution};
use crate::plain_names::{Declared, PlainNames};
use crate::urlconf::contains;

/// How many names and alternatives are followed for one call. Aliases may form
/// a cycle, and spreads of spreads may branch; a call that needs more is
/// refused.
const MAX_STEPS: usize = 100;

/// A value reached, and the file it is written in.
#[derive(Clone)]
struct Held<'a> {
    file: &'a FileAnalysis,
    /// How `file` names it from its module scope, so that writes to its
    /// members there can be recognised. Empty when it has no such name.
    path: Vec<String>,
    what: What<'a>,
    /// Whether it is a static method reached through a class that extends the
    /// one declaring it: `this` in it is the former.
    inherited: bool,
}

#[derive(Clone)]
enum What<'a> {
    /// A function, or a variable nothing more is known of, by its name.
    Function(String),
    /// The module `file` itself, as a namespace.
    Module,
    Value(&'a ValueShape),
    /// A field, by every value it is given.
    Field(Vec<&'a ValueShape>),
}

impl<'a> Held<'a> {
    fn new(file: &'a FileAnalysis, path: Vec<String>, what: What<'a>) -> Self {
        Self {
            file,
            path,
            what,
            inherited: false,
        }
    }

    /// Whether both are the same function, module or value.
    fn is(&self, other: &Self) -> bool {
        self.file.path == other.file.path
            && match (&self.what, &other.what) {
                (What::Function(one), What::Function(two)) => one == two,
                (What::Module, What::Module) => true,
                (What::Value(one), What::Value(two)) => {
                    std::ptr::eq(*one, *two)
                        || matches!((one, two), (ValueShape::Instance(a), ValueShape::Instance(b)) if a == b)
                }
                _ => false,
            }
    }
}

/// Where following a value ends.
enum Reached<'a> {
    Found(Held<'a>),
    /// At no value: `null`, or a name whose only value is itself.
    Nothing,
    /// At one that cannot be told.
    Unknown,
}

impl<'a> Reached<'a> {
    fn found(self) -> Option<Held<'a>> {
        match self {
            Self::Found(held) => Some(held),
            Self::Nothing | Self::Unknown => None,
        }
    }
}

impl<'a> From<Option<Held<'a>>> for Reached<'a> {
    fn from(held: Option<Held<'a>>) -> Self {
        held.map_or(Self::Unknown, Self::Found)
    }
}

/// Whether an object has a member.
enum Member<'a> {
    Found(Held<'a>),
    Absent,
    /// It may have one, and what it is cannot be told.
    Unknown,
}

/// A file's member writes, by the object written to and then the member.
type Writes<'a> = HashMap<&'a [String], HashMap<&'a str, Vec<&'a MemberWrite>>>;

/// A file's facts by what they are asked for by. Each call may ask, and a
/// file may hold as many as it makes calls.
struct Facts<'a> {
    writes: Writes<'a>,
    /// `None` for a name declared twice.
    held: HashMap<&'a str, Option<&'a ValueShape>>,
    /// The module-scope functions and variables.
    callable: HashSet<&'a str>,
    /// Function results by name, `None` for a name declared twice.
    functions: HashMap<&'a str, Option<&'a FunctionResult>>,
    /// Those of methods, by span.
    methods: HashMap<Span, &'a FunctionResult>,
    /// The functions and methods the file declares, by span.
    declared: HashMap<Span, &'a Symbol>,
    /// What a plain name means to whoever imports it.
    names: PlainNames<'a>,
}

/// An object literal's entries: the last property of each name, and the
/// entries that may define any.
struct Entries<'a> {
    properties: HashMap<&'a str, usize>,
    open: Vec<usize>,
}

/// A class's members by name and whether each is static, the last of each.
type ClassMembers<'a> = HashMap<(&'a str, bool), &'a ValueShape>;

impl<'a> Facts<'a> {
    fn of(file: &'a FileAnalysis) -> Self {
        let mut writes = Writes::new();
        for write in &file.receivers.writes {
            if let Some((written, of)) = write.path.split_last() {
                let members = writes.entry(of).or_default();
                members.entry(written).or_default().push(write);
            }
        }
        let mut held = HashMap::new();
        for value in &file.receivers.held {
            held.entry(value.name.as_str())
                .and_modify(|known| *known = None)
                .or_insert(Some(&value.value));
        }
        let mut functions = HashMap::new();
        let mut methods = HashMap::new();
        for result in &file.receivers.results {
            if let Some(name) = &result.name {
                functions
                    .entry(name.as_str())
                    .and_modify(|known| *known = None)
                    .or_insert(Some(result));
            } else {
                methods.insert(result.span, result);
            }
        }
        Self {
            writes,
            held,
            callable: file
                .symbols
                .iter()
                .filter(|s| {
                    s.enclosing.is_none()
                        && matches!(s.kind, SymbolKind::Function | SymbolKind::Variable)
                })
                .map(|s| s.name.as_str())
                .collect(),
            functions,
            methods,
            declared: file
                .symbols
                .iter()
                .filter(|s| matches!(s.kind, SymbolKind::Method | SymbolKind::Function))
                .map(|s| (s.span, s))
                .collect(),
            names: PlainNames::of(file),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Facts, members and values read, so that a test can say how the work
    /// grows. Nothing outside tests.
    static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn count_read(items: usize) {
    #[cfg(test)]
    READ.with(|v| v.set(v.get() + items));
    #[cfg(not(test))]
    let _ = items;
}

/// The function a member call reaches.
#[derive(Clone)]
pub(crate) struct Function {
    pub(crate) to: Declared,
    /// What following the receiver took for granted, as a clause of the
    /// evidence.
    pub(crate) assumes: Option<String>,
}

/// Finds what member calls reach.
pub(crate) struct Receivers<'i, 'a> {
    modules: &'i ModuleIndex<'a>,
    /// What is left of [`MAX_STEPS`] for the call being followed.
    steps: usize,
    /// By file.
    facts: HashMap<&'a str, Facts<'a>>,
    /// By the address of the literal's entries.
    objects: HashMap<usize, Entries<'a>>,
    /// By the class's address.
    classes: HashMap<usize, ClassMembers<'a>>,
    /// The alternatives being followed, each by its address and the members
    /// asked of it. One met again inside itself adds no value:
    /// `x = x ?? new C()`.
    open: Vec<(usize, Vec<String>)>,
    /// Whether a value followed may also be nothing. No call is made then, but
    /// a spread is, and adds nothing.
    or_nothing: bool,
    /// What the call being followed rests on besides the source read.
    assumed: Vec<String>,
}

impl<'i, 'a> Receivers<'i, 'a> {
    pub(crate) fn new(modules: &'i ModuleIndex<'a>) -> Self {
        Self {
            modules,
            steps: MAX_STEPS,
            facts: HashMap::new(),
            objects: HashMap::new(),
            classes: HashMap::new(),
            open: Vec::new(),
            or_nothing: false,
            assumed: Vec::new(),
        }
    }

    /// The declaration a call to `path` (`["api", "users", "list"]`) in `file`
    /// reaches, if the receiver's value decides it.
    pub(crate) fn member_function(
        &mut self,
        file: &FileAnalysis,
        path: &[String],
    ) -> Option<Function> {
        self.steps = MAX_STEPS;
        self.open.clear();
        self.assumed.clear();
        let found = self
            .follow(self.modules.file(&file.path)?, path, &[])
            .found()?;
        let to = match found.what {
            What::Function(name) => self.facts(found.file).names.seen_from_outside(&name),
            // The symbol is the member itself, by its span: a property the
            // parser did not name must not borrow a namesake's node.
            What::Value(ValueShape::Function(span)) => self
                .facts(found.file)
                .declared
                .get(span)
                .map(|symbol| Declared::of(found.file, symbol)),
            What::Value(_) | What::Module | What::Field(_) => None,
        }?;
        let assumes = (!self.assumed.is_empty())
            .then(|| format!("assumes {}", self.assumed.join(" and that ")));
        Some(Function { to, assumes })
    }

    /// Where the function a call to `path` reaches is written, as
    /// [`Self::member_function`] finds it. A field of a class that holds a
    /// function has no symbol of its own; the class then says which file and
    /// extent to look for it in.
    pub(crate) fn member_function_at(
        &mut self,
        file: &FileAnalysis,
        path: &[String],
    ) -> Option<(&'a FileAnalysis, Span)> {
        let file = self.modules.file(&file.path)?;
        self.steps = MAX_STEPS;
        self.open.clear();
        self.assumed.clear();
        if let Some(found) = self.follow(file, path, &[]).found() {
            let span = match &found.what {
                What::Function(name) => {
                    let mut symbols = found.file.symbols.iter();
                    let symbol = symbols.find(|s| &s.name == name && s.enclosing.is_none());
                    symbol.map(|symbol| symbol.span)
                }
                What::Value(ValueShape::Function(span)) => Some(*span),
                What::Value(_) | What::Module | What::Field(_) => None,
            };
            if let Some(span) = span {
                return Some((found.file, span));
            }
        }
        let (member, object) = path.split_last()?;
        let held = self.follow(file, object, &[]).found()?;
        let What::Value(ValueShape::Instance(class)) = held.what else {
            return None;
        };
        let class = self.follow(held.file, class, &[]).found()?;
        self.method_of(class, member)
    }

    /// Where the method that `this.name()` calls at `at` is written, or with
    /// `inherited` the one `super.name()` does.
    pub(crate) fn own_method(
        &mut self,
        file: &FileAnalysis,
        at: Span,
        name: &str,
        inherited: bool,
    ) -> Option<(&'a FileAnalysis, Span)> {
        let file = self.modules.file(&file.path)?;
        self.steps = MAX_STEPS;
        self.open.clear();
        let class = file.receivers.held.iter().find(
            |held| matches!(&held.value, ValueShape::Class(class) if contains(class.span, at)),
        )?;
        let mut value = &class.value;
        if let (true, ValueShape::Class(class)) = (inherited, value) {
            value = class.base.as_deref()?;
        }
        self.method_of(Held::new(file, Vec::new(), What::Value(value)), name)
    }

    /// The class, of `class` and those it extends, that has a function called
    /// `name`: its file and that function's extent.
    fn method_of(&mut self, class: Held<'a>, name: &str) -> Option<(&'a FileAnalysis, Span)> {
        let mut class = class;
        loop {
            self.step()?;
            class = self.reach(class, &[]).found()?;
            let What::Value(ValueShape::Class(shape)) = class.what else {
                return None;
            };
            let mut functions = class.file.handed_on.functions.iter();
            let own = functions.find(|function| {
                !function.bound && function.name == name && contains(shape.span, function.span)
            });
            if let Some(own) = own {
                return Some((class.file, own.span));
            }
            class = Held::new(class.file, Vec::new(), What::Value(shape.base.as_deref()?));
        }
    }

    fn facts(&mut self, file: &'a FileAnalysis) -> &Facts<'a> {
        self.facts.entry(&file.path).or_insert_with(|| {
            let facts = &file.receivers;
            count_read(file.symbols.len());
            count_read(facts.writes.len() + facts.held.len() + facts.results.len());
            Facts::of(file)
        })
    }

    /// Takes one of the steps left, if any is.
    fn step(&mut self) -> Option<()> {
        self.steps = self.steps.checked_sub(1)?;
        count_read(1);
        Some(())
    }

    /// The last definition of `name` in a class itself. Overload signatures
    /// are not members, so two of one name are two definitions, and the last
    /// is the one the class keeps.
    fn declared_member(
        &mut self,
        class: &'a ClassShape,
        name: &str,
        is_static: bool,
    ) -> Option<&'a ValueShape> {
        self.classes
            .entry(std::ptr::from_ref(class).addr())
            .or_insert_with(|| {
                count_read(class.members.len());
                let members = class.members.iter();
                members
                    .map(|m| ((m.name.as_str(), m.is_static), &m.value))
                    .collect()
            })
            .get(&(name, is_static))
            .copied()
    }

    /// The assignments in `file` that may replace the member `path` names: to
    /// it, or to a computed member of the same object.
    fn writes_to(&mut self, file: &'a FileAnalysis, path: &[String]) -> Vec<&'a MemberWrite> {
        let Some((member, object)) = path.split_last() else {
            return Vec::new();
        };
        if object.is_empty() || file.receivers.writes.is_empty() {
            return Vec::new();
        }
        let Some(members) = self.facts(file).writes.get(object) else {
            return Vec::new();
        };
        [member.as_str(), "*"]
            .iter()
            .filter_map(|written| members.get(written))
            .flatten()
            .copied()
            .collect()
    }

    fn writes(&mut self, file: &'a FileAnalysis, path: &[String]) -> bool {
        !self.writes_to(file, path).is_empty()
    }

    /// The assignments the class's own code makes to `this.name`, with
    /// `this` an instance of it or, for a static member, the class. One where
    /// `this` cannot be told is among them.
    fn own_writes(
        &mut self,
        file: &'a FileAnalysis,
        class: &ClassShape,
        name: &str,
        is_static: bool,
    ) -> Vec<&'a MemberWrite> {
        let mut writes = self.writes_to(file, &["this".to_owned(), name.to_owned()]);
        writes.retain(|write| {
            contains(class.span, write.span)
                && write
                    .this
                    .is_none_or(|this| this.class == class.span && this.is_static == is_static)
        });
        writes
    }

    /// What `path` names from the module scope of `file`, and then `rest`,
    /// asked of that.
    fn follow(&mut self, file: &'a FileAnalysis, path: &[String], rest: &[String]) -> Reached<'a> {
        let (Some(()), Some((first, members))) = (self.step(), path.split_first()) else {
            return Reached::Unknown;
        };
        let resolution = self.modules.resolve_typescript(file, first);
        // `file` may assign to a member of what it imports. What it assigns
        // to a member of its own name, [`Self::reach`] weighs.
        let own = matches!(resolution, Resolution::Local { .. });
        if (if own { 3 } else { 2 }..=path.len()).any(|len| self.writes(file, &path[..len])) {
            return Reached::Unknown;
        }
        let Some(held) = self.named(resolution, file, first) else {
            return Reached::Unknown;
        };
        self.reach(held, &[members, rest].concat())
    }

    /// What a resolved name holds.
    fn named(
        &mut self,
        resolution: Resolution,
        asked_in: &FileAnalysis,
        asked: &str,
    ) -> Option<Held<'a>> {
        let (at, name) = match resolution {
            Resolution::Local { .. } => (asked_in.path.clone(), asked.to_owned()),
            Resolution::Declared { file, name, .. } => (file, name),
            Resolution::Module { file } => {
                let file = self.modules.file(&file)?;
                return Some(Held::new(file, Vec::new(), What::Module));
            }
            _ => return None,
        };
        let file = self.modules.file(&at)?;
        let facts = self.facts(file);
        let what = match facts.held.get(name.as_str()) {
            Some(only) => What::Value((*only)?),
            None => facts
                .callable
                .contains(name.as_str())
                .then(|| What::Function(name.clone()))?,
        };
        Some(Held::new(file, vec![name], what))
    }

    /// `held.a.b` for the `members` `a`, `b`. With none left it is the value
    /// itself, where `held` is another name for it.
    fn reach(&mut self, held: Held<'a>, members: &[String]) -> Reached<'a> {
        let file = held.file;
        // What is assigned to a class's member, [`Self::class_member`] weighs.
        if let Some((member, rest)) = members.split_first()
            && !matches!(held.what, What::Value(ValueShape::Class(_)))
            && self.writes(file, &joined(&held.path, member))
        {
            return match self.given_member(&held, member) {
                Some(given) => self.reach(given, rest),
                None => Reached::Unknown,
            };
        }
        let value = match &held.what {
            What::Value(value) => *value,
            What::Field(values) => {
                self.or_nothing = true;
                let values = values.clone();
                return self.agreed(&held, &values, members);
            }
            What::Function(_) | What::Module if members.is_empty() => return Reached::Found(held),
            What::Module => {
                let (member, rest) = (&members[0], &members[1..]);
                let resolution = self.modules.typescript_export(file, member);
                return match self.named(resolution, file, member) {
                    Some(found) => self.reach(found, rest),
                    None => Reached::Unknown,
                };
            }
            What::Function(_) => return Reached::Unknown,
        };
        match value {
            ValueShape::Nothing => return Reached::Nothing,
            ValueShape::Unknown => return Reached::Unknown,
            ValueShape::Reference(path) => return self.follow(file, path, members),
            ValueShape::OneOf(values) => {
                return self.agreed(&held, &values.iter().collect::<Vec<_>>(), members);
            }
            ValueShape::Call(callee) => {
                return match self.follow(file, callee, &[]) {
                    Reached::Found(function) => self.result(&function, members),
                    Reached::Nothing | Reached::Unknown => Reached::Unknown,
                };
            }
            ValueShape::Getter(span) => {
                let getter = Held {
                    what: What::Value(value),
                    ..held
                };
                return match self.facts(file).methods.get(span).copied() {
                    Some(result) => self.returned(&getter, result, members),
                    None => Reached::Unknown,
                };
            }
            ValueShape::Function(_)
            | ValueShape::Object(_)
            | ValueShape::Instance(_)
            | ValueShape::Class(_) => {}
        }
        let Some((member, rest)) = members.split_first() else {
            return Reached::Found(held);
        };
        let found = match value {
            ValueShape::Object(entries) => {
                match self.object_member(file, &held.path, entries, member) {
                    Member::Found(found) => Some(found),
                    Member::Absent | Member::Unknown => None,
                }
            }
            ValueShape::Instance(class) => self
                .follow(file, class, &[])
                .found()
                .and_then(|class| self.class_member(class, member, Some(&held.path))),
            ValueShape::Class(_) => self.class_member(held, member, None),
            _ => None,
        };
        match found {
            Some(found) => self.reach(found, rest),
            None => Reached::Unknown,
        }
    }

    /// Where every one of `values`, any of which `held` may be, leads to the
    /// same place. `null` leads nowhere: no call is made on it.
    fn agreed(
        &mut self,
        held: &Held<'a>,
        values: &[&'a ValueShape],
        members: &[String],
    ) -> Reached<'a> {
        let Some(last) = values.last() else {
            return Reached::Unknown;
        };
        // The last value of a field is a write's own, and that of a list its
        // own entry, so no two lists share the address.
        let key = (std::ptr::from_ref(*last).addr(), members.to_vec());
        if self.open.contains(&key) {
            return Reached::Nothing;
        }
        self.open.push(key);
        let mut agreed = Reached::Nothing;
        for value in values {
            if self.step().is_none() {
                agreed = Reached::Unknown;
                break;
            }
            let one = Held::new(held.file, held.path.clone(), What::Value(value));
            agreed = match (self.reach(one, members), agreed) {
                (Reached::Nothing, before) => {
                    self.or_nothing = true;
                    before
                }
                (Reached::Found(found), Reached::Nothing) => Reached::Found(found),
                (Reached::Found(found), Reached::Found(before)) if found.is(&before) => {
                    Reached::Found(before)
                }
                _ => {
                    agreed = Reached::Unknown;
                    break;
                }
            };
        }
        self.open.pop();
        agreed
    }

    /// `members` of what calling `function` gives.
    fn result(&mut self, function: &Held<'a>, members: &[String]) -> Reached<'a> {
        let facts = self.facts(function.file);
        let result = match &function.what {
            What::Function(name) => facts.functions.get(name.as_str()).copied().flatten(),
            What::Value(ValueShape::Function(span)) => facts.methods.get(span).copied(),
            _ => None,
        };
        match result {
            Some(result) => self.returned(function, result, members),
            None => Reached::Unknown,
        }
    }

    /// `members` of what `function` returns, as `result` has it.
    fn returned(
        &mut self,
        function: &Held<'a>,
        result: &'a FunctionResult,
        members: &[String],
    ) -> Reached<'a> {
        // It may also end without returning.
        self.or_nothing = true;
        if result.uses_this && function.inherited {
            return Reached::Unknown;
        }
        let made = Held::new(function.file, Vec::new(), What::Module);
        let (open, known): (Vec<_>, Vec<_>) = result
            .returns
            .iter()
            .partition(|value| **value == ValueShape::Unknown);
        if open.is_empty() {
            return self.agreed(&made, &known, members);
        }
        // What the body leaves open, the declared return type settles, where
        // the rest of the body bears it out.
        let Some(declared) = &result.declared else {
            return Reached::Unknown;
        };
        let class = self.follow(made.file, std::slice::from_ref(declared), &[]);
        let instance = self.agreed(&made, &known, &[]);
        let (Reached::Found(class), Reached::Found(instance)) = (class, instance) else {
            return Reached::Unknown;
        };
        let What::Value(ValueShape::Instance(of)) = instance.what else {
            return Reached::Unknown;
        };
        match self.follow(instance.file, of, &[]) {
            Reached::Found(of) if of.is(&class) => {}
            _ => return Reached::Unknown,
        }
        let name = result
            .name
            .as_deref()
            .or_else(|| {
                self.facts(made.file)
                    .declared
                    .get(&result.span)
                    .map(|s| s.name.as_str())
            })
            .unwrap_or("a function");
        let quoted: Vec<String> = result.unread.iter().map(|u| format!("`{u}`")).collect();
        let (values, are) = match quoted.split_last() {
            Some((last, [])) => (format!("value {last}"), "is"),
            Some((last, rest)) => (format!("values {} and {last}", rest.join(", ")), "are"),
            None => return Reached::Unknown,
        };
        let assumed = format!(
            "the unread {values} that `{name}` in {} returns {are} the declared `{declared}`",
            made.file.path
        );
        if !self.assumed.contains(&assumed) {
            self.assumed.push(assumed);
        }
        self.reach(instance, members)
    }

    /// The member one statement gives an object that lacks it:
    /// `const api = {}; api.list = list`.
    fn given_member(&mut self, held: &Held<'a>, member: &str) -> Option<Held<'a>> {
        let lacks_it = match &held.what {
            What::Value(ValueShape::Object(members)) => matches!(
                self.object_member(held.file, &held.path, members, member),
                Member::Absent
            ),
            What::Function(name) => held
                .file
                .symbols
                .iter()
                .any(|s| &s.name == name && s.kind == SymbolKind::Function),
            _ => false,
        };
        let path = joined(&held.path, member);
        let given = self.writes_to(held.file, &path);
        let [only] = given.as_slice() else {
            return None;
        };
        (lacks_it && only.always_runs && only.path == path)
            .then(|| Held::new(held.file, path, What::Value(&only.value)))
    }

    /// The last entry of an object literal that defines `name`, as evaluating
    /// the literal leaves it.
    fn object_member(
        &mut self,
        file: &'a FileAnalysis,
        path: &[String],
        members: &'a [ObjectMember],
        name: &str,
    ) -> Member<'a> {
        let entries = self
            .objects
            .entry(members.as_ptr().addr())
            .or_insert_with(|| {
                count_read(members.len());
                let mut entries = Entries {
                    properties: HashMap::new(),
                    open: Vec::new(),
                };
                for (at, entry) in members.iter().enumerate() {
                    if let ObjectMember::Property { name, .. } = entry {
                        entries.properties.insert(name, at);
                    } else {
                        entries.open.push(at);
                    }
                }
                entries
            });
        let property = entries.properties.get(name).copied();
        // What comes after the property may define the name again.
        let after: Vec<usize> = (entries.open.iter().rev())
            .take_while(|at| property.is_none_or(|property| **at > property))
            .copied()
            .collect();
        if after.len() > MAX_STEPS {
            return Member::Unknown;
        }
        for at in after {
            let ObjectMember::Spread(value) = &members[at] else {
                return Member::Unknown; // a computed key
            };
            match self.spread_member(file, value, name) {
                Member::Absent => {}
                known => return known,
            }
        }
        if let Some(ObjectMember::Property { value, .. }) = property.map(|at| &members[at]) {
            let path = joined_to_named(path, name);
            return Member::Found(Held::new(file, path, What::Value(value)));
        }
        Member::Absent
    }

    /// What `...value` gives an object under `name`. Only an object literal's
    /// members are all known; an instance's methods are not copied at all,
    /// but its fields are.
    fn spread_member(
        &mut self,
        file: &'a FileAnalysis,
        value: &'a ValueShape,
        name: &str,
    ) -> Member<'a> {
        // `...(x ? { a } : {})` gives what each may give, if that is nothing.
        if let ValueShape::OneOf(values) = value {
            for value in values {
                if self.step().is_none()
                    || !matches!(self.spread_member(file, value, name), Member::Absent)
                {
                    return Member::Unknown;
                }
            }
            return Member::Absent;
        }
        let spread = Held::new(file, Vec::new(), What::Value(value));
        let before = std::mem::take(&mut self.or_nothing);
        let reached = self.reach(spread, &[]);
        let or_nothing = std::mem::replace(&mut self.or_nothing, before);
        let spread = match reached {
            Reached::Found(spread) => spread,
            Reached::Nothing => return Member::Absent,
            Reached::Unknown => return Member::Unknown,
        };
        if self.writes(spread.file, &joined(&spread.path, name)) {
            return Member::Unknown;
        }
        match spread.what {
            What::Value(ValueShape::Object(members)) => {
                match self.object_member(spread.file, &spread.path, members, name) {
                    Member::Found(_) if or_nothing => Member::Unknown,
                    member => member,
                }
            }
            _ => Member::Unknown,
        }
    }

    /// A static member of a class, or of one it extends; for an instance that
    /// `file` knows by the path `instance`, one of the instance.
    fn class_member(
        &mut self,
        class: Held<'a>,
        name: &str,
        instance: Option<&[String]>,
    ) -> Option<Held<'a>> {
        let is_static = instance.is_none();
        let mut class = class;
        let mut inherited = false;
        loop {
            self.step()?;
            class = self.reach(class, &[]).found()?;
            let What::Value(ValueShape::Class(shape)) = class.what else {
                return None;
            };
            let file = class.file;
            let prototype = joined(&joined(&class.path, "prototype"), name);
            if shape.computed || self.writes(file, &prototype) {
                return None;
            }
            let of_class = self.writes_to(file, &joined(&class.path, name));
            if !is_static && !of_class.is_empty() {
                return None;
            }
            let mut written = self.own_writes(file, shape, name, is_static);
            written.extend(of_class);
            let own = self.declared_member(shape, name, is_static);
            if own.is_some() || !written.is_empty() {
                let what = if written.is_empty() {
                    What::Value(own?)
                } else {
                    self.field(file, shape, name, own, &written)?
                };
                let path = instance.map_or_else(
                    || joined(&class.path, name),
                    |instance| joined_to_named(instance, name),
                );
                return Some(Held {
                    inherited: inherited && is_static,
                    ..Held::new(file, path, what)
                });
            }
            inherited = true;
            class = Held::new(file, Vec::new(), What::Value(shape.base.as_deref()?));
        }
    }

    /// A field by every value it is given: the one it is declared with, and
    /// each the class assigns to it, `written`.
    fn field(
        &mut self,
        file: &'a FileAnalysis,
        class: &'a ClassShape,
        name: &str,
        declared: Option<&'a ValueShape>,
        written: &[&'a MemberWrite],
    ) -> Option<What<'a>> {
        // A method or an accessor of the name is no field, and neither is a
        // computed member known to be this one.
        if matches!(
            declared,
            Some(ValueShape::Function(_) | ValueShape::Getter(_))
        ) || written.iter().any(|write| {
            write.path.last().is_none_or(|last| last == "*")
                || (write.this.is_none() && write.path[0] == "this")
        }) {
            return None;
        }
        // `this.orders.list = other`.
        let object = ["this".to_owned(), name.to_owned()];
        let changed = self
            .facts(file)
            .writes
            .get(object.as_slice())
            .is_some_and(|members| {
                members
                    .values()
                    .flatten()
                    .any(|write| contains(class.span, write.span))
            });
        if changed || self.inherits(file, class, name) {
            return None;
        }
        Some(What::Field(
            declared
                .into_iter()
                .chain(written.iter().map(|write| &write.value))
                .collect(),
        ))
    }

    /// Whether a class this one extends, as far as they can be read, has a
    /// member `name` or assigns to one: it may give the field another value.
    fn inherits(&mut self, file: &'a FileAnalysis, class: &'a ClassShape, name: &str) -> bool {
        let (mut file, mut class) = (file, class);
        while let Some(base) = class.base.as_deref() {
            let base = Held::new(file, Vec::new(), What::Value(base));
            let Some(base) = self.reach(base, &[]).found() else {
                return false;
            };
            let What::Value(ValueShape::Class(shape)) = base.what else {
                return false;
            };
            if self.step().is_none() {
                return true;
            }
            (file, class) = (base.file, shape);
            if shape.computed
                || self.declared_member(shape, name, false).is_some()
                || self.declared_member(shape, name, true).is_some()
                || !self.own_writes(file, shape, name, false).is_empty()
                || !self.own_writes(file, shape, name, true).is_empty()
            {
                return true;
            }
        }
        false
    }
}

/// `path.member`, or no path where there is none to add to.
fn joined_to_named(path: &[String], member: &str) -> Vec<String> {
    if path.is_empty() {
        Vec::new()
    } else {
        joined(path, member)
    }
}

fn joined(path: &[String], member: &str) -> Vec<String> {
    let mut joined = path.to_vec();
    joined.push(member.to_owned());
    joined
}

#[cfg(test)]
mod tests {
    use super::*;
    use cartograph_parser::Analyzer;

    /// What is read to follow `calls` in a file holding `source`, of which
    /// `reached` lead to a function.
    fn read(source: &str, calls: &[String]) -> (usize, usize) {
        let mut analyzer = Analyzer::new().expect("grammars load");
        let files = [analyzer
            .analyze_source("web/api.ts", source)
            .expect("parses")];
        let modules = ModuleIndex::build(&files);
        let mut receivers = Receivers::new(&modules);
        READ.with(|v| v.set(0));
        let reached = calls
            .iter()
            .filter(|call| {
                let path: Vec<String> = call.split('.').map(str::to_owned).collect();
                receivers.member_function(&files[0], &path).is_some()
            })
            .count();
        (READ.with(std::cell::Cell::get), reached)
    }

    fn numbered(n: usize, line: impl Fn(usize) -> String) -> String {
        (0..n).map(line).collect()
    }

    /// Twice as many calls, on twice as much source, read twice as much.
    #[test]
    fn what_is_read_grows_with_the_source_not_with_its_square() {
        type Case = (&'static str, fn(usize) -> String, fn(usize) -> String);
        let cases: [Case; 6] = [
            (
                "the members of one object",
                |n| {
                    let entries = numbered(n, |i| format!("m{i}() {{ return {i}; }},\n"));
                    format!("const api = {{ {entries} }};\n")
                },
                |i| format!("api.m{i}"),
            ),
            (
                "the methods of one class",
                |n| {
                    let methods = numbered(n, |i| format!("m{i}() {{ return {i}; }}\n"));
                    format!("class Api {{ {methods} }}\nconst api = new Api();\n")
                },
                |i| format!("api.m{i}"),
            ),
            (
                "the fields a constructor gives one class",
                |n| {
                    let fields = numbered(n, |i| format!("this.f{i} = new Orders();\n"));
                    format!(
                        "class Orders {{ list() {{ return 1; }} }}\n\
                         class Api {{ constructor() {{ {fields} }} }}\nconst api = new Api();\n"
                    )
                },
                |i| format!("api.f{i}.list"),
            ),
            (
                "singletons",
                |n| {
                    numbered(n, |i| {
                        format!(
                            "class C{i} {{ static i; static get() {{ return this.i ??= new C{i}(); }}\n\
                             m{i}() {{ return {i}; }} }}\nconst c{i} = C{i}.get();\n"
                        )
                    })
                },
                |i| format!("c{i}.m{i}"),
            ),
            (
                "factories",
                |n| {
                    numbered(n, |i| {
                        format!(
                            "function make{i}() {{ function f{i}() {{ return {i}; }}\n\
                             const made = {{ f{i} }}; return made; }}\nconst a{i} = make{i}();\n"
                        )
                    })
                },
                |i| format!("a{i}.f{i}"),
            ),
            (
                "variables given their value later",
                |n| {
                    let given = numbered(n, |i| {
                        format!("let v{i};\nfunction init{i}() {{ v{i} = new Orders(); }}\n")
                    });
                    format!("class Orders {{ list() {{ return 1; }} }}\n{given}")
                },
                |i| format!("v{i}.list"),
            ),
        ];
        for (what, source, call) in cases {
            let run = |n: usize| {
                let calls: Vec<String> = (0..n).map(call).collect();
                let (work, reached) = read(&source(n), &calls);
                assert_eq!(reached, n, "{what}");
                work
            };
            let (small, large) = (run(100), run(200));
            assert!(
                large * 10 <= small * 22,
                "{what}: {small} read for 100, {large} for 200"
            );
        }
    }

    /// Alternatives of alternatives are not followed to each of their ends.
    #[test]
    fn one_call_reads_a_bounded_amount() {
        let branches = numbered(60, |i| {
            let from = i + 1;
            format!("const a{i} = x ? a{from} : b{from};\nconst b{i} = x ? b{from} : a{from};\n")
        });
        let source = format!("{branches}const a60 = {{}};\nconst b60 = {{}};\n");
        let facts = read(&source, &[]).0;
        let (work, reached) = read(&source, &["a0.list".to_owned()]);
        assert_eq!((facts, reached), (0, 0));
        assert!(work <= 500 + MAX_STEPS, "{work}");
    }
}
