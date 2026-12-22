//! The client facts of a TypeScript or TSX file; see [`crate::clients`].

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use crate::clients::{
    BaseChange, ClientBinding, ClientCall, ClientExpr, ClientFacts, ClientObject, ClientParam,
    ClientPass, ClientRequest, ClientScope, MAX_EXPRESSION_DEPTH, ScopeKind, visit,
};
use crate::model::{Span, UrlObservation};
use crate::syntax::{has_keyword_child, span_of, text_of};
use crate::typescript::{request_location, string_content, template_parts};

/// Reads the facts of the file under `root`. `requests` are the spans of the
/// HTTP calls the extractor observed in it.
pub(crate) fn client_facts(root: Node<'_>, source: &str, requests: &HashSet<Span>) -> ClientFacts {
    let mut facts = ClientFacts::default();
    facts
        .scopes
        .push(ClientScope::new(ScopeKind::Module, None, None));
    let mut builder = Builder {
        source,
        facts,
        scope_of: HashMap::new(),
        requests,
    };
    visit(root, |node, scope| builder.read(node, scope));
    builder.facts
}

struct Builder<'a> {
    source: &'a str,
    facts: ClientFacts,
    /// The scope each function, class or block node opens.
    scope_of: HashMap<usize, usize>,
    requests: &'a HashSet<Span>,
}

fn opens(kind: &str) -> Option<ScopeKind> {
    match kind {
        "class_declaration" | "abstract_class_declaration" | "class" => Some(ScopeKind::Class),
        "statement_block" => Some(ScopeKind::Block),
        _ if is_function(kind) => Some(ScopeKind::Function),
        _ => None,
    }
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function"
            | "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "method_definition"
    )
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect()
}

impl Builder<'_> {
    fn text(&self, node: Node<'_>) -> String {
        text_of(node, self.source)
    }

    /// A property or export name, quoted or not; `None` for a computed one.
    fn key(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "computed_property_name" => None,
            "string" => Some(string_content(node, self.source)),
            _ => Some(self.text(node)),
        }
    }

    /// The scope `node` opens in `scope`, or `scope` itself. An expression
    /// may name a function before the walk reaches it, so it is opened once by
    /// whichever comes first.
    fn open(&mut self, node: Node<'_>, scope: usize) -> usize {
        let Some(kind) = opens(node.kind()) else {
            return scope;
        };
        if let Some(known) = self.scope_of.get(&node.id()) {
            return *known;
        }
        let inner = self.facts.scopes.len();
        let name = node.child_by_field_name("name").map(|n| self.text(n));
        self.facts
            .scopes
            .push(ClientScope::new(kind, Some(scope), name));
        self.scope_of.insert(node.id(), inner);
        // `this` is the object in a class's own methods and fields, and in the
        // arrow functions they hold. Any other function has a `this` of its
        // own, which is not known.
        let this = match kind {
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
            self.push(inner, "this".to_owned(), value, inner, node);
        }
        inner
    }

    fn push(
        &mut self,
        bound_in: usize,
        name: String,
        value: ClientExpr,
        scope: usize,
        at: Node<'_>,
    ) {
        self.facts.bind(
            bound_in,
            name,
            ClientBinding {
                value,
                scope,
                at: span_of(at),
                within: None,
            },
        );
    }

    /// Reads one node; gives the scope of what is under it.
    fn read(&mut self, node: Node<'_>, scope: usize) -> usize {
        let inner = self.open(node, scope);
        self.read_node(node, scope);
        inner
    }

    fn read_node(&mut self, node: Node<'_>, scope: usize) {
        if is_function(node.kind()) {
            self.read_function(node, scope);
            return;
        }
        match node.kind() {
            "import_statement" => self.read_import(node),
            "export_statement" => self.read_export(node, scope),
            "class_declaration" | "abstract_class_declaration" | "class" => {
                let inner = self.open(node, scope);
                self.facts.scopes[inner].bases = children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "class_heritage")
                    .flat_map(children)
                    .filter(|n| n.kind() == "extends_clause")
                    .filter_map(|n| n.child_by_field_name("value"))
                    .map(|base| self.expr(base, scope, 0))
                    .collect();
                if let (true, Some(name)) =
                    (node.kind() != "class", node.child_by_field_name("name"))
                {
                    let name = self.text(name);
                    self.push(scope, name, ClientExpr::Scope(inner), scope, node);
                }
            }
            "public_field_definition" => {
                if let Some(name) = node.child_by_field_name("name").and_then(|n| self.key(n)) {
                    let value = match node.child_by_field_name("value") {
                        Some(value) => self.expr(value, scope, 0),
                        None => ClientExpr::Typed(self.types(node.child_by_field_name("type"))),
                    };
                    self.push(scope, name, value, scope, node);
                }
            }
            "variable_declaration" | "lexical_declaration" => {
                // `var` is the whole function's.
                let bound_in = if node.kind() == "variable_declaration" {
                    self.facts
                        .nearest(scope, ScopeKind::Function)
                        .unwrap_or_default()
                } else {
                    scope
                };
                for declarator in children(node) {
                    if let Some(name) = declarator.child_by_field_name("name") {
                        let value = declarator
                            .child_by_field_name("value")
                            .map_or(ClientExpr::Nothing, |value| self.expr(value, scope, 0));
                        self.bind(name, value, bound_in, scope);
                    }
                }
            }
            "for_in_statement" => {
                if let (Some(_), Some(left)) = (
                    node.child_by_field_name("kind"),
                    node.child_by_field_name("left"),
                ) {
                    self.bind(left, ClientExpr::Opaque, scope, scope);
                }
            }
            "assignment_expression" => {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    let value = self.expr(right, scope, 0);
                    self.assign(left, value, scope);
                }
            }
            "return_statement" => {
                if let (Some(value), Some(function)) = (
                    children(node).into_iter().next(),
                    self.facts.nearest(scope, ScopeKind::Function),
                ) {
                    self.push_return(value, scope, function);
                }
            }
            "call_expression" | "new_expression" => self.read_call(node, scope),
            _ => {}
        }
    }

    fn read_function(&mut self, node: Node<'_>, scope: usize) {
        let inner = self.open(node, scope);
        if matches!(
            node.kind(),
            "function_declaration" | "generator_function_declaration" | "method_definition"
        ) {
            if let Some(name) = node.child_by_field_name("name").and_then(|n| self.key(n)) {
                // An object literal's method is not a name in scope.
                let member = node.kind() == "method_definition";
                if !member || self.facts.scopes[scope].kind == ScopeKind::Class {
                    self.push(scope, name, ClientExpr::Scope(inner), scope, node);
                }
            }
            self.facts.scopes[inner].property = has_keyword_child(node, "get");
        }
        if let Some(only) = node.child_by_field_name("parameter") {
            self.read_param(only, only, None, inner);
        }
        for parameter in node
            .child_by_field_name("parameters")
            .map(children)
            .unwrap_or_default()
        {
            let Some(pattern) = parameter.child_by_field_name("pattern") else {
                continue;
            };
            let default = parameter
                .child_by_field_name("value")
                .map(|value| self.expr(value, scope, 0));
            self.read_param(parameter, pattern, default, inner);
        }
        if let Some(body) = node
            .child_by_field_name("body")
            .filter(|body| body.kind() != "statement_block")
        {
            self.push_return(body, inner, inner);
        }
    }

    fn read_param(
        &mut self,
        parameter: Node<'_>,
        pattern: Node<'_>,
        default: Option<ClientExpr>,
        inner: usize,
    ) {
        let index = self.facts.scopes[inner].params.len();
        let types = self.types(parameter.child_by_field_name("type"));
        let name = self.text(pattern);
        self.facts.scopes[inner].params.push(ClientParam {
            name: name.clone(),
            types,
            default,
        });
        if pattern.kind() != "identifier" {
            self.bind(pattern, ClientExpr::Opaque, inner, inner);
            return;
        }
        // `constructor(private client: Client)` declares the field too.
        let field = children(parameter)
            .iter()
            .any(|n| n.kind() == "accessibility_modifier")
            || has_keyword_child(parameter, "readonly");
        if let (true, Some(class)) = (field, self.facts.scopes[inner].parent) {
            self.push(
                class,
                name.clone(),
                ClientExpr::Param(index),
                inner,
                parameter,
            );
        }
        self.push(inner, name, ClientExpr::Param(index), inner, parameter);
    }

    /// The names a type annotation gives, `|` looked through.
    fn types(&self, annotation: Option<Node<'_>>) -> Vec<ClientExpr> {
        let mut out = Vec::new();
        let mut stack: Vec<_> = annotation.into_iter().collect();
        while let Some(node) = stack.pop() {
            match node.kind() {
                "type_annotation" | "union_type" | "parenthesized_type" => {
                    stack.extend(children(node));
                }
                "type_identifier" => out.push(ClientExpr::Ref(vec![self.text(node)])),
                _ => {}
            }
        }
        out
    }

    fn push_return(&mut self, value: Node<'_>, scope: usize, function: usize) {
        let binding = ClientBinding {
            value: self.expr(value, scope, 0),
            scope,
            at: span_of(value),
            within: None,
        };
        self.facts.scopes[function].returns.push(binding);
    }

    /// Binds each name in a declaration's pattern. A destructured name is the
    /// property it is taken from.
    fn bind(&mut self, pattern: Node<'_>, value: ClientExpr, bound_in: usize, scope: usize) {
        let mut stack = vec![(pattern, value)];
        while let Some((pattern, value)) = stack.pop() {
            match pattern.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => {
                    let name = self.text(pattern);
                    self.push(bound_in, name, value, scope, pattern);
                }
                "object_pattern" => {
                    for entry in children(pattern) {
                        let of = |name: Option<String>| match (&value, name) {
                            (ClientExpr::Opaque, _) | (_, None) => ClientExpr::Opaque,
                            (value, Some(name)) => ClientExpr::Attr(Box::new(value.clone()), name),
                        };
                        match entry.kind() {
                            "shorthand_property_identifier_pattern" => {
                                let from = of(Some(self.text(entry)));
                                stack.push((entry, from));
                            }
                            "pair_pattern" => {
                                let key =
                                    entry.child_by_field_name("key").and_then(|k| self.key(k));
                                if let Some(inner) = entry.child_by_field_name("value") {
                                    stack.push((inner, of(key)));
                                }
                            }
                            // `{ client = other }`: either.
                            _ => stack.extend(
                                children(entry)
                                    .into_iter()
                                    .next()
                                    .map(|inner| (inner, ClientExpr::Opaque)),
                            ),
                        }
                    }
                }
                "array_pattern" | "rest_pattern" | "assignment_pattern" => stack.extend(
                    children(pattern)
                        .into_iter()
                        .map(|inner| (inner, ClientExpr::Opaque)),
                ),
                _ => {}
            }
        }
    }

    fn assign(&mut self, left: Node<'_>, value: ClientExpr, scope: usize) {
        match left.kind() {
            "identifier" => {
                let name = self.text(left);
                let mut bound_in = scope;
                while !self.facts.scopes[bound_in].bindings.contains_key(&name)
                    || self.facts.scopes[bound_in].kind == ScopeKind::Class
                {
                    let Some(parent) = self.facts.scopes[bound_in].parent else {
                        break;
                    };
                    bound_in = parent;
                }
                self.push(bound_in, name, value, scope, left);
            }
            "member_expression" => {
                let (Some(object), Some(property)) = (
                    left.child_by_field_name("object"),
                    left.child_by_field_name("property"),
                ) else {
                    return;
                };
                if object.kind() != "this" {
                    return;
                }
                if let Some(class) = self.class_of_this(scope) {
                    let name = self.text(property);
                    self.push(class, name, value, scope, left);
                }
            }
            _ => {}
        }
    }

    fn class_of_this(&self, scope: usize) -> Option<usize> {
        let mut current = Some(scope);
        while let Some(index) = current {
            let found = &self.facts.scopes[index];
            if let Some(this) = found.bindings.get("this") {
                return this.iter().find_map(|binding| {
                    if let ClientExpr::Instance(class) = binding.value {
                        Some(class)
                    } else {
                        None
                    }
                });
            }
            current = found.parent;
        }
        None
    }

    fn read_import(&mut self, node: Node<'_>) {
        let Some(module) = node
            .child_by_field_name("source")
            .map(|n| string_content(n, self.source))
        else {
            return;
        };
        if has_keyword_child(node, "type") {
            return;
        }
        let import = |name: Option<String>| ClientExpr::Import {
            module: module.clone(),
            name,
        };
        for part in children(node)
            .into_iter()
            .filter(|n| n.kind() == "import_clause")
            .flat_map(children)
        {
            match part.kind() {
                "identifier" => {
                    let name = self.text(part);
                    self.push(0, name, import(Some("default".to_owned())), 0, part);
                }
                "namespace_import" => {
                    if let Some(name) = children(part).into_iter().next() {
                        let name = self.text(name);
                        self.push(0, name, import(None), 0, part);
                    }
                }
                _ => {
                    for spec in children(part) {
                        let Some(name) = spec.child_by_field_name("name") else {
                            continue;
                        };
                        let local = spec.child_by_field_name("alias").unwrap_or(name);
                        let (local, imported) = (self.text(local), self.key(name));
                        self.push(0, local, import(imported), 0, spec);
                    }
                }
            }
        }
    }

    /// `export default x`, `export { a as b }`, `export … from './x'`. A
    /// declaration exported under its own name is found by that name.
    fn read_export(&mut self, node: Node<'_>, scope: usize) {
        if scope != 0 {
            return;
        }
        let module = node
            .child_by_field_name("source")
            .map(|n| string_content(n, self.source));
        let mut exports = Vec::new();
        if has_keyword_child(node, "default") {
            let value = node
                .child_by_field_name("value")
                .map(|value| self.expr(value, scope, 0))
                .or_else(|| {
                    let declaration = node.child_by_field_name("declaration")?;
                    opens(declaration.kind())
                        .map(|_| ClientExpr::Scope(self.open(declaration, scope)))
                });
            exports.extend(value.map(|value| ("default".to_owned(), value)));
        }
        let mut clauses = false;
        for part in children(node) {
            match part.kind() {
                "export_clause" => {
                    clauses = true;
                    for spec in children(part) {
                        let Some(name) = spec.child_by_field_name("name") else {
                            continue;
                        };
                        let alias = spec.child_by_field_name("alias").unwrap_or(name);
                        let (Some(name), Some(alias)) = (self.key(name), self.key(alias)) else {
                            continue;
                        };
                        let value = match &module {
                            Some(module) => ClientExpr::Import {
                                module: module.clone(),
                                name: Some(name),
                            },
                            None if name == alias => continue,
                            None => ClientExpr::Ref(vec![name]),
                        };
                        exports.push((alias, value));
                    }
                }
                "namespace_export" => {
                    clauses = true;
                    if let (Some(name), Some(module)) = (children(part).into_iter().next(), &module)
                    {
                        exports.extend(self.key(name).map(|name| {
                            let module = module.clone();
                            (name, ClientExpr::Import { module, name: None })
                        }));
                    }
                }
                _ => {}
            }
        }
        for (name, value) in exports {
            let binding = ClientBinding {
                value,
                scope: 0,
                at: span_of(node),
                within: None,
            };
            self.facts.scopes[0]
                .exports
                .entry(name)
                .or_default()
                .push(binding);
        }
        if let (false, Some(module)) = (clauses, module) {
            self.facts.scopes[0].stars.push(module);
        }
    }

    fn read_call(&mut self, node: Node<'_>, scope: usize) {
        let ClientExpr::Call(call) = self.expr(node, scope, 0) else {
            return;
        };
        let (receiver, method) = match &call.callee {
            ClientExpr::Ref(chain) if chain.len() > 1 => (
                ClientExpr::Ref(chain[..chain.len() - 1].to_vec()),
                chain[chain.len() - 1].clone(),
            ),
            ClientExpr::Attr(object, method) => ((**object).clone(), method.clone()),
            _ => (ClientExpr::Opaque, String::new()),
        };
        if node.kind() == "call_expression" {
            let span = request_location(node);
            if self.requests.contains(&span) {
                let objects = call
                    .args
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (_, value))| match value {
                        ClientExpr::Object(object) => Some((index, object.clone())),
                        _ => None,
                    })
                    .collect();
                self.facts.requests.push(ClientRequest {
                    span,
                    scope,
                    receiver,
                    objects,
                });
                return;
            }
            if method == "use" {
                self.facts.changes.push(BaseChange {
                    client: receiver,
                    scope,
                    at: span_of(node),
                    sets: false,
                });
            }
        }
        // `super({ … })` configures the class around it.
        if matches!(&call.callee, ClientExpr::Ref(chain) if chain == &["super"]) {
            if let Some(class) = self.facts.nearest(scope, ScopeKind::Class) {
                self.facts.scopes[class].super_init = Some((scope, *call));
            }
            return;
        }
        if ClientFacts::hands_over(&call) {
            self.facts.passes.push(ClientPass { scope, call: *call });
        }
    }

    fn expr(&mut self, node: Node<'_>, scope: usize, depth: usize) -> ClientExpr {
        if depth > MAX_EXPRESSION_DEPTH {
            return ClientExpr::Opaque;
        }
        let depth = depth + 1;
        let first = |node| children(node).into_iter().next();
        match node.kind() {
            "undefined" | "null" => ClientExpr::Nothing,
            "identifier" | "this" | "super" => ClientExpr::Ref(vec![self.text(node)]),
            "member_expression" => {
                let (Some(object), Some(property)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("property"),
                ) else {
                    return ClientExpr::Opaque;
                };
                let name = self.text(property);
                match self.expr(object, scope, depth) {
                    ClientExpr::Ref(mut chain) => {
                        chain.push(name);
                        ClientExpr::Ref(chain)
                    }
                    ClientExpr::Opaque => ClientExpr::Opaque,
                    other => ClientExpr::Attr(Box::new(other), name),
                }
            }
            "call_expression" | "new_expression" => {
                let Some(callee) = node
                    .child_by_field_name("function")
                    .or_else(|| node.child_by_field_name("constructor"))
                else {
                    return ClientExpr::Opaque;
                };
                let arguments = node
                    .child_by_field_name("arguments")
                    .filter(|n| n.kind() == "arguments")
                    .map(children)
                    .unwrap_or_default();
                ClientExpr::Call(Box::new(ClientCall {
                    callee: self.expr(callee, scope, depth),
                    span: span_of(node),
                    open: arguments.iter().any(|n| n.kind() == "spread_element"),
                    args: arguments
                        .into_iter()
                        .map(|argument| (None, self.expr(argument, scope, depth)))
                        .collect(),
                }))
            }
            "await_expression"
            | "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => {
                first(node).map_or(ClientExpr::Opaque, |inner| self.expr(inner, scope, depth))
            }
            "type_assertion" => children(node)
                .last()
                .map_or(ClientExpr::Opaque, |inner| self.expr(*inner, scope, depth)),
            "ternary_expression" => ClientExpr::Any(
                ["consequence", "alternative"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .map(|value| self.expr(value, scope, depth))
                    .collect(),
            ),
            "binary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map(|n| self.text(n))
                    .unwrap_or_default();
                match operator.as_str() {
                    "??" | "||" | "&&" => ClientExpr::Any(
                        children(node)
                            .into_iter()
                            .map(|value| self.expr(value, scope, depth))
                            .collect(),
                    ),
                    "+" => ClientExpr::Text(UrlObservation::Dynamic {
                        source: self.text(node),
                    }),
                    _ => ClientExpr::Opaque,
                }
            }
            "assignment_expression" => node
                .child_by_field_name("right")
                .map_or(ClientExpr::Opaque, |value| self.expr(value, scope, depth)),
            "string" => ClientExpr::Text(UrlObservation::Literal {
                value: string_content(node, self.source),
            }),
            "template_string" => ClientExpr::Text(UrlObservation::Template {
                parts: template_parts(node, self.source),
            }),
            "object" => ClientExpr::Object(self.object(node, scope, depth)),
            kind if is_function(kind) || kind == "class" => {
                ClientExpr::Scope(self.open(node, scope))
            }
            _ => ClientExpr::Opaque,
        }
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
                    object
                        .entries
                        .push((name.clone(), ClientExpr::Ref(vec![name])));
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
