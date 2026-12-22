//! Where a wrapper's code passes the URL it is given (#246).
//!
//! `http.get('/orders')` may be sent on an axios instance's base when `http`
//! is the project's own object around one. That is not a question of whether
//! its code touches an instance: a `fetch` wrapper that signs the user out on
//! a 401 does, and sends its request to the bare path all the same. It is a
//! question of what the URL is passed to.
//!
//! For each member of a module-scope declaration that is a function, this
//! follows its parameters through the function and records every call one of
//! them reaches, position by position; the resolver follows those calls into
//! other declarations and modules.
//!
//! The reading is by name and in no order: a local holds a parameter if any
//! assignment gives it one. Every approximation is on the side of passing the
//! URL on, so that what is not recorded was not passed. Where the URL is
//! stored outside the function, the function says so
//! ([`AxiosMember::keeps`]), and nothing is concluded from its calls.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::{Walker, has_keyword_child, is_function_like, string_content, unwrap_typescript_value};
use crate::model::{AxiosBinding, AxiosMember, AxiosPass};

/// Parameters, or argument positions, as a set of bits. A position past the
/// last bit shares it.
type Positions = u32;

const ALL: Positions = Positions::MAX;

/// How many positions a spread argument is taken to fill.
const SPREAD: usize = 8;

fn position(index: usize) -> Positions {
    1 << index.min(31)
}

/// What a declaration is, as far as a call on it is concerned.
#[derive(Default)]
pub(super) struct Shape {
    /// Another declaration it stands for: its class, for `new Http()`.
    pub(super) of: Option<String>,
    /// Its functions, by the name they are called through.
    pub(super) members: Vec<AxiosMember>,
    /// Whether it holds anything else, which may keep what a call gives it.
    pub(super) data: bool,
}

/// A name of the module's that some code uses, and the members read from it.
struct Reference<'s> {
    name: &'s str,
    path: Vec<String>,
    /// Whether what is used is the result of calling it.
    result: bool,
}

/// What a callee is, under its member accesses.
enum Root<'s, 't> {
    This,
    Name(&'s str, Node<'t>),
    Other,
}

/// Something in a function that gives a name, or code outside, a value.
enum Event {
    /// `const a = value`, `a = value`, `a.b = value`, `for (const a of value)`.
    Give {
        names: Vec<String>,
        value: usize,
    },
    /// `this.a = value`, `kept[value] = …`: held outside the function.
    Keep {
        value: usize,
    },
    Call(Call),
}

struct Call {
    callee: usize,
    /// Each argument, and whether it is a spread.
    args: Vec<(usize, bool)>,
    /// The parameters of each function written in the call, with the argument
    /// it is in; `None` for the callee itself.
    callbacks: Vec<(Option<usize>, Vec<String>)>,
}

/// One function, its nodes in source order.
struct Function<'w, 's, 't> {
    walker: &'w Walker<'s>,
    known: &'w HashSet<String>,
    nodes: Vec<Node<'t>>,
    parents: Vec<usize>,
    /// The index after each node's last descendant.
    ends: Vec<usize>,
    /// The nodes that read a name, with it.
    reads: Vec<(usize, &'s str)>,
    /// Calls of the global `fetch`: where a request that has no base is sent,
    /// and whose result is a response.
    fetches: HashSet<usize>,
    /// Names bound in the function.
    locals: HashSet<String>,
    /// What each local was given, as nodes.
    origins: HashMap<String, Vec<usize>>,
    /// Functions bound to a local name: the name, and their parameters.
    named: Vec<(String, Vec<String>)>,
    /// The parameters each local may hold.
    holds: HashMap<String, Positions>,
    /// The parameters each node may hold, by its index.
    masks: Vec<Positions>,
}

impl<'s> Walker<'s> {
    fn slice(&self, node: Node<'_>) -> &'s str {
        node.utf8_text(self.source.as_bytes()).unwrap_or_default()
    }

    /// The functions `declaration` can be called through, and where each
    /// passes its parameters.
    pub(super) fn axios_shape(
        &self,
        name: &str,
        declaration: Node<'_>,
        known: &HashSet<String>,
    ) -> Shape {
        let value = unwrap_typescript_value(declaration);
        let mut shape = Shape::default();
        match value.kind() {
            kind if is_function_like(kind) || kind == "generator_function" => {
                shape.members.extend(self.member(name, "", value, known));
            }
            "object" => self.object_shape(name, value, known, &mut shape),
            "class" | "class_declaration" | "abstract_class_declaration" => {
                self.class_shape(name, value, known, &mut shape);
            }
            "identifier" => shape.of = Some(self.text(value)),
            "new_expression" => {
                let class = value
                    .child_by_field_name("constructor")
                    .filter(|class| class.kind() == "identifier")
                    .map(|class| self.text(class))
                    .filter(|class| known.contains(class));
                // An instance given to the constructor is one its methods may
                // use, and which of them does is not followed.
                let given = value.child_by_field_name("arguments").is_some_and(|args| {
                    let mut names = Vec::new();
                    super::collect_identifiers(args, self.source, &mut names);
                    names.iter().any(|name| known.contains(name))
                });
                shape.data = class.is_none();
                shape.of = class.filter(|_| !given);
            }
            "string" | "template_string" | "number" | "true" | "false" | "null" | "regex"
            | "undefined" => {}
            _ => shape.data = true,
        }
        shape
    }

    fn member(
        &self,
        owner: &str,
        name: &str,
        function: Node<'_>,
        known: &HashSet<String>,
    ) -> Option<AxiosMember> {
        Some(Function::read(self, known, function)?.passes(owner, name))
    }

    fn object_shape(
        &self,
        owner: &str,
        object: Node<'_>,
        known: &HashSet<String>,
        shape: &mut Shape,
    ) {
        let mut repeated = HashSet::new();
        let mut cursor = object.walk();
        for entry in object.named_children(&mut cursor) {
            let member = match entry.kind() {
                "comment" => continue,
                "method_definition" if !is_accessor(entry) => entry
                    .child_by_field_name("name")
                    .and_then(|key| self.key(key))
                    .and_then(|key| self.member(owner, &key, entry, known)),
                "shorthand_property_identifier" => {
                    let name = self.text(entry);
                    known
                        .contains(&name)
                        .then(|| forwards(&name, name.clone(), Vec::new()))
                }
                "pair" => entry
                    .child_by_field_name("key")
                    .and_then(|key| self.key(key))
                    .zip(entry.child_by_field_name("value"))
                    .and_then(|(key, value)| self.property(owner, &key, value, known)),
                _ => None,
            };
            match member {
                Some(member) => {
                    if shape.members.iter().any(|other| other.name == member.name) {
                        repeated.insert(member.name.clone());
                    }
                    shape.members.push(member);
                }
                None => shape.data = true,
            }
        }
        // Which of two properties of one name is left depends on their order.
        shape.data |= !repeated.is_empty();
        shape.members.retain(|m| !repeated.contains(&m.name));
    }

    fn class_shape(
        &self,
        owner: &str,
        class: Node<'_>,
        known: &HashSet<String>,
        shape: &mut Shape,
    ) {
        let Some(body) = class.child_by_field_name("body") else {
            return;
        };
        let mut repeated = HashSet::new();
        let mut cursor = body.walk();
        for entry in body.named_children(&mut cursor) {
            let key = entry
                .child_by_field_name("name")
                .and_then(|key| self.key(key));
            let member = match (entry.kind(), key) {
                // An overload's signature, or an abstract method, has no code.
                ("comment" | "decorator" | "method_signature" | "abstract_method_signature", _) => {
                    continue;
                }
                ("method_definition", Some(key)) if !is_accessor(entry) => {
                    self.member(owner, &key, entry, known)
                }
                ("public_field_definition", Some(key)) => entry
                    .child_by_field_name("value")
                    .and_then(|value| self.property(owner, &key, value, known)),
                _ => None,
            };
            match member {
                Some(member) => {
                    if shape.members.iter().any(|other| other.name == member.name) {
                        repeated.insert(member.name.clone());
                    }
                    shape.members.push(member);
                }
                None => shape.data = true,
            }
        }
        shape.data |= !repeated.is_empty();
        shape.members.retain(|m| !repeated.contains(&m.name));
    }

    /// A property that is a function, or another declaration's name.
    fn property(
        &self,
        owner: &str,
        key: &str,
        value: Node<'_>,
        known: &HashSet<String>,
    ) -> Option<AxiosMember> {
        let value = unwrap_typescript_value(value);
        if is_function_like(value.kind()) || value.kind() == "generator_function" {
            return self.member(owner, key, value, known);
        }
        match self.root(value) {
            (Root::Name(name, _), path) if known.contains(name) => {
                Some(forwards(key, name.to_owned(), path))
            }
            _ => None,
        }
    }

    fn key(&self, key: Node<'_>) -> Option<String> {
        match key.kind() {
            "property_identifier" | "private_property_identifier" => Some(self.text(key)),
            "string" => Some(string_content(key, self.source)),
            _ => None,
        }
    }

    /// The root of a chain of member accesses, and the members, outermost
    /// last.
    fn root<'t>(&self, node: Node<'t>) -> (Root<'s, 't>, Vec<String>) {
        let mut path = Vec::new();
        let mut current = unwrap_typescript_value(node);
        while current.kind() == "member_expression" {
            let (Some(object), Some(property)) = (
                current.child_by_field_name("object"),
                current.child_by_field_name("property"),
            ) else {
                return (Root::Other, path);
            };
            path.push(self.text(property));
            current = unwrap_typescript_value(object);
        }
        path.reverse();
        let root = match current.kind() {
            "this" => Root::This,
            "identifier" => Root::Name(self.slice(current), current),
            _ => Root::Other,
        };
        (root, path)
    }
}

/// `get name() { … }`: what reading the member gives is not read here.
fn is_accessor(method: Node<'_>) -> bool {
    has_keyword_child(method, "get") || has_keyword_child(method, "set")
}

/// A member that is another function: each argument goes where it was given.
fn forwards(name: &str, to: String, path: Vec<String>) -> AxiosMember {
    AxiosMember {
        name: name.to_owned(),
        passes: vec![AxiosPass {
            to,
            path,
            positions: (0..SPREAD).map(position).collect(),
            whole: false,
        }],
        keeps: 0,
        library: false,
        based: false,
    }
}

/// The names a pattern binds. A default value and a type use names, and bind
/// none.
fn bound_names(pattern: Node<'_>, source: &str, out: &mut Vec<String>) {
    let mut stack = vec![pattern];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                out.push(
                    node.utf8_text(source.as_bytes())
                        .unwrap_or_default()
                        .to_owned(),
                );
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                stack.extend(node.child_by_field_name("left"));
            }
            "pair_pattern" => stack.extend(node.child_by_field_name("value")),
            "required_parameter" | "optional_parameter" => {
                stack.extend(node.child_by_field_name("pattern"));
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                let mut cursor = node.walk();
                stack.extend(node.named_children(&mut cursor));
            }
            _ => {}
        }
    }
}

/// A function's parameters, one node each.
fn parameters(function: Node<'_>) -> Vec<Node<'_>> {
    if let Some(single) = function.child_by_field_name("parameter") {
        return vec![single];
    }
    let Some(list) = function.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut cursor = list.walk();
    list.named_children(&mut cursor)
        .filter(|node| {
            node.kind() != "comment"
                // `this: Window` declares a type, and takes no argument.
                && node
                    .child_by_field_name("pattern")
                    .is_none_or(|pattern| pattern.kind() != "this")
        })
        .collect()
}

impl<'w, 's, 't> Function<'w, 's, 't> {
    /// Reads `function`; `None` when it has no code, or renders: a component is
    /// not called with a URL, and is usually most of its file.
    fn read(walker: &'w Walker<'s>, known: &'w HashSet<String>, root: Node<'t>) -> Option<Self> {
        root.child_by_field_name("body")?;
        let mut read = Self {
            walker,
            known,
            nodes: Vec::new(),
            parents: Vec::new(),
            ends: Vec::new(),
            reads: Vec::new(),
            fetches: HashSet::new(),
            locals: HashSet::new(),
            origins: HashMap::new(),
            named: Vec::new(),
            holds: HashMap::new(),
            masks: Vec::new(),
        };
        read.index(root).then_some(read)
    }

    /// Lists the nodes under `root` in source order. `false` when one is JSX.
    fn index(&mut self, root: Node<'t>) -> bool {
        let mut stack = vec![(root, 0)];
        while let Some((node, parent)) = stack.pop() {
            let at = self.nodes.len();
            self.nodes.push(node);
            self.parents.push(parent);
            match node.kind() {
                "identifier" | "shorthand_property_identifier" => {
                    self.reads.push((at, self.walker.slice(node)));
                }
                "jsx_element" | "jsx_self_closing_element" => return false,
                _ => {}
            }
            let mut cursor = node.walk();
            let children: Vec<_> = node.named_children(&mut cursor).collect();
            stack.extend(children.into_iter().rev().map(|child| (child, at)));
        }
        self.ends = (1..=self.nodes.len()).collect();
        for at in (1..self.nodes.len()).rev() {
            let parent = self.parents[at];
            self.ends[parent] = self.ends[parent].max(self.ends[at]);
        }
        self.masks = vec![0; self.nodes.len()];
        true
    }

    fn children(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        let mut next = at + 1;
        std::iter::from_fn(move || {
            let child = (next < self.ends[at]).then_some(next)?;
            next = self.ends[child];
            Some(child)
        })
    }

    fn field(&self, at: usize, name: &str) -> Option<usize> {
        let node = self.nodes[at].child_by_field_name(name)?;
        self.children(at).find(|child| self.nodes[*child] == node)
    }

    fn names(&self, pattern: Node<'_>) -> Vec<String> {
        let mut names = Vec::new();
        bound_names(pattern, self.walker.source, &mut names);
        names
    }

    fn parameter_names(&self, function: Node<'_>) -> Vec<String> {
        parameters(function)
            .into_iter()
            .flat_map(|parameter| self.names(parameter))
            .collect()
    }

    /// Whether `name`, read at `node`, is the module's rather than a local.
    fn is_module(&self, name: &str, node: Node<'_>) -> bool {
        self.known.contains(name)
            && !(self.locals.contains(name) && self.walker.is_shadowed(name, node))
    }

    /// Where the function passes its parameters.
    fn passes(mut self, owner: &str, name: &str) -> AxiosMember {
        let events = self.events();
        self.settle(&events);
        let mut member = AxiosMember {
            name: name.to_owned(),
            passes: Vec::new(),
            keeps: 0,
            library: false,
            based: false,
        };
        for event in &events {
            match event {
                Event::Give { .. } => {}
                Event::Keep { value } => member.keeps |= self.masks[*value],
                Event::Call(call) => self.pass(call, owner, &mut member),
            }
        }
        if member.library {
            let source = self.walker.source;
            member.based = self.nodes.iter().any(|node| match node.kind() {
                "property_identifier" | "shorthand_property_identifier" => {
                    self.walker.slice(*node) == "baseURL"
                }
                "string" => string_content(*node, source) == "baseURL",
                _ => false,
            });
        }
        let creates_based = |node: &Node<'t>| {
            node.kind() == "call_expression"
                && matches!(
                    self.walker.created(*node),
                    Some(AxiosBinding::Created { base }) if base.as_deref() != Some("")
                )
        };
        member.based |= self.walker.imports_library() && self.nodes.iter().any(creates_based);
        member
    }

    /// Reads the function once: what binds a name, stores a value or calls.
    fn events(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        let root = self.nodes[0];
        for (index, parameter) in parameters(root).into_iter().enumerate() {
            let rest = parameter
                .child_by_field_name("pattern")
                .is_some_and(|pattern| pattern.kind() == "rest_pattern");
            let bits = if rest {
                ALL << index.min(31)
            } else {
                position(index)
            };
            for name in self.names(parameter) {
                *self.holds.entry(name).or_default() |= bits;
            }
        }
        self.holds.insert("arguments".to_owned(), ALL);
        for at in 0..self.nodes.len() {
            let node = self.nodes[at];
            let kind = node.kind();
            match kind {
                "required_parameter" | "optional_parameter" => {
                    // Its default, and those within a pattern, are what it
                    // holds when nothing is passed.
                    for name in self.names(node) {
                        self.origins.entry(name.clone()).or_default().push(at);
                        self.locals.insert(name);
                    }
                }
                "variable_declarator" => {
                    let Some(pattern) = node.child_by_field_name("name") else {
                        continue;
                    };
                    let names = self.names(pattern);
                    self.locals.extend(names.iter().cloned());
                    if let Some(value) = self.field(at, "value") {
                        self.give(names, value, &mut events);
                    }
                }
                "for_in_statement" => {
                    if let (Some(left), Some(value)) =
                        (node.child_by_field_name("left"), self.field(at, "right"))
                    {
                        let names = self.names(left);
                        self.locals.extend(names.iter().cloned());
                        self.give(names, value, &mut events);
                    }
                }
                "catch_clause" => {
                    if let Some(parameter) = node.child_by_field_name("parameter") {
                        let names = self.names(parameter);
                        self.locals.extend(names);
                    }
                }
                "assignment_expression" | "augmented_assignment_expression" => {
                    self.assign(at, &mut events);
                }
                "call_expression" | "new_expression" => {
                    if let Some(call) = self.call(at) {
                        events.push(Event::Call(call));
                    }
                }
                _ if at > 0 && (is_function_like(kind) || kind == "generator_function") => {
                    self.nested(at);
                }
                _ => {}
            }
        }
        // An arrow's bare parameter has no node of its own kind.
        let bare: Vec<String> = self
            .nodes
            .iter()
            .filter_map(|node| node.child_by_field_name("parameter"))
            .flat_map(|parameter| self.names(parameter))
            .collect();
        self.locals.extend(bare);
        // A name assigned and never bound here is the module's, or a global.
        events
            .into_iter()
            .map(|event| match event {
                Event::Give { names, value }
                    if names.iter().any(|name| !self.locals.contains(name)) =>
                {
                    Event::Keep { value }
                }
                event => event,
            })
            .collect()
    }

    fn give(&mut self, names: Vec<String>, value: usize, events: &mut Vec<Event>) {
        for name in &names {
            self.origins.entry(name.clone()).or_default().push(value);
        }
        events.push(Event::Give { names, value });
    }

    fn assign(&mut self, at: usize, events: &mut Vec<Event>) {
        let (Some(left), Some(value)) = (self.field(at, "left"), self.field(at, "right")) else {
            return;
        };
        let target = unwrap_typescript_value(self.nodes[left]);
        match target.kind() {
            "identifier" | "object_pattern" | "array_pattern" => {
                let names = self.names(target);
                self.give(names, value, events);
            }
            _ => {
                // `config.url = u`, `kept[u] = …`: the object holds it.
                let mut object = target;
                while let Some(inner) = object.child_by_field_name("object") {
                    object = unwrap_typescript_value(inner);
                }
                if object.kind() == "identifier" {
                    let name = self.walker.text(object);
                    self.give(vec![name.clone()], value, events);
                    events.push(Event::Give {
                        names: vec![name],
                        value: left,
                    });
                } else {
                    events.push(Event::Keep { value });
                    events.push(Event::Keep { value: left });
                }
            }
        }
    }

    fn call(&mut self, at: usize) -> Option<Call> {
        let node = self.nodes[at];
        let callee = self
            .field(at, "function")
            .or_else(|| self.field(at, "constructor"))?;
        if node.kind() == "call_expression"
            && self
                .walker
                .callee_shape(self.nodes[callee])
                .is_some_and(|shape| self.walker.is_global_fetch(&shape, node))
        {
            self.fetches.insert(at);
            return None;
        }
        let arguments = self.field(at, "arguments");
        let args = arguments.map_or_else(Vec::new, |arguments| {
            self.children(arguments)
                .filter(|child| self.nodes[*child].kind() != "comment")
                .map(|child| (child, self.nodes[child].kind() == "spread_element"))
                .collect()
        });
        let callbacks = self.callbacks(callee, &args);
        Some(Call {
            callee,
            args,
            callbacks,
        })
    }

    /// The functions written directly in a call: an argument, one in an object
    /// or array that is an argument, or the callee.
    fn callbacks(
        &self,
        callee: usize,
        args: &[(usize, bool)],
    ) -> Vec<(Option<usize>, Vec<String>)> {
        let mut found = Vec::new();
        let starts = args
            .iter()
            .enumerate()
            .map(|(index, (at, _))| (Some(index), *at))
            .chain([(None, callee)]);
        for (index, start) in starts {
            let mut stack = vec![start];
            while let Some(at) = stack.pop() {
                let kind = self.nodes[at].kind();
                if is_function_like(kind) || kind == "generator_function" {
                    found.push((index, self.parameter_names(self.nodes[at])));
                } else if holds_as_is(kind) {
                    stack.extend(self.children(at));
                }
            }
        }
        found
    }

    /// Notes what a nested function's parameters hold when no call it is
    /// written in says: those of a named one, what it is called with; those of
    /// any other, anything.
    fn nested(&mut self, at: usize) {
        let node = self.nodes[at];
        let names = self.parameter_names(node);
        self.locals.extend(names.iter().cloned());
        if let Some(name) = node
            .child_by_field_name("name")
            .filter(|_| node.kind() != "method_definition")
        {
            let name = self.walker.text(name);
            self.locals.insert(name.clone());
            self.named.push((name, names));
            return;
        }
        let mut child = at;
        loop {
            let parent = self.parents[child];
            let kind = self.nodes[parent].kind();
            if holds_as_is(kind) {
                child = parent;
                continue;
            }
            let value = |field| self.nodes[parent].child_by_field_name(field);
            match kind {
                // The call's callbacks.
                "arguments" => return,
                "call_expression" if value("function") == Some(self.nodes[child]) => return,
                "variable_declarator" if value("value") == Some(self.nodes[child]) => {
                    if let Some(name) = value("name").filter(|n| n.kind() == "identifier") {
                        let name = self.walker.text(name);
                        self.named.push((name, names));
                        return;
                    }
                }
                _ => {}
            }
            break;
        }
        for name in names {
            self.holds.insert(name, ALL);
        }
    }

    /// Follows the parameters until no local holds one it did not.
    fn settle(&mut self, events: &[Event]) {
        // What each local function is called with.
        let mut called: HashMap<String, Positions> = HashMap::new();
        loop {
            self.mark();
            let mut given: Vec<(String, Positions)> = Vec::new();
            let mut calls: Vec<(String, Positions)> = Vec::new();
            for event in events {
                match event {
                    Event::Give { names, value } => {
                        given.extend(names.iter().map(|n| (n.clone(), self.masks[*value])));
                    }
                    Event::Keep { .. } => {}
                    Event::Call(call) => self.spread(call, &mut given, &mut calls),
                }
            }
            let mut changed = false;
            for (name, mask) in calls {
                let known = called.entry(name).or_default();
                changed |= *known | mask != *known;
                *known |= mask;
            }
            for (name, parameters) in &self.named {
                let mask = called.get(name).copied().unwrap_or_default();
                given.extend(parameters.iter().map(|p| (p.clone(), mask)));
            }
            for (name, mask) in given {
                if mask == 0 {
                    continue;
                }
                let known = self.holds.entry(name).or_default();
                changed |= *known | mask != *known;
                *known |= mask;
            }
            if !changed {
                return;
            }
        }
    }

    /// Computes what every node holds: what the names under it do, except
    /// through a `fetch`, whose result is a response.
    fn mark(&mut self) {
        self.masks.fill(0);
        for (at, name) in &self.reads {
            self.masks[*at] = self.holds.get(*name).copied().unwrap_or_default();
        }
        for at in (1..self.nodes.len()).rev() {
            if self.fetches.contains(&at) {
                self.masks[at] = 0;
            }
            self.masks[self.parents[at]] |= self.masks[at];
        }
    }

    /// What a call that is given a parameter may give it to in turn: its
    /// callbacks, and the locals passed beside it or called on, which it may
    /// change.
    fn spread(
        &self,
        call: &Call,
        given: &mut Vec<(String, Positions)>,
        calls: &mut Vec<(String, Positions)>,
    ) {
        let callee = self.masks[call.callee];
        let args = call
            .args
            .iter()
            .fold(0, |all, (at, _)| all | self.masks[*at]);
        if callee | args == 0 {
            return;
        }
        let beside = |index: Option<usize>| {
            call.args
                .iter()
                .enumerate()
                .filter(|(other, _)| Some(*other) != index)
                .fold(
                    if index.is_some() { callee } else { 0 },
                    |all, (_, (at, _))| all | self.masks[*at],
                )
        };
        for (index, names) in &call.callbacks {
            let mask = beside(*index);
            given.extend(names.iter().map(|name| (name.clone(), mask)));
        }
        for (index, (at, _)) in call.args.iter().enumerate() {
            let node = unwrap_typescript_value(self.nodes[*at]);
            if node.kind() == "identifier" {
                let name = self.walker.text(node);
                if self.locals.contains(&name) {
                    let mask = beside(Some(index));
                    calls.push((name.clone(), mask));
                    given.push((name, mask));
                }
            }
        }
        if let (Root::Name(name, _), path) = self.walker.root(self.nodes[call.callee]) {
            if self.locals.contains(name) {
                if path.is_empty() {
                    calls.push((name.to_owned(), args));
                } else {
                    given.push((name.to_owned(), args));
                }
            }
        }
    }

    /// Records what a call passes a parameter to.
    fn pass(&self, call: &Call, owner: &str, member: &mut AxiosMember) {
        let callee = self.masks[call.callee];
        let args = call
            .args
            .iter()
            .fold(0, |all, (at, _)| all | self.masks[*at]);
        let total = callee | args;
        if total == 0 {
            return;
        }
        let mut positions = Vec::new();
        for (at, spread) in &call.args {
            let mask = self.masks[*at];
            let fills = if *spread { SPREAD } else { 1 };
            positions.extend(std::iter::repeat_n(mask, fills));
        }
        let (root, path) = self.walker.root(self.nodes[call.callee]);
        // What may be called, when it is not a name of the module's.
        let mut leads = Vec::new();
        match root {
            Root::This => add(member, owner, path, positions, false),
            Root::Name(name, node) if self.is_module(name, node) => {
                if self.walker.bound_to_http_client(name) {
                    member.library = true;
                } else {
                    add(member, name, path, positions, false);
                }
            }
            // The URL may be in the receiver alone: `response.json()`, or a
            // request built and then sent. The call that put it there is
            // recorded where it is, so only what it was not given is added.
            Root::Name(..) | Root::Other => {
                leads = self.references(vec![(call.callee, true)], args != 0);
            }
        }
        for reference in leads {
            self.add_reference(reference, true, owner, total, member);
        }
        // What is passed beside the URL may be called with it.
        let beside = call.args.iter().map(|(at, _)| (*at, false)).collect();
        for reference in self.references(beside, false) {
            let whole = reference.result;
            self.add_reference(reference, whole, owner, total, member);
        }
    }

    fn add_reference(
        &self,
        reference: Reference<'s>,
        whole: bool,
        owner: &str,
        mask: Positions,
        member: &mut AxiosMember,
    ) {
        let Reference { name, path, .. } = reference;
        if name == "this" {
            add(member, owner, Vec::new(), vec![mask], true);
        } else if self.walker.bound_to_http_client(name) {
            member.library = true;
        } else if whole {
            add(member, name, path, vec![mask], true);
        } else {
            add(member, name, path, vec![mask; SPREAD], false);
        }
    }

    /// The module's names that the values at `stack` may be or hold, `this`
    /// among them, through any local. Each value comes with whether it is only
    /// what something else gave, and then what it holds of it is not followed.
    ///
    /// Not those in a nested function, whose calls are recorded as themselves;
    /// in request headers, which hold text; nor, unless `given`, those of a
    /// call that was passed a parameter, also recorded as itself.
    fn references(&self, mut stack: Vec<(usize, bool)>, given: bool) -> Vec<Reference<'s>> {
        let mut out = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some((at, result)) = stack.pop() {
            let node = self.nodes[at];
            let kind = node.kind();
            if is_function_like(kind)
                || kind == "generator_function"
                || self.fetches.contains(&at)
                || self.is_headers(node)
            {
                continue;
            }
            let (root, path) = match kind {
                "call_expression" | "new_expression" => {
                    if given || self.masks[at] == 0 {
                        stack.extend(self.children(at).map(|child| (child, true)));
                    }
                    continue;
                }
                "member_expression" | "identifier" => self.walker.root(node),
                "shorthand_property_identifier" => {
                    (Root::Name(self.walker.slice(node), node), Vec::new())
                }
                "this" | "super" => (Root::This, Vec::new()),
                _ => {
                    stack.extend(self.children(at).map(|child| (child, result)));
                    continue;
                }
            };
            match root {
                Root::This => out.push(Reference {
                    name: "this",
                    path,
                    result: true,
                }),
                Root::Name(name, node) if self.is_module(name, node) => {
                    out.push(Reference { name, path, result });
                }
                Root::Name(name, _) => {
                    if seen.insert(name) {
                        let origins = self.origins.get(name).into_iter().flatten();
                        stack.extend(origins.map(|origin| (*origin, true)));
                    }
                }
                Root::Other => {
                    stack.extend(self.children(at).map(|child| (child, true)));
                }
            }
        }
        out
    }

    /// `headers: { … }` in a request's options.
    fn is_headers(&self, node: Node<'_>) -> bool {
        node.kind() == "pair"
            && node
                .child_by_field_name("key")
                .and_then(|key| self.walker.key(key))
                .is_some_and(|key| key == "headers")
    }
}

/// Whether a node of this kind holds the value within it unchanged.
fn holds_as_is(kind: &str) -> bool {
    matches!(
        kind,
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "object"
            | "pair"
            | "array"
    )
}

fn add(member: &mut AxiosMember, to: &str, path: Vec<String>, positions: Vec<u32>, whole: bool) {
    let pass = AxiosPass {
        to: to.to_owned(),
        path,
        positions,
        whole,
    };
    if !member.passes.contains(&pass) {
        member.passes.push(pass);
    }
}
