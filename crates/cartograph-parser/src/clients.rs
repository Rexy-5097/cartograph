//! What a file says about the HTTP clients its requests go through (#247,
//! #248).
//!
//! `client.get("/user")` is a request to `/user` only when `client` adds
//! nothing in front of it. `httpx.Client(base_url=…)`,
//! `aiohttp.ClientSession(base_url=…)`, `createClient({ baseUrl })` and
//! `ky.create({ prefixUrl })` all do, and the client may be built far from the
//! call: in a `with`, on `self`, in a factory or a fixture, in another module.
//!
//! These facts are the part of a file that question is answered from: which
//! scope binds which name to which expression, reduced to the few expression
//! shapes that can hold a client. They decide nothing. Which library a
//! constructor belongs to, what a name refers to and what base a request is
//! sent on are the resolver's questions (`cartograph_resolver::clients`), for
//! both languages.
//!
//! Axios instances created once at module scope have their own, older facts
//! ([`AxiosFacts`](crate::model::AxiosFacts)).

use std::collections::HashMap;

use tree_sitter::Node;

use crate::model::{Span, UrlObservation};

/// The keys by which a client, or one request, is configured with a base URL.
/// `prefix` is ky's own name for it and is left to the resolver, which knows
/// whether the client is ky's.
pub const BASE_KEYS: [&str; 4] = ["base_url", "baseUrl", "baseURL", "prefixUrl"];

/// The facts of one file; see the [module documentation](self).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientFacts {
    /// Every scope that binds names, the module's first.
    pub scopes: Vec<ClientScope>,
    /// The HTTP calls made on a receiver that can be named.
    pub requests: Vec<ClientRequest>,
    /// Statements that may change the base of a client that exists already.
    pub changes: Vec<BaseChange>,
    /// Calls that hand a name or a new object to a function.
    pub passes: Vec<ClientPass>,
    /// The modules `pytest_plugins` names: their fixtures are the tests' too.
    pub plugins: Vec<String>,
}

/// What kind of scope a [`ClientScope`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// The file.
    Module,
    /// A function, a method, a lambda or a comprehension.
    Function,
    /// A class; its bindings are its attributes, `self.x = …` included.
    Class,
    /// A brace block of a TypeScript function.
    Block,
}

/// One scope and what it binds.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientScope {
    /// What kind of scope.
    pub kind: ScopeKind,
    /// The scope around it, by index; `None` for the module.
    pub parent: Option<usize>,
    /// The declared name of a function or class.
    pub name: Option<String>,
    /// Each name bound here, with every value it is bound to.
    pub bindings: HashMap<String, Vec<ClientBinding>>,
    /// A function's parameters, in order.
    pub params: Vec<ClientParam>,
    /// What a function returns or yields.
    pub returns: Vec<ClientBinding>,
    /// A class's bases.
    pub bases: Vec<ClientExpr>,
    /// The `super().__init__(…)` a class makes, with the scope it is in.
    pub super_init: Option<(usize, ClientCall)>,
    /// The name a pytest fixture is requested by.
    pub fixture: Option<String>,
    /// A `@property`, `@cached_property` or getter: reading it calls it.
    pub property: bool,
    /// A `@staticmethod`: its first parameter is not the object.
    pub is_static: bool,
    /// The modules a Python `from … import *`, or a TypeScript
    /// `export * from`, takes names from.
    pub stars: Vec<String>,
    /// A TypeScript module's exports, by exported name.
    pub exports: HashMap<String, Vec<ClientBinding>>,
}

/// One value a name is bound to.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientBinding {
    /// The value.
    pub value: ClientExpr,
    /// The scope the value is written in, which is not the one it is bound in
    /// for `self.client = …` or `global client`.
    pub scope: usize,
    /// Where the binding is.
    pub at: Span,
    /// For `with … as name`, the whole statement: inside it the name is this
    /// value, whatever else the scope binds it to.
    pub within: Option<Span>,
}

/// A function parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientParam {
    /// Its name.
    pub name: String,
    /// The types its annotation names, `Optional` and `|` looked through.
    pub types: Vec<ClientExpr>,
    /// Its default value, or what `Annotated[…, Depends(…)]` states.
    pub default: Option<ClientExpr>,
}

/// An expression, reduced to the shapes that can hold a client.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientExpr {
    /// `client`, `self.client`, `httpx.Client`: a name and its attributes.
    Ref(Vec<String>),
    /// An attribute of anything else: `wretch("/api").url`.
    Attr(Box<ClientExpr>, String),
    /// A call, or a `new`.
    Call(Box<ClientCall>),
    /// One of several values: `a or b`, `x if c else y`.
    Any(Vec<ClientExpr>),
    /// A function or class, by its scope.
    Scope(usize),
    /// An imported name; `name` is `None` for the module itself.
    Import {
        /// The module as written, leading dots included.
        module: String,
        /// The name imported from it.
        name: Option<String>,
    },
    /// The enclosing function's parameter of this index.
    Param(usize),
    /// The object of the class with this scope: `self`, `this`.
    Instance(usize),
    /// Declared with these types and no value.
    Typed(Vec<ClientExpr>),
    /// A string, or an expression built with `+`.
    Text(UrlObservation),
    /// An object literal.
    Object(ClientObject),
    /// `None`, `null` or `undefined`: nothing to send a request on.
    Nothing,
    /// Anything else.
    Opaque,
}

/// An object literal's properties.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientObject {
    /// Each named property, in order, duplicates kept.
    pub entries: Vec<(String, ClientExpr)>,
    /// Whether a spread or a computed key may set any other.
    pub open: bool,
}

/// A call.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientCall {
    /// What is called.
    pub callee: ClientExpr,
    /// Where the call is.
    pub span: Span,
    /// Its arguments, each with its keyword if it has one.
    pub args: Vec<(Option<String>, ClientExpr)>,
    /// Whether `*args` or `**kwargs` may supply others.
    pub open: bool,
}

/// An HTTP call and what it is made on.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientRequest {
    /// The call, as
    /// [`HttpCallObservation::span`](crate::model::HttpCallObservation::span).
    pub span: Span,
    /// The scope it is in.
    pub scope: usize,
    /// What it is made on: `self.client` in `self.client.get(…)`.
    pub receiver: ClientExpr,
    /// The call's arguments that are object literals, by position.
    pub objects: Vec<(usize, ClientObject)>,
}

/// A statement that may change an existing client's base.
#[derive(Debug, Clone, PartialEq)]
pub struct BaseChange {
    /// The client.
    pub client: ClientExpr,
    /// The scope the statement is in.
    pub scope: usize,
    /// Where it is.
    pub at: Span,
    /// `client.base_url = …` sets a base where there may have been none.
    /// Otherwise what is added (`client.use(middleware)`) may rewrite a
    /// request, which is not taken to give a base to a client without one.
    pub sets: bool,
}

/// A call that hands a value to a function, for reading its parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientPass {
    /// The scope it is in.
    pub scope: usize,
    /// The call.
    pub call: ClientCall,
}

impl ClientScope {
    /// An empty scope.
    pub(crate) fn new(kind: ScopeKind, parent: Option<usize>, name: Option<String>) -> Self {
        Self {
            kind,
            parent,
            name,
            bindings: HashMap::new(),
            params: Vec::new(),
            returns: Vec::new(),
            bases: Vec::new(),
            super_init: None,
            fixture: None,
            property: false,
            is_static: false,
            stars: Vec::new(),
            exports: HashMap::new(),
        }
    }
}

impl ClientFacts {
    /// The nearest scope of `kind` from `scope` outwards, itself included.
    #[must_use]
    pub fn nearest(&self, scope: usize, kind: ScopeKind) -> Option<usize> {
        let mut current = Some(scope);
        while let Some(index) = current {
            let found = self.scopes.get(index)?;
            if found.kind == kind {
                return Some(index);
            }
            current = found.parent;
        }
        None
    }

    pub(crate) fn bind(&mut self, scope: usize, name: String, binding: ClientBinding) {
        self.scopes[scope]
            .bindings
            .entry(name)
            .or_default()
            .push(binding);
    }

    /// Whether the call may matter to what a parameter holds: some argument is
    /// a name or a new object, and the function can be named.
    pub(crate) fn hands_over(call: &ClientCall) -> bool {
        !matches!(call.callee, ClientExpr::Opaque)
            && call.args.iter().any(|(_, value)| {
                matches!(
                    value,
                    ClientExpr::Ref(_) | ClientExpr::Call(_) | ClientExpr::Any(_)
                )
            })
    }
}

/// Visits every named node under `root` in source order, handing each the
/// value its parent's visit returned: the scope it is in.
///
/// One cursor and no recursion: a file is read once, whatever its depth.
pub(crate) fn visit<'t>(root: Node<'t>, mut read: impl FnMut(Node<'t>, usize) -> usize) {
    let mut cursor = root.walk();
    let mut scopes = vec![0];
    loop {
        let node = cursor.node();
        let around = scopes.last().copied().unwrap_or_default();
        let inner = if node.is_named() {
            read(node, around)
        } else {
            around
        };
        if cursor.goto_first_child() {
            scopes.push(inner);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
            scopes.pop();
        }
    }
}

/// How deep an expression is read. Past it an operand is
/// [`ClientExpr::Opaque`], so a deeply nested file costs neither the stack nor
/// more than a fixed factor of its size.
pub(crate) const MAX_EXPRESSION_DEPTH: usize = 16;
