//! What a request's receiver is reached through when no module-scope name
//! stands for it (#246): `Api.getInstance().http.get(url)`,
//! `(options.client ?? client).get({ url })`, a local, a class's field.
//!
//! The answer is the module-scope bindings behind the expression. Each is
//! recorded as a request of its own, so that the resolver refuses the call if
//! any of them may lead to an instance with a base. None is ever composed:
//! which of them the call reaches is not known here.

use std::collections::HashMap;

use tree_sitter::Node;

use super::{
    Outline, This, Walker, collect_identifiers, parent_of, string_content, unwrap_typescript_value,
};
use crate::model::Span;
use crate::syntax::{callee_of, span_of};

/// How many expressions are read for one request, and values kept for one
/// field. Locals may name each other.
const MAX_READ: usize = 64;

/// The binding a request goes through.
#[derive(Clone, PartialEq)]
pub(super) struct Target {
    pub(super) receiver: String,
    pub(super) path: Vec<String>,
    /// The binding is called, or something it leads to is.
    pub(super) made: bool,
    /// Found behind an expression, rather than named by the callee.
    pub(super) through: bool,
    /// Only given to a call that made the receiver: `createApi(service)`. The
    /// receiver may use it if it is an instance; anything else says nothing.
    pub(super) given: bool,
}

/// What each class gives its fields, by class and field.
pub(super) type Fields = HashMap<(Span, String), Vec<Target>>;

impl Walker<'_> {
    /// The bindings `value` is reached through, with `called` read from it.
    pub(super) fn targets_behind(&self, value: Node<'_>, called: &[String]) -> Vec<Target> {
        let mut found: Vec<Target> = Vec::new();
        // The members read so far, in order; `None` once something is called.
        let mut pending = vec![(value, Some(called.to_vec()))];
        for _ in 0..MAX_READ {
            let Some((node, path)) = pending.pop() else {
                break;
            };
            let node = unwrap_typescript_value(node);
            let field = |name: &str| node.child_by_field_name(name);
            let on = |member: String, path: &Option<Vec<String>>| {
                path.as_ref().map(|path| {
                    std::iter::once(member)
                        .chain(path.iter().cloned())
                        .collect()
                })
            };
            match node.kind() {
                "await_expression" => {
                    pending.extend(node.named_child(0).map(|value| (value, path)));
                }
                "member_expression" => {
                    let (Some(object), Some(property)) = (field("object"), field("property"))
                    else {
                        continue;
                    };
                    let member = self.text(property);
                    if object.kind() == "this" {
                        found.extend(self.field_targets(&member, path.as_deref()));
                        continue;
                    }
                    let mut path = on(member, &path);
                    // `ns.create()` and `Api.getInstance()` are named so.
                    if path.is_none() {
                        path = self.namespace_member(object, property);
                        if let (Some(path), "identifier") = (path, object.kind()) {
                            found.push(Target {
                                receiver: self.text(object),
                                path,
                                made: true,
                                through: true,
                                given: false,
                            });
                            continue;
                        }
                        pending.push((object, None));
                        continue;
                    }
                    pending.push((object, path));
                }
                "subscript_expression" => {
                    let (Some(object), Some(index)) = (field("object"), field("index")) else {
                        continue;
                    };
                    let path = if index.kind() == "string" {
                        on(string_content(index, self.source), &path)
                    } else {
                        None
                    };
                    pending.push((object, path));
                }
                "call_expression" => {
                    self.given_targets(node, &mut found);
                    pending.extend(callee_of(node).map(|function| (function, None)));
                }
                // An instance of a class has its members.
                "new_expression" => {
                    self.given_targets(node, &mut found);
                    pending.extend(field("constructor").map(|class| (class, path)));
                }
                "binary_expression" => {
                    pending.extend(field("left").map(|side| (side, path.clone())));
                    pending.extend(field("right").map(|side| (side, path)));
                }
                "ternary_expression" => {
                    pending.extend(field("consequence").map(|side| (side, path.clone())));
                    pending.extend(field("alternative").map(|side| (side, path)));
                }
                "assignment_expression" | "augmented_assignment_expression" => {
                    pending.extend(field("right").map(|value| (value, path)));
                }
                "identifier" => {
                    let name = self.slice(node);
                    let Some(binding) = self.bound_below(name, node) else {
                        found.push(Target {
                            receiver: name.to_owned(),
                            made: path.is_none(),
                            path: path.unwrap_or_default(),
                            through: true,
                            given: false,
                        });
                        continue;
                    };
                    pending.extend(self.local_value(binding, path));
                }
                _ => {}
            }
        }
        without_repeats(found)
    }

    /// What binds `name` between `node` and the module, if anything does. Most
    /// of the module's names are bound nowhere else, and need no search.
    fn bound_below(&self, name: &str, node: Node<'_>) -> Option<Node<'_>> {
        if self.module_names.contains(name) && !self.hidden_names.contains(name) {
            return None;
        }
        self.scopes.shadowing_binding(name, node, self.source)
    }

    /// The path to a member of a module that is called, `sdk.createApi()`.
    fn namespace_member(&self, object: Node<'_>, property: Node<'_>) -> Option<Vec<String>> {
        let name = self.slice(object);
        (object.kind() == "identifier"
            && self.is_namespace(name)
            && !self.is_shadowed(name, object))
        .then(|| vec![self.text(property)])
    }

    /// The module's names a call is given, which what it returns may use.
    fn given_targets(&self, call: Node<'_>, found: &mut Vec<Target>) {
        let Some(arguments) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = arguments.walk();
        for given in arguments.named_children(&mut cursor) {
            let given = unwrap_typescript_value(given);
            if given.kind() == "identifier" && self.bound_below(self.slice(given), given).is_none()
            {
                found.push(Target {
                    receiver: self.text(given),
                    path: Vec::new(),
                    made: true,
                    through: true,
                    given: true,
                });
            }
        }
    }

    /// What the local bound at `binding` is given where it is declared.
    fn local_value<'t>(
        &self,
        binding: Node<'t>,
        path: Option<Vec<String>>,
    ) -> Option<(Node<'t>, Option<Vec<String>>)> {
        let holder = parent_of(binding)?;
        match holder.kind() {
            "variable_declarator" if holder.child_by_field_name("name") == Some(binding) => {
                Some((holder.child_by_field_name("value")?, path))
            }
            // `const { http } = api`, `const { http: client } = api`.
            "object_pattern" | "pair_pattern" => {
                let (key, pattern) = if holder.kind() == "pair_pattern" {
                    (holder.child_by_field_name("key")?, parent_of(holder)?)
                } else {
                    (binding, holder)
                };
                let declarator =
                    parent_of(pattern).filter(|node| node.kind() == "variable_declarator")?;
                let key = self.text(key);
                let path = path.map(|path| std::iter::once(key).chain(path).collect());
                Some((declarator.child_by_field_name("value")?, path))
            }
            _ => None,
        }
    }

    /// What the class around the request gives its field `name`.
    pub(super) fn field_targets(&self, name: &str, path: Option<&[String]>) -> Vec<Target> {
        let This::Class(this) = self.this else {
            return Vec::new();
        };
        let given = self.axios_through.get(&(this.class, name.to_owned()));
        let mut targets = given.cloned().unwrap_or_default();
        for target in &mut targets {
            match path {
                Some(path) if !target.made => target.path.extend_from_slice(path),
                Some(_) => {}
                None => {
                    target.made = true;
                    target.path.clear();
                }
            }
        }
        targets
    }

    /// Reads what each class gives its fields: `api = new Api()`, and
    /// `this.api = createApi()` anywhere in it.
    pub(super) fn index_field_targets(&mut self, outline: &Outline<'_, '_>) {
        let mut fields = Fields::new();
        for at in 0..outline.len() {
            let node = outline.nodes[at];
            let (name, value) = match outline.kinds[at] {
                "public_field_definition" => ("name", "value"),
                "assignment_expression" => ("left", "right"),
                _ => continue,
            };
            let (Some(name), Some(value)) = (
                node.child_by_field_name(name),
                node.child_by_field_name(value),
            ) else {
                continue;
            };
            let name = if outline.kinds[at] == "public_field_definition" {
                name
            } else {
                let object = name.child_by_field_name("object");
                if name.kind() != "member_expression"
                    || object.is_none_or(|object| object.kind() != "this")
                {
                    continue;
                }
                let Some(property) = name.child_by_field_name("property") else {
                    continue;
                };
                property
            };
            let Some(class) = class_around(at, outline) else {
                continue;
            };
            let targets = self.targets_behind(value, &[]);
            if !targets.is_empty() {
                let key = (span_of(outline.nodes[class], self.source), self.text(name));
                // Every request on the field is one on each of them.
                let known = fields.entry(key).or_default();
                for target in targets {
                    if known.len() < MAX_READ && !known.contains(&target) {
                        known.push(target);
                    }
                }
            }
        }
        self.axios_through = fields;
    }

    /// Every name a destructuring declarator binds.
    pub(super) fn destructured(&self, declarator: Node<'_>) -> Vec<String> {
        let mut names = Vec::new();
        if let Some(pattern) = declarator
            .child_by_field_name("name")
            .filter(|name| matches!(name.kind(), "object_pattern" | "array_pattern"))
        {
            collect_identifiers(pattern, self.source, &mut names);
        }
        names
    }
}

/// Each binding once, in order.
fn without_repeats(found: Vec<Target>) -> Vec<Target> {
    let mut targets: Vec<Target> = Vec::new();
    for target in found {
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}

/// The class whose instance, or which itself, `this` is at `at`.
fn class_around(at: usize, outline: &Outline<'_, '_>) -> Option<usize> {
    let mut at = at;
    while at != 0 {
        at = outline.parent(at);
        match outline.kinds[at] {
            "class_declaration" | "abstract_class_declaration" | "class" => return Some(at),
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "object" => return None,
            _ => {}
        }
    }
    None
}
