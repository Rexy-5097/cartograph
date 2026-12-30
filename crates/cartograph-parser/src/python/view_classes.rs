//! The HTTP methods a class defines, for a view made of one (#343).
//!
//! ```text
//! class Orders(LoginRequiredMixin, View):
//!     http_method_names = ["get", "post"]
//!     def get(self, request): ...
//! ```
//!
//! Django and Flask call the method of the view that is named like the
//! request's, so a class that has no `post`, its own or inherited, does not
//! serve a `POST`. That is only so when nothing else can give it one. What may
//! is looked for here, so that the resolver never takes "not seen" for "not
//! there": a class is [settled](ClassMethods::is_settled) or left alone.

use std::collections::BTreeSet;

use tree_sitter::Node;

use super::{Walker, literal_text, unwrap_python_value};
use crate::model::{Callee, ClassMethods, HttpMethodHint, MethodNames};
use crate::syntax::{parent_of, span_of};

/// What a class body binds to choose, or to make, the method that answers a
/// request by itself.
const CHOOSES: [&str; 8] = [
    "__getattr__",
    "__getattribute__",
    "__init_subclass__",
    "__new__",
    "as_view",
    "dispatch",
    "http_method_not_allowed",
    "setup",
];

/// The builtins through which a class body binds names that are not written.
const BINDS_UNSEEN: [&str; 4] = ["eval", "exec", "globals", "locals"];

/// What a method that changes its own object in general goes through.
const CHANGES_ITSELF: [&str; 3] = ["__dict__", "__setattr__", "vars"];

/// The method a function called `name` answers: `get`, and not `GET`, which
/// neither framework looks for.
fn answers(name: &str) -> Option<HttpMethodHint> {
    HttpMethodHint::from_name(name).filter(|_| name.bytes().all(|b| b.is_ascii_lowercase()))
}

/// Whether an expression is the view itself, or its class.
fn is_itself(written: &str) -> bool {
    matches!(written, "self" | "cls" | "self.__class__" | "type(self)")
}

/// The last name of a dotted one.
fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Whether a name is written as those of classes are.
fn is_named_as_a_class(name: &str) -> bool {
    name.trim_start_matches('_').starts_with(char::is_uppercase)
}

/// What is read of a class body so far.
#[derive(Default)]
struct Read<'t> {
    defined: Vec<HttpMethodHint>,
    /// How often each of the two lists is spoken of, and what it is given.
    names: (usize, Option<Node<'t>>),
    methods: (usize, Option<Node<'t>>),
    may_get_others: bool,
}

impl<'t> Read<'t> {
    /// `name` is bound, or read, in the class body itself.
    fn in_the_body(&mut self, name: &str) {
        match name {
            "http_method_names" => self.names.0 += 1,
            "methods" => self.methods.0 += 1,
            _ => {
                self.defined.extend(answers(name));
                self.may_get_others |= CHOOSES.contains(&name) || BINDS_UNSEEN.contains(&name);
            }
        }
    }

    /// `self.name = …`, or the like.
    fn on_itself(&mut self, name: &str) {
        self.may_get_others |=
            answers(name).is_some() || CHOOSES.contains(&name) || name == "__class__";
    }

    /// The value of a list that the class body states as a whole, once.
    fn is_given(&mut self, name: &str, value: Option<Node<'t>>) {
        match name {
            "http_method_names" => self.names.1 = value,
            "methods" => self.methods.1 = value,
            _ => {}
        }
    }
}

impl Walker<'_, '_> {
    /// Keeps the methods that `class`, one at module level, defines.
    pub(super) fn keep_class_methods(&mut self, class: Node<'_>) {
        let (Some(name), Some(body)) = (
            class.child_by_field_name("name"),
            class.child_by_field_name("body"),
        ) else {
            return;
        };
        if !self.scope.is_empty() {
            return;
        }
        let read = self.read_class_body(body);
        let mut methods = Vec::new();
        for method in read.defined {
            if !methods.contains(&method) {
                methods.push(method);
            }
        }
        let found = ClassMethods {
            line: span_of(class, self.source).start_line,
            methods,
            http_method_names: self.stated_names(read.names, true),
            stated: self.stated_names(read.methods, false),
            is_settled: !read.may_get_others
                // `classes_handed_on` holds no other name.
                && is_named_as_a_class(self.slice(name))
                && self.is_decorated_in_known_ways(class),
        };
        self.analysis.module_facts.class_methods.push(found);
    }

    fn read_class_body<'t>(&self, body: Node<'t>) -> Read<'t> {
        let mut read = Read::default();
        let mut cursor = body.walk();
        for statement in body.named_children(&mut cursor) {
            let only = statement.named_child(0);
            let stated = only
                .filter(|n| statement.kind() == "expression_statement" && n.kind() == "assignment");
            if let Some(stated) = stated {
                let left = stated.child_by_field_name("left");
                let left = left.filter(|left| left.kind() == "identifier");
                let name = left.map_or("", |left| self.slice(left));
                read.is_given(name, stated.child_by_field_name("right"));
            }
        }
        // A node, and whether it runs in the class body and not in a function
        // or in a class of its own.
        let mut left = vec![(body, true)];
        while let Some((node, in_body)) = left.pop() {
            match node.kind() {
                "identifier" => {
                    let name = self.slice(node);
                    if in_body {
                        read.in_the_body(name);
                    }
                    read.may_get_others |= CHANGES_ITSELF.contains(&name);
                    continue;
                }
                "function_definition" | "class_definition" => {
                    if let (Some(name), true) = (node.child_by_field_name("name"), in_body) {
                        read.in_the_body(self.slice(name));
                    }
                    left.extend(node.child_by_field_name("body").map(|body| (body, false)));
                    continue;
                }
                "attribute" => {
                    let part = |field| node.child_by_field_name(field);
                    let (Some(object), Some(name)) = (part("object"), part("attribute")) else {
                        continue;
                    };
                    let name = self.slice(name);
                    read.may_get_others |= CHANGES_ITSELF.contains(&name);
                    if matches!(name, "http_method_names" | "methods")
                        && (in_body || is_itself(self.slice(object)))
                    {
                        read.in_the_body(name);
                    }
                    left.push((object, in_body));
                    continue;
                }
                "keyword_argument" => {
                    let value = node.child_by_field_name("value");
                    left.extend(value.map(|value| (value, in_body)));
                    continue;
                }
                "assignment" | "augmented_assignment" => {
                    for name in self.set_on_itself(node.child_by_field_name("left")) {
                        read.on_itself(name);
                    }
                }
                "call" => read.may_get_others |= self.sets_what_is_not_known(node),
                _ => {}
            }
            left.extend(node.named_children(&mut cursor).map(|n| (n, in_body)));
        }
        read
    }

    /// The attributes that `self.post = …` or `self.a, self.b = …` sets.
    fn set_on_itself(&self, target: Option<Node<'_>>) -> Vec<&str> {
        let mut found = Vec::new();
        let mut left: Vec<Node<'_>> = target.into_iter().collect();
        while let Some(node) = left.pop() {
            match node.kind() {
                "attribute" => {
                    let object = node.child_by_field_name("object");
                    if object.is_some_and(|object| is_itself(self.slice(object))) {
                        let name = node.child_by_field_name("attribute");
                        found.extend(name.map(|name| self.slice(name)));
                    }
                }
                "pattern_list" | "tuple_pattern" | "list_pattern" => {
                    left.extend(node.named_children(&mut node.walk()));
                }
                _ => {}
            }
        }
        found
    }

    /// Whether `setattr(self, name, value)` may set a method: `name` is not
    /// written, or is one.
    fn sets_what_is_not_known(&self, call: Node<'_>) -> bool {
        let part = |field| call.child_by_field_name(field);
        let (Some(function), Some(arguments)) = (part("function"), part("arguments")) else {
            return false;
        };
        if self.slice(function) != "setattr" {
            return false;
        }
        let object = self.argument_at(arguments, 0, "");
        if object.is_some_and(|object| !is_itself(self.slice(object))) {
            return false;
        }
        let name = self.argument_at(arguments, 1, "");
        let name = name.and_then(|name| self.plain_string(name));
        name.is_none_or(|name| {
            let mut read = Read::default();
            read.on_itself(&name);
            read.may_get_others
        })
    }

    /// The text of a string literal that has no values in it.
    fn plain_string(&self, node: Node<'_>) -> Option<String> {
        let prefix = self.slice(node).split(['"', '\'']).next()?;
        (node.kind() == "string" && !prefix.contains(['f', 'F']))
            .then(|| literal_text(node, self.source))
    }

    /// The methods of a list that is spoken of once, where it is given. In
    /// `http_method_names` Django looks for lower-case names.
    fn stated_names(
        &self,
        (spoken_of, value): (usize, Option<Node<'_>>),
        in_lower_case: bool,
    ) -> MethodNames {
        let list = match (spoken_of, value) {
            (0, _) => return MethodNames::Absent,
            (1, Some(value)) => unwrap_python_value(value),
            _ => return MethodNames::Unread,
        };
        if !matches!(list.kind(), "list" | "tuple" | "set") {
            return MethodNames::Unread;
        }
        let mut methods = Vec::new();
        for item in list.named_children(&mut list.walk()) {
            if item.kind() == "comment" {
                continue;
            }
            // A name with an upper-case letter lets nothing through in Django.
            let name = self
                .plain_string(item)
                .filter(|name| !in_lower_case || name.bytes().all(|b| b.is_ascii_lowercase()));
            let method = name.as_deref().map(HttpMethodHint::from_name);
            match (method, name) {
                (Some(Some(method)), _) => methods.push(method),
                (_, Some(name)) if name.eq_ignore_ascii_case("trace") => {}
                _ => return MethodNames::Unread,
            }
        }
        MethodNames::Are(methods)
    }

    /// Whether every decorator of `class` is known to give it no method.
    fn is_decorated_in_known_ways(&self, class: Node<'_>) -> bool {
        let Some(around) = parent_of(class).filter(|n| n.kind() == "decorated_definition") else {
            return true;
        };
        let mut cursor = around.walk();
        let mut decorators = around
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "decorator");
        decorators.all(|decorator| {
            decorator
                .named_children(&mut decorator.walk())
                .find(|n| n.kind() != "comment")
                .is_some_and(|written| self.gives_no_method(written))
        })
    }

    /// `method_decorator(…, name="post")` puts a decorator on a method that is
    /// there. On `dispatch` it runs first and may answer by itself, so it has to
    /// be one of Django's. drf-spectacular's two only describe the class.
    fn gives_no_method(&self, decorator: Node<'_>) -> bool {
        let arguments = decorator.child_by_field_name("arguments");
        let (Some((module, name)), Some(arguments)) =
            (self.imported_function(decorator), arguments)
        else {
            return false;
        };
        match (module.as_str(), name.as_str()) {
            ("drf_spectacular.utils", "extend_schema" | "extend_schema_view") => true,
            ("django.utils.decorators", "method_decorator") => {
                let on = self.argument_at(arguments, 1, "name");
                let on = on.and_then(|on| self.plain_string(on));
                match on.as_deref() {
                    Some("dispatch") => self
                        .argument_at(arguments, 0, "decorator")
                        .is_some_and(|given| self.is_djangos_own(given)),
                    Some(name) => answers(name).is_some(),
                    None => false,
                }
            }
            _ => false,
        }
    }

    /// Whether a decorator, or each of a list of them, is imported from Django.
    fn is_djangos_own(&self, decorator: Node<'_>) -> bool {
        if matches!(decorator.kind(), "list" | "tuple") {
            let mut cursor = decorator.walk();
            let mut each = decorator.named_children(&mut cursor);
            return each.all(|one| one.kind() == "comment" || self.is_djangos_own(one));
        }
        self.imported_function(decorator)
            .is_some_and(|(module, _)| module.starts_with("django."))
    }

    /// The module and name of the imported function that `node` names or calls.
    /// `None` also when the file has another thing of that name.
    fn imported_function(&self, node: Node<'_>) -> Option<(String, String)> {
        let function = match node.kind() {
            "call" => node.child_by_field_name("function")?,
            _ => node,
        };
        let callee = self.callee_shape(function)?;
        let first = match &callee {
            Callee::Identifier { name } => name,
            Callee::Member { object, .. } => object.first()?,
        };
        let mut symbols = self.analysis.symbols.iter();
        if symbols.any(|s| s.enclosing.is_none() && s.name == *first) {
            return None;
        }
        self.imported_callee(&callee)
    }

    /// Notes the classes that `node` hands on, or changes from outside: who has
    /// the class may give it a method.
    pub(super) fn note_classes_handed_on(&mut self, node: Node<'_>) {
        match node.kind() {
            "call" => {
                let part = |field| node.child_by_field_name(field);
                let (Some(function), Some(arguments)) = (part("function"), part("arguments"))
                else {
                    return;
                };
                if matches!(self.slice(function), "super" | "isinstance" | "issubclass") {
                    return;
                }
                self.note_classes_in(arguments);
                // `X.as_view(http_method_names=[…])` serves these instead.
                let class = self.slice(function).strip_suffix(".as_view");
                if let Some(class) = class.filter(|_| self.gives_method_names(arguments)) {
                    self.note_class(class);
                }
            }
            "assignment" | "augmented_assignment" => {
                let part = |field| node.child_by_field_name(field);
                // `Orders.post = answer`.
                let changed = part("left").filter(|left| left.kind() == "attribute");
                if let Some(object) = changed.and_then(|n| n.child_by_field_name("object")) {
                    self.note_class(self.slice(object));
                }
                if let Some(value) = part("right") {
                    self.note_class_named_by(value);
                }
            }
            // `Orders.http_method_names.append("post")`.
            "attribute" => {
                let part = |field| node.child_by_field_name(field);
                let name = part("attribute").map(|name| self.slice(name));
                if let (Some(object), Some("http_method_names")) = (part("object"), name) {
                    self.note_class(self.slice(object));
                }
            }
            _ => self.note_classes_in(node),
        }
    }

    fn gives_method_names(&self, arguments: Node<'_>) -> bool {
        let mut cursor = arguments.walk();
        arguments.named_children(&mut cursor).any(|argument| {
            argument.kind() == "dictionary_splat"
                || argument
                    .child_by_field_name("name")
                    .is_some_and(|name| self.slice(name) == "http_method_names")
        })
    }

    /// The items of a list, or the arguments of a call.
    fn note_classes_in(&mut self, of: Node<'_>) {
        let mut cursor = of.walk();
        for item in of.named_children(&mut cursor) {
            let given = match item.kind() {
                "keyword_argument" => item.child_by_field_name("value"),
                _ => Some(item),
            };
            if let Some(given) = given {
                self.note_class_named_by(given);
            }
        }
    }

    fn note_class_named_by(&mut self, value: Node<'_>) {
        if matches!(value.kind(), "identifier" | "attribute") {
            self.note_class(self.slice(value));
        }
    }

    fn note_class(&mut self, written: &str) {
        let name = last(written);
        let noted: &mut BTreeSet<String> = &mut self.analysis.module_facts.classes_handed_on;
        if is_named_as_a_class(name) && !noted.contains(name) {
            noted.insert(name.to_owned());
        }
    }
}
