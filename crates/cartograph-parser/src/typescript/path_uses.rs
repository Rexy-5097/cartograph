//! What a function does with a path it is given (#316).
//!
//! `api.get('/orders')` on the project's own `api` is a request to whatever
//! its `get` makes of the path: `fetch(path)` sends it there, and
//! `fetch(BASE + path)` somewhere else. So each file records which of its calls
//! are given a parameter of a function around them, in which argument, and
//! whether anything may stand before it by then. The resolver follows a request
//! to the function that is called, and through those that one calls.
//!
//! Only the start of a path is asked about: `path + query` is still the path.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use tree_sitter::Node;

use super::handed_on::{arguments_of, chain};
use super::outline::Outline;
use super::{is_function_like, request_location, string_content, unwrap_typescript_value};
use crate::model::{FileAnalysis, PathUse};
use crate::syntax::{Source, callee_of, span_of};

/// How many values and functions are read, one inside another, for one path.
const DEEPEST: usize = 12;

/// How many expressions are read for one argument.
const MOST: usize = 200;

/// The page's own origin, which a path starting with `/` already has.
const PAGE_ORIGINS: [&str; 6] = [
    "window.location.origin",
    "location.origin",
    "globalThis.location.origin",
    "self.location.origin",
    "window.origin",
    "document.location.origin",
];

/// The page itself: a path starting with `/` resolved against it keeps to its
/// origin, though not when it is written after it.
const PAGES: [&str; 6] = [
    "window.location.href",
    "location.href",
    "window.location",
    "location",
    "document.baseURI",
    "document.location.href",
];

/// A parameter of a function, or a property of one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Given<'s> {
    function: usize,
    parameter: u32,
    field: Option<&'s str>,
    /// Whether something may stand before it.
    changed: bool,
}

/// What a name holds in the function that binds it: any of these.
#[derive(Debug, Clone, Default)]
struct Held<'t, 's> {
    /// The parameter at a position, or that property of it.
    parameter: Option<(u32, Option<&'s str>)>,
    /// The values it is declared with or assigned.
    values: Vec<Node<'t>>,
    /// The values it is a property of: `const { path } = options`.
    members: Vec<(Node<'t>, &'s str)>,
}

impl<'t> Held<'t, '_> {
    /// Its value, when it has one and nothing else.
    fn only(&self) -> Option<Node<'t>> {
        match (self.parameter, self.values.as_slice(), self.members.len()) {
            (None, [only], 0) => Some(unwrap_typescript_value(*only)),
            _ => None,
        }
    }
}

type Names<'t, 's> = HashMap<&'s str, Held<'t, 's>>;

struct Paths<'o, 't, 's> {
    outline: &'o Outline<'t, 's>,
    source: &'s Source<'s>,
    /// The function each node is in, 0 for the module.
    around: Vec<usize>,
    /// What the names of each function hold, once asked; the module's by 0.
    names: RefCell<HashMap<usize, Rc<Names<'t, 's>>>>,
    /// The values being read, by node: a name may be assigned one made of
    /// itself, `path = BASE + path`.
    open: RefCell<Vec<usize>>,
}

/// What the names a call to another function of the file is given hold there.
type Arguments<'s> = HashMap<&'s str, Vec<Given<'s>>>;

/// Where an expression is read: its function, what that was called with if it
/// was followed there, and how much may still be read.
struct At<'c, 's> {
    function: usize,
    arguments: Option<&'c Arguments<'s>>,
    depth: usize,
    left: &'c std::cell::Cell<usize>,
}

/// Records [`FileAnalysis::path_uses`].
pub(super) fn record(outline: &Outline<'_, '_>, source: &Source<'_>, analysis: &mut FileAnalysis) {
    let mut around = vec![0; outline.len()];
    for at in 1..outline.len() {
        let parent = outline.parent(at);
        around[at] = if parent > 0 && is_function_like(outline.kinds[parent]) {
            parent
        } else {
            around[parent]
        };
    }
    let paths = Paths {
        outline,
        source,
        around,
        names: RefCell::default(),
        open: RefCell::default(),
    };
    let mut uses = Vec::new();
    for (at, kind) in outline.kinds.iter().enumerate() {
        if !matches!(*kind, "call_expression" | "new_expression") {
            continue;
        }
        let function = paths.around[at];
        if function > 0 {
            paths.read_call(at, function, &mut uses);
        }
    }
    analysis.path_uses = uses;
}

impl<'t, 's> Paths<'_, 't, 's> {
    fn text(&self, node: Node<'_>) -> &'s str {
        &self.source[node.byte_range()]
    }

    /// Records what one call is given of the functions around it.
    fn read_call(&self, at: usize, function: usize, out: &mut Vec<PathUse>) {
        let call = self.outline.nodes[at];
        let Some(called) = call
            .child_by_field_name("constructor")
            .or_else(|| callee_of(call))
        else {
            return;
        };
        let mut path = None;
        for (position, argument) in arguments_of(call).into_iter().enumerate() {
            let left = std::cell::Cell::new(MOST);
            let within = At {
                function,
                arguments: None,
                depth: 0,
                left: &left,
            };
            for (into, given) in self.handed(argument, &within) {
                let path =
                    path.get_or_insert_with(|| chain(called, self.source).unwrap_or_default());
                out.push(PathUse {
                    function: span_of(self.outline.nodes[given.function], self.source),
                    parameter: given.parameter,
                    field: given.field.map(str::to_owned),
                    call: request_location(call, self.source),
                    callee: path.clone(),
                    position: u32::try_from(position).unwrap_or(u32::MAX),
                    into: into.map(str::to_owned),
                    changed: given.changed,
                });
            }
        }
    }

    /// What an argument hands on, with the property of it that does.
    fn handed(&self, argument: Node<'t>, at: &At<'_, 's>) -> Vec<(Option<&'s str>, Given<'s>)> {
        let argument = unwrap_typescript_value(argument);
        let object = match argument.kind() {
            "object" => Some(argument),
            "identifier" => self.object_held(argument, at),
            _ => None,
        };
        let Some(object) = object else {
            let read = self.read(argument, at);
            return read.into_iter().map(|given| (None, given)).collect();
        };
        let mut cursor = object.walk();
        let mut out = Vec::new();
        for entry in object.named_children(&mut cursor) {
            let (name, value) = match entry.kind() {
                "shorthand_property_identifier" => (Some(self.text(entry)), Some(entry)),
                "pair" => (
                    entry
                        .child_by_field_name("key")
                        .map(|key| self.text(key).trim_matches(['"', '\''])),
                    entry.child_by_field_name("value"),
                ),
                "spread_element" => (None, entry.named_child(0)),
                _ => continue,
            };
            let read = value.map(|value| self.read(value, at)).unwrap_or_default();
            out.extend(read.into_iter().map(|given| (name, given)));
        }
        out
    }

    /// The parameters an expression's value may start with, or hold after
    /// something else.
    fn read(&self, expression: Node<'t>, at: &At<'_, 's>) -> Vec<Given<'s>> {
        let (Some(left), true) = (at.left.get().checked_sub(1), at.depth < DEEPEST) else {
            return Vec::new();
        };
        at.left.set(left);
        let expression = unwrap_typescript_value(expression);
        let field = |name: &str| expression.child_by_field_name(name);
        let read = |node: Option<Node<'t>>| node.map(|n| self.read(n, at)).unwrap_or_default();
        match expression.kind() {
            "identifier" | "shorthand_property_identifier" => {
                self.read_name(self.text(expression), at)
            }
            "await_expression" => read(expression.named_child(0)),
            "template_string" => self.joined(&Self::template_parts(expression), at),
            "binary_expression" => {
                let operator = field("operator").map(|operator| self.text(operator));
                match operator {
                    Some("+") => {
                        let mut parts = Vec::new();
                        self.sum_parts(expression, &mut parts);
                        self.joined(&parts, at)
                    }
                    Some("??" | "||" | "&&") => either(read(field("left")), read(field("right"))),
                    _ => Vec::new(),
                }
            }
            "ternary_expression" => either(read(field("consequence")), read(field("alternative"))),
            "member_expression" => self.read_member(expression, at),
            "new_expression" => self.read_made(expression, at),
            "call_expression" => self.read_result(expression, at),
            _ => Vec::new(),
        }
    }

    fn read_name(&self, name: &'s str, at: &At<'_, 's>) -> Vec<Given<'s>> {
        if let Some(given) = at.arguments.and_then(|given| given.get(name)) {
            return given.clone();
        }
        let Some((function, held)) = self.held(name, at.function) else {
            return Vec::new();
        };
        let mut all = Vec::new();
        // In a function that was followed, a parameter the call left out.
        if let (Some((parameter, field)), None) = (held.parameter, at.arguments) {
            all.push(Given {
                function,
                parameter,
                field,
                changed: false,
            });
        }
        let within = At {
            function,
            depth: at.depth + 1,
            ..*at
        };
        let whole = held.values.into_iter().map(|value| (value, None));
        let members = held.members.into_iter();
        let members = members.map(|(value, property)| (value, Some(property)));
        for (value, property) in whole.chain(members) {
            if self.open.borrow().contains(&value.id()) {
                continue;
            }
            self.open.borrow_mut().push(value.id());
            let read = match property {
                Some(property) => self.property_of(value, property, &within),
                None => self.read(value, &within),
            };
            self.open.borrow_mut().pop();
            all = either(all, read);
        }
        all
    }

    /// The object literal a name holds, if that is all it holds.
    fn object_held(&self, name: Node<'t>, at: &At<'_, 's>) -> Option<Node<'t>> {
        let (_, held) = self.held(self.text(name), at.function)?;
        held.only().filter(|value| value.kind() == "object")
    }

    /// `options.path`, `new URL(path, base).href`.
    fn read_member(&self, member: Node<'t>, at: &At<'_, 's>) -> Vec<Given<'s>> {
        let (Some(object), Some(property)) = (
            member.child_by_field_name("object"),
            member.child_by_field_name("property"),
        ) else {
            return Vec::new();
        };
        self.property_of(object, self.text(property), at)
    }

    fn property_of(&self, object: Node<'t>, property: &'s str, at: &At<'_, 's>) -> Vec<Given<'s>> {
        let object = unwrap_typescript_value(object);
        let literal = match object.kind() {
            "object" => Some(object),
            "identifier" => self.object_held(object, at),
            _ => None,
        };
        if let Some(literal) = literal {
            let handed = self.handed(literal, at).into_iter();
            return handed
                .filter(|(into, _)| *into == Some(property))
                .map(|(_, given)| given)
                .collect();
        }
        let given = self.read(object, at);
        if property == "href" {
            return given;
        }
        given
            .into_iter()
            .filter(|given| given.field.is_none())
            .map(|given| Given {
                field: Some(property),
                ..given
            })
            .collect()
    }

    /// `new URL(path, base)`, `new Request(url)`.
    fn read_made(&self, made: Node<'t>, at: &At<'_, 's>) -> Vec<Given<'s>> {
        let constructor = made.child_by_field_name("constructor");
        let arguments = arguments_of(made);
        let first = arguments.first().map(|first| self.read(*first, at));
        let first = first.unwrap_or_default();
        match constructor.map(|constructor| self.text(constructor)) {
            Some("URL" | "window.URL") => match arguments.get(1) {
                Some(base)
                    if !self.adds_nothing(*base, at) && !PAGES.contains(&self.text(*base)) =>
                {
                    changed(first)
                }
                _ => first,
            },
            Some("Request") => first,
            _ => Vec::new(),
        }
    }

    /// What a call gives of a path it is given: `path.trim()`, `String(path)`,
    /// `withBase(path)`.
    fn read_result(&self, call: Node<'t>, at: &At<'_, 's>) -> Vec<Given<'s>> {
        let Some(callee) = callee_of(call) else {
            return Vec::new();
        };
        let arguments = arguments_of(call);
        if callee.kind() == "member_expression" {
            let method = callee.child_by_field_name("property");
            let object = callee.child_by_field_name("object");
            let of = object
                .map(|object| self.read(object, at))
                .unwrap_or_default();
            if !of.is_empty() {
                return match method.map(|method| self.text(method)) {
                    Some("toString" | "trim" | "trimEnd" | "concat" | "toLowerCase") => of,
                    // `path.replace(':id', id)`, and not `(/^/, '/api')`.
                    Some("replace" | "replaceAll")
                        if arguments.get(1).is_some_and(|with| {
                            with.kind() != "string"
                                || !string_content(*with, self.source).contains('/')
                        }) =>
                    {
                        of
                    }
                    Some("startsWith" | "endsWith" | "includes" | "match" | "indexOf") => {
                        Vec::new()
                    }
                    _ => changed(of),
                };
            }
        }
        let name = self.text(callee);
        let given: Vec<Vec<Given<'s>>> = arguments
            .iter()
            .map(|argument| self.read(*argument, at))
            .collect();
        if matches!(name, "String" | "encodeURI") {
            return given.into_iter().next().unwrap_or_default();
        }
        if given.iter().all(Vec::is_empty) {
            return Vec::new();
        }
        if callee.kind() == "identifier"
            && let Some(function) = self.function_called(name, at.function)
        {
            let returned = self.read_returned(function, &given, at);
            // `ROUTES[path]`, `parts.join('/')`: what it makes of it is not read.
            if !returned.is_empty() {
                return returned;
            }
        }
        changed(given.into_iter().flatten().collect())
    }

    /// The function a name of this file is declared as.
    fn function_called(&self, name: &str, within: usize) -> Option<usize> {
        if let Some(value) = self.held(name, within).and_then(|(_, held)| held.only()) {
            return self
                .outline
                .find(value)
                .filter(|value| is_function_like(self.outline.kinds[*value]));
        }
        let declared = self.outline.declared_once(name, self.source)?;
        is_function_like(self.outline.kinds[declared]).then_some(declared)
    }

    /// What a function of this file gives back of what it is called with.
    fn read_returned(
        &self,
        function: usize,
        given: &[Vec<Given<'s>>],
        at: &At<'_, 's>,
    ) -> Vec<Given<'s>> {
        let names = self.names_in(function);
        let mut arguments = Arguments::new();
        for (name, held) in names.iter() {
            if let Some((position, None)) = held.parameter
                && let Some(given) = given.get(position as usize)
            {
                arguments.insert(name, given.clone());
            }
        }
        let within = At {
            function,
            arguments: Some(&arguments),
            depth: at.depth + 1,
            left: at.left,
        };
        let node = self.outline.nodes[function];
        let body = node.child_by_field_name("body");
        if let Some(body) = body.filter(|body| body.kind() != "statement_block") {
            return self.read(body, &within);
        }
        let mut all = Vec::new();
        for at in self.outline.range(function) {
            if self.outline.kinds[at] == "return_statement" && self.around[at] == function {
                let value = self.outline.nodes[at].named_child(0);
                let value = value.filter(|value| value.kind() != "comment");
                all = either(
                    all,
                    value.map(|v| self.read(v, &within)).unwrap_or_default(),
                );
            }
        }
        all
    }

    /// Whether an expression is empty text, `/`, or the page's own origin:
    /// before a path it changes nothing.
    fn adds_nothing(&self, expression: Node<'t>, at: &At<'_, 's>) -> bool {
        let expression = unwrap_typescript_value(expression);
        match expression.kind() {
            "string" => matches!(string_content(expression, self.source).as_str(), "" | "/"),
            "string_fragment" => self.text(expression) == "/",
            "template_string" => matches!(self.text(expression), "``" | "`/`"),
            "member_expression" => PAGE_ORIGINS.contains(&self.text(expression)),
            "identifier" if at.depth < DEEPEST => {
                let within = At {
                    depth: at.depth + 1,
                    ..*at
                };
                self.held(self.text(expression), at.function)
                    .is_some_and(|(_, held)| {
                        held.parameter.is_none()
                            && held.members.is_empty()
                            && !held.values.is_empty()
                            && held
                                .values
                                .into_iter()
                                .all(|value| self.adds_nothing(value, &within))
                    })
            }
            _ => false,
        }
    }

    /// What text put together from `parts` starts with, or holds later.
    fn joined(&self, parts: &[Node<'t>], at: &At<'_, 's>) -> Vec<Given<'s>> {
        let mut out = Vec::new();
        let mut begun = false;
        for part in parts {
            let given = self.read(*part, at);
            if begun {
                out.extend(changed(given));
            } else {
                begun = !given.is_empty() || !self.adds_nothing(*part, at);
                out.extend(given);
            }
        }
        out
    }

    /// The texts and the values of a template, in order.
    fn template_parts(template: Node<'t>) -> Vec<Node<'t>> {
        let mut cursor = template.walk();
        template
            .named_children(&mut cursor)
            .filter_map(|part| match part.kind() {
                "template_substitution" => part.named_child(0),
                _ => Some(part),
            })
            .collect()
    }

    /// `a + b + c`, in order.
    fn sum_parts(&self, sum: Node<'t>, out: &mut Vec<Node<'t>>) {
        let mut pending = vec![sum];
        while let Some(part) = pending.pop() {
            let part = unwrap_typescript_value(part);
            let is_sum = part.kind() == "binary_expression"
                && part
                    .child_by_field_name("operator")
                    .is_some_and(|operator| self.text(operator) == "+");
            if is_sum {
                pending.extend(part.child_by_field_name("right"));
                pending.extend(part.child_by_field_name("left"));
            } else {
                out.push(part);
            }
        }
    }

    /// What `name` holds in `function`, and which function binds it: that one,
    /// one around it, or the module.
    fn held(&self, name: &str, function: usize) -> Option<(usize, Held<'t, 's>)> {
        let mut around = function;
        loop {
            if let Some(held) = self.names_in(around).get(name) {
                return Some((around, held.clone()));
            }
            if around == 0 {
                return None;
            }
            around = self.around[around];
        }
    }

    /// What the names a function binds hold, the module's for 0.
    fn names_in(&self, function: usize) -> Rc<Names<'t, 's>> {
        if let Some(names) = self.names.borrow().get(&function) {
            return Rc::clone(names);
        }
        let mut names = Names::new();
        if function > 0 {
            self.bind_parameters(self.outline.nodes[function], &mut names);
        }
        let mut at = self.outline.range(function).start + 1;
        let end = self.outline.range(function).end;
        while at < end {
            let kind = self.outline.kinds[at];
            if is_function_like(kind) {
                at = self.outline.range(at).end;
                continue;
            }
            let node = self.outline.nodes[at];
            let bound = match kind {
                "variable_declarator" => Some(("name", "value")),
                "assignment_expression" => Some(("left", "right")),
                _ => None,
            };
            if let Some((name, value)) = bound
                && let Some(name) = node.child_by_field_name(name)
            {
                self.bind(name, node.child_by_field_name(value), kind, &mut names);
            }
            at += 1;
        }
        let names = Rc::new(names);
        self.names.borrow_mut().insert(function, Rc::clone(&names));
        names
    }

    /// Binds what a declaration or an assignment names to its value.
    fn bind(&self, name: Node<'t>, value: Option<Node<'t>>, kind: &str, names: &mut Names<'t, 's>) {
        let declares = kind == "variable_declarator";
        if name.kind() == "identifier" {
            let name = self.text(name);
            if declares || names.contains_key(name) {
                names.entry(name).or_default().values.extend(value);
            }
            return;
        }
        if let (true, "object_pattern", Some(value)) = (declares, name.kind(), value) {
            for (name, property) in self.pattern_names(name) {
                let held = names.entry(name).or_default();
                held.members.push((value, property));
            }
        }
    }

    /// The names an object pattern binds, with the property each is.
    fn pattern_names(&self, pattern: Node<'t>) -> Vec<(&'s str, &'s str)> {
        let mut cursor = pattern.walk();
        let named = pattern.named_children(&mut cursor).filter_map(|entry| {
            // `{ path = '/' }`, `{ path: to = '/' }`.
            let plain = |node: Node<'t>| match node.kind() {
                "object_assignment_pattern" | "assignment_pattern" => {
                    node.child_by_field_name("left").unwrap_or(node)
                }
                _ => node,
            };
            let entry = plain(entry);
            match entry.kind() {
                "shorthand_property_identifier_pattern" => {
                    let name = self.text(entry);
                    Some((name, name))
                }
                "pair_pattern" => {
                    let name = plain(entry.child_by_field_name("value")?);
                    let key = entry.child_by_field_name("key")?;
                    (name.kind() == "identifier").then(|| (self.text(name), self.text(key)))
                }
                _ => None,
            }
        });
        named.collect()
    }

    fn bind_parameters(&self, function: Node<'t>, names: &mut Names<'t, 's>) {
        let mut patterns: Vec<Node<'t>> = Vec::new();
        patterns.extend(function.child_by_field_name("parameter"));
        if let Some(parameters) = function.child_by_field_name("parameters") {
            let mut cursor = parameters.walk();
            let parameters = parameters.named_children(&mut cursor);
            let bound = parameters.filter_map(|parameter| parameter.child_by_field_name("pattern"));
            // `this: Client` is no parameter.
            patterns.extend(bound.filter(|pattern| pattern.kind() != "this"));
        }
        for (position, pattern) in (0..).zip(patterns) {
            let bound = match pattern.kind() {
                "identifier" => vec![(self.text(pattern), None)],
                "object_pattern" => self
                    .pattern_names(pattern)
                    .into_iter()
                    .map(|(name, property)| (name, Some(property)))
                    .collect(),
                _ => Vec::new(),
            };
            for (name, field) in bound {
                names.entry(name).or_default().parameter = Some((position, field));
            }
        }
    }
}

/// What a value that is one or the other may start with.
fn either<'s>(mut one: Vec<Given<'s>>, other: Vec<Given<'s>>) -> Vec<Given<'s>> {
    for given in other {
        if !one.contains(&given) {
            one.push(given);
        }
    }
    one
}

/// The same, after something that is not known to be nothing.
fn changed(mut given: Vec<Given<'_>>) -> Vec<Given<'_>> {
    for given in &mut given {
        given.changed = true;
    }
    given
}
