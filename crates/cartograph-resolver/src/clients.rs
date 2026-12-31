//! The base URL an HTTP client puts in front of a request (#247, #248).
//!
//! `client.get("/user")` on `httpx.Client(base_url="https://api.github.com")`
//! is a request to that host, and `client.GET("/users")` on
//! `createClient({ baseUrl: "/api/v1" })` one to `/api/v1/users`. The call
//! says neither. This follows the receiver to what built it: through local
//! names, `with`, `self`/`this`, factories, pytest fixtures, `Depends(…)`,
//! the arguments a function is called with, and imports.
//!
//! What is found decides the request:
//!
//! - **No base**, or nothing that says there is one: read as before, at the
//!   path it wrote. A receiver that cannot be followed is in this group.
//!   Nothing shows it carries a base, and most of them are test clients.
//! - **One literal base**, on a client of a library whose joining rule is
//!   known here: composed, as [`RequestContext::ClientBase`]. An absolute one
//!   composes to an absolute URL, which never matches a local route.
//! - **A base that is not known**: not a literal, set or changed after the
//!   client was built, different on different ways to the call, or on a client
//!   whose joining rule is not known. Refused, as
//!   [`RequestContext::ClientBaseUnresolved`].
//!
//! A client that calls an application object in its own process
//! (`TestClient(app)`, `httpx.AsyncClient(transport=ASGITransport(app=app),
//! base_url="http://test")`) sends nothing to the host its base names, so only
//! the base's path counts.
//!
//! The same following tells that a call is no request at all, because its
//! receiver is a `Map`, a cache or a router (#324): see [`SENDS_NOTHING`].
//!
//! Axios instances are [`AxiosBases`](crate::AxiosBases)' to decide, which
//! also tracks what changes their `defaults`. Only a request it says nothing
//! of is asked about here, such as one on a parameter an instance is passed
//! for. It is refused when the instance has a base, and never composed.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_parser::clients::{
    BASE_KEYS, ClientBinding, ClientCall, ClientExpr, ClientFacts, ClientObject, ClientPass,
    ClientRequest, ClientScope, ScopeKind,
};
use cartograph_parser::model::{
    FileAnalysis, HttpCallObservation, HttpMethodHint, RequestContext, Span, SymbolKind,
    TemplatePart, UrlObservation,
};

use crate::dynamic::{ExportedConstants, resolve_url, scope_for_file_in};
use crate::packages::Followed;
use crate::{ModuleIndex, Scope};

/// How many [`Question`]s deep a receiver is followed to what built it.
const MAX_DEPTH: usize = 32;

/// The Python packages whose clients are known here; see [`library_of`].
const LIBRARY_PACKAGES: [&str; 5] = [
    "httpx",
    "aiohttp",
    "starlette",
    "fastapi",
    "requests_toolbelt",
];

/// What sends no request, though it has methods called `get`, `post` or
/// `delete`: what the language and the browser keep values in, packages that
/// store them, and packages that answer requests. Each stands for all it holds.
///
/// A package that is not here may be the SDK of a service.
const SENDS_NOTHING: [&str; 38] = [
    "globalThis.FormData",
    "globalThis.Headers",
    "globalThis.Map",
    "globalThis.ReadonlyMap",
    "globalThis.ReadonlySet",
    "globalThis.Set",
    "globalThis.URL",
    "globalThis.URLSearchParams",
    "globalThis.WeakMap",
    "globalThis.WeakSet",
    "globalThis.caches",
    // Node's module for `URL` and `URLSearchParams`, and its older name.
    "node:url",
    "url",
    // Values by key.
    "@nestjs/cache-manager",
    "@upstash/redis",
    "@vercel/kv",
    "cache-manager",
    "django.core.cache",
    "immutable",
    "ioredis",
    "js-cookie",
    "keyv",
    "lru-cache",
    "next/headers",
    "next/navigation",
    "node-cache",
    "quick-lru",
    "redis",
    "swr",
    // Routes.
    "@koa/router",
    "elysia",
    "express",
    "fastify",
    "hono",
    "itty-router",
    "koa-router",
    "polka",
    "restify",
];

/// Properties of those that send none either: `useRef(new Map()).current`.
const INERT_MEMBERS: [&str; 5] = ["cache", "current", "headers", "searchParams", "value"];

/// How a client joins its base and a relative URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    /// With exactly one `/` between them: httpx, ky, got.
    Slash,
    /// As text: openapi-fetch, which drops the base's trailing `/`, and
    /// wretch, which does not.
    Text,
    /// As a browser resolves a link: aiohttp, `BaseUrlSession`. `/orders`
    /// replaces the base's path.
    Link,
}

/// What a client puts in front of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Base {
    /// Nothing.
    None,
    /// `/`, which a rooted path already has and `orders` does not (#265).
    Root,
    /// This, joined this way.
    Literal(String, Join),
    /// What the caller of a function gives for a parameter: the function's scope
    /// (see [`address`]), the parameter's index, and how its text is read.
    Parameter(usize, usize, Reading),
    /// Something that is not known.
    Unknown,
}

impl Base {
    /// Whether nothing comes before the `/` a path starts with.
    fn is_empty(&self) -> bool {
        matches!(self, Self::None | Self::Root)
    }
}

/// The text of the origin of the page a script runs in, which no source writes.
/// It has no path, as `""` has none, but `orders` after it is below the root.
const PAGE_ORIGIN: &str = "\0";

/// How a base's text is read: for which library, and whether by a client that
/// calls an application object; see [`ClientBases::in_process`].
type Reading = (Library, Option<bool>);

/// A library client's constructors, as far as reading a base needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Library {
    Httpx,
    /// Starlette's `TestClient`, `FastAPI`'s re-export of it included.
    TestClient,
    /// Clients that join as [`Join::Link`], by first argument or keyword.
    Link,
    OpenApiFetch,
    Ky,
    Got,
    Wretch,
}

/// Which client a value is, for the statements that change one: where it is
/// built, or the class (its scope, plus one) whose objects it stands for.
type Identity<'a> = (&'a str, Span, usize);

/// A place in no file: no line is numbered 0.
const NOWHERE: Span = Span {
    start_line: 0,
    start_column: 0,
    end_line: 0,
    end_column: 0,
};

/// What an expression was followed to.
#[derive(Debug, Clone, PartialEq)]
enum Value<'a> {
    /// A library's client.
    Client {
        at: Identity<'a>,
        library: Option<Library>,
        base: Base,
    },
    /// An object of a project class.
    Object(Place<'a>),
    /// A project class.
    Class(Place<'a>),
    /// A project function; `bound` when its first parameter is supplied.
    Function(Place<'a>, bool),
    /// A project module, by path.
    Module(&'a str),
    /// An object literal: `{ users: createClient({ baseUrl }) }`.
    Record(&'a ClientObject, Place<'a>),
    /// Something of a package: `httpx.Client`, `ky.default`.
    Package(String),
    /// `httpx.ASGITransport(…)`: requests go to an application object.
    InProcess,
    /// A string that is known: a base, returned or yielded.
    Text(String),
    /// An object that sends no request, whatever its methods are called: a
    /// `Map`, or one of a package in [`SENDS_NOTHING`].
    Inert,
    /// `None`: no request is sent on it.
    Nothing,
    /// Not followed.
    Unknown,
}

/// A scope of a file.
#[derive(Debug, Clone, Copy)]
struct Place<'a> {
    file: &'a FileAnalysis,
    scope: usize,
}

impl PartialEq for Place<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.scope == other.scope && self.file.path == other.file.path
    }
}

impl Eq for Place<'_> {}

impl<'a> Place<'a> {
    fn facts(self) -> &'a ClientFacts {
        &self.file.clients
    }

    fn get(self) -> &'a ClientScope {
        &self.file.clients.scopes[self.scope]
    }

    fn at(self, scope: usize) -> Self {
        Self {
            file: self.file,
            scope,
        }
    }
}

/// Every value an expression may have, without duplicates.
type Values<'a> = Vec<Value<'a>>;

/// A question asked while following a receiver.
///
/// Whatever can lead back to itself — a name bound to itself, classes that
/// extend each other, modules that star-import each other — or be reached in
/// more ways than one is asked through [`ClientBases::ask`], which answers it
/// once. An expression is known by its address in the facts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Question<'a> {
    /// What a function's parameter holds.
    Param(&'a str, usize, usize),
    /// What a function returns.
    Returns(&'a str, usize),
    /// What a scope binds a name to.
    Name(&'a str, usize, String),
    /// What one binding gives.
    Binding(usize),
    /// What a module gives another by a name.
    Member(&'a str, String),
    /// An attribute of a class.
    Attribute(&'a str, usize, String),
    /// The client a class is, when the call at the address builds it.
    Subclass(&'a str, usize, usize),
    /// What a call gives.
    Call(usize),
    /// What a call that hands something over calls.
    Callee(usize),
}

/// The answer to a [`Question`].
#[derive(Debug)]
struct Answer<'a> {
    values: Values<'a>,
    /// The depth of the outermost question it was reached under that was still
    /// being answered, if it is partial for that: it holds until that one is.
    until: Option<usize>,
}

/// What every module says about its clients, for deciding one request's base.
pub struct ClientBases<'a> {
    modules: &'a ModuleIndex<'a>,
    exported: &'a ExportedConstants,
    files: HashMap<&'a str, &'a FileAnalysis>,
    /// The calls that hand something over, by the last name of what they call.
    passes: HashMap<&'a str, Vec<(&'a FileAnalysis, &'a ClientPass)>>,
    /// Clients some statement gives another base.
    rebased: HashSet<Identity<'a>>,
    /// Clients something is added to that may rewrite their requests.
    rewritten: HashSet<Identity<'a>>,
    /// Whether those two are complete, so that a client is what is known of its
    /// base, and where it was built no longer matters.
    settled: bool,
    requests: HashMap<(&'a str, Span), &'a ClientRequest>,
    /// The pytest fixtures of each file, by the name they are requested by.
    fixtures: HashMap<(&'a str, &'a str), Vec<usize>>,
    /// The classes that extend others, by each name they bind.
    extending: HashMap<&'a str, Vec<Place<'a>>>,
    /// The files a test's fixtures are looked for in, by the test's file.
    fixture_files: RefCell<HashMap<&'a str, Rc<Vec<&'a FileAnalysis>>>>,
    constants: RefCell<HashMap<&'a str, Rc<Scope>>>,
    answers: RefCell<HashMap<Question<'a>, Answer<'a>>>,
    /// The questions being answered, with their depth.
    asking: RefCell<HashMap<Question<'a>, usize>>,
    /// The partial answers, in the order they were given.
    partial: RefCell<Vec<Question<'a>>>,
    /// The outermost question met again while it was being answered, by depth,
    /// since the current one was asked.
    met: Cell<Option<usize>>,
    /// How many expressions were followed.
    #[cfg(test)]
    followed: Cell<usize>,
}

impl<'a> ClientBases<'a> {
    /// Reads every module's client facts.
    #[must_use]
    pub fn build(
        analyses: &'a [FileAnalysis],
        modules: &'a ModuleIndex<'a>,
        exported: &'a ExportedConstants,
    ) -> Self {
        let mut bases = Self {
            modules,
            exported,
            files: analyses.iter().map(|f| (f.path.as_str(), f)).collect(),
            passes: HashMap::new(),
            rebased: HashSet::new(),
            rewritten: HashSet::new(),
            settled: false,
            requests: HashMap::new(),
            fixtures: HashMap::new(),
            extending: HashMap::new(),
            fixture_files: RefCell::default(),
            constants: RefCell::default(),
            answers: RefCell::default(),
            asking: RefCell::default(),
            partial: RefCell::default(),
            met: Cell::new(None),
            #[cfg(test)]
            followed: Cell::new(0),
        };
        for file in analyses {
            for request in &file.clients.requests {
                bases.requests.insert((&file.path, request.span), request);
            }
            for (index, scope) in file.clients.scopes.iter().enumerate() {
                if let Some(name) = &scope.fixture {
                    let named = bases.fixtures.entry((&file.path, name)).or_default();
                    named.push(index);
                }
                if scope.kind == ScopeKind::Class && !scope.bases.is_empty() {
                    for name in scope.bindings.keys() {
                        let classes = bases.extending.entry(name).or_default();
                        classes.push(Place { file, scope: index });
                    }
                }
            }
            for pass in &file.clients.passes {
                if let Some(name) = called_name(file, pass) {
                    bases.passes.entry(name).or_default().push((file, pass));
                }
            }
        }
        for file in analyses {
            for change in &file.clients.changes {
                let place = Place {
                    file,
                    scope: change.scope,
                };
                for value in bases.follow(&change.client, place, Some(change.at)) {
                    let at = match value {
                        Value::Client { at, .. } => at,
                        // `self.base_url = …` in a client's own subclass.
                        Value::Object(class) => match bases.subclass_client(class, None) {
                            Some(Value::Client { at, .. }) => at,
                            _ => continue,
                        },
                        _ => continue,
                    };
                    if change.sets {
                        bases.rebased.insert(at);
                    } else {
                        bases.rewritten.insert(at);
                    }
                }
            }
        }
        // What was found on the way names each client by where it was built.
        bases.answers.borrow_mut().clear();
        bases.settled = true;
        bases
    }

    /// The request context `call`, in `file`, is sent on when its client says
    /// so; `None` to keep the reading it has. `url` is the call's URL as
    /// resolved so far.
    #[must_use]
    pub fn context(
        &self,
        file: &FileAnalysis,
        call: &HttpCallObservation,
        url: &UrlObservation,
    ) -> Option<RequestContext> {
        let file = *self.files.get(file.path.as_str())?;
        let request = *self.requests.get(&(file.path.as_str(), call.span))?;
        // The call names its own host, which no base comes before.
        if leading_text(url).is_some_and(is_absolute) {
            return None;
        }
        let place = Place {
            file,
            scope: request.scope,
        };
        let mut values = self.follow(&request.receiver, place, Some(request.span));
        values.retain(|value| *value != Value::Nothing);
        let library = values.iter().find_map(|value| match value {
            Value::Client { library, .. } => *library,
            Value::Package(name) => library_of(name),
            _ => None,
        });
        let rooted = leading_text(url).is_some_and(|text| text.starts_with('/'));
        let mut bases: Vec<Base> = Vec::new();
        for value in &values {
            let base = match self.base_of(value) {
                Base::Root if rooted => Base::None,
                base => base,
            };
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
        if options_set_base(request, call, library) {
            return Some(RequestContext::ClientBaseUnresolved);
        }
        match bases.as_slice() {
            [] | [Base::None] => None,
            // An unknown start has its own refusal.
            [Base::Root] if leading_text(url).is_none() => None,
            // As for a client with no base, whatever its options may hold.
            [Base::Root] => Some(RequestContext::ClientBase(String::new())),
            [Base::Literal(base, join)] if !options_are_open(request) => Some(
                prefix(base, *join, url).map_or(RequestContext::ClientBaseUnresolved, |prefix| {
                    RequestContext::ClientBase(prefix)
                }),
            ),
            _ => Some(RequestContext::ClientBaseUnresolved),
        }
    }

    /// Whether `call`, in `file`, only looks like a request: it is made on
    /// something that is known to send none, `cache.get("/api/orders")` on a
    /// `Map` (#324).
    #[must_use]
    pub fn is_no_request(&self, file: &FileAnalysis, call: &HttpCallObservation) -> bool {
        let method = call.callee.rsplit('.').next().unwrap_or_default();
        if HttpMethodHint::from_name(method).is_none() {
            return false;
        }
        let path = file.path.as_str();
        let (Some(file), Some(request)) =
            (self.files.get(path), self.requests.get(&(path, call.span)))
        else {
            return false;
        };
        let place = Place {
            file,
            scope: request.scope,
        };
        let mut values = self.follow(&request.receiver, place, Some(request.span));
        values.retain(|value| *value != Value::Nothing);
        !values.is_empty()
            && values.iter().all(is_inert)
            && !self.is_replaced(&request.receiver, place, request.span)
    }

    /// Whether `receiver` is a field, `this.transport`, that a class extending
    /// this one gives something that may send a request.
    fn is_replaced(&self, receiver: &'a ClientExpr, place: Place<'a>, at: Span) -> bool {
        let ClientExpr::Ref(chain) = receiver else {
            return false;
        };
        let mut names = chain.split('.');
        let (Some(object), Some(field)) = (names.next(), names.next()) else {
            return false;
        };
        let Some(extending) = self.extending.get(field) else {
            return false;
        };
        let objects = self.name(object, place, Some(at));
        objects.iter().any(|object| {
            let Value::Object(class) = object else {
                return false;
            };
            // Its type holds for those that extend it too.
            let holds_to_type = |binding: &ClientBinding| {
                matches!(&binding.value, ClientExpr::Typed(types)
                    if self.declares_inert(types, class.file))
            };
            let bound = class.get().bindings.get(field);
            !bound.is_some_and(|bound| bound.iter().any(holds_to_type))
                && extending.iter().any(|other| {
                    let given = || self.member_of_class(*other, field, true);
                    let may_send = |value: &Value| *value != Value::Nothing && !is_inert(value);
                    self.extends(*other, *class) && given().iter().any(may_send)
                })
        })
    }

    /// Whether `class` extends `base`, itself or through others.
    fn extends(&self, class: Place<'a>, base: Place<'a>) -> bool {
        let mut classes = vec![class];
        let mut next = 0;
        while let Some(class) = classes.get(next).copied() {
            next += 1;
            for value in self.bases(class) {
                match value {
                    Value::Class(found) if found == base => return true,
                    Value::Class(found) if !classes.contains(&found) => classes.push(found),
                    _ => {}
                }
            }
        }
        false
    }

    /// Whether an annotation allows nothing but what sends no request.
    fn declares_inert(&self, types: &[ClientExpr], file: &FileAnalysis) -> bool {
        types.iter().any(|stated| {
            matches!(stated, ClientExpr::OfType(names)
                if names.iter().all(|name| self.is_inert_type(name, file)))
        })
    }

    /// Whether a type `file` names is one of what sends no request. A name the
    /// file declares or imports is that, and not the language's.
    fn is_inert_type(&self, name: &str, file: &FileAnalysis) -> bool {
        let root = name.split('.').next().unwrap_or_default();
        for import in &file.imports {
            let named = import.named.iter();
            let whole = [&import.default_name, &import.namespace_name];
            if whole.iter().any(|name| name.as_deref() == Some(root))
                || named
                    .into_iter()
                    .any(|n| n.local.as_ref().unwrap_or(&n.imported) == root)
            {
                return sends_nothing(&import.specifier)
                    && self.is_package(file, &import.specifier);
            }
        }
        sends_nothing(&format!("globalThis.{name}"))
            && !file.symbols.iter().any(|symbol| {
                // `localStorage.setItem()` never means a method.
                symbol.name == root && symbol.kind != SymbolKind::Method
            })
    }

    fn base_of(&self, value: &Value<'a>) -> Base {
        match value {
            Value::Client { at, base, .. } => {
                if self.rebased.contains(at) || (!base.is_empty() && self.rewritten.contains(at)) {
                    Base::Unknown
                } else {
                    base.clone()
                }
            }
            Value::Object(class) => self
                .subclass_client(*class, None)
                .map_or(Base::None, |client| self.base_of(&client)),
            _ => Base::None,
        }
    }

    // ── Following an expression ──────────────────────────────────────

    /// What `expr`, written in `place`, may be. `at` is where it is read, when
    /// that is inside the scope it is looked up in.
    fn follow(&self, expr: &'a ClientExpr, place: Place<'a>, at: Option<Span>) -> Values<'a> {
        #[cfg(test)]
        self.followed.set(self.followed.get() + 1);
        match expr {
            ClientExpr::Ref(chain) if is_page_origin(chain, place) => {
                vec![Value::Text(PAGE_ORIGIN.to_owned())]
            }
            ClientExpr::Ref(chain) => self.chain(chain, place, at),
            ClientExpr::Attr(object, name) => self.attribute(&self.follow(object, place, at), name),
            ClientExpr::Call(call) => {
                self.ask(Question::Call(address(&**call)), || self.call(call, place))
            }
            ClientExpr::Any(options) => {
                let mut values = Vec::new();
                for option in options {
                    self.add(&mut values, self.follow(option, place, at));
                }
                values
            }
            ClientExpr::Scope(scope) => {
                let place = place.at(*scope);
                vec![match place.get().kind {
                    ScopeKind::Class => Value::Class(place),
                    _ => Value::Function(place, false),
                }]
            }
            ClientExpr::Instance(class) => vec![Value::Object(place.at(*class))],
            ClientExpr::Import { module, name } => {
                self.imported(place.file, module, name.as_deref())
            }
            ClientExpr::Param(index) => self.param(place, *index),
            ClientExpr::Typed(types) => self.typed(types, place),
            ClientExpr::Nothing => vec![Value::Nothing],
            ClientExpr::Object(object) => vec![Value::Record(object, place)],
            ClientExpr::Text(_) => vec![
                self.constant(expr, place)
                    .map_or(Value::Unknown, Value::Text),
            ],
            ClientExpr::OfType(_) | ClientExpr::Opaque => vec![Value::Unknown],
        }
    }

    /// `client`, `self.client`, `httpx.Client`.
    fn chain(&self, chain: &'a str, place: Place<'a>, at: Option<Span>) -> Values<'a> {
        let mut names = chain.split('.');
        let mut values = self.name(names.next().unwrap_or_default(), place, at);
        for attribute in names {
            values = self.attribute(&values, attribute);
        }
        values
    }

    /// Adds values, without duplicates. Two clients that differ are one whose
    /// base is not known, once nothing more can be learnt of either.
    fn add(&self, values: &mut Values<'a>, more: Values<'a>) {
        for value in more {
            if self.settled {
                if let Value::Client { base: other, .. } = &value {
                    let known = values.iter_mut().find_map(|value| match value {
                        Value::Client { base, .. } => Some(base),
                        _ => None,
                    });
                    if let Some(base) = known {
                        if base != other {
                            *base = Base::Unknown;
                        }
                        continue;
                    }
                }
            }
            if !values.contains(&value) {
                values.push(value);
            }
        }
    }

    /// Answers `question` once.
    ///
    /// Met again while it is being answered, a question adds nothing to its own
    /// answer. Whatever was answered on that ground is partial. It holds for
    /// the rest of that question, which is what keeps the work to one answer
    /// per question asked, and is dropped with it.
    fn ask(&self, question: Question<'a>, answer: impl FnOnce() -> Values<'a>) -> Values<'a> {
        let meet = |depth: usize| {
            self.met
                .set(Some(self.met.get().map_or(depth, |met| met.min(depth))));
        };
        if let Some(known) = self.answers.borrow().get(&question) {
            if let Some(depth) = known.until {
                meet(depth);
            }
            return known.values.clone();
        }
        if let Some(depth) = self.asking.borrow().get(&question) {
            meet(*depth);
            return Vec::new();
        }
        let depth = self.asking.borrow().len();
        if depth >= MAX_DEPTH {
            // Another way to it may be shorter.
            meet(0);
            return vec![Value::Unknown];
        }
        self.asking.borrow_mut().insert(question.clone(), depth);
        let met_before = self.met.take();
        let given_before = self.partial.borrow().len();
        let values = answer();
        self.asking.borrow_mut().remove(&question);
        let until = self.met.get().filter(|met| *met < depth);
        let mut answers = self.answers.borrow_mut();
        let mut partial = self.partial.borrow_mut();
        if until.is_some() {
            partial.push(question.clone());
        } else {
            for given in partial.drain(given_before..) {
                answers.remove(&given);
            }
        }
        answers.insert(
            question,
            Answer {
                values: values.clone(),
                until,
            },
        );
        self.met.set(match (met_before, until) {
            (Some(before), Some(until)) => Some(before.min(until)),
            (before, until) => before.or(until),
        });
        values
    }

    /// Something not known, when nothing was found. When that is because the
    /// question led back to one still being answered, that one will say.
    fn unless_found(&self, values: &mut Values<'a>) {
        if values.iter().all(|value| *value == Value::Nothing) && self.met.get().is_none() {
            values.push(Value::Unknown);
        }
    }

    /// What `name` is where `place` reads it.
    fn name(&self, name: &str, place: Place<'a>, at: Option<Span>) -> Values<'a> {
        let python = crate::imports::is_python(place.file);
        let mut current = Some(place.scope);
        while let Some(index) = current {
            let scope = &place.facts().scopes[index];
            // A class's attributes are names only in its own body, and in
            // TypeScript not even there; `this` is bound on the class.
            let visible = scope.kind != ScopeKind::Class
                || name == "this"
                || (python && index == place.scope);
            if visible {
                if let Some(bindings) = scope.bindings.get(name) {
                    return self.bindings(bindings, place.at(index), name, at);
                }
            }
            current = scope.parent;
        }
        if python {
            return self.member(place.file, name);
        }
        let global = format!("globalThis.{name}");
        vec![if sends_nothing(&global) {
            Value::Package(global)
        } else {
            Value::Unknown
        }]
    }

    /// Every value a scope binds a name to; or, inside a `with … as name`,
    /// the one that statement binds.
    fn bindings(
        &self,
        bindings: &'a [ClientBinding],
        place: Place<'a>,
        name: &str,
        at: Option<Span>,
    ) -> Values<'a> {
        if let Some(at) = at.filter(|_| place.get().entered.contains(name)) {
            // In source order, so what is around `at` begins before it.
            let begins = |b: &ClientBinding| (b.at.start_line, b.at.start_column);
            let before = bindings.partition_point(|b| begins(b) < (at.start_line, at.start_column));
            let entered = bindings[..before]
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, b)| {
                    let within = b.within.filter(|within| contains(*within, at))?;
                    Some((index, within))
                });
            if let Some((index, within)) = entered {
                let rebound = bindings
                    .get(index + 1)
                    .is_some_and(|next| contains(within, next.at));
                if !rebound {
                    return self.binding(&bindings[index], place);
                }
            }
        }
        let question = Question::Name(&place.file.path, place.scope, name.to_owned());
        self.ask(question, || {
            let mut values = Vec::new();
            let (declared, assigned): (Vec<_>, Vec<_>) = bindings
                .iter()
                .partition(|b| matches!(b.value, ClientExpr::Typed(_)));
            // TypeScript holds a name to its type, whatever it is given.
            if declared.iter().any(|b| {
                matches!(&b.value, ClientExpr::Typed(types)
                    if self.declares_inert(types, place.file))
            }) {
                return vec![Value::Inert];
            }
            for binding in assigned {
                self.add(&mut values, self.binding(binding, place));
            }
            // A declared type is what is known when no value is.
            if says_nothing(&values) {
                for binding in declared {
                    self.add(&mut values, self.binding(binding, place));
                }
            }
            values
        })
    }

    fn binding(&self, binding: &'a ClientBinding, place: Place<'a>) -> Values<'a> {
        self.ask(Question::Binding(address(binding)), || {
            self.follow(&binding.value, place.at(binding.scope), Some(binding.at))
        })
    }

    /// `file` and the modules it star-imports, and those they do, each once.
    /// What is under a module for which `stop` holds is not looked at.
    fn starred(
        &self,
        file: &'a FileAnalysis,
        stop: impl Fn(&FileAnalysis) -> bool,
    ) -> Vec<&'a FileAnalysis> {
        let mut seen = HashSet::from([file.path.as_str()]);
        let mut files = vec![file];
        let mut next = 0;
        while let Some(file) = files.get(next).copied() {
            next += 1;
            if stop(file) {
                continue;
            }
            for star in file.clients.scopes.iter().take(1).flat_map(|s| &s.stars) {
                files.extend(self.module(file, star).filter(|f| seen.insert(&f.path)));
            }
        }
        files
    }

    /// The project module a specifier in `file` names.
    fn module(&self, file: &FileAnalysis, specifier: &str) -> Option<&'a FileAnalysis> {
        if crate::imports::is_python(file) {
            // A project's own `integrations/httpx.py` ends in the module's
            // name too, and is not what `import httpx` gets.
            if LIBRARY_PACKAGES.contains(&specifier.split('.').next()?) {
                return None;
            }
            let path = self.modules.resolve_python_module(specifier, &file.path)?;
            self.files.get(path.as_str()).copied()
        } else {
            self.modules.imported_module(file, specifier)
        }
    }

    /// Whether a specifier in `file` names a package and not the project's own
    /// code: `redis` is `src/redis.ts` under a `baseUrl` of `src`.
    fn is_package(&self, file: &FileAnalysis, specifier: &str) -> bool {
        if crate::imports::is_python(file) {
            return self.module(file, specifier).is_none();
        }
        matches!(
            self.modules.follow_import(file, specifier),
            Followed::Package
        )
    }

    fn imported(&self, file: &'a FileAnalysis, module: &str, name: Option<&str>) -> Values<'a> {
        let found = self.module(file, module);
        if found.is_none() && sends_nothing(module) && !self.is_package(file, module) {
            return vec![Value::Unknown];
        }
        match (found, name) {
            (Some(found), None) => vec![Value::Module(&found.path)],
            (Some(found), Some(name)) => {
                let values = self.member(found, name);
                if says_nothing(&values) {
                    // `from package import module`.
                    if let Some(inner) = self.submodule(file, module, name) {
                        return vec![Value::Module(&inner.path)];
                    }
                }
                values
            }
            (None, Some(name)) => self.submodule(file, module, name).map_or_else(
                || vec![Value::Package(format!("{module}.{name}"))],
                |inner| vec![Value::Module(&inner.path)],
            ),
            (None, None) => vec![Value::Package(module.to_owned())],
        }
    }

    fn submodule(&self, file: &FileAnalysis, module: &str, name: &str) -> Option<&'a FileAnalysis> {
        if !crate::imports::is_python(file) {
            return None;
        }
        let dot = if module.ends_with('.') { "" } else { "." };
        self.module(file, &format!("{module}{dot}{name}"))
    }

    /// What a project module gives another by `name`: what it exports or binds
    /// by it, or what the modules it star-imports do.
    fn member(&self, file: &'a FileAnalysis, name: &str) -> Values<'a> {
        self.ask(Question::Member(&file.path, name.to_owned()), || {
            let binds = |file: &FileAnalysis| {
                // A file that could not be read has no scopes.
                file.clients.scopes.first().is_some_and(|module| {
                    module.exports.contains_key(name) || module.bindings.contains_key(name)
                })
            };
            let mut values = Vec::new();
            // Its own names come before those it star-imports.
            let files = if binds(file) {
                vec![file]
            } else {
                self.starred(file, binds)
            };
            for file in files.into_iter().filter(|file| binds(file)) {
                let place = Place { file, scope: 0 };
                // Apart from the binding's own name:
                // `export { a as b, b as a }`.
                if let Some(bindings) = place.get().exports.get(name) {
                    for binding in bindings {
                        self.add(&mut values, self.binding(binding, place));
                    }
                } else if let Some(bindings) = place.get().bindings.get(name) {
                    self.add(&mut values, self.bindings(bindings, place, name, None));
                }
            }
            self.unless_found(&mut values);
            values
        })
    }

    /// An attribute of any of `objects`. A string an object holds is not taken
    /// as known: whoever has the object may have set another.
    fn attribute(&self, objects: &Values<'a>, name: &str) -> Values<'a> {
        let mut values = Vec::new();
        for object in objects {
            let mut found = match object {
                Value::Module(path) => match self.files.get(path) {
                    Some(file) => {
                        let found = self.member(file, name);
                        let inner = says_nothing(&found)
                            .then(|| self.package_module(file, name))
                            .flatten();
                        inner.map_or(found, |inner| vec![Value::Module(&inner.path)])
                    }
                    None => vec![Value::Unknown],
                },
                Value::Package(package) => vec![Value::Package(format!("{package}.{name}"))],
                Value::Object(class) => self.member_of_class(*class, name, true),
                Value::Class(class) => self.member_of_class(*class, name, false),
                Value::Record(record, place) => {
                    let mut entries = record.entries.iter().rev();
                    match entries.find(|(key, _)| key == name) {
                        Some((_, value)) => self.follow(value, *place, None),
                        None => vec![Value::Unknown],
                    }
                }
                Value::Nothing => continue,
                Value::Inert if INERT_MEMBERS.contains(&name) => vec![Value::Inert],
                _ => vec![Value::Unknown],
            };
            if !matches!(object, Value::Module(_)) {
                forget_text(&mut found);
            }
            self.add(&mut values, found);
        }
        values
    }

    /// `pkg.module` where `pkg/__init__.py` does not name it.
    fn package_module(&self, package: &FileAnalysis, name: &str) -> Option<&'a FileAnalysis> {
        let directory = package.path.strip_suffix("__init__.py")?;
        [
            format!("{directory}{name}.py"),
            format!("{directory}{name}/__init__.py"),
        ]
        .iter()
        .find_map(|path| self.files.get(path.as_str()).copied())
    }

    /// An attribute of a project class or of an object of it, its project
    /// bases included.
    fn member_of_class(&self, class: Place<'a>, name: &str, of_object: bool) -> Values<'a> {
        let question = Question::Attribute(&class.file.path, class.scope, name.to_owned());
        let found = self.ask(question, || {
            if let Some(bindings) = class.get().bindings.get(name) {
                return self.bindings(bindings, class, name, None);
            }
            let mut values = Vec::new();
            for base in self.bases(class) {
                if let Value::Class(base) = base {
                    self.add(&mut values, self.member_of_class(base, name, false));
                }
            }
            self.unless_found(&mut values);
            values
        });
        if !of_object {
            return found;
        }
        let mut values = Vec::new();
        for value in found {
            let value = match value {
                Value::Function(method, _) if method.get().property => self.returns(method),
                Value::Function(method, _) => {
                    vec![Value::Function(method, !method.get().is_static)]
                }
                other => vec![other],
            };
            self.add(&mut values, value);
        }
        values
    }

    fn bases(&self, class: Place<'a>) -> Values<'a> {
        let mut values = Vec::new();
        let outside = class.at(class.get().parent.unwrap_or_default());
        for base in &class.get().bases {
            self.add(&mut values, self.follow(base, outside, None));
        }
        values
    }

    /// A project class that is itself a library client, as the client its
    /// objects are: `class GitHub(httpx.Client)`. `created` is the call that
    /// builds the object, when that is seen.
    fn subclass_client(
        &self,
        class: Place<'a>,
        created: Option<(&'a ClientCall, Place<'a>)>,
    ) -> Option<Value<'a>> {
        let building = created.map_or(0, |(call, _)| address(call));
        let question = Question::Subclass(&class.file.path, class.scope, building);
        let client = self.ask(question, || {
            // What this class hands its base's constructor: its own `super()`
            // call, or, having no constructor, the call that builds the object.
            let constructor = constructor_of(class);
            let handed = match &class.get().super_init {
                Some((scope, call)) => Some((&**call, class.at(*scope))),
                None if constructor.is_none() => created,
                None => None,
            };
            let client = self.bases(class).into_iter().find_map(|base| match base {
                Value::Package(name) => {
                    let library = library_of(&name)?;
                    let base = match handed {
                        Some((call, place)) => self.constructed(library, call, place),
                        None if constructor.is_none() => Base::None,
                        None => Base::Unknown,
                    };
                    let at = (class.file.path.as_str(), NOWHERE, class.scope + 1);
                    Some(self.client(at, Some(library), base))
                }
                Value::Class(base) => self.subclass_client(base, handed),
                _ => None,
            });
            // The base its constructor takes, from the call that builds it.
            let client = match (created, constructor) {
                (Some((call, place)), Some(constructor)) => {
                    let offset = usize::from(crate::imports::is_python(class.file));
                    client.map(|client| self.supplied(client, (constructor, offset), call, place))
                }
                _ => client,
            };
            client.into_iter().collect()
        });
        client
            .into_iter()
            .find(|v| matches!(v, Value::Client { .. }))
    }

    /// A client built at `at`, with what is changed of it later.
    fn client(&self, at: Identity<'a>, library: Option<Library>, base: Base) -> Value<'a> {
        let client = Value::Client { at, library, base };
        if !self.settled {
            return client;
        }
        Value::Client {
            at: ("", NOWHERE, 0),
            library,
            base: self.base_of(&client),
        }
    }

    fn returns(&self, function: Place<'a>) -> Values<'a> {
        let question = Question::Returns(&function.file.path, function.scope);
        self.ask(question, || {
            let mut values = Vec::new();
            for returned in &function.get().returns {
                self.add(&mut values, self.binding(returned, function));
            }
            values
        })
    }

    // ── Parameters ───────────────────────────────────────────────────

    /// What a parameter holds: the dependency it declares, the pytest fixture
    /// it requests, or what the calls that can be seen pass for it.
    fn param(&self, function: Place<'a>, index: usize) -> Values<'a> {
        let question = Question::Param(&function.file.path, function.scope, index);
        self.ask(question, || {
            let Some(param) = function.get().params.get(index) else {
                return vec![Value::Unknown];
            };
            if self.declares_inert(&param.types, function.file) {
                return vec![Value::Inert];
            }
            let outside = function.at(function.get().parent.unwrap_or_default());
            let mut values = Vec::new();
            if let Some(default) = &param.default {
                self.add(&mut values, self.default_value(default, outside));
            }
            if let Some(fixtures) = self.fixture(function, &param.name) {
                self.add(&mut values, fixtures);
            } else {
                let mut passed = self.passed(function, index);
                // A call that is not seen may pass a client.
                for value in passed.iter_mut().filter(|value| is_inert(value)) {
                    *value = Value::Unknown;
                }
                self.add(&mut values, passed);
                // A call that is not seen may pass another string.
                forget_text(&mut values);
            }
            // An annotation states a dependency whatever else is known, and an
            // object of a project class only when nothing else is.
            let mut declared = self.typed(&param.types, outside);
            if !says_nothing(&values) {
                declared.retain(|value| matches!(value, Value::Client { .. }));
            }
            self.add(&mut values, declared);
            // `client=None`: whoever passes one cannot be seen.
            self.unless_found(&mut values);
            values
        })
    }

    /// A parameter's default, `Depends(factory)` read as what the factory
    /// gives.
    fn default_value(&self, default: &'a ClientExpr, place: Place<'a>) -> Values<'a> {
        let depends = match default {
            ClientExpr::Call(call) if matches!(&call.callee, ClientExpr::Ref(chain) if chain.rsplit('.').next() == Some("Depends")) => {
                call
            }
            _ => return self.follow(default, place, None),
        };
        let factory = keyword(depends, "dependency").or_else(|| positional(depends, 0));
        let mut values = Vec::new();
        for factory in factory.map_or_else(Vec::new, |f| self.follow(f, place, None)) {
            let made = match factory {
                Value::Function(factory, _) => self.returns(factory),
                Value::Class(class) => vec![Value::Object(class)],
                _ => vec![Value::Unknown],
            };
            self.add(&mut values, made);
        }
        values
    }

    /// The files whose fixtures a test in `file` may request, nearest first:
    /// its own, each `conftest.py` above it, and the modules their
    /// `pytest_plugins` name, each with what it star-imports.
    fn fixture_files(&self, file: &'a FileAnalysis) -> Rc<Vec<&'a FileAnalysis>> {
        if let Some(known) = self.fixture_files.borrow().get(file.path.as_str()) {
            return Rc::clone(known);
        }
        let mut seen = HashSet::new();
        let mut files = Vec::new();
        let mut add = |files: &mut Vec<_>, file| {
            files.extend(
                self.starred(file, |_| false)
                    .into_iter()
                    .filter(|file| seen.insert(file.path.as_str())),
            );
        };
        add(&mut files, file);
        let mut directory = file.path.as_str();
        while !directory.is_empty() {
            directory = directory.rsplit_once('/').map_or("", |(parent, _)| parent);
            let slash = if directory.is_empty() { "" } else { "/" };
            let conftest = format!("{directory}{slash}conftest.py");
            if let Some(file) = self.files.get(conftest.as_str()) {
                add(&mut files, file);
            }
        }
        // A plugin may name others: the list grows while it is read.
        let mut next = 0;
        while let Some(file) = files.get(next).copied() {
            for plugin in &file.clients.plugins {
                if let Some(from) = self.module(file, plugin) {
                    add(&mut files, from);
                }
            }
            next += 1;
        }
        let files = Rc::new(files);
        self.fixture_files
            .borrow_mut()
            .insert(&file.path, Rc::clone(&files));
        files
    }

    /// What the pytest fixture `name` gives a test or another fixture.
    fn fixture(&self, function: Place<'a>, name: &str) -> Option<Values<'a>> {
        let scope = function.get();
        let requests = scope.fixture.is_some()
            || scope
                .name
                .as_deref()
                .is_some_and(|name| name.starts_with("test"));
        if !requests || !crate::imports::is_python(function.file) {
            return None;
        }
        for file in self.fixture_files(function.file).iter().copied() {
            let module = Place { file, scope: 0 };
            let named = self.fixtures.get(&(file.path.as_str(), name));
            let mut found: Vec<_> = named
                .into_iter()
                .flatten()
                .map(|scope| module.at(*scope))
                // A fixture that overrides one of its own name requests the
                // other.
                .filter(|place| *place != function)
                .collect();
            if found.is_empty() {
                // A fixture imported into the file is one of its own.
                let bindings = file.clients.scopes.first()?.bindings.get(name);
                let values = bindings.map_or_else(Vec::new, |bindings| {
                    self.bindings(bindings, module, name, None)
                });
                found.extend(values.into_iter().find_map(|value| match value {
                    Value::Function(place, _) if place.get().fixture.is_some() => {
                        Some(place).filter(|place| *place != function)
                    }
                    _ => None,
                }));
            }
            if !found.is_empty() {
                let mut values = Vec::new();
                for fixture in found {
                    self.add(&mut values, self.returns(fixture));
                }
                return Some(values);
            }
        }
        None
    }

    /// What the calls to `function` that can be followed to it pass for its
    /// parameter `index`.
    fn passed(&self, function: Place<'a>, index: usize) -> Values<'a> {
        let mut values = Vec::new();
        let scope = function.get();
        let param = &scope.params[index].name;
        let class = scope
            .parent
            .map(|parent| function.at(parent))
            .filter(|parent| parent.get().kind == ScopeKind::Class);
        let constructor =
            class.filter(|class| constructor_of(*class).is_some_and(|c| c == function));
        // An arrow function is called by the name it is bound to.
        let called_as = constructor.map_or(scope, Place::get);
        let names: Vec<&str> = match called_as.name.as_deref() {
            Some(name) => vec![name],
            None => called_as.bound_to.iter().map(String::as_str).collect(),
        };
        for name in names {
            for (file, pass) in self.passes.get(name).into_iter().flatten() {
                let place = Place {
                    file,
                    scope: pass.scope,
                };
                let at = Some(pass.call.span);
                let called = self.ask(Question::Callee(address(&*pass.call)), || {
                    self.follow(&pass.call.callee, place, at)
                });
                let offset = called.iter().find_map(|value| match value {
                    Value::Function(target, bound) if *target == function => Some(usize::from(
                        *bound && crate::imports::is_python(target.file),
                    )),
                    Value::Class(target) if constructor == Some(*target) => {
                        Some(usize::from(crate::imports::is_python(target.file)))
                    }
                    _ => None,
                });
                let Some(offset) = offset else { continue };
                let argument = keyword(&pass.call, param)
                    .or_else(|| positional(&pass.call, index.checked_sub(offset)?));
                if let Some(argument) = argument {
                    self.add(&mut values, self.follow(argument, place, at));
                }
            }
        }
        values
    }

    /// What an annotation says: an object of a project class, or what a
    /// `Depends(…)` in it gives. That it names a library's client says nothing
    /// of a base.
    fn typed(&self, types: &'a [ClientExpr], place: Place<'a>) -> Values<'a> {
        let mut values = Vec::new();
        for declared in types {
            if matches!(declared, ClientExpr::Call(_)) {
                self.add(&mut values, self.default_value(declared, place));
                continue;
            }
            for value in self.follow(declared, place, None) {
                let value = match value {
                    Value::Class(class) => Value::Object(class),
                    // `GitHub = Annotated[…]` stands for what it states.
                    Value::Client { .. } | Value::Object(_) => value,
                    _ => continue,
                };
                self.add(&mut values, vec![value]);
            }
        }
        self.unless_found(&mut values);
        values
    }

    // ── Calls ────────────────────────────────────────────────────────

    fn call(&self, call: &'a ClientCall, place: Place<'a>) -> Values<'a> {
        let at = Some(call.span);
        let (objects, method) = match &call.callee {
            ClientExpr::Ref(chain) if chain.contains('.') => {
                let (object, method) = chain.rsplit_once('.').unwrap_or_default();
                (self.chain(object, place, at), Some(method))
            }
            ClientExpr::Attr(object, method) => {
                (self.follow(object, place, at), Some(method.as_str()))
            }
            callee => (self.follow(callee, place, at), None),
        };
        let callees = match method {
            Some(method) => {
                if let Some(value) = self.method_of_client(&objects, method, call, place) {
                    return vec![value];
                }
                self.attribute(&objects, method)
            }
            None => objects,
        };
        let mut values = Vec::new();
        for callee in callees {
            let based =
                |library, base| self.client((&place.file.path, call.span, 0), library, base);
            let made = match callee {
                Value::Package(name) if is_in_process_transport(&name) => vec![Value::InProcess],
                Value::Package(name) if sends_nothing(&name) => vec![Value::Inert],
                Value::Package(name) if holds(&name) && self.is_given_inert(call, place) => {
                    vec![Value::Inert]
                }
                Value::Package(name) => match constructor(&name) {
                    Some(library) => {
                        vec![based(Some(library), self.constructed(library, call, place))]
                    }
                    None => vec![self.foreign(call, place, Some(&name))],
                },
                Value::Class(class) => match self.subclass_client(class, Some((call, place))) {
                    Some(client) => vec![client],
                    None if self.states_base(call, place)
                        || self.states_base_by_position(class, call, place) =>
                    {
                        vec![based(None, Base::Unknown)]
                    }
                    None => vec![Value::Object(class)],
                },
                Value::Function(function, bound) => {
                    let mut made = self.returns(function);
                    if bound {
                        // A subclass may return another.
                        forget_text(&mut made);
                    }
                    let offset = usize::from(bound && crate::imports::is_python(function.file));
                    for value in &mut made {
                        let client = std::mem::replace(value, Value::Unknown);
                        *value = self.supplied(client, (function, offset), call, place);
                    }
                    if says_nothing(&made) {
                        vec![self.foreign(call, place, None)]
                    } else {
                        made
                    }
                }
                // `partial(httpx.Client, base_url=…)()`.
                callee if self.is_based(&callee) => vec![based(None, Base::Unknown)],
                Value::Nothing => continue,
                _ => vec![self.foreign(call, place, None)],
            };
            self.add(&mut values, made);
        }
        values
    }

    /// Whether the first argument, or what it returns when it is a function,
    /// sends no request.
    fn is_given_inert(&self, call: &'a ClientCall, place: Place<'a>) -> bool {
        let values = match positional(call, 0) {
            Some(ClientExpr::Scope(scope)) => self.returns(place.at(*scope)),
            Some(given) => self.follow(given, place, Some(call.span)),
            None => return false,
        };
        !values.is_empty() && values.iter().all(is_inert)
    }

    /// `ky.extend({…})`, `api.create({…})`, `wretch("/api").url("/v1")`: a
    /// client made from another. `None` when the call is not one.
    fn method_of_client(
        &self,
        objects: &Values<'a>,
        method: &str,
        call: &'a ClientCall,
        place: Place<'a>,
    ) -> Option<Value<'a>> {
        let [object @ Value::Client { library, .. }] = objects.as_slice() else {
            return None;
        };
        let base = match (library, method) {
            (Some(library @ (Library::Ky | Library::Got)), "extend" | "create") => {
                match self.constructed(*library, call, place) {
                    // Only `extend` keeps what the client it extends had.
                    Base::None if method == "extend" => self.base_of(object),
                    own => own,
                }
            }
            (Some(Library::Wretch), "url") => Base::Unknown,
            (Some(Library::Wretch), _) | (_, "__enter__" | "__aenter__") => {
                return Some(object.clone());
            }
            _ => return None,
        };
        Some(self.client((&place.file.path, call.span, 0), *library, base))
    }

    /// What a call to something not known gives. A `base_url=` or
    /// `{ baseUrl }` it is given, or a client with a base handed to it, is
    /// evidence that what it gives has a base too; how that base is joined is
    /// not known.
    fn foreign(&self, call: &'a ClientCall, place: Place<'a>, package: Option<&str>) -> Value<'a> {
        // Generated clients (`@hey-api/client-fetch`) are read at the paths
        // of the specification they are generated from.
        if package.is_some_and(|name| name.starts_with("@hey-api/")) {
            return Value::Unknown;
        }
        let wraps = |argument: &'a ClientExpr| {
            let given = match argument {
                ClientExpr::Call(_) | ClientExpr::Ref(_) => {
                    self.follow(argument, place, Some(call.span))
                }
                // `useMemo(() => createClient({ baseUrl }), [])`.
                ClientExpr::Scope(function)
                    if place.at(*function).get().kind == ScopeKind::Function =>
                {
                    self.returns(place.at(*function))
                }
                _ => return false,
            };
            given.iter().any(|value| self.is_based(value))
        };
        let based = if self.in_process(call, place) == Some(true) {
            // Only a base with a path of its own moves the request.
            keyword(call, "base_url").is_some_and(|base| {
                self.text(base, place)
                    .is_none_or(|base| !path_of(&base).is_empty())
            })
        } else {
            self.states_base(call, place) || call.args.iter().any(|(_, argument)| wraps(argument))
        };
        if based {
            self.client((&place.file.path, call.span, 0), None, Base::Unknown)
        } else {
            Value::Unknown
        }
    }

    fn is_based(&self, value: &Value<'a>) -> bool {
        matches!(value, Value::Client { .. }) && !self.base_of(value).is_empty()
    }

    /// Whether a call is given a base under one of its usual names.
    fn states_base(&self, call: &'a ClientCall, place: Place<'a>) -> bool {
        let states = |key: &str, value| BASE_KEYS.contains(&key) && self.not_empty(value, place);
        call.args.iter().any(|(keyword, value)| match value {
            ClientExpr::Object(object) => {
                object.entries.iter().any(|(key, value)| states(key, value))
            }
            _ => keyword.as_deref().is_some_and(|key| states(key, value)),
        })
    }

    fn not_empty(&self, base: &'a ClientExpr, place: Place<'a>) -> bool {
        *base != ClientExpr::Nothing
            && !matches!(self.text(base, place).as_deref(), Some("" | PAGE_ORIGIN))
    }

    /// Whether a call builds a project class with a base its constructor names:
    /// `LiveServer("https://…")` for `def __init__(self, base_url)`.
    fn states_base_by_position(
        &self,
        class: Place<'a>,
        call: &'a ClientCall,
        place: Place<'a>,
    ) -> bool {
        let Some(constructor) = constructor_of(class) else {
            return false;
        };
        let offset = usize::from(crate::imports::is_python(class.file));
        let params = constructor.get().params.iter().skip(offset).enumerate();
        params
            .filter(|(_, param)| BASE_KEYS.contains(&param.name.as_str()))
            .filter_map(|(index, _)| positional(call, index))
            .any(|value| self.not_empty(value, place))
    }

    /// Whether a client calls an application object rather than the network:
    /// `Some(true)` when it is given one, `None` when its transport is not
    /// followed.
    fn in_process(&self, call: &'a ClientCall, place: Place<'a>) -> Option<bool> {
        if keyword(call, "app").is_some_and(|app| *app != ClientExpr::Nothing) {
            return Some(true);
        }
        let Some(transport) = keyword(call, "transport") else {
            return Some(false);
        };
        let values = self.follow(transport, place, Some(call.span));
        if !values.is_empty() && values.iter().all(|v| *v == Value::InProcess) {
            Some(true)
        } else if values.contains(&Value::InProcess) {
            None
        } else {
            Some(false)
        }
    }

    /// The base a library's constructor is called with.
    fn constructed(&self, library: Library, call: &'a ClientCall, place: Place<'a>) -> Base {
        match library {
            Library::Httpx | Library::TestClient => {
                let base = keyword(call, "base_url").or_else(|| {
                    // `TestClient(app, base_url)`; httpx takes keywords only.
                    (library == Library::TestClient)
                        .then(|| positional(call, 1))
                        .flatten()
                });
                let in_process = if library == Library::TestClient {
                    Some(true)
                } else {
                    self.in_process(call, place)
                };
                // `**options` may hold one, and a path needs one.
                if base.is_none() && call.open && in_process != Some(true) {
                    return Base::Unknown;
                }
                self.given(base, place, (library, in_process))
            }
            Library::Link => match keyword(call, "base_url").or_else(|| positional(call, 0)) {
                None if call.open => Base::Unknown,
                base => self.given(base, place, (library, None)),
            },
            Library::Wretch => self.given(positional(call, 0), place, (library, None)),
            Library::OpenApiFetch | Library::Ky | Library::Got => {
                let mut base = Base::None;
                for (_, config) in &call.args {
                    let ClientExpr::Object(config) = config else {
                        // `createClient(options)`.
                        return Base::Unknown;
                    };
                    match self.configured(library, config, place) {
                        Base::None => {}
                        own => base = own,
                    }
                }
                base
            }
        }
    }

    /// The base an argument gives: the one that every value it may have is.
    fn given(&self, base: Option<&'a ClientExpr>, place: Place<'a>, reading: Reading) -> Base {
        let Some(base) = base.filter(|base| **base != ClientExpr::Nothing) else {
            return Base::None;
        };
        if let Some(text) = self.constant(base, place) {
            return read_base(&text, reading);
        }
        let values = self.follow(base, place, None);
        if !values.iter().any(|value| matches!(value, Value::Text(_))) {
            return parameter(base, place).map_or(Base::Unknown, |(function, index)| {
                Base::Parameter(address(function.get()), index, reading)
            });
        }
        let mut found = values.iter().map(|value| match value {
            Value::Text(text) => read_base(text, reading),
            Value::Nothing => Base::None,
            _ => Base::Unknown,
        });
        let first = found.next().unwrap_or(Base::Unknown);
        found.fold(first, |known, other| match (known, other) {
            (known, other) if known == other => known,
            // `typeof window === 'undefined' ? '' : location.origin`: only
            // where there is a page does `orders` go anywhere.
            (Base::None | Base::Root, Base::None | Base::Root) => Base::Root,
            _ => Base::Unknown,
        })
    }

    /// `client` as `call` makes it, by calling `function` with the base it
    /// takes: the argument, or the parameter's default.
    fn supplied(
        &self,
        client: Value<'a>,
        (function, offset): (Place<'a>, usize),
        call: &'a ClientCall,
        place: Place<'a>,
    ) -> Value<'a> {
        let (at, library, index, reading) = match client {
            Value::Client {
                at,
                library,
                base: Base::Parameter(of, index, reading),
            } if of == address(function.get()) => (at, library, index, reading),
            other => return other,
        };
        let param = &function.get().params[index];
        let outside = function.at(function.get().parent.unwrap_or_default());
        let mut argument = keyword(call, &param.name)
            .or_else(|| positional(call, index.checked_sub(offset)?))
            .map(|argument| (argument, place));
        if !crate::imports::is_python(function.file) {
            // `undefined` is as good as no argument.
            let values = argument.map(|(argument, place)| self.follow(argument, place, None));
            let values = values.unwrap_or_default();
            if values.iter().all(|value| *value == Value::Nothing) {
                argument = None;
            } else if values.contains(&Value::Nothing) {
                return self.client(at, library, Base::Unknown);
            }
        }
        let base = match argument.or(param.default.as_ref().map(|default| (default, outside))) {
            Some((base, place)) if !call.open => self.given(Some(base), place, reading),
            _ => Base::Unknown,
        };
        self.client(at, library, base)
    }

    /// The base a configuration object gives a client of `library`.
    fn configured(&self, library: Library, config: &'a ClientObject, place: Place<'a>) -> Base {
        let mut found: Option<&'a ClientExpr> = None;
        for (key, value) in &config.entries {
            let sets = match library {
                Library::OpenApiFetch => key == "baseUrl",
                Library::Got => key == "prefixUrl",
                // ky 2 calls `prefixUrl` `prefix`. Its `baseUrl` is resolved
                // against the page, which is not known.
                _ => matches!(key.as_str(), "prefixUrl" | "prefix" | "baseUrl"),
            };
            if !sets {
                continue;
            }
            if found.is_some() || (library == Library::Ky && key == "baseUrl") {
                return Base::Unknown;
            }
            found = Some(value);
        }
        // A spread may hold a base, before or after the one written.
        if config.open {
            return Base::Unknown;
        }
        let base = self.given(found, place, (library, None));
        // A hook may replace the request, as an axios interceptor may.
        if !base.is_empty() && config.entries.iter().any(|(key, _)| key == "hooks") {
            return Base::Unknown;
        }
        base
    }

    /// The text of a base: a literal, a constant this analysis resolves, or
    /// what a fixture or function gives when it is one string and no other.
    fn text(&self, expr: &'a ClientExpr, place: Place<'a>) -> Option<String> {
        self.constant(expr, place)
            .or_else(|| match self.follow(expr, place, None).as_slice() {
                [Value::Text(text)] => Some(text.clone()),
                _ => None,
            })
    }

    /// The text of a literal or a constant. Every name it reads must be the
    /// module's own or imported: a local or a parameter of the same name is not
    /// the constant.
    fn constant(&self, expr: &ClientExpr, place: Place<'a>) -> Option<String> {
        let mut url = match expr {
            ClientExpr::Text(UrlObservation::Literal { value }) => return Some(value.clone()),
            ClientExpr::Text(url) => url.clone(),
            ClientExpr::Ref(chain) if is_page_origin(chain, place) => {
                return Some(PAGE_ORIGIN.to_owned());
            }
            ClientExpr::Ref(chain) => UrlObservation::Dynamic {
                source: chain.clone(),
            },
            _ => return None,
        };
        if let UrlObservation::Template { parts } = &mut url {
            if matches!(parts.first(), Some(TemplatePart::Expression { source, .. }) if is_page_origin(source, place))
            {
                parts.remove(0);
                if parts.is_empty() {
                    return Some(PAGE_ORIGIN.to_owned());
                }
            }
        }
        let sources: Vec<&str> = match &url {
            UrlObservation::Literal { .. } => Vec::new(),
            UrlObservation::Dynamic { source } => vec![source],
            UrlObservation::Template { parts } => parts
                .iter()
                .filter_map(|part| match part {
                    TemplatePart::Expression { source, .. } => Some(source.as_str()),
                    TemplatePart::Text { .. } => None,
                })
                .collect(),
        };
        let local = sources
            .iter()
            .flat_map(|source| source.split(|c: char| !(c.is_alphanumeric() || c == '_')))
            .any(|word| is_local(word, place));
        if local {
            return None;
        }
        let constants = Rc::clone(
            self.constants
                .borrow_mut()
                .entry(&place.file.path)
                .or_insert_with(|| {
                    Rc::new(scope_for_file_in(place.file, self.exported, self.modules))
                }),
        );
        let resolved = resolve_url(
            &HttpCallObservation {
                request_context: None,
                callee: String::new(),
                method_hint: None,
                url,
                enclosing: None,
                caller: None,
                span: NOWHERE,
            },
            place.file,
            &constants,
        )?;
        resolved.value.as_literal()
    }
}

/// The last name of what a pass calls, as its declaration bears it: an
/// imported alias is the name it is imported by.
fn called_name<'a>(file: &'a FileAnalysis, pass: &'a ClientPass) -> Option<&'a str> {
    let last = match &pass.call.callee {
        ClientExpr::Ref(chain) => chain.rsplit('.').next()?,
        ClientExpr::Attr(_, name) => name,
        _ => return None,
    };
    let bindings = file.clients.scopes.first()?.bindings.get(last);
    let imported = bindings
        .into_iter()
        .flatten()
        .find_map(|binding| match &binding.value {
            ClientExpr::Import {
                name: Some(name), ..
            } if name != "default" => Some(name.as_str()),
            _ => None,
        });
    Some(match (&pass.call.callee, imported) {
        (ClientExpr::Ref(chain), Some(name)) if !chain.contains('.') => name,
        _ => last,
    })
}

/// Where a fact is, to tell it from the others.
fn address<T>(fact: &T) -> usize {
    std::ptr::from_ref(fact).addr()
}

/// The function whose parameter `base` is, and which one, when the name is
/// bound to nothing else.
fn parameter<'a>(base: &ClientExpr, place: Place<'a>) -> Option<(Place<'a>, usize)> {
    let ClientExpr::Ref(name) = base else {
        return None;
    };
    let mut current = Some(place.scope);
    while let Some(index) = current {
        let scope = place.at(index);
        if let Some(bindings) = scope.get().bindings.get(name) {
            return match bindings.as_slice() {
                [only] => match only.value {
                    ClientExpr::Param(index) => Some((scope, index)),
                    _ => None,
                },
                _ => None,
            };
        }
        current = scope.get().parent;
    }
    None
}

/// The base a text is to a client.
fn read_base(text: &str, (library, in_process): Reading) -> Base {
    if text == PAGE_ORIGIN {
        return match library {
            // These put a `/` after it.
            Library::Ky | Library::Got => Base::Root,
            _ => Base::None,
        };
    }
    match library {
        Library::Httpx | Library::TestClient => match in_process {
            None => Base::Unknown,
            Some(false) => literal(text, Join::Slash),
            Some(true) => match path_of(text) {
                "" => Base::None,
                // Starlette before 0.37 joined as a link, and since then as
                // httpx does.
                _ if library == Library::TestClient => Base::Unknown,
                path => literal(path, Join::Slash),
            },
        },
        Library::Link => literal(text, Join::Link),
        Library::Wretch => literal(text, Join::Text),
        Library::OpenApiFetch => literal(text.strip_suffix('/').unwrap_or(text), Join::Text),
        Library::Ky | Library::Got => literal(text, Join::Slash),
    }
}

/// Whether an expression is the origin of the page a script runs in. A request
/// sent there goes where one with no base does.
fn is_page_origin(source: &str, place: Place<'_>) -> bool {
    let global = source.split('.').next().unwrap_or_default();
    let path = source
        .strip_prefix("window.")
        .or_else(|| source.strip_prefix("globalThis."))
        .or_else(|| source.strip_prefix("document."))
        .unwrap_or(source);
    let origin = path == "location.origin" || matches!(source, "self.origin" | "window.origin");
    let module = place.facts().scopes.first();
    origin
        && !crate::imports::is_python(place.file)
        && !is_local(global, place)
        && module.is_some_and(|module| !module.bindings.contains_key(global))
}

/// Whether `word` is bound between `place` and its module.
fn is_local(word: &str, place: Place<'_>) -> bool {
    let mut current = Some(place.scope);
    while let Some(index) = current.filter(|index| *index != 0) {
        let scope = &place.facts().scopes[index];
        if scope.bindings.contains_key(word) {
            return true;
        }
        current = scope.parent;
    }
    false
}

/// A class's own constructor.
fn constructor_of(class: Place<'_>) -> Option<Place<'_>> {
    let name = if crate::imports::is_python(class.file) {
        "__init__"
    } else {
        "constructor"
    };
    class
        .get()
        .bindings
        .get(name)?
        .iter()
        .find_map(|b| match b.value {
            ClientExpr::Scope(scope) => Some(class.at(scope)),
            _ => None,
        })
}

fn keyword<'a>(call: &'a ClientCall, name: &str) -> Option<&'a ClientExpr> {
    call.args
        .iter()
        .find(|(keyword, _)| keyword.as_deref() == Some(name))
        .map(|(_, value)| value)
}

fn positional(call: &ClientCall, index: usize) -> Option<&ClientExpr> {
    call.args
        .iter()
        .filter(|(keyword, _)| keyword.is_none())
        .nth(index)
        .map(|(_, value)| value)
}

/// The library a class or an imported client belongs to, by the package it
/// comes from.
fn library_of(name: &str) -> Option<Library> {
    match name {
        "httpx.Client" | "httpx.AsyncClient" => Some(Library::Httpx),
        "starlette.testclient.TestClient" | "fastapi.testclient.TestClient" => {
            Some(Library::TestClient)
        }
        "aiohttp.ClientSession"
        | "aiohttp.client.ClientSession"
        | "requests_toolbelt.sessions.BaseUrlSession" => Some(Library::Link),
        "openapi-fetch.default" => Some(Library::OpenApiFetch),
        "ky.default" => Some(Library::Ky),
        "got.default" | "got.got" => Some(Library::Got),
        "wretch.default" => Some(Library::Wretch),
        _ => None,
    }
}

/// The library whose client a call to `name` gives.
fn constructor(name: &str) -> Option<Library> {
    match name {
        "ky.default.create" | "ky.default.extend" => Some(Library::Ky),
        "got.default.extend" | "got.got.extend" => Some(Library::Got),
        // Called, these send a request.
        "ky.default" | "got.default" | "got.got" => None,
        _ => library_of(name),
    }
}

/// Whether what `name` stands for, or is a part of, is in [`SENDS_NOTHING`].
fn sends_nothing(name: &str) -> bool {
    SENDS_NOTHING.iter().any(|known| {
        name.strip_prefix(known)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

fn is_inert(value: &Value<'_>) -> bool {
    match value {
        Value::Inert => true,
        Value::Package(name) => sends_nothing(name),
        _ => false,
    }
}

/// Whether a function of React or Vue gives back what it is given, or what the
/// function it is given returns, in an object or not.
fn holds(name: &str) -> bool {
    name.split_once('.').is_some_and(|(package, function)| {
        let function = function.strip_prefix("default.").unwrap_or(function);
        match package {
            "react" => matches!(function, "useMemo" | "useRef"),
            "vue" => matches!(
                function,
                "computed" | "reactive" | "ref" | "shallowReactive" | "shallowRef"
            ),
            _ => false,
        }
    })
}

fn is_in_process_transport(name: &str) -> bool {
    matches!(name, "httpx.ASGITransport" | "httpx.WSGITransport")
}

/// Whether nothing found says what the value is.
fn says_nothing(values: &Values<'_>) -> bool {
    values
        .iter()
        .all(|value| matches!(value, Value::Unknown | Value::Nothing))
}

/// Reads every known string as unknown.
fn forget_text(values: &mut Values<'_>) {
    for value in values {
        if matches!(value, Value::Text(_)) {
            *value = Value::Unknown;
        }
    }
}

fn contains(outer: Span, inner: Span) -> bool {
    (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
        && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
}

fn is_absolute(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// The text a URL starts with.
fn leading_text(url: &UrlObservation) -> Option<&str> {
    match url {
        UrlObservation::Literal { value } => Some(value),
        UrlObservation::Template { parts } => match parts.first()? {
            TemplatePart::Text { value } => Some(value),
            TemplatePart::Expression { .. } => None,
        },
        UrlObservation::Dynamic { .. } => None,
    }
}

/// The path of a base an in-process client is given; empty for a host alone.
fn path_of(base: &str) -> &str {
    let path = match base.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |slash| &rest[slash..]),
        None => base,
    };
    if path == "/" { "" } else { path }
}

/// A base written out: a local path or an absolute URL, with nothing in it
/// that would not simply come before the request's path.
fn literal(base: &str, join: Join) -> Base {
    if base.is_empty() {
        return Base::None;
    }
    let path = match base.split_once("://") {
        Some(("http" | "https", rest)) if !rest.is_empty() => rest,
        None if base.starts_with('/') && !base.starts_with("//") => base,
        _ => return Base::Unknown,
    };
    if path.contains(['?', '#', '\\']) || path.split('/').any(|s| matches!(s, "." | "..")) {
        return Base::Unknown;
    }
    if base == "/" && join != Join::Text {
        return Base::Root;
    }
    Base::Literal(base.to_owned(), join)
}

/// What comes before `url`, with one `/` between them, when `base` is joined
/// to it as `join` does; `None` when that is not what the join gives.
fn prefix(base: &str, join: Join, url: &UrlObservation) -> Option<String> {
    let rooted = leading_text(url)?.starts_with('/');
    match join {
        Join::Slash => Some(base.to_owned()),
        Join::Text => (base.ends_with('/') != rooted).then(|| base.to_owned()),
        Join::Link => {
            let host = base.find("://").map_or(0, |at| {
                base[at + 3..].find('/').map_or(base.len(), |s| at + 3 + s)
            });
            if rooted {
                return Some(base[..host].to_owned());
            }
            // The last segment without a `/` after it is replaced.
            let directory = base[host..].rfind('/').map_or(host, |slash| host + slash);
            Some(base[..directory].to_owned())
        }
    }
}

/// Whether the call's own options give it a base.
///
/// On a client whose library is not known, the object after the URL of a
/// `post`, `put` or `patch` is the body, whatever keys it has (#173).
fn options_set_base(
    request: &ClientRequest,
    call: &HttpCallObservation,
    library: Option<Library>,
) -> bool {
    let takes_options = matches!(
        library,
        Some(Library::Ky | Library::Got | Library::OpenApiFetch)
    );
    let method = call.callee.rsplit('.').next().unwrap_or_default();
    let has_body = matches!(
        method.to_ascii_lowercase().as_str(),
        "post" | "put" | "patch"
    );
    request.objects.iter().any(|(index, object)| {
        (*index != 1 || takes_options || !has_body)
            && object.entries.iter().any(|(key, value)| {
                *value != ClientExpr::Nothing
                    && (BASE_KEYS.contains(&key.as_str())
                        || (library == Some(Library::Ky) && key == "prefix"))
            })
    })
}

/// Whether the call's own options hold a spread, which may give a base.
fn options_are_open(request: &ClientRequest) -> bool {
    request.objects.iter().any(|(_, object)| object.open)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use cartograph_parser::Analyzer;

    use super::*;

    /// What each request of `files` is sent on, and how many expressions were
    /// followed to say so.
    fn contexts(files: &[(String, String)]) -> (Vec<Option<RequestContext>>, usize) {
        let mut analyzer = Analyzer::new().unwrap();
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .map(|(path, source)| analyzer.analyze_source(path, source).unwrap())
            .collect();
        let modules = ModuleIndex::build(&analyses);
        let exported = crate::dynamic::collect_exported_constants(&analyses);
        let bases = ClientBases::build(&analyses, &modules, &exported);
        let mut found = Vec::new();
        for file in &analyses {
            for call in &file.http_calls {
                found.push(bases.context(file, call, &call.url));
            }
        }
        (found, bases.followed.get())
    }

    fn file(path: &str, source: &str) -> (String, String) {
        (path.to_owned(), source.to_owned())
    }

    const GITHUB: &str = "import httpx\nclient = httpx.Client(base_url='https://a.example')\n";

    fn github() -> RequestContext {
        RequestContext::ClientBase("https://a.example".to_owned())
    }

    /// `count` modules that each star-import every other, one of which has the
    /// client when `built`.
    fn star_cycle(count: usize, built: bool) -> Vec<(String, String)> {
        let mut files = vec![
            file("pkg/__init__.py", ""),
            file("c.py", "from pkg.m0 import *\nclient.get('/user')\n"),
        ];
        for module in 0..count {
            let mut source = String::new();
            for other in (0..count).filter(|other| *other != module) {
                let _ = writeln!(source, "from pkg.m{other} import *");
            }
            if built && module == count - 1 {
                source.push_str(GITHUB);
            }
            files.push((format!("pkg/m{module}.py"), source));
        }
        files
    }

    #[test]
    fn star_imports_in_a_cycle_are_each_read_once() {
        assert_eq!(contexts(&star_cycle(3, true)).0, [Some(github())]);
        let (found, work) = contexts(&star_cycle(40, false));
        assert_eq!(found, [None]);
        assert!(work < 20, "{work} expressions followed");
        // A package whose modules star-import the package itself.
        let mut files = vec![file("c.py", "from models import *\nclient.get('/user')\n")];
        let mut package = String::new();
        for module in 0..5 {
            let _ = writeln!(package, "from .s{module} import *");
            files.push((
                format!("models/s{module}.py"),
                "from models import *\n".to_owned(),
            ));
        }
        files.push(("models/__init__.py".to_owned(), package));
        let (found, work) = contexts(&files);
        assert_eq!(found, [None]);
        assert!(work < 20, "{work} expressions followed");
    }

    #[test]
    fn a_ladder_of_star_imports_is_read_once_per_module() {
        let mut files = vec![
            file("pkg/__init__.py", ""),
            file("pkg/m30a.py", GITHUB),
            file("pkg/m30b.py", ""),
            file("c.py", "from pkg.m0a import *\nclient.get('/user')\n"),
        ];
        for level in 0..30 {
            for side in ["a", "b"] {
                let next = level + 1;
                files.push((
                    format!("pkg/m{level}{side}.py"),
                    format!("from pkg.m{next}a import *\nfrom pkg.m{next}b import *\n"),
                ));
            }
        }
        let (found, work) = contexts(&files);
        assert_eq!(found, [Some(github())]);
        assert!(work < 50, "{work} expressions followed");
    }

    #[test]
    fn classes_that_extend_each_other_are_each_read_once() {
        let mut source = String::new();
        for class in 0..12 {
            let bases: Vec<String> = (0..12)
                .filter(|other| *other != class)
                .map(|other| format!("C{other}"))
                .collect();
            let _ = writeln!(source, "class C{class}({}):\n    pass", bases.join(", "));
        }
        source.push_str("c = C0()\nc.get('/user')\nc.client.get('/user')\n");
        let (found, work) = contexts(&[file("c.py", &source)]);
        assert_eq!(found, [None, None]);
        assert!(work < 12 * 12 * 40, "{work} expressions followed");
    }

    #[test]
    fn a_ladder_of_classes_is_read_once_per_class() {
        let mut source =
            "import httpx\nclass A20(httpx.Client):\n    pass\nclass B20:\n    pass\n".to_owned();
        for level in (0..20).rev() {
            let next = level + 1;
            for side in ["A", "B"] {
                let _ = writeln!(source, "class {side}{level}(A{next}, B{next}):\n    pass");
            }
        }
        source.push_str("c = A0(base_url='https://a.example')\nc.get('/user')\nc.x.get('/user')\n");
        let (found, work) = contexts(&[file("c.py", &source)]);
        assert_eq!(found[0], Some(github()));
        assert!(work < 1000, "{work} expressions followed");
    }

    /// Functions that return, pass and call each other both ways.
    #[test]
    fn functions_in_a_cycle_are_each_read_once() {
        let mut source = String::new();
        for function in 0..12 {
            let _ = writeln!(source, "def f{function}(client):\n    client.get('/user')");
            for other in 0..12 {
                let _ = writeln!(source, "    if client:\n        return f{other}(client)");
            }
        }
        source.push_str("import httpx\nf0(httpx.Client(base_url='https://a.example'))\n");
        let (found, work) = contexts(&[file("c.py", &source)]);
        assert_eq!(found, vec![Some(github()); 12]);
        assert!(work < 12 * 12 * 12 * 10, "{work} expressions followed");
    }

    /// A chain of calls is followed once a link, not once for its method and
    /// once for its object at every link.
    #[test]
    fn a_chain_of_calls_is_followed_once_a_link() {
        let links = ".with_retry()".repeat(14);
        let source = format!("client = make(){links}\nclient.get('/user')\n");
        let (found, work) = contexts(&[file("c.py", &source)]);
        assert_eq!(found, [None]);
        assert!(work < 100, "{work} expressions followed");
    }

    /// Many clients of one name, and many requests on it.
    #[test]
    fn requests_on_one_name_share_its_answer() {
        let pairs = "client = httpx.Client()\nclient.get('/user')\n".repeat(300);
        let (found, work) = contexts(&[file("c.py", &format!("import httpx\n{pairs}"))]);
        assert_eq!(found, vec![None; 300]);
        assert!(work < 300 * 5, "{work} expressions followed");
    }

    /// A name of the list stands for what the package has, and not for another
    /// package or entry point that begins with it.
    #[test]
    fn a_package_that_sends_nothing_is_known_by_its_whole_name() {
        for name in [
            "hono",
            "hono.Hono",
            "globalThis.Map",
            "next/headers.cookies",
            "node:url.URLSearchParams",
            "url.default.URL",
        ] {
            assert!(sends_nothing(name), "{name}");
        }
        for name in [
            "hono/client.hc",
            "redis-http.get",
            "globalThis.Mapper",
            "url-join.default",
            "ky",
        ] {
            assert!(!sends_nothing(name), "{name}");
        }
    }
}
