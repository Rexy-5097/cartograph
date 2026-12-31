//! TypeScript / TSX fact extraction.
//!
//! The only module in the workspace that speaks tree-sitter. Nothing
//! tree-sitter-shaped crosses this boundary: the public surface of the crate
//! deals exclusively in [`crate::model`] types, so replacing the parsing
//! runtime — or adding Python at M02 — touches implementation, not consumers.
//!
//! # Recognition heuristics, documented
//!
//! - **Call sites** are recorded only when the callee is a plain identifier or
//!   an unbroken property chain (`a.b.c(…)`). Computed members, subscripts and
//!   immediately-invoked expressions are skipped: an unreliable fact is worse
//!   than an absent one.
//! - **HTTP-looking calls** are observed (never resolved) when they match:
//!   the global `fetch(url, …)` — also spelled `window.fetch`,
//!   `globalThis.fetch` or `self.fetch`, and never a `fetch` the file binds
//!   itself (#177, #194, #215), except an import of a Fetch API library
//!   ([`FETCH_MODULES`]); `<obj>.<verb>(url, …)` where `<verb>` is an HTTP
//!   method name and either `<obj>` is one of `axios`/`client`/`http`/`api`, or
//!   an axios instance the file creates (which may also be called itself), or
//!   `<obj>` is bound by an import to the default or namespace export of
//!   `axios` (`import Axios from 'axios'` — by binding, whatever the local
//!   name), or the URL argument is a string/template starting with `/`,
//!   `http://` or `https://`. `map.get("key")` is therefore not observed unless its
//!   argument looks like a path, and when it does the resolver leaves it out if
//!   `map` is known to send no request (#324). A call given a request's description instead,
//!   `request({ url: '/orders' })`, is one when the function is known to send
//!   it ([`senders`]), and what a mock library is told to answer never is (#300).
//! - **Variables** are extracted at module scope only (what M05's constant
//!   propagation needs).
//! - **Strings inside concatenation chains** are represented by the chain's
//!   `Concatenation` fact rather than duplicated as individual facts.

mod axios_flow;
mod axios_through;
mod handed_on;
mod interceptors;
mod outline;
mod path_uses;
mod senders;
mod url_changes;
mod url_helpers;
mod url_values;

use axios_through::Target;
use outline::Outline;
use senders::Sender;
use tree_sitter::{Node, Parser};

use crate::clients::KindsRead;
use crate::diagnostics::{Diagnostic, DiagnosticKind, Severity};
use crate::error::ParserError;
use crate::model::{
    AxiosBinding, AxiosConfig, AxiosConfigPart, AxiosInstance, AxiosMember, AxiosPass,
    AxiosRequest, AxiosUse, AxiosValue, CallSite, Callee, ConcatPart, ExportStatus, FileAnalysis,
    HttpCallObservation, HttpMethodHint, Import, ModuleAlias, NamedImport, ParseStatus,
    SourceLanguage, StringFact, Symbol, SymbolKind, TemplatePart, ThisClass, UrlFact,
    UrlObservation, ValueShape,
};
use crate::receivers::{Reading, assigned_value, member_write};
use crate::syntax::{
    Source, callee_of, has_keyword_child, is_operator, parent_of, request_span, span_of,
};

/// Per-file cap on recorded diagnostics; a `Truncated` marker notes overflow.
const DIAGNOSTIC_CAP: usize = 25;

/// Object names whose `.get/.post/…` calls are observed as HTTP regardless of
/// what the URL argument looks like.
const HTTP_CLIENT_OBJECTS: [&str; 4] = ["axios", "client", "http", "api"];

/// Modules whose default or namespace export is an HTTP client (R7-C1). A receiver
/// bound to one of these by an import is a known client whatever its local name:
/// `import Axios from 'axios'` makes `Axios.get(…)` a request.
const HTTP_CLIENT_MODULES: [&str; 1] = ["axios"];

/// The names of the global object whose `fetch` property is the global Fetch
/// API (#215): `window.fetch(…)` is the same function as a bare `fetch(…)`.
/// Only while the name itself is not rebound in the file.
const GLOBAL_OBJECTS: [&str; 3] = ["window", "globalThis", "self"];

/// Modules whose `fetch` export is an implementation of the Fetch API.
///
/// A file that binds `fetch` to one of them (`import fetch from
/// 'node-fetch'`) sends real requests through it, by the module's contract,
/// so the call is observed as it was before #177 — by binding, like
/// [`HTTP_CLIENT_MODULES`]. Without the GET default: that context is promised
/// only for the global `fetch`. A module merely named like fetch
/// (`openapi-fetch`, `ofetch`, `./lib/fetch`) proves nothing and stays a
/// local binding.
const FETCH_MODULES: [&str; 7] = [
    "node-fetch",
    "cross-fetch",
    "isomorphic-fetch",
    "isomorphic-unfetch",
    "unfetch",
    "undici",
    "whatwg-fetch",
];

/// Which of the two grammars this extractor should use.
///
/// A dedicated enum rather than [`SourceLanguage`]: it makes handing Python to
/// the TypeScript extractor impossible to express, instead of a runtime branch
/// that has to decide what to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TsFlavor {
    TypeScript,
    Tsx,
}

impl TsFlavor {
    fn language(self) -> SourceLanguage {
        match self {
            Self::TypeScript => SourceLanguage::TypeScript,
            Self::Tsx => SourceLanguage::Tsx,
        }
    }
}

pub(crate) struct TypeScriptExtractor {
    typescript: Parser,
    tsx: Parser,
    /// The node kinds [`crate::clients`] reads, in each grammar.
    client_kinds: [KindsRead; 2],
}

impl TypeScriptExtractor {
    pub(crate) fn new() -> Result<Self, ParserError> {
        let languages = [
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            tree_sitter_typescript::LANGUAGE_TSX.into(),
        ];
        let mut typescript = Parser::new();
        typescript
            .set_language(&languages[0])
            .map_err(|e| ParserError::Grammar {
                language: "typescript",
                detail: e.to_string(),
            })?;
        let mut tsx = Parser::new();
        tsx.set_language(&languages[1])
            .map_err(|e| ParserError::Grammar {
                language: "tsx",
                detail: e.to_string(),
            })?;
        Ok(Self {
            typescript,
            tsx,
            client_kinds: [0, 1].map(|grammar| KindsRead::of(&languages[grammar])),
        })
    }

    pub(crate) fn extract(&mut self, path: &str, flavor: TsFlavor, source: &str) -> FileAnalysis {
        let language = flavor.language();
        let (parser, kinds) = match flavor {
            TsFlavor::TypeScript => (&mut self.typescript, &self.client_kinds[0]),
            TsFlavor::Tsx => (&mut self.tsx, &self.client_kinds[1]),
        };

        let mut analysis = FileAnalysis {
            path: path.to_owned(),
            language,
            status: ParseStatus::Complete,
            imports: Vec::new(),
            symbols: Vec::new(),
            calls: Vec::new(),
            strings: Vec::new(),
            http_calls: Vec::new(),
            routes: Vec::new(),
            routers: Vec::new(),
            router_inclusions: Vec::new(),
            url_inclusions: Vec::new(),
            url_facts: Vec::new(),
            path_facts: crate::model::PathFacts::default(),
            url_values: crate::url_values::UrlValues::default(),
            name_bindings: Vec::new(),
            type_checking_blocks: Vec::new(),
            dunder_all: Vec::new(),
            chained_calls: Vec::new(),
            axios: crate::model::AxiosFacts::default(),
            handed_on: crate::model::HandedOn::default(),
            clients: crate::clients::ClientFacts::default(),
            receivers: crate::model::ReceiverFacts::default(),
            module_facts: crate::model::ModuleFacts::default(),
            router_facts: crate::model::RouterFacts::default(),
            query_facts: crate::model::QueryFacts::default(),
            setting_facts: crate::settings::SettingFacts::default(),
            depends: crate::depends::DependsFacts::default(),
            module_aliases: Vec::new(), // TypeScript route declarations: not M02's scope
            diagnostics: Vec::new(),
        };

        // tree-sitter is error-tolerant: it returns a tree for any input.
        // `parse` yields None only for cancellation/timeouts, which M01 does
        // not configure.
        let Some(tree) = parser.parse(source, None) else {
            let message = "parser returned no tree";
            return crate::python::failed(analysis, DiagnosticKind::SyntaxError, message);
        };

        let source = &Source::new(source);
        let root = tree.root_node();
        let outline = Outline::new(root, source);
        let (declared_names, module_names, hidden_names) =
            declared_and_hidden_names(&outline, source);
        let mut walker = Walker {
            source,
            analysis: &mut analysis,
            scope: Vec::new(),
            concat_depth: 0,
            deferred_exports: Vec::new(),
            declared_names,
            module_names,
            hidden_names,
            this: This::Unknown,
            unnamed: None,
            assigned: crate::receivers::Assigned::default(),
            given_vars: std::collections::HashSet::new(),
            axios_bases: std::collections::HashMap::new(),
            axios_fields: std::collections::HashMap::new(),
            axios_configs: std::collections::HashMap::new(),
            axios_pending: std::collections::HashMap::new(),
            unsettled_locals: std::collections::HashSet::new(),
            axios_through: axios_through::Fields::new(),
            local_fetch: module_binds(root, "fetch", source),
            library_fetch: binds_fetch_library(root, source),
            bound_global_objects: GLOBAL_OBJECTS
                .into_iter()
                .filter(|name| module_binds(root, name, source))
                .collect(),
            url_shadows: Vec::new(),
            mentions_a_mock: std::cell::OnceCell::new(),
            module_values: std::cell::OnceCell::new(),
            scopes: ScopeIndex::new(root),
        };
        walker.read(root, &outline);
        let deferred = std::mem::take(&mut walker.deferred_exports);
        let url_shadows = std::mem::take(&mut walker.url_shadows);
        apply_deferred_exports(&mut analysis, &deferred);
        path_uses::record(&outline, source, &mut analysis);
        record_url_shadows(&mut analysis, url_shadows);
        let nodes = outline.nodes.iter().copied();
        let nodes = nodes.filter(|node| kinds.contains(*node));
        let read = |builder: &mut crate::clients::Builder<'_>, node: Node<'_>, scope| {
            builder.read_typescript(node, scope);
        };
        crate::clients::read_facts(nodes, source, false, &mut analysis, read);
        collect_error_diagnostics(root, source, &mut analysis);

        if analysis
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            analysis.status = ParseStatus::CompleteWithErrors;
        }
        analysis
    }
}

/// Export context inherited from a wrapping `export` statement.
#[derive(Clone, Copy, PartialEq)]
enum ExportContext {
    None,
    Exported,
    Default,
}

impl ExportContext {
    fn status(self) -> ExportStatus {
        match self {
            Self::None => ExportStatus::NotExported,
            Self::Exported => ExportStatus::Exported,
            Self::Default => ExportStatus::DefaultExported,
        }
    }
}

struct Walker<'a> {
    /// Whether the module scope binds `fetch` (see [`module_binds`]): then a
    /// bare `fetch(…)` anywhere in the file is not the global Fetch API.
    local_fetch: bool,
    /// Whether that module-level `fetch` is an import of a Fetch API library
    /// (see [`binds_fetch_library`]): then a bare `fetch(…)` is still a
    /// request, though not the global one.
    library_fetch: bool,
    /// The [`GLOBAL_OBJECTS`] the module scope rebinds, so that
    /// `<name>.fetch(…)` is not the global Fetch API.
    bound_global_objects: Vec<&'static str>,
    axios_bases: std::collections::HashMap<String, Option<String>>,
    /// The module-scope constants an instance's config may be; see
    /// [`AxiosConfig`].
    axios_configs: std::collections::HashMap<String, Vec<AxiosConfigPart>>,
    /// What each class gives its fields, for requests on `this.api`.
    axios_through: axios_through::Fields,
    /// The instances whose base an imported constant decides, and what of
    /// their config is read.
    axios_pending: std::collections::HashMap<String, Vec<AxiosConfigPart>>,
    /// Class members that hold an instance (`this.http = axios.create(…)`),
    /// by member name, each with its creation base (#246).
    axios_fields: std::collections::HashMap<String, Option<String>>,
    /// Names below module scope that no longer say what their instance's base
    /// is: its `defaults` base or `interceptors` are used, or it is passed on.
    /// A local's name, or `this.<member>`.
    unsettled_locals: std::collections::HashSet<String>,
    source: &'a Source<'a>,
    analysis: &'a mut FileAnalysis,
    /// Names of enclosing named symbols (class, function, …).
    scope: Vec<String>,
    /// > 0 while inside a `+` chain already represented by a Concatenation.
    concat_depth: u32,
    /// `export { a, b as c }` / `export default ident` clauses, applied to
    /// module-scope symbols after the walk.
    deferred_exports: Vec<DeferredExport>,
    /// How many declarations in the file bear each name; see
    /// [`declared_and_hidden_names`].
    declared_names: std::collections::HashMap<String, usize>,
    /// The names the module's top level binds and something below it binds
    /// too; see [`declared_and_hidden_names`].
    hidden_names: std::collections::HashSet<String>,
    /// The names the module's top level binds.
    module_names: std::collections::HashSet<String>,
    /// What `this` is at the node being visited.
    this: This,
    /// The innermost function around it that nothing names, where no named
    /// symbol is around it either: the callback of `run(() => { … })`.
    unnamed: Option<crate::model::Span>,
    /// What the file assigns to its names.
    assigned: crate::receivers::Assigned,
    /// The module's own `var`s given a value so far: a second `var` of the
    /// name, in a block say, is the same variable given another.
    given_vars: std::collections::HashSet<String>,
    /// What each ancestor binds, for [`Self::is_shadowed`].
    scopes: ScopeIndex<'a>,
    /// Names a request's URL reads that a local binding shadows, with the
    /// binding's span; see [`record_url_shadows`].
    url_shadows: Vec<(String, crate::model::Span)>,
    /// Whether the file names a mock library anywhere, once asked.
    mentions_a_mock: std::cell::OnceCell<bool>,
    /// What the module's declarations give their names, once asked.
    module_values: std::cell::OnceCell<std::collections::HashMap<String, Node<'a>>>,
}

/// Where a value goes; see [`Walker::first_argument_of`].
enum PassedTo<'t> {
    Call(Node<'t>),
    Name(Node<'t>),
    Nothing,
}

/// What `this` is somewhere in a file.
#[derive(Clone, Copy, PartialEq)]
enum This {
    /// The module's, a plain function's, an object's: not a class known here.
    Unknown,
    /// Directly in the body of this class, whose members each have their own.
    Members(crate::model::Span),
    Class(ThisClass),
}

/// One unit of pending work for [`Walker::walk`].
///
/// The walk used to recurse, one native stack frame per syntax-tree level, so
/// a deep tree overflowed the stack. Depth is not exotic: tree-sitter nests a
/// union as `union_type(union_type('a', 'b'), 'c')`, and `PostHog`'s source
/// catalog declares one of about 1,300 members, which aborted `cartograph`
/// on Windows' 1 MiB main-thread stack. The pending work now lives on the
/// heap.
///
/// Steps run in exactly the order the recursion ran them: a node's own
/// extraction, then its subtree in source order, then whatever the node opened
/// is closed. Pushing a node's steps reversed onto a last-in-first-out stack
/// is what keeps that order.
enum Step<'t> {
    /// Extract from a node with the export context of a wrapping `export`,
    /// then run whatever steps that extraction schedules.
    Visit(Node<'t>, ExportContext),
    /// Visit each named child of a node, in source order.
    Children(Node<'t>),
    /// Close the scope a named function or class opened.
    LeaveScope,
    /// Leave what has a `this` of its own, back to what it was around it.
    LeaveThis(This),
    /// Leave a function that nothing names, back to the one around it.
    LeaveUnnamed(Option<crate::model::Span>),
    /// Close a `+` chain already recorded as one concatenation.
    LeaveConcat,
}

/// The value inside parentheses and type assertions: `('/api' as const)` is
/// the string.
pub(crate) fn unwrap_typescript_value(mut node: Node<'_>) -> Node<'_> {
    loop {
        let inner = unwrap_once(node);
        if inner == node {
            return node;
        }
        node = inner;
    }
}

/// [`unwrap_typescript_value`], by one level; the node itself when nothing is
/// around it.
fn unwrap_once(node: Node<'_>) -> Node<'_> {
    if !matches!(
        node.kind(),
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "type_assertion"
    ) {
        return node;
    }
    // Comments are named children too: `(/* base */ '/api')` (V-10).
    let mut cursor = node.walk();
    let mut children = node
        .named_children(&mut cursor)
        .filter(|child| child.kind() != "comment");
    let inner = if node.kind() == "type_assertion" {
        // `<string>'/api'`: the expression follows the type.
        children.last()
    } else {
        children.next()
    };
    inner.unwrap_or(node)
}

/// The scope questions [`Walker::is_shadowed`] asks, answered once per
/// ancestor and name (issue #214).
///
/// They used to climb from each call with `Node::parent()`, which tree-sitter
/// answers by searching down from the root: a call `n` levels deep cost `n`
/// lookups of `n` steps each, and an expression of `n` `fetch` calls cubic
/// time. Here every node's parent is read once, in one pass over the tree,
/// and what an ancestor and those above it bind a name to is kept, so the
/// next call below that ancestor stops climbing there.
struct ScopeIndex<'t> {
    root: Node<'t>,
    /// Each node's parent, by node id; built on the first question.
    parents: std::cell::OnceCell<std::collections::HashMap<usize, Node<'t>>>,
    /// Per name, by ancestor id: the nearest binding of the name from that
    /// ancestor out to the module, as [`binding_at`] finds it.
    bindings: std::cell::RefCell<
        std::collections::HashMap<String, std::collections::HashMap<usize, Option<Node<'t>>>>,
    >,
    /// Every name the file assigns to, once asked.
    assigned: std::cell::OnceCell<std::collections::HashSet<String>>,
}

impl<'t> ScopeIndex<'t> {
    fn new(root: Node<'t>) -> Self {
        Self {
            root,
            parents: std::cell::OnceCell::new(),
            bindings: std::cell::RefCell::new(std::collections::HashMap::new()),
            assigned: std::cell::OnceCell::new(),
        }
    }

    /// [`parent_of`], without searching down from the root.
    fn parent(&self, node: Node<'_>) -> Option<Node<'t>> {
        self.parents
            .get_or_init(|| {
                #[cfg(test)]
                PARENT_INDEXES.with(|v| v.set(v.get() + 1));
                let mut parents = std::collections::HashMap::new();
                let mut stack = vec![self.root];
                let mut cursor = self.root.walk();
                while let Some(node) = stack.pop() {
                    for child in node.children(&mut cursor) {
                        parents.insert(child.id(), node);
                        stack.push(child);
                    }
                }
                parents
            })
            .get(&node.id())
            .copied()
    }

    /// The nearest binding of `name` between the module and `node`, as the
    /// identifier that binds it: what [`Walker::is_shadowed`] finds.
    fn shadowing_binding(&self, name: &str, node: Node<'_>, source: &str) -> Option<Node<'t>> {
        let mut bindings = self.bindings.borrow_mut();
        if !bindings.contains_key(name) {
            bindings.insert(name.to_owned(), std::collections::HashMap::new());
        }
        let known = bindings.get_mut(name)?;
        let mut climbed = Vec::new();
        let mut current = self.parent(node);
        let found = loop {
            let Some(parent) = current else {
                break None;
            };
            count_ancestor_step();
            if let Some(found) = known.get(&parent.id()) {
                break *found;
            }
            climbed.push(parent.id());
            if parent.kind() == "program" {
                break None;
            }
            if let Some(binding) = binding_at(parent, name, source) {
                break Some(binding);
            }
            current = self.parent(parent);
        };
        // Every ancestor climbed bound nothing itself, except perhaps the
        // last: from each, the nearest binding is the one found.
        for id in climbed {
            known.insert(id, found);
        }
        found
    }
}

/// The identifier by which `ancestor` itself binds `name` for the code
/// below it: a parameter of a function, a declaration in a block, a loop
/// head's binding, a function expression's own name, or a hoisted `var`.
///
/// The import binding is per file, so without this a parameter called
/// `axios` in a file that imports axios was read as the library (second
/// review, S-12).
fn binding_at<'t>(ancestor: Node<'t>, name: &str, source: &str) -> Option<Node<'t>> {
    let named = |node: Node<'t>| {
        node.child_by_field_name("name")
            .filter(|n| n.utf8_text(source.as_bytes()).unwrap_or_default() == name)
    };
    let binds_here = |field: &str| {
        ancestor
            .child_by_field_name(field)
            .and_then(|n| binding_of(n, name, source))
    };
    binds_here("parameters")
        .or_else(|| binds_here("parameter"))
        .or_else(|| match ancestor.kind() {
            // `function Ax() { Ax(...) }` names itself inside its body.
            "function_expression" | "function" => named(ancestor),
            // `for (const Ax of xs)`, `for (let Ax = …; …)`.
            "for_in_statement" => binds_here("left"),
            "for_statement" => binds_here("initializer"),
            "statement_block" | "class_body" | "switch_case" | "switch_default" => {
                declaration_of(ancestor, name, source)
            }
            // The cases of a `switch` are one scope.
            "switch_body" => {
                let mut cursor = ancestor.walk();
                let cases: Vec<Node<'t>> = ancestor.named_children(&mut cursor).collect();
                let mut cases = cases.into_iter();
                cases.find_map(|case| declaration_of(case, name, source))
            }
            _ => None,
        })
        // `var` anywhere in a function body binds for the whole function.
        .or_else(|| {
            (is_function_like(ancestor.kind()) || ancestor.kind() == "generator_function")
                .then(|| ancestor.child_by_field_name("body"))
                .flatten()
                .and_then(|body| hoisted_var(body, name, source))
        })
}

fn is_function_like(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function"
            | "function_expression"
            | "function"
            | "function_declaration"
            | "generator_function_declaration"
            | "method_definition"
    )
}

/// The function a value is, looking through parentheses and type assertions:
/// `(() => …) as Handler` is still that function. A function passed to a
/// wrapper call (`debounce(() => …)`) is not: what the wrapper returns is not
/// known here.
pub(crate) fn function_value(mut value: Node<'_>) -> Option<Node<'_>> {
    loop {
        match value.kind() {
            "arrow_function" | "function_expression" | "function" | "generator_function" => {
                return Some(value);
            }
            "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "type_assertion" => {
                let mut cursor = value.walk();
                let inner = value.named_children(&mut cursor).next()?;
                value = inner;
            }
            _ => return None,
        }
    }
}

/// The name and function of an object-literal property whose value is a
/// function, as [`Walker::function_binding`] reads a declarator.
///
/// The key must state an identifier: a bare one, or a quoted one, which is the
/// same property (`{ "load": f }` is `{ load: f }`). A computed key's value is
/// not known here, and naming it would be a guess. A numeric key, or a string
/// such as `'/api/items'`, is no name the function is called by with `.`;
/// every function node is named by an identifier, and one called `/api/items`
/// would read as a route. Those keep the scope they had: none.
fn property_function<'t>(pair: Node<'t>, source: &str) -> Option<(String, Node<'t>)> {
    let key = pair.child_by_field_name("key")?;
    let name = match key.kind() {
        "property_identifier" => key.utf8_text(source.as_bytes()).ok()?.to_owned(),
        "string" => string_content(key, source),
        _ => return None,
    };
    if !is_identifier_name(&name) {
        return None;
    }
    let function = function_value(pair.child_by_field_name("value")?)?;
    Some((name, function))
}

/// How many declarations anywhere in the file bear each name.
///
/// Counted: functions, classes, methods of an object, interfaces, type
/// aliases, enums, every identifier a variable declaration or an import binds,
/// an anonymous default export (`default`), and each object-literal property
/// [`property_function`] would name. Locals count too. A property function is
/// named only when its key is counted once, so counting more only ever keeps a
/// request on its file (#166 review). Members of a class are not counted: a
/// class that is added to a file must not move the requests of an object in it
/// (#301).
///
/// The second is the names the module's top level binds, and the third those
/// of them that something below its top level binds too. The second are the names a call can be resolved through, so these
/// are the ones a parameter or a local may hide from it (#252). Asking where a
/// name is bound reads every scope around the call, once per name, so asking
/// it of each function a large module imports would cost their number times
/// its size. Both are found in one pass, since every file is read through.
fn declared_and_hidden_names(
    outline: &Outline<'_, '_>,
    source: &str,
) -> (
    std::collections::HashMap<String, usize>,
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let module = module_names(outline.nodes[0], source);
    let mut hidden = std::collections::HashSet::new();
    let mut names: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let text = |node: Node<'_>| {
        node.utf8_text(source.as_bytes())
            .unwrap_or_default()
            .to_owned()
    };
    // For each node, whether a declaration there is the module's own.
    let mut top_levels: Vec<bool> = Vec::with_capacity(outline.len());
    for (at, (&node, &kind)) in outline.nodes.iter().zip(&outline.kinds).enumerate() {
        let parent = outline.parent(at);
        let top_level = at == 0
            || top_levels[parent]
                && matches!(
                    outline.kinds[parent],
                    "program" | "export_statement" | "lexical_declaration" | "variable_declaration"
                );
        top_levels.push(top_level);
        let mut found: Vec<String> = Vec::new();
        match kind {
            // The full name of a class's member says the class (#301), so no
            // property shares it.
            "method_definition" | "public_field_definition" | "field_definition"
                if outline.kinds[parent] == "class_body" => {}
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "method_definition"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration" => {
                let declared = node
                    .child_by_field_name("name")
                    .or_else(|| node.child_by_field_name("property"));
                if let Some(name) = declared {
                    let name = match name.kind() {
                        "string" => string_content(name, source),
                        _ => text(name),
                    };
                    found.push(name);
                }
            }
            "export_statement" if has_keyword_child(node, "default") => {
                found.push("default".to_owned());
            }
            "pair" => {
                if let Some((name, _)) = property_function(node, source) {
                    found.push(name);
                }
            }
            // Every identifier in the binding pattern, and in the import's
            // clause. A default value in a pattern is a use, not a binding;
            // counting it only refuses more.
            "variable_declarator" => {
                if let Some(pattern) = node.child_by_field_name("name") {
                    collect_identifiers(pattern, source, &mut found);
                }
            }
            "import_statement" => {
                let mut cursor = node.walk();
                for clause in node
                    .named_children(&mut cursor)
                    .filter(|c| c.kind() == "import_clause")
                {
                    collect_identifiers(clause, source, &mut found);
                }
            }
            _ => {}
        }
        for name in found.into_iter().filter(|n| !n.is_empty()) {
            *names.entry(name).or_default() += 1;
        }
        if !module.is_empty() {
            hidden_by(node, kind, top_level, source, &module, &mut hidden);
        }
    }
    (names, module, hidden)
}

/// Adds to `hidden` each of the module's names that `node` binds: a parameter,
/// a `catch`, a loop, or a declaration below the top level.
fn hidden_by(
    node: Node<'_>,
    kind: &str,
    top_level: bool,
    source: &str,
    module: &std::collections::HashSet<String>,
    hidden: &mut std::collections::HashSet<String>,
) {
    let fields: &[&str] = match kind {
        "arrow_function" => &["parameters", "parameter"],
        "catch_clause" => &["parameter"],
        "function_expression" => &["parameters", "name"],
        "function_declaration" | "generator_function_declaration" if !top_level => {
            &["parameters", "name"]
        }
        "function_declaration"
        | "generator_function_declaration"
        | "generator_function"
        | "method_definition"
        | "abstract_method_signature"
        | "call_signature"
        | "construct_signature"
        | "constructor_type"
        | "function_signature"
        | "function_type"
        | "method_signature" => &["parameters"],
        "variable_declarator" | "class_declaration" if !top_level => &["name"],
        "for_in_statement" => &["left"],
        "assignment_expression" if has_keyword_child(node, "using") => &["left"],
        _ => return,
    };
    for binding in fields.iter().filter_map(|f| node.child_by_field_name(f)) {
        let mut cursor = binding.walk();
        let mut inside = vec![binding];
        while let Some(current) = inside.pop() {
            // A class's name is a type's name to the grammar.
            let is_name = match current.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => true,
                "type_identifier" => current == binding,
                _ => false,
            };
            if is_name {
                let name = current.utf8_text(source.as_bytes()).unwrap_or_default();
                if module.contains(name) && !hidden.contains(name) {
                    hidden.insert(name.to_owned());
                }
            }
            inside.extend(current.named_children(&mut cursor));
        }
    }
}

/// The names the top level of the module binds, by declaration or import. An
/// import's exported name beside its alias is counted too, which only asks
/// [`declared_and_hidden_names`]'s question once more.
fn module_names(root: Node<'_>, source: &str) -> std::collections::HashSet<String> {
    let mut names = Vec::new();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        let declaration = if statement.kind() == "export_statement" {
            statement
                .child_by_field_name("declaration")
                .unwrap_or(statement)
        } else {
            statement
        };
        match declaration.kind() {
            "import_statement" => collect_identifiers(declaration, source, &mut names),
            "lexical_declaration" | "variable_declaration" => {
                let mut cursor = declaration.walk();
                for declarator in declaration.named_children(&mut cursor) {
                    if let Some(pattern) = declarator.child_by_field_name("name") {
                        collect_identifiers(pattern, source, &mut names);
                    }
                }
            }
            _ => {
                if let Some(name) = declaration.child_by_field_name("name") {
                    names.push(
                        name.utf8_text(source.as_bytes())
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
            }
        }
    }
    names.into_iter().collect()
}

/// Every identifier under `node`, as text.
fn collect_identifiers(node: Node<'_>, source: &str, out: &mut Vec<String>) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if matches!(
            current.kind(),
            "identifier" | "shorthand_property_identifier_pattern"
        ) {
            out.push(
                current
                    .utf8_text(source.as_bytes())
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        let mut cursor = current.walk();
        stack.extend(current.named_children(&mut cursor));
    }
}

/// Whether `name` is an identifier: what a property is called by with `.`.
fn is_identifier_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The identifier by which the pattern or declaration `node` binds `name`,
/// if it does.
///
/// Only binding positions count: a default value (`c = Ax`), a type
/// (`typeof Ax`), an initialiser and a member target (`for (o.Ax of xs)`)
/// *use* the name, and counting them refused real requests (third review,
/// U-04).
fn binding_of<'t>(node: Node<'t>, name: &str, source: &str) -> Option<Node<'t>> {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        let kind = current.kind();
        if matches!(kind, "identifier" | "shorthand_property_identifier_pattern") {
            if current.utf8_text(source.as_bytes()).unwrap_or_default() == name {
                return Some(current);
            }
            continue;
        }
        if is_function_like(kind)
            || matches!(
                kind,
                "type_annotation"
                    | "type_arguments"
                    | "type_parameters"
                    | "type_query"
                    | "member_expression"
                    | "subscript_expression"
                    | "call_expression"
            )
        {
            continue;
        }
        // The fields that hold an expression rather than a pattern. A
        // `pair_pattern`'s `value` *is* a pattern (`{ a: Ax }`).
        let expression_fields: &[&str] = match kind {
            "variable_declarator" | "required_parameter" | "optional_parameter" => {
                &["value", "type"]
            }
            "assignment_pattern" | "object_assignment_pattern" => &["right"],
            "pair_pattern" => &["key"],
            _ => &["type", "return_type"],
        };
        let skip: Vec<Node<'_>> = expression_fields
            .iter()
            .filter_map(|field| current.child_by_field_name(field))
            .collect();
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            if !skip.contains(&child) {
                stack.push(child);
            }
        }
    }
    None
}

/// Whether a `var` anywhere in this function body, outside nested functions,
/// binds `name`.
fn hoists_var(body: Node<'_>, name: &str, source: &str) -> bool {
    hoisted_var(body, name, source).is_some()
}

/// The identifier by which a `var` in this function body binds `name`; see
/// [`hoists_var`].
pub(crate) fn hoisted_var<'t>(body: Node<'t>, name: &str, source: &str) -> Option<Node<'t>> {
    let mut stack = vec![body];
    while let Some(current) = stack.pop() {
        if current.kind() == "variable_declaration" {
            if let Some(binding) = binding_of(current, name, source) {
                return Some(binding);
            }
        }
        // `for (var x of xs)` declares no `variable_declaration` node: the
        // `var` is the loop head's `kind` (#172 review).
        if current.kind() == "for_in_statement"
            && current
                .child_by_field_name("kind")
                .is_some_and(|kind| kind.kind() == "var")
        {
            if let Some(binding) = current
                .child_by_field_name("left")
                .and_then(|left| binding_of(left, name, source))
            {
                return Some(binding);
            }
        }
        if is_function_like(current.kind()) && current != body {
            continue;
        }
        let mut cursor = current.walk();
        stack.extend(current.named_children(&mut cursor));
    }
    None
}

/// Whether a statement directly in `container` declares `name`.
fn declares(container: Node<'_>, name: &str, source: &str) -> bool {
    declaration_of(container, name, source).is_some()
}

/// The identifier by which a statement directly in `container` declares
/// `name`; see [`declares`].
fn declaration_of<'t>(container: Node<'t>, name: &str, source: &str) -> Option<Node<'t>> {
    let mut cursor = container.walk();
    let statements: Vec<Node<'t>> = container.named_children(&mut cursor).collect();
    statements
        .into_iter()
        .find_map(|statement| match statement.kind() {
            "lexical_declaration" | "variable_declaration" => binding_of(statement, name, source),
            // `export const x = …` in a `namespace`, whose body is a block.
            "export_statement" => statement
                .child_by_field_name("declaration")
                .filter(|inner| {
                    matches!(inner.kind(), "lexical_declaration" | "variable_declaration")
                })
                .and_then(|inner| binding_of(inner, name, source)),
            // `using x = …` and `await using x = …`, which the grammar reads
            // as an assignment with a leading `using` (#172 review).
            "expression_statement" => {
                let mut expression = statement.named_child(0)?;
                if expression.kind() == "await_expression" {
                    expression = expression.named_child(0)?;
                }
                (expression.kind() == "assignment_expression"
                    && has_keyword_child(expression, "using"))
                .then(|| expression.child_by_field_name("left"))
                .flatten()
                .and_then(|left| binding_of(left, name, source))
            }
            "function_declaration"
            | "class_declaration"
            | "abstract_class_declaration"
            | "enum_declaration"
            | "generator_function_declaration" => statement
                .child_by_field_name("name")
                .filter(|n| n.utf8_text(source.as_bytes()).unwrap_or_default() == name),
            _ => None,
        })
}

/// Whether the module scope of `root` binds `name`: a top-level declaration,
/// an exported one, an import whose *local* name it is, or a `var` in a
/// top-level block, which hoists to the module (`if (!globalThis.fetch) {
/// var fetch = … }` binds `fetch` for the whole file).
///
/// Used to tell a global (`fetch`, `window`, …) from a file's own binding of
/// the same name. Bindings inside functions and blocks are
/// [`Walker::is_shadowed`]'s job, call by call.
fn module_binds(root: Node<'_>, name: &str, source: &str) -> bool {
    if declares(root, name, source) || hoists_var(root, name, source) {
        return true;
    }
    let mut cursor = root.walk();
    root.named_children(&mut cursor)
        .any(|statement| match statement.kind() {
            "export_statement" | "ambient_declaration" => declares(statement, name, source),
            "import_statement" | "import_alias" => import_binds(statement, name, source),
            _ => false,
        })
}

/// Whether an import binds `name` in this file.
///
/// By the bound local name only, never by the import's text: the module
/// specifier of `import { fetcher } from './lib/fetch'` or
/// `import 'isomorphic-fetch'` names no binding, and reading it as one cost
/// every bare `fetch` in the file its GET default (#194). What binds:
/// the default (`import fetch from …`), a namespace (`* as fetch`), a named
/// import's alias or, without one, its name (`{ fetch }`,
/// `{ request as fetch }` — but not `{ fetch as fetchJson }`), and
/// TypeScript's `import fetch = require(…)` / `import fetch = A.b`. A
/// type-only import (`import type { fetch }`, `{ type fetch }`) binds no
/// value, so a call cannot reach it.
fn import_binds(statement: Node<'_>, name: &str, source: &str) -> bool {
    let is_name = |node: Node<'_>| {
        node.kind() == "identifier" && node.utf8_text(source.as_bytes()).unwrap_or_default() == name
    };
    let first_named_is_name = |node: Node<'_>| node.named_child(0).is_some_and(is_name);
    if statement.kind() == "import_alias" {
        return first_named_is_name(statement);
    }
    if has_keyword_child(statement, "type") {
        return false;
    }
    let mut cursor = statement.walk();
    statement
        .named_children(&mut cursor)
        .any(|part| match part.kind() {
            "import_require_clause" => first_named_is_name(part),
            "import_clause" => {
                let mut cursor = part.walk();
                part.named_children(&mut cursor)
                    .any(|binding| match binding.kind() {
                        "identifier" => is_name(binding),
                        "namespace_import" => {
                            let mut cursor = binding.walk();
                            binding.named_children(&mut cursor).any(is_name)
                        }
                        "named_imports" => {
                            let mut cursor = binding.walk();
                            binding.named_children(&mut cursor).any(|specifier| {
                                specifier.kind() == "import_specifier"
                                    && !has_keyword_child(specifier, "type")
                                    && specifier
                                        .child_by_field_name("alias")
                                        .or_else(|| specifier.child_by_field_name("name"))
                                        .is_some_and(is_name)
                            })
                        }
                        _ => false,
                    })
            }
            _ => false,
        })
}

/// Whether the module binds `fetch` to a Fetch API implementation from one
/// of [`FETCH_MODULES`]: `import fetch from 'node-fetch'`,
/// `import { fetch } from 'undici'`, `import { default as fetch } from …`,
/// `import fetch = require('cross-fetch')` or
/// `const fetch = require('node-fetch')`.
///
/// Only the export that *is* the function counts: a namespace
/// (`* as fetch`) or another export renamed to `fetch`
/// (`{ Agent as fetch }`) is not callable as a request, and stays a local
/// binding the call is refused for.
fn binds_fetch_library(root: Node<'_>, source: &str) -> bool {
    let text = |node: Node<'_>| node.utf8_text(source.as_bytes()).unwrap_or_default();
    let is_fetch = |node: Node<'_>| node.kind() == "identifier" && text(node) == "fetch";
    let is_fetch_module = |node: Option<Node<'_>>| {
        node.is_some_and(|module| {
            module.kind() == "string"
                && FETCH_MODULES.contains(&string_content(module, source).as_str())
        })
    };
    // `fetch` or `default as fetch`, but not `Agent as fetch`.
    let names_fetch_export = |specifier: Node<'_>| {
        let imported = specifier.child_by_field_name("name");
        specifier.kind() == "import_specifier"
            && !has_keyword_child(specifier, "type")
            && specifier
                .child_by_field_name("alias")
                .or(imported)
                .is_some_and(is_fetch)
            && imported.is_some_and(|n| matches!(text(n), "fetch" | "default"))
    };
    let clause_binds_fetch = |clause: Node<'_>| {
        let mut cursor = clause.walk();
        clause
            .named_children(&mut cursor)
            .any(|binding| match binding.kind() {
                "identifier" => is_fetch(binding),
                "named_imports" => {
                    let mut cursor = binding.walk();
                    binding.named_children(&mut cursor).any(names_fetch_export)
                }
                _ => false,
            })
    };
    // `require('node-fetch')`, exactly.
    let requires_fetch_module = |value: Node<'_>| {
        value.kind() == "call_expression"
            && value
                .child_by_field_name("function")
                .is_some_and(|f| text(f) == "require")
            && value.child_by_field_name("arguments").is_some_and(|args| {
                args.named_child_count() == 1 && is_fetch_module(args.named_child(0))
            })
    };
    let mut cursor = root.walk();
    root.named_children(&mut cursor)
        .any(|statement| match statement.kind() {
            "import_statement" if !has_keyword_child(statement, "type") => {
                let mut cursor = statement.walk();
                statement
                    .named_children(&mut cursor)
                    .any(|part| match part.kind() {
                        "import_require_clause" => {
                            is_fetch_module(part.child_by_field_name("source"))
                                && part.named_child(0).is_some_and(is_fetch)
                        }
                        "import_clause" => {
                            is_fetch_module(statement.child_by_field_name("source"))
                                && clause_binds_fetch(part)
                        }
                        _ => false,
                    })
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut cursor = statement.walk();
                statement
                    .named_children(&mut cursor)
                    .filter(|d| d.kind() == "variable_declarator")
                    .any(|declarator| {
                        declarator.child_by_field_name("name").is_some_and(is_fetch)
                            && declarator
                                .child_by_field_name("value")
                                .is_some_and(requires_fetch_module)
                    })
            }
            _ => false,
        })
}

/// Whether this reference to a binding lets the instance go where this
/// reading cannot follow it: anything but a property read or call on it
/// (`api.get`, `api.defaults` — read by `Walker::may_write_base`), a
/// call of it, a copy to another name, an export or a type query.
fn escapes(at: usize, outline: &Outline<'_, '_>) -> bool {
    let node = outline.nodes[at];
    let Some(parent) = outline.parent_node(at) else {
        return false;
    };
    let field_is = |field: &str| parent.child_by_field_name(field) == Some(node);
    match parent.kind() {
        "member_expression" => !field_is("object"),
        "call_expression" => !field_is("function"),
        kind if is_operator(kind) => !is_called(at, outline),
        "variable_declarator" => {
            field_is("value")
                && parent
                    .child_by_field_name("name")
                    .is_some_and(|n| n.kind() != "identifier")
        }
        "export_statement" | "export_specifier" | "type_query" | "import_specifier"
        | "import_clause" | "namespace_import" | "required_parameter" | "optional_parameter" => {
            false
        }
        _ => true,
    }
}

/// Whether the node is what a call under an operator calls: `service` in
/// `await service<T>({ url })`; see [`callee_of`].
fn is_called(at: usize, outline: &Outline<'_, '_>) -> bool {
    let mut holder = outline.parent(at);
    while is_operator(outline.kinds[holder]) {
        holder = outline.parent(holder);
    }
    outline.kinds[holder] == "call_expression"
        && callee_of(outline.nodes[holder]) == Some(outline.nodes[at])
}

/// The base a config's entries give, `Some("")` for none; `None` when one of
/// them is another file's to say.
fn stated_base(parts: &[AxiosConfigPart]) -> Option<String> {
    let mut base = "";
    for part in parts {
        match part {
            AxiosConfigPart::Base(stated) => base = stated,
            AxiosConfigPart::Of(_) => return None,
        }
    }
    Some(base.to_owned())
}

/// Whether a node is spread into an object literal, `{ ...node }`.
fn is_object_spread(at: usize, outline: &Outline<'_, '_>) -> bool {
    let spread = outline.parent(at);
    outline.kinds[spread] == "spread_element" && outline.kinds[outline.parent(spread)] == "object"
}

/// Whether a unary expression is `delete …`.
fn is_delete(unary: Node<'_>) -> bool {
    unary
        .child_by_field_name("operator")
        .is_some_and(|operator| operator.kind() == "delete")
}

/// Whether a node is the target of an assignment.
fn is_assigned(at: usize, outline: &Outline<'_, '_>) -> bool {
    outline.parent_node(at).is_some_and(|parent| {
        parent.kind() == "assignment_expression"
            && parent.child_by_field_name("left") == Some(outline.nodes[at])
    })
}

/// Adds to `value` what an assignment to its member `path`, or to all of it,
/// gives.
fn assign(value: &mut AxiosValue, path: &[String], given: AxiosValue) {
    match path {
        // `http.get = …`, where what `http.get` was is known too: a call finds
        // one or the other.
        [name] if name != "*" && !value.data => {
            let mut passes: Vec<AxiosPass> = Vec::new();
            let whole = |to: &AxiosUse| AxiosPass {
                to: to.name.clone(),
                path: to.path.clone(),
                positions: vec![u32::MAX],
                whole: true,
            };
            let mut member = AxiosMember {
                name: name.clone(),
                passes: Vec::new(),
                keeps: 0,
                library: given.library,
                based: given.based,
            };
            match given.members.as_slice() {
                [function] if function.name.is_empty() => {
                    passes.extend(function.passes.iter().cloned());
                    member.keeps = function.keeps;
                    member.library = function.library;
                    member.based = function.based;
                }
                _ => passes.extend(given.uses.iter().map(whole)),
            }
            if let Some(at) = value.members.iter().position(|m| &m.name == name) {
                let was = value.members.remove(at);
                passes.extend(was.passes);
                member.keeps |= was.keeps;
                member.library |= was.library;
                member.based |= was.based;
            } else if let Some(of) = &value.of {
                passes.push(AxiosPass {
                    to: of.clone(),
                    path: vec![name.clone()],
                    positions: (0..8).map(|at| 1 << at).collect(),
                    whole: false,
                });
            }
            member.passes = passes;
            value.members.push(member);
        }
        // Anything may be called through it.
        _ => {
            if let Some(of) = value.of.take() {
                value.uses.push(AxiosUse {
                    name: of,
                    path: Vec::new(),
                });
            }
            value.data = true;
            match path.first() {
                Some(name) if name != "*" && name != "prototype" => {
                    value.members.retain(|member| &member.name != name);
                }
                _ => value.members.clear(),
            }
        }
    }
    value.library |= given.library;
    value.based |= given.based;
    value.uses.extend(given.uses);
}

/// Whether the code in `range` has a property called `baseURL`.
fn names_base(outline: &Outline<'_, '_>, range: &std::ops::Range<usize>, source: &str) -> bool {
    range.clone().any(|at| {
        matches!(
            outline.kinds[at],
            "property_identifier" | "shorthand_property_identifier"
        ) && outline.nodes[at].utf8_text(source.as_bytes()) == Ok("baseURL")
    })
}

/// Is this declarator a statement of the module's own, `export`ed or not?
fn is_module_level(declarator: Node<'_>) -> bool {
    let holder = parent_of(declarator).and_then(parent_of);
    holder.is_some_and(|holder| matches!(holder.kind(), "program" | "export_statement"))
}

/// Is this declarator written at the top level of the module?
///
/// Its declaration's parent is the program itself, or an `export` statement
/// whose parent is. Anything deeper is inside a function, a callback or a
/// block.
fn is_top_level_declarator(declarator: Node<'_>) -> bool {
    let Some(declaration) = parent_of(declarator) else {
        return false;
    };
    // `const` only: a `let` or `var` may be reassigned, and the call then
    // reaches whatever was assigned last (second review, S-11).
    let mut cursor = declaration.walk();
    let is_const = declaration.kind() == "lexical_declaration"
        && declaration
            .children(&mut cursor)
            .next()
            .is_some_and(|keyword| keyword.kind() == "const");
    if !is_const {
        return false;
    }
    let Some(mut holder) = parent_of(declaration) else {
        return false;
    };
    if holder.kind() == "export_statement" {
        let Some(outer) = parent_of(holder) else {
            return false;
        };
        holder = outer;
    }
    holder.kind() == "program"
}

/// Is this argument a handler rather than a request option?
///
/// A handler is a function written in place, a reference to one, or a call
/// that returns one. A request's trailing arguments are options — an object,
/// a string, a number — never any of those.
///
/// # Why a call counts
///
/// The M07 acceptance audit found `PostHog`'s Node service registering
/// `app.get('/_health', buildGetHealth(services))`, which was matched to a
/// Python health endpoint in a different service. A factory that returns a
/// handler is still passing a handler; how it was produced is not the
/// question. This is the third shape of the same family, after the inline
/// function and the named reference.
///
/// This predicate never decides anything on its own. It is consulted only
/// where the extractor has already established that the callee is a verb-named
/// member of a receiver that is **not** a known HTTP client, which is what
/// keeps `http.get(url, makeCallback())` a request.
fn is_handler_argument(node: &Node<'_>) -> bool {
    matches!(
        node.kind(),
        "arrow_function"
            | "function_expression"
            | "function"
            | "generator_function"
            | "identifier"
            | "member_expression"
            | "call_expression"
    )
}

/// Whether an expression of this kind may be the value within it, or an object
/// that takes its properties.
fn passes_through(kind: &str) -> bool {
    matches!(
        kind,
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "await_expression"
            | "spread_element"
            | "object"
            | "ternary_expression"
            | "binary_expression"
    )
}

/// Where a request is: at the method it invokes when its callee is a member
/// (`.get` in `api\n  .get(url)`, `api?.get(url)`, `api.get<T>(url)`), and
/// at the call's own start otherwise (#168).
///
/// Every location recorded for a request goes through this, the URL-builder
/// fact's included: the resolver joins that fact to its request by span, so
/// the two must agree.
pub(crate) fn request_location(call: Node<'_>, source: &Source<'_>) -> crate::model::Span {
    let method = callee_of(call).map(|callee| {
        callee
            .child_by_field_name("property")
            .filter(|_| callee.kind() == "member_expression")
            .unwrap_or(callee)
    });
    request_span(call, method, source)
}

impl<'a> Walker<'a> {
    /// The calls whose first argument is what `call` returns, or an object
    /// that spreads it; through a local, when one holds it.
    fn passed_to(&self, call: Node<'_>) -> Vec<Node<'a>> {
        let name = match self.first_argument_of(call) {
            PassedTo::Call(outer) => return vec![outer],
            PassedTo::Name(name) if name.kind() == "identifier" => name,
            _ => return Vec::new(),
        };
        let held = self.text(name);
        let mut scope = name;
        while let Some(parent) = self.scopes.parent(scope) {
            scope = parent;
            if is_function_like(scope.kind()) {
                break;
            }
        }
        let mut found = Vec::new();
        let mut stack = vec![scope];
        while let Some(node) = stack.pop() {
            if node.kind() == "identifier" && self.text(node) == held {
                if let PassedTo::Call(outer) = self.first_argument_of(node) {
                    found.push(outer);
                }
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
        found
    }

    /// Where the value `node` is goes: the call it is the first argument of,
    /// or what it is assigned to.
    fn first_argument_of(&self, node: Node<'_>) -> PassedTo<'a> {
        let mut value = node.id();
        let mut parent = self.scopes.parent(node);
        while let Some(holder) = parent {
            match holder.kind() {
                kind if passes_through(kind) => {}
                "arguments" => {
                    let mut cursor = holder.walk();
                    let first = holder
                        .named_children(&mut cursor)
                        .find(|child| child.kind() != "comment");
                    return first
                        .filter(|first| first.id() == value)
                        .and_then(|_| self.scopes.parent(holder))
                        .map_or(PassedTo::Nothing, PassedTo::Call);
                }
                kind @ ("variable_declarator" | "assignment_expression") => {
                    let field = if kind == "variable_declarator" {
                        "name"
                    } else {
                        "left"
                    };
                    return holder
                        .child_by_field_name(field)
                        .filter(|target| target.id() != value)
                        .map_or(PassedTo::Nothing, PassedTo::Name);
                }
                _ => return PassedTo::Nothing,
            }
            value = holder.id();
            parent = self.scopes.parent(holder);
        }
        PassedTo::Nothing
    }
}

impl<'src> Walker<'src> {
    /// Is `name` rebound between the module and `node`: a parameter of an
    /// enclosing function, or a declaration in an enclosing block? See
    /// [`binding_at`].
    fn is_shadowed(&self, name: &str, node: Node<'_>) -> bool {
        self.scopes
            .shadowing_binding(name, node, self.source)
            .is_some()
    }

    /// Reads what a member call on each name is followed by.
    fn read_receivers(&mut self, root: Node<'_>) {
        let mut receivers = std::mem::take(&mut self.analysis.receivers);
        crate::receivers::Module {
            source: self.source,
            assigned: &self.assigned,
            hides: &|name, node| self.hides(name, node),
            results: std::cell::RefCell::default(),
        }
        .read(root, &mut receivers);
        self.analysis.receivers = receivers;
    }

    /// Reads the file: what its names hold first, then what its code does.
    fn read(&mut self, root: Node<'_>, outline: &Outline<'_, 'src>) {
        self.index_clients(root, outline);
        self.index_unsettled(outline);
        self.index_axios_values(root, outline);
        self.index_field_targets(outline);
        self.walk(root);
        self.index_handed_on(outline);
        self.read_receivers(root);
        self.index_url_values(root, outline);
    }

    /// Walks the tree under `root` in pre-order, without recursion.
    fn walk(&mut self, root: Node<'_>) {
        let mut stack = vec![Step::Visit(root, ExportContext::None)];
        let mut next = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Visit(node, export) => {
                    let around = self.this;
                    let unnamed = self.unnamed;
                    self.visit(node, export, &mut next);
                    if self.unnamed != unnamed {
                        next.push(Step::LeaveUnnamed(unnamed));
                    }
                    if self.this != around {
                        next.push(Step::LeaveThis(around));
                    }
                    // `next` is in execution order; the stack runs last-first.
                    stack.extend(next.drain(..).rev());
                }
                Step::Children(node) => {
                    let mut cursor = node.walk();
                    let children: Vec<_> = node.named_children(&mut cursor).collect();
                    stack.extend(
                        children
                            .into_iter()
                            .rev()
                            .map(|child| Step::Visit(child, ExportContext::None)),
                    );
                }
                Step::LeaveScope => {
                    self.scope.pop();
                }
                Step::LeaveThis(around) => self.this = around,
                Step::LeaveUnnamed(around) => self.unnamed = around,
                Step::LeaveConcat => self.concat_depth -= 1,
            }
        }
    }

    /// Extracts from one node and schedules, in order, what follows it.
    fn visit<'t>(&mut self, node: Node<'t>, export: ExportContext, next: &mut Vec<Step<'t>>) {
        match self.enter(node) {
            "import_statement" => {
                // Top-level imports were collected before client bindings.
                // Do not descend: the specifier string is recorded on the
                // Import, not duplicated as a string fact.
                return;
            }
            "export_statement" => {
                self.extract_export(node, next);
                return;
            }
            "pair" => {
                self.extract_module_aliases(node);
                // `{ fetchIcons: async () => … }` is the method shorthand
                // `{ fetchIcons() { … } }` written another way, and is named
                // the same way: by its key, as a method (#166). Zustand stores
                // are written like this, and their requests were attributed to
                // the file.
                //
                // Only where no named scope is open, the rule T-004 applies to
                // a `const` bound to a function: inside a named function the
                // request already has a caller, and the property does not
                // replace it. Inside an anonymous callback it does, unlike the
                // local `submit` of R-07: a property is a member, reached
                // through its object from anywhere the object goes.
                //
                // And only when nothing else in the file bears the key's name,
                // except a member of a class.
                // The rule is older than full names (#301), which tell
                // `api.save` from a module function `save`. It stays because
                // the keys around a property are not part of its name:
                // `api.users.list` and `api.orders.list` are both `api.list`.
                // The file is the less specific answer, but not a wrong one.
                if self.scope.is_empty() {
                    if let Some((name, function)) = property_function(node, self.source)
                        .filter(|(name, _)| self.declared_names.get(name) == Some(&1))
                    {
                        let is_async = has_keyword_child(function, "async");
                        self.push_symbol(
                            SymbolKind::Method,
                            &name,
                            is_async,
                            ExportContext::None,
                            node,
                        );
                        self.scope.push(name);
                        next.push(Step::Children(node));
                        next.push(Step::LeaveScope);
                        return;
                    }
                }
            }
            "function_declaration" | "generator_function_declaration" => {
                self.extract_function(node, SymbolKind::Function, export, next);
                return;
            }
            "class_declaration" | "abstract_class_declaration" => {
                self.extract_class(node, export, next);
                return;
            }
            "method_definition" => {
                self.extract_function(node, SymbolKind::Method, ExportContext::None, next);
                return;
            }
            "interface_declaration" => {
                self.extract_named_only(node, SymbolKind::Interface, export);
            }
            "type_alias_declaration" => {
                self.extract_named_only(node, SymbolKind::TypeAlias, export);
            }
            "enum_declaration" => {
                self.extract_named_only(node, SymbolKind::Enum, export);
                self.enum_strings(node);
            }
            "lexical_declaration" | "variable_declaration" => {
                self.extract_variables(node, export);
                self.record_var(node);
                // Still descend: initialisers contain calls and strings.
            }
            // `const f = () => …` is how most TypeScript functions are written.
            // The binding is the function's name, so it encloses what the body
            // does, exactly as a `function f() {}` would (T-004).
            //
            // Only a declaration written at the top level of the module
            // qualifies, and that is checked on the syntax tree, not on the
            // scope stack: inside `memo(() => { const submit = () => … })`
            // the stack is empty too, and naming `submit` there would make a
            // file-level function out of a local one (review R-07). A class
            // field is left alone as well (R-08).
            "variable_declarator" if self.scope.is_empty() && is_top_level_declarator(node) => {
                if let Some(name) = self.function_binding(node, "name") {
                    self.scope.push(name);
                    next.push(Step::Children(node));
                    next.push(Step::LeaveScope);
                    return;
                }
            }
            // Descends as before: this only notes what is written to.
            "assignment_expression"
            | "augmented_assignment_expression"
            | "update_expression"
            | "for_in_statement" => {
                self.record_writes(node);
                self.record_var(node);
            }
            "call_expression" => self.extract_call(node, false),
            "new_expression" => self.extract_call(node, true),
            "string" => {
                if self.concat_depth == 0 {
                    let fact = StringFact::Literal {
                        value: string_content(node, self.source),
                        span: span_of(node, self.source),
                    };
                    self.analysis.strings.push(fact);
                }
            }
            "template_string" => {
                if self.concat_depth == 0 {
                    let fact = StringFact::Template {
                        parts: template_parts(node, self.source),
                        span: span_of(node, self.source),
                    };
                    self.analysis.strings.push(fact);
                }
                // Descend anyway: substitutions may contain calls.
            }
            // The guard has a side effect (recording the fact) by design:
            // the arm only fires when a concatenation was actually recorded.
            "binary_expression" if self.concat_depth == 0 && self.extract_concatenation(node) => {
                self.concat_depth += 1;
                next.push(Step::Children(node));
                next.push(Step::LeaveConcat);
                return;
            }
            _ => {}
        }

        next.push(Step::Children(node));
    }

    /// Notes what `this` is below `node`, whose kind it returns, and whether it
    /// is a function that nothing names: one that has a name opened its scope
    /// where it gets it. An object literal's method is no class's.
    fn enter(&mut self, node: Node<'_>) -> &'static str {
        let kind = node.kind();
        self.this = match (kind, self.this) {
            ("class_declaration" | "abstract_class_declaration" | "class", _) => {
                This::Members(span_of(node, self.source))
            }
            (
                "method_definition" | "public_field_definition" | "class_static_block",
                This::Members(class),
            ) => This::Class(ThisClass {
                class,
                is_static: kind == "class_static_block" || has_keyword_child(node, "static"),
            }),
            (
                "method_definition"
                | "function_declaration"
                | "generator_function_declaration"
                | "function_expression"
                | "generator_function",
                _,
            ) => This::Unknown,
            (_, around) => around,
        };
        let is_value = matches!(
            kind,
            "arrow_function" | "function_expression" | "generator_function"
        );
        if is_value && self.scope.is_empty() {
            self.unnamed = Some(span_of(node, self.source));
        }
        kind
    }

    fn text(&self, node: Node<'_>) -> String {
        node.utf8_text(self.source.as_bytes())
            .unwrap_or_default()
            .to_owned()
    }

    // ── Imports ──────────────────────────────────────────────────────

    // Imports are hoisted. A wrapper can precede its client declaration.
    fn index_clients(&mut self, root: Node<'_>, outline: &Outline<'_, '_>) {
        let mut cursor = root.walk();
        for node in root
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "import_statement")
        {
            self.extract_import(node);
            self.index_import_require(node);
        }
        self.index_axios_configs(root, outline);
        for node in root.named_children(&mut cursor) {
            let declaration = node.child_by_field_name("declaration").unwrap_or(node);
            if !matches!(
                declaration.kind(),
                "lexical_declaration" | "variable_declaration"
            ) {
                continue;
            }
            let mut inner = declaration.walk();
            for binding in declaration.named_children(&mut inner) {
                if let Some((name, base, config)) = self.axios_binding(binding) {
                    if self.axios_bases.contains_key(&name) {
                        self.axios_pending.remove(&name);
                    } else if !config.is_empty() {
                        self.axios_pending.insert(name.clone(), config);
                    }
                    self.axios_bases
                        .entry(name)
                        .and_modify(|b| *b = None)
                        .or_insert(base);
                }
            }
        }
        self.index_instance_aliases(outline);
        self.index_instance_exports(root);
    }

    /// `import http = require('./http')`.
    fn index_import_require(&mut self, import: Node<'_>) {
        let mut cursor = import.walk();
        let Some(clause) = import
            .named_children(&mut cursor)
            .find(|child| child.kind() == "import_require_clause")
        else {
            return;
        };
        let name = clause
            .named_child(0)
            .filter(|name| name.kind() == "identifier");
        if let (Some(name), Some(source)) = (name, clause.child_by_field_name("source")) {
            self.analysis.axios.instances.push(AxiosInstance {
                name: self.text(name),
                binding: AxiosBinding::Loaded {
                    specifier: string_content(source, self.source),
                    path: Vec::new(),
                },
            });
        }
    }

    /// Records the names another module imports an instance by when they are
    /// not its binding's own: `export default api`,
    /// `export default axios.create(…)` and `export { api as client }`
    /// (#175).
    fn index_instance_exports(&mut self, root: Node<'_>) {
        let mut exports = Vec::new();
        let mut cursor = root.walk();
        for node in root
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "export_statement" && n.child_by_field_name("source").is_none())
        {
            if let Some(value) = node.child_by_field_name("value") {
                if !has_keyword_child(node, "default") {
                    continue;
                }
                let value = unwrap_typescript_value(value);
                if value.kind() == "object" && !value.has_error() {
                    self.other_export("default");
                    if let Some(parts) = self.config_parts(value, true) {
                        self.analysis.axios.configs.push(AxiosConfig {
                            name: "default".to_owned(),
                            parts,
                        });
                    }
                } else if value.kind() == "identifier" {
                    exports.push(("default".to_owned(), self.text(value)));
                } else if let Some(binding) = self.created(value) {
                    self.analysis.axios.instances.push(AxiosInstance {
                        name: "default".to_owned(),
                        binding,
                    });
                } else {
                    self.other_export("default");
                }
                continue;
            }
            if let Some(declaration) = node.child_by_field_name("declaration") {
                self.index_other_exports(node, declaration);
                continue;
            }
            let mut inner = node.walk();
            for clause in node
                .named_children(&mut inner)
                .filter(|n| n.kind() == "export_clause")
            {
                let mut specs = clause.walk();
                for spec in clause.named_children(&mut specs) {
                    let (Some(name), Some(alias)) = (
                        spec.child_by_field_name("name"),
                        spec.child_by_field_name("alias"),
                    ) else {
                        continue;
                    };
                    exports.push((self.text(alias), self.text(name)));
                }
            }
        }
        for (name, of) in exports {
            if self.axios_configs.contains_key(&of) {
                self.analysis.axios.configs.push(AxiosConfig {
                    name,
                    parts: vec![AxiosConfigPart::Of(of)],
                });
                continue;
            }
            if self.axios_bases.contains_key(&of) || self.imports_value(&of) {
                self.analysis.axios.instances.push(AxiosInstance {
                    name,
                    binding: AxiosBinding::Exported { of },
                });
            }
        }
    }

    fn other_export(&mut self, name: &str) {
        self.analysis.axios.other_exports.push(name.to_owned());
    }

    /// Records the names a declaration exports that are no plain constant,
    /// function or class of that name.
    fn index_other_exports(&mut self, export: Node<'_>, declaration: Node<'_>) {
        if has_keyword_child(export, "default") {
            self.other_export("default");
            return;
        }
        if declaration.kind() == "internal_module" {
            if let Some(name) = declaration.child_by_field_name("name") {
                self.other_export(self.slice(name));
            }
            return;
        }
        let mut names = Vec::new();
        let mut cursor = declaration.walk();
        for declarator in declaration.named_children(&mut cursor) {
            if let Some(pattern) = declarator
                .child_by_field_name("name")
                .filter(|name| matches!(name.kind(), "object_pattern" | "array_pattern"))
            {
                collect_identifiers(pattern, self.source, &mut names);
            }
        }
        self.analysis.axios.other_exports.extend(names);
    }

    /// `export default <library>.create(…)`, with its base read as a `const`
    /// binding's would be; `None` when the expression is not one.
    fn created(&self, value: Node<'_>) -> Option<AxiosBinding> {
        let value = unwrap_typescript_value(value);
        if value.kind() != "call_expression" {
            return None;
        }
        let callee = self.callee_shape(callee_of(value)?)?;
        let Callee::Member { object, property } = &callee else {
            return None;
        };
        if property != "create" || object.len() != 1 || !self.bound_to_http_client(&object[0]) {
            return None;
        }
        let args = value.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let args: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        let parts = match args.as_slice() {
            _ if value.has_error() => None,
            [] => Some(Vec::new()),
            [config] => self.creation_config(*config),
            _ => None,
        };
        let base = parts.as_deref().and_then(stated_base);
        Some(AxiosBinding::Created {
            config: parts.filter(|_| base.is_none()).unwrap_or_default(),
            base,
        })
    }

    /// Records every `const client = api` that copies an axios instance or an
    /// imported binding, in any scope (#175).
    ///
    /// An alias of a local instance gets an unresolved base, as a request
    /// through any alias does: which base it is sent on is a question about
    /// the object, and this reading follows names. An alias of an import is
    /// the resolver's to follow, to the instance a write through it changes.
    fn index_instance_aliases(&mut self, outline: &Outline<'_, '_>) {
        let imports_library = self.imports_library();
        // In source order, so an alias of an alias meets what it copies first.
        for (node, kind) in outline.nodes.iter().zip(&outline.kinds) {
            if imports_library {
                self.index_axios_field(*node);
            }
            if *kind != "variable_declarator" {
                continue;
            }
            let (Some(name), Some(value)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("value"),
            ) else {
                continue;
            };
            self.index_loaded(*node, name, value);
            let value = unwrap_typescript_value(value);
            if name.kind() != "identifier" || value.kind() != "identifier" {
                continue;
            }
            let (name, of) = (self.text(name), self.text(value));
            let local = self.axios_bases.contains_key(&of);
            if !local && !self.imports_value(&of) {
                continue;
            }
            if local {
                self.axios_bases.insert(name.clone(), None);
            }
            self.analysis.axios.instances.push(AxiosInstance {
                name,
                binding: AxiosBinding::Alias { of },
            });
        }
    }

    /// Records the names a module-scope declaration binds to what another
    /// module exports: `const { api } = require('./http')`.
    fn index_loaded(&mut self, declarator: Node<'_>, pattern: Node<'_>, value: Node<'_>) {
        let Some((specifier, path)) = self.loaded(value).filter(|_| is_module_level(declarator))
        else {
            return;
        };
        let mut names = Vec::new();
        collect_identifiers(pattern, self.source, &mut names);
        for name in names {
            let Some(mut within) = binding_of(pattern, &name, self.source)
                .and_then(|binding| self.path_to(binding, pattern))
            else {
                continue;
            };
            let mut path = path.clone();
            path.append(&mut within);
            self.analysis.axios.instances.push(AxiosInstance {
                name,
                binding: AxiosBinding::Loaded {
                    specifier: specifier.clone(),
                    path,
                },
            });
        }
    }

    /// The module `value` loads and the members read from it:
    /// `require('./http').default`, `(await import('./http')).api`.
    fn loaded(&self, value: Node<'_>) -> Option<(String, Vec<String>)> {
        let mut path = Vec::new();
        let mut value = value;
        loop {
            value = unwrap_typescript_value(value);
            match value.kind() {
                "await_expression" => value = value.named_child(0)?,
                "member_expression" => {
                    path.push(self.text(value.child_by_field_name("property")?));
                    value = value.child_by_field_name("object")?;
                }
                "call_expression" => break,
                _ => return None,
            }
        }
        let function = value.child_by_field_name("function")?;
        let loads = function.kind() == "import"
            || (function.kind() == "identifier"
                && self.text(function) == "require"
                && !self.declared_names.contains_key("require"));
        let specifier = value
            .child_by_field_name("arguments")
            .filter(|_| loads)?
            .named_child(0)
            .filter(|specifier| specifier.kind() == "string")?;
        path.reverse();
        Some((string_content(specifier, self.source), path))
    }

    /// The keys that lead from `pattern` to the name `binding` binds in it:
    /// `default` for `rq` in `{ default: rq }`.
    fn path_to(&self, binding: Node<'_>, pattern: Node<'_>) -> Option<Vec<String>> {
        let mut path = Vec::new();
        if binding.kind() == "shorthand_property_identifier_pattern" {
            path.push(self.text(binding));
        }
        let mut current = binding;
        while current != pattern {
            current = self.scopes.parent(current)?;
            match current.kind() {
                "pair_pattern" => {
                    let key = current.child_by_field_name("key")?;
                    path.push(match key.kind() {
                        "property_identifier" => self.text(key),
                        "string" => string_content(key, self.source),
                        _ => return None,
                    });
                }
                // `[a]` and `...rest` are not a member.
                "array_pattern" | "rest_pattern" => return None,
                _ => {}
            }
        }
        path.reverse();
        Some(path)
    }

    /// What `name` holds of another module, when the binding in scope at
    /// `node` is below module scope: a local, or the parameter of
    /// `import('./http').then(({ api }) => …)`.
    fn loaded_local(&self, name: &str, node: Node<'_>) -> Option<(String, Vec<String>)> {
        let binding = self.scopes.shadowing_binding(name, node, self.source)?;
        let mut pattern = binding;
        let holder = loop {
            let parent = self.scopes.parent(pattern)?;
            if !matches!(
                parent.kind(),
                "object_pattern"
                    | "pair_pattern"
                    | "object_assignment_pattern"
                    | "assignment_pattern"
                    | "required_parameter"
            ) {
                break parent;
            }
            pattern = parent;
        };
        let source = match holder.kind() {
            "variable_declarator" => holder.child_by_field_name("value")?,
            "arrow_function" | "formal_parameters" => {
                if holder.kind() == "formal_parameters" && holder.named_child(0) != Some(pattern) {
                    return None;
                }
                let function = if holder.kind() == "arrow_function" {
                    holder
                } else {
                    self.scopes.parent(holder)?
                };
                let arguments = self.scopes.parent(function)?;
                if arguments.kind() != "arguments" || arguments.named_child(0) != Some(function) {
                    return None;
                }
                let then = self
                    .scopes
                    .parent(arguments)?
                    .child_by_field_name("function")?;
                if self.text(then.child_by_field_name("property")?) != "then" {
                    return None;
                }
                then.child_by_field_name("object")?
            }
            _ => return None,
        };
        let (specifier, mut path) = self.loaded(source)?;
        path.append(&mut self.path_to(binding, pattern)?);
        Some((specifier, path))
    }

    /// The name an instance loaded from another module is recorded under when
    /// no module-scope name holds it. Never spelled like an identifier.
    fn loaded_name(&mut self, specifier: String, path: Vec<String>) -> String {
        let name = format!("{specifier}#{}", path.join("."));
        let instances = &mut self.analysis.axios.instances;
        if instances.iter().all(|instance| instance.name != name) {
            instances.push(AxiosInstance {
                name: name.clone(),
                binding: AxiosBinding::Loaded { specifier, path },
            });
        }
        name
    }

    /// Records a class member that holds an instance: a field initialised with
    /// `<library>.create(…)`, or `this.http = <library>.create(…)` (#246).
    ///
    /// Read by member name for the whole file, so two members of one name are
    /// one entry with no provable base.
    fn index_axios_field(&mut self, node: Node<'_>) {
        let (member, value) = match node.kind() {
            "public_field_definition" => (
                node.child_by_field_name("name"),
                node.child_by_field_name("value"),
            ),
            "assignment_expression" => (
                node.child_by_field_name("left")
                    .filter(|left| {
                        left.child_by_field_name("object")
                            .is_some_and(|object| object.kind() == "this")
                    })
                    .and_then(|left| left.child_by_field_name("property")),
                node.child_by_field_name("right"),
            ),
            _ => return,
        };
        let (Some(member), Some(value)) = (member, value) else {
            return;
        };
        if let Some(AxiosBinding::Created { base, .. }) = self.created(value) {
            self.axios_fields
                .entry(self.text(member))
                .and_modify(|known| *known = None)
                .or_insert(base);
        }
    }

    /// Records, for each module-scope declaration and the default export, the
    /// module-scope names its code uses, when one of them may lead to an
    /// axios instance (#246).
    ///
    /// `const api = createApi('/v2')` holds whatever the factory builds, and
    /// `const request = config => service(config)` sends on `service`'s base.
    /// Neither is an instance this reading can name, so a request through one
    /// is decided by whether the code behind it reaches an instance with a
    /// base; the resolver follows the names, in this file and others.
    fn index_axios_values(&mut self, root: Node<'_>, outline: &Outline<'_, 'src>) {
        let mut declared: Vec<(String, Node<'_>)> = Vec::new();
        let mut exported: Vec<AxiosValue> = Vec::new();
        // `const { http } = Api.getInstance()`: some part of the value.
        let mut destructured = std::collections::HashSet::new();
        // What an assignment may give a value: `let client;` as well.
        let mut assignable = std::collections::HashSet::new();
        let mut cursor = root.walk();
        for node in root.named_children(&mut cursor) {
            if node.kind() == "export_statement" && node.child_by_field_name("source").is_none() {
                self.exported_names(node, &mut exported);
                if let Some(value) = node.child_by_field_name("value") {
                    declared.push(("default".to_owned(), value));
                    continue;
                }
            }
            let declaration = node.child_by_field_name("declaration").unwrap_or(node);
            match declaration.kind() {
                "function_declaration"
                | "generator_function_declaration"
                | "class_declaration"
                | "abstract_class_declaration" => {
                    if let Some(name) = declaration.child_by_field_name("name") {
                        declared.push((self.text(name), declaration));
                    }
                }
                "lexical_declaration" | "variable_declaration" => {
                    let mut inner = declaration.walk();
                    for binding in declaration.named_children(&mut inner) {
                        let name = binding
                            .child_by_field_name("name")
                            .filter(|name| name.kind() == "identifier");
                        if let Some(value) = binding.child_by_field_name("value") {
                            let names = self.destructured(binding);
                            destructured.extend(names.iter().cloned());
                            declared.extend(names.into_iter().map(|name| (name, value)));
                        }
                        match (name, binding.child_by_field_name("value")) {
                            (Some(name), Some(value)) => declared.push((self.text(name), value)),
                            (Some(name), None) => {
                                assignable.insert(self.text(name));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let known: std::collections::HashSet<String> = declared
            .iter()
            .map(|(name, _)| name.clone())
            .chain(self.axios_bases.keys().cloned())
            .chain(self.analysis.imports.iter().flat_map(|import| {
                import
                    .default_name
                    .iter()
                    .chain(import.namespace_name.iter())
                    .cloned()
                    .chain(
                        import
                            .named
                            .iter()
                            .map(|n| n.local.clone().unwrap_or_else(|| n.imported.clone())),
                    )
            }))
            .collect();
        let mut values: Vec<AxiosValue> = declared
            .into_iter()
            .filter_map(|(name, node)| {
                let part = destructured.contains(&name);
                let mut value = self.axios_value(name, outline.find(node)?, outline, &known);
                if part {
                    value.of = None;
                    value.members.clear();
                    value.data = true;
                }
                Some(value)
            })
            .collect();
        assignable.extend(values.iter().map(|value| value.name.clone()));
        self.index_assigned(outline, &known, &assignable, &mut values);
        let mut values: Vec<AxiosValue> = values
            .into_iter()
            .chain(exported)
            .filter(|value| {
                value.library
                    || value.based
                    || value.data
                    || !value.uses.is_empty()
                    || value.members.iter().any(|member| member.keeps != 0)
            })
            .collect();
        values.sort_by(|a, b| a.name.cmp(&b.name));
        self.analysis.axios.values = values;
    }

    /// Adds what the file assigns to a declaration, or to a member of one, to
    /// what it is: `http.get = url => service.get(url)`, or `client = service`
    /// for a `let client`. Which of its values a call finds is not known, so
    /// each counts.
    fn index_assigned(
        &self,
        outline: &Outline<'_, 'src>,
        known: &std::collections::HashSet<String>,
        assignable: &std::collections::HashSet<String>,
        values: &mut Vec<AxiosValue>,
    ) {
        for at in 0..outline.len() {
            if outline.kinds[at] != "assignment_expression" {
                continue;
            }
            let (Some(target), Some(right)) = (
                outline.nodes[at].child_by_field_name("left"),
                outline.field(at, "right"),
            ) else {
                continue;
            };
            let Some((name, path)) = self.assigned_path(target) else {
                continue;
            };
            if !assignable.contains(name)
                || self.analysis.axios.instances.iter().any(|i| i.name == name)
                || (self.hidden_names.contains(name) && self.is_shadowed(name, target))
            {
                continue;
            }
            let given = self.axios_value(name.to_owned(), right, outline, known);
            if let Some(value) = values.iter_mut().find(|value| value.name == name) {
                assign(value, &path, given);
            } else if path.is_empty() {
                values.push(given);
            }
        }
        for value in values {
            value.uses.sort();
            value.uses.dedup();
        }
    }

    /// The name an assignment's target starts at, and the members written;
    /// `*` for one that is computed.
    fn assigned_path(&self, target: Node<'_>) -> Option<(&'src str, Vec<String>)> {
        let mut path = Vec::new();
        let mut node = unwrap_typescript_value(target);
        loop {
            match node.kind() {
                "identifier" => {
                    path.reverse();
                    return Some((self.slice(node), path));
                }
                "member_expression" => {
                    path.push(self.text(node.child_by_field_name("property")?));
                }
                "subscript_expression" => path.push("*".to_owned()),
                _ => return None,
            }
            node = unwrap_typescript_value(node.child_by_field_name("object")?);
        }
    }

    /// `export { request as http }` and `export default function request`: the
    /// exported name uses the declaration it stands for.
    fn exported_names(&self, export: Node<'_>, out: &mut Vec<AxiosValue>) {
        let mut push = |name: String, of: String| {
            if name != of {
                out.push(AxiosValue {
                    name,
                    uses: vec![AxiosUse {
                        name: of.clone(),
                        path: Vec::new(),
                    }],
                    of: Some(of),
                    library: false,
                    based: false,
                    made_by: None,
                    members: Vec::new(),
                    data: false,
                });
            }
        };
        if has_keyword_child(export, "default") {
            if let Some(name) = export
                .child_by_field_name("declaration")
                .and_then(|declaration| declaration.child_by_field_name("name"))
            {
                push("default".to_owned(), self.text(name));
            }
        }
        let mut cursor = export.walk();
        for clause in export
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "export_clause")
        {
            let mut specs = clause.walk();
            for spec in clause.named_children(&mut specs) {
                if let (Some(name), Some(alias)) = (
                    spec.child_by_field_name("name"),
                    spec.child_by_field_name("alias"),
                ) {
                    push(self.text(alias), self.text(name));
                }
            }
        }
    }

    /// What the code of one declaration uses; see
    /// [`index_axios_values`](Self::index_axios_values).
    fn axios_value(
        &self,
        name: String,
        at: usize,
        outline: &Outline<'_, 'src>,
        known: &std::collections::HashSet<String>,
    ) -> AxiosValue {
        let declaration = outline.nodes[at];
        let range = outline.range(at);
        // Every use of a known name. Only one that is also bound below the
        // module can be shadowed, and only then are the scopes of the file
        // indexed, which costs a pass over its whole tree.
        let references: Vec<_> = outline
            .reads(&range)
            .iter()
            .filter(|(_, read)| *read != name && known.contains(*read))
            .collect();
        let bound_below: std::collections::HashSet<&str> = if references.is_empty() {
            std::collections::HashSet::new()
        } else {
            let binds = outline.binds(&range).iter();
            binds.map(|(_, name)| name.as_str()).collect()
        };
        // `axios.create({ timeout })` adds no base of its own.
        let mut based = self.imports_library()
            && range.clone().any(|at| {
                outline.kinds[at] == "call_expression"
                    && matches!(
                        self.created(outline.nodes[at]),
                        Some(AxiosBinding::Created { base, .. }) if base.as_deref() != Some("")
                    )
            });
        let mut uses = std::collections::BTreeSet::new();
        let mut library = false;
        // A name's first use stands for the rest, but for a namespace import,
        // where each member is its own.
        let mut read = std::collections::HashSet::new();
        for &&(at, reference) in &references {
            let node = outline.nodes[at];
            let namespace = self.is_namespace(reference);
            if (!namespace && read.contains(reference))
                || (bound_below.contains(reference) && self.is_shadowed(reference, node))
            {
                continue;
            }
            read.insert(reference);
            if self.bound_to_http_client(reference) {
                library = true;
                continue;
            }
            let member = outline
                .parent_node(at)
                .filter(|parent| {
                    namespace
                        && parent.kind() == "member_expression"
                        && parent.child_by_field_name("object") == Some(node)
                })
                .and_then(|parent| parent.child_by_field_name("property"));
            uses.insert(AxiosUse {
                name: reference.to_owned(),
                path: member.map(|member| self.text(member)).into_iter().collect(),
            });
        }
        based |= library && names_base(outline, &range, self.source);
        let shape = self.axios_shape(&name, declaration, outline, known);
        AxiosValue {
            name,
            of: shape.of.filter(|of| known.contains(of)),
            uses: uses.into_iter().collect(),
            library,
            based,
            made_by: self.called_function(declaration),
            members: shape.members,
            data: shape.data,
        }
    }

    /// Whether `name` is this module's name for all of another:
    /// `import * as name`, or `const name = require('./m')`.
    fn is_namespace(&self, name: &str) -> bool {
        self.analysis
            .imports
            .iter()
            .any(|i| !i.type_only && i.namespace_name.as_deref() == Some(name))
            || self.analysis.axios.instances.iter().any(|instance| {
                instance.name == name
                    && matches!(&instance.binding, AxiosBinding::Loaded { path, .. } if path.is_empty())
            })
    }

    /// Whether this file imports the library for its value.
    fn imports_library(&self) -> bool {
        self.analysis
            .imports
            .iter()
            .any(|i| !i.type_only && HTTP_CLIENT_MODULES.contains(&i.specifier.as_str()))
    }

    /// Whether a value import binds `name`.
    fn imports_value(&self, name: &str) -> bool {
        self.analysis.imports.iter().any(|import| {
            !import.type_only
                && (import.default_name.as_deref() == Some(name)
                    || import.namespace_name.as_deref() == Some(name)
                    || import
                        .named
                        .iter()
                        .any(|n| n.local.as_deref().unwrap_or(&n.imported) == name))
        })
    }

    /// The module-scope names that may hold an instance: those created here,
    /// their other names, and every import.
    fn tracked_names(&self) -> std::collections::HashSet<String> {
        let mut tracked: std::collections::HashSet<String> =
            self.axios_bases.keys().cloned().collect();
        tracked.extend(
            self.analysis
                .imports
                .iter()
                .filter(|i| !i.type_only)
                .flat_map(|i| {
                    i.default_name.iter().cloned().chain(
                        i.named
                            .iter()
                            .map(|n| n.local.clone().unwrap_or_else(|| n.imported.clone())),
                    )
                }),
        );
        tracked.extend(self.analysis.axios.instances.iter().map(|i| i.name.clone()));
        tracked
    }

    /// Finds every place the file may change an axios base, or lose track of
    /// the instance that holds one (#175), before any request is read.
    ///
    /// `api.defaults.baseURL = …` changes the base of every later request on
    /// `api`, and a write in a function or a branch may or may not have run
    /// when a request is sent. No ordering is attempted: a written base is an
    /// unresolved base. The same holds for replacing `defaults` whole or
    /// handing it on (`Object.assign(api.defaults, …)`, `const {defaults} =
    /// api`), for an interceptor that may rewrite a request's base (one that
    /// only adds a header does not; see [`interceptors`]), and
    /// for the instance itself passed to a function, stored, returned or
    /// destructured: the code it reaches may do any of these, through a name
    /// this reading cannot follow. Writes to another default
    /// (`api.defaults.headers…`) and requests leave the base alone.
    ///
    /// The library's own binding is read the same way: `axios.defaults` is
    /// the base of its requests and of instances created without a `baseURL`.
    fn index_unsettled(&mut self, outline: &Outline<'_, '_>) {
        let tracked = self.tracked_names();
        // Only a file that imports the library can hold an instance below
        // module scope that this reading knows.
        let imports_library = self.imports_library();
        // A name nothing binds is not shadowed, and asking indexes the scopes
        // of the whole file.
        let bound = outline.bound_names();
        let mut unsettled: Vec<String> = Vec::new();
        let mut spread: Vec<String> = Vec::new();
        for at in 0..outline.len() {
            let node = outline.nodes[at];
            let name = match outline.kinds[at] {
                "member_expression" => {
                    let Some(property) = node.child_by_field_name("property") else {
                        continue;
                    };
                    let property = self.slice(property);
                    let may_change = matches!(property, "defaults" | "interceptors");
                    if !may_change && !self.axios_fields.contains_key(property) {
                        continue;
                    }
                    let Some(object) = node.child_by_field_name("object") else {
                        continue;
                    };
                    // A class member's instance passed on, `setup(this.http)`.
                    if object.kind() == "this"
                        && self.axios_fields.contains_key(property)
                        && escapes(at, outline)
                        && !is_assigned(at, outline)
                    {
                        self.unsettled_locals.insert(self.text(node));
                        continue;
                    }
                    let left_alone = match property {
                        "defaults" => !self.may_write_base(at, outline),
                        "interceptors" => self.leaves_the_address(at, outline),
                        _ => true,
                    };
                    if left_alone {
                        continue;
                    }
                    if object.kind() != "identifier" {
                        self.unsettled_locals.insert(self.text(object));
                        continue;
                    }
                    self.text(object)
                }
                "identifier" | "shorthand_property_identifier" => {
                    let name = self.slice(node);
                    let module_scope = tracked.contains(name)
                        || (imports_library && self.bound_to_http_client(name));
                    if !(module_scope || imports_library)
                        || !escapes(at, outline)
                        || (imports_library && self.is_creation_config(at, outline))
                    {
                        continue;
                    }
                    if !module_scope {
                        self.unsettled_locals.insert(name.to_owned());
                        continue;
                    }
                    name.to_owned()
                }
                // `delete common.baseURL`, of an imported constant.
                "unary_expression" if is_delete(node) => {
                    let object = node
                        .child_by_field_name("argument")
                        .and_then(|member| member.child_by_field_name("object"))
                        .filter(|object| object.kind() == "identifier")
                        .map(|object| self.text(object));
                    match object {
                        Some(name) if self.imports_value(&name) => name,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            let library = self.bound_to_http_client(&name);
            let known = if library {
                self.analysis.axios.library_unsettled
            } else {
                unsettled.contains(&name)
            };
            // Only a file that imports the library reads `unsettled_locals`.
            if known && !imports_library {
                continue;
            }
            if bound.contains(name.as_str()) && self.is_shadowed(&name, node) {
                self.unsettled_locals.insert(name);
                continue;
            }
            if known {
                continue;
            }
            if library {
                self.analysis.axios.library_unsettled = true;
            } else if !is_object_spread(at, outline) {
                unsettled.push(name);
            } else if !spread.contains(&name) {
                spread.push(name);
            }
        }
        spread.retain(|name| !unsettled.contains(name));
        unsettled.extend(spread.iter().cloned());
        self.analysis.axios.only_spread = spread;
        self.settle_instances(unsettled);
    }

    /// Records the names found unsettled, under every name their instance has
    /// here, and the creation base each instance keeps after them.
    fn settle_instances(&mut self, mut unsettled: Vec<String>) {
        let mut changed = true;
        while changed {
            changed = false;
            for instance in &self.analysis.axios.instances {
                let (AxiosBinding::Alias { of } | AxiosBinding::Exported { of }) =
                    &instance.binding
                else {
                    continue;
                };
                for (from, to) in [(&instance.name, of), (of, &instance.name)] {
                    if unsettled.contains(from) && !unsettled.contains(to) {
                        unsettled.push(to.clone());
                        changed = true;
                    }
                }
            }
        }
        for name in &unsettled {
            if let Some(base) = self.axios_bases.get_mut(name) {
                *base = None;
            }
        }
        // What another module composes a request on: the base as settled
        // here, after every write and escape this file makes.
        let mut created: Vec<_> = self
            .axios_bases
            .iter()
            .filter(|(name, _)| {
                !self
                    .analysis
                    .axios
                    .instances
                    .iter()
                    .any(|i| &i.name == *name)
            })
            .map(|(name, base)| AxiosInstance {
                name: name.clone(),
                binding: AxiosBinding::Created {
                    base: base.clone(),
                    config: self.axios_pending.get(name).cloned().unwrap_or_default(),
                },
            })
            .collect();
        created.sort_by(|a, b| a.name.cmp(&b.name));
        self.analysis.axios.instances.splice(0..0, created);
        self.analysis.axios.unsettled = unsettled;
    }

    /// Whether this use of `<name>.defaults` may change the base it holds.
    ///
    /// Reading or writing another key of it (`.headers`, `['timeout']`)
    /// cannot. Reading `.baseURL` cannot either; assigning or deleting it can.
    /// Any other use — assigning `defaults` itself, passing it, aliasing it —
    /// hands the object to code that may.
    fn may_write_base(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        let defaults = outline.nodes[at];
        let Some(parent) = outline.parent_node(at) else {
            return true;
        };
        if parent.child_by_field_name("object") != Some(defaults) {
            return true;
        }
        let key = match parent.kind() {
            "member_expression" => parent
                .child_by_field_name("property")
                .map(|key| self.text(key)),
            "subscript_expression" => parent
                .child_by_field_name("index")
                .filter(|key| key.kind() == "string")
                .map(|key| string_content(key, self.source)),
            _ => return true,
        };
        if key.is_some_and(|key| key != "baseURL") {
            return false;
        }
        let Some(user) = outline.parent_node(outline.parent(at)) else {
            return false;
        };
        match user.kind() {
            "assignment_expression" | "augmented_assignment_expression" => {
                user.child_by_field_name("left") == Some(parent)
            }
            "unary_expression" => user
                .child_by_field_name("operator")
                .is_some_and(|operator| self.text(operator) == "delete"),
            _ => false,
        }
    }

    /// The instance a declarator creates: its name, its base, and the config
    /// that decides it when that is another file's to say.
    fn axios_binding(
        &self,
        binding: Node<'_>,
    ) -> Option<(String, Option<String>, Vec<AxiosConfigPart>)> {
        let name = binding.child_by_field_name("name")?;
        let value = binding.child_by_field_name("value")?;
        if name.kind() != "identifier" {
            return None;
        }
        let AxiosBinding::Created { base, mut config } = self.created(value)? else {
            return None;
        };
        let name = self.text(name);
        let top_level = is_top_level_declarator(binding);
        config.retain(|_| top_level);
        Some((name, base.filter(|_| top_level), config))
    }

    /// The base a request's own config states, `Some("")` for none.
    ///
    /// A spread, computed key or duplicate can change which base is effective.
    fn config_base(&self, config: Node<'_>) -> Option<String> {
        if config.kind() != "object" {
            return None;
        }
        self.config_parts(config, false)
            .as_deref()
            .and_then(stated_base)
    }

    /// What the config an instance is created with says of its base: an object
    /// literal, or a constant that holds one. `None` when it cannot be read.
    fn creation_config(&self, config: Node<'_>) -> Option<Vec<AxiosConfigPart>> {
        let config = unwrap_typescript_value(config);
        if config.kind() == "object" {
            return self.config_parts(config, true);
        }
        if config.kind() != "identifier" {
            return None;
        }
        let name = self.slice(config);
        if self.hidden_names.contains(name) && self.is_shadowed(name, config) {
            return None;
        }
        self.axios_configs.get(name).cloned().or_else(|| {
            (self.imports_value(name) && !self.is_namespace(name))
                .then(|| vec![AxiosConfigPart::Of(name.to_owned())])
        })
    }

    /// The entries of an object literal that decide a base, in order. Spreads
    /// are read when `spreads` says so, and refused otherwise.
    fn config_parts(&self, config: Node<'_>, spreads: bool) -> Option<Vec<AxiosConfigPart>> {
        let mut cursor = config.walk();
        let mut parts = Vec::new();
        let mut stated = false;
        for pair in config.named_children(&mut cursor) {
            if pair.kind() == "comment" {
                continue;
            }
            // `{ params }` names its key, so only `{ baseURL }` can set a base:
            // the library's requests are read through here too (#175), and
            // `axios.get(url, { params })` is how most of them are written.
            if pair.kind() == "shorthand_property_identifier" {
                if self.text(pair) == "baseURL" {
                    return None;
                }
                continue;
            }
            if spreads && pair.kind() == "spread_element" {
                parts.extend(self.creation_config(pair.named_child(0)?)?);
                continue;
            }
            if pair.kind() != "pair" {
                return None;
            }
            let key = pair.child_by_field_name("key")?;
            let name = match key.kind() {
                "property_identifier" => self.text(key),
                "string" => string_content(key, self.source),
                _ => return None,
            };
            if name.contains('\\') || name == "__proto__" {
                return None;
            }
            if name != "baseURL" {
                continue;
            }
            let val = pair.child_by_field_name("value")?;
            if val.kind() != "string" || stated {
                return None;
            }
            let path = string_content(val, self.source);
            if !path.is_empty()
                && (!path.starts_with('/')
                    || path.starts_with("//")
                    || path.contains(['?', '#', '\\'])
                    || path.split('/').any(|s| matches!(s, "." | "..")))
            {
                return None;
            }
            stated = true;
            parts.push(AxiosConfigPart::Base(path));
        }
        Some(parts)
    }

    /// Reads the module's constants that a config may be, or be spread from:
    /// each `const` holding an object literal that nothing here may write to.
    fn index_axios_configs(&mut self, root: Node<'_>, outline: &Outline<'_, '_>) {
        let mut constants: Vec<(String, Node<'_>)> = Vec::new();
        let mut cursor = root.walk();
        for node in root.named_children(&mut cursor) {
            let declaration = node.child_by_field_name("declaration").unwrap_or(node);
            if declaration.kind() != "lexical_declaration"
                || !has_keyword_child(declaration, "const")
            {
                continue;
            }
            let mut inner = declaration.walk();
            for binding in declaration.named_children(&mut inner) {
                if let (Some(name), Some(value)) = (
                    binding
                        .child_by_field_name("name")
                        .filter(|name| name.kind() == "identifier"),
                    binding.child_by_field_name("value"),
                ) {
                    let value = unwrap_typescript_value(value);
                    if value.kind() == "object" && !value.has_error() {
                        constants.push((self.text(name), value));
                    }
                }
            }
        }
        if constants.is_empty() {
            return;
        }
        let names: std::collections::HashSet<&str> =
            constants.iter().map(|(name, _)| name.as_str()).collect();
        let changed: std::collections::HashSet<&str> = outline
            .reads(&outline.range(0))
            .iter()
            .filter(|(at, name)| {
                names.contains(name)
                    && !self.only_reads(*at, outline)
                    // `(config) => service(config)` uses a name of its own.
                    && !(self.hidden_names.contains(*name)
                        && self.is_shadowed(name, outline.nodes[*at]))
            })
            .map(|(_, name)| *name)
            .collect();
        for (name, value) in &constants {
            if changed.contains(name.as_str()) {
                continue;
            }
            // In source order: what a constant spreads is declared above it.
            if let Some(parts) = self.config_parts(value.to_owned(), true) {
                self.axios_configs.insert(name.clone(), parts);
            }
        }
        let mut configs: Vec<AxiosConfig> = self
            .axios_configs
            .iter()
            .map(|(name, parts)| AxiosConfig {
                name: name.clone(),
                parts: parts.clone(),
            })
            .collect();
        configs.sort_by(|a, b| a.name.cmp(&b.name));
        self.analysis.axios.configs = configs;
    }

    /// Whether this use of a constant leaves the object it holds as it is: a
    /// member read, a copy by spreading, the config of a new instance, or an
    /// export. Anything else may write to it, here or through another name.
    fn only_reads(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        let mut at = at;
        loop {
            let node = outline.nodes[at];
            let Some(parent) = outline.parent_node(at) else {
                return false;
            };
            let holder = outline.parent(at);
            let field_is = |field: &str| parent.child_by_field_name(field) == Some(node);
            match parent.kind() {
                "parenthesized_expression"
                | "as_expression"
                | "satisfies_expression"
                | "non_null_expression"
                | "type_assertion" => at = holder,
                "variable_declarator" => return field_is("name"),
                "export_statement" | "export_specifier" | "type_query" => return true,
                "spread_element" => return is_object_spread(at, outline),
                "arguments" => return self.is_creation_config(at, outline),
                "member_expression" | "subscript_expression" => {
                    let is_member = field_is("object");
                    let (mut member, mut parent) = (holder, parent);
                    // `(cfg.baseURL as string) = …`.
                    while let Some(wrapper) = outline
                        .parent_node(member)
                        .filter(|wrapper| unwrap_typescript_value(*wrapper) != *wrapper)
                    {
                        (member, parent) = (outline.parent(member), wrapper);
                    }
                    return is_member
                        && outline.parent_node(member).is_some_and(|user| {
                            let written =
                                |field: &str| user.child_by_field_name(field) == Some(parent);
                            match user.kind() {
                                "assignment_expression"
                                | "augmented_assignment_expression"
                                | "assignment_pattern"
                                | "object_assignment_pattern" => !written("left"),
                                "unary_expression" if is_delete(user) => false,
                                // A method of it may write to `this`.
                                "call_expression" => !written("function"),
                                kind if is_operator(kind) => !is_called(member, outline),
                                "update_expression" | "array_pattern" | "pair_pattern"
                                | "rest_pattern" | "for_in_statement" => false,
                                _ => true,
                            }
                        });
                }
                _ => return false,
            }
        }
    }

    /// Whether a node is an argument of `<library>.create(…)`, which copies
    /// its config.
    fn is_creation_config(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        let arguments = outline.parent(at);
        outline.kinds[arguments] == "arguments"
            && outline
                .parent_node(arguments)
                .and_then(callee_of)
                .and_then(|callee| self.callee_shape(callee))
                .is_some_and(|callee| {
                    matches!(&callee, Callee::Member { object, property }
                        if property == "create" && object.len() == 1
                            && self.bound_to_http_client(&object[0]))
                })
    }

    fn axios_context(
        &self,
        callee: &Callee,
        args: &[Node<'_>],
        call: Node<'_>,
    ) -> Option<crate::model::RequestContext> {
        use crate::model::RequestContext::{AxiosBase, AxiosBaseUnresolved};
        args.first()?;
        if let Some((base, property)) = self.local_instance(callee, call) {
            // Below module scope no write is followed, so only an instance
            // created without a base, and not visibly changed, is read as one.
            let baseless = base.as_deref() == Some("")
                && !self.analysis.axios.library_unsettled
                && !call.has_error()
                && !self.config_sets_base(property, args);
            return (!baseless).then_some(AxiosBaseUnresolved);
        }
        let (name, property) = match callee {
            Callee::Member { object, property } if object.len() == 1 => {
                (&object[0], property.as_str())
            }
            // An instance is called as the library is: `service({ url })`.
            Callee::Identifier { name }
                if self.is_axios_function(callee, call) || self.axios_bases.contains_key(name) =>
            {
                (name, "")
            }
            _ => return None,
        };
        // The library's own requests take its defaults' base, which a write
        // to `axios.defaults` may change (#175), and a call's own config may
        // override, as an instance's does.
        let library;
        let base = match self.axios_bases.get(name) {
            Some(base) => base,
            None if self.bound_to_http_client(name) && !self.is_shadowed(name, call) => {
                library = (!self.analysis.axios.library_unsettled).then(String::new);
                &library
            }
            None => return None,
        };
        if self.is_shadowed(name, call) || call.has_error() || self.config_sets_base(property, args)
        {
            return Some(AxiosBaseUnresolved);
        }
        match base {
            // An instance created with no `baseURL` takes the library's, which
            // a write to `axios.defaults` in this file may have changed.
            Some(path) if path.is_empty() && self.analysis.axios.library_unsettled => {
                Some(AxiosBaseUnresolved)
            }
            Some(path) if path.is_empty() => None,
            Some(path) => Some(AxiosBase(path.clone())),
            None => Some(AxiosBaseUnresolved),
        }
    }

    /// The creation base of an instance held below module scope that `callee`
    /// sends a request on, and the method called on it (`""` when the instance
    /// itself is called): a local `const api = axios.create(…)`, or a class
    /// member `this.http` (#246).
    fn local_instance<'c>(
        &self,
        callee: &'c Callee,
        call: Node<'_>,
    ) -> Option<(Option<String>, &'c str)> {
        // Asked of every call in the file, and only the library makes one.
        if !self.imports_library() {
            return None;
        }
        let this = |object: &[String]| object.first().is_some_and(|first| first == "this");
        let field = |member: &str| {
            let base = self.axios_fields.get(member)?.clone();
            Some((format!("this.{member}"), base))
        };
        let local = |name: &str| match self.local_creation(name, call)? {
            AxiosBinding::Created { base, .. } => Some((name.to_owned(), base)),
            _ => None,
        };
        let ((key, base), property) = match callee {
            Callee::Member { object, property } if object.len() == 2 && this(object) => {
                (field(&object[1])?, property.as_str())
            }
            Callee::Member { object, property } if object.len() == 1 && this(object) => {
                (field(property)?, "")
            }
            Callee::Member { object, property } if object.len() == 1 => {
                (local(&object[0])?, property.as_str())
            }
            Callee::Identifier { name } => (local(name)?, ""),
            Callee::Member { .. } => return None,
        };
        let settled = !self.unsettled_locals.contains(&key);
        Some((base.filter(|_| settled), property))
    }

    /// The creation `name` holds, when the binding in scope at `node` is a
    /// declaration below module scope that creates an instance.
    fn local_creation(&self, name: &str, node: Node<'_>) -> Option<AxiosBinding> {
        let binding = self.scopes.shadowing_binding(name, node, self.source)?;
        let declarator = parent_of(binding).filter(|p| {
            p.kind() == "variable_declarator" && p.child_by_field_name("name") == Some(binding)
        })?;
        self.created(declarator.child_by_field_name("value")?)
    }

    fn extract_import(&mut self, node: Node<'_>) {
        let Some(source_node) = node.child_by_field_name("source") else {
            return; // side-effect-free `import "x"` still has a source; bail on anything else
        };
        let mut import = Import {
            specifier: string_content(source_node, self.source),
            default_name: None,
            namespace_name: None,
            named: Vec::new(),
            type_only: has_keyword_child(node, "type"),
            span: span_of(node, self.source),
        };

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() != "import_clause" {
                continue;
            }
            let mut clause_cursor = child.walk();
            for part in child.named_children(&mut clause_cursor) {
                match part.kind() {
                    "identifier" => import.default_name = Some(self.text(part)),
                    "namespace_import" => {
                        let mut ns_cursor = part.walk();
                        if let Some(name) = part
                            .named_children(&mut ns_cursor)
                            .find(|n| n.kind() == "identifier")
                        {
                            import.namespace_name = Some(self.text(name));
                        }
                    }
                    "named_imports" => {
                        let mut named_cursor = part.walk();
                        for spec in part.named_children(&mut named_cursor) {
                            if spec.kind() != "import_specifier" {
                                continue;
                            }
                            let imported = spec
                                .child_by_field_name("name")
                                .map(|n| self.text(n))
                                .unwrap_or_default();
                            let local = spec.child_by_field_name("alias").map(|n| self.text(n));
                            if !imported.is_empty() {
                                import.named.push(NamedImport { imported, local });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.analysis.imports.push(import);
    }

    // ── Exports ──────────────────────────────────────────────────────

    fn extract_export<'t>(&mut self, node: Node<'t>, next: &mut Vec<Step<'t>>) {
        let is_default = has_keyword_child(node, "default");

        // `export * from "./queries"` and `export { X } from "./m"` — a barrel
        // file. It declares nothing itself and forwards everything, so without
        // recording it an importer of the barrel reaches a dead end. Airflow's
        // generated query layer is exactly this: `openapi-gen/queries/index.ts`
        // is two wildcard re-exports and nothing else.
        //
        // Recorded as an import, because that is what it is from the
        // resolver's point of view: this module binds those names from
        // another. A wildcard uses the namespace binding `*`, the same
        // representation the Python extractor gives `from x import *`.
        if let Some(source) = node.child_by_field_name("source") {
            let specifier = string_content(source, self.source);
            let mut named = Vec::new();
            let mut wildcard = false;
            let mut namespace = None;
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                match child.kind() {
                    "export_clause" => {
                        let mut inner = child.walk();
                        for spec in child.named_children(&mut inner) {
                            if spec.kind() != "export_specifier" {
                                continue;
                            }
                            let Some(name) = spec.child_by_field_name("name") else {
                                continue;
                            };
                            named.push(NamedImport {
                                imported: self.text(name),
                                local: spec.child_by_field_name("alias").map(|a| self.text(a)),
                            });
                        }
                    }
                    "*" => wildcard = true,
                    // `export * as ns from "./m"` exports one name, `ns`,
                    // which is the module: none of its members is exported
                    // by it (#252).
                    "namespace_export" => {
                        namespace = child.named_child(0).map(|name| self.text(name));
                    }
                    _ => {}
                }
            }
            if named.is_empty() && !wildcard && namespace.is_none() {
                // `export * from "./m"` and anything else unrecognised.
                wildcard = true;
            }
            self.analysis.imports.push(Import {
                specifier,
                default_name: None,
                namespace_name: namespace.or_else(|| wildcard.then(|| "*".to_owned())),
                named,
                type_only: has_keyword_child(node, "type"),
                span: span_of(node, self.source),
            });
            return;
        }

        if let Some(declaration) = node.child_by_field_name("declaration") {
            let export = if is_default {
                ExportContext::Default
            } else {
                ExportContext::Exported
            };
            next.push(Step::Visit(declaration, export));
            return;
        }

        // `export default <expression>;`
        if is_default {
            if let Some(value) = node.child_by_field_name("value") {
                match value.kind() {
                    // `export default someName;` marks the earlier declaration.
                    "identifier" => {
                        self.deferred_exports
                            .push(DeferredExport::Default(self.text(value)));
                    }
                    // Anonymous defaults parse as *expressions*, not
                    // declarations; they still deserve a symbol, named
                    // `default` because that is the only name they have.
                    "function_expression" | "generator_function" | "arrow_function" => {
                        self.push_symbol(
                            SymbolKind::Function,
                            "default",
                            has_keyword_child(value, "async"),
                            ExportContext::Default,
                            value,
                        );
                        // The symbol is named `default`, so its body is
                        // enclosed by `default` (T-004).
                        self.scope.push("default".to_owned());
                        next.push(Step::Visit(value, ExportContext::None));
                        next.push(Step::LeaveScope);
                        return;
                    }
                    "class" => {
                        self.push_symbol(
                            SymbolKind::Class,
                            "default",
                            false,
                            ExportContext::Default,
                            value,
                        );
                    }
                    _ => {}
                }
                next.push(Step::Visit(value, ExportContext::None));
            }
            return;
        }

        // `export { a, b as c }` — marks existing module-scope symbols, and
        // gives an aliased one its exported name (#193).
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "export_clause" {
                self.defer_export_clause(child);
            }
        }
    }

    /// Records what each specifier of a local `export { … }` clause exports.
    fn defer_export_clause(&mut self, clause: Node<'_>) {
        let mut cursor = clause.walk();
        for spec in clause.named_children(&mut cursor) {
            if spec.kind() != "export_specifier" {
                continue;
            }
            let Some(name) = spec.child_by_field_name("name") else {
                continue;
            };
            let local = self.text(name);
            let deferred = match spec.child_by_field_name("alias") {
                None => DeferredExport::Named(local),
                Some(alias) => match self.text(alias) {
                    exported if exported == local => DeferredExport::Named(local),
                    exported if exported == "default" => DeferredExport::Default(local),
                    // `export { a as "b-c" }` exports a name no identifier
                    // can spell; nothing here reads it.
                    _ if alias.kind() != "identifier" => continue,
                    exported => DeferredExport::Alias { local, exported },
                },
            };
            self.deferred_exports.push(deferred);
        }
    }

    // ── Symbols ──────────────────────────────────────────────────────

    fn extract_function<'t>(
        &mut self,
        node: Node<'t>,
        kind: SymbolKind,
        export: ExportContext,
        next: &mut Vec<Step<'t>>,
    ) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                if export == ExportContext::Default {
                    "default".to_owned()
                } else {
                    String::new()
                }
            });
        if name.is_empty() {
            next.push(Step::Children(node));
            return;
        }

        if kind == SymbolKind::Function && self.scope.is_empty() {
            if let Some(fact) = self.url_function(node, &name) {
                self.analysis.url_facts.push(fact);
            }
        }
        self.push_symbol(kind, &name, has_keyword_child(node, "async"), export, node);
        self.scope.push(name);
        if let Some(body) = node.child_by_field_name("body") {
            next.push(Step::Visit(body, ExportContext::None));
        }
        next.push(Step::LeaveScope);
    }

    fn extract_class<'t>(
        &mut self,
        node: Node<'t>,
        export: ExportContext,
        next: &mut Vec<Step<'t>>,
    ) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                if export == ExportContext::Default {
                    "default".to_owned()
                } else {
                    String::new()
                }
            });
        if name.is_empty() {
            next.push(Step::Children(node));
            return;
        }

        self.push_symbol(SymbolKind::Class, &name, false, export, node);
        self.scope.push(name);
        if let Some(body) = node.child_by_field_name("body") {
            next.push(Step::Children(body));
        }
        next.push(Step::LeaveScope);
    }

    /// The name a declarator or class field gives a function, when its value
    /// is one.
    ///
    /// `field` is the grammar's name for the bound identifier: `name` on a
    /// variable declarator and a TypeScript class field, `property` on a
    /// JavaScript one. Parentheses and type assertions around the function are
    /// looked through, because `(() => …) as Handler` is still that function.
    /// A function passed to a wrapper call (`debounce(() => …)`) is **not** a
    /// binding of this name: what the wrapper returns is not known here.
    fn function_binding(&self, node: Node<'_>, field: &str) -> Option<String> {
        let name = node.child_by_field_name(field)?;
        if !matches!(
            name.kind(),
            "identifier" | "property_identifier" | "private_property_identifier"
        ) {
            return None;
        }
        function_value(node.child_by_field_name("value")?)?;
        let name = self.text(name);
        (!name.is_empty()).then_some(name)
    }

    fn extract_named_only(&mut self, node: Node<'_>, kind: SymbolKind, export: ExportContext) {
        if let Some(name) = node.child_by_field_name("name") {
            let name = self.text(name);
            self.push_symbol(kind, &name, false, export, node);
        }
    }

    fn extract_variables(&mut self, node: Node<'_>, export: ExportContext) {
        // Module scope only: locals are noise for every downstream consumer.
        if !self.scope.is_empty() {
            return;
        }
        let mut cursor = node.walk();
        for declarator in node.named_children(&mut cursor) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            if let Some(name) = declarator.child_by_field_name("name") {
                if name.kind() == "identifier" {
                    let name = self.text(name);
                    self.push_symbol(SymbolKind::Variable, &name, false, export, declarator);
                    // A `let` or `var` may be reassigned at module load (fourth
                    // review, V-01), and a `const` inside a block or a callback
                    // is not the module's (fifth review, W-05): only a
                    // top-level `const` has a value of its own.
                    if let (Some(symbol), Some(value), true) = (
                        self.analysis.symbols.last_mut(),
                        declarator.child_by_field_name("value"),
                        is_top_level_declarator(declarator),
                    ) {
                        symbol.value_span =
                            Some(span_of(unwrap_typescript_value(value), self.source));
                    }
                }
                // Destructuring patterns are skipped in M01 (documented).
            }
        }
    }

    fn push_symbol(
        &mut self,
        kind: SymbolKind,
        name: &str,
        is_async: bool,
        export: ExportContext,
        node: Node<'_>,
    ) {
        self.analysis.symbols.push(Symbol {
            kind,
            name: name.to_owned(),
            is_async,
            enclosing: self.scope.last().cloned(),
            export: export.status(),
            // TypeScript decorator extraction is not part of M02; the field is
            // shared, and TS fills it when a milestone needs it.
            decorators: Vec::new(),
            // TypeScript class heritage is not extracted yet; the field is
            // shared and TS fills it when a milestone needs it.
            bases: Vec::new(),
            span: span_of(node, self.source),
            value_span: None,
            // Read only from Python `Meta` options so far (issue #161).
            value_bool: None,
            assigned: None,
            other_bases: Vec::new(),
            qualified: String::new(),
            // `names::assign` replaces it where a declaration is around this.
            container: self.unnamed.filter(|_| self.scope.is_empty()),
        });
    }

    // ── Calls ────────────────────────────────────────────────────────

    fn extract_call(&mut self, node: Node<'_>, is_new: bool) {
        let callee_node = if is_new {
            node.child_by_field_name("constructor")
        } else {
            callee_of(node)
        };
        let Some(callee_node) = callee_node else {
            return;
        };
        let Some(callee) = self.callee_shape(callee_node) else {
            // The callee is not a plain identifier or an unbroken property
            // chain — a parenthesised expression, a computed member, a call in
            // the chain. No CallSite is recorded, because naming that callee
            // would be a guess.
            //
            // A request configuration object is different: its URL is stated
            // literally and does not depend on identifying the callee at all.
            // full-stack-fastapi's generated SDK writes every request as
            // `(options?.client ?? client).get({ url: '/api/v1/items/' })`,
            // and refusing the whole call for the sake of the callee's shape
            // discards a fact the source states plainly.
            if !is_new {
                self.observe_http_from_config(callee_node, node);
            }
            return;
        };

        let arguments = node.child_by_field_name("arguments");
        let argument_count = arguments.map_or(0, |a| {
            let mut cursor = a.walk();
            u32::try_from(a.named_children(&mut cursor).count()).unwrap_or(u32::MAX)
        });

        let call = CallSite {
            bound_in_expression: false,
            deferred: false,
            local_binding: self.local_binding(&callee, node),
            callee: callee.clone(),
            is_new,
            argument_count,
            span: request_span(node, (!is_new).then_some(callee_node), self.source),
            enclosing: self.scope.last().cloned(),
        };
        self.analysis.calls.push(call);

        if !is_new {
            let observed = self.analysis.http_calls.len();
            self.observe_http(&callee, arguments, node);
            if self.analysis.http_calls.len() > observed {
                self.record_axios_request(&callee, arguments, node);
                self.record_passed_on(Some(&callee), node);
            }
        }
    }

    /// Notes the module-scope names, and the members of them or of `this`,
    /// that `node` assigns to. A parameter or a local of the same name is
    /// another value.
    fn record_writes(&mut self, node: Node<'_>) {
        let Some(target) = crate::receivers::assigned_target(node) else {
            return;
        };
        let this = match self.this {
            This::Class(this) => Some(this),
            This::Unknown | This::Members(_) => None,
        };
        let hides = |name: &str| self.hides(name, node);
        let reading = Reading::new(
            self.source,
            &hides,
            // The class is the outermost scope, if it is one of the module's.
            this.filter(|this| this.is_static)
                .and_then(|_| self.scope.first().map(String::as_str)),
        );
        if matches!(target.kind(), "member_expression" | "subscript_expression") {
            if let Some(write) = member_write(node, &reading, this) {
                self.assigned.note(&write.path[0]);
                if self.hiding_binding(&write.path[0], node).is_none() {
                    self.analysis.receivers.writes.push(write);
                }
            }
            return;
        }
        let mut names = Vec::new();
        collect_identifiers(target, self.source, &mut names);
        let value = if target.kind() == "identifier" {
            assigned_value(node, &reading)
        } else {
            ValueShape::Unknown
        };
        for name in names {
            self.assigned.note(&name);
            if self.hiding_binding(&name, node).is_none() {
                self.assigned.give(name, value.clone());
            }
        }
    }

    /// Whether `name`, used at `node`, is not the module's own.
    fn hides(&self, name: &str, node: Node<'_>) -> bool {
        !self.module_names.contains(name) || self.hiding_binding(name, node).is_some()
    }

    /// Notes the names a `var` of the module's own gives a value, in the
    /// declaration `node` or as the head of the loop `node`.
    fn record_var(&mut self, node: Node<'_>) {
        let is_loop = node.kind() == "for_in_statement";
        let is_var = if is_loop {
            node.child_by_field_name("kind")
                .is_some_and(|kind| kind.kind() == "var")
        } else {
            node.kind() == "variable_declaration"
        };
        // Asked first: whose the `var` is reads the scopes around it.
        if !is_var {
            return;
        }
        let mut around = self.scopes.parent(node);
        // One in a block may run after a function of the name is declared.
        let in_a_block =
            around.is_some_and(|a| !matches!(a.kind(), "program" | "export_statement"));
        while let Some(ancestor) = around {
            if is_function_like(ancestor.kind())
                || matches!(ancestor.kind(), "generator_function" | "class_static_block")
            {
                return; // the function's own
            }
            around = self.scopes.parent(ancestor);
        }
        let mut names = Vec::new();
        if is_loop {
            if let Some(target) = node.child_by_field_name("left") {
                collect_identifiers(target, self.source, &mut names);
            }
        } else {
            let mut cursor = node.walk();
            for declarator in node.named_children(&mut cursor) {
                if declarator.child_by_field_name("value").is_some() {
                    if let Some(target) = declarator.child_by_field_name("name") {
                        collect_identifiers(target, self.source, &mut names);
                    }
                }
            }
        }
        for name in names {
            if in_a_block || is_loop || self.given_vars.contains(&name) {
                self.assigned.give(name, ValueShape::Unknown);
            } else {
                self.given_vars.insert(name);
            }
        }
    }

    /// The binding between this call and the module that the callee's name,
    /// or the root of its chain, is, when the module binds the name too.
    fn local_binding(&self, callee: &Callee, call: Node<'_>) -> Option<crate::model::Span> {
        let root = match callee {
            Callee::Identifier { name } => name,
            Callee::Member { object, .. } => object.first()?,
        };
        self.hiding_binding(root, call)
    }

    /// Where a name the module's top level binds is bound again between the
    /// module and `node`, if it is.
    fn hiding_binding(&self, name: &str, node: Node<'_>) -> Option<crate::model::Span> {
        if !self.hidden_names.contains(name) {
            return None;
        }
        self.scopes
            .shadowing_binding(name, node, self.source)
            .map(|binding| span_of(binding, self.source))
    }

    /// A plain identifier or unbroken property chain, or `None`.
    fn callee_shape(&self, node: Node<'_>) -> Option<Callee> {
        match node.kind() {
            "identifier" => Some(Callee::Identifier {
                name: self.text(node),
            }),
            "member_expression" => {
                let property = self.text(node.child_by_field_name("property")?);
                let mut object = Vec::new();
                let mut current = node.child_by_field_name("object")?;
                loop {
                    match current.kind() {
                        "identifier" | "this" => {
                            object.push(self.text(current));
                            break;
                        }
                        "member_expression" => {
                            let prop = current.child_by_field_name("property")?;
                            object.push(self.text(prop));
                            current = current.child_by_field_name("object")?;
                        }
                        _ => return None, // computed / call in the chain
                    }
                }
                object.reverse();
                Some(Callee::Member { object, property })
            }
            _ => None,
        }
    }

    // ── HTTP observations ────────────────────────────────────────────

    fn observe_http(&mut self, callee: &Callee, arguments: Option<Node<'_>>, call_node: Node<'_>) {
        let Some(args) = arguments else { return };
        let mut cursor = args.walk();
        let arg_nodes: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        let Some(first) = arg_nodes.first().copied() else {
            return;
        };

        // A request described by a configuration object rather than by
        // positional arguments. Generated clients overwhelmingly write this
        // shape, and M07 measured the cost of not reading it: of 1,458
        // HttpCall edges across seven repositories only twelve had a
        // TypeScript client, because every generated SDK in the corpus hides
        // its URL in an options object.
        //
        //     __request(OpenAPI, { method: 'POST', url: '/api/v2/pools' })
        //     (options.client ?? client).post({ url: '/api/v1/items/' })
        //     SupersetClient.get({ endpoint: '/api/v1/chart/' })
        //
        // The evidence is the literal URL and that the function it is given to
        // sends requests, which `sender` decides: no generator or client
        // library has to be recognised.
        let axios_context = self.axios_context(callee, &arg_nodes, call_node);
        let property = match callee {
            Callee::Member { property, .. } => Some(property.as_str()),
            Callee::Identifier { .. } => None,
        };
        let global_fetch = self.is_global_fetch(callee, call_node);
        let library_fetch = !global_fetch && self.is_library_fetch(callee, call_node);
        let positional_client =
            global_fetch || library_fetch || self.is_axios_function(callee, call_node);
        let configs = self.config_arguments(property, positional_client, &arg_nodes);
        let known = self.is_known_client(callee, call_node);
        if let Some((url, stated, url_node, config)) = self.request_config(configs, known) {
            let sender = self.sender(Some(callee), call_node, config, stated);
            if sender == Sender::Not {
                return;
            }
            self.note_url_shadows(url_node);
            self.note_url_value(url_node, call_node, false);
            let span = request_location(call_node, self.source);
            if config != first {
                self.analysis.handed_on.described_second.push(span);
            }
            self.analysis.http_calls.push(HttpCallObservation {
                request_context: axios_context.or(sender.context()),
                callee: callee.to_string(),
                method_hint: config_method(stated, property),
                url,
                enclosing: self.scope.last().cloned(),
                caller: None,
                span,
            });
            return;
        }

        let (is_http, method_hint) = match callee {
            // The global `fetch(url, init)`, and axios called as a function:
            // `axios(url, config)` is one of its documented signatures, under
            // whatever name it was imported (T-006). The method is the
            // literal `method` of the second argument, or not stated.
            // By binding only: a local function or parameter that happens to
            // be called `axios` is not the library (review R-11), and one
            // called `fetch` is not the Fetch API (#177). One imported from a
            // Fetch API library is, though not the global (no GET default).
            _ if global_fetch || library_fetch => (
                true,
                arg_nodes.get(1).and_then(|n| {
                    self.literal_method_property(*n, HttpMethodHint::from_fetch_name)
                }),
            ),
            // An instance handed a config that came from elsewhere,
            // `const request = config => service(config)`, states no request.
            Callee::Identifier { name } if self.is_axios_function(callee, call_node) => (
                self.bound_to_http_client(name) || self.may_show_url(first, 0),
                arg_nodes
                    .get(1)
                    .and_then(|n| self.literal_method_property(*n, HttpMethodHint::from_name)),
            ),
            Callee::Member { object, property } => {
                let Some(verb) = HttpMethodHint::from_name(property) else {
                    return;
                };
                let known_client = object.len() == 1 && self.is_client_name(&object[0], call_node);
                if self.is_given_handlers(callee, &arg_nodes, known_client, call_node) {
                    return;
                }
                // `http.get('/api/orders', resolver)` of a mock library answers
                // requests, whatever its object is named (#300).
                if !(known_client || self.looks_like_path(first)) || self.stands_in(call_node) {
                    return;
                }
                (true, Some(verb))
            }
            Callee::Identifier { .. } => return,
        };
        if !is_http {
            return;
        }

        if let Some(fact) = self.enum_argument(first, call_node) {
            self.analysis.url_facts.push(fact);
        }
        self.note_url_shadows(first);
        let url = match first.kind() {
            "string" => UrlObservation::Literal {
                value: string_content(first, self.source),
            },
            "template_string" => UrlObservation::Template {
                parts: template_parts(first, self.source),
            },
            _ => UrlObservation::Dynamic {
                source: self.text(first),
            },
        };

        let request_context = self.positional_url(global_fetch, &arg_nodes, call_node);
        self.analysis.http_calls.push(HttpCallObservation {
            request_context: request_context.or(axios_context),
            callee: callee.to_string(),
            method_hint,
            url,
            enclosing: self.scope.last().cloned(),
            caller: None,
            span: request_location(call_node, self.source),
        });
    }

    /// Whether a call written like a request, `app.get('/path', …)`, hands over
    /// functions that answer one.
    ///
    /// Express and Hono register a route by passing handlers, and the syntax is
    /// identical to a client call:
    ///
    /// ```text
    /// app.get('/_health', (c) => c.json({ok: true}))
    /// app.get('/_metrics', getMetrics)
    /// app.get('/_health', buildGetHealth(services))
    /// app.get('/x', requireAuth, handleX)
    /// ```
    ///
    /// Every argument after the path is a handler; none is a request option. A
    /// request passes options — an object, a string, a number — or nothing at
    /// all.
    ///
    /// The rule applies only to a receiver that is *not* a known HTTP client,
    /// because Node's own `http.get(url, callback)` passes a function and is a
    /// real request. That receiver check, not the argument shape alone, is what
    /// keeps this contextual. In a file that imports a mock library the name
    /// `http` does not make it one when it is given a function: the mock's may
    /// reach the file through a module of the project's (#300).
    fn is_given_handlers(
        &self,
        callee: &Callee,
        args: &[Node<'_>],
        known_client: bool,
        call: Node<'_>,
    ) -> bool {
        args.len() > 1
            && args.iter().skip(1).all(is_handler_argument)
            && (!known_client
                || (self.imports_a_mock(&senders::MOCK_PACKAGES)
                    && !self.is_an_instance(callee, call)
                    && !self.is_node_http(callee)
                    && args.iter().skip(1).all(|given| self.is_a_function(*given))))
    }

    /// Whether a request's own config may set its base: a `baseURL` in it, or
    /// a key this reading cannot name. The config is the first argument when
    /// it is an object, else the one after the URL (and data).
    fn config_sets_base(&self, property: &str, args: &[Node<'_>]) -> bool {
        let index = if matches!(property, "put" | "post" | "patch") {
            2
        } else {
            1
        };
        let config = match args.first() {
            Some(first) if first.kind() == "object" => Some(first),
            _ => args.get(index),
        };
        config.is_some_and(|c| {
            self.config_base(*c).as_deref() != Some("")
                || self.literal_property(*c, &["baseURL"]).is_some()
        })
    }

    /// Records the module-scope binding a request goes through, for the
    /// resolver to decide its base across modules (#175).
    fn record_axios_request(
        &mut self,
        callee: &Callee,
        arguments: Option<Node<'_>>,
        call: Node<'_>,
    ) {
        // An instance held below module scope and created without a base
        // takes the library's, whatever its name is elsewhere in the file.
        if self
            .local_instance(callee, call)
            .is_some_and(|(base, _)| base.as_deref() == Some(""))
        {
            self.record_baseless_request(call);
            return;
        }
        let args: Vec<_> = arguments.map_or_else(Vec::new, |a| {
            let mut cursor = a.walk();
            a.named_children(&mut cursor)
                .filter(|n| n.kind() != "comment")
                .collect()
        });
        for target in self.request_targets(callee, call) {
            self.record_request_on(target, callee, &args, call);
        }
    }

    /// Records one binding a request goes through.
    fn record_request_on(
        &mut self,
        target: Target,
        callee: &Callee,
        args: &[Node<'_>],
        call: Node<'_>,
    ) {
        // An instance takes its config, or a URL, first: a call that passes
        // something else first (`__request(OpenAPI, { url })`) is one on an
        // instance only if its callee turns out to be one (#246). A verb of a
        // module, `ns.get(url)`, was observed for the URL it is given.
        let property = target.path.last().map_or("", String::as_str);
        let itself = match target.path.as_slice() {
            _ if target.through => false,
            [] => !target.made,
            [member] => {
                self.is_module_object(&target.receiver)
                    && !matches!(
                        member.as_str(),
                        "get" | "delete" | "head" | "options" | "post" | "put" | "patch"
                    )
            }
            _ => false,
        };
        let indirect = target.given
            || itself
                && !self.is_axios_function(callee, call)
                && args.first().is_none_or(|first| first.kind() != "object");
        let library_base = target.path.len() <= 1
            && !target.made
            && (self.bound_to_http_client(&target.receiver)
                || self
                    .axios_bases
                    .get(&target.receiver)
                    .is_some_and(|base| base.as_deref() == Some("")));
        let config_base = indirect
            // Were the maker an instance, this is not a request on it.
            || target.made
            // The base another file states is composed on well-formed code only.
            || (call.has_error() && self.axios_pending.contains_key(&target.receiver))
            || self.config_sets_base(property, args);
        self.analysis.axios.requests.push(AxiosRequest {
            span: request_location(call, self.source),
            receiver: target.receiver,
            path: target.path,
            library_base,
            config_base,
            made: target.made,
            through: target.through,
            indirect,
        });
    }

    /// The module-scope bindings a call goes through, and what of each is
    /// called. One, unless it is on a local or a class's field.
    fn request_targets(&mut self, callee: &Callee, call: Node<'_>) -> Vec<Target> {
        let (root, members, property) = match callee {
            Callee::Identifier { name } => (name, &[][..], None),
            Callee::Member { object, property } => match object.split_first() {
                Some((root, members)) => (root, members, Some(property)),
                None => return Vec::new(),
            },
        };
        let callee_path: Vec<String> = members.iter().chain(property).cloned().collect();
        if root == "this" {
            return callee_path
                .split_first()
                .map_or_else(Vec::new, |(field, rest)| {
                    self.field_targets(field, Some(rest))
                });
        }
        if self.is_shadowed(root, call) {
            if let Some((specifier, path)) = self.loaded_local(root, call) {
                return vec![self.loaded_target(specifier, path, callee_path)];
            }
            // `const api = useApi()` in a function holds what the function
            // called returns, so that is what is followed.
            return self.behind_callee(call, &[]);
        }
        // `axios.CancelToken.source()` is no request on an instance.
        if self.bound_to_http_client(root) && !members.is_empty() {
            return Vec::new();
        }
        vec![Target {
            receiver: root.clone(),
            path: callee_path,
            made: false,
            through: false,
            given: false,
        }]
    }

    /// The bindings behind the callee of `call`, whatever its shape.
    fn behind_callee(&self, call: Node<'_>, called: &[String]) -> Vec<Target> {
        callee_of(call).map_or_else(Vec::new, |function| self.targets_behind(function, called))
    }

    /// Whether `name` is all of a module, and not the library's own.
    fn is_module_object(&self, name: &str) -> bool {
        !self.bound_to_http_client(name) && self.is_namespace(name)
    }

    /// The target of a call on what a module loaded in place exports.
    fn loaded_target(
        &mut self,
        specifier: String,
        mut path: Vec<String>,
        mut called: Vec<String>,
    ) -> Target {
        // `m.default({ url })`: a member of the module is called. Any other
        // call is of a method of what was read from it.
        let read = if path.is_empty() && called.len() == 1 {
            1
        } else {
            called.len().saturating_sub(1)
        };
        path.extend(called.drain(..read));
        Target {
            receiver: self.loaded_name(specifier, path),
            path: called,
            made: false,
            through: false,
            given: false,
        }
    }

    /// Records the instance the call just observed may only build a config
    /// for: `service(Object.assign({ url }, options))`, in place or through a
    /// local (#246). What the config finally holds is not known, so a request
    /// on an instance is never composed.
    fn record_passed_on(&mut self, callee: Option<&Callee>, call: Node<'_>) {
        // `Object.assign` sends nothing itself; any other function may.
        let assigns = matches!(callee, Some(Callee::Member { object, property })
            if property == "assign" && object.len() == 1 && object[0] == "Object"
                && !self.is_shadowed("Object", call));
        let first = call
            .child_by_field_name("arguments")
            .and_then(|arguments| arguments.named_child(0));
        if first.is_some_and(|first| matches!(first.kind(), "string" | "template_string")) {
            // Sent as it is written: not a config.
            return;
        }
        for outer in self.passed_to(call) {
            let Some(callee) = callee_of(outer).and_then(|function| self.asserted_callee(function))
            else {
                continue;
            };
            if self.local_instance(&callee, outer).is_some() {
                if let Some(observed) = self.analysis.http_calls.last_mut() {
                    observed.request_context =
                        Some(crate::model::RequestContext::AxiosBaseUnresolved);
                }
                continue;
            }
            for target in self.request_targets(&callee, outer) {
                self.analysis.axios.requests.push(AxiosRequest {
                    span: request_location(call, self.source),
                    receiver: target.receiver,
                    path: target.path,
                    library_base: false,
                    config_base: true,
                    made: target.made,
                    through: target.through,
                    indirect: target.given || !assigns,
                });
            }
        }
    }

    /// The module-scope function `value` is a call of, by name.
    fn called_function(&self, value: Node<'_>) -> Option<String> {
        let made = unwrap_typescript_value(value);
        if made.kind() != "call_expression" {
            return None;
        }
        match self.callee_shape(callee_of(made)?)? {
            Callee::Identifier { name } if !self.is_shadowed(&name, made) => Some(name),
            _ => None,
        }
    }

    /// Records a request on an instance no module-scope name holds, created
    /// without a base: it takes the library's, which any module may set.
    fn record_baseless_request(&mut self, call: Node<'_>) {
        self.analysis.axios.requests.push(AxiosRequest {
            span: request_location(call, self.source),
            // Never a module-scope binding, so nothing else is followed.
            receiver: "this".to_owned(),
            path: Vec::new(),
            library_base: true,
            config_base: false,
            made: false,
            through: false,
            indirect: false,
        });
    }

    /// Notes each name the URL expression reads that a binding between the
    /// request and the module shadows (#172).
    ///
    /// The resolver reads a URL's identifiers as module constants. In
    /// `` function load() { const BASE = '/public'; return fetch(`${BASE}/x`); } ``
    /// the `BASE` read is the function's, and resolving it with a module-level
    /// `BASE` of another value links the request to the wrong route.
    fn note_url_shadows(&mut self, url: Node<'_>) {
        let mut stack = vec![url];
        while let Some(node) = stack.pop() {
            if node.kind() == "identifier" {
                let name = self.text(node);
                if let Some(binding) = self.scopes.shadowing_binding(&name, node, self.source) {
                    self.url_shadows.push((name, span_of(binding, self.source)));
                }
                continue;
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
    }

    /// `resolve: { alias: { openapi: "/openapi-gen" } }` in a build config.
    ///
    /// Read only under a `resolve` property, so an unrelated object with a key
    /// called `alias` — a database column mapping, a CLI flag table — cannot
    /// be mistaken for module resolution. Only string values are taken;
    /// anything computed is not a fact this can read.
    fn extract_module_aliases(&mut self, pair: Node<'_>) {
        let Some(key) = pair.child_by_field_name("key") else {
            return;
        };
        let key_name = match key.kind() {
            "property_identifier" => self.text(key),
            "string" => string_content(key, self.source),
            _ => return,
        };
        if key_name != "resolve" {
            return;
        }
        let Some(resolve_object) = pair.child_by_field_name("value") else {
            return;
        };
        if resolve_object.kind() != "object" {
            return;
        }
        let Some(alias_object) = self.literal_property(resolve_object, &["alias"]) else {
            return;
        };
        if alias_object.kind() != "object" {
            return;
        }

        let mut cursor = alias_object.walk();
        for entry in alias_object.named_children(&mut cursor) {
            if entry.kind() != "pair" {
                continue;
            }
            let (Some(name), Some(value)) = (
                entry.child_by_field_name("key"),
                entry.child_by_field_name("value"),
            ) else {
                continue;
            };
            let alias = match name.kind() {
                "property_identifier" => self.text(name),
                "string" => string_content(name, self.source),
                _ => continue,
            };
            if value.kind() != "string" {
                continue;
            }
            self.analysis.module_aliases.push(ModuleAlias {
                alias,
                target: string_content(value, self.source),
                span: span_of(entry, self.source),
            });
        }
    }

    /// Records a configuration-object request whose callee could not be named.
    ///
    /// The callee is recorded as the invoked property when there is one, so
    /// the observation still says what was called, and never as raw source.
    fn observe_http_from_config(&mut self, callee_node: Node<'_>, call_node: Node<'_>) {
        let Some(arguments) = call_node.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = arguments.walk();
        let arg_nodes: Vec<_> = arguments
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        let property = callee_node
            .child_by_field_name("property")
            .map(|p| self.text(p));
        let configs = self.config_arguments(property.as_deref(), false, &arg_nodes);
        let Some((url, stated, url_node, config)) = self.request_config(configs, false) else {
            return;
        };
        // `(service as any)({ url })` is still a request on `service`, and
        // `axios.create(…)({ url })` one on the instance just made (#246).
        let through = self.asserted_callee(callee_node);
        let sender = self.sender(through.as_ref(), call_node, config, stated);
        if sender == Sender::Not {
            return;
        }
        self.note_url_shadows(url_node);
        self.note_url_value(url_node, call_node, false);
        let method = config_method(stated, property.as_deref());
        let callee = property.unwrap_or_else(|| "(unnamed)".to_owned());
        let mut request_context = None;
        if let Some(through) = &through {
            request_context = self.axios_context(through, &arg_nodes, call_node);
            self.record_axios_request(through, Some(arguments), call_node);
        } else if let Some((specifier, mut path)) = self.loaded(callee_node) {
            // `require('./http').default({ url })`.
            let property = path.pop();
            let target = self.loaded_target(specifier, path, property.into_iter().collect());
            self.analysis.axios.requests.push(AxiosRequest {
                span: request_location(call_node, self.source),
                receiver: target.receiver,
                path: target.path,
                library_base: false,
                config_base: true,
                made: target.made,
                through: false,
                indirect: false,
            });
        } else if let Some(created_without) = self.creates_baseless_instance(callee_node) {
            let baseless = created_without
                && !self.analysis.axios.library_unsettled
                && !self.config_sets_base("", &arg_nodes);
            if baseless {
                self.record_baseless_request(call_node);
            } else {
                request_context = Some(crate::model::RequestContext::AxiosBaseUnresolved);
            }
        } else {
            // `Api.getInstance().request({ url })`.
            for target in self.behind_callee(call_node, &[]) {
                let callee = Callee::Identifier {
                    name: "(unnamed)".to_owned(),
                };
                self.record_request_on(target, &callee, &arg_nodes, call_node);
            }
        }
        self.analysis.http_calls.push(HttpCallObservation {
            request_context: request_context.or(sender.context()),
            callee,
            method_hint: method,
            url,
            enclosing: self.scope.last().cloned(),
            caller: None,
            span: request_location(call_node, self.source),
        });
        self.record_passed_on(through.as_ref(), call_node);
    }

    /// The callee under parentheses and type assertions: `(service as any)`,
    /// `(service as any).request`. `None` when there is still no name to read.
    fn asserted_callee(&self, node: Node<'_>) -> Option<Callee> {
        let node = unwrap_typescript_value(node);
        if node.kind() != "member_expression" {
            return self.callee_shape(node);
        }
        let property = self.text(node.child_by_field_name("property")?);
        let object = unwrap_typescript_value(node.child_by_field_name("object")?);
        let object = if object.kind() == "this" {
            vec!["this".to_owned()]
        } else {
            match self.callee_shape(object)? {
                Callee::Identifier { name } => vec![name],
                Callee::Member {
                    mut object,
                    property,
                } => {
                    object.push(property);
                    object
                }
            }
        };
        Some(Callee::Member { object, property })
    }

    /// Whether the instance created in the callee itself,
    /// `axios.create({ baseURL })({ url })`, provably has no base; `None` when
    /// the callee creates none.
    fn creates_baseless_instance(&self, callee: Node<'_>) -> Option<bool> {
        let callee = unwrap_typescript_value(callee);
        let made = if callee.kind() == "member_expression" {
            callee.child_by_field_name("object")?
        } else {
            callee
        };
        match self.created(made)? {
            AxiosBinding::Created { base, .. } => Some(base.as_deref() == Some("")),
            _ => None,
        }
    }

    /// A request configuration object among a call's arguments.
    ///
    /// Returns the URL and, when the object states one literally, the method,
    /// with the nodes of the URL and of the object.
    ///
    /// # What this deliberately will not read
    ///
    /// Only `url` and `endpoint` are accepted as the URL key. `path` is not:
    /// React Router, Vue Router and every routing table in the corpus write
    /// `{ path: "/orders", element: … }`, and reading those would turn a
    /// frontend's own route table into outbound HTTP calls — a false positive
    /// class larger than the true positives this exists to find.
    ///
    /// The value must be a literal or template whose text begins a URL path,
    /// which is the same discriminating evidence the positional forms use.
    ///
    /// `arguments` are only those [`Self::config_arguments`] allows: a request
    /// body is not a configuration object, whatever keys it has (#173).
    fn request_config<'t>(
        &self,
        arguments: &[Node<'t>],
        known: bool,
    ) -> Option<(UrlObservation, StatedMethod, Node<'t>, Node<'t>)> {
        for argument in arguments {
            if argument.kind() != "object" {
                continue;
            }
            let url_node = self.literal_property(*argument, &["url", "endpoint"])?;
            let is_text = matches!(url_node.kind(), "string" | "template_string")
                && self.slice(url_node).len() > 2;
            if !(self.looks_like_path(url_node) || (known && is_text)) {
                continue;
            }
            let url = match url_node.kind() {
                "string" => UrlObservation::Literal {
                    value: string_content(url_node, self.source),
                },
                _ => UrlObservation::Template {
                    parts: template_parts(url_node, self.source),
                },
            };
            return Some((
                url,
                self.effective_method(*argument, HttpMethodHint::from_name),
                url_node,
                *argument,
            ));
        }
        None
    }

    /// Whether a request on `callee` is one whatever its URL looks like, as a
    /// call with the URL first is: `api.request({ url: 'orders' })` (#343).
    fn is_known_client(&self, callee: &Callee, call: Node<'_>) -> bool {
        match callee {
            Callee::Identifier { .. } => self.is_axios_function(callee, call),
            Callee::Member { object, property } => {
                object.len() == 1
                    && (property == "request" || HttpMethodHint::from_name(property).is_some())
                    && self.is_client_name(&object[0], call)
            }
        }
    }

    fn is_client_name(&self, name: &str, call: Node<'_>) -> bool {
        self.axios_bases.contains_key(name)
            || HTTP_CLIENT_OBJECTS.contains(&name)
            || (self.bound_to_http_client(name) && !self.is_shadowed(name, call))
    }

    /// Is this axios called as a function, `axios(url, config)`, by binding
    /// and not shadowed? Like `fetch(url, init)`, its URL is positional. An
    /// instance this file binds is the same function with a base of its own
    /// (#246).
    fn is_axios_function(&self, callee: &Callee, call_node: Node<'_>) -> bool {
        matches!(callee, Callee::Identifier { name }
            if (self.bound_to_http_client(name) || self.axios_bases.contains_key(name))
                && !self.is_shadowed(name, call_node))
    }

    /// Whether an instance's first argument may be a URL the source shows: it
    /// has text of its own, or is a constant or an import that may have. A
    /// parameter, a member of one, or what a call returns shows none.
    fn may_show_url(&self, argument: Node<'_>, depth: usize) -> bool {
        const MAX_NAMES: usize = 4;
        let node = unwrap_typescript_value(argument);
        match node.kind() {
            "string" | "template_string" => true,
            "identifier" | "shorthand_property_identifier" if depth < MAX_NAMES => {
                let name = self.slice(node);
                let Some(binding) = self.scopes.shadowing_binding(name, node, self.source) else {
                    return true;
                };
                parent_of(binding)
                    .filter(|holder| {
                        holder.kind() == "variable_declarator"
                            && holder.child_by_field_name("name") == Some(binding)
                    })
                    .and_then(|holder| holder.child_by_field_name("value"))
                    .is_some_and(|value| self.may_show_url(value, depth + 1))
            }
            "member_expression" | "subscript_expression" => {
                let mut root = node;
                while let Some(object) = root.child_by_field_name("object") {
                    root = unwrap_typescript_value(object);
                }
                root.kind() == "identifier" && !self.is_shadowed(self.slice(root), root)
            }
            "binary_expression" => ["left", "right"].iter().any(|side| {
                node.child_by_field_name(side)
                    .is_some_and(|side| self.may_show_url(side, depth))
            }),
            "ternary_expression" => ["consequence", "alternative"].iter().any(|branch| {
                node.child_by_field_name(branch)
                    .is_some_and(|branch| self.may_show_url(branch, depth))
            }),
            "await_expression" => node
                .named_child(0)
                .is_some_and(|value| self.may_show_url(value, depth)),
            // `const c = { url: '/orders' }; service(c)`.
            "object" => {
                let mut cursor = node.walk();
                node.named_children(&mut cursor).any(|entry| {
                    let url = match entry.kind() {
                        "pair" => entry
                            .child_by_field_name("key")
                            .filter(|key| self.slice(*key).trim_matches(['"', '\'']) == "url")
                            .and_then(|_| entry.child_by_field_name("value")),
                        "shorthand_property_identifier" => {
                            Some(entry).filter(|name| self.slice(*name) == "url")
                        }
                        _ => None,
                    };
                    url.is_some_and(|url| self.may_show_url(url, depth))
                })
            }
            // `withParams('/orders', page)`, `'/orders/'.concat(id)`.
            "call_expression" | "new_expression" => {
                let shows = |node: Node<'_>| matches!(node.kind(), "string" | "template_string");
                let on_text = callee_of(node)
                    .and_then(|function| function.child_by_field_name("object"))
                    .is_some_and(shows);
                on_text
                    || node.child_by_field_name("arguments").is_some_and(|given| {
                        let mut cursor = given.walk();
                        given.named_children(&mut cursor).any(shows)
                    })
            }
            _ => false,
        }
    }

    /// The arguments that may be a request configuration object (#173).
    ///
    /// `axios.post(url, data, config)` sends `data` as the body: a `url` or
    /// `method` key in it is a body field, and reading it as the request's
    /// produced an exact edge to a route the call never reaches. And a URL
    /// passed positionally is the request's URL whatever it is: axios merges
    /// `{method, url}` from the call over the config, and a `fetch` init has
    /// no `url` at all. So:
    ///
    /// - A config-first call — `axios({url})`, `client.get({url})` — is read
    ///   as before.
    /// - A call with a positional first argument — a verb call such as
    ///   `axios.post(url, …)`, `fetch(url, init)` or `axios(url, config)` —
    ///   reads no object for its URL; the positional forms record it.
    /// - Any other callee is read as before, unless its first argument is a
    ///   path literal: `__request(OpenAPI, {url})` passes its client first.
    fn config_arguments<'a, 't>(
        &self,
        property: Option<&str>,
        positional_client: bool,
        arguments: &'a [Node<'t>],
    ) -> &'a [Node<'t>] {
        let Some(first) = arguments.first() else {
            return arguments;
        };
        if first.kind() == "object" {
            return arguments;
        }
        if positional_client
            || property.and_then(HttpMethodHint::from_name).is_some()
            || self.looks_like_path(*first)
        {
            return &[];
        }
        arguments
    }

    /// The `method` an object literal finally holds, as JavaScript evaluates
    /// it: the last property wins (#174).
    ///
    /// `{method: 'POST', ...override}` sends whatever `override.method` is,
    /// and that is not decided here, so a stated method followed by anything
    /// that may replace it — a spread, a computed key, a non-literal value —
    /// is [`StatedMethod::Undecided`] rather than the first literal. A later
    /// literal decides it again. A spread with no method stated before it
    /// leaves the method unstated, as it always has; the callers already
    /// treat a spread as ruling nothing out. A computed key is different: it
    /// is written in this object and may itself be `method`, so it leaves the
    /// method undecided wherever it appears.
    ///
    /// `read` is how the client reads a method's name.
    fn effective_method(
        &self,
        object: Node<'_>,
        read: fn(&str) -> Option<HttpMethodHint>,
    ) -> StatedMethod {
        let mut stated = StatedMethod::Absent;
        let mut cursor = object.walk();
        for member in object.named_children(&mut cursor) {
            let key = match member.kind() {
                "pair" => member.child_by_field_name("key"),
                "method_definition" => member.child_by_field_name("name"),
                "shorthand_property_identifier" => Some(member),
                "spread_element" => None,
                _ => continue,
            };
            let names_method = key.map(|k| match k.kind() {
                "property_identifier" | "shorthand_property_identifier" => {
                    Some(self.text(k) == "method")
                }
                "string" => Some(string_content(k, self.source) == "method"),
                "computed_property_name" => {
                    let mut inner = k.walk();
                    let expression = k.named_children(&mut inner).next();
                    expression
                        .filter(|e| e.kind() == "string")
                        .map(|e| string_content(e, self.source) == "method")
                }
                _ => Some(false),
            });
            match names_method {
                // Certainly not `method`.
                Some(Some(false)) => {}
                // Certainly `method`: a literal value decides it.
                Some(Some(true)) => {
                    let value = (member.kind() == "pair")
                        .then(|| member.child_by_field_name("value"))
                        .flatten()
                        .filter(|v| v.kind() == "string");
                    stated = value
                        .and_then(|v| read(&string_content(v, self.source)))
                        .map_or(StatedMethod::Undecided, StatedMethod::Effective);
                }
                // A computed key may itself be `method`.
                Some(None) => stated = StatedMethod::Undecided,
                // A spread may replace a stated method.
                None => {
                    if stated != StatedMethod::Absent {
                        stated = StatedMethod::Undecided;
                    }
                }
            }
        }
        stated
    }

    /// The value node of the first of `keys` this object states.
    fn literal_property<'t>(&self, object: Node<'t>, keys: &[&str]) -> Option<Node<'t>> {
        let mut cursor = object.walk();
        for pair in object.named_children(&mut cursor) {
            if pair.kind() != "pair" {
                continue;
            }
            let Some(key) = pair.child_by_field_name("key") else {
                continue;
            };
            let name = match key.kind() {
                "property_identifier" => self.text(key),
                "string" => string_content(key, self.source),
                _ => continue,
            };
            if keys.contains(&name.as_str()) {
                return pair.child_by_field_name("value");
            }
        }
        None
    }

    /// Is this callee the global Fetch API?
    ///
    /// A bare `fetch` is, unless a binding named `fetch` is in scope at the
    /// call: one at module level (a declaration, or an import whose local
    /// name is `fetch`) or one between the call and the module (a parameter,
    /// a local, a nested function). A shadowed `fetch` is whatever the file
    /// made it — a string helper in #177 — and observing it as a request
    /// produced an edge to a route it never calls.
    ///
    /// `window.fetch`, `globalThis.fetch` and `self.fetch` name the same
    /// global (#215), whatever a local `fetch` is, unless the receiver itself
    /// is rebound: `const self = this` makes `self.fetch` a method call.
    fn is_global_fetch(&self, callee: &Callee, call_node: Node<'_>) -> bool {
        match callee {
            Callee::Identifier { name } => {
                name == "fetch" && !self.local_fetch && !self.is_shadowed(name, call_node)
            }
            Callee::Member { object, property } => {
                property == "fetch"
                    && object.len() == 1
                    && GLOBAL_OBJECTS.contains(&object[0].as_str())
                    && !self.bound_global_objects.contains(&object[0].as_str())
                    && !self.is_shadowed(&object[0], call_node)
            }
        }
    }

    /// Is this a bare `fetch(…)` whose binding is a Fetch API library's
    /// ([`binds_fetch_library`]) and not shadowed again nearer the call?
    ///
    /// Observed, so a server-side or polyfilled `fetch` keeps the edges it
    /// had before #177, but without the GET default: a parameter or local
    /// declaration named `fetch` is still refused, since nothing in the file
    /// says it sends a request.
    fn is_library_fetch(&self, callee: &Callee, call_node: Node<'_>) -> bool {
        matches!(callee, Callee::Identifier { name } if name == "fetch")
            && self.library_fetch
            && !self.is_shadowed("fetch", call_node)
    }

    /// Is `name` bound, by an import earlier in this file, to the default or
    /// namespace export of an HTTP-client module? (R7-C1: by binding, not by name.)
    fn bound_to_http_client(&self, name: &str) -> bool {
        self.analysis.imports.iter().any(|import| {
            !import.type_only
                && HTTP_CLIENT_MODULES.contains(&import.specifier.as_str())
                && (import.default_name.as_deref() == Some(name)
                    || import.namespace_name.as_deref() == Some(name)
                    || import
                        .named
                        .iter()
                        .any(|n| n.imported == "default" && n.local.as_deref() == Some(name)))
        })
    }

    /// Does this argument syntactically look like a URL path?
    fn looks_like_path(&self, node: Node<'_>) -> bool {
        let head = match node.kind() {
            "string" => string_content(node, self.source),
            "template_string" => match template_parts(node, self.source).first() {
                Some(TemplatePart::Text { value }) => value.clone(),
                _ => return false,
            },
            _ => return false,
        };
        head.starts_with('/') || head.starts_with("http://") || head.starts_with("https://")
    }

    /// Only a plain object whose keys rule out a method override.
    fn plain_options_without_method(&self, node: Node<'_>) -> bool {
        if node.kind() != "object" {
            return false;
        }
        let mut cursor = node.walk();
        node.named_children(&mut cursor).all(|pair| {
            if pair.kind() == "comment" {
                return true;
            }
            pair.kind() == "pair"
                && pair.child_by_field_name("key").is_some_and(|k| {
                    k.kind() == "property_identifier"
                        && !matches!(self.text(k).as_str(), "method" | "__proto__")
                })
        })
    }

    /// The effective literal `method` of an options object, or `None` when
    /// it states none or one that cannot be decided (#174): unknown stays
    /// unknown.
    fn literal_method_property(
        &self,
        node: Node<'_>,
        read: fn(&str) -> Option<HttpMethodHint>,
    ) -> Option<HttpMethodHint> {
        if node.kind() != "object" {
            return None;
        }
        match self.effective_method(node, read) {
            StatedMethod::Effective(method) => Some(method),
            StatedMethod::Absent | StatedMethod::Undecided => None,
        }
    }

    // ── Concatenation ────────────────────────────────────────────────

    /// Flattens a `+` chain; records it if any operand is a string literal.
    /// Returns whether a fact was recorded.
    fn extract_concatenation(&mut self, node: Node<'_>) -> bool {
        if !is_plus_expression(node, self.source) {
            return false;
        }
        let mut parts = Vec::new();
        let mut has_string = false;
        self.flatten_concat(node, &mut parts, &mut has_string);
        if !has_string {
            return false;
        }
        self.analysis.strings.push(StringFact::Concatenation {
            parts,
            span: span_of(node, self.source),
        });
        true
    }

    /// The operands of a `+` chain, left to right.
    ///
    /// A chain nests as deeply as it is long, so this keeps its own stack for
    /// the same reason [`Walker::walk`] does: the right operand is pushed
    /// first so the left one is taken first.
    fn flatten_concat(&self, node: Node<'_>, parts: &mut Vec<ConcatPart>, has_string: &mut bool) {
        let mut pending = vec![node];
        while let Some(node) = pending.pop() {
            if is_plus_expression(node, self.source) {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    pending.push(right);
                    pending.push(left);
                    continue;
                }
            }
            match node.kind() {
                "string" => {
                    *has_string = true;
                    parts.push(ConcatPart::Literal {
                        value: string_content(node, self.source),
                    });
                }
                _ => parts.push(ConcatPart::Expression {
                    source: self.text(node),
                }),
            }
        }
    }
}

// ── Free helpers (no walker state) ──────────────────────────────────

/// What an object literal says about its `method` property (#174).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatedMethod {
    /// No `method` is stated.
    Absent,
    /// The last `method` is this literal.
    Effective(HttpMethodHint),
    /// A `method` may be stated, but its final value cannot be read: a
    /// non-literal, a computed key, or a later spread that may replace it.
    Undecided,
}

/// The method of a configuration-object request.
///
/// A literal `method` property wins, and failing that a callee named for a
/// verb states the method just as plainly: `client.get({url})` is a GET.
/// Neither is an inference — both are written down. A stated method that
/// cannot be decided is refused, not replaced by the callee's verb (#174).
fn config_method(stated: StatedMethod, property: Option<&str>) -> Option<HttpMethodHint> {
    match stated {
        StatedMethod::Effective(method) => Some(method),
        StatedMethod::Undecided => None,
        StatedMethod::Absent => property.and_then(HttpMethodHint::from_name),
    }
}

/// The content of a `string` node (fragments and escapes, quotes excluded).
pub(crate) fn string_content(node: Node<'_>, source: &str) -> String {
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(child.kind(), "string_fragment" | "escape_sequence") {
            out.push_str(child.utf8_text(source.as_bytes()).unwrap_or_default());
        }
    }
    out
}

/// The parts of a `template_string` node, in source order.
pub(crate) fn template_parts(node: Node<'_>, source: &Source<'_>) -> Vec<TemplatePart> {
    let mut parts = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "string_fragment" | "escape_sequence" => {
                let text = child.utf8_text(source.as_bytes()).unwrap_or_default();
                // Merge adjacent text (fragment + escape + fragment).
                if let Some(TemplatePart::Text { value }) = parts.last_mut() {
                    value.push_str(text);
                } else {
                    parts.push(TemplatePart::Text {
                        value: text.to_owned(),
                    });
                }
            }
            "template_substitution" => {
                let mut sub_cursor = child.walk();
                if let Some(expr) = child.named_children(&mut sub_cursor).next() {
                    parts.push(TemplatePart::Expression {
                        source: expr
                            .utf8_text(source.as_bytes())
                            .unwrap_or_default()
                            .to_owned(),
                        span: span_of(expr, source),
                    });
                }
            }
            _ => {}
        }
    }
    parts
}

fn is_plus_expression(node: Node<'_>, source: &str) -> bool {
    node.kind() == "binary_expression"
        && node
            .child_by_field_name("operator")
            .is_some_and(|op| op.utf8_text(source.as_bytes()) == Ok("+"))
}

/// Records the shadowing bindings [`Walker::note_url_shadows`] found as
/// [`crate::model::NameBinding`]s, so that the resolver does not read those
/// names as the module's constants at the requests they shadow (#172).
///
/// Only names a module constant or an import could otherwise supply are
/// kept: a `url` parameter shadows nothing the resolver would read. Each
/// binding is credited to the innermost declared symbol around it, which is
/// what the resolver hides the name in; one inside no symbol (a module-level
/// callback's parameter) is credited to none, which hides it in the file.
fn record_url_shadows(analysis: &mut FileAnalysis, shadows: Vec<(String, crate::model::Span)>) {
    use crate::model::{NameBinding, Span};
    let module_names: std::collections::HashSet<&str> = analysis
        .symbols
        .iter()
        .filter(|s| s.enclosing.is_none() && s.kind == SymbolKind::Variable)
        .map(|s| s.name.as_str())
        .chain(analysis.imports.iter().flat_map(|import| {
            import
                .default_name
                .iter()
                .chain(&import.namespace_name)
                .map(String::as_str)
                .chain(
                    import
                        .named
                        .iter()
                        .map(|n| n.local.as_deref().unwrap_or(n.imported.as_str())),
                )
        }))
        .collect();
    let contains = |outer: Span, inner: Span| {
        (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
            && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
    };
    let mut bindings = Vec::new();
    for (name, span) in shadows {
        if !module_names.contains(name.as_str())
            || bindings
                .iter()
                .any(|b: &NameBinding| b.name == name && b.span == span)
        {
            continue;
        }
        let owner = analysis
            .symbols
            .iter()
            // A local `function BASE() {}` contains its own name, but binds it
            // in the scope around it.
            .filter(|s| {
                !matches!(
                    s.kind,
                    SymbolKind::Interface | SymbolKind::TypeAlias | SymbolKind::Enum
                ) && s.name != name
                    && contains(s.span, span)
            })
            .max_by_key(|s| (s.span.start_line, s.span.start_column));
        let (function, class) = match owner {
            Some(s) if s.kind == SymbolKind::Class => (None, Some(s.name.clone())),
            Some(s) => (Some(s.name.clone()), None),
            None => (None, None),
        };
        bindings.push(NameBinding {
            name,
            function,
            class,
            span,
        });
    }
    analysis.name_bindings.extend(bindings);
}

/// A name an `export { … }` clause or `export default ident` exports, applied
/// to the module-scope declarations once the walk has seen them all.
enum DeferredExport {
    /// `export { a }`: `a` is exported under its own name.
    Named(String),
    /// `export default a` and `export { a as default }`.
    Default(String),
    /// `export { a as b }`: `b` is exported, and `a` is not by this clause.
    Alias {
        /// The declaration's own name, `a`.
        local: String,
        /// The name importers use, `b`.
        exported: String,
    },
}

/// `export { a }` / `export default ident` applied after the walk.
///
/// `export { a as b }` exports the name `b`, which nothing declares: `a` is
/// the declaration. An importer asks for `b`, so `b` is recorded as a symbol
/// of its own, exported, with `a`'s kind, span and value; `a` keeps the export
/// status its declaration and other clauses give it. Marking `a` exported
/// instead reported a name the module does not export and left the one it
/// does nowhere, so every import of it, a URL constant or a client wrapper,
/// was lost (#193).
///
/// The shared span is what ties `b` to `a`: one declaration is never recorded
/// as two symbols otherwise (destructuring is not recorded at all), so a
/// later module-scope symbol of the same kind and span is an export alias of
/// the first. An alias is not added when the module already declares a
/// symbol named `b`: two declarations of one name would leave which one an
/// importer means to a name lookup, and that is not an answer.
fn apply_deferred_exports(analysis: &mut FileAnalysis, deferred: &[DeferredExport]) {
    for export in deferred {
        let (name, status) = match export {
            DeferredExport::Named(name) => (name, ExportStatus::Exported),
            DeferredExport::Default(name) => (name, ExportStatus::DefaultExported),
            DeferredExport::Alias { .. } => continue,
        };
        for symbol in &mut analysis.symbols {
            if symbol.enclosing.is_none()
                && &symbol.name == name
                && symbol.export == ExportStatus::NotExported
            {
                symbol.export = status;
            }
        }
    }
    for export in deferred {
        let DeferredExport::Alias { local, exported } = export else {
            continue;
        };
        let module_scope = |symbol: &Symbol| symbol.enclosing.is_none();
        if analysis
            .symbols
            .iter()
            .any(|symbol| module_scope(symbol) && &symbol.name == exported)
        {
            continue;
        }
        // An object-literal method has no enclosing symbol either, but it is
        // a property, not a binding the module could export.
        let aliases: Vec<Symbol> = analysis
            .symbols
            .iter()
            .filter(|symbol| {
                module_scope(symbol) && &symbol.name == local && symbol.kind != SymbolKind::Method
            })
            .map(|symbol| Symbol {
                name: exported.clone(),
                export: ExportStatus::Exported,
                ..symbol.clone()
            })
            .collect();
        analysis.symbols.extend(aliases);
    }
}

/// Error/missing nodes become diagnostics; extraction of the rest continues.
fn collect_error_diagnostics(root: Node<'_>, source: &Source<'_>, analysis: &mut FileAnalysis) {
    if !root.has_error() {
        return;
    }
    let mut stack = vec![root];
    let mut truncated = false;
    while let Some(node) = stack.pop() {
        if analysis.diagnostics.len() >= DIAGNOSTIC_CAP {
            truncated = true;
            break;
        }
        if node.is_error() {
            analysis.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                kind: DiagnosticKind::SyntaxError,
                message: "unparseable region".to_owned(),
                span: Some(span_of(node, source)),
            });
            // Do not descend into an error region's internals.
            continue;
        }
        if node.is_missing() {
            analysis.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                kind: DiagnosticKind::MissingToken,
                // node.kind() is a grammar token name, never source text.
                message: format!("missing `{}`", node.kind()),
                span: Some(span_of(node, source)),
            });
            continue;
        }
        if node.has_error() {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                stack.push(child);
            }
        }
    }
    if truncated {
        analysis.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            kind: DiagnosticKind::Truncated,
            message: format!("more than {DIAGNOSTIC_CAP} diagnostics; remainder dropped"),
            span: None,
        });
    }
}

/// The one statement of a block, or the statement itself.
fn single_statement(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() != "statement_block" {
        return Some(node);
    }
    match syntax_children(node).as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// A literal JavaScript treats as false, so a branch testing it is not taken.
///
/// Recognised spellings: `undefined`, `null`, `false`, `NaN`, any zero
/// (`0`, `-0`, `0.0`, `0x0`, `0n`, `0_0`), an empty string or template, and
/// `void` of anything, each optionally parenthesised. Anything else is taken
/// as supplied.
fn is_falsy_literal(node: Node<'_>, source: &str) -> bool {
    let text = node.utf8_text(source.as_bytes()).unwrap_or_default();
    match node.kind() {
        "undefined" | "null" | "false" => true,
        "identifier" => matches!(text, "undefined" | "NaN"),
        "number" => is_zero(text),
        "string" => string_content(node, source).is_empty(),
        "template_string" => text == "``",
        "parenthesized_expression" => {
            matches!(syntax_children(node).as_slice(), [inner] if is_falsy_literal(*inner, source))
        }
        "unary_expression" => {
            let operator = node.child_by_field_name("operator").map(|o| o.kind());
            let argument = node.child_by_field_name("argument");
            match (operator, argument) {
                (Some("void"), Some(_)) => true,
                (Some("-" | "+"), Some(argument)) => {
                    argument.kind() == "number" && is_zero(&source[argument.byte_range()])
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Whether a numeric literal is zero, in any base or as a `BigInt`.
fn is_zero(text: &str) -> bool {
    let digits = text.trim_end_matches('n').replace('_', "");
    let lower = digits.to_ascii_lowercase();
    for prefix in ["0x", "0b", "0o"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return !rest.is_empty() && rest.chars().all(|c| c == '0');
        }
    }
    lower.parse::<f64>().is_ok_and(|n| n == 0.0)
}

// This subset has no loops or code execution. The only branches skipped
// must require an optional argument the call site demonstrably omitted.
fn syntax_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
        .collect()
}

impl Walker<'_> {
    fn enum_strings(&mut self, node: Node<'_>) {
        if !self.scope.is_empty() || node.has_error() {
            return;
        }
        let (Some(name), Some(body)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("body"),
        ) else {
            return;
        };
        let name = self.text(name);
        for entry in syntax_children(body) {
            let (Some(key), Some(value)) = (
                entry.child_by_field_name("name"),
                entry.child_by_field_name("value"),
            ) else {
                continue;
            };
            if value.kind() == "string" && key.kind() == "property_identifier" {
                self.analysis.url_facts.push(UrlFact::EnumString {
                    name: name.clone(),
                    key: self.text(key),
                    value: string_content(value, self.source),
                });
            }
        }
    }

    fn enum_argument(&self, first: Node<'_>, call: Node<'_>) -> Option<UrlFact> {
        if first.kind() != "call_expression" || first.has_error() {
            return None;
        }
        let function = first.child_by_field_name("function")?;
        let args = syntax_children(first.child_by_field_name("arguments")?);
        // A third argument (InvenTree's `pathParams`) fills placeholders this
        // subset does not read, so it is refused rather than ignored.
        let (argument, second) = match args.as_slice() {
            [argument] => (*argument, None),
            [argument, second] if second.kind() != "spread_element" && !second.has_error() => {
                (*argument, Some(*second))
            }
            _ => return None,
        };
        let Callee::Member { object, property } = self.callee_shape(argument)? else {
            return None;
        };
        let [enumeration] = object.as_slice() else {
            return None;
        };
        let helper = self.text(function);
        if function.kind() != "identifier"
            || self.is_shadowed(&helper, call)
            || self.is_shadowed(enumeration, call)
        {
            return None;
        }
        Some(UrlFact::EnumArgument {
            span: request_location(call, self.source),
            helper,
            enumeration: enumeration.clone(),
            key: property,
            second: second
                .filter(|node| !is_falsy_literal(*node, self.source))
                .map(|node| self.text(node)),
        })
    }

    fn url_function(&self, node: Node<'_>, name: &str) -> Option<UrlFact> {
        if node.kind() != "function_declaration"
            || node.has_error()
            || has_keyword_child(node, "async")
        {
            return None;
        }
        let body = syntax_children(node.child_by_field_name("body")?);
        let params = syntax_children(node.child_by_field_name("parameters")?);
        let last = *body.last()?;
        if last.kind() != "return_statement" {
            return None;
        }
        let value = last.named_child(0)?;
        if params.is_empty() && body.len() == 1 && value.kind() == "string" {
            let path = string_content(value, self.source);
            return (path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains(['\\', '?', '#']))
            .then(|| UrlFact::LiteralReturn {
                name: name.to_owned(),
                path,
            });
        }
        let [init, branch, rest @ .., _] = body.as_slice() else {
            return None;
        };
        if init.kind() != "lexical_declaration" || value.kind() != "identifier" || params.is_empty()
        {
            return None;
        }
        let local = self.text(value);
        let mut names = Vec::new();
        for p in params {
            let pattern = p.child_by_field_name("pattern")?;
            if pattern.kind() != "identifier" || p.child_by_field_name("value").is_some() {
                return None;
            }
            names.push(self.text(pattern));
        }
        let decls = syntax_children(*init);
        let [decl] = decls.as_slice() else {
            return None;
        };
        if self.text(decl.child_by_field_name("name")?) != local
            || self.text(decl.child_by_field_name("value")?) != names[0]
        {
            return None;
        }
        // Compare complete syntax fragments. Never strip whitespace inside
        // string literals, or a prefix other than "/" could be accepted.
        let condition = branch.child_by_field_name("condition")?;
        let guard = self.text(condition);
        if branch.kind() != "if_statement"
            || branch.child_by_field_name("alternative").is_some()
            || (guard != format!("(!{local}.startsWith('/'))")
                && guard != format!("(!{local}.startsWith(\"/\"))"))
        {
            return None;
        }
        let statements = syntax_children(branch.child_by_field_name("consequence")?);
        let [assignment] = statements.as_slice() else {
            return None;
        };
        let expr = assignment.named_child(0)?;
        if expr.kind() != "assignment_expression"
            || self.text(expr.child_by_field_name("left")?) != local
        {
            return None;
        }
        let add = expr.child_by_field_name("right")?;
        let prefix = add.child_by_field_name("left")?;
        let function = prefix.child_by_field_name("function")?;
        if add.kind() != "binary_expression"
            || add.child_by_field_name("operator")?.kind() != "+"
            || self.text(add.child_by_field_name("right")?) != local
            || prefix.kind() != "call_expression"
            || function.kind() != "identifier"
            || !syntax_children(prefix.child_by_field_name("arguments")?).is_empty()
            || self.is_shadowed(&self.text(function), prefix)
        {
            return None;
        }
        let detail = self.optional_branches(rest, &local, &names)?;
        Some(UrlFact::PrefixIfRelative {
            name: name.to_owned(),
            prefix_function: self.text(function),
            detail,
        })
    }

    /// Checks the helper's branches after the prefix branch, and reports
    /// whether the second parameter has the detail branch.
    ///
    /// Every such branch tests one optional parameter, so a call that omits it
    /// demonstrably skips the branch; any other statement refuses the helper.
    /// One branch on the second parameter may be the detail branch, which a
    /// call supplying it takes. A second branch on the same parameter would
    /// change what the first built, so only a lone detail branch counts.
    fn optional_branches(&self, rest: &[Node<'_>], local: &str, names: &[String]) -> Option<bool> {
        let mut detail = None;
        for extra in rest {
            if extra.kind() != "if_statement" || extra.child_by_field_name("alternative").is_some()
            {
                return None;
            }
            let test = self.text(extra.child_by_field_name("condition")?);
            let tested = names[1..]
                .iter()
                .position(|arg| arg != local && test == format!("({local} && {arg})"))?;
            if tested == 0 {
                let consequence = extra.child_by_field_name("consequence")?;
                detail = match detail {
                    None => Some(self.detail_branch(consequence, local, &names[1])),
                    Some(_) => Some(false),
                };
            }
        }
        Some(detail.unwrap_or(false))
    }

    /// Whether `consequence` is exactly the detail branch:
    ///
    /// ```ts
    /// if (url.indexOf(':id') >= 0) { url = url.replace(':id', `${pk}`); }
    /// else { url += `${pk}/`; }
    /// ```
    ///
    /// Complete syntax fragments are compared, so any other placeholder,
    /// separator or conversion is not this branch.
    fn detail_branch(&self, consequence: Node<'_>, local: &str, arg: &str) -> bool {
        let Some(branch) = single_statement(consequence) else {
            return false;
        };
        if branch.kind() != "if_statement" || branch.has_error() {
            return false;
        }
        let (Some(condition), Some(then), Some(otherwise)) = (
            branch.child_by_field_name("condition"),
            branch.child_by_field_name("consequence"),
            branch.child_by_field_name("alternative"),
        ) else {
            return false;
        };
        let expression = |node: Option<Node<'_>>| {
            node.and_then(single_statement)
                .filter(|n| n.kind() == "expression_statement")
                .and_then(|n| n.named_child(0))
                .map(|n| self.text(n))
        };
        let quoted = |q: char| {
            (
                format!("({local}.indexOf({q}:id{q}) >= 0)"),
                format!("{local} = {local}.replace({q}:id{q}, `${{{arg}}}`)"),
            )
        };
        let guard = self.text(condition);
        let replaced = expression(Some(then));
        let appended = expression(otherwise.named_child(0));
        ['\'', '"'].into_iter().any(|q| {
            let (test, replace) = quoted(q);
            guard == test && replaced.as_deref() == Some(replace.as_str())
        }) && appended.as_deref() == Some(format!("{local} += `${{{arg}}}/`").as_str())
    }
}

// Counts the ancestors the scope questions read, so a test can check that the
// work grows with the expression rather than with its square or cube (issue
// #214). Nothing outside tests.
#[cfg(test)]
thread_local! {
    static ANCESTORS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn count_ancestor_step() {
    #[cfg(test)]
    ANCESTORS_READ.with(|v| v.set(v.get() + 1));
}

#[cfg(test)]
thread_local! {
    /// How many times a file's [`ScopeIndex::parents`] was built.
    static PARENT_INDEXES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every node's parent is read only for a file that asks a scope question:
    /// it costs as much as extracting the file (#252).
    #[test]
    fn a_file_without_a_scope_question_builds_no_parent_index() {
        let built = |source: &str| {
            PARENT_INDEXES.with(|v| v.set(0));
            work(source);
            PARENT_INDEXES.with(std::cell::Cell::get)
        };
        let plain = "import { f } from './f';\nexport const a = { b: 1 };\nlet c = 2;\n\
                     function go(d) {\n  const e = f(d);\n  for (const g of e) { g.h = a; }\n  \
                     c = 3;\n  e.i = c;\n}\n";
        assert_eq!(built(plain), 0);
        // Nor does a helper that may build an address ask one (#343).
        let helper = "const base = '/api';\nexport const url = (id) => {\n  const at = `${base}/${id}`;\n  \
                      return at + '/items';\n};\n";
        assert_eq!(built(helper), 0);
        assert_eq!(built("var a = 1;\nfunction go() { var b = 2; }\n"), 1);
    }

    /// Ancestors read, and requests observed, extracting `source`.
    fn work(source: &str) -> (usize, usize) {
        let mut extractor = TypeScriptExtractor::new().expect("grammars load");
        ANCESTORS_READ.with(|v| v.set(0));
        crate::syntax::PARENT_LOOKUPS.with(|v| v.set(0));
        let analysis = extractor.extract("chain.ts", TsFlavor::TypeScript, source);
        (
            ANCESTORS_READ.with(std::cell::Cell::get)
                + crate::syntax::PARENT_LOOKUPS.with(std::cell::Cell::get),
            analysis.http_calls.len(),
        )
    }

    /// The shape of issue #214, `n` terms long: `fetch` calls joined by `+`
    /// at module scope and in a function with a parameter and a block, and
    /// `n` nested calls with a `fetch` innermost, so every climb passes
    /// declarations to check.
    fn chain(n: usize) -> String {
        let terms: Vec<String> = (0..n).map(|i| format!("fetch('/a/{i}')")).collect();
        let terms = terms.join(" + ");
        format!(
            "const x = {terms};\n\
             function load(base: string) {{\n  const y = 1;\n  return {terms};\n}}\n\
             const z = {}fetch('/deep'){};\n",
            "f(".repeat(n),
            ")".repeat(n)
        )
    }

    #[test]
    fn scope_work_grows_with_the_expression_not_with_its_square() {
        let (small, small_requests) = work(&chain(200));
        let (large, large_requests) = work(&chain(400));
        assert_eq!(small_requests, 2 * 200 + 1);
        assert_eq!(large_requests, 2 * 400 + 1);
        // Doubling the expression doubles the work; a climb to the module
        // per call quadruples it at least.
        assert!(
            large * 10 <= small * 25,
            "{small} ancestors read for 200 terms, {large} for 400"
        );
    }

    #[test]
    fn a_shadowed_fetch_is_still_refused_below_an_ancestor_already_climbed() {
        // The first call fills in what the function's body binds; the second,
        // under the same block, must still see its own parameter.
        let source = "function load(base: string) {\n  \
                      const a = fetch('/a') + fetch('/b');\n  \
                      const b = ((fetch) => fetch('/c'))(other);\n  \
                      return fetch('/d');\n}\n";
        let mut extractor = TypeScriptExtractor::new().expect("grammars load");
        let analysis = extractor.extract("load.ts", TsFlavor::TypeScript, source);
        let urls: Vec<String> = analysis
            .http_calls
            .iter()
            .map(|c| format!("{:?}", c.url))
            .collect();
        assert_eq!(urls.len(), 3, "{urls:?}");
        assert!(urls.iter().all(|u| !u.contains("/c")), "{urls:?}");
    }

    /// Steps the URL-flow reading takes over a wrapper with this body.
    fn flow_work(body: &str) -> usize {
        let source = format!(
            "import {{ a }} from './a';\nexport const http = {{ get(u: string) {{ {body} }} }};\n"
        );
        let mut extractor = TypeScriptExtractor::new().expect("grammars load");
        axios_flow::STEPS.with(|v| v.set(0));
        let analysis = extractor.extract("http.ts", TsFlavor::TypeScript, &source);
        let http = &analysis.axios.values[0];
        assert!(!http.members[0].passes.is_empty(), "the URL is followed");
        axios_flow::STEPS.with(std::cell::Cell::get)
    }

    /// A function of 4,000 locals, each made from the one before, was read
    /// once per local.
    #[test]
    fn following_a_url_grows_with_the_function_not_with_its_square() {
        type Body = fn(usize) -> String;
        fn join(n: usize, line: impl Fn(usize) -> String) -> String {
            (1..n).map(line).collect::<Vec<_>>().concat()
        }
        let bodies: [(&str, Body); 6] = [
            ("locals in order", |n| {
                let lines = join(n, |i| format!("const x{i} = x{} + 1; ", i - 1));
                format!("const x0 = u; {lines} return a(x{});", n - 1)
            }),
            ("locals in reverse", |n| {
                let lines = join(n, |i| format!("x{} = x{i}; ", i - 1));
                let names: Vec<String> = (0..n).map(|i| format!("x{i}")).collect();
                let names = names.join(", ");
                format!("let {names}; {lines} x{} = u; return a(x0);", n - 1)
            }),
            ("a call for each local", |n| {
                let lines = join(n, |i| format!("const x{i} = x{} + 1; a(x{i}); ", i - 1));
                format!("const x0 = u; {lines} return a(x0);")
            }),
            ("a call through each local", |n| {
                let lines = join(n, |i| format!("const x{i} = x{}; x{i}.b(u); ", i - 1));
                format!("const x0 = a; {lines}")
            }),
            ("chained calls", |n| {
                format!("return a(u){};", ".then(r => a(r))".repeat(n))
            }),
            ("nested calls", |n| {
                format!("return {}u{};", "a(".repeat(n), ")".repeat(n))
            }),
        ];
        for (shape, body) in bodies {
            let (small, large) = (flow_work(&body(150)), flow_work(&body(300)));
            assert!(
                large * 10 <= small * 25,
                "{shape}: {small} steps for 150, {large} for 300"
            );
        }
    }

    /// The outline's bindings leave out no name that can be shadowed: a name
    /// not among them is not looked up.
    #[test]
    fn every_shadowed_name_is_one_the_outline_binds() {
        let source = "import x from 'x';\n\
            function f(x) { x; }\nconst a = x => x;\nconst b = ({ x }) => x;\n\
            const c = ({ k: x = 1 }, [y], ...z) => [x, y, z];\n\
            const d = function x() { x; };\nfunction g() { var x = 1; x; }\n\
            function h() { { var x = 1; } x; }\nfunction i() { const x = 1; x; }\n\
            function j() { for (const x of []) { x; } }\n\
            function k() { for (var x in {}) {} x; }\n\
            function l() { for (let x = 0; x < 1; x++) { x; } }\n\
            function m() { let x; for (x = 0; x < 1; x++) { x; } }\n\
            function n() { for (q = 0; q < 1; q++) { q; } }\n\
            function o() { try {} catch (x) { x; } }\n\
            function p() { function x() {} x; }\nfunction r() { class x {} x; }\n\
            function s() { using w = open(); w; }\n\
            async function t() { await using v = open(); v; }\n\
            class C { m(x) { x; } n() { const { x } = this; x; } }\n\
            const e = { m(x) { x; }, n: (x) => x };\n\
            switch (1) { case 1: const x = 1; x; default: let o2 = 1; o2; }\n";
        let mut extractor = TypeScriptExtractor::new().expect("grammars load");
        let tree = extractor.typescript.parse(source, None).expect("tree");
        let outline = Outline::new(tree.root_node(), source);
        let scopes = ScopeIndex::new(tree.root_node());
        let bound = outline.bound_names();
        let mut shadowed = 0;
        for (at, name) in outline.reads(&outline.range(0)) {
            if scopes
                .shadowing_binding(name, outline.nodes[*at], source)
                .is_some()
            {
                shadowed += 1;
                assert!(bound.contains(name), "{name}");
            }
        }
        assert!(shadowed > 40, "{shadowed}");
    }

    /// Asking whether each imported function a large function calls is hidden
    /// there read that function once per name (#252).
    #[test]
    fn calls_to_names_nothing_hides_read_no_scope() {
        let names: Vec<String> = (0..50).map(|i| format!("f{i}")).collect();
        let calls = names.join("();\n  ");
        let source = |parameter: &str| {
            format!(
                "import {{ {} }} from './api';\nfunction go({parameter}) {{\n  {calls}();\n}}\n",
                names.join(", ")
            )
        };
        let scopes_read = |source: &str| {
            work(source);
            ANCESTORS_READ.with(std::cell::Cell::get)
        };
        assert_eq!(scopes_read(&source("other")), 0);
        assert!(scopes_read(&source("f1")) > 0, "`f1` is the parameter");
    }

    /// Reading what names hold and functions return reads each value and each
    /// statement a bounded number of times (#252).
    #[test]
    fn values_and_returns_are_read_in_step_with_the_source() {
        let read = |source: &str| {
            crate::receivers::VALUES_READ.with(|v| v.set(0));
            let ancestors = work(source).0;
            ancestors + crate::receivers::VALUES_READ.with(std::cell::Cell::get)
        };
        let lines =
            |n: usize, line: &dyn Fn(usize) -> String| -> String { (0..n).map(line).collect() };
        let cases: [(&str, &dyn Fn(usize) -> String); 7] = [
            ("returns", &|n| {
                let cases = lines(n, &|i| format!("case {i}: return new A();\n"));
                format!("class A {{}}\nfunction f(x) {{ switch (x) {{ {cases} }} }}\n")
            }),
            ("nested functions", &|n| {
                format!(
                    "{}return {{ f }};{}\n",
                    lines(n, &|i| format!("function f{i}() {{ const a = {{ f }};\n")),
                    "}".repeat(n)
                )
            }),
            ("nested blocks", &|n| {
                format!(
                    "class A {{}}\nfunction f() {{ {}return new A();{} }}\n",
                    "if (x) { ".repeat(n),
                    "}".repeat(n)
                )
            }),
            ("chained assignments", &|n| {
                let targets = lines(n, &|i| format!("a.m{i} = "));
                format!("const a = {{}};\n{targets}{{ b: 1 }};\n")
            }),
            ("locals naming locals", &|n| {
                let locals = lines(n, &|i| {
                    format!("const a{} = {{ x: a{i}, y: a{i} }};\n", i + 1)
                });
                format!("function f() {{ const a0 = {{}};\n{locals}return a{n}; }}\n")
            }),
            ("writes in a constructor", &|n| {
                let writes = lines(n, &|i| format!("this.f{i} = new A();\n"));
                format!("class A {{}}\nclass B {{ constructor(A) {{ {writes} }} }}\n")
            }),
            ("alternatives", &|n| {
                format!("const a = {}b;\n", "b || ".repeat(n))
            }),
        ];
        for (what, source) in cases {
            let (small, large) = (read(&source(200)), read(&source(400)));
            assert!(
                large * 10 <= small * 25,
                "{what}: {small} read for 200, {large} for 400"
            );
        }
    }

    /// Every form `binding_at` reads is one `hidden_by` finds, or a call
    /// would not be asked about.
    #[test]
    fn a_name_bound_below_the_module_is_found_in_every_form() {
        for body in [
            "function go(f) { f(); }",
            "const go = f => f();",
            "const go = ({ a: f }) => f();",
            "function go(...f) { f(); }",
            "function go() { const f = 1; f(); }",
            "function go() { const [f] = x; f(); }",
            "function go() { function f() {} f(); }",
            "function go() { class f {} f(); }",
            "function go() { if (x) { var f = 1; } f(); }",
            "function go() { for (const f of x) { f(); } }",
            "function go() { for (let f = 0; ; ) { f(); } }",
            "function go() { try {} catch (f) { f(); } }",
            "function go() { using f = x; f(); }",
            "const go = function f() { f(); };",
            "{ const f = 1; f(); }",
        ] {
            let source = format!("import {{ f }} from './f';\n{body}\n");
            let mut extractor = TypeScriptExtractor::new().expect("grammars load");
            let analysis = extractor.extract("a.ts", TsFlavor::TypeScript, &source);
            let call = analysis.calls.last().expect("one call");
            assert!(call.local_binding.is_some(), "{body}");
        }
    }

    #[test]
    fn the_parent_index_agrees_with_tree_sitter() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut checked = 0;
        for entry in std::fs::read_dir(fixtures).expect("fixtures") {
            let path = entry.expect("entry").path();
            let flavor = match path.extension().and_then(|e| e.to_str()) {
                Some("ts") => TsFlavor::TypeScript,
                Some("tsx") => TsFlavor::Tsx,
                _ => continue,
            };
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue; // the invalid UTF-8 fixture
            };
            let mut extractor = TypeScriptExtractor::new().expect("grammars load");
            let parser = match flavor {
                TsFlavor::TypeScript => &mut extractor.typescript,
                TsFlavor::Tsx => &mut extractor.tsx,
            };
            let tree = parser.parse(&source, None).expect("tree");
            let index = ScopeIndex::new(tree.root_node());
            let mut stack = vec![tree.root_node()];
            while let Some(node) = stack.pop() {
                assert_eq!(index.parent(node), parent_of(node), "{path:?} {node:?}");
                checked += 1;
                let mut cursor = node.walk();
                stack.extend(node.children(&mut cursor));
            }
        }
        assert!(checked > 1_000, "{checked} nodes checked");
    }
}
