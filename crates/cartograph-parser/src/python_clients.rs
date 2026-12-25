//! The client facts of a Python file; see [`crate::clients`].

use tree_sitter::Node;

use crate::clients::{
    BASE_KEYS, BaseChange, Builder, ClientExpr, ClientParam, ClientRequest, MAX_EXPRESSION_DEPTH,
    ScopeKind, attribute_of, children, ends,
};
use crate::model::{Span, UrlObservation};
use crate::python::url_observation;
use crate::syntax::{request_span, span_of};

impl Builder<'_> {
    /// Reads one Python node, in `scope`.
    pub(crate) fn read_python(&mut self, node: Node<'_>, scope: usize) {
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
            // `type GitHub = Annotated[…]` is the assignment it replaces.
            "assignment" | "type_alias_statement" => {
                if let Some(target) = node.child_by_field_name("left") {
                    let value = node.child_by_field_name("right");
                    let target = match target.kind() {
                        "type" => children(target).pop().unwrap_or(target),
                        _ => target,
                    };
                    if scope == 0 && self.text(target) == "pytest_plugins" {
                        self.read_plugins(value);
                    }
                    let annotation = node.child_by_field_name("type");
                    if value.is_some() || annotation.is_none() {
                        self.bind(target, value, scope, None);
                    }
                    if let Some(annotation) = annotation {
                        let mut declared = Vec::new();
                        types(self, annotation, scope, &mut declared, 0);
                        if !declared.is_empty() {
                            self.bind_value(target, ClientExpr::Typed(declared), scope, None);
                        }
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
            "return_statement" | "yield" => self.read_return(node, scope),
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
            self.bind_local(
                name,
                ClientExpr::Scope(inner),
                scope,
                (span_of(node, self.source), None),
            );
        }
    }

    /// Binds a name a statement in `scope` assigns: there, or in the module
    /// when the function declares it `global`.
    fn bind_local(
        &mut self,
        name: String,
        value: ClientExpr,
        scope: usize,
        at: (Span, Option<Span>),
    ) {
        let global = !self.globals.is_empty() && self.globals.contains(&(scope, name.clone()));
        self.bind_within(if global { 0 } else { scope }, name, value, scope, at);
    }

    fn read_import(&mut self, node: Node<'_>, scope: usize) {
        for child in children(node) {
            // `import a.b` binds `a`.
            let written = self.text(child);
            let head = written.split('.').next().unwrap_or_default().to_owned();
            let alias = self.field(child, "alias");
            let module = self.field(child, "name").filter(|_| alias.is_some());
            let (module, local) = (module.unwrap_or(head.clone()), alias.unwrap_or(head));
            let value = ClientExpr::Import { module, name: None };
            self.bind_local(local, value, scope, (span_of(node, self.source), None));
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
            let (name, alias) = match child.kind() {
                "wildcard_import" => {
                    self.facts.scopes[scope].stars.push(module.clone());
                    continue;
                }
                "aliased_import" => (self.field(child, "name"), self.field(child, "alias")),
                _ => (Some(self.text(child)), Some(self.text(child))),
            };
            if let (Some(_), Some(alias)) = (&name, alias) {
                let module = module.clone();
                let value = ClientExpr::Import { module, name };
                self.bind_local(alias, value, scope, (span_of(node, self.source), None));
            }
        }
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
        for decorator in children(node) {
            let Some(expression) = children(decorator)
                .into_iter()
                .next()
                .filter(|_| decorator.kind() == "decorator")
            else {
                continue;
            };
            let named = expression
                .child_by_field_name("function")
                .unwrap_or(expression);
            match self.text(named).rsplit('.').next().unwrap_or_default() {
                // `pytest.fixture`, `pytest_asyncio.fixture`.
                "fixture" => {
                    let arguments = expression.child_by_field_name("arguments");
                    let renamed = arguments
                        .map(children)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(ends)
                        .find(|(name, _)| self.str(*name) == "name")
                        .and_then(|(_, value)| match url_observation(value, self.source) {
                            UrlObservation::Literal { value } => Some(value),
                            _ => None,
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
            let default = parameter
                .child_by_field_name("value")
                .map(|value| self.expr(value, scope, 0));
            let mut declared = Vec::new();
            if let Some(annotation) = parameter.child_by_field_name("type") {
                types(self, annotation, scope, &mut declared, 0);
            }
            let name = self.text(named);
            let index = self.facts.scopes[inner].params.len();
            self.facts.scopes[inner].params.push(ClientParam {
                name: name.clone(),
                types: declared,
                default,
            });
            let method_of = self.facts.scopes[inner].parent.filter(|parent| {
                index == 0
                    && !self.facts.scopes[inner].is_static
                    && self.facts.scopes[*parent].kind == ScopeKind::Class
            });
            let value = method_of.map_or(ClientExpr::Param(index), ClientExpr::Instance);
            self.bind_name(inner, name, value, inner, span_of(named, self.source));
        }
    }

    fn read_with(&mut self, node: Node<'_>, scope: usize) {
        let items = children(node)
            .into_iter()
            .filter(|n| n.kind() == "with_clause")
            .flat_map(children);
        for item in items {
            let Some(value) = item
                .child_by_field_name("value")
                .filter(|value| value.kind() == "as_pattern")
            else {
                continue;
            };
            let target = value
                .child_by_field_name("alias")
                .and_then(|alias| children(alias).into_iter().next());
            if let Some(target) = target {
                let entered = children(value).into_iter().next();
                self.bind(target, entered, scope, Some(span_of(node, self.source)));
            }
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
        let at = span_of(target, self.source);
        match target.kind() {
            "identifier" => {
                let name = self.text(target);
                self.bind_local(name, value, scope, (at, within));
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
                        at,
                        sets: true,
                    });
                }
                if object.kind() == "identifier" {
                    if let Some(class) = self.class_of(&self.text(object), scope) {
                        self.bind_within(class, name, value, scope, (at, within));
                    }
                }
            }
            _ => {}
        }
    }

    fn read_call(&mut self, node: Node<'_>, scope: usize) {
        let callee = ends(node).map(|(callee, _)| callee);
        if let Some((object, method)) = callee.and_then(attribute_of) {
            let span = request_span(node, Some(method), self.source);
            if self.requests.contains(&span) {
                let receiver = self.expr(object, scope, 0);
                self.facts.requests.push(ClientRequest {
                    span,
                    scope,
                    receiver,
                    objects: Vec::new(),
                });
                return;
            }
            // `super().__init__(base_url=…)`.
            if object.kind() == "call"
                && self.str(object).starts_with("super(")
                && self.str(method) == "__init__"
            {
                self.read_super(node, scope);
                return;
            }
        }
        self.read_pass(node, scope);
    }
}

/// The types an annotation names, through `Optional`, `Union`, `|` and
/// `Annotated`, and the dependency `Annotated[…, Depends(…)]` states.
pub(crate) fn types(
    b: &mut Builder<'_>,
    annotation: Node<'_>,
    scope: usize,
    out: &mut Vec<ClientExpr>,
    depth: usize,
) {
    if depth > MAX_EXPRESSION_DEPTH {
        return;
    }
    let named = |name: &str| ClientExpr::Ref(name.split_whitespace().collect());
    match annotation.kind() {
        "identifier" | "attribute" | "member_type" => out.push(named(&b.text(annotation))),
        // `"httpx.Client"`: a forward reference.
        "string" => {
            if let UrlObservation::Literal { value } = url_observation(annotation, b.source) {
                let apart = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.'));
                let words = value.split(apart).filter(|word| !word.is_empty());
                out.extend(words.map(named));
            }
        }
        "subscript" | "generic_type" => {
            let parts = children(annotation);
            let head = parts.first().map(|head| b.text(*head)).unwrap_or_default();
            if matches!(
                head.rsplit('.').next(),
                Some("Optional" | "Union" | "Annotated")
            ) {
                for part in &parts[1..] {
                    types(b, *part, scope, out, depth + 1);
                }
            }
        }
        "call" => out.push(b.expr(annotation, scope, 0)),
        "type" | "type_parameter" | "binary_operator" | "union_type" => {
            for part in children(annotation) {
                types(b, part, scope, out, depth + 1);
            }
        }
        _ => {}
    }
}
