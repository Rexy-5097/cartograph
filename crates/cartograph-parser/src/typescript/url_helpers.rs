//! Reading a helper that builds an address (#343).
//!
//! ``const itemsUrl = (id) => `/api/orders/${id}/items` `` gives one thing,
//! whatever it is called with, so a call of it is what it returns, with the
//! arguments in place of the parameters. That holds for a function with one
//! `return`, at its end. One that chooses between two addresses, that gives a
//! promise or that gives its parameter another value is not read.

use tree_sitter::Node;

use super::url_values::Reading;
use super::{
    Walker, binding_at, binding_of, declaration_of, is_function_like, unwrap_typescript_value,
};
use crate::receivers::assigned_target;
use crate::url_values::UrlValue;

/// The largest function read, in syntax nodes.
const LARGEST: usize = 2_000;

/// The most values read of one argument.
const MOST_IN_AN_ARGUMENT: usize = 32;

impl<'a> Walker<'a> {
    /// What a function gives, as [`UrlValue::Function`].
    pub(super) fn function_value<'t>(
        &self,
        function: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let Some(result) = only_result(function) else {
            return Some(UrlValue::Unread(self.text(function)));
        };
        reading.functions.push(function);
        let value = self.url_value(result, depth + 1, reading);
        reading.functions.pop();
        Some(match value? {
            // A function that gives a function is called twice.
            UrlValue::Unread(_) | UrlValue::Function(_) => UrlValue::Unread(self.text(function)),
            value => UrlValue::Function(Box::new(value)),
        })
    }

    /// The parameter of the function being read that `binding` is, by its
    /// position, when it can only be the argument the call gives there or the
    /// default it is declared with, which is given too.
    pub(super) fn parameter<'t>(
        &self,
        function: Node<'t>,
        binding: Node<'_>,
    ) -> Option<(u32, Option<Node<'t>>)> {
        let name = self.text(binding);
        let mut cursor = function.walk();
        let (at, default) = if function.child_by_field_name("parameter") == Some(binding) {
            (0, None)
        } else {
            let parameters: Vec<Node<'t>> = function
                .child_by_field_name("parameters")?
                .named_children(&mut cursor)
                .filter(|parameter| parameter.kind() != "comment")
                .collect();
            // `function f(this: Api, id)` is given the id first.
            let this = parameters.first().copied().and_then(pattern_of);
            if this.is_some_and(|pattern| pattern.kind() == "this") {
                return None;
            }
            // Neither `({ id })` nor `(...ids)`.
            let at = parameters
                .iter()
                .position(|parameter| pattern_of(*parameter) == Some(binding))?;
            (at, parameters[at].child_by_field_name("value"))
        };
        let is_written = nodes_of(function, |_| true)?
            .into_iter()
            .filter_map(assigned_target)
            .any(|target| binding_of(target, &name, self.source).is_some());
        (!is_written).then(|| Some((u32::try_from(at).ok()?, default)))?
    }

    /// What a parameter is when the call leaves its argument out.
    ///
    /// A default may name the parameters before it, but no name of the body.
    /// One that uses a name the function has is not read.
    pub(super) fn default_value<'t>(
        &self,
        function: Node<'t>,
        default: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let is_of_the_function = |node: &Node<'_>| {
            node.kind() == "identifier" && self.binding_in(&[function], &self.text(*node)).is_some()
        };
        match nodes_of(default, |_| true) {
            Some(nodes) if !nodes.iter().any(is_of_the_function) => {
                self.url_value(default, depth + 1, reading)
            }
            _ => Some(UrlValue::Unread(self.text(default))),
        }
    }

    /// A call of a helper: `itemsUrl(id)`, `URLS.items(id)`.
    pub(super) fn call_value<'t>(
        &self,
        call: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> Option<UrlValue>
    where
        'a: 't,
    {
        let written = self.text(call);
        // The arguments of a tagged template are the template.
        let arguments = call
            .child_by_field_name("arguments")
            .filter(|arguments| arguments.kind() == "arguments");
        let callee = call.child_by_field_name("function").filter(|c| is_path(*c));
        let (Some(arguments), Some(callee)) = (arguments, callee) else {
            return Some(UrlValue::Unread(written));
        };
        let of = self.url_value(callee, depth + 1, reading)?;
        if !matches!(
            of,
            UrlValue::Name(_) | UrlValue::Member { .. } | UrlValue::Function(_)
        ) {
            return Some(UrlValue::Unread(written));
        }
        let mut args = Vec::new();
        let mut is_spread = false;
        let mut cursor = arguments.walk();
        for argument in arguments.named_children(&mut cursor) {
            if argument.kind() == "comment" {
                continue;
            }
            // How many arguments `...rest` is is not known.
            is_spread |= argument.kind() == "spread_element";
            args.push(if is_spread {
                UrlValue::Unread(self.text(argument))
            } else {
                self.argument_value(argument, depth, reading)
            });
        }
        Some(UrlValue::Call {
            of: Box::new(of),
            args,
            is_spread,
            written,
        })
    }

    /// An argument. One that is too large to read is one unknown piece, and
    /// says nothing of the rest of the URL.
    fn argument_value<'t>(
        &self,
        argument: Node<'t>,
        depth: usize,
        reading: &mut Reading<'t>,
    ) -> UrlValue
    where
        'a: 't,
    {
        let given = reading.values.min(MOST_IN_AN_ARGUMENT);
        let before = reading.values;
        reading.values = given;
        let value = self.url_value(argument, depth + 1, reading);
        reading.values = before - (given - reading.values);
        value.unwrap_or_else(|| UrlValue::Unread(self.text(argument)))
    }

    /// The innermost of the functions being read that binds `name`, and the
    /// identifier it does it by.
    ///
    /// What a function returns is directly in its body, so nothing else is
    /// around it that could bind a name. This is asked of every helper of a
    /// module, and needs no index of the whole file's scopes.
    pub(super) fn binding_in<'t>(
        &self,
        functions: &[Node<'t>],
        name: &str,
    ) -> Option<(Node<'t>, Node<'t>)> {
        functions.iter().rev().find_map(|function| {
            let binding = block_of(*function)
                .and_then(|body| declaration_of(body, name, self.source))
                .or_else(|| binding_at(*function, name, self.source))?;
            Some((*function, binding))
        })
    }

    /// Whether the file gives the name of a function declared in a function
    /// another value, `function url() {…} url = other`.
    pub(super) fn is_reassigned(&self, name: &str) -> bool {
        self.scopes
            .assigned
            .get_or_init(|| {
                let mut names = std::collections::HashSet::new();
                let mut cursor = self.scopes.root.walk();
                let mut pending = vec![self.scopes.root];
                while let Some(node) = pending.pop() {
                    pending.extend(node.named_children(&mut cursor));
                    if let Some(target) = assigned_target(node) {
                        self.add_names(target, &mut names);
                    }
                }
                names
            })
            .contains(name)
    }

    fn add_names(&self, target: Node<'_>, names: &mut std::collections::HashSet<String>) {
        let mut cursor = target.walk();
        let mut pending = vec![target];
        while let Some(node) = pending.pop() {
            match node.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => {
                    names.insert(self.text(node));
                }
                "member_expression" | "subscript_expression" => {}
                _ => pending.extend(node.named_children(&mut cursor)),
            }
        }
    }
}

/// Where the body of a function declares the name `binding` is: the
/// declaration, and the part of it that is this name's.
pub(super) fn declared_in<'t>(
    function: Node<'t>,
    binding: Node<'_>,
) -> Option<(Node<'t>, Node<'t>)> {
    let holds = |node: &Node<'_>| node.byte_range().contains(&binding.start_byte());
    let mut cursor = function.walk();
    let declaration = block_of(function)?
        .named_children(&mut cursor)
        .find(holds)?;
    if declaration.kind() == "function_declaration" {
        return Some((declaration, declaration));
    }
    let mut cursor = declaration.walk();
    let declarator = declaration.named_children(&mut cursor).find(holds)?;
    Some((declaration, declarator))
}

fn pattern_of(parameter: Node<'_>) -> Option<Node<'_>> {
    parameter.child_by_field_name("pattern")
}

fn block_of(function: Node<'_>) -> Option<Node<'_>> {
    function
        .child_by_field_name("body")
        .filter(|body| body.kind() == "statement_block")
}

/// The expression whose value every call of a function gives, unless it throws.
fn only_result(function: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = function.walk();
    if function
        .children(&mut cursor)
        .any(|child| matches!(child.kind(), "async" | "*" | "get" | "set"))
    {
        return None;
    }
    let Some(body) = block_of(function) else {
        return function.child_by_field_name("body");
    };
    let is_code = |node: &Node<'_>| node.kind() != "comment";
    let last = body.named_children(&mut cursor).filter(is_code).last()?;
    let is_own = |node: Node<'_>| {
        !is_function_like(node.kind()) && !matches!(node.kind(), "generator_function")
    };
    let returns = nodes_of(body, is_own)?
        .into_iter()
        .filter(|node| node.kind() == "return_statement")
        .count();
    if last.kind() != "return_statement" || returns != 1 {
        return None;
    }
    last.named_children(&mut cursor).find(is_code)
}

/// The nodes in `root`, itself included, without those below one that is not
/// `entered`. `None` for more than [`LARGEST`].
fn nodes_of<'t>(root: Node<'t>, entered: impl Fn(Node<'t>) -> bool) -> Option<Vec<Node<'t>>> {
    let mut nodes = vec![root];
    let mut cursor = root.walk();
    let mut at = 0;
    while let Some(node) = nodes.get(at).copied() {
        if at == 0 || entered(node) {
            nodes.extend(node.named_children(&mut cursor));
        }
        if nodes.len() > LARGEST {
            return None;
        }
        at += 1;
    }
    Some(nodes)
}

/// Whether an expression is a name or a member of one, `urls.orders.items`.
///
/// `"/x" + url<T>(id)` is a call of `"/x" + url` to the grammar, and is not.
pub(super) fn is_path(callee: Node<'_>) -> bool {
    let mut node = unwrap_typescript_value(callee);
    while matches!(node.kind(), "member_expression" | "subscript_expression") {
        let Some(object) = node.child_by_field_name("object") else {
            return false;
        };
        node = unwrap_typescript_value(object);
    }
    node.kind() == "identifier"
}
