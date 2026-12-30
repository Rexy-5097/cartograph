//! Reading what a request's URL is made of (#343).
//!
//! A name is read where it is written. A `const` in scope there has one value,
//! so it is read as that, in the scope of its own declaration. Whatever else
//! may bind the name (a parameter, a `let`, a loop, a destructuring) can hold
//! more than one value and is not read. A name nothing hides is the module's,
//! and is left to the resolver, which also knows the imports.

use tree_sitter::Node;

use super::{
    Walker, has_keyword_child, is_plus_expression, request_location, string_content,
    unwrap_typescript_value,
};
use crate::model::RequestContext;
use crate::url_values::{RequestUrl, UrlValue};

/// The most values read inside one another. It also ends two constants that
/// name each other.
const DEEPEST: usize = 16;

/// The most values read for one URL.
const MOST: usize = 64;

/// How much may still be read. Past it nothing is said of the URL at all.
struct Budget {
    values: usize,
}

impl Budget {
    fn take(&mut self) -> Option<()> {
        self.values = self.values.checked_sub(1)?;
        Some(())
    }
}

impl<'a> Walker<'a> {
    /// Records what the URL a request is given first is made of, and says
    /// whether it is a `fetch` of a string without a method.
    ///
    /// Of an argument that is not written as a string, only its value can show
    /// that it is one, and not a `Request` with a method of its own.
    pub(super) fn positional_url(
        &mut self,
        global_fetch: bool,
        arguments: &[Node<'_>],
        call: Node<'_>,
    ) -> Option<RequestContext> {
        let without_method = global_fetch
            && !call.has_error()
            && match arguments {
                [_] => true,
                [_, options] => self.plain_options_without_method(*options),
                _ => false,
            };
        let url = arguments.first()?;
        let is_string = matches!(url.kind(), "string" | "template_string");
        self.note_url_value(*url, call, without_method && !is_string);
        (without_method && is_string).then_some(RequestContext::FetchWithoutMethod)
    }

    /// Records what the URL of a request is made of, unless the call writes it
    /// as a plain string. `sends_get` is [`RequestUrl::sends_get`].
    pub(super) fn note_url_value(&mut self, url: Node<'_>, call: Node<'_>, sends_get: bool) {
        if url.kind() == "string" {
            return;
        }
        let mut budget = Budget { values: MOST };
        let value = self
            .url_value(url, 0, &mut budget)
            .filter(|value| !matches!(value, UrlValue::Unread(_)));
        if value.is_some() || sends_get {
            self.analysis.url_values.add(RequestUrl {
                span: request_location(call, self.source),
                value,
                sends_get,
            });
        }
    }

    /// The value of an expression; `None` when it is too large to read.
    fn url_value(&self, node: Node<'_>, depth: usize, budget: &mut Budget) -> Option<UrlValue> {
        budget.take()?;
        if depth > DEEPEST {
            return None;
        }
        let node = unwrap_typescript_value(node);
        let unread = || Some(UrlValue::Unread(self.text(node)));
        if node.has_error() {
            return unread();
        }
        match node.kind() {
            "string" => Some(UrlValue::Text(string_content(node, self.source))),
            "template_string" => self.template_value(node, depth, budget),
            "binary_expression" if is_plus_expression(node, self.source) => {
                self.chain_value(node, depth, budget)
            }
            "ternary_expression" => self.choice_value(node, depth, budget),
            "identifier" => {
                let name = self.text(node);
                let Some(binding) = self.scopes.shadowing_binding(&name, node, self.source) else {
                    return Some(UrlValue::Name(name));
                };
                let Some(value) = self.constant_value(binding) else {
                    return unread();
                };
                // What cannot be read is named as the URL names it.
                Some(match self.url_value(value, depth + 1, budget)? {
                    UrlValue::Unread(_) => UrlValue::Unread(name),
                    read => read,
                })
            }
            _ => unread(),
        }
    }

    /// What the `const` that `binding` is the name of is declared as.
    fn constant_value(&self, binding: Node<'_>) -> Option<Node<'a>> {
        let declarator = self.scopes.parent(binding)?;
        let declaration = self.scopes.parent(declarator)?;
        let is_constant = declarator.kind() == "variable_declarator"
            && declarator.child_by_field_name("name") == Some(binding)
            && declaration.kind() == "lexical_declaration"
            && has_keyword_child(declaration, "const")
            && !declarator.has_error();
        is_constant
            .then(|| declarator.child_by_field_name("value"))
            .flatten()
    }

    fn template_value(
        &self,
        template: Node<'_>,
        depth: usize,
        budget: &mut Budget,
    ) -> Option<UrlValue> {
        let mut parts: Vec<UrlValue> = Vec::new();
        let mut cursor = template.walk();
        for child in template.children(&mut cursor) {
            match child.kind() {
                "string_fragment" | "escape_sequence" => {
                    let text = self.text(child);
                    if let Some(UrlValue::Text(before)) = parts.last_mut() {
                        before.push_str(&text);
                    } else {
                        parts.push(UrlValue::Text(text));
                    }
                }
                "template_substitution" => {
                    let mut inside = child.walk();
                    let expression = child
                        .named_children(&mut inside)
                        .find(|part| part.kind() != "comment");
                    parts.push(match expression {
                        Some(expression) => self.url_value(expression, depth + 1, budget)?,
                        None => UrlValue::Unread(self.text(child)),
                    });
                }
                _ => {}
            }
        }
        Some(joined(parts))
    }

    /// The operands of a `+` chain, one after another. An operand that is not
    /// read is one unknown piece, as a substitution of a template is.
    ///
    /// Not every `+` joins text: `(page + 1)` adds. Its two pieces then stand
    /// side by side in one segment, which is as unknown as one piece would be.
    fn chain_value(&self, chain: Node<'_>, depth: usize, budget: &mut Budget) -> Option<UrlValue> {
        // A chain nests as deeply as it is long, so it is not read by
        // recursion.
        let mut parts = Vec::new();
        let mut pending = vec![chain];
        while let Some(node) = pending.pop() {
            let node = unwrap_typescript_value(node);
            let operands = is_plus_expression(node, self.source)
                .then(|| {
                    let left = node.child_by_field_name("left")?;
                    Some([node.child_by_field_name("right")?, left])
                })
                .flatten();
            if let Some(operands) = operands {
                budget.take()?;
                pending.extend(operands);
            } else {
                parts.push(self.url_value(node, depth + 1, budget)?);
            }
        }
        Some(joined(parts))
    }

    /// `q ? "?q=" + q : ""`, which is a query or nothing. No other choice is
    /// read: which outcome it has is not known here.
    fn choice_value(
        &self,
        choice: Node<'_>,
        depth: usize,
        budget: &mut Budget,
    ) -> Option<UrlValue> {
        let mut any_query = false;
        let mut only_queries = true;
        for branch in ["consequence", "alternative"] {
            let value = match choice.child_by_field_name(branch) {
                Some(branch) => self.url_value(branch, depth + 1, budget)?,
                None => UrlValue::Unread(String::new()),
            };
            if starts_a_query(&value) {
                any_query = true;
            } else if value != UrlValue::Text(String::new()) {
                only_queries = false;
            }
        }
        let written = self.text(choice);
        Some(if any_query && only_queries {
            UrlValue::QueryOrNothing(written)
        } else {
            UrlValue::Unread(written)
        })
    }
}

/// Values one after another, as one: an empty template is the empty text.
fn joined(mut parts: Vec<UrlValue>) -> UrlValue {
    match parts.len() {
        0 => UrlValue::Text(String::new()),
        1 => parts.remove(0),
        _ => UrlValue::Joined(parts),
    }
}

/// Whether a value ends the path before it, if it is anything.
fn starts_a_query(value: &UrlValue) -> bool {
    match value {
        UrlValue::Text(text) => text.starts_with(['?', '#']),
        UrlValue::Joined(parts) => parts.first().is_some_and(starts_a_query),
        UrlValue::QueryOrNothing(_) => true,
        UrlValue::Name(_) | UrlValue::Unread(_) => false,
    }
}
