//! Reads what a router prefix may be made of (#328): [`crate::settings`].

use std::collections::HashMap;

use tree_sitter::Node;

use super::{
    Walker, first_name, is_plus_operator, push_content, target_names, unwrap_python_value,
};
use crate::model::{NameBinding, Span};
use crate::settings::{
    AttributeWrite, EnvironmentRead, FieldDefault, ObjectCall, ReadRoot, SettingClass,
    SettingField, StatedValue, TextExpression, TextPart, ValueRead,
};
use crate::syntax::{has_keyword_child, span_of};

/// The methods that run whenever an object is made.
const MAKE_THE_OBJECT: [&str; 3] = ["__init__", "__post_init__", "model_post_init"];

/// An attribute that is set, before it is known whether what it is set on is a
/// local of the function around it.
pub(super) struct PendingWrite<'a> {
    write: AttributeWrite,
    /// The functions around it, innermost first.
    functions: Vec<Node<'a>>,
}

/// What a call is given, comments left out.
fn given(arguments: Option<Node<'_>>) -> Vec<Node<'_>> {
    let Some(arguments) = arguments else {
        return Vec::new();
    };
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .filter(|argument| argument.kind() != "comment")
        .collect()
}

fn part<'t>(node: Node<'t>, field: &str) -> Option<Node<'t>> {
    node.child_by_field_name(field)
}

/// Whether an expression is the object a method is called on, or its class.
fn is_itself(written: &str) -> bool {
    matches!(written, "self" | "cls" | "self.__class__" | "type(self)")
}

fn push_new(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|known| known == name) {
        names.push(name.to_owned());
    }
}

/// Every identifier under `node`, and the names it gives keywords and strings
/// when `spelled` is wanted.
fn words<'s>(node: Node<'_>, source: &'s str, spelled: bool) -> Vec<&'s str> {
    let mut found = Vec::new();
    let mut left = vec![node];
    while let Some(node) = left.pop() {
        let text = source.get(node.byte_range()).unwrap_or_default();
        match node.kind() {
            "identifier" if !spelled => found.push(text),
            "string_content" if spelled => found.push(text),
            "keyword_argument" if spelled => {
                found.extend(part(node, "name").and_then(|name| source.get(name.byte_range())));
                left.extend(part(node, "value"));
                continue;
            }
            _ => {}
        }
        let mut cursor = node.walk();
        left.extend(node.named_children(&mut cursor));
    }
    found
}

impl<'a> Walker<'a, '_> {
    /// The text `node` gives, as far as its parts can be told.
    ///
    /// With a stack of its own: a `+` chain nests as deeply as it is long.
    pub(super) fn text_expression(&self, node: Node<'_>) -> TextExpression {
        let mut parts = Vec::new();
        let mut waiting = vec![node];
        while let Some(node) = waiting.pop() {
            let node = unwrap_python_value(node);
            if is_plus_operator(node, self.source) {
                if let (Some(left), Some(right)) = (part(node, "left"), part(node, "right")) {
                    waiting.push(right);
                    waiting.push(left);
                    continue;
                }
            }
            match node.kind() {
                "string" => self.read_string(node, &mut parts),
                "concatenated_string" => {
                    let mut cursor = node.walk();
                    for piece in node.named_children(&mut cursor) {
                        if piece.kind() == "string" {
                            self.read_string(piece, &mut parts);
                        }
                    }
                }
                _ => parts.push(self.text_part(node, false)),
            }
        }
        TextExpression { parts }
    }

    /// The parts of one string: what is written, and what an f-string puts in.
    fn read_string(&self, string: Node<'_>, parts: &mut Vec<TextPart>) {
        let mut cursor = string.walk();
        let mut text = String::new();
        for child in string.children(&mut cursor) {
            match child.kind() {
                "string_content" => push_content(child, self.source, &mut text),
                "escape_sequence" => text.push_str(self.slice(child)),
                "interpolation" => {
                    parts.push(TextPart::Text(std::mem::take(&mut text)));
                    let value = Self::formatted_value(child).map(unwrap_python_value);
                    let read = value.map(|value| self.text_part(value, true));
                    parts.push(read.unwrap_or(TextPart::Unread));
                }
                _ => {}
            }
        }
        parts.push(TextPart::Text(text));
    }

    /// What `{value}` puts in. `None` for `{value!r}`, `{value:>8}` and
    /// `{value=}`, which change the text.
    fn formatted_value(put_in: Node<'_>) -> Option<Node<'_>> {
        let mut cursor = put_in.walk();
        let named: Vec<_> = put_in.named_children(&mut cursor).collect();
        match named.as_slice() {
            [value] if put_in.child_count() == 3 => Some(*value),
            _ => None,
        }
    }

    fn text_part(&self, node: Node<'_>, formatted: bool) -> TextPart {
        if let Some(read) = self.environment_read(node) {
            return TextPart::Environment(read);
        }
        self.value_read(node, formatted)
            .map_or(TextPart::Unread, TextPart::Read)
    }

    /// `settings.api.v1` or `get_settings().api`. `None` for anything else, and
    /// for a name that a `lambda` or a comprehension around it binds.
    fn value_read(&self, node: Node<'_>, formatted: bool) -> Option<ValueRead> {
        let mut attributes = Vec::new();
        let mut node = unwrap_python_value(node);
        while node.kind() == "attribute" {
            attributes.push(self.text(part(node, "attribute")?));
            node = unwrap_python_value(part(node, "object")?);
        }
        attributes.reverse();
        let root = match node.kind() {
            "identifier" => ReadRoot::Name(self.text(node)),
            "call" if given(part(node, "arguments")).is_empty() => {
                ReadRoot::Call(self.dotted(part(node, "function")?)?)
            }
            _ => return None,
        };
        let name = match &root {
            ReadRoot::Name(name) | ReadRoot::Call(name) => first_name(name),
        };
        if self.expression_binding(name, node.start_byte()).is_some() {
            return None;
        }
        Some(ValueRead {
            root,
            attributes,
            formatted,
        })
    }

    /// `os.getenv("X", "/api")`, `os.environ.get("X", default="/api")` and
    /// `os.getenv("X") or "/api"`.
    fn environment_read(&self, node: Node<'_>) -> Option<EnvironmentRead> {
        if node.kind() == "boolean_operator" {
            let operator = part(node, "operator").map(|operator| self.slice(operator));
            let (left, right) = (part(node, "left")?, part(node, "right")?);
            // Of a chain of them only the first two are such a read.
            let left = unwrap_python_value(left);
            let read = (left.kind() == "call").then(|| self.environment_read(left))??;
            let otherwise = self.plain_text(unwrap_python_value(right));
            return (operator == Some("or") && read.default.is_none() && otherwise.is_some())
                .then_some(EnvironmentRead {
                    default: otherwise,
                    ..read
                });
        }
        if node.kind() != "call" {
            return None;
        }
        let function = self.dotted(part(node, "function")?)?;
        let last = function.rsplit('.').next().unwrap_or(&function);
        if last != "getenv" && !(last == "get" && function.ends_with("environ.get")) {
            return None;
        }
        let arguments = given(part(node, "arguments"));
        let (variable, otherwise) = match arguments.as_slice() {
            [variable] => (*variable, None),
            [variable, otherwise] if otherwise.kind() == "keyword_argument" => {
                let keyword = part(*otherwise, "name").map(|name| self.slice(name));
                if keyword != Some("default") {
                    return None;
                }
                (*variable, part(*otherwise, "value"))
            }
            [variable, otherwise] => (*variable, Some(*otherwise)),
            _ => return None,
        };
        let default = match otherwise.map(unwrap_python_value) {
            None => None,
            Some(nothing) if nothing.kind() == "none" => None,
            // A default that is no plain text makes the whole unreadable.
            Some(text) => Some(self.plain_text(text)?),
        };
        Some(EnvironmentRead {
            function,
            variable: self.plain_text(variable)?,
            default,
        })
    }

    /// The text of a string literal with nothing put in.
    fn plain_text(&self, node: Node<'_>) -> Option<String> {
        if !matches!(node.kind(), "string" | "concatenated_string") {
            return None;
        }
        let mut text = String::new();
        for piece in self.text_expression(node).parts {
            let TextPart::Text(piece) = piece else {
                return None;
            };
            text.push_str(&piece);
        }
        Some(text)
    }

    /// What `node` gives a name. `None` when nothing of it is read.
    fn stated_value(&self, node: Node<'_>) -> Option<StatedValue> {
        let node = unwrap_python_value(node);
        if node.kind() == "call" && self.environment_read(node).is_none() {
            return self.object_call(node).map(StatedValue::Object);
        }
        let text = self.text_expression(node);
        let is_read = !text.parts.contains(&TextPart::Unread);
        is_read.then_some(StatedValue::Text(text))
    }

    fn object_call(&self, call: Node<'_>) -> Option<ObjectCall> {
        let mut object = ObjectCall {
            callee: self.dotted(part(call, "function")?)?,
            keywords: Vec::new(),
            others: false,
            line: span_of(call, self.source).start_line,
        };
        for argument in given(part(call, "arguments")) {
            let named = part(argument, "name").zip(part(argument, "value"));
            match named.filter(|_| argument.kind() == "keyword_argument") {
                Some((name, value)) => {
                    // Not into another call: they nest as deeply as one likes.
                    let value = unwrap_python_value(value);
                    let is_text = value.kind() != "call" || self.environment_read(value).is_some();
                    let text = match is_text.then(|| self.stated_value(value)).flatten() {
                        Some(StatedValue::Text(text)) => Some(text),
                        _ => None,
                    };
                    object.keywords.push((self.text(name), text));
                }
                None => object.others = true,
            }
        }
        Some(object)
    }

    /// Keeps what a module-level name is given, unless that is a plain literal.
    /// Adjacent literals are no string fact and are kept.
    pub(super) fn keep_stated_value(&mut self, name: Node<'_>, value: Node<'_>) {
        let is_one = unwrap_python_value(value).kind() == "string";
        let is_text = |part: &TextPart| is_one && matches!(part, TextPart::Text(_));
        let stated = self.stated_value(value).filter(|value| match value {
            StatedValue::Text(text) => !text.parts.iter().all(is_text),
            StatedValue::Object(_) => true,
        });
        if let Some(stated) = stated {
            let at = span_of(name, self.source);
            self.analysis.setting_facts.assigned.push((at, stated));
        }
    }

    /// Notes a `return` of a function of the module that takes nothing.
    pub(super) fn note_settings_returned(&mut self, statement: Node<'a>) {
        let definition = self.frames.last().and_then(|frame| frame.definition);
        let Some(function) = definition.map(|index| self.frames[index].node) else {
            return;
        };
        let takes_nothing = function.kind() == "function_definition"
            && !has_keyword_child(function, "async")
            && self.scope.len() == 1
            && given(part(function, "parameters")).is_empty();
        if takes_nothing {
            self.module_returns.push((function, statement));
        }
    }

    // ── What is set ──────────────────────────────────────────────────

    /// Notes the attributes that the target of an assignment, a `for`, a `with`
    /// or a `del` sets.
    pub(super) fn note_attributes_set(&mut self, target: Option<Node<'a>>) {
        let mut left: Vec<Node<'a>> = target.into_iter().collect();
        while let Some(node) = left.pop() {
            match node.kind() {
                "attribute" => {
                    if let Some((object, name)) = part(node, "object").zip(part(node, "attribute"))
                    {
                        let name = self.text(name);
                        self.note_write(object, Some(name), node);
                    }
                }
                "pattern_list" | "tuple_pattern" | "list_pattern" | "tuple" | "list"
                | "expression_list" | "as_pattern_target" => {
                    let mut cursor = node.walk();
                    left.extend(node.named_children(&mut cursor));
                }
                // `self.__dict__["API"] = "/v2"`.
                "subscript" => {
                    self.note_environment_set(part(node, "value"), part(node, "subscript"), node);
                    let of = part(node, "value").filter(|of| of.kind() == "attribute");
                    if let Some((object, name)) =
                        of.and_then(|of| part(of, "object").zip(part(of, "attribute")))
                    {
                        if self.slice(name) == "__dict__" {
                            self.note_write(object, None, node);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Notes that `os.environ`, when `environment` is that, is given the variable
    /// `name`.
    fn note_environment_set(
        &mut self,
        environment: Option<Node<'_>>,
        name: Option<Node<'_>>,
        at: Node<'_>,
    ) {
        let written = environment.map(|node| self.slice(node)).unwrap_or_default();
        if !matches!(written.rsplit('.').next(), Some("environ")) {
            return;
        }
        if let Some(variable) = name.and_then(|name| self.plain_text(unwrap_python_value(name))) {
            let at = span_of(at, self.source);
            let facts = &mut self.analysis.setting_facts;
            facts.environment_writes.push((variable, at));
        }
    }

    /// Notes `setattr(settings, "API", value)`, and the like of `object`, and
    /// `os.environ.setdefault("API", value)`.
    pub(super) fn note_setattr(&mut self, call: Node<'a>) {
        let Some(function) = part(call, "function") else {
            return;
        };
        let written = self.slice(function);
        if written.ends_with("environ.setdefault") {
            let variable = given(part(call, "arguments")).first().copied();
            self.note_environment_set(part(function, "object"), variable, call);
            return;
        }
        if !matches!(written, "setattr" | "delattr") && !written.ends_with(".__setattr__") {
            return;
        }
        let arguments = given(part(call, "arguments"));
        let (object, name) = match arguments.as_slice() {
            // `super().__setattr__(name, value)`.
            [name, _] if written.starts_with("super()") => {
                let text = self.plain_text(*name);
                self.note_write_to_itself(text);
                return;
            }
            // `settings.__setattr__("API", value)`: what it is called on.
            [name, _] if function.kind() == "attribute" => {
                let Some(object) = part(function, "object") else {
                    return;
                };
                (object, *name)
            }
            [object, name, ..] => (*object, *name),
            _ => return,
        };
        let name = self.plain_text(name);
        self.note_write(object, name, call);
    }

    fn note_write(&mut self, object: Node<'a>, attribute: Option<String>, at: Node<'a>) {
        if is_itself(self.slice(object)) && self.note_write_to_itself(attribute.clone()) {
            return;
        }
        let is_function = |node: &Node<'_>| node.kind() == "function_definition";
        let around = self.frames.iter().rev().map(|frame| frame.node);
        let functions = around.filter(is_function).collect();
        let object = self
            .value_read(object, false)
            .filter(|read| !matches!(&read.root, ReadRoot::Name(name) if is_itself(name)));
        // `setattr(row, key, value)` in a loop: no telling, and everywhere.
        if object.is_none() && attribute.is_none() {
            return;
        }
        self.pending_writes.push(PendingWrite {
            write: AttributeWrite {
                object,
                attribute,
                span: span_of(at, self.source),
            },
            functions,
        });
    }

    /// Whether the class around the node being visited is known, and takes note
    /// that a method of it sets `attribute`, or one that is not named.
    fn note_write_to_itself(&mut self, attribute: Option<String>) -> bool {
        let around = self.frames.iter().rev().map(|frame| frame.node);
        let Some(class) = around
            .filter(|node| node.kind() == "class_definition")
            .map(|class| span_of(class, self.source))
            .next()
        else {
            return false;
        };
        let classes = &mut self.analysis.setting_facts.classes;
        let Some(class) = classes.iter_mut().rev().find(|known| known.span == class) else {
            return false;
        };
        match attribute {
            Some(attribute) => push_new(&mut class.changed, &attribute),
            None => class.changes_any = true,
        }
        true
    }

    // ── Classes ──────────────────────────────────────────────────────

    /// Keeps what the body of `class` says of its attributes.
    pub(super) fn keep_setting_class(&mut self, class: Node<'_>) {
        let mut found = SettingClass {
            span: span_of(class, self.source),
            fields: Vec::new(),
            others: Vec::new(),
            changed: Vec::new(),
            changes_any: false,
        };
        let body = part(class, "body");
        let mut cursor = class.walk();
        let statements = body.into_iter().flat_map(|body| {
            let statements: Vec<_> = body.named_children(&mut cursor).collect();
            statements
        });
        for statement in statements {
            self.read_class_statement(statement, &mut found);
        }
        self.analysis.setting_facts.classes.push(found);
    }

    fn read_class_statement(&self, statement: Node<'_>, class: &mut SettingClass) {
        let only = statement.named_child(0);
        match (statement.kind(), only.map(|only| only.kind())) {
            ("comment" | "pass_statement", _)
            | (
                "expression_statement",
                Some("string" | "ellipsis" | "concatenated_string" | "call"),
            ) => {}
            ("expression_statement", Some("assignment")) => {
                if let Some(assignment) = only {
                    self.read_field(assignment, class);
                }
            }
            ("function_definition", _) => self.read_method(statement, &[], class),
            ("decorated_definition", _) => {
                let mut cursor = statement.walk();
                let decorators: Vec<_> = statement
                    .named_children(&mut cursor)
                    .filter(|child| child.kind() == "decorator")
                    .collect();
                if let Some(definition) = part(statement, "definition") {
                    self.read_method(definition, &decorators, class);
                }
            }
            ("class_definition", _) => {
                if let Some(name) = part(statement, "name") {
                    push_new(&mut class.others, self.slice(name));
                }
            }
            // Whatever else is named may be bound there.
            _ => {
                for word in words(statement, self.source, false) {
                    push_new(&mut class.others, word);
                }
            }
        }
    }

    fn read_field(&self, assignment: Node<'_>, class: &mut SettingClass) {
        let Some(left) = part(assignment, "left") else {
            return;
        };
        let mut right = part(assignment, "right");
        if left.kind() != "identifier" {
            for name in target_names(left) {
                push_new(&mut class.others, self.slice(name));
            }
            return;
        }
        // `V1 = LATEST = "/v1"` binds both.
        while let Some(next) = right.filter(|right| right.kind() == "assignment") {
            for name in part(next, "left").into_iter().flat_map(target_names) {
                push_new(&mut class.others, self.slice(name));
            }
            right = part(next, "right");
        }
        let name = self.slice(left);
        if class.fields.iter().any(|field| field.name == name) {
            push_new(&mut class.others, name);
            return;
        }
        let annotation = part(assignment, "type");
        let is_plain = annotation.is_none_or(|written| self.is_plain_type(written));
        let mut field = SettingField {
            name: name.to_owned(),
            line: span_of(left, self.source).start_line,
            default: FieldDefault::Absent,
            is_converted: !is_plain,
            has_alias: false,
        };
        if let Some(value) = right.map(unwrap_python_value) {
            match value.kind() {
                "none" | "ellipsis" => {}
                "call" if self.is_a_field(value) => self.read_field_call(value, &mut field),
                _ => field.default = self.field_default(value),
            }
        }
        // `api: ApiSettings = ApiSettings()`: the class is not one that converts.
        let is_named = annotation.is_some_and(|written| {
            let mut letters = self.slice(written).chars();
            letters.all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
        });
        if is_named && matches!(field.default, FieldDefault::Stated(StatedValue::Object(_))) {
            field.is_converted = false;
        }
        class.fields.push(field);
    }

    fn field_default(&self, value: Node<'_>) -> FieldDefault {
        match self.stated_value(value) {
            Some(stated) => FieldDefault::Stated(stated),
            None => FieldDefault::Unread,
        }
    }

    /// Whether `call` is pydantic's `Field(…)` or the `field(…)` of
    /// `dataclasses`.
    fn is_a_field(&self, call: Node<'_>) -> bool {
        part(call, "function")
            .and_then(|function| self.library_class(function))
            .is_some_and(|(library, name)| {
                matches!(
                    (library, name.as_str()),
                    ("pydantic" | "sqlmodel", "Field") | ("dataclasses", "field")
                )
            })
    }

    /// `Field("/api", alias="API")`, `Field(default="/api")`,
    /// `Field(default_factory=ApiSettings)`.
    fn read_field_call(&self, call: Node<'_>, field: &mut SettingField) {
        for (at, argument) in given(part(call, "arguments")).into_iter().enumerate() {
            let keyword = part(argument, "name").map(|name| self.slice(name));
            let value = match argument.kind() {
                "keyword_argument" => part(argument, "value"),
                "list_splat" | "dictionary_splat" => {
                    field.default = FieldDefault::Unread;
                    return;
                }
                _ => Some(argument),
            };
            let Some(value) = value.map(unwrap_python_value) else {
                continue;
            };
            match keyword.filter(|_| argument.kind() == "keyword_argument") {
                None if at > 0 => {}
                None | Some("default") => {
                    if !matches!(value.kind(), "none" | "ellipsis") {
                        field.default = self.field_default(value);
                    }
                }
                Some("default_factory") => {
                    let made = self.dotted(value).map(|callee| ObjectCall {
                        callee,
                        keywords: Vec::new(),
                        others: false,
                        line: span_of(value, self.source).start_line,
                    });
                    field.default = made.map_or(FieldDefault::Unread, |made| {
                        FieldDefault::Stated(StatedValue::Object(made))
                    });
                }
                Some("alias" | "validation_alias") => field.has_alias = true,
                Some(_) => {}
            }
        }
    }

    /// Whether an annotation leaves what the field is given as it is: `str`,
    /// `Optional[str]`, `Literal["/a"]`, `Final`, `Annotated[str, Field(…)]`
    /// where the `Field` gives neither a default nor an alias.
    fn is_plain_type(&self, annotation: Node<'_>) -> bool {
        let written = self.slice(annotation);
        let written: String = written
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
            .collect();
        let written = written
            .replace("typing.", "")
            .replace("typing_extensions.", "");
        if let Some(inner) = written
            .strip_prefix("Annotated[")
            .and_then(|inner| inner.strip_suffix(']'))
        {
            let states = ["default", "alias"];
            return inner.strip_prefix("str,Field(").is_some_and(|field| {
                let keywords = field.strip_suffix(')').unwrap_or_default();
                keywords
                    .split(',')
                    .next()
                    .is_some_and(|first| first.contains('='))
                    && !field.contains("),")
                    && !states.iter().any(|word| keywords.contains(word))
            });
        }
        let inner = ["Final[", "ClassVar[", "Optional["]
            .iter()
            .find_map(|outer| written.strip_prefix(outer)?.strip_suffix(']'))
            .unwrap_or(&written);
        let inner = inner
            .strip_suffix("|None")
            .or_else(|| inner.strip_prefix("None|"))
            .unwrap_or(inner);
        inner.starts_with("Literal[") || matches!(inner, "str" | "Final" | "ClassVar")
    }

    /// What a method of a class says of the values its attributes have: its own
    /// name, and what it may change.
    fn read_method(&self, method: Node<'_>, decorators: &[Node<'_>], class: &mut SettingClass) {
        let Some(name) = part(method, "name") else {
            return;
        };
        let name = self.slice(name);
        push_new(&mut class.others, name);
        let mut spells = MAKE_THE_OBJECT.contains(&name);
        for decorator in decorators {
            let Some(call) = decorator.named_child(0) else {
                continue;
            };
            let callee = part(call, "function").unwrap_or(call);
            let last = self.slice(callee).rsplit('.').next().unwrap_or_default();
            match last {
                "field_validator" | "validator" => {
                    for field in given(part(call, "arguments")) {
                        if field.kind() == "keyword_argument" {
                            continue;
                        }
                        match self.plain_text(field).filter(|field| field != "*") {
                            Some(field) => push_new(&mut class.changed, &field),
                            None => class.changes_any = true,
                        }
                    }
                }
                "model_validator" | "root_validator" => spells = true,
                _ => {}
            }
        }
        // `values["API"] = "/v2"`, `super().__init__(API="/v2")`: a field that is
        // named there may be changed, and what is only read or logged with it is
        // not told apart.
        if let Some(body) = part(method, "body").filter(|_| spells) {
            for word in words(body, self.source, true) {
                push_new(&mut class.changed, word);
            }
        }
    }

    // ── What needs the whole file ────────────────────────────────────

    /// Keeps what functions return and what is set, now that every local of
    /// every function is known.
    pub(super) fn keep_setting_facts(&mut self) {
        let returns = std::mem::take(&mut self.module_returns);
        let writes = std::mem::take(&mut self.pending_writes);
        let locals = Locals::of(&self.analysis.name_bindings, &self.assigned);
        // The returns of one function follow each other.
        let returned: Vec<(Span, StatedValue)> = returns
            .chunk_by(|(one, _), (other, _)| one.id() == other.id())
            .filter_map(|returns| match returns {
                [(function, statement)] => {
                    let value = statement.named_child(0)?;
                    let stated = self.returned_value(*function, value, &locals)?;
                    Some((span_of(*function, self.source), stated))
                }
                _ => None,
            })
            .collect();
        let mut seen = std::collections::HashSet::new();
        let writes: Vec<AttributeWrite> = writes
            .into_iter()
            .map(|pending| self.settled(pending, &locals))
            .filter(|write| write.object.is_some() || write.attribute.is_some())
            // Where it is only matters for what the object's name means there.
            .filter(|write| write.object.is_some() || seen.insert(write.attribute.clone()))
            .collect();
        let in_functions = self.values_in_functions();
        let facts = &mut self.analysis.setting_facts;
        facts.returned = returned;
        facts.writes = writes;
        facts.assigned.extend(in_functions);
    }

    /// What the names of functions are given, in a file that mounts a router
    /// under a prefix that is no literal.
    fn values_in_functions(&self) -> Vec<(Span, StatedValue)> {
        let mut inclusions = self.analysis.router_inclusions.iter();
        let mut routers = self.analysis.routers.iter();
        if !inclusions.any(|i| i.prefix_expression.is_some())
            && !routers.any(|r| r.prefix_expression.is_some())
        {
            return Vec::new();
        }
        let bindings = self.analysis.name_bindings.iter();
        let locals: std::collections::HashSet<Span> = bindings
            .filter(|binding| binding.function.is_some())
            .filter(|b| self.nonlocals.iter().all(|(other, _)| *other != b.name))
            .map(|binding| binding.span)
            .collect();
        self.assigned
            .iter()
            .filter(|(at, _)| locals.contains(at))
            .filter_map(|(at, value)| Some((*at, self.stated_value(*value)?)))
            .collect()
    }

    /// What a function returns, unless that is something it binds itself.
    fn returned_value(
        &self,
        function: Node<'_>,
        value: Node<'_>,
        locals: &Locals<'_>,
    ) -> Option<StatedValue> {
        let stated = self.stated_value(value)?;
        let root = match &stated {
            StatedValue::Object(call) => first_name(&call.callee),
            StatedValue::Text(text) => match text.parts.as_slice() {
                [TextPart::Read(read)] => match &read.root {
                    ReadRoot::Name(name) | ReadRoot::Call(name) => first_name(name),
                },
                _ => return None,
            },
        };
        let around = span_of(function, self.source);
        let imported = self.analysis.imports.iter().any(|import| {
            let mut names = import.named.iter();
            super::within(import.span, around)
                && (names.any(|n| n.local.as_ref().unwrap_or(&n.imported) == root)
                    || import.namespace_name.as_deref() == Some(root))
        });
        let is_its_own = imported || !self.bound_in(function, root, locals).is_empty();
        (!is_its_own).then_some(stated)
    }

    /// The bindings `function` makes of `name`.
    fn bound_in<'n>(
        &self,
        function: Node<'_>,
        name: &str,
        locals: &Locals<'n>,
    ) -> Vec<&'n NameBinding> {
        let around = span_of(function, self.source);
        let called = part(function, "name").map(|called| self.slice(called));
        let bindings = locals.bindings.get(name).into_iter().flatten().copied();
        bindings
            .filter(|b| b.function.as_deref() == called && super::within(b.span, around))
            .collect()
    }

    /// `pending`, with a local of a function replaced by the call that made it,
    /// or by nothing.
    fn settled(&self, pending: PendingWrite<'_>, locals: &Locals<'_>) -> AttributeWrite {
        let mut write = pending.write;
        let Some(object) = &mut write.object else {
            return write;
        };
        let ReadRoot::Name(root) = &object.root else {
            return write;
        };
        let bound = pending.functions.into_iter().find_map(|function| {
            let bindings = self.bound_in(function, root, locals);
            (!bindings.is_empty()).then_some(bindings)
        });
        let made = match bound.as_deref() {
            None => return write,
            Some([only]) => locals.assigned.get(&only.span),
            Some(_) => None,
        };
        match made.and_then(|value| self.stated_value(*value)) {
            Some(StatedValue::Object(call)) => object.root = ReadRoot::Call(call.callee),
            _ => write.object = None,
        }
        write
    }
}

/// What the functions of a file bind, to be looked up.
struct Locals<'n> {
    bindings: HashMap<&'n str, Vec<&'n NameBinding>>,
    assigned: HashMap<Span, Node<'n>>,
}

impl<'n> Locals<'n> {
    fn of(bindings: &'n [NameBinding], assigned: &[(Span, Node<'n>)]) -> Self {
        let mut by_name: HashMap<&str, Vec<&NameBinding>> = HashMap::new();
        for binding in bindings.iter().filter(|b| b.function.is_some()) {
            by_name.entry(&binding.name).or_default().push(binding);
        }
        Self {
            bindings: by_name,
            assigned: assigned.iter().copied().collect(),
        }
    }
}
