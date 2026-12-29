//! What a function does with the request described to it (#300).
//!
//! `load({ url: '/orders' })` is a request when `load` sends what it is given,
//! and `load` may be anywhere in the project. So each file records which of its
//! calls are given the URL, or the whole description, that a function around
//! them was given itself, in which argument, and whether the function called is
//! known to send it. It records its functions by name, and the names that hold
//! what a call gives. The resolver puts them together.
//!
//! One pass over the outline, in source order, with the names each open
//! function binds. It asks no question of the syntax tree's scopes, which would
//! cost every file with a call in a function an index of its nodes (#252).

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::outline::Outline;
use super::senders::{Named, called_function, called_name, named, object_named, root_name, words};
use super::{Walker, is_function_like, request_location, string_content, unwrap_typescript_value};
use crate::model::{Callee, Handing, HttpMethodHint, Made, NamedFunction};
use crate::syntax::{Source, callee_of, span_of};

/// The names under which a description of a request states its URL.
const URL_KEYS: [&str; 2] = ["url", "endpoint"];

/// How many functions around a call are read for its names, how far below an
/// argument a URL is looked for, and how far above a function its name.
const MAX_FUNCTIONS: usize = 32;
const MAX_DEPTH: usize = 6;
const MAX_HOLDERS: usize = 8;

/// The function that was given a value, by its place in the outline, and which
/// of its parameters, as bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Given {
    function: usize,
    parameters: u32,
}

/// What a name holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Held {
    /// The URL a function was given.
    url: Option<Given>,
    /// The description it was given, or an object that has what is in it.
    whole: Option<Given>,
    /// What a function named for sending gave it: `useRequest()`.
    sends: bool,
}

/// What of a description an argument hands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handed {
    /// An object that states the URL, or spreads what may.
    Described,
    /// The whole description, by the name that holds it.
    Whole,
    /// The URL alone.
    Url,
}

/// The names bound by the module, and by each function open at a node.
struct Names<'a> {
    source: &'a str,
    /// Each with the index after its last node.
    open: Vec<(usize, HashMap<&'a str, Held>)>,
}

/// Both, when one function was given them; else what the inner one was.
fn join(one: Option<Given>, other: Option<Given>) -> Option<Given> {
    let (Some(first), Some(second)) = (one, other) else {
        return one.or(other);
    };
    Some(match first.function.cmp(&second.function) {
        std::cmp::Ordering::Equal => Given {
            parameters: first.parameters | second.parameters,
            ..first
        },
        std::cmp::Ordering::Less => second,
        std::cmp::Ordering::Greater => first,
    })
}

impl Walker<'_> {
    /// Records the calls that hand on what a function around them is given,
    /// and what the functions and the values of the file are called.
    pub(super) fn index_handed_on(&mut self, outline: &Outline<'_, '_>) {
        let mut names = Names {
            source: self.source,
            open: vec![(outline.len(), HashMap::new())],
        };
        let mut found = std::mem::take(&mut self.analysis.handed_on);
        let mut local = Vec::new();
        let mut fields = HashSet::new();
        for (at, node) in outline.nodes.iter().enumerate() {
            while names.open.last().is_some_and(|(end, _)| *end <= at) {
                names.open.pop();
            }
            match outline.kinds[at] {
                kind if is_function_like(kind) => {
                    names.open.push((outline.range(at).end, HashMap::new()));
                    let takes = names.bind_parameters(at, *node);
                    name_function(outline, at, takes, self.source, &mut found.functions);
                }
                "variable_declarator" => {
                    names.bind_declared(*node);
                    if names.open.len() == 1 {
                        made_by_declaring(*node, self.source, &mut found.made);
                    } else {
                        made_by_declaring(*node, self.source, &mut local);
                    }
                }
                "assignment_expression" | "augmented_assignment_expression" => {
                    names.assign(*node);
                    fields.extend(self.instance_field(*node, "left", "right"));
                }
                "public_field_definition" => {
                    fields.extend(self.instance_field(*node, "name", "value"));
                }
                "export_statement" => made_by_exporting(*node, self.source, &mut found.made),
                "call_expression" => {
                    self.hands_on(&names, outline, *node, &mut found.calls);
                }
                "new_expression" => {
                    // `new EventSource(options.url)` asks for it.
                    let sends = node
                        .child_by_field_name("constructor")
                        .is_some_and(|made| text(made, self.source) == "EventSource");
                    let first = arguments_of(*node).into_iter().next();
                    if let Some((_, given)) =
                        first.filter(|_| sends).and_then(|url| names.handed(url))
                    {
                        found.calls.push(Handing {
                            span: span_of(*node, self.source),
                            given: Some(given_by(outline, given, self.source)),
                            position: 0,
                            sends: true,
                            callee: Vec::new(),
                            made_by: Vec::new(),
                        });
                    }
                }
                _ => {}
            }
        }
        // Of the names inside functions, only those something is called on
        // matter, and nothing outside can ask for them.
        let roots: HashSet<&str> = found
            .calls
            .iter()
            .filter_map(|call| call.callee.first().map(String::as_str))
            .collect();
        local.retain(|made: &Made| roots.contains(made.name.as_str()));
        found.made.extend(local);
        for call in &mut found.calls {
            // `this.service(options)`, where the class creates `service`.
            if let [this, field] = &call.callee[..] {
                call.sends |=
                    this == "this" && call.position == 0 && fields.contains(field.as_str());
            }
        }
        self.analysis.handed_on = found;
    }

    /// The name of the field that a declaration or an assignment to `this`
    /// makes an axios instance.
    fn instance_field(&self, node: Node<'_>, name: &str, value: &str) -> Option<&str> {
        let value = node.child_by_field_name(value)?;
        let name = node.child_by_field_name(name)?;
        let name = match name.child_by_field_name("object") {
            Some(object) if object.kind() == "this" => name.child_by_field_name("property")?,
            Some(_) => return None,
            None => name,
        };
        self.created(unwrap_awaited(value))?;
        Some(text(name, self.source))
    }

    /// Records a request described to a function that is not known to send it.
    pub(super) fn describe_to_unknown(&mut self, call: Node<'_>, config: Node<'_>) {
        let Some((function, skipped)) = called_function(call, self.source) else {
            return;
        };
        let arguments = arguments_of(call);
        let Some(position) = arguments.iter().position(|argument| *argument == config) else {
            return;
        };
        let (callee, made_by) = self.names_called(function);
        self.analysis.handed_on.calls.push(Handing {
            span: request_location(call, self.source),
            given: None,
            position: index(position.saturating_sub(skipped)),
            sends: false,
            callee,
            made_by,
        });
    }

    /// What a callee is called by, and what gives it when it has no name.
    fn names_called(&self, function: Node<'_>) -> (Vec<String>, Vec<Vec<String>>) {
        let function = unwrap_typescript_value(function);
        if function.kind() == "call_expression" {
            return (Vec::new(), names_in_call(function, self.source));
        }
        let callee = match self.asserted_callee(function) {
            Some(Callee::Identifier { name }) => vec![name],
            Some(Callee::Member {
                mut object,
                property,
            }) => {
                object.push(property);
                object
            }
            None => {
                let first = root_name(function).map(|root| text(root, self.source));
                let last = called_name(function, self.source);
                first
                    .or(Some("this"))
                    .into_iter()
                    .chain(last)
                    .map(ToOwned::to_owned)
                    .collect()
            }
        };
        (callee, Vec::new())
    }

    /// Records what `call` hands on of what a function around it was given.
    fn hands_on(
        &self,
        names: &Names<'_>,
        outline: &Outline<'_, '_>,
        call: Node<'_>,
        out: &mut Vec<Handing>,
    ) {
        let arguments = arguments_of(call);
        if !arguments
            .iter()
            .any(|argument| names.handed(*argument).is_some())
        {
            return;
        }
        let Some((function, skipped)) = called_function(call, self.source) else {
            return;
        };
        let arguments = arguments.get(skipped..).unwrap_or_default();
        let Some(&first) = arguments.first() else {
            return;
        };
        let callee = self.asserted_callee(function);
        let callee = callee.as_ref();
        if self.is_built_in(callee, call) || self.stands_in(call) {
            return;
        }
        let name = called_name(function, self.source).unwrap_or_default();
        let is_verb = HttpMethodHint::from_name(name).is_some();
        let states_a_method = first.kind() == "string"
            && HttpMethodHint::from_name(&string_content(first, self.source)).is_some();
        // `api.post('/events', options)` sends the options somewhere else.
        let states_a_url = is_verb
            || matches!(name, "fetch" | "sendBeacon")
            || self.looks_like_path(first)
            || names_a_url(first, self.source);
        let made = root_name(function).is_some_and(|root| {
            let root_text = text(root, self.source);
            match names.held(root_text) {
                Some(held) => held.sends,
                None => {
                    unwrap_typescript_value(function) == root && self.is_imported_to_send(root_text)
                }
            }
        });
        let is_an_instance = callee.is_some_and(|callee| self.is_an_instance(callee, call));
        let sends = self.sends(callee, call, function, || made);
        for (position, argument) in arguments.iter().enumerate() {
            let Some((handed, given)) = names.handed(*argument) else {
                continue;
            };
            let addressed = position == 0
                || (states_a_method && position == 1)
                || (!states_a_url && handed != Handed::Url);
            // `cache.get(key)` is written as `client.get(url)` is, so a verb
            // needs more than itself, unless it is given a description.
            let says_more = handed == Handed::Described
                || !is_verb
                || made
                || is_an_instance
                || object_named(callee) == Named::Sends;
            let sends = match name {
                // `xhr.open('GET', url)`, `xhr.open(method, url)`, and not
                // `window.open(url)`.
                "open" => handed == Handed::Url && position == 1,
                "sendBeacon" => position == 0,
                _ => sends && addressed && says_more,
            };
            if !sends && position > 0 && states_a_url && (is_verb || is_an_instance) {
                continue;
            }
            let (callee, made_by) = self.names_called(function);
            out.push(Handing {
                span: span_of(call, self.source),
                given: Some(given_by(outline, given, self.source)),
                position: index(position),
                sends,
                callee,
                made_by,
            });
        }
    }
}

impl Names<'_> {
    fn held(&self, name: &str) -> Option<Held> {
        let functions = self.open.iter().rev().take(MAX_FUNCTIONS);
        // The module's own names last, however deep the functions are.
        functions
            .chain(self.open.first())
            .find_map(|(_, names)| names.get(name).copied())
    }

    fn bind(&mut self, name: Node<'_>, held: Held) {
        let name = &self.source[name.byte_range()];
        if let Some((_, names)) = self.open.last_mut() {
            names.insert(name, held);
        }
    }

    /// Binds the parameters of the function at `at`; whether it has any.
    fn bind_parameters(&mut self, at: usize, function: Node<'_>) -> bool {
        let given = |parameters: u32| {
            Some(Given {
                function: at,
                parameters,
            })
        };
        if let Some(only) = function.child_by_field_name("parameter") {
            let held = Held {
                whole: given(1),
                ..Held::default()
            };
            self.bind_pattern(only, held);
            return true;
        }
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return false;
        };
        let mut cursor = parameters.walk();
        let patterns = parameters
            .named_children(&mut cursor)
            .filter_map(|parameter| {
                let pattern = parameter.child_by_field_name("pattern")?;
                // `this: Transport` is no parameter.
                (pattern.kind() != "this").then_some((parameter, pattern))
            });
        let mut any = false;
        for (position, (parameter, pattern)) in patterns.enumerate() {
            any = true;
            let bit = 1 << position.min(31);
            // Each argument from there on.
            let rest = pattern.kind() == "rest_pattern";
            let given = given(if rest { !(bit - 1) } else { bit });
            let declared = parameter
                .child_by_field_name("type")
                .and_then(|annotation| annotation.named_child(0))
                .map(|declared| text(declared, self.source));
            let held = match declared {
                Some("number" | "boolean" | "bigint") => Held::default(),
                // It has no `url`: it is one, if anything.
                Some("string") => Held {
                    url: given,
                    ..Held::default()
                },
                _ => Held {
                    whole: given,
                    ..Held::default()
                },
            };
            self.bind_pattern(pattern, held);
        }
        any
    }

    fn bind_declared(&mut self, declarator: Node<'_>) {
        let Some(pattern) = declarator.child_by_field_name("name") else {
            return;
        };
        let held = declarator
            .child_by_field_name("value")
            .map_or_else(Held::default, |value| self.value(value));
        self.bind_pattern(pattern, held);
    }

    /// What a name given `value` holds.
    fn value(&self, value: Node<'_>) -> Held {
        let handed = self.handed(value);
        let given = |url: bool| {
            handed
                .filter(|(handed, _)| (*handed == Handed::Url) == url)
                .map(|(_, given)| given)
        };
        Held {
            url: given(true),
            whole: given(false),
            sends: matches!(
                unwrap_awaited(value).kind(),
                "call_expression" | "new_expression"
            ) && called_name(value, self.source)
                .is_some_and(|name| named(name) == Named::Sends),
        }
    }

    /// Adds what an assignment gives a name, wherever it is bound:
    /// `target = options.url`, `config.url = options.url`.
    fn assign(&mut self, assignment: Node<'_>) {
        let (Some(left), Some(right)) = (
            assignment.child_by_field_name("left"),
            assignment.child_by_field_name("right"),
        ) else {
            return;
        };
        let mut given = self.value(right);
        given.sends = false;
        if given == Held::default() {
            return;
        }
        let name = match left.kind() {
            "identifier" => left,
            "member_expression" => {
                let (Some(object), Some(property)) = (
                    left.child_by_field_name("object"),
                    left.child_by_field_name("property"),
                ) else {
                    return;
                };
                if object.kind() != "identifier" || !URL_KEYS.contains(&text(property, self.source))
                {
                    return;
                }
                given = Held {
                    whole: join(given.url, given.whole),
                    ..Held::default()
                };
                object
            }
            _ => return,
        };
        let name = &self.source[name.byte_range()];
        let frame = self
            .open
            .iter_mut()
            .rev()
            .find_map(|(_, names)| names.get_mut(name));
        if let Some(held) = frame {
            held.url = join(held.url, given.url);
            held.whole = join(held.whole, given.whole);
        }
    }

    /// Binds what `pattern` takes from a value that holds `held`.
    fn bind_pattern(&mut self, pattern: Node<'_>, held: Held) {
        let mut stack = vec![(pattern, held)];
        while let Some((node, held)) = stack.pop() {
            // What a name taken out of a description holds.
            let part = |name: &str| Held {
                url: held.whole.filter(|_| URL_KEYS.contains(&name)),
                whole: None,
                sends: held.sends,
            };
            match node.kind() {
                "identifier" => {
                    let named_url = URL_KEYS.contains(&text(node, self.source));
                    let url = held.url.or(held.whole.filter(|_| named_url));
                    self.bind(node, Held { url, ..held });
                }
                "shorthand_property_identifier_pattern" => {
                    self.bind(node, part(text(node, self.source)));
                }
                "pair_pattern" => {
                    if let (Some(key), Some(value)) = (
                        node.child_by_field_name("key"),
                        node.child_by_field_name("value"),
                    ) {
                        stack.push((value, part(text(key, self.source))));
                    }
                }
                // `({ url = '/orders' })`.
                "object_assignment_pattern" | "assignment_pattern" => {
                    if let Some(left) = node.child_by_field_name("left") {
                        stack.push((left, held));
                    }
                }
                "object_pattern" | "rest_pattern" => {
                    let mut cursor = node.walk();
                    stack.extend(node.named_children(&mut cursor).map(|child| (child, held)));
                }
                "array_pattern" => {
                    let mut cursor = node.walk();
                    let element = Held {
                        sends: held.sends,
                        ..Held::default()
                    };
                    stack.extend(
                        node.named_children(&mut cursor)
                            .map(|child| (child, element)),
                    );
                }
                _ => {}
            }
        }
    }

    /// What an expression has of the description a function was given.
    fn handed(&self, node: Node<'_>) -> Option<(Handed, Given)> {
        let mut node = unwrap_awaited(node);
        if node.kind() == "spread_element" {
            // `request(...args)`.
            node = unwrap_awaited(node.named_child(0)?);
        }
        if node.kind() == "object" {
            return Some((Handed::Described, self.describes(node, 0)?));
        }
        if let Some(url) = self.reads_the_url(node, 0) {
            return Some((Handed::Url, url));
        }
        Some((Handed::Whole, self.has_it_all(node, 0)?))
    }

    /// Who gave the description an expression has all of: `options`,
    /// `merge(defaults, options)`, `options ?? {}`.
    fn has_it_all(&self, node: Node<'_>, depth: usize) -> Option<Given> {
        if depth > MAX_DEPTH {
            return None;
        }
        let node = unwrap_awaited(node);
        match node.kind() {
            "identifier" => self.held(text(node, self.source))?.whole,
            "object" => self.describes(node, depth + 1),
            "call_expression" | "new_expression" => {
                // What has it all as text is not a description.
                let as_text = root_name(node).is_some_and(|root| {
                    matches!(text(root, self.source), "JSON" | "String" | "console")
                });
                let mut arguments = arguments_of(node).into_iter().filter(|_| !as_text);
                arguments.find_map(|argument| self.has_it_all(argument, depth + 1))
            }
            "binary_expression" => ["left", "right"].iter().find_map(|side| {
                let operator = node.child_by_field_name("operator")?;
                matches!(operator.kind(), "??" | "||")
                    .then(|| self.has_it_all(node.child_by_field_name(side)?, depth + 1))?
            }),
            "ternary_expression" => ["consequence", "alternative"]
                .iter()
                .find_map(|side| self.has_it_all(node.child_by_field_name(side)?, depth + 1)),
            _ => None,
        }
    }

    /// Who gave the URL an object states, or the description it spreads, the
    /// last of which decides.
    fn describes(&self, object: Node<'_>, depth: usize) -> Option<Given> {
        let mut cursor = object.walk();
        let mut found = None;
        for member in object.named_children(&mut cursor) {
            match member.kind() {
                "pair" => {
                    let states_url = member.child_by_field_name("key").is_some_and(|key| {
                        URL_KEYS.contains(&text(key, self.source).trim_matches(['"', '\'']))
                    });
                    if states_url {
                        let value = member.child_by_field_name("value");
                        found = value.and_then(|value| self.reads_the_url(value, depth));
                    }
                }
                "shorthand_property_identifier" => {
                    let name = text(member, self.source);
                    if URL_KEYS.contains(&name) {
                        found = self.held(name).and_then(|held| held.url);
                    }
                }
                "spread_element" => {
                    let spread = member.named_child(0);
                    let whole = spread
                        .and_then(root_name)
                        .and_then(|root| self.held(text(root, self.source)))
                        .and_then(|held| held.whole);
                    found = join(found, whole);
                }
                _ => {}
            }
        }
        found
    }

    /// Who gave the URL an expression is made of: `options.url`,
    /// `` `${BASE}${url}` ``, `new URL(url, BASE)`, `url.replace(':id', id)`.
    fn reads_the_url(&self, node: Node<'_>, depth: usize) -> Option<Given> {
        if depth > MAX_DEPTH {
            return None;
        }
        let node = unwrap_awaited(node);
        let read = |node: Node<'_>| self.reads_the_url(node, depth + 1);
        match node.kind() {
            "identifier" => self.held(text(node, self.source))?.url,
            "member_expression" => {
                let root = self.held(text(root_name(node)?, self.source));
                let property = text(node.child_by_field_name("property")?, self.source);
                let whole = root
                    .and_then(|held| held.whole)
                    .filter(|_| URL_KEYS.contains(&property));
                // `new URL(url).href`.
                whole.or_else(|| read(node.child_by_field_name("object")?))
            }
            "template_string" => {
                let mut cursor = node.walk();
                let mut from = node.start_byte();
                let mut given = None;
                for part in node.named_children(&mut cursor) {
                    if part.kind() != "template_substitution" {
                        continue;
                    }
                    // `/log?page=${url}` is sent to `/log`.
                    if self.source[from..part.start_byte()].contains('?') {
                        break;
                    }
                    given = join(given, part.named_child(0).and_then(read));
                    from = part.end_byte();
                }
                given
            }
            "binary_expression" => {
                let left = node.child_by_field_name("left")?;
                let right = node.child_by_field_name("right");
                let right = right.filter(|_| !self.asks(left, 0));
                // A base may have been given as well, to the same function or
                // to the one that made it.
                join(read(left), right.and_then(read))
            }
            "ternary_expression" => ["consequence", "alternative"]
                .iter()
                .find_map(|side| read(node.child_by_field_name(side)?)),
            "call_expression" => {
                let callee = unwrap_typescript_value(callee_of(node)?);
                if text(callee, self.source) == "encodeURIComponent" {
                    return None;
                }
                let on = callee.child_by_field_name("object");
                on.and_then(read)
                    .or_else(|| arguments_of(node).into_iter().find_map(read))
            }
            "new_expression" => arguments_of(node).into_iter().find_map(read),
            _ => None,
        }
    }

    /// Whether an expression has text with the `?` that ends an address.
    fn asks(&self, node: Node<'_>, depth: usize) -> bool {
        match node.kind() {
            "string" | "template_string" => text(node, self.source).contains('?'),
            "binary_expression" if depth <= MAX_DEPTH => ["left", "right"].iter().any(|side| {
                node.child_by_field_name(side)
                    .is_some_and(|side| self.asks(side, depth + 1))
            }),
            _ => false,
        }
    }
}

/// The function that was given a value, and which of its parameters.
fn given_by(
    outline: &Outline<'_, '_>,
    given: Given,
    source: &Source<'_>,
) -> (crate::model::Span, u32) {
    (
        span_of(outline.nodes[given.function], source),
        given.parameters,
    )
}

/// Records the function at `at` under each name it can be called by.
fn name_function(
    outline: &Outline<'_, '_>,
    at: usize,
    takes: bool,
    source: &Source<'_>,
    out: &mut Vec<NamedFunction>,
) {
    let node = outline.nodes[at];
    let mut name = |name: &str, bound: bool| {
        if !name.is_empty() {
            out.push(NamedFunction {
                name: name.trim_matches(['"', '\'', '#']).to_owned(),
                span: span_of(node, source),
                bound,
                takes,
            });
        }
    };
    let kind = outline.kinds[at];
    if let Some(own) = node.child_by_field_name("name") {
        name(text(own, source), kind != "method_definition");
    }
    let mut holder = outline.parent(at);
    let mut passed = false;
    for _ in 0..MAX_HOLDERS {
        let node = outline.nodes[holder];
        let field = |field: &str| {
            node.child_by_field_name(field)
                .map(|named| text(named, source))
        };
        match outline.kinds[holder] {
            "arguments" | "call_expression" => passed = true,
            "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => {}
            // What a call is given, a variable may hold or not:
            // `useCallback(load)`, `useStore(select)`. See [`Made`].
            "variable_declarator" | "export_statement" if passed => return,
            "variable_declarator" => return name(field("name").unwrap_or_default(), true),
            "pair" => return name(field("key").unwrap_or_default(), false),
            "public_field_definition" => return name(field("name").unwrap_or_default(), false),
            "assignment_expression" => {
                let left = node.child_by_field_name("left");
                let left = left.and_then(|left| called_name(left, source));
                return name(left.unwrap_or_default(), false);
            }
            "export_statement" if has_default(node) => return name("default", true),
            _ => return,
        }
        if kind == "method_definition" {
            return;
        }
        holder = outline.parent(holder);
    }
}

fn has_default(export: Node<'_>) -> bool {
    crate::syntax::has_keyword_child(export, "default")
}

/// Records the names a declaration gives to what another expression holds, or
/// what a call gives.
fn made_by_declaring(declarator: Node<'_>, source: &Source<'_>, out: &mut Vec<Made>) {
    let (Some(pattern), Some(value)) = (
        declarator.child_by_field_name("name"),
        declarator.child_by_field_name("value"),
    ) else {
        return;
    };
    let Some(made) = made(value, source) else {
        return;
    };
    let mut add = |name: Node<'_>, member: Option<&str>| {
        out.push(Made {
            name: text(name, source).to_owned(),
            member: member.map(ToOwned::to_owned),
            ..made.clone()
        });
    };
    if pattern.kind() == "identifier" {
        return add(pattern, None);
    }
    let mut cursor = pattern.walk();
    for part in pattern.named_children(&mut cursor) {
        match part.kind() {
            "shorthand_property_identifier_pattern" => add(part, Some(text(part, source))),
            "pair_pattern" => {
                let key = part.child_by_field_name("key");
                let held = part.child_by_field_name("value");
                if let (Some(key), Some(held)) = (key, held.filter(|v| v.kind() == "identifier")) {
                    add(held, Some(text(key, source)));
                }
            }
            // `const [send] = useSender()`.
            "identifier" => add(part, None),
            _ => {}
        }
    }
}

/// Records what a module exports under another name: `export default load`,
/// `export { load as fetchOrders }`.
fn made_by_exporting(export: Node<'_>, source: &Source<'_>, out: &mut Vec<Made>) {
    if export.child_by_field_name("source").is_some() {
        return;
    }
    if let Some(made) = export
        .child_by_field_name("value")
        .and_then(|value| made(value, source))
    {
        out.push(Made {
            name: "default".to_owned(),
            ..made
        });
        return;
    }
    let mut cursor = export.walk();
    let clause = export
        .named_children(&mut cursor)
        .find(|child| child.kind() == "export_clause");
    let Some(clause) = clause else {
        return;
    };
    let mut cursor = clause.walk();
    for specifier in clause.named_children(&mut cursor) {
        let field = |name: &str| {
            specifier
                .child_by_field_name(name)
                .map(|node| text(node, source))
        };
        if let (Some(local), Some(alias)) = (field("name"), field("alias")) {
            out.push(Made {
                name: alias.to_owned(),
                member: None,
                called: false,
                from: vec![vec![local.to_owned()]],
                span: span_of(specifier, source),
            });
        }
    }
}

/// What `value` is made from, with no name yet; `None` for a value written
/// there, and for one with no name in it.
fn made(value: Node<'_>, source: &Source<'_>) -> Option<Made> {
    let value = unwrap_awaited(value);
    let function = callee_of(value).map(unwrap_typescript_value);
    let on = |property: &str| {
        function?
            .child_by_field_name("object")
            .filter(|_| called_name(value, source) == Some(property))
    };
    let is_call = matches!(value.kind(), "call_expression" | "new_expression");
    let (called, from) = if let Some(function) = on("bind") {
        // `api.send.bind(api)` is `api.send`.
        (false, vec![chain(function, source)?])
    } else if is_call {
        (true, names_in_call(value, source))
    } else {
        (false, vec![chain(value, source)?])
    };
    (!from.is_empty()).then(|| Made {
        name: String::new(),
        member: None,
        called,
        from,
        span: span_of(value, source),
    })
}

/// The function a call calls, or none for one without a name, and then the
/// names it is given: `withAuth` and `raw` for `withAuth(raw)`.
fn names_in_call(call: Node<'_>, source: &Source<'_>) -> Vec<Vec<String>> {
    let made = call.child_by_field_name("constructor");
    let callee = made.or_else(|| called_function(call, source).map(|(function, _)| function));
    let callee = callee.and_then(|callee| {
        chain(callee, source).or_else(|| Some(vec![text(root_name(callee)?, source).to_owned()]))
    });
    let given = arguments_of(call);
    let given = given
        .into_iter()
        .filter_map(|node| chain(unwrap_awaited(node), source));
    std::iter::once(callee.unwrap_or_default())
        .chain(given)
        .collect()
}

/// A name, or a property chain on one: `api.orders.load`.
pub(super) fn chain(node: Node<'_>, source: &Source<'_>) -> Option<Vec<String>> {
    let mut chain = Vec::new();
    let mut node = unwrap_typescript_value(node);
    while node.kind() == "member_expression" {
        let property = node.child_by_field_name("property")?;
        chain.push(text(property, source).to_owned());
        node = unwrap_typescript_value(node.child_by_field_name("object")?);
    }
    if !matches!(node.kind(), "identifier" | "this") {
        return None;
    }
    chain.push(text(node, source).to_owned());
    chain.reverse();
    Some(chain)
}

pub(super) fn arguments_of(call: Node<'_>) -> Vec<Node<'_>> {
    let Some(arguments) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .filter(|argument| argument.kind() != "comment")
        .collect()
}

fn index(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    node.utf8_text(source.as_bytes()).unwrap_or_default()
}

/// The value under parentheses, type assertions and `await`.
fn unwrap_awaited(node: Node<'_>) -> Node<'_> {
    let mut node = unwrap_typescript_value(node);
    while node.kind() == "await_expression" {
        let Some(inner) = node.named_child(0) else {
            break;
        };
        node = unwrap_typescript_value(inner);
    }
    node
}

/// Whether an argument is a name for some URL: `EVENTS_URL`, `paths.log`.
fn names_a_url(node: Node<'_>, source: &str) -> bool {
    matches!(node.kind(), "identifier" | "member_expression")
        && words(text(node, source)).iter().any(|word| {
            matches!(
                word.as_str(),
                "url" | "uri" | "path" | "paths" | "endpoint" | "endpoints"
            )
        })
}
