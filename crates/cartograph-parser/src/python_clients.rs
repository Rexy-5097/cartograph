//! The client facts of a Python file; see [`crate::clients`].

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use crate::clients::{
    BASE_KEYS, BaseChange, ClientBinding, ClientCall, ClientExpr, ClientFacts, ClientParam,
    ClientPass, ClientRequest, ClientScope, MAX_EXPRESSION_DEPTH, ScopeKind, visit,
};
use crate::model::{Span, UrlObservation};
use crate::python::{is_plus_operator, url_observation};
use crate::syntax::{request_span, span_of, text_of};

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
        globals: HashSet::new(),
        requests,
    };
    visit(root, |node, scope| builder.read(node, scope));
    builder.facts
}

struct Builder<'a> {
    source: &'a str,
    facts: ClientFacts,
    /// The scope each function, class, lambda or comprehension node opens.
    scope_of: HashMap<usize, usize>,
    /// Names a function declares `global`, with that function's scope.
    globals: HashSet<(usize, String)>,
    requests: &'a HashSet<Span>,
}

fn opens(kind: &str) -> Option<ScopeKind> {
    match kind {
        "function_definition"
        | "lambda"
        | "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => Some(ScopeKind::Function),
        "class_definition" => Some(ScopeKind::Class),
        _ => None,
    }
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

    fn field(&self, node: Node<'_>, field: &str) -> Option<String> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    /// The scope `node` opens in `scope`, or `scope` itself. An expression
    /// may name a lambda before the walk reaches it, so it is opened once by
    /// whichever comes first.
    fn open(&mut self, node: Node<'_>, scope: usize) -> usize {
        let Some(kind) = opens(node.kind()) else {
            return scope;
        };
        if let Some(known) = self.scope_of.get(&node.id()) {
            return *known;
        }
        let inner = self.facts.scopes.len();
        let name = self.field(node, "name");
        self.facts
            .scopes
            .push(ClientScope::new(kind, Some(scope), name));
        self.scope_of.insert(node.id(), inner);
        inner
    }

    /// Reads one node; gives the scope of what is under it.
    fn read(&mut self, node: Node<'_>, scope: usize) -> usize {
        let inner = self.open(node, scope);
        self.read_node(node, scope);
        inner
    }

    fn read_node(&mut self, node: Node<'_>, scope: usize) {
        match node.kind() {
            // Python requires it before the name is used.
            "global_statement" => {
                for name in children(node) {
                    self.globals.insert((scope, self.text(name)));
                }
            }
            "import_statement" => self.read_import(node, scope),
            "import_from_statement" => self.read_import_from(node, scope),
            "decorated_definition" => self.read_decorators(node, scope),
            "function_definition" => {
                let inner = self.open(node, scope);
                self.read_params(node, scope, inner);
                self.bind_scope(node, scope, inner);
            }
            "class_definition" => {
                let inner = self.open(node, scope);
                if let Some(bases) = node.child_by_field_name("superclasses") {
                    self.facts.scopes[inner].bases = children(bases)
                        .into_iter()
                        .filter(|base| base.kind() != "keyword_argument")
                        .map(|base| self.expr(base, scope, 0))
                        .collect();
                }
                self.bind_scope(node, scope, inner);
            }
            "lambda" => {
                let inner = self.open(node, scope);
                self.read_params(node, scope, inner);
                if let Some(body) = node.child_by_field_name("body") {
                    self.push_return(body, inner, inner);
                }
            }
            "for_in_clause" | "for_statement" | "augmented_assignment" => {
                if let Some(target) = node.child_by_field_name("left") {
                    self.bind(target, None, scope, None);
                }
            }
            "assignment" => {
                if let Some(target) = node.child_by_field_name("left") {
                    let value = node.child_by_field_name("right");
                    if scope == 0 && self.text(target) == "pytest_plugins" {
                        self.read_plugins(value);
                    }
                    if let Some(annotation) = node.child_by_field_name("type") {
                        self.bind_typed(target, annotation, value, scope);
                    } else {
                        self.bind(target, value, scope, None);
                    }
                }
            }
            "named_expression" => {
                if let Some(target) = node.child_by_field_name("name") {
                    // A walrus in a comprehension binds outside it, which only
                    // refuses less: it is read where it is written.
                    self.bind(target, node.child_by_field_name("value"), scope, None);
                }
            }
            "with_statement" => self.read_with(node, scope),
            "return_statement" | "yield" => {
                if let Some(value) = children(node).into_iter().next() {
                    if let Some(function) = self.facts.nearest(scope, ScopeKind::Function) {
                        self.push_return(value, scope, function);
                    }
                }
            }
            "call" => self.read_call(node, scope),
            _ => {}
        }
    }

    /// `pytest_plugins = "a.b"`, or a list or tuple of such names.
    fn read_plugins(&mut self, value: Option<Node<'_>>) {
        let Some(value) = value else { return };
        let names = match value.kind() {
            "list" | "tuple" => children(value),
            _ => vec![value],
        };
        for name in names {
            if let UrlObservation::Literal { value } = url_observation(name, self.source) {
                self.facts.plugins.push(value);
            }
        }
    }

    fn bind_scope(&mut self, node: Node<'_>, scope: usize, inner: usize) {
        if let Some(name) = self.field(node, "name") {
            let target = self.target_scope(scope, &name);
            self.facts.bind(
                target,
                name,
                ClientBinding {
                    value: ClientExpr::Scope(inner),
                    scope,
                    at: span_of(node),
                    within: None,
                },
            );
        }
    }

    /// The scope an assignment to `name` in `scope` binds it in.
    fn target_scope(&self, scope: usize, name: &str) -> usize {
        if self.globals.contains(&(scope, name.to_owned())) {
            0
        } else {
            scope
        }
    }

    fn read_import(&mut self, node: Node<'_>, scope: usize) {
        for child in children(node) {
            let (module, local) = if child.kind() == "aliased_import" {
                let (Some(name), Some(alias)) =
                    (self.field(child, "name"), self.field(child, "alias"))
                else {
                    continue;
                };
                (name, alias)
            } else {
                // `import a.b` binds `a`.
                let name = self.text(child);
                let head = name.split('.').next().unwrap_or_default().to_owned();
                (head.clone(), head)
            };
            self.bind_import(node, scope, local, module, None);
        }
    }

    fn read_import_from(&mut self, node: Node<'_>, scope: usize) {
        let module_node = node.child_by_field_name("module_name");
        let Some(module) = module_node.map(|n| self.text(n)) else {
            return;
        };
        for child in children(node) {
            if Some(child) == module_node {
                continue;
            }
            match child.kind() {
                "wildcard_import" => self.facts.scopes[scope].stars.push(module.clone()),
                "aliased_import" => {
                    if let (Some(name), Some(alias)) =
                        (self.field(child, "name"), self.field(child, "alias"))
                    {
                        self.bind_import(node, scope, alias, module.clone(), Some(name));
                    }
                }
                "dotted_name" | "identifier" => {
                    let name = self.text(child);
                    self.bind_import(node, scope, name.clone(), module.clone(), Some(name));
                }
                _ => {}
            }
        }
    }

    fn bind_import(
        &mut self,
        node: Node<'_>,
        scope: usize,
        local: String,
        module: String,
        name: Option<String>,
    ) {
        let target = self.target_scope(scope, &local);
        self.facts.bind(
            target,
            local,
            ClientBinding {
                value: ClientExpr::Import { module, name },
                scope,
                at: span_of(node),
                within: None,
            },
        );
    }

    /// `@pytest.fixture`, `@property` and `@staticmethod` change what a
    /// function's name stands for.
    fn read_decorators(&mut self, node: Node<'_>, scope: usize) {
        let Some(definition) = node
            .child_by_field_name("definition")
            .filter(|d| d.kind() == "function_definition")
        else {
            return;
        };
        let inner = self.open(definition, scope);
        for decorator in children(node)
            .into_iter()
            .filter(|n| n.kind() == "decorator")
        {
            let Some(expression) = children(decorator).into_iter().next() else {
                continue;
            };
            let (named, call) = if expression.kind() == "call" {
                (
                    expression.child_by_field_name("function"),
                    match self.expr(expression, scope, 0) {
                        ClientExpr::Call(call) => Some(call),
                        _ => None,
                    },
                )
            } else {
                (Some(expression), None)
            };
            let name = named.map(|n| self.text(n)).unwrap_or_default();
            match name.rsplit('.').next().unwrap_or_default() {
                // `pytest.fixture`, `pytest_asyncio.fixture`.
                "fixture" => {
                    let renamed = call.and_then(|call| {
                        call.args.into_iter().find_map(|(key, value)| {
                            match (key.as_deref(), value) {
                                (
                                    Some("name"),
                                    ClientExpr::Text(UrlObservation::Literal { value }),
                                ) => Some(value),
                                _ => None,
                            }
                        })
                    });
                    self.facts.scopes[inner].fixture =
                        renamed.or_else(|| self.field(definition, "name"));
                }
                "property" | "cached_property" => self.facts.scopes[inner].property = true,
                "staticmethod" => self.facts.scopes[inner].is_static = true,
                _ => {}
            }
        }
    }

    fn read_params(&mut self, function: Node<'_>, scope: usize, inner: usize) {
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return;
        };
        for parameter in children(parameters) {
            let named = match parameter.kind() {
                "identifier" => Some(parameter),
                "typed_parameter" => children(parameter).into_iter().next(),
                "default_parameter" | "typed_default_parameter" => {
                    parameter.child_by_field_name("name")
                }
                _ => None,
            };
            let Some(named) = named else { continue };
            if named.kind() != "identifier" {
                // `*args`, `**kwargs`: a collection, not a client.
                for name in children(named) {
                    self.bind(name, None, inner, None);
                }
                continue;
            }
            let mut types = Vec::new();
            let mut default = parameter
                .child_by_field_name("value")
                .map(|value| self.expr(value, scope, 0));
            if let Some(annotation) = parameter.child_by_field_name("type") {
                self.types(annotation, scope, &mut types, &mut default, 0);
            }
            let name = self.text(named);
            let index = self.facts.scopes[inner].params.len();
            self.facts.scopes[inner].params.push(ClientParam {
                name: name.clone(),
                types,
                default,
            });
            let method_of = self.facts.scopes[inner].parent.filter(|parent| {
                index == 0
                    && !self.facts.scopes[inner].is_static
                    && self.facts.scopes[*parent].kind == ScopeKind::Class
            });
            self.facts.bind(
                inner,
                name,
                ClientBinding {
                    value: method_of.map_or(ClientExpr::Param(index), ClientExpr::Instance),
                    scope: inner,
                    at: span_of(named),
                    within: None,
                },
            );
        }
    }

    /// The types an annotation names, through `Optional`, `Union`, `|` and
    /// `Annotated`; a dependency in `Annotated[…]` is the parameter's value.
    fn types(
        &mut self,
        annotation: Node<'_>,
        scope: usize,
        types: &mut Vec<ClientExpr>,
        default: &mut Option<ClientExpr>,
        depth: usize,
    ) {
        if depth > MAX_EXPRESSION_DEPTH {
            return;
        }
        match annotation.kind() {
            "identifier" | "attribute" | "member_type" => {
                types.push(ClientExpr::Ref(
                    self.text(annotation)
                        .split('.')
                        .map(|part| part.trim().to_owned())
                        .collect(),
                ));
            }
            // `"httpx.Client"`: a forward reference.
            "string" => {
                if let UrlObservation::Literal { value } = url_observation(annotation, self.source)
                {
                    let value = value.trim();
                    let value = value
                        .strip_prefix("Optional[")
                        .and_then(|inner| inner.strip_suffix(']'))
                        .unwrap_or(value);
                    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
                    types.extend(
                        value
                            .split('|')
                            .map(str::trim)
                            .filter(|name| name.chars().all(is_name))
                            .map(|name| {
                                ClientExpr::Ref(name.split('.').map(str::to_owned).collect())
                            }),
                    );
                }
            }
            "subscript" | "generic_type" => {
                let parts = children(annotation);
                let Some((head, rest)) = parts.split_first() else {
                    return;
                };
                let head = self.text(*head);
                if matches!(
                    head.rsplit('.').next(),
                    Some("Optional" | "Union" | "Annotated")
                ) {
                    for part in rest {
                        self.types(*part, scope, types, default, depth + 1);
                    }
                }
            }
            "call" => {
                if default.is_none() {
                    *default = Some(self.expr(annotation, scope, 0));
                }
            }
            "type" | "type_parameter" | "binary_operator" | "union_type" => {
                for part in children(annotation) {
                    self.types(part, scope, types, default, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn read_with(&mut self, node: Node<'_>, scope: usize) {
        let items = children(node)
            .into_iter()
            .filter(|n| n.kind() == "with_clause")
            .flat_map(children);
        for item in items {
            let Some(value) = item.child_by_field_name("value") else {
                continue;
            };
            if value.kind() != "as_pattern" {
                continue;
            }
            let Some(target) = value
                .child_by_field_name("alias")
                .and_then(|alias| children(alias).into_iter().next())
            else {
                continue;
            };
            let entered = children(value).into_iter().next();
            self.bind(target, entered, scope, Some(span_of(node)));
        }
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

    /// `client: httpx.Client`, with a value or without one.
    fn bind_typed(
        &mut self,
        target: Node<'_>,
        annotation: Node<'_>,
        value: Option<Node<'_>>,
        scope: usize,
    ) {
        if let Some(value) = value {
            self.bind(target, Some(value), scope, None);
        }
        let mut types = Vec::new();
        self.types(annotation, scope, &mut types, &mut None, 0);
        if !types.is_empty() {
            self.bind_value(target, ClientExpr::Typed(types), scope, None);
        }
    }

    /// Binds what `target` names to `value`; `None` is a value this reading
    /// does not have (a loop's, an `except`'s).
    fn bind(
        &mut self,
        target: Node<'_>,
        value: Option<Node<'_>>,
        scope: usize,
        within: Option<Span>,
    ) {
        if matches!(
            target.kind(),
            "pattern_list" | "tuple_pattern" | "list_pattern" | "tuple" | "list"
        ) {
            let targets = children(target);
            // `a, b = x, y` gives each its own; anything else is unpacked.
            let values = value
                .filter(|v| matches!(v.kind(), "expression_list" | "tuple" | "list"))
                .map(children)
                .filter(|values| {
                    values.len() == targets.len()
                        && !values
                            .iter()
                            .chain(&targets)
                            .any(|n| n.kind().contains("splat"))
                });
            for (index, target) in targets.into_iter().enumerate() {
                self.bind(target, values.as_ref().map(|v| v[index]), scope, within);
            }
            return;
        }
        if matches!(target.kind(), "list_splat_pattern" | "list_splat") {
            for inner in children(target) {
                self.bind(inner, None, scope, within);
            }
            return;
        }
        let value = value.map_or(ClientExpr::Opaque, |value| self.expr(value, scope, 0));
        self.bind_value(target, value, scope, within);
    }

    fn bind_value(
        &mut self,
        target: Node<'_>,
        value: ClientExpr,
        scope: usize,
        within: Option<Span>,
    ) {
        let binding = ClientBinding {
            value,
            scope,
            at: span_of(target),
            within,
        };
        match target.kind() {
            "identifier" => {
                let name = self.text(target);
                let bound_in = self.target_scope(scope, &name);
                self.facts.bind(bound_in, name, binding);
            }
            "attribute" => {
                let (Some(object), Some(name)) = (
                    target.child_by_field_name("object"),
                    self.field(target, "attribute"),
                ) else {
                    return;
                };
                if name == BASE_KEYS[0] {
                    let client = self.expr(object, scope, 0);
                    self.facts.changes.push(BaseChange {
                        client,
                        scope,
                        at: span_of(target),
                        sets: true,
                    });
                }
                if object.kind() == "identifier" {
                    if let Some(class) = self.class_of_self(&self.text(object), scope) {
                        self.facts.bind(class, name, binding);
                    }
                }
            }
            _ => {}
        }
    }

    /// The class whose object `name` is in `scope`: the first parameter of
    /// the method around it.
    fn class_of_self(&self, name: &str, scope: usize) -> Option<usize> {
        let mut current = Some(scope);
        while let Some(index) = current {
            let found = &self.facts.scopes[index];
            if found.kind == ScopeKind::Function
                && found.params.iter().any(|param| param.name == name)
            {
                return found.bindings.get(name)?.iter().find_map(|binding| {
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

    fn read_call(&mut self, node: Node<'_>, scope: usize) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        let method = (function.kind() == "attribute")
            .then(|| function.child_by_field_name("attribute"))
            .flatten();
        let span = request_span(node, method);
        if let (true, Some(object)) = (
            self.requests.contains(&span),
            function.child_by_field_name("object"),
        ) {
            let receiver = self.expr(object, scope, 0);
            self.facts.requests.push(ClientRequest {
                span,
                scope,
                receiver,
                objects: Vec::new(),
            });
            return;
        }
        let ClientExpr::Call(call) = self.expr(node, scope, 0) else {
            return;
        };
        // `super().__init__(base_url=…)` configures the class around it.
        if let ClientExpr::Attr(object, name) = &call.callee {
            let of_super = matches!(
                &**object,
                ClientExpr::Call(inner)
                    if matches!(&inner.callee, ClientExpr::Ref(chain) if chain == &["super"])
            );
            if of_super && name == "__init__" {
                if let Some(class) = self.facts.nearest(scope, ScopeKind::Class) {
                    self.facts.scopes[class].super_init = Some((scope, *call));
                }
                return;
            }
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
        match node.kind() {
            "identifier" => ClientExpr::Ref(vec![self.text(node)]),
            "attribute" => {
                let (Some(object), Some(name)) = (
                    node.child_by_field_name("object"),
                    self.field(node, "attribute"),
                ) else {
                    return ClientExpr::Opaque;
                };
                match self.expr(object, scope, depth) {
                    ClientExpr::Ref(mut chain) => {
                        chain.push(name);
                        ClientExpr::Ref(chain)
                    }
                    ClientExpr::Opaque => ClientExpr::Opaque,
                    other => ClientExpr::Attr(Box::new(other), name),
                }
            }
            "call" => self.call(node, scope, depth),
            "await" | "parenthesized_expression" | "type" => children(node)
                .into_iter()
                .next()
                .map_or(ClientExpr::Opaque, |inner| self.expr(inner, scope, depth)),
            // `x if condition else y`: the condition is the second child.
            "conditional_expression" => ClientExpr::Any(
                children(node)
                    .into_iter()
                    .enumerate()
                    .filter(|(index, _)| *index != 1)
                    .map(|(_, value)| self.expr(value, scope, depth))
                    .collect(),
            ),
            "boolean_operator" => ClientExpr::Any(
                children(node)
                    .into_iter()
                    .map(|value| self.expr(value, scope, depth))
                    .collect(),
            ),
            // `a = b = value`, `(a := value)`, `yield value`.
            "assignment" => node
                .child_by_field_name("right")
                .map_or(ClientExpr::Opaque, |value| self.expr(value, scope, depth)),
            "named_expression" => node
                .child_by_field_name("value")
                .map_or(ClientExpr::Opaque, |value| self.expr(value, scope, depth)),
            "lambda" => ClientExpr::Scope(self.open(node, scope)),
            "none" => ClientExpr::Nothing,
            "string" | "concatenated_string" => {
                ClientExpr::Text(url_observation(node, self.source))
            }
            "binary_operator" if is_plus_operator(node, self.source) => {
                ClientExpr::Text(url_observation(node, self.source))
            }
            _ => ClientExpr::Opaque,
        }
    }

    fn call(&mut self, node: Node<'_>, scope: usize, depth: usize) -> ClientExpr {
        let Some(function) = node.child_by_field_name("function") else {
            return ClientExpr::Opaque;
        };
        let mut args = Vec::new();
        let mut open = false;
        if let Some(arguments) = node.child_by_field_name("arguments") {
            if arguments.kind() == "argument_list" {
                for argument in children(arguments) {
                    match argument.kind() {
                        "keyword_argument" => {
                            if let (Some(name), Some(value)) = (
                                self.field(argument, "name"),
                                argument.child_by_field_name("value"),
                            ) {
                                args.push((Some(name), self.expr(value, scope, depth)));
                            }
                        }
                        "list_splat" | "dictionary_splat" => open = true,
                        _ => args.push((None, self.expr(argument, scope, depth))),
                    }
                }
            }
        }
        ClientExpr::Call(Box::new(ClientCall {
            callee: self.expr(function, scope, depth),
            span: span_of(node),
            args,
            open,
        }))
    }
}
