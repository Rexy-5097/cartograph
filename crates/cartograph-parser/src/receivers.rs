//! What a TypeScript module's names hold, read for [`ReceiverFacts`](crate::model::ReceiverFacts).
//!
//! `api.get(…)` reaches the member `get` of whatever `api` is. This reads the
//! values whose members the syntax states: object literals, classes,
//! instances of a class, and other names. Everything else is
//! [`ValueShape::Unknown`]; what follows from that is the resolver's to say.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use crate::model::{
    ClassMember, ClassShape, FunctionResult, HeldValue, MemberWrite, ObjectMember, ReceiverFacts,
    ThisClass, ValueShape,
};
use crate::syntax::{Source, has_keyword_child, parent_of, span_of, text_of};
use crate::typescript::{function_value, hoisted_var, string_content, unwrap_typescript_value};

/// How deeply nested a literal is read. Deeper members are
/// [`ValueShape::Unknown`]: the reading recurses, and source may nest further
/// than a stack allows.
const MAX_DEPTH: usize = 16;

/// How many values one name or one call is followed to. More are
/// [`ValueShape::Unknown`].
const MAX_ALTERNATIVES: usize = 16;

/// How the names in a value are read, where the value is written.
pub(crate) struct Reading<'r, 't> {
    source: &'r Source<'r>,
    /// Whether a name is not the module's own there, but a parameter's or a
    /// local's, or no name of the module at all.
    hides: &'r dyn Fn(&str) -> bool,
    /// The class `this` is, by name, in a static method of it.
    this: Option<&'r str>,
    this_used: Cell<bool>,
    /// The function's own names that a value may use; see [`Locals`].
    locals: Option<&'r Locals<'r, 't>>,
}

impl<'r, 't> Reading<'r, 't> {
    pub(crate) fn new(
        source: &'r Source<'r>,
        hides: &'r dyn Fn(&str) -> bool,
        this: Option<&'r str>,
    ) -> Self {
        Self {
            source,
            hides,
            this,
            this_used: Cell::new(false),
            locals: None,
        }
    }

    /// `a.b.c` as the module's names for it, `wrap`ped, or what the function
    /// it is in says of its own `a`.
    fn named(
        &self,
        node: Node<'t>,
        depth: usize,
        wrap: fn(Vec<String>) -> ValueShape,
    ) -> ValueShape {
        let Some(mut chain) = property_chain(node, self.source) else {
            return ValueShape::Unknown;
        };
        if chain[0] == "this" {
            let Some(class) = self.this else {
                return ValueShape::Unknown;
            };
            self.this_used.set(true);
            class.clone_into(&mut chain[0]);
        } else if let Some(local) = self.locals.and_then(|l| l.declared.get(&chain[0])) {
            // Only the value itself, neither a member of it nor what it makes.
            let itself = chain.len() == 1 && matches!(wrap(Vec::new()), ValueShape::Reference(_));
            return if itself {
                self.local(&chain[0], *local, depth)
            } else {
                ValueShape::Unknown
            };
        }
        if (self.hides)(&chain[0]) {
            return ValueShape::Unknown;
        }
        wrap(chain)
    }

    /// What a function's own name holds: a function declared in it, or the
    /// value of a `const`.
    fn local(&self, name: &str, declared: Node<'t>, depth: usize) -> ValueShape {
        let Some(locals) = self.locals else {
            return ValueShape::Unknown;
        };
        let Some(left) = locals.left.get().checked_sub(1) else {
            return ValueShape::Unknown;
        };
        locals.left.set(left);
        if locals.written.contains(name) {
            ValueShape::Unknown
        } else if declared.kind() == "function_declaration" {
            // A `var` of the name is the same variable, given another value.
            hoisted_var(locals.body, name, self.source).map_or_else(
                || ValueShape::Function(span_of(declared, self.source)),
                |_| ValueShape::Unknown,
            )
        } else {
            value_shape(declared, self, depth + 1)
        }
    }
}

/// The functions and `const`s that are statements of a function's body.
struct Locals<'r, 't> {
    body: Node<'t>,
    /// A function declaration, or a `const`'s value.
    declared: HashMap<String, Node<'t>>,
    /// Names the file assigns to, or to a member of, anywhere.
    written: &'r HashSet<String>,
    /// How many more are read: a literal may name one twice, and that one
    /// another twice.
    left: Cell<usize>,
}

impl<'r, 't> Locals<'r, 't> {
    fn of(body: Node<'t>, source: &str, written: &'r HashSet<String>) -> Self {
        let mut declared = HashMap::new();
        let mut cursor = body.walk();
        for statement in body.named_children(&mut cursor) {
            match statement.kind() {
                "function_declaration" => {
                    if let Some(name) = statement.child_by_field_name("name") {
                        declared.insert(text_of(name, source), statement);
                    }
                }
                "lexical_declaration" if has_keyword_child(statement, "const") => {
                    let mut cursor = statement.walk();
                    for declarator in statement.named_children(&mut cursor) {
                        let name = declarator.child_by_field_name("name");
                        let value = declarator.child_by_field_name("value");
                        if let (Some(name), Some(value)) = (name, value)
                            && name.kind() == "identifier"
                        {
                            declared.insert(text_of(name, source), value);
                        }
                    }
                }
                _ => {}
            }
        }
        Self {
            body,
            declared,
            written,
            left: Cell::new(MAX_ALTERNATIVES),
        }
    }
}

/// Every value the file assigns to each of its module-scope names, and every
/// name it assigns to, or to a member of.
#[derive(Default)]
pub(crate) struct Assigned {
    values: HashMap<String, Vec<ValueShape>>,
    written: HashSet<String>,
}

impl Assigned {
    /// Notes that `name`, or a member of it, is assigned to.
    pub(crate) fn note(&mut self, name: &str) {
        if !self.written.contains(name) {
            self.written.insert(name.to_owned());
        }
    }

    /// Notes a value of the module's own `name`.
    pub(crate) fn give(&mut self, name: String, value: ValueShape) {
        let values = self.values.entry(name).or_default();
        if values.first() == Some(&ValueShape::Unknown) || values.contains(&value) {
            return;
        }
        if value == ValueShape::Unknown || values.len() >= MAX_ALTERNATIVES {
            *values = vec![ValueShape::Unknown];
        } else {
            values.push(value);
        }
    }
}

/// Reads what the names of a module hold and what its functions return.
pub(crate) struct Module<'r, 't> {
    pub(crate) source: &'r Source<'r>,
    pub(crate) assigned: &'r Assigned,
    /// Whether a name used at a node is not the module's own there.
    pub(crate) hides: &'r dyn Fn(&str, Node<'t>) -> bool,
    pub(crate) results: RefCell<Vec<FunctionResult>>,
}

impl<'t> Module<'_, 't> {
    /// Adds what each top-level class, variable and function holds or returns
    /// to `facts`.
    ///
    /// A `let` or `var` holds its first value and each it is assigned, which
    /// the walk over the file finds out.
    pub(crate) fn read(self, root: Node<'t>, facts: &mut ReceiverFacts) {
        let mut cursor = root.walk();
        for statement in root.named_children(&mut cursor) {
            let declaration = if statement.kind() == "export_statement" {
                // `export default class { … }` is an expression, and its
                // symbol is named `default`.
                let value = statement.child_by_field_name("value");
                if let Some(class) = value.filter(|value| value.kind() == "class") {
                    facts.held.push(HeldValue {
                        name: "default".to_owned(),
                        value: ValueShape::Class(self.class(class, None)),
                    });
                }
                if let Some(function) = value.and_then(function_value) {
                    self.function("default".to_owned(), function);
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
                    let name = declaration
                        .child_by_field_name("name")
                        .map(|name| text_of(name, self.source))
                        .filter(|name| !self.assigned.values.contains_key(name));
                    if let Some(name) = name {
                        let value = ValueShape::Class(self.class(declaration, Some(&name)));
                        facts.held.push(HeldValue { name, value });
                    }
                }
                "function_declaration" => {
                    let name = declaration
                        .child_by_field_name("name")
                        .map_or_else(|| "default".to_owned(), |name| text_of(name, self.source));
                    self.function(name, declaration);
                }
                "lexical_declaration" | "variable_declaration" => {
                    let constant = has_keyword_child(declaration, "const");
                    let mut cursor = declaration.walk();
                    for declarator in declaration.named_children(&mut cursor) {
                        facts.held.extend(self.variable(declarator, constant));
                    }
                }
                _ => {}
            }
        }
        facts.results = self.results.into_inner();
    }

    fn function(&self, name: String, function: Node<'t>) {
        if !self.assigned.values.contains_key(&name) {
            let result = self.result(function, span_of(function, self.source), None);
            self.results
                .borrow_mut()
                .extend(result.map(|result| FunctionResult {
                    name: Some(name),
                    ..result
                }));
        }
    }

    fn variable(&self, declarator: Node<'t>, constant: bool) -> Option<HeldValue> {
        let name = declarator
            .child_by_field_name("name")
            .filter(|name| name.kind() == "identifier")?;
        let name = text_of(name, self.source);
        let initial = declarator.child_by_field_name("value");
        let given = self.assigned.values.get(&name).filter(|_| !constant);
        if let Some(function) = initial.and_then(function_value) {
            self.function(name, function);
            return None;
        }
        let hides = |_: &str| false;
        let reading = Reading::new(self.source, &hides, None);
        let mut value = match initial {
            Some(initial) => value_shape(initial, &reading, 0),
            // A second `var` of the name, without a value, assigns none.
            None if given.is_none() => return None,
            None => ValueShape::Nothing,
        };
        if let Some(given) = given {
            value = one_of(std::iter::once(value).chain(given.iter().cloned()));
        }
        (value != ValueShape::Unknown).then_some(HeldValue { name, value })
    }

    /// A top-level class, with the results of its static methods and getters.
    fn class(&self, class: Node<'t>, name: Option<&str>) -> ClassShape {
        let hides = |_: &str| false;
        let reading = Reading::new(self.source, &hides, None);
        if let Some(body) = class.child_by_field_name("body") {
            let mut cursor = body.walk();
            for method in body.named_children(&mut cursor) {
                if method.kind() != "method_definition" {
                    continue;
                }
                let is_static = has_keyword_child(method, "static");
                if is_static || has_keyword_child(method, "get") {
                    let this = name.filter(|_| is_static);
                    let result = self.result(method, span_of(method, self.source), this);
                    self.results.borrow_mut().extend(result);
                }
            }
        }
        class_shape(class, &reading, 0)
    }

    /// What `function` returns, if each of its `return`s says.
    fn result(
        &self,
        function: Node<'t>,
        span: crate::model::Span,
        this: Option<&str>,
    ) -> Option<FunctionResult> {
        if function.kind() == "generator_function"
            || has_keyword_child(function, "async")
            || has_keyword_child(function, "*")
        {
            return None;
        }
        let body = function.child_by_field_name("body")?;
        let declared = declared_class(function, self.source);
        let mut returns = Vec::new();
        let mut unread = Vec::new();
        let mut uses_this = false;
        let mut add = |value: Option<Node<'t>>, locals: Option<&Locals<'_, 't>>| {
            let Some(value) = value else {
                return Some(()); // `return;`
            };
            let hides = |name: &str| (self.hides)(name, value);
            let mut reading = Reading::new(self.source, &hides, this);
            reading.locals = locals;
            let shapes = match value_shape(value, &reading, 0) {
                ValueShape::OneOf(shapes) => shapes,
                shape => vec![shape],
            };
            uses_this |= reading.this_used.get();
            if shapes.contains(&ValueShape::Unknown) {
                declared.as_ref()?;
                add_unread(value, &reading, &mut unread);
            }
            for shape in shapes {
                if !returns.contains(&shape) {
                    returns.push(shape);
                }
            }
            (returns.len() <= MAX_ALTERNATIVES).then_some(())
        };
        if body.kind() == "statement_block" {
            let mut locals = None;
            let mut cursor = body.walk();
            let mut pending: Vec<(Node<'t>, bool)> = body
                .named_children(&mut cursor)
                .map(|statement| (statement, true))
                .collect();
            while let Some((statement, direct)) = pending.pop() {
                count_read();
                if statement.kind() == "return_statement" {
                    let value = statement
                        .named_children(&mut cursor)
                        .find(|child| child.kind() != "comment");
                    // A name used in a nested block may be the block's own.
                    let locals = direct.then(|| {
                        &*locals.get_or_insert_with(|| {
                            Locals::of(body, self.source, &self.assigned.written)
                        })
                    });
                    add(value, locals)?;
                } else if holds_statements(statement.kind()) {
                    let inside = statement.named_children(&mut cursor);
                    pending.extend(inside.map(|statement| (statement, false)));
                }
            }
        } else {
            add(Some(body), None)?;
        }
        returns
            .iter()
            .any(|value| !matches!(value, ValueShape::Unknown | ValueShape::Nothing))
            .then_some(FunctionResult {
                name: None,
                span,
                returns,
                declared,
                unread,
                uses_this,
            })
    }
}

/// Whether a node of this kind may hold a statement of the function it is in.
fn holds_statements(kind: &str) -> bool {
    matches!(
        kind,
        "statement_block"
            | "if_statement"
            | "else_clause"
            | "for_statement"
            | "for_in_statement"
            | "while_statement"
            | "do_statement"
            | "try_statement"
            | "catch_clause"
            | "finally_clause"
            | "switch_statement"
            | "switch_body"
            | "switch_case"
            | "switch_default"
            | "labeled_statement"
            | "with_statement"
    )
}

/// The one type a function is declared to return, by name, `null` and
/// `undefined` aside. A type parameter of the function names none.
fn declared_class(function: Node<'_>, source: &str) -> Option<String> {
    if function.child_by_field_name("type_parameters").is_some() {
        return None;
    }
    let mut named = None;
    let mut pending = vec![
        function
            .child_by_field_name("return_type")?
            .named_child(0)?,
    ];
    while let Some(current) = pending.pop() {
        match current.kind() {
            "type_identifier" if named.is_none() => named = Some(text_of(current, source)),
            "union_type" => {
                let mut cursor = current.walk();
                pending.extend(current.named_children(&mut cursor));
            }
            "literal_type" if matches!(text_of(current, source).as_str(), "null" | "undefined") => {
            }
            _ => return None,
        }
    }
    named
}

/// One of `values`, each once.
fn one_of(values: impl IntoIterator<Item = ValueShape>) -> ValueShape {
    let mut distinct: Vec<ValueShape> = Vec::new();
    for value in values {
        let several = match value {
            ValueShape::OneOf(several) => several,
            one => vec![one],
        };
        for one in several {
            if !distinct.contains(&one) {
                distinct.push(one);
            }
        }
    }
    match distinct.len() {
        1 => distinct.remove(0),
        2..=MAX_ALTERNATIVES => ValueShape::OneOf(distinct),
        _ => ValueShape::Unknown,
    }
}

#[cfg(test)]
thread_local! {
    /// Values and statements read, so that a test can say how the work grows.
    /// Nothing outside tests.
    pub(crate) static VALUES_READ: Cell<usize> = const { Cell::new(0) };
}

#[inline]
fn count_read() {
    #[cfg(test)]
    VALUES_READ.with(|v| v.set(v.get() + 1));
}

fn value_shape<'t>(node: Node<'t>, reading: &Reading<'_, 't>, depth: usize) -> ValueShape {
    count_read();
    if depth >= MAX_DEPTH {
        return ValueShape::Unknown;
    }
    let node = unwrap_typescript_value(node);
    let field = |name: &str| node.child_by_field_name(name);
    let read = |value: Option<Node<'t>>| {
        value.map_or(ValueShape::Unknown, |value| {
            value_shape(value, reading, depth + 1)
        })
    };
    match node.kind() {
        "identifier" | "member_expression" => reading.named(node, depth, ValueShape::Reference),
        "null" | "undefined" | "false" => ValueShape::Nothing,
        "new_expression" => field("constructor").map_or(ValueShape::Unknown, |class| {
            reading.named(class, depth, ValueShape::Instance)
        }),
        "object" => ValueShape::Object(object_members(node, reading, depth)),
        "class" => ValueShape::Class(class_shape(node, reading, depth)),
        "call_expression" => {
            let Some(callee) = field("function") else {
                return ValueShape::Unknown;
            };
            // `Object.freeze(x)` returns `x`.
            if property_chain(callee, reading.source)
                .is_some_and(|chain| chain == ["Object", "freeze"])
            {
                return read(field("arguments").and_then(|arguments| arguments.named_child(0)));
            }
            reading.named(callee, depth, ValueShape::Call)
        }
        "ternary_expression" => one_of([read(field("consequence")), read(field("alternative"))]),
        "binary_expression" => match field("operator").map(|operator| operator.kind()) {
            Some("||" | "??") => one_of([read(field("left")), read(field("right"))]),
            // Where it is not the right side, it is a value without members.
            Some("&&") => one_of([ValueShape::Nothing, read(field("right"))]),
            _ => ValueShape::Unknown,
        },
        "assignment_expression" => read(field("right")),
        "augmented_assignment_expression" if fills_in(node) => {
            one_of([read(field("left")), read(field("right"))])
        }
        _ => ValueShape::Unknown,
    }
}

/// Adds to `unread` each expression `node` may give that is not read, where
/// at least one is not.
fn add_unread<'t>(node: Node<'t>, reading: &Reading<'_, 't>, unread: &mut Vec<String>) {
    let mut found = false;
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        let node = unwrap_typescript_value(node);
        let either: &[&str] = match node.kind() {
            "ternary_expression" => &["alternative", "consequence"],
            "binary_expression" | "augmented_assignment_expression" => {
                match node.child_by_field_name("operator").map(|o| o.kind()) {
                    Some("||" | "??" | "||=" | "??=") => &["right", "left"],
                    Some("&&") => &["right"],
                    _ => &[],
                }
            }
            "assignment_expression" => &["right"],
            _ => &[],
        };
        if !either.is_empty() {
            pending.extend(either.iter().filter_map(|f| node.child_by_field_name(f)));
            continue;
        }
        let open = match value_shape(node, reading, 0) {
            ValueShape::OneOf(shapes) => shapes.contains(&ValueShape::Unknown),
            shape => shape == ValueShape::Unknown,
        };
        if open {
            found = true;
            let text = in_short(node, reading.source);
            if !unread.contains(&text) {
                unread.push(text);
            }
        }
    }
    if !found {
        unread.push(in_short(node, reading.source));
    }
}

/// An expression as evidence quotes it: on one line, cut where it is long, and
/// a call without its arguments, which may hold anything.
fn in_short(node: Node<'_>, source: &str) -> String {
    const LONGEST: usize = 60;
    let callee = node
        .child_by_field_name("function")
        .filter(|_| node.kind() == "call_expression");
    let text = text_of(callee.unwrap_or(node), source);
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((cut, _)) = text.char_indices().nth(LONGEST) {
        text.truncate(cut);
        text.push('…');
    }
    if callee.is_some() {
        let given = node.child_by_field_name("arguments");
        text.push_str(match given.map(|given| given.named_child_count()) {
            Some(0) | None => "()",
            Some(_) => "(…)",
        });
    }
    text
}

/// `a ??= b` or `a ||= b`: `a` keeps its value or is given `b`.
fn fills_in(assignment: Node<'_>) -> bool {
    assignment
        .child_by_field_name("operator")
        .is_some_and(|operator| matches!(operator.kind(), "??=" | "||="))
}

/// What an assignment gives its target, besides the value it may keep.
pub(crate) fn assigned_value<'t>(assignment: Node<'t>, reading: &Reading<'_, 't>) -> ValueShape {
    let plain = assignment.kind() == "assignment_expression";
    assignment
        .child_by_field_name("right")
        .filter(|_| plain || fills_in(assignment))
        .map_or(ValueShape::Unknown, |value| value_shape(value, reading, 0))
}

fn object_members<'t>(
    object: Node<'t>,
    reading: &Reading<'_, 't>,
    depth: usize,
) -> Vec<ObjectMember> {
    let source = reading.source;
    let property = |name: String, value: ValueShape| ObjectMember::Property { name, value };
    let mut cursor = object.walk();
    object
        .named_children(&mut cursor)
        .filter_map(|member| match member.kind() {
            "shorthand_property_identifier" => {
                let value = reading.named(member, depth, ValueShape::Reference);
                Some(property(text_of(member, source), value))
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
                        ValueShape::Function(span_of(member, source))
                    } else {
                        value_shape(value, reading, depth + 1)
                    },
                ))
            }
            "method_definition" => {
                let key = member.child_by_field_name("name")?;
                Some(
                    key_name(key, source).map_or(ObjectMember::Computed, |name| {
                        property(name, method_shape(member, source))
                    }),
                )
            }
            "spread_element" => Some(ObjectMember::Spread(
                member.named_child(0).map_or(ValueShape::Unknown, |value| {
                    value_shape(value, reading, depth + 1)
                }),
            )),
            "comment" => None,
            // A form not read here may define any member.
            _ => Some(ObjectMember::Computed),
        })
        .collect()
}

fn class_shape<'t>(class: Node<'t>, reading: &Reading<'_, 't>, depth: usize) -> ClassShape {
    let source = reading.source;
    // In the class, `this` is another.
    let reading = &Reading {
        this: None,
        this_used: Cell::new(false),
        ..*reading
    };
    let mut shape = ClassShape {
        base: None,
        members: Vec::new(),
        computed: false,
        span: span_of(class, source),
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
                            value_shape(base, reading, depth + 1)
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
            "method_definition" => method_shape(member, source),
            "public_field_definition" => member
                .child_by_field_name("value")
                .map_or(ValueShape::Nothing, |value| {
                    value_shape(value, reading, depth + 1)
                }),
            _ => continue, // a signature, a static block, a decorator
        };
        let Some(key) = member.child_by_field_name("name") else {
            continue;
        };
        if let Some(name) = key_name(key, source) {
            if name == "constructor" {
                shape.members.extend(parameter_properties(member, source));
            }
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

/// The fields a constructor declares in its parameters: `private api: Api`.
fn parameter_properties(constructor: Node<'_>, source: &str) -> Vec<ClassMember> {
    let Some(parameters) = constructor.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut cursor = parameters.walk();
    parameters
        .named_children(&mut cursor)
        .filter(|parameter| {
            let mut cursor = parameter.walk();
            parameter
                .children(&mut cursor)
                .collect::<Vec<_>>()
                .iter()
                .any(|child| {
                    matches!(
                        child.kind(),
                        "accessibility_modifier" | "override_modifier" | "readonly"
                    )
                })
        })
        .filter_map(|parameter| parameter.child_by_field_name("pattern"))
        .map(|name| ClassMember {
            name: text_of(name, source),
            is_static: false,
            value: ValueShape::Unknown,
        })
        .collect()
}

/// A method is the function its symbol names, and a getter what it returns.
/// What a setter's property holds is not read.
fn method_shape(method: Node<'_>, source: &Source<'_>) -> ValueShape {
    if has_keyword_child(method, "get") {
        ValueShape::Getter(span_of(method, source))
    } else if has_keyword_child(method, "set") {
        ValueShape::Unknown
    } else {
        ValueShape::Function(span_of(method, source))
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
pub(crate) fn member_write<'t>(
    assignment: Node<'t>,
    reading: &Reading<'_, 't>,
    this: Option<ThisClass>,
) -> Option<MemberWrite> {
    let source = reading.source;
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
        this: this.filter(|_| path[0] == "this"),
        path,
        span: span_of(assignment, reading.source),
        value: assigned_value(assignment, reading),
        always_runs,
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

/// `a.b.c` as its names, with parentheses, type assertions and `!` looked
/// through; `None` for anything but a plain chain.
fn property_chain(mut node: Node<'_>, source: &str) -> Option<Vec<String>> {
    let mut chain = Vec::new();
    loop {
        node = unwrap_typescript_value(node);
        match node.kind() {
            "identifier" | "shorthand_property_identifier" | "this" => {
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
