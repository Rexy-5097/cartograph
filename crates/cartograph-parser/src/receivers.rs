//! What a TypeScript module's names hold, read for [`ReceiverFacts`](crate::model::ReceiverFacts).
//!
//! `api.get(…)` reaches the member `get` of whatever `api` is. This reads the
//! values whose members the syntax states: object literals, classes,
//! instances of a class, and other names. Everything else is
//! [`ValueShape::Unknown`]; what follows from that is the resolver's to say.

use tree_sitter::Node;

use crate::model::{ClassMember, ClassShape, HeldValue, MemberWrite, ObjectMember, ValueShape};
use crate::syntax::{has_keyword_child, parent_of, span_of, text_of};
use crate::typescript::{function_value, string_content, unwrap_typescript_value};

/// How deeply nested a literal is read. Deeper members are
/// [`ValueShape::Unknown`]: the reading recurses, and source may nest further
/// than a stack allows.
const MAX_DEPTH: usize = 16;

/// What each top-level class and variable of the module holds.
///
/// A `let` or `var` holds its first value as long as nothing assigns another,
/// which the walk over the file finds out and `reassigned` answers.
pub(crate) fn held_values(
    root: Node<'_>,
    source: &str,
    reassigned: impl Fn(&str) -> bool,
) -> Vec<HeldValue> {
    let mut held = Vec::new();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        let declaration = if statement.kind() == "export_statement" {
            // `export default class { … }` is an expression, and its symbol is
            // named `default`.
            let value = statement.child_by_field_name("value");
            if let Some(class) = value.filter(|value| value.kind() == "class") {
                held.push(HeldValue {
                    name: "default".to_owned(),
                    value: ValueShape::Class(class_shape(class, source, 0)),
                });
            }
            let Some(inner) = statement.child_by_field_name("declaration") else {
                continue;
            };
            inner
        } else {
            statement
        };
        match declaration.kind() {
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(name) = declaration.child_by_field_name("name") {
                    held.push(HeldValue {
                        name: text_of(name, source),
                        value: ValueShape::Class(class_shape(declaration, source, 0)),
                    });
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let constant = has_keyword_child(declaration, "const");
                let mut cursor = declaration.walk();
                for declarator in declaration.named_children(&mut cursor) {
                    let (Some(name), Some(value)) = (
                        declarator.child_by_field_name("name"),
                        declarator.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    if name.kind() != "identifier" {
                        continue;
                    }
                    let name = text_of(name, source);
                    if !constant && reassigned(&name) {
                        continue;
                    }
                    let value = value_shape(value, source, 0);
                    if value != ValueShape::Unknown {
                        held.push(HeldValue { name, value });
                    }
                }
            }
            _ => {}
        }
    }
    held
}

fn value_shape(node: Node<'_>, source: &str, depth: usize) -> ValueShape {
    if depth >= MAX_DEPTH {
        return ValueShape::Unknown;
    }
    let node = unwrap_typescript_value(node);
    match node.kind() {
        "identifier" | "member_expression" => {
            named_chain(node, source).map_or(ValueShape::Unknown, ValueShape::Reference)
        }
        "new_expression" => node
            .child_by_field_name("constructor")
            .and_then(|class| named_chain(class, source))
            .map_or(ValueShape::Unknown, ValueShape::Instance),
        "object" => ValueShape::Object(object_members(node, source, depth)),
        "class" => ValueShape::Class(class_shape(node, source, depth)),
        // `Object.freeze(x)` returns `x`.
        "call_expression" => {
            let frozen = node
                .child_by_field_name("function")
                .and_then(|callee| named_chain(callee, source))
                .is_some_and(|chain| chain == ["Object", "freeze"]);
            node.child_by_field_name("arguments")
                .filter(|_| frozen)
                .and_then(|arguments| arguments.named_child(0))
                .map_or(ValueShape::Unknown, |value| {
                    value_shape(value, source, depth + 1)
                })
        }
        _ => ValueShape::Unknown,
    }
}

fn object_members(object: Node<'_>, source: &str, depth: usize) -> Vec<ObjectMember> {
    let property = |name: String, value: ValueShape| ObjectMember::Property { name, value };
    let mut cursor = object.walk();
    object
        .named_children(&mut cursor)
        .filter_map(|member| match member.kind() {
            "shorthand_property_identifier" => {
                let name = text_of(member, source);
                Some(property(name.clone(), ValueShape::Reference(vec![name])))
            }
            "pair" => {
                let key = member.child_by_field_name("key")?;
                let Some(name) = key_name(key, source) else {
                    return Some(ObjectMember::Computed);
                };
                let value = member.child_by_field_name("value")?;
                Some(property(
                    name,
                    if function_value(value).is_some() {
                        ValueShape::Function(span_of(member))
                    } else {
                        value_shape(value, source, depth + 1)
                    },
                ))
            }
            "method_definition" => {
                let key = member.child_by_field_name("name")?;
                Some(
                    key_name(key, source).map_or(ObjectMember::Computed, |name| {
                        property(name, method_shape(member))
                    }),
                )
            }
            "spread_element" => Some(ObjectMember::Spread(
                member.named_child(0).map_or(ValueShape::Unknown, |value| {
                    value_shape(value, source, depth + 1)
                }),
            )),
            "comment" => None,
            // A form not read here may define any member.
            _ => Some(ObjectMember::Computed),
        })
        .collect()
}

fn class_shape(class: Node<'_>, source: &str, depth: usize) -> ClassShape {
    let mut shape = ClassShape {
        base: None,
        members: Vec::new(),
        computed: false,
        span: span_of(class),
    };
    let mut cursor = class.walk();
    let heritage = class
        .named_children(&mut cursor)
        .find(|child| child.kind() == "class_heritage");
    if let Some(heritage) = heritage {
        let mut cursor = heritage.walk();
        shape.base = heritage
            .named_children(&mut cursor)
            .find(|clause| clause.kind() == "extends_clause")
            .map(|extends| {
                Box::new(
                    extends
                        .child_by_field_name("value")
                        .map_or(ValueShape::Unknown, |base| {
                            value_shape(base, source, depth + 1)
                        }),
                )
            });
    }
    let Some(body) = class.child_by_field_name("body") else {
        return shape;
    };
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        let value = match member.kind() {
            "method_definition" => method_shape(member),
            "public_field_definition" => member
                .child_by_field_name("value")
                .map_or(ValueShape::Unknown, |value| {
                    value_shape(value, source, depth + 1)
                }),
            _ => continue, // a signature, a static block, a decorator
        };
        let Some(key) = member.child_by_field_name("name") else {
            continue;
        };
        if let Some(name) = key_name(key, source) {
            shape.members.push(ClassMember {
                name,
                is_static: has_keyword_child(member, "static"),
                value,
            });
        } else if !text_of(key, source).starts_with("[Symbol.") {
            shape.computed = true;
        }
    }
    shape
}

/// A method is the function its symbol names; what a getter returns, or a
/// setter's property holds, is not read.
fn method_shape(method: Node<'_>) -> ValueShape {
    if has_keyword_child(method, "get") || has_keyword_child(method, "set") {
        ValueShape::Unknown
    } else {
        ValueShape::Function(span_of(method))
    }
}

/// The name a property key states, or `None` for a computed one.
fn key_name(key: Node<'_>, source: &str) -> Option<String> {
    match key.kind() {
        "computed_property_name" => None,
        "string" => Some(string_content(key, source)),
        _ => Some(text_of(key, source)),
    }
}

/// The member an assignment writes to, unless what it assigns is the same
/// member bound to a receiver: `this.get = this.get.bind(this)`.
pub(crate) fn member_write(assignment: Node<'_>, source: &str) -> Option<MemberWrite> {
    let target = unwrap_typescript_value(assignment.child_by_field_name("left")?);
    let path = match target.kind() {
        "member_expression" => property_chain(target, source)?,
        "subscript_expression" => {
            let mut path = property_chain(target.child_by_field_name("object")?, source)?;
            path.push("*".to_owned());
            path
        }
        _ => return None,
    };
    let right = assignment
        .child_by_field_name("right")
        .map(unwrap_typescript_value);
    let rebinds_itself = right
        .filter(|value| value.kind() == "call_expression")
        .and_then(|call| property_chain(call.child_by_field_name("function")?, source))
        .is_some_and(|callee| {
            callee
                .split_last()
                .is_some_and(|(last, object)| last == "bind" && object == path)
        });
    if rebinds_itself {
        return None;
    }
    let always_runs = assignment.kind() == "assignment_expression"
        && parent_of(assignment)
            .filter(|statement| statement.kind() == "expression_statement")
            .and_then(parent_of)
            .is_some_and(|holder| holder.kind() == "program");
    Some(MemberWrite {
        path,
        span: span_of(assignment),
        value: right
            .filter(|_| always_runs)
            .map(|value| value_shape(value, source, 0)),
    })
}

/// The pattern or name an assignment, an update (`n++`) or a loop without a
/// declaration (`for (n of xs)`) gives a new value.
pub(crate) fn assigned_target(node: Node<'_>) -> Option<Node<'_>> {
    let field = match node.kind() {
        "assignment_expression" | "augmented_assignment_expression" => "left",
        "update_expression" => "argument",
        "for_in_statement" if node.child_by_field_name("kind").is_none() => "left",
        _ => return None,
    };
    node.child_by_field_name(field).map(unwrap_typescript_value)
}

/// [`property_chain`] rooted at a name rather than at `this`.
fn named_chain(node: Node<'_>, source: &str) -> Option<Vec<String>> {
    property_chain(node, source).filter(|chain| chain[0] != "this")
}

/// `a.b.c` as its names, with parentheses, type assertions and `!` looked
/// through; `None` for anything but a plain chain.
fn property_chain(mut node: Node<'_>, source: &str) -> Option<Vec<String>> {
    let mut chain = Vec::new();
    loop {
        node = unwrap_typescript_value(node);
        match node.kind() {
            "identifier" | "this" => {
                chain.push(text_of(node, source));
                chain.reverse();
                return Some(chain);
            }
            "member_expression" => {
                chain.push(text_of(node.child_by_field_name("property")?, source));
                node = node.child_by_field_name("object")?;
            }
            _ => return None,
        }
    }
}
