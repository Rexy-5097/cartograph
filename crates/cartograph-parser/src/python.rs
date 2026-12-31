//! Python fact extraction.
//!
//! Peer of [`crate::typescript`]: a different grammar producing the *same*
//! language-neutral facts. Nothing tree-sitter-shaped crosses this boundary,
//! and nothing here resolves anything — imports stay unresolved strings, calls
//! stay syntactic, f-strings stay symbolic, and route declarations stay
//! observations that no resolver has looked at yet.
//!
//! # Recognition heuristics, documented
//!
//! - **Call sites** are recorded only for a plain identifier or an unbroken
//!   attribute chain (`pkg.mod.fn(…)`). Subscripts and calls-of-calls are
//!   skipped: an unreliable fact is worse than an absent one.
//! - **HTTP-looking calls** follow M01's discipline. `<obj>.<verb>(…)` is
//!   observed when `<obj>` is a known client (`requests`, `httpx`, `session`,
//!   `client`, `http`, `aiohttp`) *or* the first argument looks like a path
//!   (`/…`, `http://`, `https://`). So `config.get("timeout")` and
//!   `os.environ.get("HOME")` are not HTTP; `api.post("/orders")` is. Nor is
//!   `session.get(Order, 1)`, which reads a row (#343).
//! - **Routes** are recognised from verb decorators (`@app.get`), method-list
//!   decorators (`@app.route`) and URL-conf entries (`path(...)`). The
//!   observation records the *syntax* matched, not a framework: Flask 2.x and
//!   `FastAPI` share verb-decorator syntax exactly. Method and path come from
//!   the source only; an undeclared method stays empty rather than defaulting.
//! - **Variables** are module scope only, matching the TypeScript extractor.
//!   Other bindings of a name — inside a function, or a tuple, loop or `with`
//!   target anywhere — are kept as bare [`NameBinding`]s, and only for names
//!   some call in the file goes through: enough to tell that a call's name no
//!   longer means an import (issue #167), without recording every local. A
//!   module-wide rebinding of a module-level variable is kept too, because
//!   another module may import that variable (#221).
//! - **Exports** are [`ExportStatus::NotApplicable`] unless the module declares
//!   `__all__`, which is Python's genuine export list.

mod class_keys;
mod class_table;
mod depends;
mod indentation;
mod query_calls;
mod restx;
mod settings;
mod view_classes;

use std::cmp::Reverse;

use tree_sitter::{Node, Parser};

use crate::clients::KindsRead;
use crate::diagnostics::{Diagnostic, DiagnosticKind, Severity};
use crate::error::ParserError;
use crate::model::{
    AssignedValue, CallSite, Callee, ChainedCall, ConcatPart, ExportStatus, FileAnalysis,
    HttpCallObservation, HttpMethodHint, Import, IncludedUrlConf, ListPart, ModelOption,
    NameBinding, NamedImport, NestedView, ParseStatus, RouteDeclarationStyle, RouteObservation,
    RouterArguments, RouterBinding, RouterBindingSource, RouterDeclaration, RouterInclusion,
    RouterNames, RouterParameter, RouterReference, RouterReturn, RouterValue, SourceLanguage, Span,
    StringFact, Symbol, SymbolKind, TemplatePart, TypeCheckingBlock, UrlConfInclusion,
    UrlObservation, ViewMethods,
};
use crate::settings::{ReadRoot, StatedPath, TextExpression, TextPart};
use crate::syntax::{Source, parent_of, request_span, span_of, text_of};

/// Per-file cap on recorded diagnostics; matches the TypeScript extractor.
const DIAGNOSTIC_CAP: usize = 25;

/// Objects whose verb-named methods are observed as HTTP regardless of the
/// argument's shape.
const HTTP_CLIENT_OBJECTS: [&str; 6] =
    ["requests", "httpx", "session", "client", "http", "aiohttp"];

/// Decorator receivers that declare routes in FastAPI-style frameworks.
const ROUTE_DECORATOR_OBJECTS: [&str; 4] = ["app", "router", "api", "blueprint"];

/// Class-body names whose *value* decides what the class means: the options
/// that give a model its table, and a view's `queryset` and `model`.
///
/// A plain assignment in the class body records its value. Any other binding
/// there (under `if`, `try`, `with` or `for`, `+=`, a tuple target, `:=`,
/// `del`, an import) is recorded with no value, so that the name is refused as
/// unknown rather than read as unset, or as an earlier assignment left it.
const VALUE_DECIDED_NAMES: [&str; 10] = [
    "abstract",
    "proxy",
    "db_table",
    "app_label",
    "__tablename__",
    "__table__",
    "__abstract__",
    "Meta",
    "queryset",
    "model",
];

/// The same in a Django `apps.py`, whose `AppConfig` gives the app its label.
/// Elsewhere the names are ordinary ones.
const APP_CONFIG_NAMES: [&str; 2] = ["label", "name"];

pub(crate) struct PythonExtractor {
    parser: Parser,
    /// The node kinds [`crate::clients`] reads.
    client_kinds: KindsRead,
}

impl PythonExtractor {
    pub(crate) fn new() -> Result<Self, ParserError> {
        let mut parser = Parser::new();
        let language = tree_sitter_python::LANGUAGE.into();
        parser
            .set_language(&language)
            .map_err(|e| ParserError::Grammar {
                language: "python",
                detail: e.to_string(),
            })?;
        Ok(Self {
            parser,
            client_kinds: KindsRead::of(&language),
        })
    }

    pub(crate) fn extract(&mut self, path: &str, source: &str) -> FileAnalysis {
        let mut analysis = FileAnalysis {
            path: path.to_owned(),
            language: SourceLanguage::Python,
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
            module_aliases: Vec::new(),
            diagnostics: Vec::new(),
        };

        if indentation::may_overflow_the_scanner(source) {
            let message = "not parsed: indented too deeply for the Python grammar";
            return failed(analysis, DiagnosticKind::IndentedTooDeeply, message);
        }

        let Some(tree) = self.parser.parse(source, None) else {
            let message = "parser returned no tree";
            return failed(analysis, DiagnosticKind::SyntaxError, message);
        };

        let source = &Source::new(source);
        let root = tree.root_node();
        let mut walker = Walker {
            source,
            analysis: &mut analysis,
            scope: Vec::new(),
            concat_depth: 0,
            exported_names: Vec::new(),
            nonlocals: Vec::new(),
            frames: Vec::new(),
            binders: std::collections::HashMap::new(),
            assigned: Vec::new(),
            returns: Vec::new(),
            module_returns: Vec::new(),
            pending_writes: Vec::new(),
            held: Vec::new(),
            module_held: Vec::new(),
            expression_names: std::collections::HashMap::new(),
            router_parameters: Vec::new(),
            parameters: Vec::new(),
            calls: Vec::new(),
            values: Vec::new(),
            name_kinds: ["identifier", "attribute"]
                .map(|kind| root.language().id_for_node_kind(kind, true)),
            call_kind: root.language().id_for_node_kind("call", true),
            keyword_kind: root.language().id_for_node_kind("keyword_argument", true),
            names_read: std::cell::RefCell::default(),
            depends: depends::Kept::default(),
        };
        let nodes = walker.walk(root, &self.client_kinds);
        let exported = std::mem::take(&mut walker.exported_names);
        walker.keep_setting_facts();
        let nonlocals = std::mem::take(&mut walker.nonlocals);
        walker.keep_query_calls();
        walker.keep_depends();
        walker.keep_router_facts();
        crate::clients::read_facts(
            nodes,
            source,
            true,
            &mut analysis,
            |builder, node, scope| {
                builder.read_python(node, scope);
            },
        );
        find_inner_handlers(&mut analysis, &nonlocals);
        keep_lists_of_url_entries(&mut analysis);
        keep_bindings_calls_go_through(&mut analysis);
        apply_dunder_all(&mut analysis, &exported);
        analysis.dunder_all = exported;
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

/// The analysis of a file that nothing was read from, and why.
pub(crate) fn failed(
    mut analysis: FileAnalysis,
    kind: DiagnosticKind,
    message: &str,
) -> FileAnalysis {
    analysis.status = ParseStatus::Failed;
    analysis.diagnostics.push(Diagnostic {
        severity: Severity::Error,
        kind,
        message: message.to_owned(),
        span: None,
    });
    analysis
}

/// Whether a node of this kind is one of the [`Walker::frames`]: an enclosing
/// node a scope question about a call or a binding looks at.
///
/// Those questions used to climb every ancestor with `Node::parent()`, which
/// tree-sitter answers by searching down from the root. A call `n` levels
/// deep cost `n` lookups of `n` steps each, and a file of nested calls cubic
/// time (issue #214). The walker now keeps the enclosing nodes of these kinds
/// as it descends, and the questions read that list instead.
fn is_frame(kind: &str) -> bool {
    matches!(
        kind,
        "function_definition"
            | "class_definition"
            | "lambda"
            | "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression"
    )
}

/// The frame a node opens for its subtree, if any. A decorated function or
/// class is walked from its `decorated_definition`, which never visits the
/// definition itself, so the definition is that node's frame.
fn frame_opened_by(node: Node<'_>) -> Option<Node<'_>> {
    if is_frame(node.kind()) {
        return Some(node);
    }
    if node.kind() == "decorated_definition" {
        return node
            .child_by_field_name("definition")
            .filter(|definition| is_frame(definition.kind()));
    }
    None
}

/// The identifiers a `lambda`'s parameters or a comprehension's `for`
/// targets bind, in the order a search for one name meets them: the first
/// entry with a name is the identifier that binds it there (issue #163).
///
/// A parameter's default value binds nothing. Every `for` clause of a
/// comprehension counts. Any other frame binds nothing here. What is written
/// in the frame but evaluated outside it is [`evaluated_outside`]'s question.
fn frame_binders<'t>(frame: Node<'t>, source: &str) -> Vec<(String, Node<'t>)> {
    let targets: Vec<Node<'t>> = match frame.kind() {
        "lambda" => frame
            .child_by_field_name("parameters")
            .into_iter()
            .collect(),
        "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => {
            let mut cursor = frame.walk();
            frame
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "for_in_clause")
                .filter_map(|clause| clause.child_by_field_name("left"))
                .collect()
        }
        _ => Vec::new(),
    };
    let mut binders = Vec::new();
    for target in targets {
        let mut stack = vec![target];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "identifier" => binders.push((text_of(node, source), node)),
                "default_parameter" => stack.extend(node.child_by_field_name("name")),
                "keyword_separator" | "positional_separator" => {}
                _ => {
                    let mut cursor = node.walk();
                    stack.extend(node.named_children(&mut cursor));
                }
            }
        }
    }
    binders
}

/// The bytes of `frame` that Python evaluates where the frame stands, before
/// anything it binds exists: a comprehension's first iterable and a
/// `lambda`'s defaults (#343). `[Order.id for Order in Order.query.all()]` queries
/// the model.
fn evaluated_outside(frame: Node<'_>) -> std::ops::Range<usize> {
    let outside = match frame.kind() {
        "lambda" => frame.child_by_field_name("parameters"),
        "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => first_iterable(frame),
        _ => None,
    };
    outside.map_or(0..0, |node| node.byte_range())
}

/// What a comprehension's first `for` goes through.
fn first_iterable(comprehension: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = comprehension.walk();
    comprehension
        .named_children(&mut cursor)
        .find(|n| n.kind() == "for_in_clause")
        .and_then(|clause| clause.child_by_field_name("right"))
}

/// Whether `frame` itself decides that what it holds at `at` runs later
/// (`Some(true)`), at once (`Some(false)`), or leaves it to the frames
/// around it (`None`); see [`Walker::deferred`].
///
/// `at` is the call, or any node between the frame and the call: siblings in
/// a syntax tree do not overlap, so either lies in the same child of the
/// frame.
fn defers(frame: Node<'_>, at: Node<'_>) -> Option<bool> {
    let within = |outer: Option<Node<'_>>| {
        outer.is_some_and(|o| o.start_byte() <= at.start_byte() && at.end_byte() <= o.end_byte())
    };
    match frame.kind() {
        "function_definition" | "class_definition" => Some(false),
        "lambda" if within(frame.child_by_field_name("body")) => Some(true),
        "generator_expression" => (!within(first_iterable(frame))).then_some(true),
        _ => None,
    }
}

/// One of the [`Walker::frames`], with what the scope questions need from it
/// and from the frames below it, worked out once when it opens (#214).
struct Frame<'t> {
    node: Node<'t>,
    /// What this frame binds; see [`frame_binders`].
    binders: Vec<(String, Node<'t>)>,
    /// What of it those do not reach; see [`evaluated_outside`].
    outside: std::ops::Range<usize>,
    /// The nearest `def` or `class` frame, this one included.
    definition: Option<usize>,
    /// The nearest `def`, `class` or `lambda` frame, this one included.
    boundary: Option<usize>,
    /// Whether the frames below this one make what it holds run later.
    deferred_below: bool,
}

/// Forgets the parts of every list that holds no URL-conf entry.
fn keep_lists_of_url_entries(analysis: &mut FileAnalysis) {
    let start = |span: Span| (span.start_line, span.start_column);
    let mut entries: Vec<_> = analysis
        .routes
        .iter()
        .filter(|route| route.style == RouteDeclarationStyle::UrlConfEntry)
        .map(|route| start(route.span))
        .chain(analysis.url_inclusions.iter().map(|i| start(i.span)))
        .collect();
    entries.sort_unstable();
    let parts = &mut analysis.module_facts.url_list_parts;
    let holding: std::collections::HashSet<String> = parts
        .iter()
        .filter(|part| {
            let next = entries.partition_point(|entry| *entry < start(part.span));
            entries
                .get(next)
                .is_some_and(|entry| *entry < (part.span.end_line, part.span.end_column))
        })
        .map(|part| part.list.clone())
        .collect();
    parts.retain(|part| holding.contains(&part.list));
}

/// Adds to [`ModuleFacts::inner_handlers`](crate::model::ModuleFacts) and
/// `inner_registrations` what a function or class around a URL-conf entry or a
/// registration binds: a parameter, a local or a nested `def`. [`Walker`] has
/// added what an expression does.
fn find_inner_handlers(analysis: &mut FileAnalysis, nonlocals: &[(String, Span)]) {
    let mut found: Vec<String> = Vec::new();
    let mut registrations: Vec<Span> = Vec::new();
    for route in &analysis.routes {
        let Some(root) = route
            .handler
            .as_deref()
            .filter(|_| {
                matches!(
                    route.style,
                    RouteDeclarationStyle::UrlConfEntry | RouteDeclarationStyle::Registration
                )
            })
            .and_then(|handler| handler.split('.').next())
        else {
            continue;
        };
        let around = |span: Span| {
            analysis.symbols.iter().any(|holder| {
                holder.kind != SymbolKind::Variable
                    && holder.span != span
                    && within(route.span, holder.span)
                    && within(span, holder.span)
            })
        };
        let bound = analysis.name_bindings.iter().any(|binding| {
            binding.name == root
                && (binding.function.is_some() || binding.class.is_some())
                && around(binding.span)
        });
        let declared = analysis
            .symbols
            .iter()
            .any(|symbol| symbol.name == root && symbol.enclosing.is_some() && around(symbol.span));
        if !bound && !declared {
            continue;
        }
        if route.style == RouteDeclarationStyle::Registration {
            registrations.push(route.span);
        } else {
            found.push(root.to_owned());
        }
    }
    let nested = analysis.routes.iter().filter_map(|route| {
        let view = nested_view(analysis, route, nonlocals)?;
        Some(NestedView {
            route: route.span,
            view,
        })
    });
    let nested = nested.collect();
    let facts = &mut analysis.module_facts;
    facts.nested_views = nested;
    facts.inner_handlers.extend(found);
    facts.inner_registrations.extend(registrations);
}

/// Where the handler of a registration is defined, when that is in a function
/// around it. The nearest function that binds the name decides, and only a
/// `def` that is all it binds the name to, above the registration, is known to
/// be meant.
fn nested_view(
    analysis: &FileAnalysis,
    route: &RouteObservation,
    nonlocals: &[(String, Span)],
) -> Option<Span> {
    let name = route.handler.as_ref()?;
    let inner = &analysis.module_facts.inner_registrations;
    let of_an_expression = inner.contains(&route.span);
    if route.style != RouteDeclarationStyle::Registration || of_an_expression {
        return None;
    }
    let mut around: Vec<&Symbol> = holders_of(analysis, route.span).collect();
    around.sort_by_key(|holder| Reverse((holder.span.start_line, holder.span.start_column)));
    if around.first()?.kind == SymbolKind::Class {
        return None; // a class body sees the names of the class first
    }
    for function in around.into_iter().filter(|s| s.kind != SymbolKind::Class) {
        let inside = |span: Span| within(span, function.span);
        let given = analysis.name_bindings.iter().any(|binding| {
            binding.name == *name
                && binding.function.as_ref() == Some(&function.name)
                && inside(binding.span)
        }) || nonlocals
            .iter()
            .any(|(rebound, at)| rebound == name && inside(*at));
        let imported = analysis.imports.iter().any(|import| {
            let mut named = import.named.iter();
            inside(import.span)
                && (named.any(|n| n.local.as_ref().unwrap_or(&n.imported) == name)
                    || import.namespace_name.as_ref() == Some(name))
        });
        let mut declared = analysis.symbols.iter().filter(|symbol| {
            symbol.name == *name
                && symbol.span != function.span
                && inside(symbol.span)
                && holders_of(analysis, symbol.span)
                    .all(|holder| holder.span == symbol.span || within(function.span, holder.span))
        });
        let (first, second) = (declared.next(), declared.next());
        if !given && !imported && first.is_none() {
            continue;
        }
        let is_above = |def: &&Symbol| {
            def.kind == SymbolKind::Function && def.span.start_line < route.span.start_line
        };
        let only = first.filter(|def| !given && !imported && second.is_none() && is_above(def));
        return only.map(|def| def.span);
    }
    None
}

/// The functions, methods and classes that hold `span`.
fn holders_of(analysis: &FileAnalysis, span: Span) -> impl Iterator<Item = &Symbol> {
    let symbols = analysis.symbols.iter();
    symbols.filter(move |s| s.kind != SymbolKind::Variable && within(span, s.span))
}

fn within(inner: Span, outer: Span) -> bool {
    (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
        && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
}

/// Drops the bindings no call in the file goes through: they cannot change
/// what any call resolves to (see [`NameBinding`]).
///
/// A binding of a name a request's URL or a route's path reads is kept too when a module-level
/// variable or an import also binds that name: the resolver would otherwise
/// read the URL with the module's value where the binding shadows it (#172).
///
/// So is a binding that rebinds a module-level variable for the whole module
/// (a module-level `for`, tuple or `with` target, or `global` in a function):
/// another module that imports the variable reads its value, and that value is
/// no longer the one assignment the module states (#221).
fn keep_bindings_calls_go_through(analysis: &mut FileAnalysis) {
    if analysis.name_bindings.is_empty() {
        return;
    }
    let module_names: std::collections::HashSet<&str> = analysis
        .symbols
        .iter()
        .filter(|s| s.enclosing.is_none() && s.kind == SymbolKind::Variable)
        .map(|s| s.name.as_str())
        .chain(analysis.imports.iter().flat_map(|import| {
            import.namespace_name.iter().map(String::as_str).chain(
                import
                    .named
                    .iter()
                    .map(|n| n.local.as_deref().unwrap_or(n.imported.as_str())),
            )
        }))
        .collect();
    let url_names: std::collections::HashSet<String> = analysis
        .http_calls
        .iter()
        .map(|call| &call.url)
        .chain(analysis.routes.iter().map(|route| &route.path))
        .flat_map(url_identifiers)
        .filter(|name| module_names.contains(name.as_str()))
        .collect();
    let roots: std::collections::HashSet<&str> = analysis
        .calls
        .iter()
        .filter_map(|call| match &call.callee {
            Callee::Identifier { name } => Some(name.as_str()),
            Callee::Member { object, .. } => object.first().map(String::as_str),
        })
        .chain(url_names.iter().map(String::as_str))
        // A parameter may hide the constant that a prefix seems to name (#328).
        .chain(
            analysis
                .routers
                .iter()
                .filter_map(|r| r.prefix_expression.as_deref())
                .flat_map(names_read),
        )
        .chain(
            analysis
                .router_inclusions
                .iter()
                .filter_map(|i| i.prefix_expression.as_deref())
                .flat_map(names_read),
        )
        .collect();
    let variables: std::collections::HashSet<&str> = analysis
        .symbols
        .iter()
        .filter(|s| s.enclosing.is_none() && s.kind == SymbolKind::Variable)
        .map(|s| s.name.as_str())
        .collect();
    let mut bindings = std::mem::take(&mut analysis.name_bindings);
    bindings.retain(|b| {
        roots.contains(b.name.as_str())
            || (b.function.is_none() && b.class.is_none() && variables.contains(b.name.as_str()))
    });
    analysis.name_bindings = bindings;
}

/// The names that the parts of a prefix start with.
fn names_read(prefix: &TextExpression) -> impl Iterator<Item = &str> {
    prefix.parts.iter().filter_map(|part| match part {
        TextPart::Read(read) => match &read.root {
            ReadRoot::Name(name) | ReadRoot::Call(name) => Some(first_name(name)),
        },
        TextPart::Environment(read) => Some(first_name(&read.function)),
        TextPart::Text(_) | TextPart::Unread => None,
    })
}

/// The identifier-like words in a request URL's expressions: every name the
/// resolver could read as a constant there.
fn url_identifiers(url: &UrlObservation) -> Vec<String> {
    let sources: Vec<&str> = match url {
        UrlObservation::Literal { .. } => Vec::new(),
        UrlObservation::Template { parts } => parts
            .iter()
            .filter_map(|p| match p {
                TemplatePart::Expression { source, .. } => Some(source.as_str()),
                TemplatePart::Text { .. } => None,
            })
            .collect(),
        UrlObservation::Dynamic { source } => vec![source.as_str()],
    };
    sources
        .into_iter()
        .flat_map(|source| source.split(|c: char| !(c.is_alphanumeric() || c == '_')))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The names a binding target binds: `a`, `a, b`, `(a, [*b])`. An attribute
/// or subscript target (`self.Part = …`) binds no name.
fn target_names(target: Node<'_>) -> Vec<Node<'_>> {
    let mut names = Vec::new();
    let mut stack = vec![target];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "identifier" => names.push(node),
            "pattern_list"
            | "tuple_pattern"
            | "list_pattern"
            | "tuple"
            | "list"
            | "expression_list"
            | "parenthesized_expression"
            | "list_splat_pattern"
            | "list_splat"
            | "as_pattern_target" => {
                let mut cursor = node.walk();
                stack.extend(node.named_children(&mut cursor));
            }
            _ => {}
        }
    }
    names
}

/// `node`'s parent, when it is of this kind.
fn parent_if<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    parent_of(node).filter(|parent| parent.kind() == kind)
}

/// Where a name binding is visible from.
enum Owner {
    /// Module scope, a `global` declaration, or a scope that could not be
    /// named: any code in the file may see the binding.
    File,
    /// A local of the named function or method.
    Function(String),
    /// An attribute of the named class, bound in its body.
    Class(String),
}

struct Walker<'a, 'm> {
    source: &'a Source<'a>,
    analysis: &'m mut FileAnalysis,
    /// Names of enclosing named symbols (class, function, …).
    scope: Vec<String>,
    /// > 0 while inside a `+` chain already represented by a Concatenation.
    concat_depth: u32,
    /// Names listed in a module-level `__all__`.
    exported_names: Vec<String>,
    /// The names that `nonlocal` statements give, and where: a function there
    /// may bind such a name for one around it.
    nonlocals: Vec<(String, Span)>,
    /// The ancestors of the node being visited that [`is_frame`] accepts,
    /// outermost first: every ancestor a scope question reads (#214).
    frames: Vec<Frame<'a>>,
    /// For each name, the frames that bind it, by index, innermost last. With
    /// each, the frame whose binding the name reaches where that frame stands,
    /// which is what it means in the frame's [`Frame::outside`]: known when
    /// the frame opens, so that no question walks the frames (#214).
    binders: std::collections::HashMap<String, Vec<(usize, Option<usize>)>>,
    /// The value each assignment to a plain name in a function gives it, by
    /// the span of that name; see [`Walker::keep_router_facts`].
    assigned: Vec<(crate::model::Span, Node<'a>)>,
    /// What a parameter's annotation, or the value of `with … as name`, says
    /// that name holds; see [`Walker::keep_query_calls`].
    held: Vec<(crate::model::Span, Node<'a>)>,
    /// The module's own assignments to a plain name: the name, and the
    /// annotation or the value.
    module_held: Vec<(Node<'a>, Node<'a>)>,
    /// For a call in a `lambda` or a comprehension, by its node's number, the
    /// names those bind.
    expression_names: std::collections::HashMap<usize, Vec<String>>,
    /// Every `return` statement.
    returns: Vec<Node<'a>>,
    /// The `return` statements of the module's functions that take nothing,
    /// each after its function; see [`settings`].
    module_returns: Vec<(Node<'a>, Node<'a>)>,
    /// The attributes that are set on something; see [`settings`].
    pending_writes: Vec<settings::PendingWrite<'a>>,
    /// The parameters whose annotation names a router class.
    router_parameters: Vec<crate::model::Span>,
    /// Every parameter that takes one argument.
    parameters: Vec<RouterParameter>,
    /// Every call that passes something, with its callee and arguments.
    calls: Vec<[Node<'a>; 3]>,
    /// Every name and attribute chain used as a value; see
    /// [`Walker::keep_values`].
    values: Vec<Node<'a>>,
    /// The grammar's numbers for `identifier` and `attribute`. Asked of every
    /// node in a file, where comparing the kind's name costs far more.
    name_kinds: [u16; 2],
    /// Likewise for `call`.
    call_kind: u16,
    /// Likewise for `keyword_argument`.
    keyword_kind: u16,
    /// The names already read; see [`Walker::names_in`].
    names_read: std::cell::RefCell<NamesRead>,
    /// See [`Walker::keep_depends`].
    depends: depends::Kept<'a>,
}

/// The names of the expressions read so far, by where each starts: none is
/// inside another.
type NamesRead = std::collections::BTreeMap<usize, NamesOf>;

/// The names in one expression, last first.
struct NamesOf {
    /// Where the expression ends.
    end: usize,
    /// Where each name starts.
    starts: Vec<usize>,
    /// Where the empty ones are, which the parser supplied for missing ones.
    missing: std::collections::HashSet<usize>,
    names: std::sync::Arc<[String]>,
}

impl NamesOf {
    /// Of an expression that ends at `end`, from its names in source order.
    fn new(end: usize, names: Vec<(usize, String)>) -> Self {
        let missing = names.iter().filter(|(_, name)| name.is_empty());
        let missing = missing.map(|(at, _)| *at).collect();
        let (starts, names): (Vec<_>, Vec<_>) = names.into_iter().rev().unzip();
        Self {
            end,
            starts,
            missing,
            names: names.into(),
        }
    }

    /// Those between `start` and `end`. `None` when a missing name is at
    /// either: it has no width, so its place does not say whether it is inside.
    fn within(&self, start: usize, end: usize) -> Option<RouterNames> {
        if self.missing.contains(&start) || self.missing.contains(&end) {
            return None;
        }
        let first = self.starts.partition_point(|at| *at >= end);
        let last = self.starts.partition_point(|at| *at >= start);
        Some(self.part(first..last))
    }

    fn all(&self) -> RouterNames {
        self.part(0..self.names.len())
    }

    fn part(&self, range: std::ops::Range<usize>) -> RouterNames {
        RouterNames::new(std::sync::Arc::clone(&self.names), range)
    }
}

/// One unit of pending work for [`Walker::walk`].
///
/// The walk used to recurse, one native stack frame per syntax-tree level.
/// tree-sitter nests `a or b or c`, `a + b + c` and `A | B | C` as deeply as
/// they are long, and the TypeScript extractor's identical walk aborted
/// `cartograph` on Windows' 1 MiB main-thread stack over a union in
/// `PostHog`. The pending work now lives on the heap.
///
/// Steps run in exactly the order the recursion ran them: a node's own
/// extraction, then its subtree in source order, then whatever the node opened
/// is closed.
enum Step<'t> {
    /// Extract from a node, then run whatever steps that schedules.
    Visit(Node<'t>),
    /// Visit each named child of a node, in source order.
    Children(Node<'t>),
    /// Close the scope a named function or class opened.
    LeaveScope,
    /// Close a `+` chain already recorded as one concatenation.
    LeaveConcat,
    /// Close the frame a node opened; see [`frame_opened_by`].
    LeaveFrame,
}

impl<'a> Walker<'a, '_> {
    /// Walks the tree under `root` in pre-order, without recursion.
    fn walk(&mut self, root: Node<'a>, client_kinds: &KindsRead) -> Vec<Node<'a>> {
        let mut client_nodes = Vec::new();
        let mut stack = vec![Step::Visit(root)];
        let mut next = Vec::new();
        while let Some(step) = stack.pop() {
            match step {
                Step::Visit(node) => {
                    if client_kinds.contains(node) {
                        client_nodes.push(node);
                        // Its definition is not visited by itself.
                        if node.kind() == "decorated_definition" {
                            client_nodes.extend(node.child_by_field_name("definition"));
                        }
                    }
                    self.visit(node, &mut next);
                    // Everything `visit` scheduled is below the frame, so it
                    // opens now and closes after the last of it.
                    if let Some(frame) = frame_opened_by(node) {
                        self.open_frame(frame);
                        next.push(Step::LeaveFrame);
                    }
                    // `next` is in execution order; the stack runs last-first.
                    stack.extend(next.drain(..).rev());
                }
                // Most nodes are leaves, and a cursor is an allocation.
                Step::Children(node) if node.named_child_count() == 0 => {}
                Step::Children(node) => {
                    let mut cursor = node.walk();
                    let children: Vec<_> = node.named_children(&mut cursor).collect();
                    self.keep_values(node, &children);
                    self.keep_call(node, &children);
                    // A plain name has nothing to extract and nothing below it.
                    let [name, _] = self.name_kinds;
                    let below = children.into_iter().rev();
                    stack.extend(below.filter(|c| c.kind_id() != name).map(Step::Visit));
                }
                Step::LeaveScope => {
                    self.scope.pop();
                }
                Step::LeaveConcat => self.concat_depth -= 1,
                Step::LeaveFrame => self.close_frame(),
            }
        }
        client_nodes
    }

    /// Keeps the names and attribute chains among the `children` of `parent`
    /// that are used there as values: not called, bound, looked into or part
    /// of a type.
    fn keep_values(&mut self, parent: Node<'a>, children: &[Node<'a>]) {
        let is_name = |child: &&Node<'_>| self.name_kinds.contains(&child.kind_id());
        if !children.iter().any(|child| is_name(&child)) {
            return;
        }
        let values = match parent.kind() {
            "attribute" | "type" | "dotted_name" | "class_definition" | "lambda_parameters" => &[],
            "call" | "assignment" | "keyword_argument" | "named_expression" | "for_statement"
            | "for_in_clause" => &children[1..],
            _ => children,
        };
        self.values.extend(values.iter().filter(is_name));
    }

    /// Keeps `node` when it is a call with an argument. Its `children` are at
    /// hand here; looking them up by field again costs more than the rest.
    fn keep_call(&mut self, node: Node<'a>, children: &[Node<'a>]) {
        if node.kind_id() != self.call_kind {
            return;
        }
        if let [callee, .., arguments] = children {
            // Not `()`.
            if arguments.byte_range().len() > 2 {
                self.calls.push([node, *callee, *arguments]);
            }
        }
    }

    /// Opens a frame above the current ones, answering once what each
    /// scope question needs from the frames below it.
    fn open_frame(&mut self, node: Node<'a>) {
        let index = self.frames.len();
        let below = self.frames.last();
        let kind = node.kind();
        let definition = if matches!(kind, "function_definition" | "class_definition") {
            Some(index)
        } else {
            below.and_then(|f| f.definition)
        };
        let boundary = if matches!(kind, "function_definition" | "class_definition" | "lambda") {
            Some(index)
        } else {
            below.and_then(|f| f.boundary)
        };
        let deferred_below =
            below.is_some_and(|f| defers(f.node, node).unwrap_or(f.deferred_below));
        let binders = frame_binders(node, self.source);
        for (name, _) in &binders {
            let around = self.binding_frame(name, node.start_byte());
            let frames = self.binders.entry(name.clone()).or_default();
            if frames.last().is_none_or(|(last, _)| *last != index) {
                frames.push((index, around));
            }
        }
        self.frames.push(Frame {
            node,
            binders,
            outside: evaluated_outside(node),
            definition,
            boundary,
            deferred_below,
        });
    }

    fn close_frame(&mut self) {
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let index = self.frames.len();
        for (name, _) in &frame.binders {
            if let Some(frames) = self.binders.get_mut(name) {
                if frames.last().is_some_and(|(last, _)| *last == index) {
                    frames.pop();
                }
                if frames.is_empty() {
                    self.binders.remove(name);
                }
            }
        }
    }

    /// The open frame whose binding `name` reaches at the byte `at`, at or
    /// below the node being visited.
    fn binding_frame(&self, name: &str, at: usize) -> Option<usize> {
        let (index, around) = *self.binders.get(name)?.last()?;
        // Not yet open: `name` is bound twice by the frame being opened.
        let frame = self.frames.get(index)?;
        if frame.outside.contains(&at) {
            around
        } else {
            Some(index)
        }
    }

    /// The identifier by which a `lambda` parameter or a comprehension
    /// target around the node being visited, inside its nearest `def` or
    /// `class`, binds `root` at the byte `at` (issue #163).
    ///
    /// `[f() for f in handlers]` and `lambda f: f()` call whatever `f` is
    /// bound to there, not a function of that name declared elsewhere. What
    /// binds the name beyond the nearest `def` or `class` is a
    /// [`NameBinding`]'s question.
    fn expression_binding(&self, root: &str, at: usize) -> Option<Node<'a>> {
        count_frame_read();
        let index = self.binding_frame(root, at)?;
        let definition = self.frames.last().and_then(|f| f.definition);
        if definition.is_some_and(|d| d > index) {
            return None;
        }
        self.frames[index]
            .binders
            .iter()
            .find(|(name, _)| name == root)
            .map(|(_, node)| *node)
    }

    /// Whether the callee's name, or the root of its chain, is bound by a
    /// `lambda` or comprehension around the call, which starts at the byte
    /// `at`; see [`Self::expression_binding`].
    fn bound_in_expression(&self, callee: &Callee, at: usize) -> bool {
        let root = match callee {
            Callee::Identifier { name } => name.as_str(),
            Callee::Member { object, .. } => match object.first() {
                Some(first) => first.as_str(),
                None => return false,
            },
        };
        self.expression_binding(root, at).is_some()
    }

    /// Whether a `lambda` body or a generator expression around `call`,
    /// inside its nearest `def` or `class`, holds it (issue #163).
    ///
    /// `def v(): return (lambda: load())` and `def v(): return (load() for _ in x)`
    /// make no call to `load` themselves: the call runs only if the caller of
    /// `v` invokes the lambda or iterates the generator. A generator's first
    /// iterable is evaluated where it is written, and so is a `lambda`'s
    /// parameter default; a list, set or dict comprehension runs at once.
    fn deferred(&self, call: Node<'_>) -> bool {
        count_frame_read();
        self.frames
            .last()
            .is_some_and(|f| defers(f.node, call).unwrap_or(f.deferred_below))
    }

    /// Extracts from one node and schedules, in order, what follows it.
    fn visit(&mut self, node: Node<'a>, next: &mut Vec<Step<'a>>) {
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                let before = self.analysis.imports.len();
                self.extract_import(node);
                self.record_imported_options(before..self.analysis.imports.len(), node);
                return; // specifier strings belong to the Import, not to `strings`
            }
            "decorated_definition" => {
                self.extract_decorated(node, next);
                return;
            }
            "function_definition" => {
                self.extract_function(node, Vec::new(), next);
                return;
            }
            "class_definition" => {
                self.extract_class(node, Vec::new(), next);
                return;
            }
            "assignment" => {
                self.extract_assignment(node);
                self.note_methods_set(node);
                self.note_classes_handed_on(node);
                self.record_assignment_bindings(node);
                self.note_attributes_set(node.child_by_field_name("left"));
            }
            "augmented_assignment" => {
                self.extract_augmented_assignment(node);
                self.record_target_field(node, "left");
                self.note_classes_handed_on(node);
                self.note_attributes_set(node.child_by_field_name("left"));
            }
            "attribute" => {
                self.note_classes_handed_on(node);
                self.note_overrides(node);
            }
            "expression_list" | "list" | "tuple" | "set" | "pair" => {
                self.note_classes_handed_on(node);
            }
            "type_alias_statement" => self.extract_type_alias(node),
            "for_statement" => {
                self.record_target_field(node, "left");
                self.note_attributes_set(node.child_by_field_name("left"));
            }
            "as_pattern" | "except_clause" => {
                self.record_target_field(node, "alias");
                self.hold_with_target(node);
                self.note_attributes_set(node.child_by_field_name("alias"));
            }
            "named_expression" => self.record_target_field(node, "name"),
            "delete_statement" => self.extract_deletion(node),
            "global_statement" => self.record_global(node),
            "nonlocal_statement" => self.record_nonlocal(node),
            "return_statement" => {
                self.returns.push(node);
                self.note_settings_returned(node);
            }
            "if_statement" => {
                self.record_type_checking_block(node);
                self.note_choice(node);
            }
            "match_statement" => self.note_choice(node),
            "case_clause" => self.record_case_captures(node),
            "call" => {
                self.extract_call(node);
                self.note_setattr(node);
                self.note_classes_handed_on(node);
                self.note_expression_names(node);
            }
            "string" => {
                if self.concat_depth == 0 {
                    self.extract_string(node);
                }
                // Descend anyway: f-string substitutions may contain calls.
            }
            // The guard has a side effect (recording the fact) by design: the
            // arm only fires when a concatenation was actually recorded.
            "binary_operator" if self.concat_depth == 0 && self.extract_concatenation(node) => {
                self.concat_depth += 1;
                next.push(Step::Children(node));
                next.push(Step::LeaveConcat);
                return;
            }
            _ => {}
        }
        next.push(Step::Children(node));
    }

    fn text(&self, node: Node<'_>) -> String {
        text_of(node, self.source)
    }

    /// [`Self::text`], not copied.
    fn slice(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or_default()
    }

    // ── Imports ──────────────────────────────────────────────────────

    /// A module name as Python reads it: `from . models import X` and
    /// `import a . b` name `.models` and `a.b`. Spaces, and a backslash that
    /// continues the line, may stand around each dot.
    fn module_name(&self, node: Node<'_>) -> String {
        let mut name = self.text(node);
        name.retain(|c| !c.is_whitespace() && c != '\\');
        name
    }

    fn extract_import(&mut self, node: Node<'_>) {
        let span = span_of(node, self.source);

        if node.kind() == "import_statement" {
            // `import a.b`, `import a as b`, `import a, b`
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                let (module, alias) = match child.kind() {
                    "dotted_name" | "identifier" => (self.module_name(child), None),
                    "aliased_import" => {
                        let name = child
                            .child_by_field_name("name")
                            .map(|n| self.module_name(n))
                            .unwrap_or_default();
                        let alias = child.child_by_field_name("alias").map(|n| self.text(n));
                        (name, alias)
                    }
                    _ => continue,
                };
                if module.is_empty() {
                    continue;
                }
                self.analysis.imports.push(Import {
                    specifier: module,
                    // `import x as y` binds the module itself, which is what a
                    // namespace import means in the shared model.
                    default_name: None,
                    namespace_name: alias,
                    named: Vec::new(),
                    type_only: false,
                    span,
                });
            }
            return;
        }

        // `from <module> import <names>` — including relative forms.
        let module_node = node.child_by_field_name("module_name");
        let specifier = module_node.map(|n| self.module_name(n)).unwrap_or_default();
        // A bare `from . import x` has relative dots but no module name.
        let specifier = if specifier.is_empty() {
            relative_prefix(node, self.source)
        } else {
            specifier
        };

        let mut import = Import {
            specifier,
            default_name: None,
            namespace_name: None,
            named: Vec::new(),
            type_only: false,
            span,
        };

        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if Some(child) == module_node {
                continue;
            }
            match child.kind() {
                "wildcard_import" => {
                    // `from x import *`: the shared model's namespace binding
                    // is the closest true statement — every public name is
                    // bound, and no individual name is known.
                    import.namespace_name = Some("*".to_owned());
                }
                "dotted_name" | "identifier" => {
                    import.named.push(NamedImport {
                        imported: self.text(child),
                        local: None,
                    });
                }
                "aliased_import" => {
                    let imported = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n))
                        .unwrap_or_default();
                    let local = child.child_by_field_name("alias").map(|n| self.text(n));
                    if !imported.is_empty() {
                        import.named.push(NamedImport { imported, local });
                    }
                }
                _ => {}
            }
        }
        self.analysis.imports.push(import);
    }

    // ── Symbols and decorators ───────────────────────────────────────

    fn extract_decorated(&mut self, node: Node<'a>, next: &mut Vec<Step<'a>>) {
        let mut decorators = Vec::new();
        let mut nodes = Vec::new();
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "decorator" {
                nodes.push(child);
                if let Some(name) = self.decorator_callee(child) {
                    decorators.push(name);
                }
                self.extract_route_decorator(child, node);
            }
        }

        if let Some(definition) = node.child_by_field_name("definition") {
            match definition.kind() {
                "function_definition" => {
                    self.note_view_methods(&nodes, definition);
                    self.depends.decorated.push(node);
                    self.extract_function(definition, decorators, next);
                }
                "class_definition" => self.extract_class(definition, decorators, next),
                _ => next.push(Step::Visit(definition)),
            }
        }
    }

    /// `@app.get("/x")` → `app.get`; `@staticmethod` → `staticmethod`.
    fn decorator_callee(&self, decorator: Node<'_>) -> Option<String> {
        let mut cursor = decorator.walk();
        let inner = decorator.named_children(&mut cursor).next()?;
        let target = if inner.kind() == "call" {
            inner.child_by_field_name("function")?
        } else {
            inner
        };
        match target.kind() {
            "identifier" | "attribute" | "dotted_name" => Some(self.text(target)),
            _ => None,
        }
    }

    fn extract_function(
        &mut self,
        node: Node<'a>,
        decorators: Vec<String>,
        next: &mut Vec<Step<'a>>,
    ) {
        let Some(name_node) = node.child_by_field_name("name") else {
            next.push(Step::Children(node));
            return;
        };
        let name = self.text(name_node);
        // A `def` directly inside a class body is a method.
        let kind = if Self::in_class_body(node) {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let is_async =
            node.prev_sibling().is_some_and(|s| s.kind() == "async") || node_has_async(node);

        self.push_symbol(kind, &name, is_async, decorators, node);
        self.record_parameters(node, &name);
        self.depends.functions.push(node);
        self.scope.push(name);
        if let Some(body) = node.child_by_field_name("body") {
            next.push(Step::Children(body));
        }
        next.push(Step::LeaveScope);
    }

    fn extract_class<'t>(
        &mut self,
        node: Node<'t>,
        decorators: Vec<String>,
        next: &mut Vec<Step<'t>>,
    ) {
        let Some(name_node) = node.child_by_field_name("name") else {
            next.push(Step::Children(node));
            return;
        };
        let name = self.text(name_node);
        // `class Meta` under `if`: which one the model has is not known.
        if !Self::in_class_body(node) && !self.is_beside_a_checker_only_block(node) {
            self.record_unread_name(&name, name_node);
        }
        let bases = self.class_bases(node);
        self.push_symbol_with_bases(SymbolKind::Class, &name, false, decorators, bases, node);
        let other_bases = self.other_bases(node);
        if let Some(symbol) = self.analysis.symbols.last_mut() {
            symbol.other_bases = other_bases;
        }
        self.keep_class_keys(node);
        self.keep_class_table(node);
        self.keep_class_methods(node);
        self.keep_setting_class(node);
        self.note_metaclass(node);
        self.scope.push(name);
        if let Some(body) = node.child_by_field_name("body") {
            next.push(Step::Children(body));
        }
        next.push(Step::LeaveScope);
    }

    // ── Name bindings (issue #167) ───────────────────────────────────

    /// The scope a binding in the node being visited belongs to.
    ///
    /// The nearest enclosing `def` or `class` decides. A name bound in a class
    /// body is a class attribute: it is not a local of the function around the
    /// class, and the class's methods do not see it either. Comprehensions and
    /// lambdas are looked through, so a binding in one is credited to the
    /// function around it — wider than Python's own scope, which can only hide
    /// more accesses, never claim one.
    fn binding_owner(&self) -> Owner {
        count_frame_read();
        let definition = self
            .frames
            .last()
            .and_then(|f| f.definition)
            .map(|d| self.frames[d].node);
        self.owner(definition)
    }

    /// The [`Owner`] a `def` or `class` makes of what binds in it; `None`
    /// is the module.
    fn owner(&self, definition: Option<Node<'_>>) -> Owner {
        let Some(owner) = definition else {
            return Owner::File;
        };
        // The walker opened this definition's scope, unless it had no name
        // to open it with. Then the binding is treated as visible file-wide.
        let opened = owner
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .filter(|n| self.scope.last() == Some(n));
        match owner.kind() {
            "function_definition" => opened.map_or(Owner::File, Owner::Function),
            "class_definition" => opened.map_or(Owner::File, Owner::Class),
            _ => Owner::File,
        }
    }

    /// Records a binding a statement makes, for the module's importers too
    /// when it is the module's own.
    fn push_binding(&mut self, name: String, owner: &Owner, node: Node<'_>) {
        if matches!(owner, Owner::File) {
            self.analysis.module_facts.bindings.push(NameBinding {
                name: name.clone(),
                function: None,
                class: None,
                span: span_of(node, self.source),
            });
        }
        // A parameter is bound while the method's own frame is not open yet.
        if matches!(owner, Owner::Class(_)) {
            self.record_unread_name(&name, node);
        }
        self.push_local_binding(name, owner, node);
    }

    /// [`Self::push_binding`], for a binding of an expression's own: a
    /// comprehension at module scope leaves its target bound to nothing.
    fn push_local_binding(&mut self, name: String, owner: &Owner, node: Node<'_>) {
        let (function, class) = match owner {
            Owner::File => (None, None),
            Owner::Function(f) => (Some(f.clone()), None),
            Owner::Class(c) => (None, Some(c.clone())),
        };
        self.analysis.name_bindings.push(NameBinding {
            name,
            function,
            class,
            span: span_of(node, self.source),
        });
    }

    /// Every name an assignment binds, except the module- and class-scope
    /// plain names [`Self::extract_assignment`] already recorded as variables.
    fn record_assignment_bindings(&mut self, node: Node<'a>) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let owner = self.binding_owner();
        if left.kind() == "identifier" {
            let says = node.child_by_field_name("type");
            if self.scope.is_empty() {
                let says = says.or_else(|| node.child_by_field_name("right"));
                self.module_held.extend(says.map(|says| (left, says)));
            } else {
                self.hold(left, says);
            }
            if let Some(right) = node.child_by_field_name("right") {
                if self.scope.is_empty() {
                    self.depends.values.push([node, left, right]);
                    self.keep_annotated(left, right);
                    self.keep_model_options(unwrap_python_value(right));
                    self.keep_stated_value(left, right);
                    let value = self.router_value(right);
                    if value != RouterValue::default() {
                        self.analysis.router_facts.bindings.push(RouterBinding {
                            name: self.text(left),
                            span: span_of(left, self.source),
                            source: RouterBindingSource::Assigned(value),
                        });
                    }
                } else {
                    self.assigned.push((span_of(left, self.source), right));
                }
            }
        }
        let already_a_variable = left.kind() == "identifier"
            && !matches!(owner, Owner::Function(_))
            && (self.scope.is_empty() || Self::is_class_attribute(node));
        if !already_a_variable {
            self.record_targets(left, &owner);
        }
    }

    /// Keeps what the call a module-level name is assigned says about a
    /// database object's models; see [`ModelOption`].
    fn keep_model_options(&mut self, value: Node<'_>) {
        let Some(arguments) = value
            .child_by_field_name("arguments")
            .filter(|_| value.kind() == "call")
        else {
            return;
        };
        let mut cursor = arguments.walk();
        for argument in arguments.named_children(&mut cursor) {
            let field = |name| argument.child_by_field_name(name);
            let (name, given) = match argument.kind() {
                "dictionary_splat" => ("**", None),
                "keyword_argument" => match field("name").map(|name| self.slice(name)) {
                    Some(name @ ("model_class" | "disable_autonaming")) => (name, field("value")),
                    _ => continue,
                },
                _ => continue,
            };
            let given = given.and_then(|given| match given.kind() {
                "true" | "false" => Some(self.text(given)),
                _ => dotted_name(given, self.source),
            });
            self.analysis.module_facts.model_options.push(ModelOption {
                call: span_of(value, self.source),
                name: name.to_owned(),
                value: given,
            });
        }
    }

    /// Keeps what the resolver needs to say which router a name refers to
    /// (#250, #251), before [`keep_bindings_calls_go_through`] drops the
    /// bindings no call goes through.
    ///
    /// A file that neither declares, includes, returns nor decorates with a
    /// router keeps only its module-level assignments: a package's
    /// `router = views.router` hands a router on, and says so nowhere else.
    fn keep_router_facts(&mut self) {
        let returned: Vec<_> = std::mem::take(&mut self.returns)
            .into_iter()
            .map(|statement| {
                let mut cursor = statement.walk();
                let value = statement
                    .named_children(&mut cursor)
                    .find(|n| n.kind() != "comment");
                (statement, value.map(unwrap_python_value))
            })
            .collect();
        let returns_restx = self.keep_returned_restx(&returned);
        let hands_out_router =
            |value: Node<'_>| match (value.kind(), value.child_by_field_name("function")) {
                ("call", Some(function)) => {
                    let callee = self.slice(function);
                    callee.ends_with("Router") || callee.ends_with("Blueprint")
                }
                ("identifier" | "attribute", _) => {
                    let name = self.slice(value);
                    name.ends_with("router") || is_named_as_a_blueprint(name)
                }
                _ => false,
            };
        let uses_routers = returns_restx
            || !self.analysis.routers.is_empty()
            || !self.analysis.router_inclusions.is_empty()
            || self.analysis.routes.iter().any(|r| r.receiver.is_some())
            || returned
                .iter()
                .filter_map(|(_, value)| *value)
                .any(hands_out_router);
        let values = std::mem::take(&mut self.values);
        let calls = std::mem::take(&mut self.calls);
        let imported = self.imported_names();
        let referenced = self.references(&values, uses_routers, &imported);
        // Which calls may pass one is told from where the names that count are,
        // without looking into each call.
        let telling = places(&values, |node| is_named_as_a_router(self.slice(node)));
        let from_imports = places(&values, |node| {
            imported.contains(first_name(self.slice(node)))
        });
        let passed: Vec<_> = calls
            .into_iter()
            .filter(|[_, callee, arguments]| {
                uses_routers
                    || self.initialises(*callee)
                    || holds_one(&telling, *arguments)
                    || (holds_one(&from_imports, *arguments)
                        && imported.contains(first_name(self.slice(*callee))))
            })
            .filter_map(|call| {
                let any = uses_routers || self.initialises(call[1]);
                self.passed(call, any, &imported)
            })
            .collect();
        self.analysis.router_facts.referenced = referenced;
        if !uses_routers && passed.is_empty() {
            return;
        }
        self.analysis.router_facts.passed = passed;
        self.analysis.router_facts.parameters = std::mem::take(&mut self.parameters);
        let returns = returned
            .into_iter()
            .map(|(statement, value)| RouterReturn {
                value: value.map_or_else(RouterValue::default, |v| self.router_value(v)),
                span: span_of(statement, self.source),
            })
            .collect();
        let values: std::collections::HashMap<_, _> = self.assigned.iter().copied().collect();
        let mut bindings = Vec::new();
        for binding in &self.analysis.name_bindings {
            if binding.class.is_some() {
                continue;
            }
            let source = if binding.function.is_none() {
                RouterBindingSource::Global
            } else if let Some(value) = values.get(&binding.span) {
                RouterBindingSource::Assigned(self.router_value(*value))
            } else if self.router_parameters.contains(&binding.span) {
                RouterBindingSource::RouterParameter
            } else {
                RouterBindingSource::Unread
            };
            bindings.push(RouterBinding {
                name: binding.name.clone(),
                span: binding.span,
                source,
            });
        }
        self.analysis.router_facts.returns = returns;
        self.analysis.router_facts.bindings.extend(bindings);
    }

    /// Whether `callee` is `api.init_app`, which is given an application or a
    /// blueprint whatever that is called (#326).
    fn initialises(&self, callee: Node<'_>) -> bool {
        self.slice(callee).ends_with(".init_app")
    }

    /// What `call` passes. `None` when nothing it passes is named as a router
    /// or an application, or is, like the function, one of the names in
    /// `imported`; unless `any` is wanted.
    fn passed(
        &self,
        [call, callee, list]: [Node<'_>; 3],
        any: bool,
        imported: &std::collections::HashSet<&str>,
    ) -> Option<RouterArguments> {
        // `f(x for x in y)`: the argument is the generator itself.
        if list.named_child_count() == 0 || list.kind() != "argument_list" {
            return None;
        }
        let mut cursor = list.walk();
        let arguments: Vec<_> = list
            .named_children(&mut cursor)
            .filter(|a| a.kind() != "comment")
            .collect();
        let is_name = |node: Node<'_>| self.name_kinds.contains(&node.kind_id());
        let from_import = |text: &str| imported.contains(text.split('.').next().unwrap_or(text));
        let calls_import = !any && is_name(callee) && from_import(self.slice(callee));
        let named_so = |argument: &Node<'_>| {
            let value = if is_name(*argument) {
                *argument
            } else {
                match argument.child_by_field_name("value") {
                    Some(value) if is_name(value) => value,
                    _ => return false,
                }
            };
            let text = self.slice(value);
            is_named_as_a_router(text) || (calls_import && from_import(text))
        };
        if !any && !arguments.iter().any(named_so) {
            return None;
        }
        let mut passed = RouterArguments {
            call: span_of(call, self.source),
            positional: Vec::new(),
            keywords: Vec::new(),
            unpacked: false,
        };
        for argument in arguments {
            match argument.kind() {
                "list_splat" | "dictionary_splat" => passed.unpacked = true,
                "keyword_argument" => {
                    let name = argument.child_by_field_name("name")?;
                    let value = argument.child_by_field_name("value")?;
                    let value = self.router_value(value);
                    passed.keywords.push((self.text(name), value));
                }
                _ => passed.positional.push(self.router_value(argument)),
            }
        }
        Some(passed)
    }

    /// The names the file's imports bind; `a` for `import a.b`.
    fn imported_names(&self) -> std::collections::HashSet<&str> {
        self.analysis
            .imports
            .iter()
            .flat_map(|import| {
                let module = import.namespace_name.as_deref().unwrap_or_else(|| {
                    let specifier = import.specifier.as_str();
                    specifier.split('.').next().unwrap_or(specifier)
                });
                let named = import.named.iter();
                named
                    .map(|n| n.local.as_deref().unwrap_or(&n.imported))
                    .chain(import.named.is_empty().then_some(module))
            })
            .collect()
    }

    /// The names among `values` that may be a function's: those the file
    /// imports or, when `any` is wanted, all.
    fn references(
        &self,
        values: &[Node<'_>],
        any: bool,
        imported: &std::collections::HashSet<&str>,
    ) -> Vec<RouterReference> {
        values
            .iter()
            .filter(|node| any || imported.contains(first_name(self.slice(**node))))
            .filter_map(|node| {
                let name = self.dotted(*node)?;
                let last = name.rsplit('.').next().unwrap_or(&name);
                (!last.starts_with(char::is_uppercase)).then(|| RouterReference {
                    name: name.clone(),
                    span: span_of(*node, self.source),
                })
            })
            .collect()
    }

    /// How far an expression that may produce a router can be followed.
    fn router_value(&self, node: Node<'_>) -> RouterValue {
        let node = unwrap_python_value(node);
        if let Some(name) = self.dotted(node) {
            return RouterValue::Name(name);
        }
        if let Some((callee, arguments)) = self.call_parts(node) {
            return RouterValue::Call { callee, arguments };
        }
        if node.kind() == "attribute" {
            if let (Some((callee, arguments)), Some(attribute)) = (
                node.child_by_field_name("object")
                    .and_then(|object| self.call_parts(object)),
                node.child_by_field_name("attribute"),
            ) {
                return RouterValue::CallAttribute {
                    callee,
                    arguments,
                    attribute: self.text(attribute),
                };
            }
        }
        RouterValue::Expression(self.names_in(node))
    }

    /// The dotted callee of a call and the names in its arguments. A generic
    /// class is called through a subscript, `FastAPIUsers[User, int](...)`,
    /// and is named without it.
    fn call_parts(&self, node: Node<'_>) -> Option<(String, RouterNames)> {
        if node.kind() != "call" {
            return None;
        }
        let mut callee = node.child_by_field_name("function")?;
        if callee.kind() == "subscript" {
            callee = callee.child_by_field_name("value")?;
        }
        let arguments = node.child_by_field_name("arguments");
        Some((
            self.dotted(callee)?,
            arguments.map_or_else(RouterNames::default, |a| self.names_in(a)),
        ))
    }

    /// Every name and unbroken attribute chain under `node`, last first. A
    /// keyword argument's keyword is not one.
    ///
    /// Each stretch of the source is read once, but for one a missing name is
    /// at the edge of. What is inside an expression already read is a part of
    /// its names, because an expression comes before those in it and nothing is
    /// left out between the two: only a name is not looked into, and no
    /// expression is inside a name. Reading each of
    /// `q(q(q(…)))` by itself takes time and memory with the square of the
    /// depth.
    fn names_in(&self, node: Node<'_>) -> RouterNames {
        let (start, end) = (node.start_byte(), node.end_byte());
        let mut read = self.names_read.borrow_mut();
        if let Some((_, around)) = read.range(..=start).next_back() {
            if end <= around.end {
                return around
                    .within(start, end)
                    .unwrap_or_else(|| self.read_names(node).all());
            }
        }
        // What was read of its parts is not needed beside the whole.
        while let Some((&part, _)) = read.range(start..end).next() {
            read.remove(&part);
        }
        let names = self.read_names(node);
        let all = names.all();
        read.insert(start, names);
        all
    }

    /// Reads every name and unbroken attribute chain under `node`.
    fn read_names(&self, node: Node<'_>) -> NamesOf {
        let mut names = Vec::new();
        // One cursor for the whole subtree: asking each node for its children
        // costs several times as much.
        let mut cursor = node.walk();
        loop {
            let name = self.dotted(cursor.node());
            let looked_into = name.is_none();
            if let Some(name) = name {
                count_name_read();
                names.push((cursor.node().start_byte(), name));
            }
            if looked_into {
                let keyword = cursor.node().kind_id() == self.keyword_kind;
                if cursor.goto_first_child() {
                    // From the keyword to the `=` after it.
                    if keyword {
                        cursor.goto_next_sibling();
                    }
                    continue;
                }
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return NamesOf::new(node.end_byte(), names);
                }
            }
        }
    }

    /// A name or an unbroken attribute chain, dotted.
    fn dotted(&self, node: Node<'_>) -> Option<String> {
        if !self.name_kinds.contains(&node.kind_id()) {
            return None;
        }
        let text = self.slice(node);
        if is_plain_chain(text) {
            return Some(text.to_owned());
        }
        Some(match self.callee_shape(node)? {
            Callee::Identifier { name } => name,
            Callee::Member { object, property } => format!("{}.{property}", object.join(".")),
        })
    }

    /// The names bound by the target in one field of `node`.
    fn record_target_field(&mut self, node: Node<'_>, field: &str) {
        if let Some(target) = node.child_by_field_name(field) {
            let owner = self.binding_owner();
            self.record_targets(target, &owner);
        }
    }

    /// Records the names a binding target binds.
    fn record_targets(&mut self, target: Node<'_>, owner: &Owner) {
        for name in target_names(target) {
            self.push_binding(self.text(name), owner, name);
        }
    }

    /// The names a `case` pattern captures: `case BASE:`, `case [BASE, *_]:`,
    /// `case {"b": BASE}:`, `case Point(x=BASE):`, `case _ as BASE:`,
    /// `case A | BASE:`, `case [*rest]:` (#172 review).
    ///
    /// A bare name is a capture; a dotted one (`case Consts.BASE:`) is a value
    /// compared against, the class of a class pattern is looked up, and the
    /// wildcard `_` binds nothing.
    fn record_case_captures(&mut self, clause: Node<'_>) {
        let owner = self.binding_owner();
        let mut cursor = clause.walk();
        let mut stack: Vec<Node<'_>> = clause
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "case_pattern")
            .collect();
        let mut captures = Vec::new();
        while let Some(node) = stack.pop() {
            match node.kind() {
                "dotted_name" => {
                    let is_class = parent_of(node).is_some_and(|p| p.kind() == "class_pattern");
                    if !is_class && node.named_child_count() == 1 {
                        captures.extend(node.named_child(0));
                    }
                }
                "as_pattern" | "splat_pattern" => {
                    let mut cursor = node.walk();
                    for child in node.named_children(&mut cursor) {
                        if child.kind() == "identifier" {
                            captures.push(child);
                        } else {
                            stack.push(child);
                        }
                    }
                }
                _ => {
                    let mut cursor = node.walk();
                    stack.extend(node.named_children(&mut cursor));
                }
            }
        }
        for capture in captures {
            let name = self.text(capture);
            if name != "_" {
                self.push_binding(name, &owner, capture);
            }
        }
    }

    /// `global Part` in a function: what the function then assigns rebinds
    /// the module's name, which every function in the file sees.
    fn record_global(&mut self, node: Node<'_>) {
        if !matches!(self.binding_owner(), Owner::Function(_)) {
            return; // outside a function `global` binds nothing new
        }
        let mut cursor = node.walk();
        let names: Vec<_> = node
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "identifier")
            .collect();
        for name in names {
            self.push_binding(self.text(name), &Owner::File, name);
        }
    }

    /// `nonlocal a, b`.
    fn record_nonlocal(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for name in node.named_children(&mut cursor) {
            if name.kind() == "identifier" {
                let name = (self.text(name), span_of(name, self.source));
                self.nonlocals.push(name);
            }
        }
    }

    /// A function's parameters are locals of it: `x`, `x=1`, `x: int`,
    /// `x: int = 1`, `*x`, `**x`, `*x: int`.
    fn record_parameters(&mut self, function: Node<'a>, name: &str) {
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = parameters.walk();
        let parameters: Vec<_> = parameters.named_children(&mut cursor).collect();
        // How many positional arguments come before; `None` after a `*`.
        let mut before = Some(0);
        for parameter in parameters {
            let mut target = match parameter.kind() {
                "default_parameter" | "typed_default_parameter" => {
                    parameter.child_by_field_name("name")
                }
                // The name, or its splat, comes before the annotation.
                "typed_parameter" => parameter.named_child(0),
                _ => Some(parameter),
            };
            let mut takes_one = true;
            while let Some(splat) = target
                .filter(|t| matches!(t.kind(), "list_splat_pattern" | "dictionary_splat_pattern"))
            {
                target = splat.named_child(0);
                takes_one = false;
            }
            if !takes_one || parameter.kind() == "keyword_separator" {
                before = None;
            }
            if let Some(identifier) = target.filter(|t| t.kind() == "identifier") {
                if takes_one {
                    self.parameters.push(RouterParameter {
                        span: span_of(identifier, self.source),
                        position: before,
                    });
                    before = before.map(|n| n + 1);
                }
                self.hold(identifier, parameter.child_by_field_name("type"));
                // `r: APIRouter`, `r: "APIRouter"`, `r: APIRouter | None`.
                if parameter.child_by_field_name("type").is_some_and(|t| {
                    self.text(t)
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|word| word.ends_with("Router") || self.names_a_blueprint(word))
                }) {
                    self.router_parameters
                        .push(span_of(identifier, self.source));
                }
                self.push_binding(
                    self.text(identifier),
                    &Owner::Function(name.to_owned()),
                    identifier,
                );
            }
        }
    }

    /// Is this assignment a class-body attribute?
    ///
    /// An assignment nests one level deeper than a definition — through an
    /// `expression_statement` — so it needs its own check rather than reusing
    /// [`Self::in_class_body`].
    fn is_class_attribute(node: Node<'_>) -> bool {
        let mut current = node;
        // Walk out of the statement wrapper, then the block, to the owner.
        for _ in 0..3 {
            let Some(parent) = parent_of(current) else {
                return false;
            };
            if parent.kind() == "class_definition" {
                return true;
            }
            current = parent;
        }
        false
    }

    /// Does the node being visited run in a class body, at any depth of `if`,
    /// `try` and the like, and not in a function?
    fn is_in_class_body(&self) -> bool {
        count_frame_read();
        self.frames
            .last()
            .and_then(|f| f.boundary)
            .is_some_and(|b| self.frames[b].node.kind() == "class_definition")
    }

    /// Is this definition's immediate parent a class body?
    fn in_class_body(node: Node<'_>) -> bool {
        let mut current = node;
        // Step over a wrapping decorated_definition.
        if let Some(parent) = parent_of(current) {
            if parent.kind() == "decorated_definition" {
                current = parent;
            }
        }
        parent_of(current)
            .and_then(parent_of)
            .is_some_and(|p| p.kind() == "class_definition")
    }

    /// Is this class in the `else` of an `if TYPE_CHECKING:` that is itself
    /// directly in a class body? That branch is the one that always runs.
    fn is_beside_a_checker_only_block(&self, class: Node<'_>) -> bool {
        let Some(statement) = parent_if(class, "block")
            .and_then(|block| parent_if(block, "else_clause"))
            .and_then(|clause| parent_if(clause, "if_statement"))
        else {
            return false;
        };
        let mut cursor = statement.walk();
        let has_elif = statement
            .named_children(&mut cursor)
            .any(|c| c.kind() == "elif_clause");
        let Some(guard) = self.type_checking_guard(statement).filter(|_| !has_elif) else {
            return false;
        };
        let root = guard.split('.').next().unwrap_or(&guard);
        let is_typings = self.analysis.imports.iter().any(|import| {
            matches!(import.specifier.as_str(), "typing" | "typing_extensions")
                && match import.namespace_name.as_deref() {
                    Some(alias) => alias == root,
                    None if import.named.is_empty() => import.specifier == root,
                    None => import
                        .named
                        .iter()
                        .any(|n| n.local.as_deref().unwrap_or(&n.imported) == root),
                }
        });
        is_typings
            && parent_if(statement, "block")
                .and_then(|block| parent_if(block, "class_definition"))
                .is_some()
    }

    /// `index.methods = ["GET", "POST"]`, which Flask reads (#343).
    fn note_methods_set(&mut self, assignment: Node<'_>) {
        let target = assignment.child_by_field_name("left");
        let target = target.and_then(|target| self.dotted(target));
        if let Some(function) = target.as_ref().and_then(|t| t.strip_suffix(".methods")) {
            let name = function.rsplit('.').next().unwrap_or(function).to_owned();
            self.analysis.module_facts.methods_set_on.push(name);
        }
    }

    fn extract_assignment(&mut self, node: Node<'_>) {
        // Module scope, or a class body. A class-body assignment is
        // declarative metadata — `__tablename__ = "orders"`, Django's
        // `db_table` — and reading it is the difference between resolving a
        // table and guessing which string in a class happens to be one.
        //
        // Assignments inside a function are still skipped: a local's value
        // depends on control flow this analysis does not model.
        if !self.scope.is_empty() && !Self::is_class_attribute(node) {
            // An application or a router built in a function is declared all
            // the same, and so is one a method stores on its instance. The
            // routes on it are served under its prefix and its mounts, not at
            // the path in their decorator (issues #189 and #251).
            if let Some(name) = node
                .child_by_field_name("left")
                .filter(|_| {
                    let right = node.child_by_field_name("right");
                    right.is_some_and(|right| right.kind() == "call")
                })
                .and_then(|left| self.dotted(left))
                .filter(|name| {
                    name.split_once('.')
                        .is_none_or(|(of, rest)| of == "self" && !rest.contains('.'))
                })
            {
                self.extract_router_declaration(node, &name);
            }
            return;
        }
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        if left.kind() != "identifier" {
            return; // Tuple/attribute targets are not recorded in M02
        }
        let name = self.text(left);

        self.extract_router_declaration(node, &name);

        if let (true, Some(right)) = (self.scope.is_empty(), node.child_by_field_name("right")) {
            self.note_list_parts(&name, right, true);
        }
        if name == "urlpatterns" && self.scope.is_empty() {
            if let Some(right) = node.child_by_field_name("right") {
                self.extract_urlpatterns_spreads(right);
            }
        }
        if name == "__all__" && self.scope.is_empty() {
            if let Some(right) = node.child_by_field_name("right") {
                self.collect_dunder_all(right);
            }
        }
        self.push_symbol(SymbolKind::Variable, &name, false, Vec::new(), node);
        if let (Some(symbol), Some(right)) = (
            self.analysis.symbols.last_mut(),
            node.child_by_field_name("right"),
        ) {
            let value = unwrap_python_value(right);
            symbol.value_span = Some(span_of(value, self.source));
            // The grammar's own boolean nodes, so `True` cannot be a rebound
            // name: Python 3 makes both keywords.
            symbol.value_bool = match value.kind() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
            symbol.assigned = assigned_value(value, self.source);
        }
    }

    /// Records, with no value, a value-decided name the node being visited
    /// binds or deletes in a class body; see [`VALUE_DECIDED_NAMES`].
    fn record_unread_name(&mut self, name: &str, node: Node<'_>) {
        let decides = VALUE_DECIDED_NAMES.contains(&name)
            || (APP_CONFIG_NAMES.contains(&name)
                && self.analysis.path.rsplit('/').next() == Some("apps.py"));
        if decides && self.is_in_class_body() {
            self.push_symbol(SymbolKind::Variable, name, false, Vec::new(), node);
        }
    }

    /// `del db_table` in a class body: what the class had bound is gone.
    fn extract_deletion(&mut self, node: Node<'_>) {
        if !self.is_in_class_body() {
            return;
        }
        let mut cursor = node.walk();
        let targets: Vec<_> = node.named_children(&mut cursor).collect();
        for name in targets.into_iter().flat_map(target_names) {
            self.record_unread_name(self.slice(name), name);
        }
    }

    /// `from names import ORDERS as db_table` in a class body.
    fn record_imported_options(&mut self, imports: std::ops::Range<usize>, node: Node<'_>) {
        if !self.is_in_class_body() {
            return;
        }
        let bound: Vec<String> = self.analysis.imports[imports]
            .iter()
            .flat_map(|import| {
                let named = import.named.iter();
                named
                    .map(|n| n.local.as_ref().unwrap_or(&n.imported))
                    .chain(&import.namespace_name)
            })
            .cloned()
            .collect();
        for name in bound {
            self.record_unread_name(&name, node);
        }
    }

    /// `urlpatterns += [...]` or `urlpatterns += api_urls` at module scope.
    /// Nothing else an augmented assignment does is recorded here: it declares
    /// no new name.
    fn extract_augmented_assignment(&mut self, node: Node<'_>) {
        if !self.scope.is_empty() {
            return;
        }
        if let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) {
            if left.kind() == "identifier" {
                let list = self.text(left);
                self.note_list_parts(&list, right, false);
            }
        }
        let is_urlpatterns = node
            .child_by_field_name("left")
            .is_some_and(|l| l.kind() == "identifier" && self.text(l) == "urlpatterns");
        if !is_urlpatterns {
            return;
        }
        if let Some(right) = node.child_by_field_name("right") {
            self.extract_urlpatterns_spreads(right);
        }
    }

    /// Notes what `value` adds to the list `list`: each operand of a `+`, in
    /// order. `starts` is whether the first of them starts the list.
    ///
    /// With a stack of its own: what is generated may be nested thousands deep.
    fn note_list_parts(&mut self, list: &str, value: Node<'_>, mut starts: bool) {
        // `None` is where what follows starts the list again.
        let mut waiting = vec![Some(value)];
        while let Some(next) = waiting.pop() {
            let Some(value) = next.map(unwrap_python_value) else {
                starts = true;
                continue;
            };
            match value.kind() {
                "binary_operator" if is_plus_operator(value, self.source) => {
                    waiting.push(value.child_by_field_name("right"));
                    waiting.push(value.child_by_field_name("left"));
                }
                "string" | "concatenated_string" | "integer" | "dictionary" => {}
                // One or the other is there, so neither comes before the other:
                // `a if X else b`, and `X and a or b`.
                "conditional_expression" | "boolean_operator" => {
                    let mut cursor = value.walk();
                    let branches: Vec<_> = value.named_children(&mut cursor).collect();
                    waiting.push(None);
                    for branch in branches.into_iter().rev() {
                        waiting.extend([Some(branch), None]);
                    }
                }
                // `urlpatterns = urlpatterns + […]` goes on with the list, and
                // `urlpatterns = […] + urlpatterns` has put its own in front.
                "identifier" if self.text(value) == list => starts = false,
                _ => {
                    let span = span_of(value, self.source);
                    self.analysis.module_facts.url_list_parts.push(ListPart {
                        list: list.to_owned(),
                        starts: std::mem::take(&mut starts),
                        span,
                    });
                }
            }
        }
    }

    /// Forgets the parts of a module-scope list that is put into another order,
    /// so that the order of its entries is not known: `urlpatterns.sort(…)`,
    /// `urlpatterns.reverse()`, and what `sorted` and `reversed` are given.
    fn forget_reordered_lists(&mut self, callee: &Callee, call: Node<'_>) {
        if !self.scope.is_empty() || self.analysis.module_facts.url_list_parts.is_empty() {
            return;
        }
        let mut lists = std::collections::HashSet::new();
        match callee {
            Callee::Member { object, property } if matches!(&**property, "sort" | "reverse") => {
                if let [list] = object.as_slice() {
                    lists.insert(list.as_str());
                }
            }
            Callee::Identifier { name } if matches!(&**name, "sorted" | "reversed") => {
                let mut waiting = vec![call];
                while let Some(node) = waiting.pop() {
                    if node.kind() == "identifier" {
                        lists.insert(self.slice(node));
                    }
                    let mut cursor = node.walk();
                    waiting.extend(node.named_children(&mut cursor));
                }
            }
            _ => return,
        }
        let at = span_of(call, self.source);
        let holds_it = |span: Span| {
            (span.start_line, span.start_column) <= (at.start_line, at.start_column)
                && (at.end_line, at.end_column) <= (span.end_line, span.end_column)
        };
        let parts = &mut self.analysis.module_facts.url_list_parts;
        parts.retain(|part| !lists.contains(part.list.as_str()) && !holds_it(part.span));
    }

    /// Notes the names a literal `__all__` lists, and whether they are all it
    /// lists: `['a', *other]` and `[NAME]` hold more than can be read here.
    fn collect_dunder_all(&mut self, node: Node<'_>) {
        let mut whole = matches!(node.kind(), "list" | "tuple");
        if whole {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "string" {
                    let value = string_content(child, self.source);
                    if !value.is_empty() {
                        self.exported_names.push(value);
                    }
                    let mut cursor = child.walk();
                    whole &= !child
                        .named_children(&mut cursor)
                        .any(|part| part.kind() == "interpolation");
                } else {
                    whole &= child.kind() == "comment";
                }
            }
        }
        self.analysis.module_facts.dunder_all_is_whole = whole;
    }

    /// The base classes named in a class declaration's argument list.
    fn class_bases(&self, node: Node<'_>) -> Vec<String> {
        let Some(args) = node.child_by_field_name("superclasses") else {
            return Vec::new();
        };
        let mut cursor = args.walk();
        args.named_children(&mut cursor)
            .filter(|c| matches!(c.kind(), "identifier" | "attribute"))
            .map(|c| self.text(c))
            .collect()
    }

    /// The superclasses [`Self::class_bases`] leaves out: calls, subscripts
    /// and other expressions. A keyword argument is no base, but a metaclass
    /// other than `ABCMeta` makes the class as a base would.
    fn other_bases(&self, node: Node<'_>) -> Vec<Option<Callee>> {
        let Some(args) = node.child_by_field_name("superclasses") else {
            return Vec::new();
        };
        let mut cursor = args.walk();
        args.named_children(&mut cursor)
            .filter(|c| match c.kind() {
                "identifier" | "attribute" | "comment" => false,
                "keyword_argument" => {
                    let part = |field| c.child_by_field_name(field).map(|n| self.text(n));
                    part("name").as_deref() == Some("metaclass")
                        && !matches!(part("value").as_deref(), Some("ABCMeta" | "abc.ABCMeta"))
                }
                _ => true,
            })
            .map(|c| {
                c.child_by_field_name("function")
                    .filter(|_| c.kind() == "call")
                    .and_then(|function| self.callee_shape(function))
            })
            .collect()
    }

    fn push_symbol(
        &mut self,
        kind: SymbolKind,
        name: &str,
        is_async: bool,
        decorators: Vec<String>,
        node: Node<'_>,
    ) {
        self.push_symbol_with_bases(kind, name, is_async, decorators, Vec::new(), node);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_symbol_with_bases(
        &mut self,
        kind: SymbolKind,
        name: &str,
        is_async: bool,
        decorators: Vec<String>,
        bases: Vec<String>,
        node: Node<'_>,
    ) {
        self.analysis.symbols.push(Symbol {
            kind,
            name: name.to_owned(),
            is_async,
            enclosing: self.scope.last().cloned(),
            // Python has no export statement; `__all__` upgrades this later.
            export: ExportStatus::NotApplicable,
            decorators,
            bases,
            span: span_of(node, self.source),
            value_span: None,
            value_bool: None,
            assigned: None,
            other_bases: Vec::new(),
            qualified: String::new(),
            container: None,
        });
    }

    // ── Calls ────────────────────────────────────────────────────────

    /// The condition of an `if TYPE_CHECKING:` or
    /// `if <module>.TYPE_CHECKING:`, as written. Only that exact condition:
    /// under `if not TYPE_CHECKING` or `if TYPE_CHECKING and x`, what runs is
    /// another question.
    fn type_checking_guard(&self, statement: Node<'_>) -> Option<String> {
        let condition = statement.child_by_field_name("condition")?;
        let guarded = match condition.kind() {
            "identifier" => self.text(condition) == "TYPE_CHECKING",
            "attribute" => {
                condition
                    .child_by_field_name("object")
                    .is_some_and(|o| o.kind() == "identifier")
                    && condition
                        .child_by_field_name("attribute")
                        .is_some_and(|a| self.text(a) == "TYPE_CHECKING")
            }
            _ => false,
        };
        guarded.then(|| self.text(condition))
    }

    /// Records the body of a block [`Self::type_checking_guard`] guards.
    fn note_choice(&mut self, node: Node<'_>) {
        let span = span_of(node, self.source);
        self.analysis.module_facts.choices.push(span);
    }

    fn record_type_checking_block(&mut self, node: Node<'_>) {
        if let (Some(guard), Some(body)) = (
            self.type_checking_guard(node),
            node.child_by_field_name("consequence"),
        ) {
            self.analysis.type_checking_blocks.push(TypeCheckingBlock {
                guard,
                body: span_of(body, self.source),
            });
        }
    }

    fn extract_call(&mut self, node: Node<'a>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        let Some(callee) = self.callee_shape(function) else {
            // `get_app().include_router(router)`: no name identifies the
            // parent, but the mount is real, and dropping it left the child
            // looking unmounted (issue #189). The parent is recorded as
            // written; an expression names no router, so the child refuses.
            let property = function
                .child_by_field_name("attribute")
                .map(|a| self.text(a))
                .filter(|p| {
                    matches!(
                        p.as_str(),
                        "include_router" | "register_blueprint" | "mount" | "add_namespace"
                    )
                });
            if let Some(property) = property {
                if let Some(object) = function.child_by_field_name("object") {
                    let written = if property == "add_namespace" {
                        self.router_value(object).written()
                    } else {
                        self.text(object)
                    };
                    let callee = Callee::Member {
                        object: vec![written],
                        property,
                    };
                    self.extract_router_inclusion(
                        &callee,
                        node.child_by_field_name("arguments"),
                        node,
                    );
                }
            }
            // `registry(metadata=m).generate_base()`: kept apart from
            // `calls`, whose callee is always a name or a plain chain, so
            // that what it produces can be read from its parts (#202).
            if function.kind() == "attribute" {
                if let (Some(object), Some(attribute)) = (
                    function.child_by_field_name("object"),
                    function.child_by_field_name("attribute"),
                ) {
                    if object.kind() == "call" {
                        self.analysis.chained_calls.push(ChainedCall {
                            span: span_of(node, self.source),
                            receiver: span_of(object, self.source),
                            property: self.text(attribute),
                        });
                    }
                }
            }
            return; // not reliably identifiable — skip, don't guess
        };

        let arguments = node.child_by_field_name("arguments");
        let argument_count = arguments.map_or(0, |a| {
            let mut cursor = a.walk();
            u32::try_from(a.named_children(&mut cursor).count()).unwrap_or(u32::MAX)
        });

        self.analysis.calls.push(CallSite {
            bound_in_expression: self.bound_in_expression(&callee, node.start_byte()),
            deferred: self.deferred(node),
            local_binding: None, // `name_bindings` answers this for Python
            callee: callee.clone(),
            // Python has no `new`: instantiation is an ordinary call, and
            // claiming otherwise would need to know what the name refers to.
            is_new: false,
            argument_count,
            span: span_of(node, self.source),
            enclosing: self.scope.last().cloned(),
        });

        self.extract_django_route(&callee, arguments, node);
        self.extract_route_registration(&callee, arguments, node);
        self.extract_router_inclusion(&callee, arguments, node);
        self.extract_urlpatterns_extend(&callee, arguments);
        self.extract_list_growth(&callee, arguments);
        self.forget_reordered_lists(&callee, node);
        self.observe_http(&callee, arguments, node);
    }

    /// `urlpatterns.extend(api_urls)` at module scope splices a list into
    /// `urlpatterns`, as `urlpatterns += api_urls` does.
    fn extract_urlpatterns_extend(&mut self, callee: &Callee, arguments: Option<Node<'_>>) {
        let Callee::Member { object, property } = callee else {
            return;
        };
        if !self.scope.is_empty() || property != "extend" || object.as_slice() != ["urlpatterns"] {
            return;
        }
        let Some(arguments) = arguments else {
            return;
        };
        let mut cursor = arguments.walk();
        let only: Vec<_> = arguments.named_children(&mut cursor).collect();
        if let [value] = only.as_slice() {
            self.extract_urlpatterns_spreads(*value);
        }
    }

    /// `urlpatterns.append(path(…))` at module scope, and `insert`, after which
    /// the order the entries are written in is not that of the list.
    fn extract_list_growth(&mut self, callee: &Callee, arguments: Option<Node<'_>>) {
        let (Callee::Member { object, property }, Some(arguments)) = (callee, arguments) else {
            return;
        };
        let starts = match property.as_str() {
            "append" | "extend" => false,
            "insert" => true,
            _ => return,
        };
        let ([list], true) = (object.as_slice(), self.scope.is_empty()) else {
            return;
        };
        let mut cursor = arguments.walk();
        if let Some(added) = arguments.named_children(&mut cursor).last() {
            self.note_list_parts(list, added, starts);
        }
    }

    /// `router = APIRouter(prefix="/pools")`.
    ///
    /// Any constructor whose name ends in `Router` counts, because projects
    /// subclass it: Airflow's routes are declared on `AirflowRouter`, and
    /// requiring the exact name `APIRouter` would miss every one of them.
    /// The suffix is the evidence, and a constructor that is not called at all
    /// declares nothing.
    ///
    /// Declared in a function body as at module scope (#251). Two functions may
    /// each use one name, so which router a use means depends on where the use
    /// is; the resolver decides that from the spans.
    ///
    /// A Flask blueprint is one as well, `auth = Blueprint("auth", __name__,
    /// url_prefix="/auth")` (#285), with the same rule for its name.
    fn extract_router_declaration(&mut self, assignment: Node<'_>, name: &str) {
        let Some(right) = assignment.child_by_field_name("right") else {
            return;
        };
        if right.kind() != "call" {
            return;
        }
        let Some(function) = right.child_by_field_name("function") else {
            return;
        };
        let arguments = right.child_by_field_name("arguments");
        let span = span_of(assignment, self.source);
        if let Some(namespace) = self.namespace_of_an_api(name, function, arguments, span) {
            self.keep_restx(namespace);
            return;
        }
        let constructor = match self.callee_shape(function) {
            Some(Callee::Identifier { name }) => name,
            Some(Callee::Member { property, .. }) => property,
            None => return,
        };
        // The application is recognised wherever it is built — at module
        // scope or in a `create_app()` factory — and however the framework is
        // named, `FastAPI()` or `fastapi.FastAPI()`. Missing it was not
        // harmless: its `include_router` calls were dropped, and every router
        // it mounts was matched at its unprefixed path (issue #189).
        let application = constructor == "FastAPI"
            && match function.kind() {
                "identifier" => self.analysis.imports.iter().any(|i| {
                    i.specifier == "fastapi"
                        && i.named
                            .iter()
                            .any(|n| n.imported == "FastAPI" && n.local.is_none())
                }),
                // `fastapi.FastAPI()`, or `fa.FastAPI()` after `import
                // fastapi as fa`: the receiver must be the module itself.
                "attribute" => function
                    .child_by_field_name("object")
                    .filter(|o| o.kind() == "identifier")
                    .is_some_and(|o| {
                        let module = self.text(o);
                        self.analysis.imports.iter().any(|i| {
                            i.specifier == "fastapi"
                                && i.named.is_empty()
                                && i.namespace_name.as_deref().unwrap_or("fastapi") == module
                        })
                    }),
                _ => false,
            };
        if let Some(constructor) = self.framework_class(function) {
            let declaration = RouterDeclaration {
                name: name.to_owned(),
                prefix: None,
                prefix_unresolved: false,
                prefix_expression: None,
                constructor,
                // None is built around another router.
                arguments: Vec::new(),
                flask_restx: false,
                made_on: None,
                span,
            };
            // Flask's own order: name, import name, static folder, static URL
            // path, template folder, URL prefix.
            let prefix = if declaration.is_blueprint() {
                self.path_argument(arguments, "url_prefix", Some(5))
            } else {
                StatedPath::default()
            };
            self.analysis.routers.push(RouterDeclaration {
                prefix: prefix.literal,
                prefix_unresolved: prefix.unresolved,
                prefix_expression: prefix.expression,
                ..declaration
            });
            return;
        }
        if !application && !constructor.ends_with("Router") {
            if let Some(declaration) = self.restx_object(name, function, arguments, span) {
                self.keep_restx(declaration);
            }
            return;
        }
        // An application takes no prefix, whatever `**settings` carries.
        let prefix = if application {
            StatedPath::default()
        } else {
            self.keyword_string(arguments, "prefix")
        };
        self.analysis.routers.push(RouterDeclaration {
            name: name.to_owned(),
            prefix: prefix.literal,
            prefix_unresolved: prefix.unresolved,
            prefix_expression: prefix.expression,
            constructor,
            arguments: arguments.map_or_else(Vec::new, |a| self.names_in(a).to_vec()),
            flask_restx: false,
            made_on: None,
            span,
        });
    }

    /// The class a call builds, when it is a Flask application, a blueprint or
    /// a django-ninja API: `Flask(...)`, `flask.Blueprint(...)`, `BP(...)`
    /// after `from flask import Blueprint as BP`, `NinjaAPI(...)`.
    ///
    /// Quart's follow Flask's rules, and so do the blueprints of the libraries
    /// built on either. Sanic's do not, and are left alone.
    fn framework_class(&self, function: Node<'_>) -> Option<String> {
        let (library, class) = self.library_class(function)?;
        let known = match class.as_str() {
            "Flask" => library == "flask",
            "Quart" => library == "quart",
            "NinjaExtraAPI" => library == "ninja_extra",
            _ if class.ends_with("NinjaAPI") => true,
            _ => class.ends_with("Blueprint") && library != "sanic",
        };
        known.then_some(class)
    }

    /// The class `function` names, by the name it is declared under, and the
    /// first part of the module it is imported from: `flask` and `Blueprint`
    /// for `flask.Blueprint`. That is empty when no import binds the name.
    fn library_class(&self, function: Node<'_>) -> Option<(&str, String)> {
        let (module, class) = match self.callee_shape(function)? {
            Callee::Identifier { name } => match self.imported_as(&name) {
                Some((module, imported)) => (module, imported.to_owned()),
                None => ("", name),
            },
            Callee::Member { object, property } => {
                let object = object.join(".");
                let module = self.analysis.imports.iter().find(|i| {
                    i.named.is_empty()
                        && i.namespace_name.as_deref().unwrap_or(&i.specifier) == object
                });
                (module.map_or("", |i| i.specifier.as_str()), property)
            }
        };
        Some((first_name(module), class))
    }

    /// Whether `word`, in an annotation, is a blueprint's class.
    fn names_a_blueprint(&self, word: &str) -> bool {
        let (module, class) = self.imported_as(word).unwrap_or(("", word));
        class.ends_with("Blueprint") && first_name(module) != "sanic"
    }

    /// The module `name` is imported from, and what it is called there.
    fn imported_as(&self, name: &str) -> Option<(&str, &str)> {
        self.analysis.imports.iter().find_map(|import| {
            let named = import
                .named
                .iter()
                .find(|n| n.local.as_deref().unwrap_or(&n.imported) == name)?;
            Some((import.specifier.as_str(), named.imported.as_str()))
        })
    }

    /// The path a call is given as `keyword`, a blueprint's `url_prefix` say,
    /// and whether there may be one that is not read. `None` is the libraries'
    /// default, and written out it means the same. `position` is its place when
    /// it is passed without its name.
    fn path_argument(
        &self,
        arguments: Option<Node<'_>>,
        keyword: &str,
        position: Option<usize>,
    ) -> StatedPath {
        let Some(args) = arguments else {
            return StatedPath::default();
        };
        let mut cursor = args.walk();
        let given: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        let named = given.iter().find(|n| {
            n.kind() == "keyword_argument"
                && n.child_by_field_name("name")
                    .is_some_and(|name| self.text(name) == keyword)
        });
        let value = match (named, position) {
            (Some(argument), _) => argument.child_by_field_name("value"),
            // `Blueprint(*args)`: what is where is not known.
            (None, Some(_)) if given.iter().any(|n| n.kind() == "list_splat") => {
                return StatedPath::unseen();
            }
            (None, Some(position)) => given
                .iter()
                .filter(|n| !matches!(n.kind(), "keyword_argument" | "dictionary_splat"))
                .nth(position)
                .copied(),
            (None, None) => None,
        };
        let Some(value) = value.map(unwrap_python_value) else {
            return StatedPath {
                unresolved: given.iter().any(|n| n.kind() == "dictionary_splat"),
                ..StatedPath::default()
            };
        };
        if value.kind() == "none" {
            return StatedPath::default();
        }
        self.stated_path(value)
    }

    /// The path that `value` is: a literal, or adjacent ones read as one (#195).
    /// An f-string that puts something in is not: its text without that is
    /// another path, and composing it matched requests to routes that are served
    /// elsewhere. What it is written with is kept, for the resolver to read
    /// (#328).
    fn stated_path(&self, value: Node<'_>) -> StatedPath {
        if matches!(value.kind(), "string" | "concatenated_string") {
            if let UrlObservation::Literal { value } = self.url_observation(value) {
                return StatedPath::literal(value);
            }
        }
        StatedPath::written(self.text_expression(value))
    }

    /// `parent.include_router(child, prefix="/x")`, Flask's
    /// `parent.register_blueprint(child, url_prefix="/x")` (#285) and
    /// flask-restx's `parent.add_namespace(child, path="/x")` (#326).
    ///
    /// Records the mounting, not a resolved path. Which routers these names
    /// refer to, and what prefix the chain composes to, is the resolver's
    /// question — this file may not even declare them.
    fn extract_router_inclusion(
        &mut self,
        callee: &Callee,
        arguments: Option<Node<'_>>,
        call: Node<'_>,
    ) {
        let Callee::Member { object, property } = callee else {
            return;
        };
        if property == "add_router" {
            self.extract_ninja_router(object, arguments, call);
            return;
        }
        if property == "mount" {
            self.extract_mounted_application(object, arguments, call);
            return;
        }
        let registers_blueprint = property == "register_blueprint";
        let adds_namespace = property == "add_namespace";
        let child_keyword = match property.as_str() {
            "register_blueprint" => "blueprint",
            "include_router" => "router",
            "add_namespace" => "ns",
            _ => return,
        };
        let Some(args) = arguments else { return };
        let mut cursor = args.walk();
        let arguments_given: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        // `include_router(router)`, or `include_router(router=router)`. A
        // child that is no name is recorded too: dropping the inclusion left
        // the router it mounts looking unmounted (#251). With neither, a
        // splat may carry it.
        let Some(child) = arguments_given
            .iter()
            .find(|n| !matches!(n.kind(), "keyword_argument" | "dictionary_splat"))
            .copied()
            .or_else(|| {
                arguments_given
                    .iter()
                    .filter(|n| n.kind() == "keyword_argument")
                    .find(|n| {
                        n.child_by_field_name("name")
                            .is_some_and(|name| self.text(name) == child_keyword)
                    })
                    .and_then(|n| n.child_by_field_name("value"))
            })
            .or_else(|| arguments_given.first().copied())
        else {
            return;
        };
        let child = unwrap_python_value(child);
        let child_start = child.start_byte();
        let mut child_value = self.router_value(child);
        // `[app.register_blueprint(bp) for bp in blueprints]` registers each,
        // not what `bp` is outside.
        if let RouterValue::Name(name) = &child_value {
            let bound = self.expression_binding(first_name(name), child_start);
            if (registers_blueprint || adds_namespace) && bound.is_some() {
                child_value = RouterValue::Expression(vec![name.clone()].into());
            }
        }
        let child = child_value.written();
        let prefix = if registers_blueprint {
            self.path_argument(arguments, "url_prefix", None)
        } else if adds_namespace {
            self.path_argument(arguments, "path", Some(1))
        } else {
            self.keyword_string(arguments, "prefix")
        };
        let prefix_attribute = args.named_children(&mut cursor).find_map(|arg| {
            if arg.kind() != "keyword_argument"
                || self.text(arg.child_by_field_name("name")?) != "prefix"
            {
                return None;
            }
            let value = arg.child_by_field_name("value")?;
            let object = value.child_by_field_name("object")?;
            if value.kind() != "attribute" || object.kind() != "identifier" {
                return None;
            }
            Some((
                self.text(object),
                self.text(value.child_by_field_name("attribute")?),
            ))
        });
        self.analysis.router_inclusions.push(RouterInclusion {
            prefix_attribute,
            parent: object.join("."),
            child,
            child_value,
            prefix: prefix.literal,
            prefix_unresolved: prefix.unresolved,
            prefix_expression: prefix.expression,
            registers_blueprint,
            adds_ninja_router: false,
            mounts_application: false,
            adds_namespace,
            span: span_of(call, self.source),
        });
    }

    /// `parent.mount("/x", child)`, `FastAPI`'s way to serve another application
    /// under a path (#343). Other things have a method of that name, and other
    /// things are mounted: whether `child` is an application is resolution's
    /// question.
    fn extract_mounted_application(
        &mut self,
        parent: &[String],
        arguments: Option<Node<'_>>,
        call: Node<'_>,
    ) {
        let Some(args) = arguments else { return };
        let (Some(path), Some(child)) = (
            self.argument_at(args, 0, "path").map(unwrap_python_value),
            self.argument_at(args, 1, "app").map(unwrap_python_value),
        ) else {
            return;
        };
        let prefix = match self.url_observation(path) {
            UrlObservation::Literal { value } => {
                // `session.mount("https://", HTTPAdapter())` of `requests`.
                if !value.is_empty() && !value.starts_with('/') {
                    return;
                }
                StatedPath::literal(value.trim_end_matches('/').to_owned())
            }
            _ => StatedPath::written(self.text_expression(path)),
        };
        let child_value = self.router_value(child);
        self.analysis.router_inclusions.push(RouterInclusion {
            prefix_attribute: None,
            parent: parent.join("."),
            child: child_value.written(),
            child_value,
            prefix_unresolved: prefix.unresolved,
            prefix: prefix.literal,
            prefix_expression: prefix.expression,
            registers_blueprint: false,
            adds_ninja_router: false,
            mounts_application: true,
            adds_namespace: false,
            span: span_of(call, self.source),
        });
    }

    /// django-ninja's `parent.add_router("/x", child)` (#262), where the child
    /// may be the import path of a router, `"events.api.router"`.
    fn extract_ninja_router(
        &mut self,
        parent: &[String],
        arguments: Option<Node<'_>>,
        call: Node<'_>,
    ) {
        let Some(args) = arguments else { return };
        let mut cursor = args.walk();
        let given: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        let splatted = given.iter().any(|n| n.kind() == "list_splat");
        let argument = |position: usize, keyword: &str| {
            let mut positional = given.iter().filter(|n| {
                !matches!(
                    n.kind(),
                    "keyword_argument" | "dictionary_splat" | "list_splat"
                )
            });
            let named = given.iter().find(|n| {
                n.kind() == "keyword_argument"
                    && n.child_by_field_name("name")
                        .is_some_and(|name| self.text(name) == keyword)
            });
            match named {
                Some(argument) => argument.child_by_field_name("value"),
                None if splatted => None,
                None => positional.nth(position).copied(),
            }
        };
        let Some(child) = argument(1, "router").map(unwrap_python_value) else {
            return;
        };
        let literal = |node: Node<'_>| match self.url_observation(node) {
            UrlObservation::Literal { value }
                if matches!(node.kind(), "string" | "concatenated_string") =>
            {
                Some(value)
            }
            _ => None,
        };
        let prefix = argument(0, "prefix").map(unwrap_python_value);
        let prefix = prefix.map_or_else(StatedPath::unseen, |value| self.stated_path(value));
        let child_value = match (literal(child), self.router_value(child)) {
            (Some(path), _) => RouterValue::ImportPath(path),
            // Each of a comprehension's, not what the name is outside.
            (None, RouterValue::Name(name))
                if self
                    .expression_binding(first_name(&name), child.start_byte())
                    .is_some() =>
            {
                RouterValue::Expression(vec![name].into())
            }
            (None, value) => value,
        };
        self.analysis.router_inclusions.push(RouterInclusion {
            prefix_attribute: None,
            parent: parent.join("."),
            child: child_value.written(),
            child_value,
            prefix_unresolved: prefix.unresolved,
            prefix: prefix.literal,
            prefix_expression: prefix.expression,
            registers_blueprint: false,
            adds_ninja_router: true,
            mounts_application: false,
            adds_namespace: false,
            span: span_of(call, self.source),
        });
    }

    /// A `keyword=` argument's string literal, and whether it was present but
    /// not literal.
    ///
    /// The two are different facts. Absent means "no prefix"; present but
    /// dynamic means "a prefix exists and this analysis cannot read it", and
    /// composing that as empty would produce a wrong path. A `**options`
    /// argument may carry the keyword, so it counts as present.
    fn keyword_string(&self, arguments: Option<Node<'_>>, keyword: &str) -> StatedPath {
        let Some(args) = arguments else {
            return StatedPath::default();
        };
        let mut cursor = args.walk();
        let mut splatted = false;
        for arg in args.named_children(&mut cursor) {
            if arg.kind() != "keyword_argument" {
                splatted |= arg.kind() == "dictionary_splat";
                continue;
            }
            let named = arg
                .child_by_field_name("name")
                .is_some_and(|n| self.text(n) == keyword);
            if !named {
                continue;
            }
            let value = arg.child_by_field_name("value");
            return value.map_or_else(StatedPath::unseen, |value| self.stated_path(value));
        }
        StatedPath {
            unresolved: splatted,
            ..StatedPath::default()
        }
    }

    /// A plain identifier or unbroken attribute chain, or `None`.
    fn callee_shape(&self, node: Node<'_>) -> Option<Callee> {
        match node.kind() {
            "identifier" => Some(Callee::Identifier {
                name: self.text(node),
            }),
            "attribute" => {
                let property = self.text(node.child_by_field_name("attribute")?);
                let mut object = Vec::new();
                let mut current = node.child_by_field_name("object")?;
                loop {
                    match current.kind() {
                        "identifier" => {
                            object.push(self.text(current));
                            break;
                        }
                        "attribute" => {
                            object.push(self.text(current.child_by_field_name("attribute")?));
                            current = current.child_by_field_name("object")?;
                        }
                        _ => return None, // subscript, call, literal receiver
                    }
                }
                object.reverse();
                Some(Callee::Member { object, property })
            }
            _ => None,
        }
    }

    // ── Routes ───────────────────────────────────────────────────────

    /// FastAPI/Flask decorator routes: `@app.get("/x")`, `@app.route("/x", methods=[…])`,
    /// `@router.api_route("/x", methods=[…])`.
    fn extract_route_decorator(&mut self, decorator: Node<'a>, decorated: Node<'_>) {
        let mut cursor = decorator.walk();
        let Some(call) = decorator.named_children(&mut cursor).next() else {
            return;
        };
        if call.kind() != "call" {
            return; // a bare `@staticmethod` declares no route
        }
        let Some(function) = call.child_by_field_name("function") else {
            return;
        };
        let Some(Callee::Member { object, property }) = self.callee_shape(function) else {
            return;
        };
        let arguments = call.child_by_field_name("arguments");
        if property == "route"
            && self.extract_restx_routes(&object, arguments, decorator, decorated)
        {
            return;
        }
        let Some(path_node) = arguments.and_then(|a| {
            let mut c = a.walk();
            a.named_children(&mut c)
                .find(|n| n.kind() != "keyword_argument")
                .or_else(|| self.path_keyword(a, &property))
        }) else {
            return; // no path argument: nothing to observe
        };

        let known_registrar = is_known_registrar(&object);
        // A blueprint may be bound to any name at all. Superset registers four
        // routes on `health_blueprint`, and requiring the name to be on a list
        // lost every one of them at M07. The discriminating evidence is the
        // argument, not the receiver: a decorator named for an HTTP verb whose
        // first positional argument is a literal URL path is a route
        // declaration whatever the object is called. This is the same rule the
        // TypeScript extractor uses to decide that `svc.get("/orders")` is an
        // HTTP call while `cache.get(key)` is not.
        if !known_registrar && !self.is_path_literal(path_node) {
            return;
        }

        let (style, methods) = if property == "route" || property == "api_route" {
            // Methods live in a `methods=[…]` keyword argument. FastAPI's
            // `api_route` is its counterpart of Flask's `route` (#196).
            (
                RouteDeclarationStyle::RouteDecorator,
                self.route_decorator_methods(arguments),
            )
        } else if let Some(verb) = HttpMethodHint::from_name(&property) {
            (RouteDeclarationStyle::VerbDecorator, vec![verb])
        } else {
            return; // `@app.middleware("http")` and friends declare no route
        };

        let definition = decorated.child_by_field_name("definition");
        let handler = definition
            .and_then(|d| d.child_by_field_name("name"))
            .map(|n| self.text(n));
        // A class states its methods by what it defines: Flask-RESTX's
        // `@api.route("/x")` is put on one.
        if style == RouteDeclarationStyle::RouteDecorator
            && definition.is_some_and(|d| d.kind() == "function_definition")
            && self.states_no_methods(arguments, 1)
        {
            self.note_route_without_methods(decorator);
        }

        self.record_expression_bindings(path_node);
        self.analysis.routes.push(RouteObservation {
            style,
            methods,
            receiver: Some(object.join(".")),
            path: self.url_observation(path_node),
            handler,
            span: span_of(decorator, self.source),
        });
    }

    /// Flask's `app.add_url_rule("/x", "name", view)` and `FastAPI`'s
    /// `router.add_api_route("/x", view, methods=[…])` (#323).
    ///
    /// The two names are evidence enough for any receiver and any path: what is
    /// not read is recorded as such.
    fn extract_route_registration(
        &mut self,
        callee: &Callee,
        arguments: Option<Node<'a>>,
        call: Node<'_>,
    ) {
        let Callee::Member { object, property } = callee else {
            return;
        };
        let (path_name, handler_name, handler_place) = match property.as_str() {
            "add_url_rule" => ("rule", "view_func", 2),
            "add_api_route" => ("path", "endpoint", 1),
            _ => return,
        };
        let Some(args) = arguments else { return };
        let argument = |place, keyword| self.argument_at(args, place, keyword);
        let Some(path_node) = argument(0, path_name).map(unwrap_python_value) else {
            return;
        };
        let view = argument(handler_place, handler_name).filter(|view| view.kind() != "none");
        if property == "add_url_rule" {
            // Such a rule is there for `url_for` and never takes a request.
            let build_only = argument(usize::MAX, "build_only");
            if build_only.is_some_and(|value| value.kind() == "true") {
                return;
            }
            if view.is_none() && !has_splat(args) {
                let span = span_of(call, self.source);
                let facts = &mut self.analysis.module_facts;
                facts.routes_without_view.push(span);
            }
        }
        let handler = view.and_then(|view| self.handler_reference(view));
        if self.is_inner_handler(handler.as_deref(), call.start_byte()) {
            let span = span_of(call, self.source);
            let facts = &mut self.analysis.module_facts;
            facts.inner_registrations.push(span);
        }
        self.record_expression_bindings(path_node);
        if self.states_no_methods(arguments, handler_place + 1) {
            self.note_route_without_methods(call);
        }
        self.analysis.routes.push(RouteObservation {
            style: RouteDeclarationStyle::Registration,
            methods: self.route_decorator_methods(arguments),
            receiver: Some(object.join(".")),
            path: self.url_observation(path_node),
            handler,
            span: span_of(call, self.source),
        });
    }

    /// The argument a call gives by `keyword`, or at `place` among those without
    /// one. What follows `*args` is at a place that is not known.
    fn argument_at<'t>(&self, args: Node<'t>, place: usize, keyword: &str) -> Option<Node<'t>> {
        let mut cursor = args.walk();
        let given: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .collect();
        let named = given.iter().find(|n| {
            n.kind() == "keyword_argument"
                && n.child_by_field_name("name")
                    .is_some_and(|name| self.text(name) == keyword)
        });
        match named {
            Some(argument) => argument.child_by_field_name("value"),
            None => given
                .iter()
                .take_while(|n| n.kind() != "list_splat")
                .filter(|n| !matches!(n.kind(), "keyword_argument" | "dictionary_splat"))
                .nth(place)
                .copied(),
        }
    }

    /// The path passed by keyword, when it is not passed positionally (#196):
    /// `rule=` for Flask's `route`, `path=` for `FastAPI`'s verb decorators
    /// and `api_route`. Each is that decorator's own parameter name; the
    /// other name is a call the framework rejects, and declares nothing. The
    /// value is then held to the same evidence rule as a positional path.
    fn path_keyword<'t>(&self, arguments: Node<'t>, property: &str) -> Option<Node<'t>> {
        let keyword = match property {
            "route" => "rule",
            "api_route" => "path",
            verb if HttpMethodHint::from_name(verb).is_some() => "path",
            _ => return None,
        };
        let mut cursor = arguments.walk();
        arguments
            .named_children(&mut cursor)
            .filter(|arg| arg.kind() == "keyword_argument")
            .find(|arg| {
                arg.child_by_field_name("name")
                    .is_some_and(|n| self.text(n) == keyword)
            })
            .and_then(|arg| arg.child_by_field_name("value"))
    }

    /// Is this argument a string literal that looks like a URL path?
    ///
    /// Deliberately narrow: a leading slash. A decorator argument that is a
    /// variable, an f-string or a dotted name is not evidence of a route, and
    /// `@mock.patch("app.core.settings")` must never read as one.
    fn is_path_literal(&self, node: Node<'_>) -> bool {
        if !matches!(node.kind(), "string" | "concatenated_string") {
            return false;
        }
        literal_text(node, self.source).starts_with('/')
    }

    /// `methods=["GET", "POST"]` → the declared methods. Absent or non-literal
    /// stays empty: the source did not say (RULE 009). Flask implies GET for a
    /// bare `@app.route("/x")`, but that is framework semantics — inference,
    /// not observation.
    ///
    /// A list with any element that is not a single string literal naming an
    /// HTTP method (`["GET", verb]`, `["GET", *EXTRA]`, `["GET", "BOGUS"]`,
    /// `["GET" "POST", "PUT"]`) is unknown as a whole: reading only the
    /// elements it can would claim the route serves fewer methods than it
    /// may (#196).
    fn route_decorator_methods(&self, arguments: Option<Node<'_>>) -> Vec<HttpMethodHint> {
        let Some(args) = arguments else {
            return Vec::new();
        };
        let mut cursor = args.walk();
        for arg in args.named_children(&mut cursor) {
            if arg.kind() != "keyword_argument" {
                continue;
            }
            let is_methods = arg
                .child_by_field_name("name")
                .is_some_and(|n| self.text(n) == "methods");
            if !is_methods {
                continue;
            }
            let Some(value) = arg.child_by_field_name("value") else {
                return Vec::new();
            };
            return self.method_list(value);
        }
        Vec::new()
    }

    /// The methods a list names; none when any of it is not read.
    fn method_list(&self, value: Node<'_>) -> Vec<HttpMethodHint> {
        if !matches!(value.kind(), "list" | "tuple") {
            return Vec::new(); // a variable: unknown, not guessed
        }
        let mut list_cursor = value.walk();
        let mut methods = Vec::new();
        for element in value.named_children(&mut list_cursor) {
            if element.kind() == "comment" {
                continue;
            }
            // Adjacent literals in a method list are a joined name
            // (`"GET" "POST"` is `GETPOST`), almost surely a missing
            // comma: refused with the rest, not read.
            let method = match (element.kind(), self.url_observation(element)) {
                ("string", UrlObservation::Literal { value }) => HttpMethodHint::from_name(&value),
                _ => None,
            };
            let Some(method) = method else {
                return Vec::new();
            };
            methods.push(method);
        }
        methods
    }

    fn note_route_without_methods(&mut self, route: Node<'_>) {
        let span = span_of(route, self.source);
        self.analysis.module_facts.routes_without_methods.push(span);
    }

    /// Whether a call that declares a route is given no methods, nor anything
    /// that may hold them. `most` is how many arguments it may have by place.
    fn states_no_methods(&self, arguments: Option<Node<'_>>, most: usize) -> bool {
        let Some(args) = arguments else { return false };
        let mut cursor = args.walk();
        let mut placed = 0;
        for argument in args.named_children(&mut cursor) {
            match argument.kind() {
                "comment" => {}
                "keyword_argument" => {
                    let name = argument.child_by_field_name("name");
                    if name.is_none_or(|n| matches!(&*self.text(n), "methods" | "method")) {
                        return false;
                    }
                }
                "dictionary_splat" | "list_splat" => return false,
                _ => placed += 1,
            }
        }
        placed <= most
    }

    /// The module and the name an imported callee is known by there:
    /// `require_GET`, or `http.require_GET`.
    fn imported_callee(&self, callee: &Callee) -> Option<(String, String)> {
        match callee {
            Callee::Identifier { name } => {
                let (module, name) = self.imported_as(name)?;
                Some((module.to_owned(), name.to_owned()))
            }
            Callee::Member { object, property } => {
                let object = object.join(".");
                let module = match self.imported_as(&object) {
                    Some((module, name)) => format!("{module}.{name}"),
                    None => object,
                };
                Some((module, property.clone()))
            }
        }
    }

    /// The methods a decorator lets through to a view function (#343).
    fn methods_let_through(&self, decorator: Node<'_>) -> Option<Vec<HttpMethodHint>> {
        use HttpMethodHint::{Get, Head, Post};
        let mut cursor = decorator.walk();
        let inner = decorator.named_children(&mut cursor).next()?;
        let function = inner.child_by_field_name("function");
        let callee = self.callee_shape(function.unwrap_or(inner))?;
        let (module, name) = self.imported_callee(&callee)?;
        let arguments = inner.child_by_field_name("arguments");
        let methods = match (module.as_str(), name.as_str()) {
            ("django.views.decorators.http", "require_GET") => vec![Get],
            ("django.views.decorators.http", "require_POST") => vec![Post],
            ("django.views.decorators.http", "require_safe") => vec![Get, Head],
            ("django.views.decorators.http", "require_http_methods") => {
                self.method_list(self.argument_at(arguments?, 0, "request_method_list")?)
            }
            ("rest_framework.decorators", "api_view") => {
                let arguments = arguments?;
                match self.argument_at(arguments, 0, "http_method_names") {
                    Some(list) => self.method_list(list),
                    None if arguments.named_child_count() == 0 => vec![Get],
                    None => return None,
                }
            }
            _ => return None,
        };
        (!methods.is_empty()).then_some(methods)
    }

    /// Notes the methods all of `decorators` let through to `function`.
    fn note_view_methods(&mut self, decorators: &[Node<'_>], function: Node<'_>) {
        let methods = decorators
            .iter()
            .filter_map(|decorator| self.methods_let_through(*decorator))
            .reduce(|some, others| some.into_iter().filter(|m| others.contains(m)).collect());
        if let Some(methods) = methods {
            let line = span_of(function, self.source).start_line;
            let known = &mut self.analysis.module_facts.view_methods;
            known.push(ViewMethods { line, methods });
        }
    }

    /// Django URL conf: `path("orders/", create_order)` / `re_path(r"^x$", view)`.
    fn extract_django_route(
        &mut self,
        callee: &Callee,
        arguments: Option<Node<'a>>,
        call: Node<'_>,
    ) {
        let name = match callee {
            Callee::Identifier { name } => name.as_str(),
            // `django.urls.path(...)` also appears qualified.
            Callee::Member { property, .. } => property.as_str(),
        };
        if !matches!(name, "path" | "re_path") {
            return;
        }
        let Some(args) = arguments else { return };
        let mut cursor = args.walk();
        let positional: Vec<_> = args
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "keyword_argument")
            .collect();
        let Some(&path_node) = positional.first() else {
            return;
        };

        // `path("api/", include(...))` mounts patterns; it serves nothing
        // itself. Recorded whatever its pattern is, because a mount with an
        // unreadable prefix still means the patterns it mounts are not served
        // where they are written.
        if let Some(target) = positional
            .get(1)
            .and_then(|h| self.django_include_target(*h))
        {
            let prefix = match self.url_observation(path_node) {
                UrlObservation::Literal { value } if name == "path" => Some(value),
                UrlObservation::Literal { value } => anchored_literal_prefix(&value),
                _ => None,
            };
            self.analysis.url_inclusions.push(UrlConfInclusion {
                prefix_unresolved: prefix.is_none(),
                prefix,
                target,
                span: span_of(call, self.source),
            });
            return;
        }

        // A route needs a string-ish pattern, or Django's own `path`: in
        // `path(STATS, view)` the name alone could be any function's (#323).
        if !matches!(path_node.kind(), "string" | "concatenated_string")
            && (positional.len() < 2
                || path_node.kind() == "list_splat"
                || !self.is_djangos_path(callee))
        {
            return;
        }

        let handler = positional.get(1).and_then(|h| self.handler_reference(*h));
        if self.is_inner_handler(handler.as_deref(), call.start_byte()) {
            let root = handler.as_deref().and_then(|h| h.split('.').next());
            let facts = &mut self.analysis.module_facts;
            facts.inner_handlers.extend(root.map(str::to_owned));
        }
        self.record_expression_bindings(path_node);
        self.analysis.routes.push(RouteObservation {
            style: RouteDeclarationStyle::UrlConfEntry,
            // A url-conf entry is not registered on a router object.
            receiver: None,
            // A URL conf entry declares no HTTP method; the view decides.
            methods: Vec::new(),
            path: self.url_observation(path_node),
            handler,
            span: span_of(call, self.source),
        });
    }

    /// Whether `path` or `re_path` is Django's: imported from it by name, or
    /// `django.urls.path` and `urls.path` written out.
    fn is_djangos_path(&self, callee: &Callee) -> bool {
        self.imported_callee(callee)
            .is_some_and(|(module, _)| matches!(&*module, "django.urls" | "django.conf.urls"))
    }

    /// The handler a URL-conf entry or a registration is given, as written.
    fn handler_reference(&self, handler: Node<'_>) -> Option<String> {
        match handler.kind() {
            // `create_order` or `views.create_order`, kept as written.
            "identifier" | "attribute" => Some(self.text(handler)),
            // `LegacyView.as_view()` — record the callable being invoked.
            // Any other call (`login_required(views.orders)`) names a wrapper,
            // not the view: what it returns is not known here, so the entry
            // names no handler rather than the wrong one (T-002).
            "call" => handler
                .child_by_field_name("function")
                .map(|f| text_of(f, self.source))
                .filter(|callee| callee.ends_with(".as_view")),
            _ => None,
        }
    }

    /// Whether a lambda or comprehension around a handler binds its name.
    fn is_inner_handler(&self, handler: Option<&str>, at: usize) -> bool {
        let root = handler.and_then(|h| h.split('.').next());
        root.is_some_and(|root| self.expression_binding(root, at).is_some())
    }

    /// What `include(...)` mounts, when `node` is a call to it.
    ///
    /// `include` is recognised by name, bare or qualified
    /// (`django.urls.include`), as `path` is: a URL conf is the one place a
    /// call by that name sits in a pattern's view position.
    fn django_include_target(&self, node: Node<'_>) -> Option<IncludedUrlConf> {
        if node.kind() != "call" {
            return None;
        }
        let function = node.child_by_field_name("function")?;
        let is_include = match function.kind() {
            "identifier" => self.text(function) == "include",
            "attribute" => function
                .child_by_field_name("attribute")
                .is_some_and(|a| self.text(a) == "include"),
            _ => false,
        };
        if !is_include {
            return None;
        }
        let args = node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let Some(first) = args
            .named_children(&mut cursor)
            .find(|n| n.kind() != "keyword_argument")
        else {
            return Some(IncludedUrlConf::Other {
                source: self.text(args),
            });
        };
        // `include(("app.urls", "app"))` and `include((api_patterns, "app"))`:
        // what is mounted is the tuple's first item.
        let first = match first.kind() {
            "tuple" => first.named_child(0).unwrap_or(first),
            _ => first,
        };
        let module = matches!(first.kind(), "string" | "concatenated_string").then_some(first);
        Some(match (module, first.kind()) {
            (Some(m), _) => match self.url_observation(m) {
                UrlObservation::Literal { value } => IncludedUrlConf::Module { specifier: value },
                _ => IncludedUrlConf::Other {
                    source: self.text(m),
                },
            },
            (None, "identifier" | "attribute") => IncludedUrlConf::Name {
                name: self.text(first),
            },
            (None, "list") => IncludedUrlConf::Inline {
                span: span_of(first, self.source),
            },
            _ => IncludedUrlConf::Other {
                source: self.text(first),
            },
        })
    }

    /// What a module-level `urlpatterns` is built from. Each list spliced
    /// into it mounts that list's patterns here, under no prefix of its own:
    ///
    /// ```text
    /// urlpatterns = [*analytic_urls, path(...)]      a spread
    /// urlpatterns = [path(...)] + api_urls           a concatenation
    /// urlpatterns += api_urls                        an extension
    /// urlpatterns = api_urls                         an alias
    /// urlpatterns.extend(shop.api.api_urls)          (see extract_call)
    /// ```
    ///
    /// Only the module-level `urlpatterns` list is read. It is the name Django
    /// serves from; a list spliced into any other list mounts nothing until
    /// that list is itself included, and the inclusion says so. A name that
    /// is `urlpatterns` itself (`urlpatterns = urlpatterns + [...]`) adds
    /// nothing, and a call (`static(...)`, `format_suffix_patterns(...)`) is
    /// not a list this analysis can name.
    fn extract_urlpatterns_spreads(&mut self, value: Node<'_>) {
        match value.kind() {
            "list" => {
                let mut cursor = value.walk();
                let elements: Vec<_> = value.named_children(&mut cursor).collect();
                for element in elements {
                    if element.kind() == "list_splat" {
                        if let Some(inner) = element.named_child(0) {
                            self.splice_into_urlpatterns(inner, element);
                        }
                    } else if element.kind() == "attribute" && starts_with_splat(element) {
                        // tree-sitter-python reads a lone `[*a.b]` as the
                        // attribute `.b` of `*a`, not as a spread of `a.b`.
                        let name = self.text(element);
                        self.splice_name(name.trim_start_matches('*').trim(), element);
                    }
                }
            }
            "binary_operator" if is_plus_operator(value, self.source) => {
                for side in ["left", "right"] {
                    if let Some(operand) = value.child_by_field_name(side) {
                        self.extract_urlpatterns_spreads(operand);
                    }
                }
            }
            "parenthesized_expression" => {
                if let Some(inner) = value.named_child(0) {
                    self.extract_urlpatterns_spreads(inner);
                }
            }
            "identifier" | "attribute" => self.splice_into_urlpatterns(value, value),
            _ => {}
        }
    }

    /// Records `name`, spliced into `urlpatterns` at `whole`, as a mount with
    /// an empty prefix.
    fn splice_into_urlpatterns(&mut self, name: Node<'_>, whole: Node<'_>) {
        if matches!(name.kind(), "identifier" | "attribute") {
            let name = self.text(name);
            self.splice_name(&name, whole);
        }
    }

    fn splice_name(&mut self, name: &str, whole: Node<'_>) {
        if name == "urlpatterns" {
            return;
        }
        self.analysis.url_inclusions.push(UrlConfInclusion {
            prefix: Some(String::new()),
            prefix_unresolved: false,
            target: IncludedUrlConf::Name {
                name: name.to_owned(),
            },
            span: span_of(whole, self.source),
        });
    }

    // ── HTTP observations ────────────────────────────────────────────

    fn observe_http(&mut self, callee: &Callee, arguments: Option<Node<'a>>, call: Node<'_>) {
        let Callee::Member { object, property } = callee else {
            return; // bare `get(...)` is not evidence of an HTTP client
        };
        let Some(verb) = HttpMethodHint::from_name(property) else {
            return;
        };
        let Some(args) = arguments else { return };
        let mut cursor = args.walk();
        let Some(first) = args
            .named_children(&mut cursor)
            .find(|n| n.kind() != "keyword_argument")
        else {
            return;
        };

        let known_client = object
            .last()
            .is_some_and(|o| HTTP_CLIENT_OBJECTS.contains(&o.as_str()));
        if !known_client && !self.looks_like_path(first) {
            return;
        }
        // A client-named receiver is evidence only when the argument could be
        // a URL. A literal with no `/` at all — `request.session.get("uid")` —
        // is a dictionary key, or a path relative to a base URL this analysis
        // cannot see; in neither case is the request path `/uid`. A variable
        // or an f-string is still observed: its value is simply unknown.
        if known_client && self.is_bare_word_literal(first) {
            return;
        }
        if object.last().is_some_and(|name| name == "session")
            && property == "get"
            && self.reads_a_row(args, first)
        {
            return;
        }
        self.record_expression_bindings(first);

        self.analysis.http_calls.push(HttpCallObservation {
            request_context: None,
            callee: callee.to_string(),
            method_hint: Some(verb),
            url: self.url_observation(first),
            enclosing: self.scope.last().cloned(),
            caller: None,
            // At `.get`, not at the start of a parenthesised chain whose
            // receiver sits on an earlier line (#168), as in TypeScript.
            span: request_span(
                call,
                call.child_by_field_name("function")
                    .filter(|callee| callee.kind() == "attribute")
                    .and_then(|callee| callee.child_by_field_name("attribute")),
                self.source,
            ),
        });
    }

    /// Records a `lambda` parameter or comprehension target that binds a name
    /// the URL reads (#172). Assignments, parameters and the other statement
    /// targets are recorded where they are written; these two are not, since
    /// a call's own name in them is [`Self::bound_in_expression`]'s question.
    ///
    /// The request call is the node being visited, so an identifier's frames
    /// are the ones inside the URL, kept as this search descends, then the
    /// walker's own.
    fn record_expression_bindings(&mut self, url: Node<'a>) {
        // Each node with the number of URL frames around it.
        let mut stack = vec![(url, 0)];
        let mut inner: Vec<(Node<'a>, Vec<(String, Node<'a>)>)> = Vec::new();
        while let Some((node, depth)) = stack.pop() {
            inner.truncate(depth);
            if node.kind() == "identifier" {
                let name = self.text(node);
                // The URL's frames, innermost first, then the walker's.
                let mut definition = None;
                let mut binding = None;
                for (frame, binders) in inner.iter().rev() {
                    count_frame_read();
                    if matches!(frame.kind(), "function_definition" | "class_definition") {
                        definition = Some(*frame);
                        break;
                    }
                    binding = binders.iter().find(|(n, _)| *n == name).map(|(_, b)| *b);
                    if binding.is_some() {
                        break;
                    }
                }
                if definition.is_none() && binding.is_none() {
                    binding = self.expression_binding(&name, node.start_byte());
                }
                if let Some(binding) = binding {
                    let span = span_of(binding, self.source);
                    if !self
                        .analysis
                        .name_bindings
                        .iter()
                        .any(|b| b.name == name && b.span == span)
                    {
                        // The binding's owner is the nearest `def` or
                        // `class` around the identifier: none is nearer than
                        // the binder, or the search would have stopped.
                        let inner_definition =
                            inner.iter().rev().map(|(frame, _)| *frame).find(|f| {
                                matches!(f.kind(), "function_definition" | "class_definition")
                            });
                        let owner = match inner_definition {
                            Some(definition) => self.owner(Some(definition)),
                            None => self.binding_owner(),
                        };
                        self.push_local_binding(name, &owner, binding);
                    }
                }
                continue;
            }
            if is_frame(node.kind()) {
                inner.push((node, frame_binders(node, self.source)));
            }
            let mut cursor = node.walk();
            let depth = inner.len();
            stack.extend(node.named_children(&mut cursor).map(|child| (child, depth)));
        }
    }

    fn looks_like_path(&self, node: Node<'_>) -> bool {
        let head = match node.kind() {
            "string" | "concatenated_string" => match self.url_observation(node) {
                UrlObservation::Literal { value } => value,
                UrlObservation::Template { parts } => match parts.first() {
                    Some(TemplatePart::Text { value }) => value.clone(),
                    _ => return false,
                },
                UrlObservation::Dynamic { .. } => return false,
            },
            _ => return false,
        };
        head.starts_with('/') || head.starts_with("http://") || head.starts_with("https://")
    }

    /// Whether a session is asked for a row, `session.get(Order, 1)`, and not a
    /// URL (#343): `SQLAlchemy`'s `get` takes a class and the row's identity,
    /// while that of `requests`, httpx and aiohttp takes one argument by position.
    fn reads_a_row(&self, arguments: Node<'_>, first: Node<'_>) -> bool {
        let name = match first.kind() {
            "identifier" => Some(first),
            "attribute" => first.child_by_field_name("attribute"),
            _ => None,
        };
        let is_a_class = name.is_some_and(|name| {
            let name = self.text(name);
            name.starts_with(char::is_uppercase) && name.contains(char::is_lowercase)
        });
        let mut cursor = arguments.walk();
        is_a_class
            && arguments
                .named_children(&mut cursor)
                .filter(|argument| argument.start_byte() > first.start_byte())
                .any(|argument| match argument.kind() {
                    "comment" | "dictionary_splat" | "list_splat" => false,
                    "keyword_argument" => argument
                        .child_by_field_name("name")
                        .is_some_and(|name| self.text(name) == "ident"),
                    _ => true,
                })
    }

    /// A plain string literal containing no `/`: `"chat_ids"`, `""`.
    fn is_bare_word_literal(&self, node: Node<'_>) -> bool {
        matches!(node.kind(), "string" | "concatenated_string")
            && matches!(
                self.url_observation(node),
                UrlObservation::Literal { value } if !value.contains('/')
            )
    }

    fn url_observation(&self, node: Node<'_>) -> UrlObservation {
        url_observation(node, self.source)
    }

    // ── Strings ──────────────────────────────────────────────────────

    fn extract_string(&mut self, node: Node<'_>) {
        let parts = template_parts(node, self.source);
        let has_substitution = parts
            .iter()
            .any(|p| matches!(p, TemplatePart::Expression { .. }));
        let fact = if has_substitution {
            // An f-string: structure preserved, expressions never evaluated.
            StringFact::Template {
                parts,
                span: span_of(node, self.source),
            }
        } else {
            StringFact::Literal {
                value: string_content(node, self.source),
                span: span_of(node, self.source),
            }
        };
        self.analysis.strings.push(fact);
    }

    /// Flattens a `+` chain; records it if any operand is a string literal.
    fn extract_concatenation(&mut self, node: Node<'_>) -> bool {
        if !is_plus_operator(node, self.source) {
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
            if is_plus_operator(node, self.source) {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    pending.push(right);
                    pending.push(left);
                    continue;
                }
            }
            if node.kind() == "string" {
                *has_string = true;
                // An f-string operand keeps its substitutions: dropping them
                // turned `f"/api/{VERSION}/" + "orders/"` into
                // `/api/orders/` (ninth review, AA-01).
                let template = template_parts(node, self.source);
                if template
                    .iter()
                    .any(|part| matches!(part, TemplatePart::Expression { .. }))
                {
                    for part in template {
                        parts.push(match part {
                            TemplatePart::Text { value } => ConcatPart::Literal { value },
                            TemplatePart::Expression { source, .. } => {
                                ConcatPart::Expression { source }
                            }
                        });
                    }
                } else {
                    parts.push(ConcatPart::Literal {
                        value: string_content(node, self.source),
                    });
                }
            } else {
                parts.push(ConcatPart::Expression {
                    source: self.text(node),
                });
            }
        }
    }
}

// ── Free helpers ────────────────────────────────────────────────────

/// A string node as a URL/path observation; anything else stays dynamic.
///
/// Adjacent literals are one string (#195): `"/api/a/" "b"` is the literal
/// `/api/a/b`, and a piece that is an f-string makes the whole a template
/// with that piece's substitutions, as one f-string would.
pub(crate) fn url_observation(node: Node<'_>, source: &Source<'_>) -> UrlObservation {
    match node.kind() {
        "string" | "concatenated_string" => {
            let parts = template_parts(node, source);
            if parts
                .iter()
                .any(|p| matches!(p, TemplatePart::Expression { .. }))
            {
                UrlObservation::Template { parts }
            } else {
                UrlObservation::Literal {
                    value: literal_text(node, source),
                }
            }
        }
        _ => UrlObservation::Dynamic {
            source: text_of(node, source),
        },
    }
}

/// Whether an attribute chain starts with a spread, `*a.b.c`: how
/// tree-sitter-python reads the only element of `[*a.b.c]`.
fn starts_with_splat(attribute: Node<'_>) -> bool {
    let mut object = attribute;
    while object.kind() == "attribute" {
        let Some(inner) = object.child_by_field_name("object") else {
            return false;
        };
        object = inner;
    }
    object.kind() == "list_splat"
}

/// The leading dots of a relative import (`from ..pkg import x` → `..`).
fn relative_prefix(node: Node<'_>, source: &str) -> String {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "relative_import" || child.kind() == "import_prefix" {
            return text_of(child, source);
        }
    }
    String::new()
}

/// Python's `async def` marker, whichever way the grammar attaches it.
fn node_has_async(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|c| !c.is_named() && c.kind() == "async")
}

/// The literal prefix a `re_path` mount pattern stands for, when it is one.
///
/// Django mounts a regex pattern by searching for it and handing the rest of
/// the path to the included patterns, so `^` mounts at the start with nothing
/// consumed and `^api-auth/` consumes exactly `api-auth/`. That is a reading of
/// the pattern, not a guess, only while nothing after the anchor is regex
/// syntax. Anything else — no anchor, a group, a class, an escape — is not
/// interpreted.
fn anchored_literal_prefix(pattern: &str) -> Option<String> {
    let rest = pattern.strip_prefix('^')?;
    let regex = rest.contains([
        '^', '$', '\\', '.', '[', ']', '(', ')', '{', '}', '*', '+', '?', '|',
    ]);
    (!regex).then(|| rest.to_owned())
}

/// Whether `object` is a single name a route registrar is known by: that of
/// `@app.get`, `@router.post`, `@bp.route`.
fn is_known_registrar(object: &[String]) -> bool {
    let [name] = object else {
        return false;
    };
    ROUTE_DECORATOR_OBJECTS.contains(&name.as_str())
        || name.ends_with("_router")
        || name.ends_with("_app")
        || name == "bp"
}

/// The text of a string literal, or of adjacent literals (`"/api/" "x/"`),
/// which Python joins into one string at compile time (#195). Substitutions
/// contribute nothing, as in [`string_content`].
fn literal_text(node: Node<'_>, source: &str) -> String {
    if node.kind() != "concatenated_string" {
        return string_content(node, source);
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for piece in node.named_children(&mut cursor) {
        if piece.kind() == "string" {
            out.push_str(&string_content(piece, source));
        }
    }
    out
}

/// The content of a `string` node: fragments and escapes, quotes and prefix
/// excluded. Substitutions contribute nothing (see [`template_parts`]).
///
/// Escape sequences stay as written, but an f-string's `{{` and `}}` are
/// one brace each: that is f-string syntax, not an escape, and the value
/// Python builds — the path `FastAPI` serves for `f"/items/{{item_id}}"` is
/// `/items/{item_id}` — has the single brace (#216).
fn string_content(node: Node<'_>, source: &str) -> String {
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "string_content" => push_content(child, source, &mut out),
            "escape_sequence" => {
                out.push_str(child.utf8_text(source.as_bytes()).unwrap_or_default());
            }
            _ => {}
        }
    }
    out
}

/// Appends a `string_content` node's text with each f-string brace escape
/// (`{{`, `}}`) reduced to its brace. The grammar marks those only inside an
/// f-string, so a plain string's `{{` is copied as the two braces it is.
fn push_content(content: Node<'_>, source: &str, out: &mut String) {
    let mut at = content.start_byte();
    let mut cursor = content.walk();
    for child in content.children(&mut cursor) {
        if child.kind() == "escape_interpolation" {
            out.push_str(source.get(at..child.start_byte()).unwrap_or_default());
            // `{{` → `{`, `}}` → `}`.
            out.push_str(
                source
                    .get(child.start_byte()..=child.start_byte())
                    .unwrap_or_default(),
            );
            at = child.end_byte();
        }
    }
    out.push_str(source.get(at..content.end_byte()).unwrap_or_default());
}

/// A string node's parts. An f-string yields interleaved text and expressions;
/// a plain string yields a single text part.
///
/// Expressions are preserved as source text with their span — never evaluated.
/// `f"/orders/{order_id}"` stays `/orders/` + `order_id`, and turning that into
/// a concrete path is M05's problem, not M02's.
///
/// Adjacent literals (`"/api/" f"{v}/"`) are one string to Python, so a
/// `concatenated_string` yields one sequence of parts, text runs joined
/// across the pieces (#195).
fn template_parts(node: Node<'_>, source: &Source<'_>) -> Vec<TemplatePart> {
    let mut parts: Vec<TemplatePart> = Vec::new();
    if node.kind() == "concatenated_string" {
        let mut cursor = node.walk();
        for piece in node.named_children(&mut cursor) {
            if piece.kind() == "string" {
                push_template_parts(piece, source, &mut parts);
            }
        }
    } else {
        push_template_parts(node, source, &mut parts);
    }
    parts
}

/// Appends one `string` node's parts to `parts`, joining its leading text to
/// a text part already there.
fn push_template_parts(node: Node<'_>, source: &Source<'_>, parts: &mut Vec<TemplatePart>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "string_content" | "escape_sequence" => {
                let mut text = String::new();
                if child.kind() == "string_content" {
                    push_content(child, source, &mut text);
                } else {
                    text.push_str(child.utf8_text(source.as_bytes()).unwrap_or_default());
                }
                if let Some(TemplatePart::Text { value }) = parts.last_mut() {
                    value.push_str(&text);
                } else {
                    parts.push(TemplatePart::Text { value: text });
                }
            }
            "interpolation" => {
                let mut inner = child.walk();
                let named: Vec<Node<'_>> = child.named_children(&mut inner).collect();
                if let Some(expr) = named.first() {
                    // `{n:03d}`, `{x!r}` and `{x=}` change the text: keep the
                    // whole substitution, which no evaluator form accepts,
                    // rather than the bare name (ninth review, AA-01
                    // neighbour; tenth review, AB-01). Anything besides the
                    // braces and the expression is such a change.
                    //
                    // Exactly one brace comes off each side: a nested format
                    // spec ends in its own `}`, and `x:>{10}` must keep it
                    // (#216).
                    let text = if named.len() > 1 || child.child_count() > 3 {
                        let whole = text_of(child, source);
                        let inner = whole.strip_prefix('{').unwrap_or(&whole);
                        inner.strip_suffix('}').unwrap_or(inner).to_owned()
                    } else {
                        text_of(*expr, source)
                    };
                    parts.push(TemplatePart::Expression {
                        source: text,
                        span: span_of(*expr, source),
                    });
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn is_plus_operator(node: Node<'_>, source: &str) -> bool {
    node.kind() == "binary_operator"
        && node
            .child_by_field_name("operator")
            .is_some_and(|op| op.utf8_text(source.as_bytes()) == Ok("+"))
}

/// Upgrades module-scope symbols named in `__all__` to `Exported`.
///
/// `__all__` is Python's genuine export declaration, so honouring it is
/// observation rather than invention. Symbols *not* listed keep
/// [`ExportStatus::NotApplicable`]: their absence from `__all__` affects
/// `from module import *` only, and does not make them un-importable.
fn apply_dunder_all(analysis: &mut FileAnalysis, exported: &[String]) {
    for name in exported {
        for symbol in &mut analysis.symbols {
            if symbol.enclosing.is_none() && &symbol.name == name {
                symbol.export = ExportStatus::Exported;
            }
        }
    }
}

/// Error and missing nodes become diagnostics; extraction of the rest continues.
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
            continue;
        }
        if node.is_missing() {
            analysis.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                kind: DiagnosticKind::MissingToken,
                // A grammar token name, never source text.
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

/// The text of a plain dotted name, `a` or `a.b.c`: `None` when any part is a
/// call, a subscript or anything else that is not a name.
fn dotted_name(node: Node<'_>, source: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut current = node;
    while current.kind() == "attribute" {
        parts.push(&source[current.child_by_field_name("attribute")?.byte_range()]);
        current = current.child_by_field_name("object")?;
    }
    if current.kind() != "identifier" {
        return None;
    }
    parts.push(&source[current.byte_range()]);
    parts.reverse();
    Some(parts.join("."))
}

/// Whether a name or attribute chain is one a router or an application goes by.
fn is_named_as_a_router(text: &str) -> bool {
    let last = text.rsplit('.').next().unwrap_or(text);
    matches!(last, "app" | "application" | "api")
        || last.ends_with("router")
        || last.ends_with("_app")
        || last.ends_with("_api")
        || is_named_as_a_blueprint(last)
}

/// Whether a name or attribute chain is one a blueprint goes by: `bp`,
/// `auth_bp`, `views.blueprint`.
fn is_named_as_a_blueprint(text: &str) -> bool {
    let last = text.rsplit('.').next().unwrap_or(text);
    last == "bp" || last.ends_with("_bp") || last.ends_with("blueprint")
}

/// Where those of `nodes` that are `wanted` start, in order.
fn places<'t>(nodes: &[Node<'t>], wanted: impl Fn(Node<'t>) -> bool) -> Vec<usize> {
    let wanted = nodes.iter().filter(|node| wanted(**node));
    let mut places: Vec<usize> = wanted.map(Node::start_byte).collect();
    places.sort_unstable();
    places
}

/// Whether one of `places`, in order, is inside `node`.
fn holds_one(places: &[usize], node: Node<'_>) -> bool {
    let range = node.byte_range();
    let next = places.partition_point(|at| *at < range.start);
    places.get(next).is_some_and(|at| *at < range.end)
}

/// Whether `text`, an attribute's, is plainly names joined by dots, so that it
/// is itself the dotted name. One that is not may still be, `a . b`.
fn is_plain_chain(text: &str) -> bool {
    let is_name = |part: &str| {
        !part.is_empty()
            && !part.starts_with(|c: char| c.is_ascii_digit())
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    text.split('.').all(is_name) && !matches!(first_name(text), "None" | "True" | "False")
}

/// The name a chain written `text` starts with: `a` of `a.b`. Empty when it
/// starts with none, as `"".b` does.
fn first_name(text: &str) -> &str {
    let end = text.find(|c: char| c.is_ascii() && !(c.is_ascii_alphanumeric() || c == '_'));
    &text[..end.unwrap_or(text.len())]
}

/// The names a value is made of, when that is all it is: see
/// [`AssignedValue`].
fn assigned_value(node: Node<'_>, source: &str) -> Option<AssignedValue> {
    let node = unwrap_python_value(node);
    match node.kind() {
        "none" => Some(AssignedValue::Name {
            name: "None".to_owned(),
        }),
        // `a if condition else b`: the condition is the middle child.
        "conditional_expression" => {
            let mut cursor = node.walk();
            let parts: Vec<Node<'_>> = node
                .named_children(&mut cursor)
                .filter(|child| child.kind() != "comment")
                .collect();
            let [one, _, other] = parts.as_slice() else {
                return None;
            };
            Some(AssignedValue::Choice {
                values: vec![
                    assigned_value(*one, source)?,
                    assigned_value(*other, source)?,
                ],
            })
        }
        "call" => {
            let function = dotted_name(node.child_by_field_name("function")?, source)?;
            if function.rsplit('.').next() != Some("cast") {
                return None;
            }
            let arguments = node.child_by_field_name("arguments")?;
            let mut cursor = arguments.walk();
            let given: Vec<Node<'_>> = arguments
                .named_children(&mut cursor)
                .filter(|child| child.kind() != "comment")
                .collect();
            match given.as_slice() {
                [kind, value] if !matches!(kind.kind(), "keyword_argument" | "list_splat") => {
                    Some(AssignedValue::Cast {
                        function,
                        value: Box::new(assigned_value(*value, source)?),
                    })
                }
                _ => None,
            }
        }
        _ => dotted_name(node, source).map(|name| AssignedValue::Name { name }),
    }
}

/// The value inside any parentheses, and at the end of a chained assignment:
/// `("orders")` and `x = "orders"` are the string.
/// Whether a call is given `*args` or `**options`, which may hold anything.
fn has_splat(arguments: Node<'_>) -> bool {
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .any(|argument| matches!(argument.kind(), "list_splat" | "dictionary_splat"))
}

fn unwrap_python_value(mut node: Node<'_>) -> Node<'_> {
    loop {
        let inner = match node.kind() {
            "parenthesized_expression" => {
                // `(  # legacy\n "t")`: the comment is a named child (V-10).
                let mut cursor = node.walk();
                node.named_children(&mut cursor)
                    .find(|child| child.kind() != "comment")
            }
            "assignment" => node.child_by_field_name("right"),
            _ => None,
        };
        let Some(inner) = inner else {
            break;
        };
        node = inner;
    }
    node
}

// Counts the frames the scope questions read, so a test can check that the
// work grows with the nesting rather than with its square or cube (issue
// #214). Nothing outside tests.
#[cfg(test)]
thread_local! {
    static FRAMES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn count_frame_read() {
    #[cfg(test)]
    FRAMES_READ.with(|v| v.set(v.get() + 1));
}

// Counts the names read out of expressions, so a test can check that nested
// calls do not each read what is below them. Nothing outside tests.
#[cfg(test)]
thread_local! {
    static NAMES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn count_name_read() {
    #[cfg(test)]
    NAMES_READ.with(|v| v.set(v.get() + 1));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names read out of expressions while extracting `source`, with what
    /// was extracted.
    fn names_read(source: &str) -> (usize, FileAnalysis) {
        let mut extractor = PythonExtractor::new().expect("grammar loads");
        NAMES_READ.with(|v| v.set(0));
        let analysis = extractor.extract("nested.py", source);
        assert_eq!(analysis.status, ParseStatus::Complete);
        (NAMES_READ.with(std::cell::Cell::get), analysis)
    }

    #[test]
    fn nested_calls_in_a_file_with_a_router_read_each_name_once() {
        // An 18 KB file nested like this took 1.6 GB: each call held its own
        // copy of every name in the calls it is passed.
        const DEPTH: usize = 3_000;
        let nested =
            |open: &str, close: &str| format!("{}x{}", open.repeat(DEPTH), close.repeat(DEPTH));
        let route = "app = FastAPI()\n@app.get('/i')\ndef z():\n    return ";
        for (shape, body) in [
            ("one argument", nested("q(", ")")),
            ("a call beside it", nested("q(", ", f(y))")),
            ("a call before it", nested("q(f(y), ", ")")),
            ("a keyword", nested("q(k=", ")")),
            ("a list", nested("q([", "])")),
            ("a mounted router", nested("app.include_router(", ")")),
            (
                "a mounted router after a call",
                nested("app.include_router(prefix=f(y), router=", ")"),
            ),
        ] {
            let (read, analysis) = names_read(&format!("{route}{body}\n"));
            // At most `q`, `f` and `y`, or two chains more, at each level; and
            // once more where a `return` holds what was already read.
            assert!(read <= 8 * DEPTH, "{shape}: {read} names read");
            assert!(analysis.router_facts.passed.len() >= DEPTH, "{shape}");
        }
        let chain = format!("{route}1\n{}q(x)\n", "a = ".repeat(DEPTH));
        let (read, _) = names_read(&chain);
        assert!(
            read <= 8 * DEPTH,
            "a chain of assignments: {read} names read"
        );
    }

    #[test]
    fn a_nested_call_has_the_names_in_it_and_shares_them() {
        let (_, analysis) = names_read(
            "from fastapi import FastAPI\napp = FastAPI()\n\
             def z():\n    \
             outer(a.b, mid(c, k=inner(d . e, *f), g=[h]), i(j), (l))\n",
        );
        let arguments = |callee: &str| {
            let passed = &analysis.router_facts.passed;
            passed
                .iter()
                .flat_map(|p| p.positional.iter().chain(p.keywords.iter().map(|(_, v)| v)))
                .find_map(|value| match value {
                    RouterValue::Call {
                        callee: c,
                        arguments,
                    } if c == callee => Some(arguments),
                    _ => None,
                })
                .expect("the call is passed")
        };
        // Last first, without the keywords.
        assert_eq!(arguments("mid")[..], ["h", "f", "d.e", "inner", "c"]);
        assert_eq!(arguments("inner")[..], ["f", "d.e"]);
        assert_eq!(arguments("i")[..], ["j"]);
        assert!(arguments("mid").shares_with(arguments("inner")));
        assert!(!arguments("mid").shares_with(arguments("i")));
    }

    #[test]
    fn a_name_missing_at_the_end_of_an_expression_is_in_it() {
        // The parser supplies an empty name after `else`. It has no width, so
        // it starts where the expression ends.
        let mut extractor = PythonExtractor::new().expect("grammar loads");
        let analysis = extractor.extract("broken.py", "app.include_router(1 if x else)\n");
        let [passed] = &analysis.router_facts.passed[..] else {
            panic!("one call is passed something");
        };
        let [RouterValue::Expression(names)] = &passed.positional[..] else {
            panic!("it is passed an expression");
        };
        assert_eq!(names[..], ["", "x"]);
    }

    /// Frames and parents read, calls recorded and deferred calls
    /// extracting `source`.
    fn work(source: &str) -> (usize, usize, usize) {
        let mut extractor = PythonExtractor::new().expect("grammar loads");
        FRAMES_READ.with(|v| v.set(0));
        crate::syntax::PARENT_LOOKUPS.with(|v| v.set(0));
        let analysis = extractor.extract("nested.py", source);
        let deferred = analysis.calls.iter().filter(|c| c.deferred).count();
        (
            FRAMES_READ.with(std::cell::Cell::get)
                + crate::syntax::PARENT_LOOKUPS.with(std::cell::Cell::get),
            analysis.calls.len(),
            deferred,
        )
    }

    /// The shapes of issue #214, `n` calls deep: `f(f(…f(1)…))`, a `+`
    /// chain of `n` calls, and the nested calls under a lambda, a
    /// comprehension and a walrus in a function, so every scope question
    /// has frames to read; then `n` list comprehensions and `n` generators,
    /// each in the iterable of the next, so the frames themselves nest.
    fn nested(n: usize) -> String {
        let deep = format!("{}1{}", "f(".repeat(n), ")".repeat(n));
        let chain: Vec<String> = (0..n).map(|i| format!("g({i})")).collect();
        let mut lists = String::from("[1]");
        let mut generators = String::from("(1,)");
        for _ in 0..n {
            lists = format!("[f(i) for i in {lists}]");
            generators = format!("(f(i) for i in {generators})");
        }
        format!(
            "x = {deep}\ny = {}\n\ndef v(items):\n    return lambda h: [(w := {deep}) for i in items]\n\
             l = {lists}\ng = {generators}\n",
            chain.join(" + ")
        )
    }

    #[test]
    fn scope_work_grows_with_the_nesting_not_with_its_square() {
        let (small, small_calls, small_deferred) = work(&nested(200));
        let (large, large_calls, large_deferred) = work(&nested(400));
        assert_eq!(small_calls, 5 * 200);
        assert_eq!(large_calls, 5 * 400);
        // The calls in the lambda's body run only when it is called, and a
        // generator's only when it is iterated.
        assert_eq!(small_deferred, 2 * 200);
        assert_eq!(large_deferred, 2 * 400);
        // Doubling the depth doubles the work; an ancestor climb per call
        // quadruples it at least.
        assert!(
            large * 10 <= small * 25,
            "{small} frames read at depth 200, {large} at depth 400"
        );
    }

    /// `n` comprehensions, each the first iterable of the next, that all bind
    /// the name they call: every call but one is written outside a frame that
    /// binds its name.
    #[test]
    fn a_name_every_nested_frame_binds_is_not_looked_for_in_each() {
        let nested = |n: usize| {
            let mut source = String::from("i()");
            for _ in 0..n {
                source = format!("[i() for i in {source}]");
            }
            source
        };
        let (small, small_calls, _) = work(&nested(200));
        let (large, large_calls, _) = work(&nested(400));
        assert_eq!((small_calls, large_calls), (201, 401));
        assert!(
            large * 10 <= small * 25,
            "{small} frames read at depth 200, {large} at depth 400"
        );
    }

    /// Each call as `callee@line bound deferred`, each name binding as
    /// `name@line function class`, and each module or class variable.
    fn scope_facts(source: &str) -> Vec<String> {
        let mut extractor = PythonExtractor::new().expect("grammar loads");
        let analysis = extractor.extract("scopes.py", source);
        let calls = analysis.calls.iter().map(|c| {
            format!(
                "call {}@{} {} {}",
                c.callee, c.span.start_line, c.bound_in_expression, c.deferred
            )
        });
        let bindings = analysis.name_bindings.iter().map(|b| {
            format!(
                "bind {}@{} {:?} {:?}",
                b.name, b.span.start_line, b.function, b.class
            )
        });
        let variables = analysis
            .symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Variable)
            .map(|s| format!("var {}@{} {:?}", s.name, s.span.start_line, s.enclosing));
        calls.chain(bindings).chain(variables).collect()
    }

    #[test]
    fn the_frames_answer_what_the_ancestors_did() {
        // A decorated method's lambda, comprehension and generator; a lambda
        // default; a walrus under `if` in a class body; binders inside a
        // request's URL; and calls after each frame has closed.
        let source = "\
u = '/u'
p = '/p'
class C:
    @staticmethod
    def m(items):
        a = lambda f: f()
        b = [g() for g in items]
        c = (h() for _ in load(items))
        d = lambda k=k(): k
        run = d
        return run()
    if flag:
        (abstract := True), (e := d)
    e()

def v(urls):
    return [requests.get('/a/' + u) for u in urls], requests.get((lambda p: p)('/b/' + q))
f()
";
        let expected = [
            "call f@6 true true",
            "call g@7 true false",
            "call h@8 false true",
            "call load@8 false false",
            // A default is evaluated outside the lambda (#343).
            "call k@9 false false",
            "call run@11 false false",
            "call e@14 false false",
            "call requests.get@17 false false",
            "call requests.get@17 false false",
            "call f@18 false false",
            "bind run@10 Some(\"m\") None",
            "bind e@13 None Some(\"C\")",
            "bind u@17 Some(\"v\") None",
            "bind p@17 Some(\"v\") None",
            "var u@1 None",
            "var p@2 None",
            "var abstract@13 Some(\"C\")",
        ];
        assert_eq!(scope_facts(source), expected);
    }
}
