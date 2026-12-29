//! Requests through the project's own client, whose path something is put
//! before (#316).
//!
//! ```text
//! export const api = { get: (path) => request('GET', path) };
//! const request = (method, path) => fetch(BASE + path, { method });
//! api.get('/orders')                 to BASE + '/orders', and not '/orders'
//! ```
//!
//! `api.get('/orders')` is written as a request on a library's client is. When
//! `api` is an object or a class of this project, its `get` can be read, and
//! says where the path goes. One that puts anything before it, a constant, a
//! setting, or what a function that is not read gives, sends the request to a
//! path the call does not state: it is refused, as one on an axios instance
//! whose base is not known is.
//!
//! One that hands the path on as it is, `get: (path) => fetch(path)`, is read
//! as before, whatever it does after it or to its slashes, and through any
//! function of the project that gives it back so. So is every call whose
//! function cannot be found, or in which no request with the path is found:
//! nothing then says that it is changed.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    Callee, FileAnalysis, HttpCallObservation, PathBefore, PathFlow, PathUse, RequestContext,
    SourceLanguage, Span,
};

use crate::imports::{ModuleIndex, Resolution};
use crate::receivers::Receivers;
use crate::urlconf::contains;

/// How many functions are followed for one request.
const MAX_STEPS: usize = 100;

/// Functions that request what they are given and are not observed as such.
const SENDERS: [&str; 5] = ["$fetch", "ofetch", "useFetch", "fetch", "sendBeacon"];

/// The properties under which a description of a request states its URL.
const URL_KEYS: [&str; 3] = ["url", "endpoint", "path"];

/// A function, by its file and extent.
type Function<'a> = (&'a FileAnalysis, Span);

/// A path a function is given: at a position, or a property of what is.
type Position<'a> = (u32, Option<&'a str>);

/// The requests that are sent somewhere other than the path they state.
#[derive(Debug, Default)]
pub struct Wrappers {
    rebased: HashMap<String, HashSet<Span>>,
}

impl Wrappers {
    /// Follows every request that is made by calling a member of something.
    #[must_use]
    pub fn build<'a>(files: &'a [FileAnalysis], modules: &ModuleIndex<'a>) -> Self {
        let mut following = Following {
            files,
            modules,
            receivers: Receivers::new(modules),
            facts: HashMap::new(),
            fewest: None,
            seen: HashSet::new(),
            open: HashSet::new(),
        };
        let mut rebased: HashMap<String, HashSet<Span>> = HashMap::new();
        for file in files {
            if file.language == SourceLanguage::Python || file.http_calls.is_empty() {
                continue;
            }
            // A receiver that a parameter or a local hides is not the module's.
            let hidden: Vec<(Vec<&str>, Span)> = file
                .calls
                .iter()
                .filter(|call| call.local_binding.is_some())
                .filter_map(|call| match &call.callee {
                    Callee::Member { object, property } => {
                        let path = object.iter().chain([property]).map(String::as_str);
                        Some((path.collect(), call.span))
                    }
                    Callee::Identifier { .. } => None,
                })
                .collect();
            for call in &file.http_calls {
                // `fetch('/x')` states where it goes; so does a request a
                // library's client is known to make.
                if !call.callee.contains('.') || !is_undecided(call) {
                    continue;
                }
                let path: Vec<String> = call.callee.split('.').map(str::to_owned).collect();
                if hidden
                    .iter()
                    .any(|(hidden, at)| contains(*at, call.span) && *hidden == path)
                {
                    continue;
                }
                let Some(function) = following.called(file, &path, None, call.span) else {
                    continue;
                };
                if [None, Some("url")]
                    .into_iter()
                    .any(|field| following.changes(function, field))
                {
                    let calls = rebased.entry(file.path.clone()).or_default();
                    calls.insert(call.span);
                }
            }
        }
        Self { rebased }
    }

    /// Whether `call`, in the file at `path`, is sent to its path with
    /// something before it.
    #[must_use]
    pub fn rebase(&self, path: &str, call: &HttpCallObservation) -> bool {
        self.rebased
            .get(path)
            .is_some_and(|calls| calls.contains(&call.span))
    }
}

fn is_undecided(call: &HttpCallObservation) -> bool {
    matches!(
        call.request_context,
        None | Some(RequestContext::SenderUnknown | RequestContext::FetchWithoutMethod)
    )
}

/// What a file says of the paths its functions are given.
struct Facts<'a> {
    /// The uses of each function's parameters.
    uses: HashMap<Span, Vec<&'a PathUse>>,
    /// What each function gives back of them.
    returns: HashMap<Span, Vec<&'a PathFlow>>,
    /// The requests observed.
    requests: HashMap<Span, &'a HttpCallObservation>,
}

struct Following<'i, 'a> {
    files: &'a [FileAnalysis],
    modules: &'i ModuleIndex<'a>,
    receivers: Receivers<'i, 'a>,
    facts: HashMap<&'a str, Facts<'a>>,
    /// The most arguments any call gives a function or a class, by its name;
    /// once asked.
    fewest: Option<HashMap<&'a str, usize>>,
    /// The functions asked for the request being followed.
    seen: HashSet<(&'a str, Span, u32, Option<&'a str>, bool)>,
    /// The functions being asked what they give back.
    open: HashSet<(&'a str, Span)>,
}

impl<'a> Following<'_, 'a> {
    /// Whether `function` sends its first argument, or that property of it,
    /// with something put before it.
    fn changes(&mut self, function: Function<'a>, field: Option<&'a str>) -> bool {
        self.seen.clear();
        self.sends(function, (0, field), true)
    }

    /// Whether `function` sends what it is given at a position: with something
    /// put before it when `changed`, or in any way.
    fn sends(
        &mut self,
        (file, span): Function<'a>,
        (parameter, field): Position<'a>,
        changed: bool,
    ) -> bool {
        let asked = (file.path.as_str(), span, parameter, field, changed);
        if self.seen.len() >= MAX_STEPS || !self.seen.insert(asked) {
            return false;
        }
        let uses = self.facts(file).uses.get(&span).cloned();
        uses.unwrap_or_default().into_iter().any(|used| {
            // The whole of what is given holds each property of it.
            let whole = used.path.field.is_none() && used.into.is_none();
            if used.path.parameter != parameter
                || !(used.path.field.as_deref() == field || (whole && field.is_some()))
            {
                return false;
            }
            let request = self.facts(file).requests.get(&used.call).copied();
            let name = used.callee.last().map_or("", String::as_str);
            let is_the_url = match used.into.as_deref() {
                // `xhr.open(method, url)`.
                None if name == "open" => used.position == 1,
                None => used.position == 0 && (request.is_some() || SENDERS.contains(&name)),
                Some(into) => {
                    (request.is_some() || SENDERS.contains(&name)) && URL_KEYS.contains(&into)
                }
            };
            if is_the_url {
                // `axios.get(path)` on an instance that has a base.
                let on_a_base =
                    used.rebased || request.is_some_and(|request| !is_undecided(request));
                if !changed || on_a_base || self.is_changed(file, &used.path) {
                    return true;
                }
            }
            let into = if whole { field } else { used.into.as_deref() };
            let Some(next) = self.called(file, &used.callee, used.called, used.call) else {
                return false;
            };
            let at = (used.position, into);
            if !changed || !self.is_changed(file, &used.path) {
                return self.sends(next, at, changed);
            }
            self.sends(next, at, false)
        })
    }

    /// Whether something stands before a path by the end of `flow`.
    fn is_changed(&mut self, file: &'a FileAnalysis, flow: &'a PathFlow) -> bool {
        flow.changed
            || !flow
                .before
                .iter()
                .all(|before| self.is_nothing(file, before))
            || !flow.through.iter().all(|step| {
                let function = self.called(file, &step.callee, step.called, step.at);
                function.is_some_and(|function| {
                    self.gives_back(function, (step.position, step.into.as_deref()))
                })
            })
    }

    /// Whether `function` gives back what it is given at a position with
    /// nothing before it.
    fn gives_back(&mut self, (file, span): Function<'a>, (parameter, field): Position<'a>) -> bool {
        // One that comes back to itself adds what its other returns do.
        if self.open.len() >= MAX_STEPS || !self.open.insert((file.path.as_str(), span)) {
            return true;
        }
        let returns = self.facts(file).returns.get(&span).cloned();
        let mut any = false;
        let mut same = true;
        for flow in returns.unwrap_or_default() {
            if flow.parameter == parameter
                && (flow.field.as_deref() == field || (flow.field.is_none() && field.is_some()))
            {
                any = true;
                same = same && !self.is_changed(file, flow);
            }
        }
        self.open.remove(&(file.path.as_str(), span));
        any && same
    }

    /// Whether what stands before a path in `file` is nothing.
    fn is_nothing(&mut self, file: &'a FileAnalysis, before: &PathBefore) -> bool {
        match before {
            PathBefore::Constant(names) => {
                let Some((first, rest)) = names.split_first() else {
                    return false;
                };
                let Resolution::Declared { file, name, .. } =
                    self.modules.resolve_typescript(file, first)
                else {
                    return false;
                };
                let Some(declaring) = self.modules.file(&file) else {
                    return false;
                };
                let mut nothing = declaring.path_facts.nothing.iter();
                nothing.any(|known| {
                    known
                        .split_first()
                        .is_some_and(|(known, more)| *known == name && more == rest)
                })
            }
            PathBefore::Default { of, position } => {
                let files = self.files;
                let most = self.fewest.get_or_insert_with(|| most_arguments(files));
                most.get(of.as_str())
                    .is_some_and(|most| *most <= *position as usize)
            }
        }
    }

    fn facts(&mut self, file: &'a FileAnalysis) -> &Facts<'a> {
        self.facts.entry(file.path.as_str()).or_insert_with(|| {
            let mut uses: HashMap<Span, Vec<&PathUse>> = HashMap::new();
            for used in &file.path_facts.uses {
                uses.entry(used.path.function).or_default().push(used);
            }
            let mut returns: HashMap<Span, Vec<&PathFlow>> = HashMap::new();
            for flow in &file.path_facts.returns {
                returns.entry(flow.function).or_default().push(flow);
            }
            let requests = file.http_calls.iter();
            Facts {
                uses,
                returns,
                requests: requests.map(|request| (request.span, request)).collect(),
            }
        })
    }

    /// The function `path` calls at `at`, when it is one of this project:
    /// `known` when the parser found it in the file.
    fn called(
        &mut self,
        file: &'a FileAnalysis,
        path: &[String],
        known: Option<Span>,
        at: Span,
    ) -> Option<Function<'a>> {
        if let Some(known) = known {
            return Some((file, known));
        }
        match path {
            [] => None,
            [first, ..] if first.is_empty() => None,
            [name] => {
                let Resolution::Declared { file, name, .. } =
                    self.modules.resolve_typescript(file, name)
                else {
                    return None;
                };
                let file = self.modules.file(&file)?;
                let functions = file.handed_on.functions.iter();
                let mut named =
                    functions.filter(|function| function.bound && function.name == name);
                // The outermost: one inside another function is not exported.
                let first = named.next()?;
                named
                    .all(|other| contains(first.span, other.span))
                    .then_some((file, first.span))
            }
            [this, member] if this == "this" || this == "super" => {
                let own = self.receivers.own_method(file, at, member, this == "super");
                own.or_else(|| {
                    // An object's own, or a class's inside a function: the one
                    // function of that name in the file, if there is one.
                    let functions = file.handed_on.functions.iter();
                    let mut named =
                        functions.filter(|function| !function.bound && &function.name == member);
                    let only = named.next().filter(|_| this == "this")?;
                    named.next().is_none().then_some((file, only.span))
                })
            }
            [first, .., member] => {
                if let Some((file, declared)) = self.receivers.member_function_at(file, path) {
                    return Some((file, function_in(file, declared, member)?));
                }
                self.called_on_default(file, first, path)
            }
        }
    }

    /// The function `path` calls when its first name is a module's default
    /// export: `import api from './http'`.
    fn called_on_default(
        &mut self,
        file: &'a FileAnalysis,
        first: &str,
        path: &[String],
    ) -> Option<Function<'a>> {
        let module = self.default_of(file, first, 0)?;
        let member = path.last()?;
        let mut made = module.handed_on.made.iter();
        let exported = made.find(|made| made.name == "default" && !made.called);
        if let Some([only]) = exported.map(|made| made.from.as_slice())
            && let [name] = only.as_slice()
        {
            // `export default api`.
            let mut path = path.to_vec();
            path[0].clone_from(name);
            let (file, declared) = self.receivers.member_function_at(module, &path)?;
            return Some((file, function_in(file, declared, member)?));
        }
        // `export default { get }`, `export default new Http()`: the one
        // function of that name there, if there is one.
        let functions = module.handed_on.functions.iter();
        let mut named = functions.filter(|function| !function.bound && &function.name == member);
        let only = named.next()?;
        named.next().is_none().then_some((module, only.span))
    }

    /// The module whose default export `name` is in `file`: imported as such,
    /// or by the name another module gives it, `export { default as api }`.
    fn default_of(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        hops: usize,
    ) -> Option<&'a FileAnalysis> {
        const MOST: usize = 4;
        if hops > MOST {
            return None;
        }
        for import in &file.imports {
            if import.default_name.as_deref() == Some(name) {
                return self.modules.imported_module(file, &import.specifier);
            }
            let mut named = import.named.iter();
            let named = named.find(|n| n.local.as_ref().unwrap_or(&n.imported) == name);
            if let Some(named) = named {
                let module = self.modules.imported_module(file, &import.specifier)?;
                if named.imported == "default" {
                    return Some(module);
                }
                return self.default_of(module, &named.imported, hops + 1);
            }
        }
        None
    }
}

/// The most arguments each function or class is called with, by its last name.
/// A call that spreads some may give any number.
fn most_arguments(files: &[FileAnalysis]) -> HashMap<&str, usize> {
    let mut most: HashMap<&str, usize> = HashMap::new();
    let scripts = files
        .iter()
        .filter(|file| file.language != SourceLanguage::Python);
    for call in scripts.flat_map(|file| &file.calls) {
        let name = match &call.callee {
            Callee::Identifier { name } => name,
            Callee::Member { property, .. } => property,
        };
        let count = most.entry(name).or_default();
        *count = (*count).max(call.argument_count as usize);
    }
    most
}

/// The function a declaration at `declared` holds.
fn function_in(file: &FileAnalysis, declared: Span, name: &str) -> Option<Span> {
    let functions = file.handed_on.functions.iter();
    let mut within: Vec<_> = functions
        .filter(|function| contains(declared, function.span))
        .collect();
    within.sort_by_key(|function| (function.span.start_line, function.span.start_column));
    let named = within.iter().find(|function| function.name == name);
    named.or(within.first()).map(|function| function.span)
}
