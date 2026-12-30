//! Reading what a request's URL is made of (#343).
//!
//! A name is read where it is written. A `const` in scope there has one value,
//! so it is read as that, in the scope of its own declaration. Whatever else
//! may bind the name (a parameter, a `let`, a loop, a destructuring) can hold
//! more than one value and is not read. A name nothing hides is the module's,
//! and is left to the resolver, which also knows the imports.
//!
//! For the resolver, the module's own `const`s are read the same way, objects
//! of addresses included, and so are its functions, by [`super::url_helpers`].
//! What may change such an object is in [`super::url_changes`].

use tree_sitter::Node;

use super::outline::Outline;
use super::url_helpers::{declared_in, is_path};
use super::{
    Walker, has_keyword_child, is_plus_expression, request_location, string_content, unwrap_once,
    unwrap_typescript_value,
};
use crate::model::{Callee, RequestContext};
use crate::syntax::callee_of;
use crate::url_values::{NamedUrlValue, RequestUrl, Sealed, UrlEntry, UrlValue};

/// The most values read inside one another. It also ends two constants that
/// name each other.
const DEEPEST: usize = 16;

/// The most values read for one URL.
const MOST: usize = 256;

/// The most values read of one `const` of the module, which may hold every
/// address of a project.
const MOST_IN_A_CONSTANT: usize = 4_096;

/// Up to this many values, an object is kept whatever it holds.
const FEW: usize = 64;

/// One reading of a value.
pub(super) struct Reading<'t> {
    /// How much may still be read. Past it nothing is said of the value at all.
    pub(super) values: usize,
    /// Whether it is a `const` or a function of the module that is read: no
    /// scope is around it that could hide a name, and its object can be
    /// followed.
    of_the_module: bool,
    /// The functions whose result is being read, the innermost last.
    pub(super) functions: Vec<Node<'t>>,
}

impl Reading<'_> {
    fn take(&mut self) -> Option<()> {
        self.values = self.values.checked_sub(1)?;
        Some(())
    }

    /// Whether what is read is the module's own value, not what a function of
    /// it gives.
    fn is_of_the_module(&self) -> bool {
        self.of_the_module && self.functions.is_empty()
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
        let mut reading = Reading {
            values: MOST,
            of_the_module: false,
            functions: Vec::new(),
        };
        let value = self
            .url_value(url, 0, &mut reading)
            .filter(|value| !matches!(value, UrlValue::Unread(_) | UrlValue::Function(_)));
        if value.is_some() || sends_get {
            self.analysis.url_values.add(RequestUrl {
                span: request_location(call, self.source),
                value,
                sends_get,
            });
        }
    }

    /// The value of an expression; `None` when it is too large to read.
    pub(super) fn url_value<'t>(
        &self,
        node: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        reading.take()?;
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
            "template_string" => self.template_value(node, depth, reading),
            "binary_expression" if is_plus_expression(node, self.source) => {
                self.chain_value(node, depth, reading)
            }
            "ternary_expression" => self.choice_value(node, depth, reading),
            "identifier" => self.name_value(node, depth, reading),
            "member_expression" | "subscript_expression" => self.member_value(node, depth, reading),
            "object" if reading.is_of_the_module() => self.object_value(node, depth, reading),
            "call_expression" => match self.frozen(node) {
                Some(object) if reading.is_of_the_module() => {
                    self.url_value(object, depth + 1, reading)
                }
                _ => self.call_value(node, depth, reading),
            },
            "arrow_function"
            | "function_expression"
            | "function_declaration"
            | "method_definition" => self.function_value(node, depth, reading),
            _ => unread(),
        }
    }

    /// What a name holds where it is written.
    fn name_value<'t>(
        &self,
        node: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let name = self.text(node);
        let (binding, declared) = if reading.of_the_module {
            let Some((function, binding)) = self.binding_in(&reading.functions, &name) else {
                return Some(UrlValue::Name(name));
            };
            (binding, declared_in(function, binding))
        } else {
            let Some(binding) = self.scopes.shadowing_binding(&name, node, self.source) else {
                return Some(UrlValue::Name(name));
            };
            let declarator = self.scopes.parent(binding);
            // The cases of a `switch` share their names, but a `const` of one
            // has no value yet in another.
            let declaration = declarator
                .and_then(|declarator| self.scopes.parent(declarator))
                .filter(|declaration| {
                    self.scopes.parent(*declaration).is_some_and(|around| {
                        !matches!(around.kind(), "switch_case" | "switch_default")
                            || around.byte_range().contains(&node.start_byte())
                    })
                });
            (binding, declaration.zip(declarator))
        };
        let value = declared.and_then(|(declaration, declarator)| {
            self.constant_value(binding, declarator, declaration)
        });
        let Some(value) = value else {
            let function = reading.functions.last().copied();
            let parameter =
                function.and_then(|function| Some((function, self.parameter(function, binding)?)));
            return match parameter {
                Some((_, (position, None))) => Some(UrlValue::Argument(position)),
                Some((function, (position, Some(default)))) => {
                    let default = self.default_value(function, default, depth, reading)?;
                    Some(UrlValue::ArgumentOr {
                        position,
                        default: Box::new(default),
                    })
                }
                None => Some(UrlValue::Unread(name)),
            };
        };
        // It is read as part of the functions it is in.
        let inner = reading
            .functions
            .iter()
            .position(|function| !function.byte_range().contains(&value.start_byte()))
            .unwrap_or(reading.functions.len());
        let inner = reading.functions.split_off(inner);
        let read = self.url_value(value, depth + 1, reading);
        reading.functions.extend(inner);
        // What cannot be read is named as the URL names it.
        Some(match read? {
            UrlValue::Unread(_) => UrlValue::Unread(name),
            read => read,
        })
    }

    fn member_value<'t>(
        &self,
        member: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let written = self.text(member);
        // Neither what a call gives nor a new object is followed.
        let of = match member.child_by_field_name("object") {
            Some(object) if is_path(object) => self.url_value(object, depth + 1, reading)?,
            _ => return Some(UrlValue::Unread(written)),
        };
        // A property of a text, `url.length`, is no part of an address.
        let may_hold = matches!(of, UrlValue::Name(_) | UrlValue::Member { .. });
        Some(match self.member_key(member).filter(|_| may_hold) {
            Some(key) => UrlValue::Member {
                of: Box::new(of),
                key,
                written,
            },
            None => UrlValue::Unread(written),
        })
    }

    /// The member an expression names: `a.b`, `a["b"]`.
    pub(super) fn member_key(&self, member: Node<'_>) -> Option<String> {
        if let Some(property) = member.child_by_field_name("property") {
            return (property.kind() == "property_identifier").then(|| self.text(property));
        }
        let index = unwrap_typescript_value(member.child_by_field_name("index")?);
        (index.kind() == "string").then(|| string_content(index, self.source))
    }

    fn object_value<'t>(
        &self,
        object: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let mut entries = Vec::new();
        let mut cursor = object.walk();
        for entry in object.named_children(&mut cursor) {
            let property = |name: String, value| {
                // Assigning to it gives the object another prototype.
                if name == "__proto__" {
                    UrlEntry::Open
                } else {
                    UrlEntry::Property { name, value }
                }
            };
            let key = |field| {
                entry
                    .child_by_field_name(field)
                    .and_then(|key| self.property_name(key))
            };
            entries.push(match entry.kind() {
                "comment" => continue,
                "pair" => match (key("key"), entry.child_by_field_name("value")) {
                    (Some(name), Some(value)) => {
                        property(name, self.entry_value(value, depth + 1, reading)?)
                    }
                    _ => UrlEntry::Open,
                },
                "shorthand_property_identifier" => {
                    reading.take()?;
                    let name = self.text(entry);
                    property(name.clone(), UrlValue::Name(name))
                }
                "method_definition" => match key("name") {
                    Some(name) => property(name, self.entry_value(entry, depth + 1, reading)?),
                    None => UrlEntry::Open,
                },
                "spread_element" => match entry.named_child(0) {
                    Some(spread) => {
                        UrlEntry::Spread(self.entry_value(spread, depth + 1, reading)?)
                    }
                    None => UrlEntry::Open,
                },
                _ => UrlEntry::Open,
            });
        }
        Some(UrlValue::Object(entries))
    }

    /// The value of an entry. The code of one that is not read is not kept: an
    /// object may hold whole components.
    fn entry_value<'t>(
        &self,
        node: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        Some(match self.url_value(node, depth, reading)? {
            UrlValue::Unread(_) => UrlValue::Unread(String::new()),
            value => value,
        })
    }

    pub(super) fn property_name(&self, key: Node<'_>) -> Option<String> {
        match key.kind() {
            "property_identifier" | "number" => Some(self.text(key)),
            "string" => Some(string_content(key, self.source)),
            _ => None,
        }
    }

    /// The `{…}` of `Object.freeze({…})`.
    fn frozen<'t>(&self, call: Node<'t>) -> Option<Node<'t>> {
        let (object, method) = self.global_method(call)?;
        let arguments = call.child_by_field_name("arguments")?;
        (object == "Object" && method == "freeze")
            .then(|| arguments.named_child(0))
            .flatten()
            .filter(|frozen| frozen.kind() != "spread_element")
    }

    /// The object and the method of a call such as `Object.keys(…)`, unless
    /// the module has a name of its own for the object.
    pub(super) fn global_method(&self, call: Node<'_>) -> Option<(String, String)> {
        match self.callee_shape(callee_of(call)?)? {
            Callee::Member {
                mut object,
                property,
            } if object.len() == 1 => {
                let object = object.remove(0);
                (!self.module_names.contains(&object)).then_some((object, property))
            }
            _ => None,
        }
    }

    /// Records the module's `const`s an address may be read from, and what the
    /// file does to the objects they hold.
    pub(super) fn index_url_values(&mut self, root: Node<'_>, outline: &Outline<'_, '_>) {
        let mut named = Vec::new();
        let mut cursor = root.walk();
        for node in root.named_children(&mut cursor) {
            let declaration = node.child_by_field_name("declaration").unwrap_or(node);
            if declaration.kind() == "function_declaration" {
                let name = declaration.child_by_field_name("name");
                named.extend(name.and_then(|name| self.named_value(name, declaration)));
            }
            if declaration.kind() != "lexical_declaration"
                || !has_keyword_child(declaration, "const")
            {
                continue;
            }
            let mut inner = declaration.walk();
            for declarator in declaration.named_children(&mut inner) {
                let name = declarator
                    .child_by_field_name("name")
                    .filter(|name| name.kind() == "identifier");
                let value = declarator.child_by_field_name("value");
                let read = name
                    .zip(value)
                    .map(|(name, value)| self.named_value(name, value));
                named.extend(read.flatten());
            }
        }
        let changes = self.url_changes(root, &named, outline);
        self.analysis.url_values.named = named;
        self.analysis.url_values.changes = changes;
    }

    fn named_value(&self, name: Node<'_>, value: Node<'_>) -> Option<NamedUrlValue> {
        let mut reading = Reading {
            values: MOST_IN_A_CONSTANT,
            of_the_module: true,
            functions: Vec::new(),
        };
        let read = self.url_value(value, 0, &mut reading)?;
        // A table of translations is an object of texts too. What holds no
        // path is kept only when it is small.
        let is_kept = !matches!(read, UrlValue::Unread(_))
            && (MOST_IN_A_CONSTANT - reading.values <= FEW || may_hold_a_path(&read));
        is_kept.then(|| NamedUrlValue {
            name: self.text(name),
            value: read,
            sealed: self.sealed(value),
        })
    }

    fn sealed(&self, value: Node<'_>) -> Sealed {
        let mut node = value;
        loop {
            if node.kind() == "as_expression" && has_keyword_child(node, "const") {
                return Sealed::Whole;
            }
            let inner = unwrap_once(node);
            if inner == node {
                break;
            }
            node = inner;
        }
        match self.frozen(node) {
            Some(object) if node.kind() == "call_expression" => match self.sealed(object) {
                Sealed::Whole => Sealed::Whole,
                _ => Sealed::Outside,
            },
            _ => Sealed::No,
        }
    }

    /// What `binding` holds wherever it is read: what the `const` it is the name
    /// of is declared as, or the function it is the name of.
    fn constant_value<'t>(
        &self,
        binding: Node<'_>,
        declarator: Node<'t>,
        declaration: Node<'_>,
    ) -> Option<Node<'t>> {
        if declarator.child_by_field_name("name") != Some(binding) || declarator.has_error() {
            return None;
        }
        if declarator.kind() == "function_declaration" {
            return (!self.is_reassigned(&self.text(binding))).then_some(declarator);
        }
        let is_constant = declarator.kind() == "variable_declarator"
            && declaration.kind() == "lexical_declaration"
            && has_keyword_child(declaration, "const");
        is_constant
            .then(|| declarator.child_by_field_name("value"))
            .flatten()
    }

    fn template_value<'t>(
        &self,
        template: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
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
                        Some(expression) => self.url_value(expression, depth + 1, reading)?,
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
    fn chain_value<'t>(
        &self,
        chain: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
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
                reading.take()?;
                pending.extend(operands);
            } else {
                parts.push(self.url_value(node, depth + 1, reading)?);
            }
        }
        Some(joined(parts))
    }

    /// `q ? "?q=" + q : ""`, which is a query or nothing. No other choice is
    /// read: which outcome it has is not known here.
    fn choice_value<'t>(
        &self,
        choice: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let mut any_query = false;
        let mut only_queries = true;
        for branch in ["consequence", "alternative"] {
            let value = match choice.child_by_field_name(branch) {
                Some(branch) => self.url_value(branch, depth + 1, reading)?,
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
        UrlValue::Name(_)
        | UrlValue::Member { .. }
        | UrlValue::Object(_)
        | UrlValue::Function(_)
        | UrlValue::Argument(_)
        | UrlValue::ArgumentOr { .. }
        | UrlValue::Call { .. }
        | UrlValue::Unread(_) => false,
    }
}

/// Whether some text in a value is of a path, or may be in another file.
fn may_hold_a_path(value: &UrlValue) -> bool {
    match value {
        UrlValue::Text(text) => text.contains('/'),
        UrlValue::Joined(parts) => parts.iter().any(may_hold_a_path),
        UrlValue::Object(entries) => entries.iter().any(|entry| match entry {
            UrlEntry::Property { value, .. } | UrlEntry::Spread(value) => may_hold_a_path(value),
            UrlEntry::Open => false,
        }),
        UrlValue::Function(value) | UrlValue::ArgumentOr { default: value, .. } => {
            may_hold_a_path(value)
        }
        UrlValue::Name(_) | UrlValue::Member { .. } | UrlValue::Call { .. } => true,
        UrlValue::QueryOrNothing(_) | UrlValue::Argument(_) | UrlValue::Unread(_) => false,
    }
}
