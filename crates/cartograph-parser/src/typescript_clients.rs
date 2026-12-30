//! The client facts of a TypeScript or TSX file; see [`crate::clients`].

use tree_sitter::Node;

use crate::clients::{
    BaseChange, Builder, ClientBinding, ClientExpr, ClientParam, ClientRequest, ScopeKind,
    attribute_of, call_of, children,
};
use crate::syntax::{has_keyword_child, span_of};
use crate::typescript::{request_location, string_content};

impl Builder<'_> {
    /// Reads one TypeScript node, in `scope`.
    pub(crate) fn read_typescript(&mut self, node: Node<'_>, scope: usize) {
        match node.kind() {
            "arrow_function"
            | "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "method_definition" => self.read_function(node, scope),
            "import_statement" => self.read_ts_import(node),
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
                    self.bind_name(
                        scope,
                        name,
                        ClientExpr::Scope(inner),
                        scope,
                        span_of(node, self.source),
                    );
                }
            }
            "public_field_definition" => {
                if let Some(name) = node.child_by_field_name("name").and_then(|n| self.key(n)) {
                    let annotation = node.child_by_field_name("type");
                    let of_type = self.of_type(annotation);
                    let at = span_of(node, self.source);
                    if let Some(value) = node.child_by_field_name("value") {
                        let value = self.expr(value, scope, 0);
                        self.bind_name(scope, name.clone(), value, scope, at);
                        if let Some(of_type) = of_type {
                            let declared = ClientExpr::Typed(vec![of_type]);
                            self.bind_name(scope, name, declared, scope, at);
                        }
                    } else {
                        let mut types = self.names(annotation);
                        types.extend(of_type);
                        self.bind_name(scope, name, ClientExpr::Typed(types), scope, at);
                    }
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
                        self.bind_pattern(name, value, bound_in, scope);
                        if let Some(of_type) = self.of_type(declarator.child_by_field_name("type"))
                        {
                            let at = span_of(name, self.source);
                            let declared = ClientExpr::Typed(vec![of_type]);
                            if name.kind() == "identifier" {
                                self.bind_name(bound_in, self.text(name), declared, scope, at);
                            }
                        }
                    }
                }
            }
            "for_in_statement" => {
                if let (Some(_), Some(left)) = (
                    node.child_by_field_name("kind"),
                    node.child_by_field_name("left"),
                ) {
                    self.bind_pattern(left, ClientExpr::Opaque, scope, scope);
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
            "return_statement" => self.read_return(node, scope),
            "call_expression" => self.read_ts_call(node, scope),
            "new_expression" => self.read_pass(node, scope),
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
                    self.bind_name(
                        scope,
                        name,
                        ClientExpr::Scope(inner),
                        scope,
                        span_of(node, self.source),
                    );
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
        let annotation = parameter.child_by_field_name("type");
        let mut types = self.names(annotation);
        types.extend(self.of_type(annotation));
        let name = self.text(pattern);
        self.facts.scopes[inner].params.push(ClientParam {
            name: name.clone(),
            types,
            default,
        });
        if pattern.kind() != "identifier" {
            self.bind_pattern(pattern, ClientExpr::Opaque, inner, inner);
            return;
        }
        // `constructor(private client: Client)` declares the field too.
        let field = children(parameter)
            .iter()
            .any(|n| n.kind() == "accessibility_modifier")
            || has_keyword_child(parameter, "readonly");
        let class = self.facts.scopes[inner].parent.filter(|_| field);
        for bound_in in class.into_iter().chain([inner]) {
            let value = ClientExpr::Param(index);
            self.bind_name(
                bound_in,
                name.clone(),
                value,
                inner,
                span_of(parameter, self.source),
            );
        }
    }

    /// The names a type annotation gives, `|` looked through.
    fn names(&self, annotation: Option<Node<'_>>) -> Vec<ClientExpr> {
        let mut out = Vec::new();
        let mut stack: Vec<_> = annotation.into_iter().collect();
        while let Some(node) = stack.pop() {
            match node.kind() {
                "type_annotation" | "union_type" | "parenthesized_type" => {
                    stack.extend(children(node));
                }
                "type_identifier" => out.push(ClientExpr::Ref(self.text(node))),
                _ => {}
            }
        }
        out
    }

    /// All an annotation allows, `Readonly<…>` looked through; `None` where a
    /// part of it has no name, `any` or `{ get(url: string): … }`.
    fn of_type(&self, annotation: Option<Node<'_>>) -> Option<ClientExpr> {
        let mut names = Vec::new();
        let mut stack = vec![annotation?];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "type_annotation" | "union_type" | "parenthesized_type" => {
                    stack.extend(children(node));
                }
                "literal_type" if matches!(self.str(node), "null" | "undefined") => {}
                "type_identifier" | "nested_type_identifier" => names.push(self.text(node)),
                "generic_type" => {
                    let parts = children(node);
                    let (name, arguments) = (parts.first()?, parts.get(1)?);
                    if self.str(*name) == "Readonly" {
                        stack.extend(children(*arguments));
                    } else {
                        names.push(self.text(*name));
                    }
                }
                _ => return None,
            }
        }
        (!names.is_empty()).then_some(ClientExpr::OfType(names))
    }

    /// Binds each name in a declaration's pattern. A destructured name is the
    /// property it is taken from.
    fn bind_pattern(
        &mut self,
        pattern: Node<'_>,
        value: ClientExpr,
        bound_in: usize,
        scope: usize,
    ) {
        let mut stack = vec![(pattern, value)];
        while let Some((pattern, value)) = stack.pop() {
            match pattern.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => {
                    let name = self.text(pattern);
                    self.bind_name(bound_in, name, value, scope, span_of(pattern, self.source));
                }
                "object_pattern" => {
                    for entry in children(pattern) {
                        let of = |name: Option<String>| match (&value, name) {
                            (ClientExpr::Opaque | ClientExpr::Object(_), _) | (_, None) => {
                                ClientExpr::Opaque
                            }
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
                self.bind_name(bound_in, name, value, scope, span_of(left, self.source));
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
                if let Some(class) = self.class_of("this", scope) {
                    let name = self.text(property);
                    self.bind_name(class, name, value, scope, span_of(left, self.source));
                }
            }
            _ => {}
        }
    }

    fn read_ts_import(&mut self, node: Node<'_>) {
        let Some(module) = node
            .child_by_field_name("source")
            .map(|n| string_content(n, self.source))
        else {
            return;
        };
        if has_keyword_child(node, "type") {
            return;
        }
        // Each local name, with the name it is imported by.
        let mut names = Vec::new();
        for part in children(node)
            .into_iter()
            .filter(|n| n.kind() == "import_clause")
            .flat_map(children)
        {
            match part.kind() {
                "identifier" => names.push((part, Some("default".to_owned()))),
                "namespace_import" => names.extend(children(part).pop().map(|name| (name, None))),
                _ => names.extend(children(part).into_iter().filter_map(|spec| {
                    let name = spec.child_by_field_name("name")?;
                    let local = spec.child_by_field_name("alias").unwrap_or(name);
                    Some((local, self.key(name)))
                })),
            }
        }
        for (local, name) in names {
            let module = module.clone();
            let value = ClientExpr::Import { module, name };
            self.bind_name(0, self.text(local), value, 0, span_of(local, self.source));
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
                    let inner = self.open(declaration, scope);
                    (inner != scope).then_some(ClientExpr::Scope(inner))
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
                            None => ClientExpr::Ref(name),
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
                at: span_of(node, self.source),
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

    fn read_ts_call(&mut self, node: Node<'_>, scope: usize) {
        let Some((callee, _)) = call_of(node) else {
            return;
        };
        // `super({ … })` configures the class around it.
        if callee.kind() == "super" {
            self.read_super(node, scope);
            return;
        }
        let member = attribute_of(callee);
        let span = request_location(node, self.source);
        if self.requests.contains(&span) {
            // `request({ url, baseURL })` is made on nothing that is followed,
            // and may still state a base.
            let receiver = member.map_or(ClientExpr::Opaque, |(object, _)| {
                self.expr(object, scope, 0)
            });
            let objects = self
                .call(node, scope, 0)
                .iter()
                .flat_map(|call| call.args.iter().enumerate())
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
        if let Some((object, _)) = member.filter(|(_, method)| self.str(*method) == "use") {
            let client = self.expr(object, scope, 0);
            self.facts.changes.push(BaseChange {
                client,
                scope,
                at: span_of(node, self.source),
                sets: false,
            });
        }
        self.read_pass(node, scope);
    }
}
