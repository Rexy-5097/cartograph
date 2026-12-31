//! The functions `FastAPI` calls before an endpoint (#318).
//!
//! ```text
//! @router.get("/orders", dependencies=[Depends(verify_key)])
//! def read_orders(user: CurrentUser): ...
//!        ─► read_orders ──Call──► verify_key
//!        ─► read_orders ──Call──► get_current_user, through `CurrentUser`
//! ```
//!
//! Only `FastAPI` reads a signature this way: a function that is called directly
//! gets the `Depends` object. So the walk starts at the endpoints and goes from
//! one dependency to the next, and no other signature is looked at.
//!
//! An endpoint gets edges to what is stated for it: by its own signature, and by
//! the `dependencies=` of its route, of its router and of what that is included
//! in ([`Level`]). What a dependency depends on hangs off the dependency.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_parser::depends::{
    DependsCallable, DependsEndpoint, DependsList, DependsName, DependsParameter, DependsValue,
    EndpointHandler, ROUTE_DECORATORS,
};
use cartograph_parser::model::{FileAnalysis, Span, Symbol, SymbolKind};

use super::callables::{Callables, Runs};
use super::{FunctionId, ResolvedCall, Said, Site, Target, visit};
use crate::client_trace::MAX_CALL_HOPS;
use crate::dispatch::is_named_as_a_test;
use crate::handlers::HandlerIndex;
use crate::imports::ModuleIndex;
use crate::routers::{Holds, LevelOf, RouterIndex};

/// How many names are followed from a parameter or a list to a `Depends(…)`.
const MAX_ALIASES: usize = 8;

/// Every dependency of an endpoint, or of another dependency, that is followed
/// to a function of the project.
#[derive(Default)]
pub struct Dependencies {
    pub(super) calls: Vec<ResolvedCall>,
}

impl Dependencies {
    /// Follows the dependencies of every endpoint in `files`.
    #[must_use]
    pub fn find(
        files: &[FileAnalysis],
        modules: &ModuleIndex<'_>,
        handlers: &HandlerIndex,
        routers: &RouterIndex,
    ) -> Self {
        if !files.iter().any(|file| !file.depends.endpoints.is_empty())
            || !files.iter().any(states_a_dependency)
        {
            return Self::default();
        }
        let mut walk = Walk::new(modules);
        walk.read_overrides(files);
        walk.read_endpoints(files, handlers, routers);
        walk.read_signatures();
        // The first of two for one edge is its evidence: what assumes less.
        walk.calls.sort_by_key(|call| match &call.said {
            Said::Fastapi { assumes, .. } => assumes.len(),
            Said::Calls => 0,
        });
        Self { calls: walk.calls }
    }

    /// The functions a dependency may end at: those that reach an ORM access in
    /// fewer than [`MAX_CALL_HOPS`] steps, given the functions that calls alone
    /// reach one from.
    ///
    /// Kept apart from those. `load()` in the code calls `load` and nothing
    /// else, whatever `FastAPI` would call before it.
    pub(super) fn reaching(
        &self,
        by_calls: &HashMap<FunctionId, usize>,
    ) -> HashMap<FunctionId, usize> {
        let mut reaching = by_calls.clone();
        if self.calls.is_empty() {
            return reaching;
        }
        for _ in 1..MAX_CALL_HOPS {
            let mut nearer = Vec::new();
            for call in &self.calls {
                let Some(hops) = reaching.get(&call.to.id).map(|hops| hops + 1) else {
                    continue;
                };
                if hops < MAX_CALL_HOPS && reaching.get(&call.from).is_none_or(|now| hops < *now) {
                    nearer.push((call.from.clone(), hops));
                }
            }
            if nearer.is_empty() {
                break;
            }
            for (function, hops) in nearer {
                let now = reaching.entry(function).or_insert(hops);
                *now = hops.min(*now);
            }
        }
        reaching
    }
}

/// Whether anything in `file` is a `Depends(…)`.
fn states_a_dependency(file: &FileAnalysis) -> bool {
    fn states(value: &DependsValue) -> bool {
        match value {
            DependsValue::Marker { .. } => true,
            DependsValue::Annotated { rest: items, .. } | DependsValue::List(items) => {
                items.iter().any(states)
            }
            DependsValue::Name { .. } | DependsValue::Unread => false,
        }
    }
    let facts = &file.depends;
    let parameters = facts.parameters.iter();
    parameters
        .flat_map(|p| p.default.iter().chain(&p.annotation))
        .chain(facts.names.iter().map(|name| &name.value))
        .chain(facts.lists.iter().map(|list| &list.value))
        .chain(
            facts
                .endpoints
                .iter()
                .filter_map(|e| e.dependencies.as_ref()),
        )
        .any(states)
}

/// A `Depends(…)` as it is stated for one parameter or one place of a list.
struct Stated<'a> {
    /// What it is given, with the file and the place that is read at.
    called: (&'a FileAnalysis, &'a DependsCallable, Site),
    /// The class that `Depends()` leaves out.
    class: Option<(&'a FileAnalysis, &'a str, Site)>,
    /// The name it is reached by, and where that is given its value.
    through: Option<Through<'a>>,
}

#[derive(Clone, Copy)]
struct Through<'a> {
    file: &'a FileAnalysis,
    name: &'a DependsName,
    /// Whether a `type X = …` declares it, and no assignment.
    by_a_statement: bool,
}

/// The function that one place of a `dependencies=` names.
#[derive(Clone)]
struct Listed<'a> {
    runs: Runs<'a>,
    line: Span,
    through: Option<Through<'a>>,
}

/// What each file says, by where it says it.
#[derive(Default)]
struct Facts<'a> {
    parameters: HashMap<Span, Vec<&'a DependsParameter>>,
    names: HashMap<Span, &'a DependsName>,
    lists: HashMap<Span, &'a DependsList>,
}

/// A function whose signature `FastAPI` reads.
#[derive(Clone)]
struct Signature<'a> {
    file: &'a FileAnalysis,
    function: &'a Symbol,
    /// The decorators that `FastAPI` sees in place of the function.
    behind: Vec<String>,
}

type Place<'a> = (&'a str, Span);

struct Walk<'a, 'i> {
    callables: Callables<'a, 'i>,
    facts: HashMap<&'a str, Rc<Facts<'a>>>,
    /// What an application replaces.
    replaced: HashSet<FunctionId>,
    /// The first place that replaces something this analysis cannot name.
    unread_override: Option<String>,
    /// The functions whose signatures are read, in the order they were met,
    /// and the place of each.
    signatures: Vec<Signature<'a>>,
    met: HashMap<Place<'a>, usize>,
    /// What each list of a router or an inclusion names.
    listed: HashMap<Place<'a>, Rc<[Listed<'a>]>>,
    /// The functions that each name for a list stands for.
    named: HashMap<Place<'a>, Rc<[Runs<'a>]>>,
    calls: Vec<ResolvedCall>,
}

impl<'a, 'i> Walk<'a, 'i> {
    fn new(modules: &'i ModuleIndex<'a>) -> Self {
        Self {
            callables: Callables::new(modules),
            facts: HashMap::new(),
            replaced: HashSet::new(),
            unread_override: None,
            signatures: Vec::new(),
            met: HashMap::new(),
            listed: HashMap::new(),
            named: HashMap::new(),
            calls: Vec::new(),
        }
    }

    // ── Overrides ────────────────────────────────────────────────────

    /// What the application itself replaces, `app.dependency_overrides[f] = g`:
    /// `f` may never run. A test does that for its own application.
    fn read_overrides(&mut self, files: &'a [FileAnalysis]) {
        for file in files.iter().filter(|file| !is_named_as_a_test(&file.path)) {
            for replaced in &file.depends.overrides {
                let known = match &replaced.of {
                    // A new object, which nothing else can name.
                    DependsCallable::Made { .. } => continue,
                    DependsCallable::Name(name) if self.callables.is_foreign(file, name) => {
                        continue;
                    }
                    written => {
                        let written = (file, written, Site::of(replaced.at));
                        let object = self.callables.callable(written, None);
                        object.and_then(|object| object.known_by)
                    }
                };
                match known {
                    Some(id) => {
                        self.replaced.insert(id);
                    }
                    None if self.unread_override.is_none() => {
                        let line = replaced.at.start_line;
                        self.unread_override = Some(format!("{}:{line}", file.path));
                    }
                    None => {}
                }
            }
        }
    }

    // ── Endpoints ────────────────────────────────────────────────────

    fn read_endpoints(
        &mut self,
        files: &'a [FileAnalysis],
        handlers: &HandlerIndex,
        routers: &RouterIndex,
    ) {
        for file in files {
            for endpoint in &file.depends.endpoints {
                let Some((at, function, behind)) = self.function_of(file, endpoint, handlers)
                else {
                    continue;
                };
                if let Some(value) = &endpoint.dependencies {
                    for one in self.list(file, value, Site::of(endpoint.at)) {
                        self.link_listed((at, function), file, &one, "the route", None);
                    }
                }
                for holds in routers.levels_of(&file.path, endpoint.at) {
                    self.link_level((at, function), holds);
                }
                self.meet(at, function, behind);
            }
        }
    }

    /// The function an endpoint serves, the file it is in, and what stands
    /// between it and the route.
    fn function_of(
        &mut self,
        file: &'a FileAnalysis,
        endpoint: &'a DependsEndpoint,
        handlers: &HandlerIndex,
    ) -> Option<(&'a FileAnalysis, &'a Symbol, Vec<String>)> {
        let reference = match &endpoint.handler {
            EndpointHandler::Function(span) => {
                let function = self.callables.function_at(file, *span)?;
                return Some((file, function, endpoint.wrapped_by.clone()));
            }
            EndpointHandler::Reference(reference) => reference,
        };
        let (at, function) = if let Some(handler) = handlers.registered(&file.path, endpoint.at) {
            let at = self.callables.modules.file(&handler.file)?;
            let mut symbols = at.symbols.iter();
            let function = symbols
                .find(|s| s.qualified == handler.name && s.span.start_line == handler.line)?;
            (at, function)
        } else {
            // A websocket's is no route that a request is matched with.
            let declared = self
                .callables
                .declared(file, reference, Site::of(endpoint.at))?;
            (declared.file, declared.symbol)
        };
        let is_function = matches!(function.kind, SymbolKind::Function | SymbolKind::Method);
        // `@router.get(…)` gives back the function it is put on.
        let is_route = |decorator: &str| {
            let method = decorator.rsplit_once('.').map(|(_, method)| method);
            method.is_some_and(|method| ROUTE_DECORATORS.contains(&method))
        };
        let mut behind = function.decorators.clone();
        behind.retain(|decorator| !is_route(decorator));
        is_function.then_some((at, function, behind))
    }

    /// Notes that `FastAPI` reads the signature of `function`. Of two routes on
    /// one function, that with less in between says more.
    fn meet(&mut self, file: &'a FileAnalysis, function: &'a Symbol, behind: Vec<String>) {
        match self.met.entry((&file.path, function.span)) {
            Entry::Vacant(place) => {
                place.insert(self.signatures.len());
                self.signatures.push(Signature {
                    file,
                    function,
                    behind,
                });
            }
            Entry::Occupied(place) => {
                let same = &mut self.signatures[*place.get()];
                if behind.len() < same.behind.len() {
                    same.behind = behind;
                }
            }
        }
    }

    // ── Signatures ───────────────────────────────────────────────────

    fn read_signatures(&mut self) {
        let mut next = 0;
        while let Some(signature) = self.signatures.get(next).cloned() {
            next += 1;
            let facts = self.facts(signature.file);
            let parameters = facts.parameters.get(&signature.function.span);
            for parameter in parameters.into_iter().flatten() {
                self.link_parameter(&signature, parameter);
            }
        }
    }

    fn link_parameter(&mut self, signature: &Signature<'a>, parameter: &'a DependsParameter) {
        let Signature { file, function, .. } = signature;
        let Some(stated) = self.stated_by(file, parameter) else {
            return;
        };
        let Some(runs) = self.runs(&stated) else {
            return;
        };
        let to = &runs.symbol.qualified;
        let through = through(stated.through);
        let sentence = format!(
            "FastAPI calls {to} for `{}` of {}{through}",
            parameter.name, function.qualified
        );
        let mut assumes = Vec::new();
        if !signature.behind.is_empty() {
            let behind: Vec<_> = signature.behind.iter().map(|d| format!("`@{d}`")).collect();
            let keep = if behind.len() == 1 { "keeps" } else { "keep" };
            let behind = behind.join(" and ");
            assumes.push(format!("{behind} {keep} the function's parameters"));
        }
        self.link(
            (file, function),
            &runs,
            (file, parameter.at),
            sentence,
            assumes,
        );
    }

    /// The dependency a parameter states: by its default, or by its type.
    fn stated_by(
        &mut self,
        file: &'a FileAnalysis,
        parameter: &'a DependsParameter,
    ) -> Option<Stated<'a>> {
        let site = Site {
            at: parameter.at,
            outside: Some(parameter.function),
        };
        let annotation = parameter.annotation.as_ref();
        let class = match annotation {
            Some(
                DependsValue::Name { name, .. } | DependsValue::Annotated { of: Some(name), .. },
            ) => Some((file, name.as_str(), site)),
            _ => None,
        };
        parameter
            .default
            .as_ref()
            .and_then(|default| self.marker(file, default, class, site))
            .or_else(|| self.annotated(file, annotation?, site, true))
    }

    /// The `Depends(…)` that `value` is, or is a name for.
    fn marker(
        &mut self,
        file: &'a FileAnalysis,
        value: &'a DependsValue,
        class: Option<(&'a FileAnalysis, &'a str, Site)>,
        site: Site,
    ) -> Option<Stated<'a>> {
        let (mut file, mut value, mut site) = (file, value, site);
        let mut first = None;
        for _ in 0..MAX_ALIASES {
            match value {
                DependsValue::Marker { called, .. } => {
                    return Some(Stated {
                        called: (file, called, site),
                        class,
                        through: first,
                    });
                }
                DependsValue::Name { name, .. } => {
                    let held = self.held(file, name, site)?;
                    first = first.or(Some(held));
                    (file, value) = (held.file, &held.name.value);
                    site = Site::of(held.name.at);
                }
                _ => return None,
            }
        }
        None
    }

    /// The dependency an annotation states: the last thing of `FastAPI`'s own in
    /// an `Annotated`. `outermost` is whether it is the whole annotation, where
    /// alone `FastAPI` looks through a `type` statement.
    fn annotated(
        &mut self,
        file: &'a FileAnalysis,
        value: &'a DependsValue,
        site: Site,
        outermost: bool,
    ) -> Option<Stated<'a>> {
        let (mut file, mut value, mut site) = (file, value, site);
        let (mut first, mut looks_through) = (None, outermost);
        for _ in 0..MAX_ALIASES {
            let name = match value {
                DependsValue::Annotated { of, rest } => {
                    let class = of.as_deref().map(|of| (file, of, site));
                    for item in rest.iter().rev() {
                        if let Some(mut stated) = self.marker(file, item, class, site) {
                            stated.through = first.or(stated.through);
                            return Some(stated);
                        }
                        if !self.is_nothing_to_fastapi(file, item, site) {
                            return None;
                        }
                    }
                    looks_through = false;
                    of.as_deref()?
                }
                DependsValue::Name { name, .. } => name,
                _ => return None,
            };
            let held = self.held(file, name, site)?;
            if held.by_a_statement && !std::mem::take(&mut looks_through) {
                return None;
            }
            first = first.or(Some(held));
            (file, value) = (held.file, &held.name.value);
            site = Site::of(held.name.at);
        }
        None
    }

    /// Whether an item of an `Annotated` is certainly none that `FastAPI` reads.
    fn is_nothing_to_fastapi(
        &mut self,
        file: &'a FileAnalysis,
        item: &'a DependsValue,
        site: Site,
    ) -> bool {
        let DependsValue::Name { name, .. } = item else {
            return false;
        };
        let declared = self.callables.declared(file, name, site);
        declared.is_some_and(|d| d.symbol.kind != SymbolKind::Variable)
    }

    /// What the module gives a name that holds a dependency or several.
    fn held(&mut self, file: &'a FileAnalysis, name: &str, site: Site) -> Option<Through<'a>> {
        let declared = self.callables.declared(file, name, site)?;
        let facts = self.facts(declared.file);
        let name = facts.names.get(&declared.symbol.span).copied()?;
        Some(Through {
            file: declared.file,
            name,
            by_a_statement: declared.symbol.value_span.is_none(),
        })
    }

    // ── Lists ────────────────────────────────────────────────────────

    /// The functions that a `dependencies=` names. One that is not read is left
    /// out: the others are called all the same.
    fn list(
        &mut self,
        file: &'a FileAnalysis,
        value: &'a DependsValue,
        site: Site,
    ) -> Vec<Listed<'a>> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            match value {
                DependsValue::Marker { called, at } => {
                    found.extend(self.listed_marker(file, called, site).map(|runs| Listed {
                        runs,
                        line: *at,
                        through: None,
                    }));
                }
                DependsValue::Name { name, at } => {
                    let held = self.held(file, name, site);
                    let held = held.filter(|h| seen.insert((&h.file.path, h.name.at)));
                    if let Some(held) = held {
                        let named = self.named(held);
                        found.extend(named.iter().map(|runs| Listed {
                            runs: runs.clone(),
                            line: *at,
                            through: Some(held),
                        }));
                    }
                }
                // The last is read first, so they come out in order.
                DependsValue::List(items) => pending.extend(items.iter().rev()),
                _ => {}
            }
        }
        found
    }

    /// The functions of a list, or a dependency, that has a name. Read once,
    /// however many routes have the name in theirs.
    fn named(&mut self, held: Through<'a>) -> Rc<[Runs<'a>]> {
        let place = (held.file.path.as_str(), held.name.at);
        if let Some(known) = self.named.get(&place) {
            return Rc::clone(known);
        }
        let mut found = Vec::new();
        let mut seen = HashSet::from([place]);
        let mut pending = vec![(held.file, &held.name.value, Site::of(held.name.at))];
        while let Some((file, value, site)) = pending.pop() {
            visit(1);
            match value {
                DependsValue::Marker { called, .. } => {
                    found.extend(self.listed_marker(file, called, site));
                }
                DependsValue::Name { name, .. } => {
                    let held = self.held(file, name, site);
                    let held = held.filter(|h| seen.insert((&h.file.path, h.name.at)));
                    pending.extend(held.map(|h| (h.file, &h.name.value, Site::of(h.name.at))));
                }
                DependsValue::List(items) => {
                    pending.extend(items.iter().rev().map(|item| (file, item, site)));
                }
                _ => {}
            }
        }
        let found: Rc<[_]> = found.into();
        self.named.insert(place, Rc::clone(&found));
        found
    }

    /// What runs for a `Depends(…)` in a list, where no type stands beside it.
    fn listed_marker(
        &mut self,
        file: &'a FileAnalysis,
        called: &'a DependsCallable,
        site: Site,
    ) -> Option<Runs<'a>> {
        self.runs(&Stated {
            called: (file, called, site),
            class: None,
            through: None,
        })
    }

    /// What the list of a router or an inclusion names, which is read once
    /// however many routes it holds for.
    fn link_level(&mut self, from: (&'a FileAnalysis, &'a Symbol), holds: &Holds) {
        let level = &holds.level;
        let Some(file) = self.callables.modules.file(&level.file) else {
            return;
        };
        let place = (file.path.as_str(), level.on);
        let listed = if let Some(listed) = self.listed.get(&place) {
            Rc::clone(listed)
        } else {
            let list = self.facts(file).lists.get(&level.on).copied();
            let listed = list.map(|list| self.list(file, &list.value, Site::of(level.on)));
            let listed: Rc<[_]> = listed.unwrap_or_default().into();
            self.listed.insert(place, Rc::clone(&listed));
            listed
        };
        if listed.is_empty() {
            return;
        }
        let what = match level.of {
            LevelOf::Application => "application",
            LevelOf::Router => "router",
            LevelOf::Inclusion => "inclusion",
        };
        let of = format!("the {what} at {}:{}", level.file, level.on.start_line);
        for one in listed.iter() {
            self.link_listed(from, file, one, &of, holds.unless.as_deref());
        }
    }

    fn link_listed(
        &mut self,
        from: (&'a FileAnalysis, &'a Symbol),
        file: &'a FileAnalysis,
        listed: &Listed<'a>,
        of: &str,
        unless: Option<&str>,
    ) {
        let sentence = format!(
            "FastAPI calls {} before {}, by `dependencies` of {of}{}",
            listed.runs.symbol.qualified,
            from.1.qualified,
            through(listed.through)
        );
        let assumes = unless.map(|place| {
            format!("the `include_router` at {place} does not mount the router without them")
        });
        self.link(
            from,
            &listed.runs,
            (file, listed.line),
            sentence,
            assumes.into_iter().collect(),
        );
    }

    // ── Edges ────────────────────────────────────────────────────────

    /// The function that runs for a dependency, unless the application replaces
    /// it.
    fn runs(&mut self, stated: &Stated<'a>) -> Option<Runs<'a>> {
        let object = self.callables.callable(stated.called, stated.class)?;
        let known_by = object.known_by.as_ref();
        if known_by.is_some_and(|id| self.replaced.contains(id)) {
            return None;
        }
        object.runs
    }

    fn link(
        &mut self,
        (from_file, from): (&'a FileAnalysis, &'a Symbol),
        runs: &Runs<'a>,
        (at_file, at): (&'a FileAnalysis, Span),
        sentence: String,
        mut assumes: Vec<String>,
    ) {
        self.meet(runs.file, runs.symbol, Vec::new());
        let from_id = (from_file.path.clone(), from.qualified.clone());
        let to = (runs.file.path.clone(), runs.symbol.qualified.clone());
        if from_id == to {
            return;
        }
        if let Some(place) = &self.unread_override {
            assumes.push(format!(
                "`dependency_overrides` at {place} does not replace it"
            ));
        }
        // As the evidence of a call says it.
        let here = format!("declared at {}:", at_file.path);
        let how = runs
            .how
            .replace(&here, "declared in the same file at line ");
        self.calls.push(ResolvedCall {
            from: from_id,
            from_line: from.span.start_line,
            to: Target {
                id: to,
                line: runs.symbol.span.start_line,
                how,
            },
            at_file: at_file.path.clone(),
            at,
            said: Said::Fastapi { sentence, assumes },
        });
    }

    fn facts(&mut self, file: &'a FileAnalysis) -> Rc<Facts<'a>> {
        let facts = self.facts.entry(&file.path).or_insert_with(|| {
            let stated = &file.depends;
            let mut parameters: HashMap<Span, Vec<&DependsParameter>> = HashMap::new();
            for parameter in &stated.parameters {
                parameters
                    .entry(parameter.function)
                    .or_default()
                    .push(parameter);
            }
            Rc::new(Facts {
                parameters,
                names: stated.names.iter().map(|name| (name.at, name)).collect(),
                lists: stated.lists.iter().map(|list| (list.on, list)).collect(),
            })
        });
        Rc::clone(facts)
    }
}

/// The part of the evidence that says so: through `CurrentUser` at
/// app/deps.py:36.
fn through(through: Option<Through<'_>>) -> String {
    through.map_or_else(String::new, |Through { file, name, .. }| {
        let line = name.at.start_line;
        format!(", through `{}` at {}:{line}", name.name, file.path)
    })
}
