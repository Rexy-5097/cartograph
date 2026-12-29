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
//! as before. So is every call whose function cannot be found, or in which no
//! request with the path is found: nothing then says that it is changed.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    FileAnalysis, HttpCallObservation, PathUse, RequestContext, SourceLanguage, Span,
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
            modules,
            receivers: Receivers::new(modules),
            facts: HashMap::new(),
            seen: HashSet::new(),
        };
        let mut rebased: HashMap<String, HashSet<Span>> = HashMap::new();
        for file in files {
            if file.language == SourceLanguage::Python || file.http_calls.is_empty() {
                continue;
            }
            for call in &file.http_calls {
                // `fetch('/x')` states where it goes; so does a request a
                // library's client is known to make.
                if !call.callee.contains('.') || !is_undecided(call) {
                    continue;
                }
                let path: Vec<String> = call.callee.split('.').map(str::to_owned).collect();
                let Some(function) = following.called(file, &path, call.span) else {
                    continue;
                };
                let changes = [None, Some("url")]
                    .into_iter()
                    .any(|field| following.asks(function, (0, field), true));
                if changes {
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
    /// The requests observed.
    requests: HashMap<Span, &'a HttpCallObservation>,
}

struct Following<'i, 'a> {
    modules: &'i ModuleIndex<'a>,
    receivers: Receivers<'i, 'a>,
    facts: HashMap<&'a str, Facts<'a>>,
    /// The functions asked for the request being followed.
    seen: HashSet<(&'a str, Span, u32, Option<&'a str>, bool)>,
}

impl<'a> Following<'_, 'a> {
    /// Whether `function` sends what it is given at `position`: with something
    /// put before it when `changed`, or in any way.
    fn asks(&mut self, function: Function<'a>, position: Position<'a>, changed: bool) -> bool {
        self.seen.clear();
        self.sends(function, position, changed)
    }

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
        let facts = self.facts(file);
        let uses = facts.uses.get(&span).cloned().unwrap_or_default();
        uses.into_iter().any(|used| {
            // The whole of what is given holds each property of it.
            let whole = used.field.is_none() && used.into.is_none();
            if used.parameter != parameter
                || !(used.field.as_deref() == field || (whole && field.is_some()))
            {
                return false;
            }
            let request = self.facts(file).requests.get(&used.call).copied();
            let name = used.callee.last().map_or("", String::as_str);
            if request.is_some() || SENDERS.contains(&name) {
                let is_the_url = match used.into.as_deref() {
                    None => used.position == 0,
                    Some(into) => URL_KEYS.contains(&into),
                };
                // `axios.get(path)` on an instance that has a base.
                let on_a_base = request.is_some_and(|request| !is_undecided(request));
                if is_the_url && (!changed || used.changed || on_a_base) {
                    return true;
                }
            }
            // `xhr.open(method, url)`.
            if name == "open" && used.position == 1 && (!changed || used.changed) {
                return true;
            }
            let into = if whole { field } else { used.into.as_deref() };
            self.called(file, &used.callee, used.call)
                .is_some_and(|next| {
                    self.sends(next, (used.position, into), changed && !used.changed)
                })
        })
    }

    fn facts(&mut self, file: &'a FileAnalysis) -> &Facts<'a> {
        self.facts.entry(file.path.as_str()).or_insert_with(|| {
            let mut uses: HashMap<Span, Vec<&PathUse>> = HashMap::new();
            for used in &file.path_uses {
                uses.entry(used.function).or_default().push(used);
            }
            let requests = file.http_calls.iter();
            Facts {
                uses,
                requests: requests.map(|request| (request.span, request)).collect(),
            }
        })
    }

    /// The function `path` calls at `at`, when it is one of this project.
    fn called(
        &mut self,
        file: &'a FileAnalysis,
        path: &[String],
        at: Span,
    ) -> Option<Function<'a>> {
        match path {
            [] => None,
            [name] => {
                // The nearest around the call: a factory's own `request`.
                let functions = file.handed_on.functions.iter();
                let near = functions
                    .filter(|function| function.bound && &function.name == name)
                    .map(|function| function.span)
                    .filter(|span| !contains(*span, at))
                    .min_by_key(|span| at.start_line.abs_diff(span.start_line));
                if let Some(near) = near {
                    return Some((file, near));
                }
                match self.modules.resolve_typescript(file, name) {
                    Resolution::Declared { file, name, .. } => {
                        let file = self.modules.file(&file)?;
                        let functions = file.handed_on.functions.iter();
                        let mut named =
                            functions.filter(|function| function.bound && function.name == name);
                        let only = named.next()?;
                        named.next().is_none().then_some((file, only.span))
                    }
                    _ => None,
                }
            }
            [this, member] if this == "this" => {
                let (file, declared) = self.receivers.own_method(file, at, member)?;
                Some((file, function_in(file, declared, member)?))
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
        let mut imports = file.imports.iter();
        let import = imports.find(|import| import.default_name.as_deref() == Some(first))?;
        let module = self.modules.imported_module(file, &import.specifier)?;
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
