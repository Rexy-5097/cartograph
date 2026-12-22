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
//! Axios instances bound once at module scope are
//! [`AxiosBases`](crate::AxiosBases)' to decide, which also tracks what
//! changes their `defaults`. One built anywhere else is refused here when it
//! has a base.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use cartograph_parser::clients::{
    BASE_KEYS, ClientBinding, ClientCall, ClientExpr, ClientFacts, ClientObject, ClientPass,
    ClientRequest, ClientScope, ScopeKind,
};
use cartograph_parser::model::{
    FileAnalysis, HttpCallObservation, RequestContext, Span, TemplatePart, UrlObservation,
};

use crate::dynamic::{ExportedConstants, resolve_url, scope_for_file_in};
use crate::{ModuleIndex, Scope};

/// How many steps — names, attributes, calls, imports — are followed from a
/// receiver to what built it.
const MAX_STEPS: usize = 32;

/// The Python packages whose clients are known here; see [`library_of`].
const LIBRARY_PACKAGES: [&str; 5] = [
    "httpx",
    "aiohttp",
    "starlette",
    "fastapi",
    "requests_toolbelt",
];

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
    /// This, joined this way.
    Literal(String, Join),
    /// Something that is not known.
    Unknown,
}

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

fn add<'a>(values: &mut Values<'a>, more: Values<'a>) {
    for value in more {
        if !values.contains(&value) {
            values.push(value);
        }
    }
}

/// A question asked while following a receiver, for not asking it twice.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Question<'a> {
    Param(&'a str, usize, usize),
    Returns(&'a str, usize),
    Name(&'a str, usize, String),
    Attribute(&'a str, usize, String),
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
    constants: RefCell<HashMap<&'a str, std::rc::Rc<Scope>>>,
    answers: RefCell<HashMap<Question<'a>, Values<'a>>>,
    asking: RefCell<Vec<Question<'a>>>,
    /// How often a question was met while it was being answered. An answer
    /// reached that way is partial and is not kept.
    cut: Cell<usize>,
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
            constants: RefCell::default(),
            answers: RefCell::default(),
            asking: RefCell::default(),
            cut: Cell::new(0),
        };
        for file in analyses {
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
                for value in bases.follow(&change.client, place, Some(change.at), 0) {
                    let at = match value {
                        Value::Client { at, .. } => at,
                        // `self.base_url = …` in a client's own subclass.
                        Value::Object(class) => match bases.as_client(class) {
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
        let request = file
            .clients
            .requests
            .iter()
            .find(|request| request.span == call.span)?;
        // The call names its own host, which no base comes before.
        if leading_text(url).is_some_and(is_absolute) {
            return None;
        }
        let place = Place {
            file,
            scope: request.scope,
        };
        let mut values = self.follow(&request.receiver, place, Some(request.span), 0);
        values.retain(|value| *value != Value::Nothing);
        let library = values.iter().find_map(|value| match value {
            Value::Client { library, .. } => *library,
            Value::Package(name) => library_of(name),
            _ => None,
        });
        let mut bases: Vec<Base> = Vec::new();
        for value in &values {
            let base = self.base_of(value);
            if !bases.contains(&base) {
                bases.push(base);
            }
        }
        if options_set_base(request, call, library) {
            return Some(RequestContext::ClientBaseUnresolved);
        }
        match bases.as_slice() {
            [] | [Base::None] => None,
            [Base::Literal(base, join)] if !options_are_open(request) => Some(
                prefix(base, *join, url).map_or(RequestContext::ClientBaseUnresolved, |prefix| {
                    RequestContext::ClientBase(prefix)
                }),
            ),
            _ => Some(RequestContext::ClientBaseUnresolved),
        }
    }

    fn base_of(&self, value: &Value<'a>) -> Base {
        match value {
            Value::Client { at, base, .. } => {
                if self.rebased.contains(at) || (*base != Base::None && self.rewritten.contains(at))
                {
                    Base::Unknown
                } else {
                    base.clone()
                }
            }
            Value::Object(class) => self
                .as_client(*class)
                .map_or(Base::None, |client| self.base_of(&client)),
            _ => Base::None,
        }
    }

    // ── Following an expression ──────────────────────────────────────

    /// What `expr`, written in `place`, may be. `at` is where it is read, when
    /// that is inside the scope it is looked up in.
    fn follow(
        &self,
        expr: &'a ClientExpr,
        place: Place<'a>,
        at: Option<Span>,
        steps: usize,
    ) -> Values<'a> {
        if steps > MAX_STEPS {
            return vec![Value::Unknown];
        }
        let steps = steps + 1;
        match expr {
            ClientExpr::Ref(chain) => {
                let Some((head, attributes)) = chain.split_first() else {
                    return vec![Value::Unknown];
                };
                let mut values = self.name(head, place, at, steps);
                for attribute in attributes {
                    values = self.attribute(&values, attribute, steps);
                }
                values
            }
            ClientExpr::Attr(object, name) => {
                let object = self.follow(object, place, at, steps);
                self.attribute(&object, name, steps)
            }
            ClientExpr::Call(call) => self.call(call, place, at, steps),
            ClientExpr::Any(options) => {
                let mut values = Vec::new();
                for option in options {
                    add(&mut values, self.follow(option, place, at, steps));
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
                self.imported(place.file, module, name.as_deref(), steps)
            }
            ClientExpr::Param(index) => self.param(place, *index, steps),
            ClientExpr::Typed(types) => self.typed(types, place, steps),
            ClientExpr::Nothing => vec![Value::Nothing],
            ClientExpr::Object(object) => vec![Value::Record(object, place)],
            ClientExpr::Text(_) | ClientExpr::Opaque => vec![Value::Unknown],
        }
    }

    /// Answers `question` once.
    fn ask(&self, question: Question<'a>, answer: impl FnOnce() -> Values<'a>) -> Values<'a> {
        if let Some(known) = self.answers.borrow().get(&question) {
            return known.clone();
        }
        if self.asking.borrow().contains(&question) {
            self.cut.set(self.cut.get() + 1);
            return Vec::new();
        }
        self.asking.borrow_mut().push(question.clone());
        let before = self.cut.get();
        let values = answer();
        self.asking.borrow_mut().pop();
        if self.cut.get() == before || self.asking.borrow().is_empty() {
            self.answers.borrow_mut().insert(question, values.clone());
        }
        values
    }

    /// What `name` is where `place` reads it.
    fn name(&self, name: &str, place: Place<'a>, at: Option<Span>, steps: usize) -> Values<'a> {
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
                    return self.bindings(bindings, place.at(index), name, at, steps);
                }
            }
            current = scope.parent;
        }
        self.starred(place.at(0), name, steps)
    }

    /// Every value a scope binds a name to; or, inside a `with … as name`,
    /// the one that statement binds.
    fn bindings(
        &self,
        bindings: &'a [ClientBinding],
        place: Place<'a>,
        name: &str,
        at: Option<Span>,
        steps: usize,
    ) -> Values<'a> {
        if let Some(at) = at {
            let entered = bindings
                .iter()
                .filter(|b| b.within.is_some_and(|within| contains(within, at)))
                .max_by_key(|b| (b.at.start_line, b.at.start_column));
            if let Some((binding, within)) = entered.and_then(|b| Some((b, b.within?))) {
                let rebound = bindings
                    .iter()
                    .any(|b| b.at != binding.at && contains(within, b.at));
                if !rebound {
                    return self.binding(binding, place, steps);
                }
            }
        }
        let question = Question::Name(&place.file.path, place.scope, name.to_owned());
        self.ask(question, || {
            let mut values = Vec::new();
            let (declared, assigned): (Vec<_>, Vec<_>) = bindings
                .iter()
                .partition(|b| matches!(b.value, ClientExpr::Typed(_)));
            for binding in assigned {
                add(&mut values, self.binding(binding, place, steps));
            }
            // A declared type is what is known when no value is.
            if says_nothing(&values) {
                for binding in declared {
                    add(&mut values, self.binding(binding, place, steps));
                }
            }
            values
        })
    }

    fn binding(&self, binding: &'a ClientBinding, place: Place<'a>, steps: usize) -> Values<'a> {
        self.follow(
            &binding.value,
            place.at(binding.scope),
            Some(binding.at),
            steps,
        )
    }

    /// What a module's star imports or re-exports give `name`.
    fn starred(&self, module: Place<'a>, name: &str, steps: usize) -> Values<'a> {
        if steps > MAX_STEPS {
            return vec![Value::Unknown];
        }
        for star in &module.get().stars {
            if let Some(from) = self.module(module.file, star) {
                let values = self.member(from, name, steps + 1);
                if !says_nothing(&values) {
                    return values;
                }
            }
        }
        vec![Value::Unknown]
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

    fn imported(
        &self,
        file: &'a FileAnalysis,
        module: &str,
        name: Option<&str>,
        steps: usize,
    ) -> Values<'a> {
        let found = self.module(file, module);
        match (found, name) {
            (Some(found), None) => vec![Value::Module(&found.path)],
            (Some(found), Some(name)) => {
                let values = self.member(found, name, steps);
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

    /// What a project module gives another by `name`.
    fn member(&self, file: &'a FileAnalysis, name: &str, steps: usize) -> Values<'a> {
        let place = Place { file, scope: 0 };
        // A file that could not be read has no scopes.
        let Some(module) = file.clients.scopes.first() else {
            return vec![Value::Unknown];
        };
        if steps > MAX_STEPS {
            return vec![Value::Unknown];
        }
        for names in [&module.exports, &module.bindings] {
            if let Some(bindings) = names.get(name) {
                // Apart from the binding's own name: `export { a as b, b as a }`.
                if std::ptr::eq(names, &raw const module.exports) {
                    let mut values = Vec::new();
                    for binding in bindings {
                        add(&mut values, self.binding(binding, place, steps + 1));
                    }
                    return values;
                }
                return self.bindings(bindings, place, name, None, steps + 1);
            }
        }
        self.starred(place, name, steps)
    }

    fn attribute(&self, objects: &Values<'a>, name: &str, steps: usize) -> Values<'a> {
        let mut values = Vec::new();
        for object in objects {
            let found = match object {
                Value::Module(path) => match self.files.get(path) {
                    Some(file) => {
                        let found = self.member(file, name, steps);
                        let inner = says_nothing(&found)
                            .then(|| self.package_module(file, name))
                            .flatten();
                        inner.map_or(found, |inner| vec![Value::Module(&inner.path)])
                    }
                    None => vec![Value::Unknown],
                },
                Value::Package(package) => vec![Value::Package(format!("{package}.{name}"))],
                Value::Object(class) => self.member_of_class(*class, name, true, steps),
                Value::Class(class) => self.member_of_class(*class, name, false, steps),
                Value::Record(record, place) => {
                    let mut entries = record.entries.iter().rev();
                    match entries.find(|(key, _)| key == name) {
                        Some((_, value)) => self.follow(value, *place, None, steps),
                        None => vec![Value::Unknown],
                    }
                }
                Value::Nothing => continue,
                _ => vec![Value::Unknown],
            };
            add(&mut values, found);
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
    fn member_of_class(
        &self,
        class: Place<'a>,
        name: &str,
        of_object: bool,
        steps: usize,
    ) -> Values<'a> {
        if steps > MAX_STEPS {
            return vec![Value::Unknown];
        }
        let question = Question::Attribute(&class.file.path, class.scope, name.to_owned());
        let found = self.ask(question, || {
            if let Some(bindings) = class.get().bindings.get(name) {
                return self.bindings(bindings, class, name, None, steps + 1);
            }
            let mut values = Vec::new();
            for base in self.bases(class, steps) {
                if let Value::Class(base) = base {
                    add(
                        &mut values,
                        self.member_of_class(base, name, false, steps + 1),
                    );
                }
            }
            if values.is_empty() {
                values.push(Value::Unknown);
            }
            values
        });
        let mut values = Vec::new();
        for value in found {
            match value {
                Value::Function(method, _) if of_object && method.get().property => {
                    add(&mut values, self.returns(method, steps + 1));
                }
                Value::Function(method, _) if of_object => {
                    add(
                        &mut values,
                        vec![Value::Function(method, !method.get().is_static)],
                    );
                }
                other => add(&mut values, vec![other]),
            }
        }
        values
    }

    fn bases(&self, class: Place<'a>, steps: usize) -> Values<'a> {
        let mut values = Vec::new();
        let outside = class.at(class.get().parent.unwrap_or_default());
        for base in &class.get().bases {
            add(&mut values, self.follow(base, outside, None, steps + 1));
        }
        values
    }

    /// A project class that is itself a library client, as the client its
    /// objects are: `class GitHub(httpx.Client)`.
    fn as_client(&self, class: Place<'a>) -> Option<Value<'a>> {
        self.subclass_client(class, None, 0)
    }

    fn subclass_client(
        &self,
        class: Place<'a>,
        created: Option<(&'a ClientCall, Place<'a>)>,
        steps: usize,
    ) -> Option<Value<'a>> {
        if steps > MAX_STEPS {
            return None;
        }
        // What this class hands its base's constructor: its own `super()`
        // call, or, having no constructor, the call that builds the object.
        let constructor = constructor_of(class);
        let handed = match &class.get().super_init {
            Some((scope, call)) => Some((call, class.at(*scope))),
            None if constructor.is_none() => created,
            None => None,
        };
        for base in self.bases(class, steps) {
            let client = match base {
                Value::Package(name) => {
                    let Some(library) = library_of(&name) else {
                        continue;
                    };
                    let client = match handed {
                        Some((call, place)) => self.constructed(library, call, place, steps + 1),
                        None if constructor.is_none() => Base::None,
                        None => Base::Unknown,
                    };
                    Value::Client {
                        at: (&class.file.path, NOWHERE, class.scope + 1),
                        library: Some(library),
                        base: client,
                    }
                }
                Value::Class(base) => match self.subclass_client(base, handed, steps + 1) {
                    Some(client) => client,
                    None => continue,
                },
                _ => continue,
            };
            return Some(client);
        }
        None
    }

    fn returns(&self, function: Place<'a>, steps: usize) -> Values<'a> {
        if steps > MAX_STEPS {
            return vec![Value::Unknown];
        }
        let question = Question::Returns(&function.file.path, function.scope);
        self.ask(question, || {
            let mut values = Vec::new();
            for returned in &function.get().returns {
                add(&mut values, self.binding(returned, function, steps));
            }
            values
        })
    }

    // ── Parameters ───────────────────────────────────────────────────

    /// What a parameter holds: the dependency it declares, the pytest fixture
    /// it requests, or what the calls that can be seen pass for it. Only when
    /// none of those says does its annotation decide.
    fn param(&self, function: Place<'a>, index: usize, steps: usize) -> Values<'a> {
        if steps > MAX_STEPS {
            return vec![Value::Unknown];
        }
        let question = Question::Param(&function.file.path, function.scope, index);
        self.ask(question, || {
            let Some(param) = function.get().params.get(index) else {
                return vec![Value::Unknown];
            };
            let mut values = Vec::new();
            if let Some(default) = &param.default {
                add(
                    &mut values,
                    self.default_value(default, function, steps + 1),
                );
            }
            if let Some(fixtures) = self.fixture(function, &param.name, steps + 1) {
                add(&mut values, fixtures);
            } else {
                add(&mut values, self.passed(function, index, steps + 1));
            }
            if says_nothing(&values) {
                let typed = self.typed(&param.types, function, steps + 1);
                if !says_nothing(&typed) {
                    return typed;
                }
            }
            // `client=None`: whoever passes one cannot be seen.
            if values.iter().all(|value| *value == Value::Nothing) {
                values.push(Value::Unknown);
            }
            values
        })
    }

    /// A parameter's default, `Depends(factory)` read as what the factory
    /// gives.
    fn default_value(
        &self,
        default: &'a ClientExpr,
        function: Place<'a>,
        steps: usize,
    ) -> Values<'a> {
        let outside = function.at(function.get().parent.unwrap_or_default());
        if let ClientExpr::Call(call) = default {
            let depends = match &call.callee {
                ClientExpr::Ref(chain) => chain.last().is_some_and(|name| name == "Depends"),
                _ => false,
            };
            if depends {
                let mut values = Vec::new();
                for (keyword, factory) in &call.args {
                    if keyword.as_deref().is_none_or(|k| k == "dependency") {
                        for factory in self.follow(factory, outside, None, steps) {
                            match factory {
                                Value::Function(factory, _) => {
                                    add(&mut values, self.returns(factory, steps));
                                }
                                Value::Class(class) => add(&mut values, vec![Value::Object(class)]),
                                _ => add(&mut values, vec![Value::Unknown]),
                            }
                        }
                    }
                }
                return values;
            }
        }
        self.follow(default, outside, None, steps)
    }

    /// Adds a file fixtures are looked for in, and those it star-imports.
    fn add_fixture_file(&self, files: &mut Vec<&'a FileAnalysis>, file: &'a FileAnalysis) {
        if files.iter().any(|known| known.path == file.path) {
            return;
        }
        files.push(file);
        for star in file.clients.scopes.iter().take(1).flat_map(|s| &s.stars) {
            if let Some(from) = self.module(file, star) {
                self.add_fixture_file(files, from);
            }
        }
    }

    /// What the pytest fixture `name` gives a test or another fixture: the
    /// nearest one, in the file, then in each `conftest.py` above it, then in
    /// the modules their `pytest_plugins` name.
    fn fixture(&self, function: Place<'a>, name: &str, steps: usize) -> Option<Values<'a>> {
        let scope = function.get();
        let requests = scope.fixture.is_some()
            || scope
                .name
                .as_deref()
                .is_some_and(|name| name.starts_with("test"));
        if !requests || !crate::imports::is_python(function.file) {
            return None;
        }
        let mut directory = function.file.path.as_str();
        let mut files = Vec::new();
        self.add_fixture_file(&mut files, function.file);
        while let Some((parent, _)) = directory.rsplit_once('/') {
            if let Some(file) = self.files.get(format!("{parent}/conftest.py").as_str()) {
                self.add_fixture_file(&mut files, file);
            }
            directory = parent;
        }
        if let Some(file) = self.files.get("conftest.py") {
            self.add_fixture_file(&mut files, file);
        }
        // A plugin may name others: the list grows while it is read.
        let mut next = 0;
        while let Some(file) = files.get(next).copied() {
            for plugin in &file.clients.plugins {
                if let Some(from) = self.module(file, plugin) {
                    self.add_fixture_file(&mut files, from);
                }
            }
            next += 1;
        }
        for file in files {
            let mut found = Vec::new();
            for (index, scope) in file.clients.scopes.iter().enumerate() {
                // A fixture that overrides one of its own name requests the
                // other.
                let itself = file.path == function.file.path && index == function.scope;
                if scope.fixture.as_deref() == Some(name) && !itself {
                    found.push(Place { file, scope: index });
                }
            }
            if found.is_empty() {
                // A fixture imported into the file is one of its own.
                let imported = file.clients.scopes.first().and_then(|module| {
                    let bindings = module.bindings.get(name)?;
                    let values =
                        self.bindings(bindings, Place { file, scope: 0 }, name, None, steps);
                    values.into_iter().find_map(|value| match value {
                        Value::Function(place, _) if place.get().fixture.is_some() => Some(place),
                        _ => None,
                    })
                });
                found.extend(imported.filter(|place| *place != function));
            }
            if !found.is_empty() {
                let mut values = Vec::new();
                for fixture in found {
                    add(&mut values, self.returns(fixture, steps));
                }
                return Some(values);
            }
        }
        None
    }

    /// What the calls to `function` that can be followed to it pass for its
    /// parameter `index`.
    fn passed(&self, function: Place<'a>, index: usize, steps: usize) -> Values<'a> {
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
        let names: Vec<&str> = match constructor {
            Some(class) => class.get().name.as_deref().into_iter().collect(),
            None => match scope.name.as_deref() {
                Some(name) => vec![name],
                None => bound_names(function),
            },
        };
        for name in names {
            for (file, pass) in self.passes.get(name).into_iter().flatten() {
                let place = Place {
                    file,
                    scope: pass.scope,
                };
                let at = Some(pass.call.span);
                let called = self.follow(&pass.call.callee, place, at, steps);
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
                let positional = pass
                    .call
                    .args
                    .iter()
                    .filter(|(keyword, _)| keyword.is_none());
                let argument = pass
                    .call
                    .args
                    .iter()
                    .find(|(keyword, _)| keyword.as_deref() == Some(param))
                    .or_else(|| positional.into_iter().nth(index.checked_sub(offset)?));
                if let Some((_, argument)) = argument {
                    add(&mut values, self.follow(argument, place, at, steps));
                }
            }
        }
        values
    }

    /// What a declared type says: an object of a project class; or a client
    /// whose base nothing here shows. A path alone can only be sent on an
    /// httpx or aiohttp client that has one.
    fn typed(&self, types: &'a [ClientExpr], place: Place<'a>, steps: usize) -> Values<'a> {
        let mut values = Vec::new();
        for declared in types {
            for value in self.follow(declared, place, None, steps) {
                match value {
                    Value::Class(class) => add(&mut values, vec![Value::Object(class)]),
                    Value::Package(name) => {
                        let library = library_of(&name);
                        if matches!(library, Some(Library::Httpx | Library::Link)) {
                            add(
                                &mut values,
                                vec![Value::Client {
                                    at: (&place.file.path, NOWHERE, 0),
                                    library,
                                    base: Base::Unknown,
                                }],
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        if values.is_empty() {
            values.push(Value::Unknown);
        }
        values
    }

    // ── Calls ────────────────────────────────────────────────────────

    fn call(
        &self,
        call: &'a ClientCall,
        place: Place<'a>,
        at: Option<Span>,
        steps: usize,
    ) -> Values<'a> {
        if let Some(value) = self.method_of_client(call, place, at, steps) {
            return vec![value];
        }
        let mut values = Vec::new();
        for callee in self.follow(&call.callee, place, at, steps) {
            let built = |library: Option<Library>, base: Base| Value::Client {
                at: (&place.file.path, call.span, 0),
                library,
                base,
            };
            let made = match callee {
                Value::Package(name) if is_in_process_transport(&name) => vec![Value::InProcess],
                Value::Package(name) => match constructor(&name) {
                    Some(library) => vec![built(
                        Some(library),
                        self.constructed(library, call, place, steps),
                    )],
                    None => vec![self.foreign(call, place, at, steps, Some(&name))],
                },
                Value::Class(class) => {
                    match self.subclass_client(class, Some((call, place)), steps) {
                        Some(client) => vec![client],
                        None if self.states_base(call, place)
                            || self.states_base_by_position(class, call, place) =>
                        {
                            vec![built(None, Base::Unknown)]
                        }
                        None => vec![Value::Object(class)],
                    }
                }
                Value::Function(function, _) => {
                    let made = self.returns(function, steps);
                    if says_nothing(&made) {
                        vec![self.foreign(call, place, at, steps, None)]
                    } else {
                        made
                    }
                }
                // `partial(httpx.Client, base_url=…)()`.
                based if self.is_based(&based) => vec![built(None, Base::Unknown)],
                Value::Nothing => continue,
                _ => vec![self.foreign(call, place, at, steps, None)],
            };
            add(&mut values, made);
        }
        values
    }

    /// `ky.extend({…})`, `api.create({…})`, `wretch("/api").url("/v1")`: a
    /// client made from another. `None` when the call is not one.
    fn method_of_client(
        &self,
        call: &'a ClientCall,
        place: Place<'a>,
        at: Option<Span>,
        steps: usize,
    ) -> Option<Value<'a>> {
        let (objects, method) = match &call.callee {
            ClientExpr::Ref(chain) if chain.len() > 1 => {
                let (method, object) = chain.split_last()?;
                let (head, attributes) = object.split_first()?;
                let mut values = self.name(head, place, at, steps);
                for attribute in attributes {
                    values = self.attribute(&values, attribute, steps);
                }
                (values, method)
            }
            ClientExpr::Attr(object, method) => (self.follow(object, place, at, steps), method),
            _ => return None,
        };
        let [Value::Client { library, base, at }] = objects.as_slice() else {
            return None;
        };
        let base = match (library, method.as_str()) {
            (Some(library @ (Library::Ky | Library::Got)), "extend" | "create") => {
                match self.constructed(*library, call, place, steps) {
                    // Only `extend` keeps what the client it extends had.
                    Base::None if method == "extend" => self.base_of(&objects[0]).clone(),
                    own => own,
                }
            }
            (Some(Library::Wretch), "url") => Base::Unknown,
            (Some(Library::Wretch), _) | (_, "__enter__" | "__aenter__") => {
                return Some(Value::Client {
                    at: *at,
                    library: *library,
                    base: base.clone(),
                });
            }
            _ => return None,
        };
        Some(Value::Client {
            at: (&place.file.path, call.span, 0),
            library: *library,
            base,
        })
    }

    /// What a call to something not known gives. A `base_url=` or
    /// `{ baseUrl }` it is given, or a client with a base handed to it, is
    /// evidence that what it gives has a base too; how that base is joined is
    /// not known.
    fn foreign(
        &self,
        call: &'a ClientCall,
        place: Place<'a>,
        at: Option<Span>,
        steps: usize,
        package: Option<&str>,
    ) -> Value<'a> {
        // Generated clients (`@hey-api/client-fetch`) are read at the paths
        // of the specification they are generated from.
        if package.is_some_and(|name| name.starts_with("@hey-api/")) {
            return Value::Unknown;
        }
        let in_process = self.in_process(call, place, steps) == Some(true);
        let states = if in_process {
            // Only a base with a path of its own moves the request.
            keyword(call, "base_url")
                .is_some_and(|base| !matches!(self.text(base, place).as_deref(), Some(b) if path_of(b).is_empty()))
        } else {
            self.states_base(call, place)
        };
        let wraps = || {
            call.args.iter().any(|(_, argument)| {
                let argument = match argument {
                    ClientExpr::Call(_) | ClientExpr::Ref(_) => argument,
                    // `useMemo(() => createClient({ baseUrl }), [])`.
                    ClientExpr::Scope(function) => {
                        let function = place.at(*function);
                        return function.get().kind == ScopeKind::Function
                            && self
                                .returns(function, steps)
                                .iter()
                                .any(|value| self.is_based(value));
                    }
                    _ => return false,
                };
                self.follow(argument, place, at, steps)
                    .iter()
                    .any(|value| self.is_based(value))
            })
        };
        if states || (!in_process && wraps()) {
            Value::Client {
                at: (&place.file.path, call.span, 0),
                library: None,
                base: Base::Unknown,
            }
        } else {
            Value::Unknown
        }
    }

    fn is_based(&self, value: &Value<'a>) -> bool {
        matches!(value, Value::Client { .. }) && self.base_of(value) != Base::None
    }

    /// Whether a call is given a base under one of its usual names.
    fn states_base(&self, call: &'a ClientCall, place: Place<'a>) -> bool {
        let given = |value: &'a ClientExpr| match value {
            ClientExpr::Nothing => false,
            _ => self.text(value, place).as_deref() != Some(""),
        };
        call.args.iter().any(|(keyword, value)| match value {
            ClientExpr::Object(object) => object
                .entries
                .iter()
                .any(|(key, value)| BASE_KEYS.contains(&key.as_str()) && given(value)),
            _ => {
                keyword
                    .as_deref()
                    .is_some_and(|keyword| BASE_KEYS.contains(&keyword))
                    && given(value)
            }
        })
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
        constructor
            .get()
            .params
            .iter()
            .skip(offset)
            .enumerate()
            .filter(|(_, param)| BASE_KEYS.contains(&param.name.as_str()))
            .filter_map(|(index, _)| positional(call, index))
            .any(|value| {
                *value != ClientExpr::Nothing && self.text(value, place).as_deref() != Some("")
            })
    }

    /// Whether a client calls an application object rather than the network:
    /// `Some(true)` when it is given one, `None` when its transport is not
    /// followed.
    fn in_process(&self, call: &'a ClientCall, place: Place<'a>, steps: usize) -> Option<bool> {
        if keyword(call, "app").is_some_and(|app| *app != ClientExpr::Nothing) {
            return Some(true);
        }
        let Some(transport) = keyword(call, "transport") else {
            return Some(false);
        };
        let values = self.follow(transport, place, Some(call.span), steps);
        if !values.is_empty() && values.iter().all(|v| *v == Value::InProcess) {
            Some(true)
        } else if values.contains(&Value::InProcess) {
            None
        } else {
            Some(false)
        }
    }

    /// The base a library's constructor is called with.
    fn constructed(
        &self,
        library: Library,
        call: &'a ClientCall,
        place: Place<'a>,
        steps: usize,
    ) -> Base {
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
                    self.in_process(call, place, steps)
                };
                let Some(base) = base else {
                    // `**options` may hold one, and a path needs one.
                    return if call.open && in_process != Some(true) {
                        Base::Unknown
                    } else {
                        Base::None
                    };
                };
                if *base == ClientExpr::Nothing {
                    return Base::None;
                }
                let Some(text) = self.text(base, place) else {
                    return Base::Unknown;
                };
                match in_process {
                    None => Base::Unknown,
                    Some(false) => literal(&text, Join::Slash),
                    Some(true) => match path_of(&text) {
                        "" => Base::None,
                        // Starlette before 0.37 joined as a link, and since
                        // then as httpx does.
                        _ if library == Library::TestClient => Base::Unknown,
                        path => literal(path, Join::Slash),
                    },
                }
            }
            Library::Link => match keyword(call, "base_url").or_else(|| positional(call, 0)) {
                Some(ClientExpr::Nothing) => Base::None,
                Some(base) => self
                    .text(base, place)
                    .map_or(Base::Unknown, |text| literal(&text, Join::Link)),
                None if call.open => Base::Unknown,
                None => Base::None,
            },
            Library::Wretch => match positional(call, 0) {
                None | Some(ClientExpr::Nothing) => Base::None,
                Some(base) => self
                    .text(base, place)
                    .map_or(Base::Unknown, |text| literal(&text, Join::Text)),
            },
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
        let base = match found {
            None | Some(ClientExpr::Nothing) => Base::None,
            Some(value) => match self.text(value, place) {
                None => Base::Unknown,
                Some(text) if library == Library::OpenApiFetch => {
                    literal(text.strip_suffix('/').unwrap_or(&text), Join::Text)
                }
                Some(text) => literal(&text, Join::Slash),
            },
        };
        // A hook may replace the request, as an axios interceptor may.
        if base != Base::None && config.entries.iter().any(|(key, _)| key == "hooks") {
            return Base::Unknown;
        }
        base
    }

    /// The text of a base, when it is a literal or a constant this analysis
    /// resolves. Every name it reads must be the module's own or imported: a
    /// local or a parameter of the same name is not the constant.
    fn text(&self, expr: &ClientExpr, place: Place<'a>) -> Option<String> {
        let url = match expr {
            ClientExpr::Text(UrlObservation::Literal { value }) => return Some(value.clone()),
            ClientExpr::Text(url) => url.clone(),
            ClientExpr::Ref(chain) => UrlObservation::Dynamic {
                source: chain.join("."),
            },
            _ => return None,
        };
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
        let constants = std::rc::Rc::clone(
            self.constants
                .borrow_mut()
                .entry(&place.file.path)
                .or_insert_with(|| {
                    std::rc::Rc::new(scope_for_file_in(place.file, self.exported, self.modules))
                }),
        );
        let resolved = resolve_url(
            &HttpCallObservation {
                request_context: None,
                callee: String::new(),
                method_hint: None,
                url,
                enclosing: None,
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
        ClientExpr::Ref(chain) => chain.last()?,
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
        (ClientExpr::Ref(chain), Some(name)) if chain.len() == 1 => name,
        _ => last,
    })
}

/// The names a function without one of its own is bound to in the scope
/// around it.
fn bound_names(function: Place<'_>) -> Vec<&str> {
    let Some(parent) = function.get().parent else {
        return Vec::new();
    };
    function.facts().scopes[parent]
        .bindings
        .iter()
        .filter(|(_, bindings)| {
            bindings
                .iter()
                .any(|b| b.value == ClientExpr::Scope(function.scope))
        })
        .map(|(name, _)| name.as_str())
        .collect()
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

fn is_in_process_transport(name: &str) -> bool {
    matches!(name, "httpx.ASGITransport" | "httpx.WSGITransport")
}

/// Whether nothing found says what the value is.
fn says_nothing(values: &Values<'_>) -> bool {
    values
        .iter()
        .all(|value| matches!(value, Value::Unknown | Value::Nothing))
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
    // `/` in front of a path is no base, however it is joined.
    if base == "/" && join != Join::Text {
        return Base::None;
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
