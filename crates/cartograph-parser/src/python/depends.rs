//! Reads the dependencies `FastAPI` calls; see [`crate::depends`] (#318).

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::{
    Walker, first_name, has_splat, is_known_registrar, is_plus_operator, literal_text,
    node_has_async, unwrap_python_value, within,
};
use crate::depends::{
    DependsCallable, DependsEndpoint, DependsFacts, DependsList, DependsName, DependsOverride,
    DependsParameter, DependsValue, EndpointHandler, ROUTE_DECORATORS,
};
use crate::model::{Callee, FileAnalysis, Import, Span, SymbolKind};
use crate::syntax::{parent_of, span_of};

/// The attribute of an application that replaces dependencies.
const OVERRIDES: &str = "dependency_overrides";

/// Libraries whose classes annotate most parameters there are, and that hold no
/// dependency of the project.
const NEVER_DECLARE_ONE: [&str; 14] = [
    "typing",
    "typing_extensions",
    "collections",
    "datetime",
    "decimal",
    "enum",
    "pathlib",
    "uuid",
    "django",
    "rest_framework",
    "fastapi",
    "starlette",
    "pydantic",
    "sqlalchemy",
];

/// How deep `Annotated[Annotated[…], …]` and `A + (B + C)` are looked into.
const MAX_DEPTH: usize = 16;

/// The nodes this reads, kept while the file is walked. Which names mean what
/// is known only when every import has been read.
#[derive(Default)]
pub(super) struct Kept<'a> {
    /// Every `def`.
    pub(super) functions: Vec<Node<'a>>,
    /// Every `def` with decorators, with those.
    pub(super) decorated: Vec<Node<'a>>,
    /// What each statement of the module gives a plain name: the statement, the
    /// name and the value.
    pub(super) values: Vec<[Node<'a>; 3]>,
    /// Every `….dependency_overrides`.
    overrides: Vec<Node<'a>>,
    /// See [`DependsFacts::metaclasses`].
    metaclasses: Vec<Span>,
}

/// What the names of the file mean here.
struct Names<'f> {
    /// The imports that bind each name.
    imports: HashMap<&'f str, Vec<&'f Import>>,
    /// The names the module binds in any other way.
    rebound: HashSet<&'f str>,
    /// The names a function or a class binds.
    local: HashSet<&'f str>,
    /// The variables of the module.
    variables: HashSet<&'f str>,
    /// The variables that hold a dependency or may, among those read so far.
    holding: HashSet<&'f str>,
}

impl<'f> Names<'f> {
    fn of(analysis: &'f FileAnalysis) -> Self {
        let mut imports: HashMap<&str, Vec<&Import>> = HashMap::new();
        for import in &analysis.imports {
            let module = match &import.namespace_name {
                Some(name) => Some(name.as_str()),
                None if import.named.is_empty() => Some(first_name(&import.specifier)),
                None => None,
            };
            let objects = import.named.iter();
            let objects = objects.map(|n| n.local.as_deref().unwrap_or(&n.imported));
            for name in objects.chain(module) {
                imports.entry(name).or_default().push(import);
            }
        }
        let of_the_module = analysis.symbols.iter().filter(|s| s.enclosing.is_none());
        let (local, rebound): (Vec<_>, Vec<_>) = analysis
            .name_bindings
            .iter()
            .partition(|b| b.function.is_some() || b.class.is_some());
        Self {
            imports,
            rebound: of_the_module
                .clone()
                .map(|s| s.name.as_str())
                .chain(rebound.into_iter().map(|b| b.name.as_str()))
                .collect(),
            local: local.into_iter().map(|b| b.name.as_str()).collect(),
            variables: of_the_module
                .filter(|s| s.kind == SymbolKind::Variable)
                .map(|s| s.name.as_str())
                .collect(),
            holding: HashSet::new(),
        }
    }

    /// The full name of the library's object `callee` is: `fastapi.Depends` for
    /// `Needs`, after `from fastapi import Depends as Needs`. `None` when the
    /// file binds the name to anything else as well.
    fn library_name(&self, callee: &Callee) -> Option<String> {
        let (root, rest) = match callee {
            Callee::Identifier { name } => (name, None),
            Callee::Member { object, property } => {
                let (root, inner) = object.split_first()?;
                let inner = inner.iter().chain([property]);
                (root, Some(inner.cloned().collect::<Vec<_>>().join(".")))
            }
        };
        if self.rebound.contains(root.as_str()) {
            return None;
        }
        let mut meant = self.imports.get(root.as_str())?.iter().map(|import| {
            let named = import.named.iter();
            named
                .filter(|n| n.local.as_ref().unwrap_or(&n.imported) == root)
                .map(|n| format!("{}.{}", import.specifier, n.imported))
                .next()
                .unwrap_or_else(|| match &import.namespace_name {
                    Some(_) => import.specifier.clone(),
                    None => root.clone(), // the package of `import a.b`
                })
        });
        let first = meant.next()?;
        if meant.any(|other| other != first) {
            return None;
        }
        let name = rest.map_or(first.clone(), |rest| format!("{first}.{rest}"));
        // Whether a local of that name is meant here is not worked out.
        (!is_marker(&name) || !self.local.contains(root.as_str())).then_some(name)
    }

    /// Whether `name`, dotted, may hold a dependency another module states.
    fn is_imported(&self, name: &str) -> bool {
        self.imports.get(first_name(name)).is_some_and(|imports| {
            imports
                .iter()
                .any(|i| !NEVER_DECLARE_ONE.contains(&first_name(&i.specifier)))
        })
    }

    /// Whether an annotation or a default of this name may state one.
    fn may_hold(&self, name: &str) -> bool {
        self.is_imported(name) || self.variables.contains(name)
    }
}

/// `Depends` of `fastapi.Depends`, and of the modules that declare it.
fn of_fastapi(name: &str) -> Option<&str> {
    let (module, name) = name.rsplit_once('.')?;
    matches!(
        module,
        "fastapi" | "fastapi.param_functions" | "fastapi.params"
    )
    .then_some(name)
}

fn is_marker(name: &str) -> bool {
    matches!(of_fastapi(name), Some("Depends" | "Security"))
}

/// Whether `name` is what else `FastAPI` looks for in an `Annotated`.
fn is_field(name: &str) -> bool {
    matches!(
        of_fastapi(name),
        Some("Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File")
    )
}

fn is_annotated(name: &str) -> bool {
    matches!(name, "typing.Annotated" | "typing_extensions.Annotated")
}

/// The named children of a node, without comments.
fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect()
}

/// What a `type` node and parentheses hold.
fn unwrapped(mut node: Node<'_>) -> Node<'_> {
    while node.kind() == "type" {
        let Some(inner) = children(node).first().copied() else {
            break;
        };
        node = inner;
    }
    unwrap_python_value(node)
}

impl<'a> Walker<'a, '_> {
    /// Keeps `class` when a metaclass decides what calling it does.
    pub(super) fn note_metaclass(&mut self, class: Node<'_>) {
        let bases = class.child_by_field_name("superclasses");
        let metaclass = bases.and_then(|bases| self.argument_at(bases, usize::MAX, "metaclass"));
        if metaclass.is_some_and(|m| !matches!(self.slice(m), "ABCMeta" | "abc.ABCMeta")) {
            let class = span_of(class, self.source);
            self.depends.metaclasses.push(class);
        }
    }

    /// Keeps `node`, an attribute, when it is what replaces dependencies.
    pub(super) fn note_overrides(&mut self, node: Node<'a>) {
        if self
            .slice(node)
            .strip_suffix(OVERRIDES)
            .is_some_and(|object| object.trim_end().ends_with('.'))
        {
            self.depends.overrides.push(node);
        }
    }

    /// `type CurrentUser = Annotated[…]` binds the name as the assignment it
    /// replaces does, and an import of it must find it.
    pub(super) fn extract_type_alias(&mut self, node: Node<'a>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let mut name = unwrapped(left);
        if name.kind() == "generic_type" {
            // `type Page[T] = …`.
            let Some(generic) = children(name).first().copied() else {
                return;
            };
            name = generic;
        }
        if name.kind() != "identifier" {
            return;
        }
        if self.scope.is_empty() {
            let text = self.text(name);
            self.push_symbol(SymbolKind::Variable, &text, false, Vec::new(), node);
            self.depends.values.push([node, name, right]);
        } else {
            let owner = self.binding_owner();
            self.push_binding(self.text(name), &owner, name);
        }
    }

    /// Reads what was kept, before [`Self::keep_router_facts`] takes the calls
    /// and before the bindings no call goes through are dropped.
    pub(super) fn keep_depends(&mut self) {
        let kept = std::mem::take(&mut self.depends);
        let mut names = Names::of(self.analysis);
        let mut facts = DependsFacts {
            names: self.depends_names(&kept.values, &mut names),
            ..DependsFacts::default()
        };
        for function in &kept.functions {
            self.depends_parameters(*function, &names, &mut facts.parameters);
        }
        for decorated in &kept.decorated {
            self.decorated_endpoints(*decorated, &names, &mut facts.endpoints);
        }
        self.depends_in_calls(&names, &mut facts);
        facts.handed_out = self.handed_out(&kept.functions);
        facts.metaclasses = kept.metaclasses;
        for node in &kept.overrides {
            self.read_override(*node, &mut facts.overrides);
        }
        let used = names_used(&facts);
        facts.bindings = self
            .analysis
            .name_bindings
            .iter()
            .filter(|b| b.function.is_some() || b.class.is_some())
            .filter(|b| used.contains(b.name.as_str()))
            .cloned()
            .collect();
        self.analysis.depends = facts;
    }

    // ── What the module's names hold ─────────────────────────────────

    fn depends_names<'f>(&self, values: &[[Node<'a>; 3]], names: &mut Names<'f>) -> Vec<DependsName>
    where
        'a: 'f,
    {
        let mut found = Vec::new();
        for [statement, name, value] in values {
            let value = unwrapped(*value);
            let holds = match value.kind() {
                "call" => self.marker(value, names),
                "subscript" | "generic_type" => self
                    .annotated(value, names, 0)
                    .filter(|value| may_state_one(value, names)),
                "list" | "tuple" | "binary_operator" => {
                    Some(self.listed(value, names, 0)).filter(|list| self.states_one(list, names))
                }
                "identifier" | "attribute" => self.depends_name(value, names),
                _ => None,
            };
            // A name that is given a dependency in one place and something else
            // in another is told apart by its symbols.
            if let Some(value) = holds {
                let name = self.slice(*name);
                names.holding.insert(name);
                found.push(DependsName {
                    name: name.to_owned(),
                    at: span_of(*statement, self.source),
                    value,
                });
            }
        }
        found
    }

    /// Whether a list of the module is one of dependencies, and not of anything
    /// else.
    fn states_one(&self, list: &DependsValue, names: &Names<'_>) -> bool {
        match list {
            DependsValue::Marker { .. } => true,
            DependsValue::Name { name, .. } => {
                names.holding.contains(name.as_str())
                    || (names.is_imported(name) && self.imports_fastapi())
            }
            DependsValue::List(items) => items.iter().any(|item| self.states_one(item, names)),
            DependsValue::Annotated { .. } | DependsValue::Unread => false,
        }
    }

    fn imports_fastapi(&self) -> bool {
        let mut imports = self.analysis.imports.iter();
        imports.any(|i| first_name(&i.specifier) == "fastapi")
    }

    fn depends_name(&self, node: Node<'_>, names: &Names<'_>) -> Option<DependsValue> {
        let name = self.dotted(node)?;
        names.may_hold(&name).then(|| DependsValue::Name {
            name,
            at: span_of(node, self.source),
        })
    }

    // ── Expressions ──────────────────────────────────────────────────

    /// The library's object a call or a subscript is of.
    fn library_object(&self, node: Node<'_>, names: &Names<'_>) -> Option<String> {
        names.library_name(&self.callee_shape(node)?)
    }

    /// `Depends(f)`, `Security(f, scopes=[…])`.
    fn marker(&self, call: Node<'_>, names: &Names<'_>) -> Option<DependsValue> {
        let called = self.library_object(call.child_by_field_name("function")?, names)?;
        if !is_marker(&called) {
            return None;
        }
        let arguments = call.child_by_field_name("arguments")?;
        let called = match self.argument_at(arguments, 0, "dependency") {
            Some(given) if given.kind() != "none" => self.depends_callable(given),
            None if has_splat(arguments) => DependsCallable::Unread,
            _ => DependsCallable::Annotation,
        };
        Some(DependsValue::Marker {
            called,
            at: span_of(call, self.source),
        })
    }

    fn depends_callable(&self, node: Node<'_>) -> DependsCallable {
        let node = unwrap_python_value(node);
        if let Some(name) = self.dotted(node) {
            return DependsCallable::Name(name);
        }
        let made = |call: Node<'_>, attribute| {
            let callee = self.dotted(call.child_by_field_name("function")?)?;
            Some(DependsCallable::Made { callee, attribute })
        };
        let read = match node.kind() {
            "call" => made(node, None),
            "attribute" => node
                .child_by_field_name("object")
                .map(unwrap_python_value)
                .filter(|object| object.kind() == "call")
                .and_then(|call| {
                    made(
                        call,
                        node.child_by_field_name("attribute").map(|a| self.text(a)),
                    )
                }),
            _ => None,
        };
        read.unwrap_or(DependsCallable::Unread)
    }

    /// `Annotated[User, "text", Depends(f)]`, whether or not it states one.
    /// `Optional[…]` and `… | None` around one hide it from `FastAPI`, so
    /// neither is looked into.
    fn annotated(&self, node: Node<'_>, names: &Names<'_>, depth: usize) -> Option<DependsValue> {
        let (head, parts) = match node.kind() {
            "generic_type" => {
                let [head, parameters] = children(node)[..] else {
                    return None;
                };
                (head, children(parameters))
            }
            "subscript" => {
                let mut cursor = node.walk();
                let parts = node.children_by_field_name("subscript", &mut cursor);
                (node.child_by_field_name("value")?, parts.collect())
            }
            _ => return None,
        };
        if depth > MAX_DEPTH || !is_annotated(&self.library_object(head, names)?) {
            return None;
        }
        let (first, others) = parts.split_first()?;
        let first = unwrapped(*first);
        let (of, mut rest) = match self.annotated(first, names, depth + 1) {
            Some(DependsValue::Annotated { of, rest }) => (of, rest),
            _ => (self.dotted(first), Vec::new()),
        };
        for part in others {
            let part = unwrapped(*part);
            match part.kind() {
                "call" => {
                    let field = part
                        .child_by_field_name("function")
                        .and_then(|function| self.library_object(function, names))
                        .is_some_and(|called| is_field(&called));
                    let marker = self.marker(part, names);
                    rest.extend(marker.or_else(|| field.then_some(DependsValue::Unread)));
                }
                "identifier" | "attribute" => rest.extend(self.depends_name(part, names)),
                "splat_type" | "list_splat" | "conditional_expression" => {
                    rest.push(DependsValue::Unread);
                }
                _ => {}
            }
        }
        Some(DependsValue::Annotated { of, rest })
    }

    /// What `dependencies=` is given. An item that is not read is a gap of its
    /// own: the others are called all the same.
    fn listed(&self, node: Node<'_>, names: &Names<'_>, depth: usize) -> DependsValue {
        let node = unwrap_python_value(node);
        if depth > MAX_DEPTH {
            return DependsValue::Unread;
        }
        if let Some(name) = self.dotted(node) {
            return DependsValue::Name {
                name,
                at: span_of(node, self.source),
            };
        }
        match node.kind() {
            "list" | "tuple" => {
                let item = |item: Node<'_>| match item.kind() {
                    "call" => self.marker(item, names).unwrap_or(DependsValue::Unread),
                    "list_splat" => match children(item).first() {
                        Some(inner) => self.listed(*inner, names, depth + 1),
                        None => DependsValue::Unread,
                    },
                    _ => self.listed(item, names, depth + 1),
                };
                DependsValue::List(children(node).into_iter().map(item).collect())
            }
            "binary_operator" if is_plus_operator(node, self.source) => {
                let side = |field| match node.child_by_field_name(field) {
                    Some(side) => self.listed(side, names, depth + 1),
                    None => DependsValue::Unread,
                };
                DependsValue::List(vec![side("left"), side("right")])
            }
            _ => DependsValue::Unread,
        }
    }

    fn dependencies_of(&self, arguments: Node<'_>, names: &Names<'_>) -> Option<DependsValue> {
        let given = self.argument_at(arguments, usize::MAX, "dependencies")?;
        (given.kind() != "none").then(|| self.listed(given, names, 0))
    }

    // ── Signatures ───────────────────────────────────────────────────

    fn depends_parameters(
        &self,
        function: Node<'_>,
        names: &Names<'_>,
        found: &mut Vec<DependsParameter>,
    ) {
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return;
        };
        for parameter in children(parameters) {
            let name = match parameter.kind() {
                "default_parameter" | "typed_default_parameter" => {
                    parameter.child_by_field_name("name")
                }
                "typed_parameter" => parameter.named_child(0),
                _ => None,
            };
            // Not `*args: T`, which FastAPI does not fill.
            let Some(name) = name.filter(|name| name.kind() == "identifier") else {
                continue;
            };
            let default = parameter
                .child_by_field_name("value")
                .map(unwrap_python_value)
                .and_then(|value| match value.kind() {
                    "call" => self.marker(value, names),
                    _ => self.depends_name(value, names),
                });
            let takes_the_type = matches!(
                default,
                Some(DependsValue::Marker {
                    called: DependsCallable::Annotation,
                    ..
                })
            );
            let written = parameter.child_by_field_name("type").map(unwrapped);
            let annotation = written.and_then(|written| match self.dotted(written) {
                Some(name) => {
                    let states = takes_the_type || names.may_hold(&name);
                    states.then(|| DependsValue::Name {
                        name,
                        at: span_of(written, self.source),
                    })
                }
                None => self
                    .annotated(written, names, 0)
                    .filter(|value| takes_the_type || may_state_one(value, names)),
            });
            if default.is_some() || annotation.is_some() {
                found.push(DependsParameter {
                    function: span_of(function, self.source),
                    name: self.text(name),
                    at: span_of(parameter, self.source),
                    default,
                    annotation,
                });
            }
        }
    }

    // ── Endpoints and lists ──────────────────────────────────────────

    fn decorated_endpoints(
        &self,
        decorated: Node<'_>,
        names: &Names<'_>,
        found: &mut Vec<DependsEndpoint>,
    ) {
        let Some(function) = decorated.child_by_field_name("definition") else {
            return;
        };
        let first = found.len();
        for decorator in children(decorated) {
            if decorator.kind() != "decorator" {
                continue;
            }
            let Some((call, receiver)) = self.route_decorator(decorator) else {
                let name = self.decorator_callee(decorator);
                let name = name.unwrap_or_else(|| "…".to_owned());
                for endpoint in &mut found[first..] {
                    endpoint.wrapped_by.push(name.clone());
                }
                continue;
            };
            let arguments = call.child_by_field_name("arguments");
            found.push(DependsEndpoint {
                at: span_of(decorator, self.source),
                receiver,
                handler: EndpointHandler::Function(span_of(function, self.source)),
                dependencies: arguments.and_then(|a| self.dependencies_of(a, names)),
                wrapped_by: Vec::new(),
            });
        }
    }

    /// The call of a decorator that puts a function on a path, and what it is
    /// made on.
    fn route_decorator<'t>(&self, decorator: Node<'t>) -> Option<(Node<'t>, String)> {
        let call = children(decorator).first().copied()?;
        if call.kind() != "call" {
            return None;
        }
        match self.callee_shape(call.child_by_field_name("function")?)? {
            Callee::Member { object, property }
                if ROUTE_DECORATORS.contains(&property.as_str())
                    && (is_known_registrar(&object) || self.may_give_a_path(call)) =>
            {
                Some((call, object.join(".")))
            }
            _ => None,
        }
    }

    /// Whether the first argument of `call` may be a path. `mock.patch("app.x")`
    /// and `registry.get("name")` give a text that is none; what a name holds is
    /// not known here.
    fn may_give_a_path(&self, call: Node<'_>) -> bool {
        let arguments = call.child_by_field_name("arguments");
        let Some(path) = arguments.and_then(|a| self.argument_at(a, 0, "path")) else {
            return false;
        };
        let is_text = matches!(path.kind(), "string" | "concatenated_string");
        let text = literal_text(path, self.source);
        !is_text || text.is_empty() || text.starts_with('/') || has_substitution(path)
    }

    /// Registrations, and the lists of routers and inclusions.
    fn depends_in_calls(&self, names: &Names<'_>, facts: &mut DependsFacts) {
        for [call, callee, arguments] in &self.calls {
            let Some(called) = (match callee.kind() {
                "identifier" => Some(*callee),
                "attribute" => callee.child_by_field_name("attribute"),
                _ => None,
            }) else {
                continue;
            };
            match self.slice(called) {
                "include_router" => {
                    let value = self.dependencies_of(*arguments, names);
                    facts.lists.extend(value.map(|value| DependsList {
                        on: span_of(*call, self.source),
                        value,
                    }));
                }
                "add_api_route" | "add_api_websocket_route" => {
                    facts
                        .endpoints
                        .extend(self.registered_endpoint([*call, *callee, *arguments], names));
                }
                class if class.ends_with("Router") || class == "FastAPI" => {
                    let Some(value) = self.dependencies_of(*arguments, names) else {
                        continue;
                    };
                    let declaration = parent_of(*call).filter(|p| p.kind() == "assignment");
                    facts
                        .lists
                        .extend(declaration.map(|declaration| DependsList {
                            on: span_of(declaration, self.source),
                            value,
                        }));
                }
                _ => {}
            }
        }
        let start = |at: Span| (at.start_line, at.start_column);
        facts.lists.sort_by_key(|list| start(list.on));
        facts.endpoints.sort_by_key(|endpoint| start(endpoint.at));
    }

    /// `router.add_api_route("/x", view, dependencies=[…])`.
    fn registered_endpoint(
        &self,
        [call, callee, arguments]: [Node<'_>; 3],
        names: &Names<'_>,
    ) -> Option<DependsEndpoint> {
        let Callee::Member { object, .. } = self.callee_shape(callee)? else {
            return None;
        };
        let given = self.argument_at(arguments, 1, "endpoint")?;
        let handler = self.dotted(unwrap_python_value(given))?;
        Some(DependsEndpoint {
            at: span_of(call, self.source),
            receiver: object.join("."),
            handler: EndpointHandler::Reference(handler),
            dependencies: self.dependencies_of(arguments, names),
            wrapped_by: Vec::new(),
        })
    }

    // ── Factories ────────────────────────────────────────────────────

    /// The functions that build the function they return:
    ///
    /// ```text
    /// def require_role(name):
    ///     def checker(user=Depends(get_user)): ...
    ///     return checker
    /// ```
    fn handed_out(&self, functions: &[Node<'a>]) -> Vec<(Span, Span)> {
        let candidates: Vec<_> = functions
            .iter()
            .filter_map(|function| self.gives_its_own(*function))
            .collect();
        if candidates.is_empty() {
            return candidates.into_iter().map(|(_, spans)| spans).collect();
        }
        // Everything else that may bind the name there.
        let mut bound: HashMap<&str, Vec<Span>> = HashMap::new();
        for binding in &self.analysis.name_bindings {
            bound.entry(&binding.name).or_default().push(binding.span);
        }
        candidates
            .into_iter()
            .filter(|(name, (outer, inner))| {
                let mut others = bound.get(name).into_iter().flatten();
                !others.any(|at| within(*at, *outer) && !within(*at, *inner))
            })
            .map(|(_, spans)| spans)
            .collect()
    }

    /// The name and the place of the function that `function` defines and
    /// returns, and its own place.
    fn gives_its_own(&self, function: Node<'a>) -> Option<(&'a str, (Span, Span))> {
        let statements = children(function.child_by_field_name("body")?);
        // It ends with that `return`, so it never returns nothing.
        let name = self.slice(returned_name(*statements.last()?)?);
        let mut inner = statements.iter().filter(|statement| {
            let named = statement.child_by_field_name("name");
            statement.kind() == "function_definition"
                && named.is_some_and(|named| self.slice(named) == name)
        });
        let (inner, None) = (inner.next()?, inner.next()) else {
            return None;
        };
        let spans = (span_of(function, self.source), span_of(*inner, self.source));
        (!node_has_async(function) && self.gives_only(statements, name)).then_some((name, spans))
    }

    /// Whether every `return` that a function's own statements make gives
    /// `name`, which one of them defines, and none is a `yield`.
    fn gives_only(&self, statements: Vec<Node<'_>>, name: &str) -> bool {
        let mut definitions = 0;
        let mut pending = statements;
        while let Some(node) = pending.pop() {
            match node.kind() {
                "function_definition" | "class_definition" => {
                    let named = node.child_by_field_name("name");
                    definitions += usize::from(named.is_some_and(|n| self.slice(n) == name));
                    continue;
                }
                "lambda" => continue,
                "yield" | "global_statement" | "nonlocal_statement" => return false,
                "import_statement" | "import_from_statement" if self.slice(node).contains(name) => {
                    return false;
                }
                "return_statement"
                    if returned_name(node).is_none_or(|given| self.slice(given) != name) =>
                {
                    return false;
                }
                _ => {}
            }
            pending.extend(children(node));
        }
        definitions == 1
    }

    // ── Overrides ────────────────────────────────────────────────────

    /// What a statement around `node`, `app.dependency_overrides`, replaces.
    /// Reading it and emptying it replace nothing.
    fn read_override(&self, node: Node<'_>, found: &mut Vec<DependsOverride>) {
        let Some(parent) = parent_of(node) else {
            return;
        };
        let is = |field: &str| parent.child_by_field_name(field) == Some(node);
        let key = |key: Option<Node<'_>>| match key {
            Some(key) => self.depends_callable(key),
            None => DependsCallable::Unread,
        };
        let replaced = match parent.kind() {
            "subscript" if is("value") => match parent_of(parent) {
                // `overrides[f] = g`, and not `del overrides[f]`.
                Some(statement)
                    if statement.kind() == "assignment"
                        && statement.child_by_field_name("left") == Some(parent) =>
                {
                    vec![key(parent.child_by_field_name("subscript"))]
                }
                Some(targets) if matches!(targets.kind(), "pattern_list" | "tuple_pattern") => {
                    vec![DependsCallable::Unread]
                }
                _ => Vec::new(),
            },
            "assignment" | "augmented_assignment" if is("left") => {
                self.keys_of(parent.child_by_field_name("right"))
            }
            "attribute" => {
                let method = parent.child_by_field_name("attribute");
                let call = parent_of(parent).filter(|call| call.kind() == "call");
                let given = call
                    .and_then(|call| call.child_by_field_name("arguments"))
                    .and_then(|arguments| self.argument_at(arguments, 0, ""));
                match method.map(|method| self.slice(method)) {
                    Some("update") if call.is_some() => self.keys_of(given),
                    Some("setdefault") if call.is_some() => vec![key(given)],
                    _ => Vec::new(),
                }
            }
            // Handed on, to where anything may be put in it.
            "argument_list" | "keyword_argument" | "assignment" | "return_statement" => {
                let into = parent_of(parent)
                    .and_then(|call| call.child_by_field_name("function"))
                    .map(|function| self.slice(function));
                let only_reads = matches!(into, Some("len" | "bool" | "dict" | "list" | "print"));
                (!only_reads)
                    .then_some(DependsCallable::Unread)
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        };
        let at = span_of(node, self.source);
        found.extend(replaced.into_iter().map(|of| DependsOverride { at, of }));
    }

    /// The keys of the dictionary that `dependency_overrides` is given.
    fn keys_of(&self, given: Option<Node<'_>>) -> Vec<DependsCallable> {
        let Some(given) = given
            .map(unwrap_python_value)
            .filter(|given| given.kind() == "dictionary")
        else {
            return vec![DependsCallable::Unread];
        };
        let entries = children(given).into_iter();
        entries
            .map(|entry| match entry.child_by_field_name("key") {
                Some(key) => self.depends_callable(key),
                None => DependsCallable::Unread, // `**others`
            })
            .collect()
    }
}

/// The name a `return` statement gives, when it is one.
fn returned_name(statement: Node<'_>) -> Option<Node<'_>> {
    if statement.kind() != "return_statement" {
        return None;
    }
    let value = unwrap_python_value(*children(statement).first()?);
    (value.kind() == "identifier").then_some(value)
}

/// Whether an `Annotated` states a dependency, or may through a name.
fn may_state_one(value: &DependsValue, names: &Names<'_>) -> bool {
    match value {
        DependsValue::Annotated { of, rest } => {
            !rest.is_empty() || of.as_ref().is_some_and(|of| names.may_hold(of))
        }
        _ => true,
    }
}

/// What every name in `facts` starts with.
fn names_used(facts: &DependsFacts) -> HashSet<String> {
    let parameters = facts.parameters.iter();
    let routes = facts.endpoints.iter();
    let mut values: Vec<&DependsValue> = parameters
        .flat_map(|p| p.default.iter().chain(&p.annotation))
        .chain(routes.filter_map(|e| e.dependencies.as_ref()))
        .chain(facts.lists.iter().map(|list| &list.value))
        .chain(facts.names.iter().map(|name| &name.value))
        .collect();
    let mut called: Vec<&DependsCallable> = facts.overrides.iter().map(|o| &o.of).collect();
    let mut used: Vec<&str> = Vec::new();
    while let Some(value) = values.pop() {
        match value {
            DependsValue::Marker { called: of, .. } => called.push(of),
            DependsValue::Name { name, .. } => used.push(name),
            DependsValue::Annotated { of, rest } => {
                used.extend(of.as_deref());
                values.extend(rest);
            }
            DependsValue::List(items) => values.extend(items),
            DependsValue::Unread => {}
        }
    }
    used.extend(called.into_iter().filter_map(|callable| match callable {
        DependsCallable::Name(name) | DependsCallable::Made { callee: name, .. } => {
            Some(name.as_str())
        }
        DependsCallable::Annotation | DependsCallable::Unread => None,
    }));
    used.extend(facts.endpoints.iter().filter_map(|e| match &e.handler {
        EndpointHandler::Reference(name) => Some(name.as_str()),
        EndpointHandler::Function(_) => None,
    }));
    let mut roots = HashSet::new();
    for name in used {
        let root = first_name(name);
        if !roots.contains(root) {
            roots.insert(root.to_owned());
        }
    }
    roots
}

/// Whether a string, or one of those put together, has a value put into it.
fn has_substitution(text: Node<'_>) -> bool {
    let mut parts = children(text).into_iter();
    parts.any(|part| part.kind() == "interpolation" || has_substitution(part))
}
