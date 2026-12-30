//! Requests described to a function that is not known to send them (#300).
//!
//! `useTable({ url: '/api/orders' })` may load the table from that URL, or
//! only link to it. The extractor marks such a call when neither what the
//! callee is bound to nor what it is called decides it
//! ([`RequestContext::SenderUnknown`]). The callee's own code can: it sends
//! the request when
//!
//! - it is an axios instance another module creates; or
//! - it is a function of this project that makes a request to the `url`, or
//!   `endpoint`, it was given, or hands it on to one that does
//!   ([`HandedOn`](cartograph_parser::model::HandedOn)).
//!
//! # Which function is called
//!
//! `this.transport.send({ url })` calls a method of whatever `transport`
//! holds: a parameter's class, a field, what a hook returned. No single form
//! says which, and refusing each that is not followed would lose requests that
//! are plainly made. So the function is looked for by the name it is called
//! by, among those the caller can reach:
//!
//! - a plain name is the declaration, or the import, that binds it. One that
//!   holds what a call gave is any function written in what was called:
//!   `const send = makeSender()`;
//! - a member is a function of that name in the module its object comes from,
//!   or in the caller's own, and else in the nearest of the modules those
//!   import. An interface may be implemented, and a plugin installed, in one
//!   that nothing links to the caller, so a name none of those has is looked
//!   for in the whole project.
//!
//! What a package gives has none of the project's functions but those it was
//! given. When there are several of the name at that distance, all of them must send
//! what they are given: of two that differ, which is called is not known.
//!
//! Every other such call stays unknown, and is refused as `SenderUnknown`: it
//! may be a request, and nothing read here says that it is.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_parser::model::{
    FileAnalysis, Handing, HttpCallObservation, Import, Made, NamedFunction, ObjectMember,
    RequestContext, Span, ValueShape,
};

use crate::axios::{binding_import, star_exports};
use crate::urlconf::contains;
use crate::{AxiosBases, ClientBases};

/// The calls given a request's description that nothing shows sending it.
#[derive(Debug, Default)]
pub struct Senders {
    unknown: HashMap<String, HashSet<Span>>,
}

impl Senders {
    /// Follows the callee of every call the extractor could not decide.
    #[must_use]
    pub fn build<'a>(
        files: &'a [FileAnalysis],
        axios: &AxiosBases<'a>,
        bases: &ClientBases<'a>,
    ) -> Self {
        let mut functions = Functions {
            axios,
            files,
            methods: None,
            facts: HashMap::new(),
            imported: HashMap::new(),
            decided: HashMap::new(),
            open: HashSet::new(),
            steps: 0,
        };
        let mut unknown: HashMap<String, HashSet<Span>> = HashMap::new();
        for file in files {
            let described: HashMap<Span, &Handing> = file
                .handed_on
                .calls
                .iter()
                .filter(|call| call.given.is_none())
                .map(|call| (call.span, call))
                .collect();
            for call in &file.http_calls {
                if bases.is_no_request(file, call) {
                    let unknown = unknown.entry(file.path.clone()).or_default();
                    unknown.insert(call.span);
                    continue;
                }
                if call.request_context != Some(RequestContext::SenderUnknown) {
                    continue;
                }
                functions.steps = MAX_STEPS;
                let sent = axios.sends(file, call)
                    || described
                        .get(&call.span)
                        .is_some_and(|call| functions.sends(file, call));
                if !sent {
                    unknown
                        .entry(file.path.clone())
                        .or_default()
                        .insert(call.span);
                }
            }
        }
        Self { unknown }
    }

    /// Whether nothing shows that `call`, in the file at `path`, is sent.
    #[must_use]
    pub fn is_unknown(&self, path: &str, call: &HttpCallObservation) -> bool {
        self.unknown
            .get(path)
            .is_some_and(|calls| calls.contains(&call.span))
    }
}

/// How many names and functions are followed for one call.
const MAX_STEPS: usize = 200;

/// How many names, one for another, are followed to a function.
const MAX_NAMES: usize = 8;

/// How many imports away, and in how many modules, a method is looked for.
const MAX_IMPORTS: usize = 4;
const MAX_MODULES: usize = 200;

/// How many functions of one name are read.
const MAX_ALIKE: usize = 16;

/// Objects of the browser. `window.open(url)` calls no function of the project
/// that happens to be called `open`.
const BROWSERS: [&str; 9] = [
    "console",
    "document",
    "globalThis",
    "history",
    "localStorage",
    "location",
    "navigator",
    "sessionStorage",
    "window",
];

/// A function, by its file and extent.
type Function<'a> = (&'a FileAnalysis, Span);

/// What a file's functions do, by what it is asked for by.
struct Facts<'a> {
    /// Each function by its names.
    functions: HashMap<&'a str, Vec<&'a NamedFunction>>,
    /// The calls that hand on what a function was given, by that function.
    calls: HashMap<Span, Vec<&'a Handing>>,
    made: HashMap<&'a str, Vec<&'a Made>>,
    /// The names that object literals and classes hold under others:
    /// `load` for `fetchOrders` in `{ load: fetchOrders }`.
    held: HashMap<&'a str, Vec<&'a [String]>>,
    /// The imports, by the names they bind.
    imports: HashMap<&'a str, &'a Import>,
}

impl<'a> Facts<'a> {
    fn of(file: &'a FileAnalysis) -> Self {
        let mut functions: HashMap<_, Vec<_>> = HashMap::new();
        for function in &file.handed_on.functions {
            let named = functions.entry(function.name.as_str()).or_default();
            named.push(function);
        }
        let mut calls: HashMap<_, Vec<_>> = HashMap::new();
        for call in &file.handed_on.calls {
            if let Some((function, _)) = call.given {
                calls.entry(function).or_default().push(call);
            }
        }
        let mut made: HashMap<_, Vec<_>> = HashMap::new();
        for value in &file.handed_on.made {
            made.entry(value.name.as_str()).or_default().push(value);
        }
        let mut held: HashMap<_, Vec<_>> = HashMap::new();
        for value in &file.receivers.held {
            let mut add = |name: &'a str, value: &'a ValueShape| {
                if let ValueShape::Reference(path) = value {
                    held.entry(name).or_default().push(path.as_slice());
                }
            };
            match &value.value {
                ValueShape::Object(members) => {
                    for member in members {
                        if let ObjectMember::Property { name, value } = member {
                            add(name, value);
                        }
                    }
                }
                ValueShape::Class(class) => {
                    for member in &class.members {
                        add(&member.name, &member.value);
                    }
                }
                _ => {}
            }
        }
        let mut imports = HashMap::new();
        for import in file.imports.iter().filter(|import| !import.type_only) {
            let named = import.named.iter();
            let named = named.map(|name| name.local.as_ref().unwrap_or(&name.imported));
            let whole = import.default_name.iter().chain(&import.namespace_name);
            for name in whole.chain(named) {
                imports.entry(name.as_str()).or_insert(import);
            }
        }
        Self {
            functions,
            calls,
            made,
            held,
            imports,
        }
    }

    /// The import that binds `name`, with the name it has in the module
    /// imported; `None` for the module object itself.
    fn import(&self, name: &str) -> Option<(&'a Import, Option<&'a str>)> {
        binding_import(std::slice::from_ref(*self.imports.get(name)?), name)
    }
}

/// What a name is followed to.
enum Found<'a> {
    /// An axios instance, or a method of one that sends a request.
    Instance,
    /// Every function it may be.
    Functions(Vec<Function<'a>>),
    /// What a name holds that is not a function written there.
    Made(&'a FileAnalysis, Vec<&'a Made>),
}

/// The project's functions, read for what they do with a request they are
/// given.
struct Functions<'i, 'a> {
    axios: &'i AxiosBases<'a>,
    files: &'a [FileAnalysis],
    /// Every method and property that has a parameter, by name, once asked.
    methods: Option<HashMap<&'a str, Vec<Function<'a>>>>,
    /// By file.
    facts: HashMap<&'a str, Rc<Facts<'a>>>,
    /// The project's modules each file imports.
    imported: HashMap<&'a str, Rc<Vec<&'a FileAnalysis>>>,
    /// Whether each function sends what it is given at a position.
    decided: HashMap<(&'a str, Span, u32), bool>,
    /// The functions being followed. One met again inside itself sends nothing
    /// more.
    open: HashSet<(&'a str, Span, u32)>,
    /// What is left of [`MAX_STEPS`] for the call being followed.
    steps: usize,
}

impl<'a> Functions<'_, 'a> {
    fn facts(&mut self, file: &'a FileAnalysis) -> Rc<Facts<'a>> {
        let facts = self.facts.entry(file.path.as_str());
        Rc::clone(facts.or_insert_with(|| Rc::new(Facts::of(file))))
    }

    /// Takes one of the steps left, if any is.
    fn step(&mut self) -> Option<()> {
        self.steps = self.steps.checked_sub(1)?;
        Some(())
    }

    /// Whether what `call`, in `file`, hands on is sent.
    fn sends(&mut self, file: &'a FileAnalysis, call: &'a Handing) -> bool {
        call.sends
            || self
                .called(file, &call.callee, Some(call.span), 0)
                .is_some_and(|found| self.any_sends(found, call.position, 0))
            || call
                .made_by
                .first()
                .is_some_and(|by| self.result_sends(file, by, None, call.position, 0))
            || call.made_by.iter().skip(1).any(|given| {
                self.called(file, given, None, 0)
                    .is_some_and(|found| self.any_sends(found, call.position, 0))
            })
    }

    /// Whether what a name is followed to sends what it is given at
    /// `position`.
    fn any_sends(&mut self, found: Found<'a>, position: u32, names: usize) -> bool {
        match found {
            Found::Instance => position == 0,
            Found::Functions(functions) => {
                functions.len() <= MAX_ALIKE
                    && functions
                        .into_iter()
                        .all(|function| self.function_sends(function, position))
            }
            Found::Made(file, made) => made
                .into_iter()
                .take(MAX_ALIKE)
                .any(|made| self.made_sends(file, made, position, names)),
        }
    }

    fn function_sends(&mut self, (file, span): Function<'a>, position: u32) -> bool {
        let key = (file.path.as_str(), span, position);
        if let Some(decided) = self.decided.get(&key) {
            return *decided;
        }
        if self.step().is_none() || !self.open.insert(key) {
            return false;
        }
        let sends = self.hands_to_a_sender(file, span, position);
        self.open.remove(&key);
        // Inside another function, it may have been cut short by it.
        if sends || (self.open.is_empty() && self.steps > 0) {
            self.decided.insert(key, sends);
        }
        sends
    }

    fn hands_to_a_sender(&mut self, file: &'a FileAnalysis, span: Span, position: u32) -> bool {
        let facts = self.facts(file);
        let calls = facts.calls.get(&span).map_or(&[][..], Vec::as_slice);
        let given = |call: &Handing| {
            call.given
                .is_some_and(|(_, parameters)| parameters & (1 << position.min(31)) != 0)
        };
        calls
            .iter()
            .any(|call| given(call) && self.sends(file, call))
    }

    /// Whether the function a name holds sends what it is given: one that a
    /// call gave it, or one of another name.
    fn made_sends(
        &mut self,
        file: &'a FileAnalysis,
        made: &'a Made,
        position: u32,
        names: usize,
    ) -> bool {
        if names >= MAX_NAMES || self.step().is_none() {
            return false;
        }
        let member = made.member.as_deref();
        made.from.iter().enumerate().any(|(at, from)| {
            if made.called && at == 0 {
                let name = member.or(Some(&made.name));
                if self.result_sends(file, from, name, position, names) {
                    return true;
                }
                if member.is_none() {
                    return false;
                }
            }
            // `withAuth(send)` calls what it is given.
            let path: Vec<String> = from
                .iter()
                .map(String::as_str)
                .chain(member)
                .map(ToOwned::to_owned)
                .collect();
            self.called(file, &path, None, names + 1)
                .is_some_and(|found| self.any_sends(found, position, names + 1))
        }) || (made.called && self.within(file, made.span, Some(&made.name), position))
    }

    /// Whether a call of `from` gives a function that sends what it is given:
    /// one written in the function called, by the name it is taken by if any
    /// has it.
    fn result_sends(
        &mut self,
        file: &'a FileAnalysis,
        from: &[String],
        name: Option<&str>,
        position: u32,
        names: usize,
    ) -> bool {
        let written: Vec<Function<'a>> = match self.called(file, from, None, names + 1) {
            Some(Found::Functions(functions)) => functions,
            Some(Found::Made(file, made)) => made.iter().map(|made| (file, made.span)).collect(),
            Some(Found::Instance) | None => return false,
        };
        written
            .into_iter()
            .take(MAX_ALIKE)
            .any(|(file, span)| self.within(file, span, name, position))
    }

    /// Whether a function written in `span` sends what it is given.
    fn within(
        &mut self,
        file: &'a FileAnalysis,
        span: Span,
        name: Option<&str>,
        position: u32,
    ) -> bool {
        let facts = self.facts(file);
        let inside = |function: &Span| *function != span && contains(span, *function);
        let named: Vec<Span> = name
            .and_then(|name| facts.functions.get(name))
            .into_iter()
            .flatten()
            .map(|function| function.span)
            .filter(inside)
            .collect();
        let functions = if named.is_empty() {
            facts.calls.keys().copied().filter(inside).collect()
        } else {
            named
        };
        functions
            .into_iter()
            .any(|function| self.function_sends((file, function), position))
    }

    /// What `callee`, a property chain in `file`, is followed to. `at` is the
    /// call, which a function that holds it is not looked for in.
    fn called(
        &mut self,
        file: &'a FileAnalysis,
        callee: &[String],
        at: Option<Span>,
        names: usize,
    ) -> Option<Found<'a>> {
        self.step()?;
        let (root, members) = callee.split_first()?;
        let Some(member) = members.last() else {
            return self.bound(file, root, names);
        };
        if self.axios.is_request(file, callee) {
            return Some(Found::Instance);
        }
        if BROWSERS.contains(&root.as_str()) {
            return None;
        }
        let from = match self.imports_from(file, root) {
            // A package's, or one that cannot be followed.
            Some(modules) if modules.is_empty() => return None,
            Some(modules) => modules,
            None => vec![file],
        };
        if let Some(given) = self.given_to_a_package(file, root, member) {
            return (!given.is_empty()).then_some(Found::Functions(given));
        }
        if let [only] = from[..] {
            if only.path != file.path {
                // `api.load()`, of a module or of what it exports.
                if let Some(found) = self.bound(only, member, names) {
                    return Some(found);
                }
            }
        }
        self.member(from, member, file, at, names)
    }

    /// The modules the import that binds `name` may reach, if one does.
    fn imports_from(
        &mut self,
        file: &'a FileAnalysis,
        name: &str,
    ) -> Option<Vec<&'a FileAnalysis>> {
        let (import, _) = self.facts(file).import(name)?;
        Some(self.axios.sources(file, &import.specifier))
    }

    /// The functions called `member` in what a package was given to make
    /// `name`, `const store = create({ load: … })`; `None` when no package
    /// made it.
    fn given_to_a_package(
        &mut self,
        file: &'a FileAnalysis,
        name: &str,
        member: &str,
    ) -> Option<Vec<Function<'a>>> {
        let facts = self.facts(file);
        let made = facts.made.get(name)?;
        let by_a_package = made.iter().all(|made| {
            made.called
                && made
                    .from
                    .first()
                    .and_then(|by| self.imports_from(file, by.first()?))
                    .is_some_and(|modules| modules.is_empty())
        });
        by_a_package.then(|| {
            let functions = facts.functions.get(member).into_iter().flatten();
            functions
                .filter(|function| made.iter().any(|made| contains(made.span, function.span)))
                .map(|function| (file, function.span))
                .collect()
        })
    }

    /// What the name `name` is bound to in the module scope of `file`, or
    /// exported from it as.
    fn bound(&mut self, file: &'a FileAnalysis, name: &str, names: usize) -> Option<Found<'a>> {
        if names > MAX_NAMES {
            return None;
        }
        self.step()?;
        let facts = self.facts(file);
        if let Some((import, exported)) = facts.import(name) {
            let exported = exported?;
            let modules = self.axios.sources(file, &import.specifier);
            return modules
                .into_iter()
                .find_map(|module| self.bound(module, exported, names + 1));
        }
        let mut instances = file.axios.instances.iter();
        if instances.any(|instance| instance.name == name)
            && self.axios.is_request(file, &[name.to_owned()])
        {
            return Some(Found::Instance);
        }
        let functions: Vec<_> = facts
            .functions
            .get(name)
            .into_iter()
            .flatten()
            .filter(|function| function.bound)
            .map(|function| (file, function.span))
            .collect();
        if !functions.is_empty() {
            return Some(Found::Functions(functions));
        }
        if let Some(made) = facts.made.get(name) {
            return Some(Found::Made(file, made.clone()));
        }
        star_exports(file).find_map(|import| {
            let modules = self.axios.sources(file, &import.specifier);
            modules
                .into_iter()
                .find_map(|module| self.bound(module, name, names + 1))
        })
    }

    /// The functions called `name` in `from`, or in the nearest modules those
    /// import that have any.
    fn member(
        &mut self,
        from: Vec<&'a FileAnalysis>,
        name: &str,
        caller: &FileAnalysis,
        at: Option<Span>,
        names: usize,
    ) -> Option<Found<'a>> {
        let mut seen: HashSet<&str> = from.iter().map(|file| file.path.as_str()).collect();
        let mut nearest = from;
        for _ in 0..=MAX_IMPORTS {
            let mut functions = Vec::new();
            for &file in &nearest {
                let facts = self.facts(file);
                let alike = facts.functions.get(name).into_iter().flatten();
                // `x.load()` calls no `load` declared beside it, unless an
                // object there holds it: `const api = { load }`.
                let takes = alike.filter(|function| {
                    function.takes
                        && (!function.bound
                            || file.path != caller.path
                            || facts.held.contains_key(name))
                });
                // A method that calls one of its name calls another's.
                let others = takes.map(|function| function.span).filter(|span| {
                    file.path != caller.path || at.is_none_or(|at| !contains(*span, at))
                });
                let room = (MAX_ALIKE + 1).saturating_sub(functions.len());
                functions.extend(others.map(|span| (file, span)).take(room));
            }
            if !functions.is_empty() {
                return Some(Found::Functions(functions));
            }
            for &file in &nearest {
                let facts = self.facts(file);
                for path in facts.held.get(name).into_iter().flatten() {
                    if names < MAX_NAMES && path.last().is_some_and(|last| last != name) {
                        if let Some(found) = self.called(file, path, None, names + 1) {
                            return Some(found);
                        }
                    }
                }
            }
            let mut next = Vec::new();
            for file in nearest {
                for &module in self.imported(file).iter() {
                    if seen.len() < MAX_MODULES && seen.insert(module.path.as_str()) {
                        next.push(module);
                    }
                }
            }
            nearest = next;
        }
        let functions = self.anywhere(name).iter().take(MAX_ALIKE + 1);
        let functions: Vec<_> = functions.copied().collect();
        (!functions.is_empty()).then_some(Found::Functions(functions))
    }

    /// The methods and properties of the project called `name`.
    fn anywhere(&mut self, name: &str) -> &[Function<'a>] {
        let files = self.files;
        let methods = self.methods.get_or_insert_with(|| {
            let mut methods: HashMap<_, Vec<_>> = HashMap::new();
            for file in files {
                for function in file
                    .handed_on
                    .functions
                    .iter()
                    .filter(|f| f.takes && !f.bound)
                {
                    let named = methods.entry(function.name.as_str()).or_default();
                    named.push((file, function.span));
                }
            }
            methods
        });
        methods.get(name).map_or(&[], Vec::as_slice)
    }

    /// The project's modules `file` imports, for their types as well: a
    /// parameter's class may be imported only as one.
    fn imported(&mut self, file: &'a FileAnalysis) -> Rc<Vec<&'a FileAnalysis>> {
        let axios = self.axios;
        let imported = self.imported.entry(file.path.as_str());
        Rc::clone(imported.or_insert_with(|| {
            let imports = file.imports.iter();
            Rc::new(
                imports
                    .flat_map(|import| axios.sources(file, &import.specifier))
                    .collect(),
            )
        }))
    }
}
