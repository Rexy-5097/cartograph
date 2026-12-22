//! What a TypeScript module's names hold, read for [`ReceiverFacts`].
//!
//! `api.get(…)` reaches the member `get` of whatever `api` is. This reads the
//! values whose members the syntax states: object literals, classes,
//! instances of a class, and other names. Everything else is
//! [`ValueShape::Unknown`]; what follows from that is the resolver's to say.

use tree_sitter::Node;

use crate::model::{
    ClassMember, ClassShape, HeldValue, MemberWrite, ObjectMember, ReceiverFacts, ValueShape,
};
use crate::syntax::{has_keyword_child, span_of, text_of};
use crate::typescript::{function_value, string_content, unwrap_typescript_value};

/// How deeply nested a literal is read. Deeper members are
/// [`ValueShape::Unknown`]: the reading recurses, and source may nest further
/// than a stack allows.
const MAX_DEPTH: usize = 16;

/// What each top-level class and `const` of the module holds.
pub(crate) fn held_values(root: Node<'_>, source: &str) -> ReceiverFacts {
    let mut facts = ReceiverFacts::default();
    let mut cursor = root.walk();
    for statement in root.named_children(&mut cursor) {
        let declaration = if statement.kind() == "export_statement" {
            // `export default class { … }` is an expression, and its symbol is
            // named `default`.
            let value = statement.child_by_field_name("value");
            if let Some(class) = value.filter(|value| value.kind() == "class") {
                facts.held.push(HeldValue {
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
                    facts.held.push(HeldValue {
                        name: text_of(name, source),
                        value: ValueShape::Class(class_shape(declaration, source, 0)),
                    });
                }
            }
            // `const` only: a `let` may hold something else by the time of
            // the call.
            "lexical_declaration" if has_keyword_child(declaration, "const") => {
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
                    let value = value_shape(value, source, 0);
                    if value != ValueShape::Unknown {
                        facts.held.push(HeldValue {
                            name: text_of(name, source),
                            value,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    facts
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
    let target = assignment.child_by_field_name("left")?;
    let path = match target.kind() {
        "member_expression" => property_chain(target, source)?,
        "subscript_expression" => {
            let mut path = property_chain(target.child_by_field_name("object")?, source)?;
            path.push("*".to_owned());
            path
        }
        _ => return None,
    };
    let rebinds_itself = assignment
        .child_by_field_name("right")
        .filter(|value| value.kind() == "call_expression")
        .and_then(|call| property_chain(call.child_by_field_name("function")?, source))
        .is_some_and(|callee| {
            callee
                .split_last()
                .is_some_and(|(last, object)| last == "bind" && object == path)
        });
    (!rebinds_itself).then(|| MemberWrite {
        path,
        span: span_of(assignment),
    })
}

/// [`property_chain`] rooted at a name rather than at `this`.
fn named_chain(node: Node<'_>, source: &str) -> Option<Vec<String>> {
    property_chain(node, source).filter(|chain| chain[0] != "this")
}

/// `a.b.c` as its names; `None` for anything but a plain chain.
fn property_chain(mut node: Node<'_>, source: &str) -> Option<Vec<String>> {
    let mut chain = Vec::new();
    loop {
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
