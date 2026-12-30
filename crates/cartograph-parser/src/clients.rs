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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tree_sitter::{Language, Node};

use crate::model::{FileAnalysis, Span, UrlObservation};
use crate::python::{is_plus_operator, url_observation};
use crate::syntax::{Source, is_operator, operand, request_span, span_of, text_of};
use crate::typescript::{string_content, template_parts};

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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScopeKind {
    /// The file.
    #[default]
    Module,
    /// A function, a method, a lambda or a comprehension.
    Function,
    /// A class; its bindings are its attributes, `self.x = …` included.
    Class,
    /// A brace block of a TypeScript function.
    Block,
}

/// One scope and what it binds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientScope {
    /// What kind of scope.
    pub kind: ScopeKind,
    /// The scope around it, by index; `None` for the module.
    pub parent: Option<usize>,
    /// The declared name of a function or class.
    pub name: Option<String>,
    /// Each name bound here, with every value it is bound to.
    pub bindings: HashMap<String, Vec<ClientBinding>>,
    /// The names some `with … as name` binds here.
    pub entered: HashSet<String>,
    /// The names this function or class is bound to.
    pub bound_to: Vec<String>,
    /// A function's parameters, in order.
    pub params: Vec<ClientParam>,
    /// What a function returns or yields.
    pub returns: Vec<ClientBinding>,
    /// A class's bases.
    pub bases: Vec<ClientExpr>,
    /// The `super().__init__(…)` a class makes, with the scope it is in.
    pub super_init: Option<(usize, Arc<ClientCall>)>,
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
    /// What its annotation says; see [`ClientExpr::Typed`].
    pub types: Vec<ClientExpr>,
    /// Its default value.
    pub default: Option<ClientExpr>,
}

/// An expression, reduced to the shapes that can hold a client.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientExpr {
    /// `client`, `self.client`, `httpx.Client`: a name and its attributes,
    /// with a `.` between them.
    Ref(String),
    /// An attribute of anything else: `wretch("/api").url`.
    Attr(Box<ClientExpr>, String),
    /// A call, or a `new`.
    Call(Arc<ClientCall>),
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
    /// An annotation, or a type alias: the types it names, `Optional`, `|` and
    /// `Annotated` looked through, and a `Depends(…)` call it holds.
    Typed(Vec<ClientExpr>),
    /// All a TypeScript annotation allows: the name of each type, `null` and
    /// `undefined` aside and without its type arguments, `Map` for
    /// `Map<string, Order> | null`. Only where each of them has a name.
    OfType(Vec<String>),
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
    pub call: Arc<ClientCall>,
}

impl ClientFacts {
    /// The nearest scope of `kind` from `scope` outwards, itself included.
    pub(crate) fn nearest(&self, scope: usize, kind: ScopeKind) -> Option<usize> {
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
}

/// How deep an expression is read. Past it an operand is
/// [`ClientExpr::Opaque`], so a deeply nested file costs neither the stack nor
/// more than a fixed factor of its size.
pub(crate) const MAX_EXPRESSION_DEPTH: usize = 16;

/// The node kinds of a grammar that the facts are read from. The extractors'
/// own walk collects them, so no file is walked twice.
pub(crate) struct KindsRead(Vec<bool>);

impl KindsRead {
    pub(crate) fn contains(&self, node: Node<'_>) -> bool {
        // An error node's id is past the grammar's own.
        self.0.get(usize::from(node.kind_id())) == Some(&true)
    }

    pub(crate) fn of(language: &Language) -> Self {
        let count = u16::try_from(language.node_kind_count()).unwrap_or(u16::MAX);
        Self(
            (0..count)
                // The keyword `class` is of the kind `class` too.
                .map(|id| {
                    language.node_kind_is_named(id)
                        && is_read(language.node_kind_for_id(id).unwrap_or_default())
                })
                .collect(),
        )
    }
}

fn is_read(kind: &str) -> bool {
    opens(kind).is_some()
        || matches!(
            kind,
            "global_statement"
                | "import_statement"
                | "import_from_statement"
                | "export_statement"
                | "decorated_definition"
                | "for_in_clause"
                | "for_statement"
                | "for_in_statement"
                | "augmented_assignment"
                | "assignment"
                | "assignment_expression"
                | "type_alias_statement"
                | "named_expression"
                | "with_statement"
                | "return_statement"
                | "yield"
                | "public_field_definition"
                | "variable_declaration"
                | "lexical_declaration"
                | "call"
                | "call_expression"
                | "new_expression"
        )
}

/// Reads a file's facts from `nodes`, the nodes of [`KindsRead`] in source
/// order, wherever they were collected, with the reader of its language.
///
/// Of a file that makes no request on an object and [names no
/// client](mentions_client), only what may [hand one on](hands_on) is read.
pub(crate) fn read_facts<'t>(
    nodes: impl IntoIterator<Item = Node<'t>>,
    source: &Source<'_>,
    python: bool,
    analysis: &mut FileAnalysis,
    read: fn(&mut Builder<'_>, Node<'_>, usize),
) {
    let on_an_object = analysis.http_calls.iter().any(|call| {
        call.callee.split_once('.').is_some_and(|(head, _)| {
            !matches!(head, "requests" | "axios" | "window" | "globalThis")
        })
    });
    let whole = on_an_object
        || mentions_client(source)
        || analysis.imports.iter().any(|import| {
            matches!(
                import.specifier.as_str(),
                "openapi-fetch" | "ky" | "got" | "wretch"
            )
        });
    let mut builder = Builder {
        source,
        python,
        facts: ClientFacts {
            scopes: vec![ClientScope::default()],
            ..ClientFacts::default()
        },
        requests: analysis.http_calls.iter().map(|call| call.span).collect(),
        globals: HashSet::new(),
        scope_of: HashMap::new(),
        calls: HashMap::new(),
        cut: false,
    };
    // The scopes around a node, each with where it ends.
    let mut around = vec![(0, usize::MAX)];
    for node in nodes {
        while around.len() > 1
            && around
                .last()
                .is_some_and(|(_, end)| node.start_byte() >= *end)
        {
            around.pop();
        }
        let scope = around.last().map_or(0, |(scope, _)| *scope);
        if opens(node.kind()).is_some() {
            around.push((builder.open(node, scope), node.end_byte()));
        }
        if whole || hands_on(node.kind(), scope) {
            read(&mut builder, node, scope);
        }
    }
    analysis.clients = builder.facts;
}

/// Whether a module that names no client may still hand one on by a node of
/// this kind: what it imports, exports, returns or binds at its top.
fn hands_on(kind: &str, scope: usize) -> bool {
    match kind {
        "call" | "call_expression" | "new_expression" => false,
        "assignment" | "lexical_declaration" => scope == 0,
        _ => true,
    }
}

/// Whether the source has a word a client, or a function that is handed one,
/// is written with.
fn mentions_client(source: &str) -> bool {
    let bytes = source.as_bytes();
    bytes.iter().enumerate().any(|(at, letter)| {
        let words: &[&str] = match letter {
            b'c' | b'C' => &["client"],
            b's' | b'S' => &["session"],
            b'b' | b'B' => &["base_url", "baseurl"],
            b'p' | b'P' => &["prefixurl", "pytest"],
            b't' | b'T' => &["transport"],
            b'd' | b'D' => &["depends("],
            b'.' => &[".use("],
            _ => return false,
        };
        words.iter().any(|word| {
            let text = bytes.get(at..at + word.len());
            text.is_some_and(|text| text.eq_ignore_ascii_case(word.as_bytes()))
        })
    })
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_definition"
            | "lambda"
            | "arrow_function"
            | "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "method_definition"
    )
}

/// The scope a node of this kind opens, in either grammar.
fn opens(kind: &str) -> Option<ScopeKind> {
    match kind {
        "class_definition" | "class_declaration" | "abstract_class_declaration" | "class" => {
            Some(ScopeKind::Class)
        }
        "statement_block" => Some(ScopeKind::Block),
        "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => Some(ScopeKind::Function),
        _ if is_function(kind) => Some(ScopeKind::Function),
        _ => None,
    }
}

pub(crate) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let count = node.named_child_count();
    let mut out = Vec::with_capacity(count);
    // A few children are found sooner by index than by making a cursor.
    if count <= 8 {
        out.extend((0..count).filter_map(|index| node.named_child(u32::try_from(index).ok()?)));
    } else {
        out.extend(node.named_children(&mut node.walk()));
    }
    out.retain(|child| child.kind() != "comment");
    out
}

/// A node's first and last children: a call's callee and arguments, an
/// attribute's object and name, a keyword's name and value. By place and not by
/// field, which is looked up by name each time and is most of what reading a
/// call costs.
pub(crate) fn ends(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let last = u32::try_from(node.child_count().checked_sub(1)?).ok()?;
    Some((node.child(0)?, node.child(last)?))
}

/// The object and name of an attribute or member expression.
pub(crate) fn attribute_of(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    matches!(node.kind(), "attribute" | "member_expression")
        .then(|| ends(node))
        .flatten()
}

/// Whether an operator other than `await` applies to what a call with type
/// arguments returns.
fn is_operated_on(call: Node<'_>) -> bool {
    call.child_by_field_name("function")
        .is_some_and(|callee| is_operator(callee.kind()) && callee.kind() != "await_expression")
}

/// The callee and arguments of a call.
pub(crate) fn call_of(node: Node<'_>) -> Option<(Node<'_>, Option<Node<'_>>)> {
    let (first, last) = ends(node)?;
    let callee = if node.kind() == "new_expression" {
        node.child_by_field_name("constructor")?
    } else {
        operand(first)
    };
    let arguments = matches!(last.kind(), "argument_list" | "arguments").then_some(last);
    Some((callee, arguments))
}

/// Whether a call may matter to what a parameter holds: some argument is a
/// name or a new object. Asked of the syntax, so that no other call's
/// arguments are read.
fn hands_over(call: Node<'_>) -> bool {
    let Some((_, Some(arguments))) = call_of(call) else {
        return false;
    };
    children(arguments).into_iter().any(|argument| {
        let value = match argument.kind() {
            "keyword_argument" => ends(argument).map(|(_, value)| value),
            _ => Some(argument),
        };
        value.is_some_and(|value| {
            matches!(
                value.kind(),
                "identifier"
                    | "this"
                    | "attribute"
                    | "member_expression"
                    | "call"
                    | "call_expression"
                    | "new_expression"
                    | "await"
                    | "await_expression"
                    | "parenthesized_expression"
                    | "as_expression"
                    | "satisfies_expression"
                    | "non_null_expression"
                    | "conditional_expression"
                    | "ternary_expression"
                    | "boolean_operator"
                    | "binary_expression"
                    | "named_expression"
            )
        })
    })
}

/// What both languages' readers build the facts with.
pub(crate) struct Builder<'a> {
    pub(crate) source: &'a Source<'a>,
    pub(crate) facts: ClientFacts,
    /// The spans of the HTTP calls the extractor observed.
    pub(crate) requests: HashSet<Span>,
    /// Names a Python function declares `global`, with that function's scope.
    pub(crate) globals: HashSet<(usize, String)>,
    python: bool,
    /// The scope each function, class or block node opens.
    scope_of: HashMap<usize, usize>,
    /// Each call read so far, by node: a call is an operand of what is around
    /// it and a statement of its own.
    calls: HashMap<usize, Arc<ClientCall>>,
    /// Whether [`MAX_EXPRESSION_DEPTH`] was met in the call being read.
    cut: bool,
}

impl Builder<'_> {
    pub(crate) fn text(&self, node: Node<'_>) -> String {
        text_of(node, self.source)
    }

    pub(crate) fn str(&self, node: Node<'_>) -> &str {
        node.utf8_text(self.source.as_bytes()).unwrap_or_default()
    }

    /// Whether a string may be a base URL, or empty: any other says no more
    /// than an expression that is not read, and most strings are another.
    fn may_be_base(&self, node: Node<'_>) -> bool {
        let text = self.str(node);
        let quote = |c: char| matches!(c, '"' | '\'' | '`');
        let text = text.trim_start_matches(|c| !quote(c));
        text.trim_start_matches(quote)
            .starts_with(['/', 'h', 'H', '{', '$', '\\'])
            || text.chars().all(quote)
            || node.kind() == "concatenated_string"
    }

    pub(crate) fn field(&self, node: Node<'_>, field: &str) -> Option<String> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    /// A property or export name, quoted or not; `None` for a computed one.
    pub(crate) fn key(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "computed_property_name" => None,
            "string" => Some(string_content(node, self.source)),
            _ => Some(self.text(node)),
        }
    }

    /// The scope `node` opens in `scope`, or `scope` itself. An expression may
    /// name a function before the walk reaches it, so it is opened once by
    /// whichever comes first.
    pub(crate) fn open(&mut self, node: Node<'_>, scope: usize) -> usize {
        let Some(kind) = opens(node.kind()) else {
            return scope;
        };
        if let Some(known) = self.scope_of.get(&node.id()) {
            return *known;
        }
        let inner = self.facts.scopes.len();
        let name = self.field(node, "name");
        self.facts.scopes.push(ClientScope {
            kind,
            parent: Some(scope),
            name,
            ..ClientScope::default()
        });
        self.scope_of.insert(node.id(), inner);
        // `this` is the object in a class's own methods and fields, and in the
        // arrow functions they hold. Any other function has a `this` of its
        // own, which is not known.
        let this = match kind {
            _ if self.python => None,
            ScopeKind::Class => Some(ClientExpr::Instance(inner)),
            ScopeKind::Function
                if node.kind() != "arrow_function"
                    && !(node.kind() == "method_definition"
                        && self.facts.scopes[scope].kind == ScopeKind::Class) =>
            {
                Some(ClientExpr::Opaque)
            }
            _ => None,
        };
        if let Some(value) = this {
            self.bind_name(
                inner,
                "this".to_owned(),
                value,
                inner,
                span_of(node, self.source),
            );
        }
        inner
    }

    /// Binds `name` in the scope `bound_in` to a value written in `scope`.
    pub(crate) fn bind_name(
        &mut self,
        bound_in: usize,
        name: String,
        value: ClientExpr,
        scope: usize,
        at: Span,
    ) {
        self.bind_within(bound_in, name, value, scope, (at, None));
    }

    pub(crate) fn bind_within(
        &mut self,
        bound_in: usize,
        name: String,
        value: ClientExpr,
        scope: usize,
        (at, within): (Span, Option<Span>),
    ) {
        if let ClientExpr::Scope(bound) = value {
            self.facts.scopes[bound].bound_to.push(name.clone());
        }
        let target = &mut self.facts.scopes[bound_in];
        if within.is_some() {
            target.entered.insert(name.clone());
        }
        target
            .bindings
            .entry(name)
            .or_default()
            .push(ClientBinding {
                value,
                scope,
                at,
                within,
            });
    }

    pub(crate) fn push_return(&mut self, value: Node<'_>, scope: usize, function: usize) {
        let binding = ClientBinding {
            value: self.expr(value, scope, 0),
            scope,
            at: span_of(value, self.source),
            within: None,
        };
        self.facts.scopes[function].returns.push(binding);
    }

    /// `return value` or `yield value`, for the function around it.
    pub(crate) fn read_return(&mut self, node: Node<'_>, scope: usize) {
        if let (Some(value), Some(function)) = (
            children(node).into_iter().next(),
            self.facts.nearest(scope, ScopeKind::Function),
        ) {
            self.push_return(value, scope, function);
        }
    }

    /// The class whose object `name` (`self`, `this`) is in `scope`.
    pub(crate) fn class_of(&self, name: &str, scope: usize) -> Option<usize> {
        let mut current = Some(scope);
        while let Some(index) = current {
            let found = &self.facts.scopes[index];
            if let Some(bindings) = found.bindings.get(name) {
                return bindings.iter().find_map(|binding| match binding.value {
                    ClientExpr::Instance(class) => Some(class),
                    _ => None,
                });
            }
            current = found.parent;
        }
        None
    }

    /// Keeps `call` for reading the parameters of what it calls.
    pub(crate) fn read_pass(&mut self, node: Node<'_>, scope: usize) {
        if hands_over(node) {
            if let Some(call) = self.call(node, scope, 0) {
                if call.callee != ClientExpr::Opaque {
                    self.facts.passes.push(ClientPass { scope, call });
                }
            }
        }
    }

    /// `super().__init__(…)`, `super(…)`: configures the class around it.
    pub(crate) fn read_super(&mut self, node: Node<'_>, scope: usize) {
        if let (Some(call), Some(class)) = (
            self.call(node, scope, 0),
            self.facts.nearest(scope, ScopeKind::Class),
        ) {
            self.facts.scopes[class].super_init = Some((scope, call));
        }
    }

    /// Any of `nodes`.
    fn any(&mut self, nodes: Vec<Node<'_>>, scope: usize, depth: usize) -> ClientExpr {
        ClientExpr::Any(
            nodes
                .into_iter()
                .map(|value| self.expr(value, scope, depth))
                .collect(),
        )
    }

    /// Reads an expression of either grammar; `depth` is how far below the one
    /// asked for it is.
    pub(crate) fn expr(&mut self, node: Node<'_>, scope: usize, depth: usize) -> ClientExpr {
        if depth > MAX_EXPRESSION_DEPTH {
            self.cut = true;
            return ClientExpr::Opaque;
        }
        let depth = depth + 1;
        let inner = match node.kind() {
            "identifier" | "this" | "super" => return ClientExpr::Ref(self.text(node)),
            "none" | "null" | "undefined" => return ClientExpr::Nothing,
            "attribute" | "member_expression" => {
                let Some((object, name)) = attribute_of(node) else {
                    return ClientExpr::Opaque;
                };
                return match self.expr(object, scope, depth) {
                    ClientExpr::Ref(mut chain) => {
                        chain.push('.');
                        chain.push_str(self.str(name));
                        ClientExpr::Ref(chain)
                    }
                    ClientExpr::Opaque => ClientExpr::Opaque,
                    other => ClientExpr::Attr(Box::new(other), self.text(name)),
                };
            }
            // `!f<T>(x)` is what the operator makes of the call; see `callee_of`.
            "call_expression" if is_operated_on(node) => return ClientExpr::Opaque,
            "call" | "call_expression" | "new_expression" => {
                return self
                    .call(node, scope, depth)
                    .map_or(ClientExpr::Opaque, ClientExpr::Call);
            }
            // `x if condition else y`: the condition is the second child.
            "conditional_expression" => {
                let mut values = children(node);
                if values.len() > 1 {
                    values.remove(1);
                }
                return self.any(values, scope, depth);
            }
            "ternary_expression" => {
                let values = ["consequence", "alternative"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .collect();
                return self.any(values, scope, depth);
            }
            "boolean_operator" => return self.any(children(node), scope, depth),
            "binary_operator" if is_plus_operator(node, self.source) => {
                return ClientExpr::Text(url_observation(node, self.source));
            }
            "binary_expression" => {
                return match self.field(node, "operator").as_deref() {
                    Some("??" | "||" | "&&") => self.any(children(node), scope, depth),
                    Some("+") => ClientExpr::Text(UrlObservation::Dynamic {
                        source: self.text(node),
                    }),
                    _ => ClientExpr::Opaque,
                };
            }
            "string" | "concatenated_string" | "template_string" if !self.may_be_base(node) => None,
            "string" | "concatenated_string" if self.python => {
                return ClientExpr::Text(url_observation(node, self.source));
            }
            "string" => {
                return ClientExpr::Text(UrlObservation::Literal {
                    value: string_content(node, self.source),
                });
            }
            "template_string" => {
                return ClientExpr::Text(UrlObservation::Template {
                    parts: template_parts(node, self.source),
                });
            }
            "object" => return ClientExpr::Object(self.object(node, scope, depth)),
            // `Annotated[httpx.Client, Depends(…)]`, given a name.
            "subscript" | "generic_type" => {
                let mut types = Vec::new();
                crate::python_clients::types(self, node, scope, &mut types, depth);
                return if types.is_empty() {
                    ClientExpr::Opaque
                } else {
                    ClientExpr::Typed(types)
                };
            }
            kind if is_function(kind) || kind == "class" => {
                return ClientExpr::Scope(self.open(node, scope));
            }
            "await"
            | "await_expression"
            | "parenthesized_expression"
            | "type"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => children(node).into_iter().next(),
            "type_assertion" => children(node).pop(),
            // `a = b = value`, `(a := value)`.
            "assignment" | "assignment_expression" => node.child_by_field_name("right"),
            "named_expression" => node.child_by_field_name("value"),
            _ => None,
        };
        inner.map_or(ClientExpr::Opaque, |inner| self.expr(inner, scope, depth))
    }

    pub(crate) fn call(
        &mut self,
        node: Node<'_>,
        scope: usize,
        depth: usize,
    ) -> Option<Arc<ClientCall>> {
        if let Some(known) = self.calls.get(&node.id()) {
            return Some(Arc::clone(known));
        }
        let (callee, arguments) = call_of(node)?;
        let cut_before = std::mem::take(&mut self.cut);
        let mut args = Vec::with_capacity(arguments.map_or(0, |n| n.named_child_count()));
        let mut open = false;
        for argument in arguments.map(children).unwrap_or_default() {
            match argument.kind() {
                "keyword_argument" => {
                    if let Some((name, value)) = ends(argument) {
                        args.push((Some(self.text(name)), self.expr(value, scope, depth)));
                    }
                }
                "list_splat" | "dictionary_splat" => open = true,
                kind => {
                    open |= kind == "spread_element";
                    args.push((None, self.expr(argument, scope, depth)));
                }
            }
        }
        let call = Arc::new(ClientCall {
            callee: self.expr(callee, scope, depth),
            span: request_span(
                node,
                (node.kind() != "new_expression").then_some(callee),
                self.source,
            ),
            args,
            open,
        });
        if !self.cut {
            self.calls.insert(node.id(), Arc::clone(&call));
        }
        self.cut |= cut_before;
        Some(call)
    }

    fn object(&mut self, node: Node<'_>, scope: usize, depth: usize) -> ClientObject {
        let mut object = ClientObject::default();
        for entry in children(node) {
            match entry.kind() {
                "pair" => {
                    let key = entry.child_by_field_name("key").and_then(|k| self.key(k));
                    match (key, entry.child_by_field_name("value")) {
                        (Some(key), Some(value)) => {
                            object.entries.push((key, self.expr(value, scope, depth)));
                        }
                        _ => object.open = true,
                    }
                }
                "shorthand_property_identifier" => {
                    let name = self.text(entry);
                    object.entries.push((name.clone(), ClientExpr::Ref(name)));
                }
                "method_definition" => {
                    if let Some(name) = entry.child_by_field_name("name").and_then(|n| self.key(n))
                    {
                        object.entries.push((name, ClientExpr::Opaque));
                    }
                }
                _ => object.open = true,
            }
        }
        object
    }
}
