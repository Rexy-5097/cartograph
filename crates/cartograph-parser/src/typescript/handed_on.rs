//! What a function does with the request described to it (#300).
//!
//! `load({ url: '/orders' })` is a request when `load` sends what it is given,
//! and `load` may be anywhere in the project. So each file records which of its
//! calls are given the URL, or the whole description, that the function around
//! them was given itself, and whether the function called is known to send it;
//! the resolver puts them together.
//!
//! One pass over the outline, in source order, with the names each open
//! function binds. It asks no question of the syntax tree's scopes, which would
//! cost every file with a call in a function an index of its nodes (#252).

use std::collections::HashMap;

use tree_sitter::Node;

use super::outline::Outline;
use super::senders::{Named, called_name, named, object_named, root_name, words};
use super::{Walker, is_function_like, string_content, unwrap_typescript_value};
use crate::model::{HandedOn, HttpMethodHint};
use crate::syntax::{callee_of, span_of};

/// The names under which a description of a request states its URL.
const URL_KEYS: [&str; 2] = ["url", "endpoint"];

/// How many functions around a call are read for its names, and how far below
/// an argument a URL is looked for.
const MAX_FUNCTIONS: usize = 32;
const MAX_DEPTH: usize = 6;

/// What a name holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Held {
    /// The URL the function was given.
    url: bool,
    /// The description it was given, or an object that has what is in it.
    whole: bool,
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

impl Walker<'_> {
    /// Records the calls that hand on what the function around them is given.
    pub(super) fn index_handed_on(&mut self, outline: &Outline<'_, '_>) {
        let mut names = Names {
            source: self.source,
            open: vec![(outline.len(), HashMap::new())],
        };
        for (at, node) in outline.nodes.iter().enumerate() {
            while names.open.last().is_some_and(|(end, _)| *end <= at) {
                names.open.pop();
            }
            match outline.kinds[at] {
                kind if is_function_like(kind) => {
                    names.open.push((outline.range(at).end, HashMap::new()));
                    names.bind_parameters(*node);
                }
                "variable_declarator" => names.bind_declared(*node),
                "call_expression" => {
                    if let Some(sends) = self.hands_on(&names, *node) {
                        self.analysis.handed_on.push(HandedOn {
                            span: span_of(*node, self.source),
                            sends,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether `call` sends what it hands on; `None` when it hands on nothing.
    fn hands_on(&self, names: &Names<'_>, call: Node<'_>) -> Option<bool> {
        let function = callee_of(call)?;
        let arguments = call.child_by_field_name("arguments")?;
        let mut cursor = arguments.walk();
        let arguments: Vec<Node<'_>> = arguments
            .named_children(&mut cursor)
            .filter(|argument| argument.kind() != "comment")
            .collect();
        let first = *arguments.first()?;
        let handed: Vec<(usize, Handed)> = arguments
            .iter()
            .enumerate()
            .filter_map(|(index, argument)| Some((index, names.handed(*argument)?)))
            .collect();
        if handed.is_empty() {
            return None;
        }
        let callee = self.asserted_callee(function);
        let callee = callee.as_ref();
        let name = called_name(function, self.source).unwrap_or_default();
        let is_verb = HttpMethodHint::from_name(name).is_some();
        let method_first = first.kind() == "string"
            && HttpMethodHint::from_name(&string_content(first, self.source)).is_some();
        // `api.post('/events', options)` sends the options somewhere else.
        let states_a_url = is_verb
            || name == "fetch"
            || self.looks_like_path(first)
            || names_a_url(first, self.source);
        let (_, handed) = handed.into_iter().find(|(index, handed)| {
            *index == 0 || method_first || (!states_a_url && *handed != Handed::Url)
        })?;
        if self.is_built_in(callee, call) || self.stands_in(call) {
            return None;
        }
        if name == "open" {
            // `xhr.open('GET', options.url)`, not `window.open(options.url)`.
            return Some(method_first);
        }
        let made = root_name(function).is_some_and(|root| {
            let root_text = text(root, self.source);
            match names.held(root_text) {
                Some(held) => held.sends,
                None => {
                    unwrap_typescript_value(function) == root && self.is_imported_to_send(root_text)
                }
            }
        });
        // `cache.get(key)` is written as `client.get(url)` is, so a verb needs
        // more than itself, unless it is given a description.
        let says_more = handed == Handed::Described || !is_verb || made;
        Some(
            self.sends(callee, call, function, || made)
                && (says_more
                    || object_named(callee) == Named::Sends
                    || callee.is_some_and(|callee| self.is_an_instance(callee, call))),
        )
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

    fn bind_parameters(&mut self, function: Node<'_>) {
        let whole = Held {
            whole: true,
            ..Held::default()
        };
        if let Some(only) = function.child_by_field_name("parameter") {
            self.bind_pattern(only, whole);
        }
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return;
        };
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            // `(id: number)` is no description of a request.
            let primitive = parameter
                .child_by_field_name("type")
                .and_then(|annotation| annotation.named_child(0))
                .is_some_and(|declared| {
                    matches!(
                        text(declared, self.source),
                        "string" | "number" | "boolean" | "bigint"
                    )
                });
            if let Some(pattern) = parameter.child_by_field_name("pattern") {
                let held = if primitive { Held::default() } else { whole };
                self.bind_pattern(pattern, held);
            }
        }
    }

    fn bind_declared(&mut self, declarator: Node<'_>) {
        let (Some(pattern), Some(value)) = (
            declarator.child_by_field_name("name"),
            declarator.child_by_field_name("value"),
        ) else {
            return;
        };
        let handed = self.handed(value);
        self.bind_pattern(
            pattern,
            Held {
                url: handed == Some(Handed::Url),
                whole: matches!(handed, Some(Handed::Described | Handed::Whole)),
                sends: matches!(
                    unwrap_awaited(value).kind(),
                    "call_expression" | "new_expression"
                ) && called_name(value, self.source)
                    .is_some_and(|name| named(name) == Named::Sends),
            },
        );
    }

    /// Binds what `pattern` takes from a value that holds `held`.
    fn bind_pattern(&mut self, pattern: Node<'_>, held: Held) {
        let mut stack = vec![(pattern, held)];
        while let Some((node, held)) = stack.pop() {
            // What a name taken out of a description holds.
            let part = |name: &str| Held {
                url: held.whole && URL_KEYS.contains(&name),
                whole: false,
                sends: held.sends,
            };
            match node.kind() {
                "identifier" => {
                    let url =
                        held.url || (held.whole && URL_KEYS.contains(&text(node, self.source)));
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

    /// What an expression has of the description the function was given.
    fn handed(&self, node: Node<'_>) -> Option<Handed> {
        let node = unwrap_awaited(node);
        match node.kind() {
            "object" => self.describes(node).then_some(Handed::Described),
            "identifier" => {
                let held = self.held(text(node, self.source))?;
                if held.url {
                    Some(Handed::Url)
                } else {
                    held.whole.then_some(Handed::Whole)
                }
            }
            _ => self.reads_the_url(node, 0).then_some(Handed::Url),
        }
    }

    /// Whether an object states the URL the function was given, or spreads
    /// what may.
    fn describes(&self, object: Node<'_>) -> bool {
        let mut cursor = object.walk();
        object
            .named_children(&mut cursor)
            .any(|member| match member.kind() {
                "pair" => {
                    member.child_by_field_name("key").is_some_and(|key| {
                        URL_KEYS.contains(&text(key, self.source).trim_matches(['"', '\'']))
                    }) && member
                        .child_by_field_name("value")
                        .is_some_and(|value| self.reads_the_url(value, 0))
                }
                "shorthand_property_identifier" => {
                    let name = text(member, self.source);
                    URL_KEYS.contains(&name) && self.held(name).is_some_and(|held| held.url)
                }
                "spread_element" => member
                    .named_child(0)
                    .and_then(root_name)
                    .and_then(|root| self.held(text(root, self.source)))
                    .is_some_and(|held| held.whole),
                _ => false,
            })
    }

    /// Whether an expression is made of that URL: `options.url`,
    /// `` `${BASE}${url}` ``.
    fn reads_the_url(&self, node: Node<'_>, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let node = unwrap_awaited(node);
        match node.kind() {
            "identifier" => self
                .held(text(node, self.source))
                .is_some_and(|held| held.url),
            "member_expression" => {
                node.child_by_field_name("property")
                    .is_some_and(|property| URL_KEYS.contains(&text(property, self.source)))
                    && root_name(node)
                        .and_then(|root| self.held(text(root, self.source)))
                        .is_some_and(|held| held.whole)
            }
            "template_string"
            | "template_substitution"
            | "binary_expression"
            | "ternary_expression"
            | "call_expression"
            | "arguments" => {
                let mut cursor = node.walk();
                node.named_children(&mut cursor)
                    .any(|part| self.reads_the_url(part, depth + 1))
            }
            _ => false,
        }
    }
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
