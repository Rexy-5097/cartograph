//! Whether the body of a class declares a primary key (#343).
//!
//! Flask-SQLAlchemy gives a model that inherits from another one a table of
//! its own only when it has a primary key of its own. This keeps the members
//! of a class that are one, and the first that may be one and cannot be read,
//! so that the resolver never takes "not seen" for "not there".

use tree_sitter::Node;

use super::{Walker, dotted_name, literal_text, unwrap_python_value};
use crate::model::ClassKeys;
use crate::syntax::span_of;

/// The calls that make a column.
const COLUMNS: [&str; 2] = ["Column", "mapped_column"];

/// Calls whose result is no column, and calls that wrap one they are given.
const NOT_A_COLUMN: [&str; 26] = [
    "relationship",
    "dynamic_loader",
    "backref",
    "association_proxy",
    "synonym",
    "column_property",
    "deferred",
    "composite",
    "query_expression",
    "hybrid_property",
    "Index",
    "UniqueConstraint",
    "CheckConstraint",
    "ForeignKeyConstraint",
    "ExcludeConstraint",
    "Enum",
    "getLogger",
    "get_logger",
    "namedtuple",
    "property",
    "frozenset",
    "set",
    "dict",
    "list",
    "tuple",
    "str",
];

/// What an expression says about a primary key.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Yes,
    No,
    Unread,
}

/// The last part of a dotted name: `Column` of `db.Column`.
fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect()
}

/// The function a call calls, when that is a name.
fn callee(call: Node<'_>, source: &str) -> Option<String> {
    dotted_name(call.child_by_field_name("function")?, source)
}

/// What a call to `Column` or `mapped_column` is told. `primary_key` can be
/// given by its name only, or by a `**` that may hold it.
fn column(call: Node<'_>, source: &str) -> Key {
    let Some(arguments) = call.child_by_field_name("arguments") else {
        return Key::Unread;
    };
    let mut key = Key::No;
    for argument in children(arguments) {
        match argument.kind() {
            "dictionary_splat" | "ERROR" => return Key::Unread,
            "keyword_argument" => {
                let part = |field| argument.child_by_field_name(field);
                let name = part("name").map(|name| &source[name.byte_range()]);
                if name == Some("primary_key") {
                    key = match part("value").map(|value| value.kind()) {
                        Some("true") => Key::Yes,
                        Some("false" | "none") => Key::No,
                        _ => return Key::Unread,
                    };
                }
            }
            _ => {}
        }
    }
    key
}

/// Whether the value a class attribute is given makes it a primary key column.
fn value_key(value: Node<'_>, source: &str) -> Key {
    match value.kind() {
        "call" => {
            let Some(name) = callee(value, source) else {
                return Key::Unread;
            };
            if COLUMNS.contains(&last(&name)) {
                return column(value, source);
            }
            if !NOT_A_COLUMN.contains(&last(&name)) {
                return Key::Unread;
            }
            // `deferred(Column(..., primary_key=True))`.
            let given = value.child_by_field_name("arguments").map(children);
            let holds_a_key = given.into_iter().flatten().any(|argument| {
                argument.kind() == "call"
                    && callee(argument, source).is_some_and(|name| COLUMNS.contains(&last(&name)))
                    && column(argument, source) != Key::No
            });
            if holds_a_key { Key::Unread } else { Key::No }
        }
        // No column is written as one of these.
        "string"
        | "concatenated_string"
        | "integer"
        | "float"
        | "true"
        | "false"
        | "none"
        | "ellipsis"
        | "list"
        | "tuple"
        | "dictionary"
        | "set"
        | "lambda"
        | "binary_operator"
        | "unary_operator"
        | "boolean_operator"
        | "not_operator"
        | "comparison_operator"
        | "list_comprehension"
        | "dictionary_comprehension"
        | "set_comprehension"
        | "generator_expression"
        | "expression_list" => Key::No,
        _ => Key::Unread,
    }
}

/// The same of `__table_args__`, which may hold a `PrimaryKeyConstraint`.
fn table_args_key(value: Node<'_>, source: &str) -> Key {
    let entries = match value.kind() {
        "dictionary" | "none" => return Key::No,
        "tuple" | "list" => children(value),
        _ => return Key::Unread,
    };
    let of = |entry: Node<'_>| match entry.kind() {
        "dictionary" => Key::No,
        "call" => match callee(entry, source) {
            Some(name) if last(&name) == "PrimaryKeyConstraint" => Key::Yes,
            Some(name) if NOT_A_COLUMN.contains(&last(&name)) => Key::No,
            _ => Key::Unread,
        },
        _ => Key::Unread,
    };
    let entries: Vec<Key> = entries.into_iter().map(of).collect();
    [Key::Yes, Key::Unread]
        .into_iter()
        .find(|key| entries.contains(key))
        .unwrap_or(Key::No)
}

/// The value a method gives back, when a `return` is all there is in it.
fn returned(function: Node<'_>) -> Option<Node<'_>> {
    let body = children(function.child_by_field_name("body")?);
    let is_text = |statement: &Node<'_>| {
        statement.kind() == "expression_statement"
            && matches!(children(*statement).as_slice(), [only] if only.kind() == "string")
    };
    let mut statements = body.iter().filter(|statement| !is_text(statement));
    match (statements.next(), statements.next()) {
        (Some(only), None) if only.kind() == "return_statement" => {
            children(*only).first().copied().map(unwrap_python_value)
        }
        _ => None,
    }
}

impl Walker<'_, '_> {
    /// Keeps what the body of `class` says about a primary key, when it says
    /// anything; see [`ClassKeys`].
    pub(super) fn keep_class_keys(&mut self, class: Node<'_>) {
        let Some(body) = class.child_by_field_name("body") else {
            return;
        };
        let mut found = ClassKeys {
            class: span_of(class, self.source),
            keys: Vec::new(),
            unread: None,
            types: Vec::new(),
            reaches_subclasses: false,
            args_may_hold_one: false,
        };
        // A statement, and whether it runs whenever the class is made.
        let mut statements: Vec<(Node<'_>, bool)> = children(body)
            .into_iter()
            .rev()
            .map(|statement| (statement, true))
            .collect();
        while let Some((statement, always)) = statements.pop() {
            match statement.kind() {
                "expression_statement" => {
                    for part in children(statement) {
                        if part.kind() == "assignment" {
                            self.key_of_an_assignment(part, always, &mut found);
                        }
                    }
                }
                "decorated_definition" => self.key_of_a_method(statement, always, &mut found),
                "import_statement" | "import_from_statement" | "delete_statement" | "ERROR" => {
                    let written = self.slice(statement).lines().next().unwrap_or_default();
                    found.unread.get_or_insert_with(|| written.to_owned());
                }
                // `if`, `try`, `with` and the blocks in them.
                "if_statement"
                | "elif_clause"
                | "else_clause"
                | "try_statement"
                | "except_clause"
                | "except_group_clause"
                | "finally_clause"
                | "with_statement"
                | "for_statement"
                | "while_statement"
                | "match_statement"
                | "case_clause"
                | "block" => {
                    let inner = children(statement).into_iter().rev();
                    statements.extend(inner.map(|statement| (statement, false)));
                }
                // A plain method, a nested class, `pass`.
                _ => {}
            }
        }
        if found.unread.is_some()
            || !found.keys.is_empty()
            || !found.types.is_empty()
            || found.reaches_subclasses
            || found.args_may_hold_one
        {
            self.analysis.module_facts.class_keys.push(found);
        }
    }

    fn key_of_an_assignment(&self, assignment: Node<'_>, always: bool, found: &mut ClassKeys) {
        let Some(left) = assignment.child_by_field_name("left") else {
            return;
        };
        let name = self.slice(left);
        let value = assignment
            .child_by_field_name("right")
            .map(unwrap_python_value);
        let annotation = assignment.child_by_field_name("type");
        if left.kind() != "identifier" {
            if value.is_some() {
                found.unread.get_or_insert_with(|| name.to_owned());
            }
            return;
        }
        if name == "__table_args__" {
            let key = value.map_or(Key::No, |value| table_args_key(value, self.source));
            found.args_may_hold_one |= key != Key::No;
            note(name, key, always, found);
            return;
        }
        // The mapper's options, Flask-SQLAlchemy's `query_class` and the like:
        // none is a column.
        if (name.starts_with("__") && name.ends_with("__")) || name == "query_class" {
            return;
        }
        let key = value.map_or(Key::No, |value| value_key(value, self.source));
        note(name, key, always, found);
        let is_a_column = value.is_none_or(|value| {
            value.kind() == "call"
                && callee(value, self.source).is_some_and(|name| COLUMNS.contains(&last(&name)))
        });
        if key != Key::Yes
            && is_a_column
            && let Some(annotation) = annotation
        {
            self.types_of(name, annotation, found);
        }
    }

    /// The names in `Mapped[...]`: `Mapped[intpk]` is a primary key when `intpk`
    /// is `Annotated[int, mapped_column(primary_key=True)]`.
    fn types_of(&self, name: &str, annotation: Node<'_>, found: &mut ClassKeys) {
        let Some(written) = children(annotation).into_iter().next() else {
            return;
        };
        let head = match written.kind() {
            "generic_type" => children(written).into_iter().next(),
            "subscript" => written.child_by_field_name("value"),
            "string" if self.slice(written).contains("Mapped") => {
                found.unread.get_or_insert_with(|| name.to_owned());
                return;
            }
            _ => None,
        };
        let is_mapped = |head: Node<'_>| last(self.slice(head)) == "Mapped";
        if !head.is_some_and(is_mapped) {
            return;
        }
        let head = head.map(|head| head.id());
        let mut pending = vec![written];
        while let Some(node) = pending.pop() {
            let words: Vec<String> = match node.kind() {
                "identifier" | "attribute" if Some(node.id()) == head => continue,
                "identifier" | "attribute" => vec![self.text(node)],
                // `Mapped["Parent"]`, `Mapped["list[Child]"]`.
                "string" => literal_text(node, self.source)
                    .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
                    .filter(|word| !word.is_empty())
                    .map(str::to_owned)
                    .collect(),
                "generic_type" | "subscript" => {
                    let inner = children(node);
                    // The strings in `Literal["draft", "sent"]` name no type.
                    let is_literal = inner
                        .first()
                        .is_some_and(|head| last(self.slice(*head)) == "Literal");
                    if !is_literal {
                        pending.extend(inner);
                    }
                    continue;
                }
                _ => {
                    pending.extend(children(node));
                    continue;
                }
            };
            for word in words {
                if !found.types.contains(&word) {
                    found.types.push(word);
                }
            }
        }
    }

    /// `@declared_attr def id(cls): return Column(...)`. Any other method, with
    /// a decorator or without, is no column.
    fn key_of_a_method(&self, decorated: Node<'_>, always: bool, found: &mut ClassKeys) {
        let mut decorators = children(decorated)
            .into_iter()
            .filter(|child| child.kind() == "decorator")
            .filter_map(|decorator| self.decorator_callee(decorator));
        let Some(decorator) = decorators.find(|name| self.is_declared_attr(name)) else {
            return;
        };
        let Some(function) = decorated
            .child_by_field_name("definition")
            .filter(|definition| definition.kind() == "function_definition")
        else {
            return;
        };
        let Some(name) = function.child_by_field_name("name") else {
            return;
        };
        let name = self.slice(name);
        let is_args = name == "__table_args__";
        if name.starts_with("__") && !is_args {
            return;
        }
        let key = returned(function).map_or(Key::Unread, |value| {
            if is_args {
                table_args_key(value, self.source)
            } else {
                value_key(value, self.source)
            }
        });
        found.args_may_hold_one |= is_args && key != Key::No;
        // A method that says so runs for the subclasses of a model too.
        found.reaches_subclasses |= (is_args || last(&decorator) == "cascading") && key != Key::No;
        note(name, key, always, found);
    }

    /// Whether a decorator is `SQLAlchemy`'s `declared_attr`, or one of its own
    /// (`declared_attr.cascading`), under the name it is imported by.
    fn is_declared_attr(&self, decorator: &str) -> bool {
        let is_it = |name: &str| {
            name == "declared_attr"
                || self
                    .analysis
                    .imports
                    .iter()
                    .flat_map(|import| &import.named)
                    .any(|n| n.imported == "declared_attr" && n.local.as_deref() == Some(name))
        };
        decorator.split('.').any(is_it)
    }
}

/// Keeps what one member says. One that may not run proves nothing.
fn note(name: &str, key: Key, always: bool, found: &mut ClassKeys) {
    match key {
        Key::No => {}
        Key::Yes if always => found.keys.push(name.to_owned()),
        Key::Yes | Key::Unread => {
            found.unread.get_or_insert_with(|| name.to_owned());
        }
    }
}
