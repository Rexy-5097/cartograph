//! What a function does with a path it is given (#316).
//!
//! `api.get('/orders')` on the project's own `api` is a request to whatever
//! its `get` makes of the path: `fetch(path)` sends it there, and
//! `fetch(BASE + path)` somewhere else. So each file records which of its calls
//! are given a parameter of a function around them, in which argument, and what
//! may stand before it by then. The resolver follows a request to the function
//! that is called, and through those that one calls.
//!
//! Only the start of a path is asked about: `path + query` is still the path.
//! What another function makes of it, `fetch(this.buildUrl(path))`, is recorded
//! as that call, since the function may be in any file: each file also records
//! what its functions give back of what they are given. The same goes for a
//! constant another file declares: whether it is empty is for that file to say.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use tree_sitter::Node;

use super::handed_on::arguments_of;
use super::outline::Outline;
use super::{is_function_like, request_location, string_content, unwrap_typescript_value};
use crate::model::{FileAnalysis, PathBefore, PathFacts, PathFlow, PathStep, PathUse, Span};
use crate::syntax::{Source, callee_of, span_of};

/// How many values are read, one inside another, for one path.
const DEEPEST: usize = 12;

/// How many expressions are read for one argument.
const MOST: usize = 200;

/// How many values of one name are read.
const MOST_VALUES: usize = 16;

/// The page's own origin, which a path starting with `/` already has.
const PAGE_ORIGINS: [&str; 6] = [
    "window.location.origin",
    "location.origin",
    "globalThis.location.origin",
    "self.location.origin",
    "window.origin",
    "document.location.origin",
];

/// The page itself: a path starting with `/` resolved against it keeps to its
/// origin, though not when it is written after it.
const PAGES: [&str; 6] = [
    "window.location.href",
    "location.href",
    "window.location",
    "location",
    "document.baseURI",
    "document.location.href",
];

/// Functions that keep the start of the path they are given first: the
/// language's own, and of ufo, query-string and React Router.
const KEEPERS: [&str; 6] = [
    "String",
    "encodeURI",
    "decodeURI",
    "withQuery",
    "generatePath",
    "stringifyUrl",
];

/// The options under which a request function is given a base of its own.
const BASE_KEYS: [&str; 4] = ["baseURL", "baseUrl", "prefixUrl", "base"];

/// A parameter of a function, or a property of one, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Given<'s> {
    function: usize,
    parameter: u32,
    field: Option<&'s str>,
    /// Whether something that is not nothing may stand before it.
    changed: bool,
    /// What does stand before it, and is nothing if this file or another says
    /// so.
    before: Vec<PathBefore>,
    /// The functions it was handed through, in order.
    through: Vec<PathStep>,
}

/// What a name holds in the function that binds it: any of these.
#[derive(Debug, Clone, Default)]
struct Held<'t, 's> {
    /// The parameter at a position, or that property of it.
    parameter: Option<(u32, Option<&'s str>)>,
    /// What that parameter is when the call leaves it out.
    default: Option<Node<'t>>,
    /// The values it is declared with or assigned.
    values: Vec<Node<'t>>,
    /// The values it is a property of: `const { path } = options`.
    members: Vec<(Node<'t>, &'s str)>,
    /// What is added to its end: `url += path`.
    appended: Vec<Node<'t>>,
}

impl<'t> Held<'t, '_> {
    /// Its value, when it has one and nothing else.
    fn only(&self) -> Option<Node<'t>> {
        let alone = self.parameter.is_none() && self.members.is_empty() && self.appended.is_empty();
        match self.values.as_slice() {
            [only] if alone => Some(unwrap_typescript_value(*only)),
            _ => None,
        }
    }
}

type Names<'t, 's> = HashMap<&'s str, Held<'t, 's>>;

struct Paths<'o, 't, 's> {
    outline: &'o Outline<'t, 's>,
    source: &'s Source<'s>,
    /// The names the file imports.
    imported: HashSet<String>,
    /// The function each node is in, 0 for the module.
    around: Vec<usize>,
    /// What the names of each function hold, once asked; the module's by 0.
    names: RefCell<HashMap<usize, Rc<Names<'t, 's>>>>,
    /// The values being read, by node: a name may be assigned one made of
    /// itself, `path = BASE + path`.
    open: RefCell<Vec<usize>>,
}

/// Where an expression is read: its function, and how much may still be read.
struct At<'c> {
    function: usize,
    depth: usize,
    left: &'c Cell<usize>,
}

impl At<'_> {
    fn deeper(&self, function: usize) -> Self {
        Self {
            function,
            depth: self.depth + 1,
            left: self.left,
        }
    }

    /// Takes one of the expressions left to read, if any is.
    fn step(&self) -> Option<()> {
        self.left.set(self.left.get().checked_sub(1)?);
        (self.depth < DEEPEST).then_some(())
    }
}

/// What a name in this file calls.
enum Called {
    /// A function written here.
    Here(usize),
    /// Nothing this file binds: an import, or a global.
    Elsewhere,
    /// Something this file binds that is no function written here.
    Unknown,
}

/// Records [`FileAnalysis::path_facts`].
pub(super) fn record(outline: &Outline<'_, '_>, source: &Source<'_>, analysis: &mut FileAnalysis) {
    let mut around = vec![0; outline.len()];
    for at in 1..outline.len() {
        let parent = outline.parent(at);
        around[at] = if parent > 0 && is_function_like(outline.kinds[parent]) {
            parent
        } else {
            around[parent]
        };
    }
    let mut imported = HashSet::new();
    for import in &analysis.imports {
        let named = import.named.iter();
        imported.extend(named.map(|n| n.local.clone().unwrap_or_else(|| n.imported.clone())));
        imported.extend(import.default_name.clone());
        imported.extend(import.namespace_name.clone());
    }
    let paths = Paths {
        outline,
        source,
        imported,
        around,
        names: RefCell::default(),
        open: RefCell::default(),
    };
    let mut facts = PathFacts::default();
    for (at, kind) in outline.kinds.iter().enumerate() {
        match *kind {
            "call_expression" | "new_expression" if paths.around[at] > 0 => {
                paths.read_call(at, &mut facts.uses);
            }
            kind if is_function_like(kind) && paths.has_a_name(at) => {
                paths.read_returned(at, &mut facts.returns);
            }
            _ => {}
        }
    }
    facts.nothing = paths.names_of_nothing();
    analysis.path_facts = facts;
}

impl<'t, 's> Paths<'_, 't, 's> {
    fn text(&self, node: Node<'_>) -> &'s str {
        &self.source[node.byte_range()]
    }

    fn span(&self, at: usize) -> Span {
        span_of(self.outline.nodes[at], self.source)
    }

    /// Records what one call is given of the functions around it.
    fn read_call(&self, at: usize, out: &mut Vec<PathUse>) {
        let call = self.outline.nodes[at];
        let constructed = call.child_by_field_name("constructor");
        let Some(function) = constructed.or_else(|| callee_of(call)) else {
            return;
        };
        let arguments = arguments_of(call);
        let mut path = None;
        for (position, argument) in (0..).zip(&arguments) {
            let left = Cell::new(MOST);
            let within = At {
                function: self.around[at],
                depth: 0,
                left: &left,
            };
            for (into, given) in self.handed(*argument, &within) {
                let (path, called) =
                    path.get_or_insert_with(|| self.callee(function, self.around[at]));
                out.push(PathUse {
                    path: self.flow(given),
                    call: request_location(call, self.source),
                    callee: path.clone(),
                    called: *called,
                    position,
                    into: into.map(str::to_owned),
                    rebased: self.is_given_a_base(&arguments, &within),
                });
            }
        }
    }

    /// Whether a call's options state a base: `$fetch(path, { baseURL })`.
    fn is_given_a_base(&self, arguments: &[Node<'t>], at: &At<'_>) -> bool {
        arguments.iter().skip(1).any(|options| {
            let options = unwrap_typescript_value(*options);
            if options.kind() != "object" {
                return false;
            }
            let mut cursor = options.walk();
            options.named_children(&mut cursor).any(|entry| {
                let key = entry.child_by_field_name("key").unwrap_or(entry);
                let value = entry.child_by_field_name("value").unwrap_or(entry);
                matches!(entry.kind(), "pair" | "shorthand_property_identifier")
                    && BASE_KEYS.contains(&self.text(key))
                    && self
                        .nothing(value, at)
                        .is_none_or(|unless| !unless.is_empty())
            })
        })
    }

    /// Records what a function gives back of what it is given.
    fn read_returned(&self, function: usize, out: &mut Vec<PathFlow>) {
        let own = self.returned(function).into_iter();
        out.extend(own.map(|given| self.flow(given)));
    }

    /// What a function gives back of its own parameters.
    fn returned(&self, function: usize) -> Vec<Given<'s>> {
        let node = self.outline.nodes[function];
        let Some(body) = node.child_by_field_name("body") else {
            return Vec::new();
        };
        let left = Cell::new(MOST);
        let at = At {
            function,
            depth: 0,
            left: &left,
        };
        let mut all = Vec::new();
        if body.kind() == "statement_block" {
            for returned in self.outline.range(function) {
                if self.outline.kinds[returned] != "return_statement"
                    || self.around[returned] != function
                {
                    continue;
                }
                let mut values = self.outline.children(returned);
                let value = values.find(|value| self.outline.kinds[*value] != "comment");
                let value = value.map(|value| self.read(self.outline.nodes[value], &at));
                all = either(all, value.unwrap_or_default());
            }
        } else {
            all = self.read(body, &at);
        }
        all.retain(|given| given.function == function);
        all
    }

    /// Whether a function can be called by a name.
    fn has_a_name(&self, at: usize) -> bool {
        let node = self.outline.nodes[at];
        node.child_by_field_name("name").is_some()
            || matches!(
                self.outline.kinds[self.outline.parent(at)],
                "variable_declarator"
                    | "pair"
                    | "public_field_definition"
                    | "assignment_expression"
                    | "export_statement"
            )
    }

    fn flow(&self, given: Given<'_>) -> PathFlow {
        PathFlow {
            function: self.span(given.function),
            parameter: given.parameter,
            field: given.field.map(str::to_owned),
            changed: given.changed,
            before: given.before,
            through: given.through,
        }
    }

    /// The module's own names, and the properties of them, that hold nothing
    /// before a path: `BASE`, `config.base`.
    fn names_of_nothing(&self) -> Vec<Vec<String>> {
        let left = Cell::new(MOST);
        let at = At {
            function: 0,
            depth: 0,
            left: &left,
        };
        // No condition can be put on one: that is for the file that declares
        // what it is made of.
        let is_nothing = |value: Node<'t>| {
            left.set(MOST);
            self.nothing(value, &at)
                .is_some_and(|unless| unless.is_empty())
        };
        let mut found = Vec::new();
        for (name, held) in self.names_in(0).iter() {
            let Some(value) = held.only() else { continue };
            if value.kind() == "object" {
                let mut cursor = value.walk();
                for entry in value.named_children(&mut cursor) {
                    if let (Some(key), Some(value)) = (
                        entry.child_by_field_name("key"),
                        entry.child_by_field_name("value"),
                    ) && is_nothing(value)
                    {
                        found.push(vec![(*name).to_owned(), self.text(key).to_owned()]);
                    }
                }
            } else if is_nothing(value) {
                found.push(vec![(*name).to_owned()]);
            }
        }
        found.sort();
        found
    }

    /// What a call calls: the property chain, and the function when it is
    /// written here. Of a member of a local, only the member's own name, after
    /// an empty one; nothing when nothing can be told by it.
    fn callee(&self, function: Node<'t>, within: usize) -> (Vec<String>, Option<Span>) {
        let function = unwrap_typescript_value(function);
        let Some(path) = self.chain(function) else {
            return (Vec::new(), None);
        };
        let first = path[0];
        let path: Vec<String> = path.into_iter().map(str::to_owned).collect();
        if matches!(first, "this" | "super") {
            return (path, None);
        }
        match (self.called(first, within, 0), path.len()) {
            (Called::Here(at), 1) => (path, Some(self.span(at))),
            // A member of what the module holds, or of something imported. One
            // of a local is not followed.
            (Called::Elsewhere, _) => (path, None),
            (_, 1) => (Vec::new(), None),
            _ if self.held(first, within).is_some_and(|(at, _)| at == 0) => (path, None),
            // What it is called says something still: `xhr.open('GET', path)`.
            _ => {
                let own = path.into_iter().next_back().unwrap_or_default();
                (vec![String::new(), own], None)
            }
        }
    }

    /// `this.http.get`, by its names.
    fn chain(&self, node: Node<'t>) -> Option<Vec<&'s str>> {
        let mut names = Vec::new();
        let mut node = unwrap_typescript_value(node);
        while node.kind() == "member_expression" {
            names.push(self.text(node.child_by_field_name("property")?));
            node = unwrap_typescript_value(node.child_by_field_name("object")?);
        }
        if !matches!(node.kind(), "identifier" | "this" | "super") {
            return None;
        }
        names.push(self.text(node));
        names.reverse();
        Some(names)
    }

    /// What a name calls in `within`.
    fn called(&self, name: &str, within: usize, depth: usize) -> Called {
        let Some((function, held)) = self.held(name, within) else {
            return Called::Elsewhere;
        };
        let Some(value) = held.only() else {
            return Called::Unknown;
        };
        if value.kind() == "identifier" && depth < DEEPEST {
            return self.called(self.text(value), function, depth + 1);
        }
        match self.outline.find(value) {
            Some(value) if is_function_like(self.outline.kinds[value]) => Called::Here(value),
            _ => Called::Unknown,
        }
    }

    /// What an argument hands on, with the property of it that does.
    fn handed(&self, argument: Node<'t>, at: &At<'_>) -> Vec<(Option<&'s str>, Given<'s>)> {
        let argument = unwrap_typescript_value(argument);
        let object = match argument.kind() {
            "object" => Some(argument),
            "identifier" => self.object_held(argument, at),
            _ => None,
        };
        let Some(object) = object else {
            let read = self.read(argument, at);
            return read.into_iter().map(|given| (None, given)).collect();
        };
        let mut cursor = object.walk();
        let mut out = Vec::new();
        for entry in object.named_children(&mut cursor) {
            let (name, value) = match entry.kind() {
                "shorthand_property_identifier" => (Some(self.text(entry)), Some(entry)),
                "pair" => (
                    entry
                        .child_by_field_name("key")
                        .map(|key| self.text(key).trim_matches(['"', '\''])),
                    entry.child_by_field_name("value"),
                ),
                "spread_element" => (None, entry.named_child(0)),
                _ => continue,
            };
            // What is written later replaces what was spread before it.
            let read = value.map(|value| self.read(value, at)).unwrap_or_default();
            out.extend(read.into_iter().map(|given| (name, given)));
        }
        out
    }

    /// The parameters an expression's value may start with, or hold after
    /// something else.
    fn read(&self, expression: Node<'t>, at: &At<'_>) -> Vec<Given<'s>> {
        if at.step().is_none() {
            return Vec::new();
        }
        let expression = unwrap_typescript_value(expression);
        let field = |name: &str| expression.child_by_field_name(name);
        let read = |node: Option<Node<'t>>| node.map(|n| self.read(n, at)).unwrap_or_default();
        match expression.kind() {
            "identifier" | "shorthand_property_identifier" => {
                self.read_name(self.text(expression), at)
            }
            "await_expression" | "spread_element" => read(expression.named_child(0)),
            "template_string" => self.joined(&template_parts(expression), at),
            "array" => {
                let mut cursor = expression.walk();
                let elements: Vec<Node<'t>> = expression.named_children(&mut cursor).collect();
                self.joined(&elements, at)
            }
            "binary_expression" => match field("operator").map(|operator| self.text(operator)) {
                Some("+") => {
                    let mut parts = Vec::new();
                    self.sum_parts(expression, &mut parts);
                    self.joined(&parts, at)
                }
                Some("??" | "||" | "&&") => either(read(field("left")), read(field("right"))),
                _ => Vec::new(),
            },
            "ternary_expression" => either(read(field("consequence")), read(field("alternative"))),
            "member_expression" => match (field("object"), field("property")) {
                (Some(object), Some(property)) => self.property_of(object, self.text(property), at),
                _ => Vec::new(),
            },
            "new_expression" => self.read_made(expression, at),
            "call_expression" => self.read_result(expression, at),
            _ => Vec::new(),
        }
    }

    fn read_name(&self, name: &'s str, at: &At<'_>) -> Vec<Given<'s>> {
        let Some((function, held)) = self.held(name, at.function) else {
            return Vec::new();
        };
        let mut all = Vec::new();
        if let Some((parameter, field)) = held.parameter {
            all.push(Given {
                function,
                parameter,
                field,
                changed: false,
                before: Vec::new(),
                through: Vec::new(),
            });
        }
        let within = at.deeper(function);
        let values = held.values.iter().map(|value| (*value, None));
        let members = held.members.iter();
        let members = members.map(|(value, property)| (*value, Some(*property)));
        for (value, property) in values.chain(members).take(MOST_VALUES) {
            let read = self.guarded(value, || match property {
                Some(property) => self.property_of(value, property, &within),
                None => self.read(value, &within),
            });
            all = either(all, read);
        }
        // `let url = BASE; url += path`.
        for value in held.appended.iter().take(MOST_VALUES) {
            let given = self.guarded(*value, || self.read(*value, &within));
            if given.is_empty() {
                continue;
            }
            let mut unless = Some(Vec::new());
            for first in held.values.iter().take(MOST_VALUES) {
                let nothing = self.nothing(*first, &within);
                unless = unless.zip(nothing).map(|(mut all, more)| {
                    all.extend(more);
                    all
                });
            }
            let starts_it = held.parameter.is_none() && held.members.is_empty();
            all = either(all, after(given, unless.as_deref().filter(|_| starts_it)));
        }
        all
    }

    /// Reads a value unless it is being read already.
    fn guarded<R: Default>(&self, value: Node<'t>, read: impl FnOnce() -> R) -> R {
        if self.open.borrow().contains(&value.id()) {
            return R::default();
        }
        self.open.borrow_mut().push(value.id());
        let result = read();
        self.open.borrow_mut().pop();
        result
    }

    /// The object literal a name holds, if that is all it holds.
    fn object_held(&self, name: Node<'t>, at: &At<'_>) -> Option<Node<'t>> {
        let (_, held) = self.held(self.text(name), at.function)?;
        held.only().filter(|value| value.kind() == "object")
    }

    /// `options.path`, `new URL(path, base).href`.
    fn property_of(&self, object: Node<'t>, property: &'s str, at: &At<'_>) -> Vec<Given<'s>> {
        let object = unwrap_typescript_value(object);
        let literal = match object.kind() {
            "object" => Some(object),
            "identifier" => self.object_held(object, at),
            _ => None,
        };
        if let Some(literal) = literal {
            let handed = self.handed(literal, at).into_iter();
            return handed
                .filter(|(into, _)| *into == Some(property))
                .map(|(_, given)| given)
                .collect();
        }
        let given = self.read(object, at);
        if matches!(property, "href" | "pathname") {
            return given;
        }
        // A property of the parameter itself, and not of what was made of it.
        let of_it = |given: &Given<'_>| given.field.is_none() && given.is_untouched();
        given
            .into_iter()
            .filter(of_it)
            .map(|given| Given {
                field: Some(property),
                ..given
            })
            .collect()
    }

    /// `new URL(path, base)`, `new Request(url)`.
    fn read_made(&self, made: Node<'t>, at: &At<'_>) -> Vec<Given<'s>> {
        let constructor = made.child_by_field_name("constructor");
        let arguments = arguments_of(made);
        let first = arguments.first().map(|first| self.read(*first, at));
        let first = first.unwrap_or_default();
        match constructor.map(|constructor| self.text(constructor)) {
            Some("URL" | "window.URL") => match arguments.get(1) {
                Some(base) if !PAGES.contains(&self.text(*base)) => {
                    after(first, self.nothing(*base, at).as_deref())
                }
                _ => first,
            },
            Some("Request") => first,
            _ => Vec::new(),
        }
    }

    /// What a call gives of a path it is given: `path.trim()`, `String(path)`,
    /// `this.buildUrl(path)`.
    fn read_result(&self, call: Node<'t>, at: &At<'_>) -> Vec<Given<'s>> {
        let Some(callee) = callee_of(call) else {
            return Vec::new();
        };
        let arguments = arguments_of(call);
        // `Object.entries(params).reduce((path, [k, v]) => path.replace(k, v), path)`.
        if let Some(method) = callee.child_by_field_name("property")
            && self.text(method) == "reduce"
            && let [step, first] = arguments.as_slice()
        {
            let step = self.outline.find(unwrap_typescript_value(*step));
            let step = step.filter(|step| is_function_like(self.outline.kinds[*step]));
            let returned = step.map(|step| self.returned(step)).unwrap_or_default();
            let mut kept = returned
                .iter()
                .filter(|given| given.parameter == 0)
                .peekable();
            let keeps = kept.peek().is_some() && kept.all(Given::is_untouched);
            let first = self.read(*first, at);
            return if keeps { first } else { changed(first) };
        }
        if callee.kind() == "member_expression"
            && let Some(object) = callee.child_by_field_name("object")
            && let Some(method) = callee.child_by_field_name("property")
        {
            let of = self.read(object, at);
            if !of.is_empty() {
                return self.read_method(self.text(method), of, &arguments);
            }
        }
        if KEEPERS.contains(&self.text(callee)) {
            let first = arguments.first().map(|first| self.handed(*first, at));
            let first = first.unwrap_or_default().into_iter();
            return first
                .filter(|(into, _)| matches!(into, None | Some("url")))
                .map(|(_, given)| given)
                .collect();
        }
        let mut names = None;
        let mut all = Vec::new();
        for (position, argument) in (0..).zip(&arguments) {
            for (into, mut given) in self.handed(*argument, at) {
                let (path, function) =
                    names.get_or_insert_with(|| self.callee(callee, at.function));
                if path.is_empty() {
                    given.change();
                } else if !given.changed {
                    given.through.push(PathStep {
                        callee: path.clone(),
                        called: *function,
                        at: span_of(call, self.source),
                        position,
                        into: into.map(str::to_owned),
                    });
                }
                all.push(given);
            }
        }
        all
    }

    /// What a method of the path itself gives.
    fn read_method(
        &self,
        method: &str,
        of: Vec<Given<'s>>,
        arguments: &[Node<'t>],
    ) -> Vec<Given<'s>> {
        let keeps = match method {
            "toString" | "trim" | "trimEnd" | "trimStart" | "concat" | "toLowerCase"
            // Of the segments of a path: `path.split('/').map(encode).join('/')`.
            | "split" | "map" | "filter" | "join" => true,
            "replace" | "replaceAll" => self.replaces_no_start(arguments),
            // The slash it starts or ends with.
            "slice" | "substring" | "substr" => arguments
                .first()
                .is_none_or(|start| matches!(self.text(*start), "0" | "1")),
            "startsWith" | "endsWith" | "includes" | "match" | "indexOf" | "test" => {
                return Vec::new();
            }
            _ => false,
        };
        if keeps { of } else { changed(of) }
    }

    /// Whether a replacement puts no other start before a path: `(':id', id)`,
    /// `(/\/?$/, '/')`, and not `(/^/, '/v2')`.
    fn replaces_no_start(&self, arguments: &[Node<'t>]) -> bool {
        let [what, with, ..] = arguments else {
            return true;
        };
        // Its own groups, `$1`, are text the path had.
        let written = (with.kind() == "string").then(|| {
            let text = string_content(*with, self.source);
            let groups = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
            let mut plain = String::new();
            let mut chars = text.chars();
            while let Some(c) = chars.next() {
                if c == '$' {
                    chars.next();
                } else {
                    plain.push(c);
                }
            }
            (plain.contains('/'), plain.contains(groups))
        });
        let pattern = self.text(*what);
        let at_the_start = pattern.starts_with("/^")
            || (what.kind() == "string" && string_content(*what, self.source).starts_with('/'));
        match written {
            // `/v2`, `/api/`: another path. `/` and `` are only slashes.
            Some((slash, letters)) => !letters || !(slash || at_the_start),
            None => !at_the_start,
        }
    }

    /// Under which conditions an expression is nothing before a path: empty
    /// text, `/`, or the page's own origin. `None` when it is something, or
    /// cannot be told.
    fn nothing(&self, expression: Node<'t>, at: &At<'_>) -> Option<Vec<PathBefore>> {
        at.step()?;
        let expression = unwrap_typescript_value(expression);
        let field = |name: &str| expression.child_by_field_name(name);
        let always = |is: bool| is.then(Vec::new);
        let both = |one: Option<Node<'t>>, other: Option<Node<'t>>| {
            let mut unless = self.nothing(one?, at)?;
            unless.extend(self.nothing(other?, at)?);
            Some(unless)
        };
        match expression.kind() {
            "string" => always(matches!(
                string_content(expression, self.source).as_str(),
                "" | "/"
            )),
            "string_fragment" => always(self.text(expression) == "/"),
            "template_string" => {
                let mut unless = Vec::new();
                for part in template_parts(expression) {
                    unless.extend(self.nothing(part, at)?);
                }
                Some(unless)
            }
            "ternary_expression" => both(field("consequence"), field("alternative")),
            "binary_expression" => match self.text(field("operator")?) {
                "??" | "||" | "+" => both(field("left"), field("right")),
                _ => None,
            },
            "identifier" => self.name_is_nothing(self.text(expression), at),
            "member_expression" => {
                if PAGE_ORIGINS.contains(&self.text(expression)) {
                    return Some(Vec::new());
                }
                let path = self.chain(expression)?;
                match path.as_slice() {
                    ["this", name] => self.field_is_nothing(expression, name, at),
                    [first, ..] if self.imported.contains(*first) => {
                        let names = path.into_iter().map(str::to_owned).collect();
                        Some(vec![PathBefore::Constant(names)])
                    }
                    [first, property] => {
                        let (function, held) = self.held(first, at.function)?;
                        let object = held.only().filter(|value| value.kind() == "object")?;
                        let mut cursor = object.walk();
                        let mut entries = object.named_children(&mut cursor);
                        let entry = entries.find(|entry| {
                            let key = entry.child_by_field_name("key");
                            key.is_some_and(|key| self.text(key) == *property)
                        })?;
                        let value = entry.child_by_field_name("value")?;
                        self.nothing(value, &at.deeper(function))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn name_is_nothing(&self, name: &'s str, at: &At<'_>) -> Option<Vec<PathBefore>> {
        let Some((function, held)) = self.held(name, at.function) else {
            let is_imported = self.imported.contains(name);
            return is_imported.then(|| vec![PathBefore::Constant(vec![name.to_owned()])]);
        };
        if !held.members.is_empty() || !held.appended.is_empty() {
            return None;
        }
        let within = at.deeper(function);
        let mut unless = Vec::new();
        if let Some((position, field)) = held.parameter {
            // `createClient(base = '')`, for the calls that leave it out.
            let default = held.default.filter(|_| field.is_none())?;
            unless.extend(self.nothing(default, &within)?);
            unless.push(PathBefore::Default {
                of: self.name_of(function)?,
                position,
            });
        } else if held.values.is_empty() {
            return None;
        }
        for value in &held.values {
            // One made of itself, `base = base + '/v2'`, is not nothing.
            unless.extend(self.guarded(*value, || self.nothing(*value, &within))?);
        }
        Some(unless)
    }

    /// The name a function is called by: its own, its variable's, or its
    /// class's for a constructor.
    fn name_of(&self, function: usize) -> Option<String> {
        let node = self.outline.nodes[function];
        let parent = self.outline.nodes[self.outline.parent(function)];
        let name = match node.child_by_field_name("name") {
            Some(name) if self.text(name) == "constructor" => {
                let class = self.outline.parent(self.outline.parent(function));
                self.outline.nodes[class].child_by_field_name("name")
            }
            Some(name) => Some(name),
            None if parent.kind() == "variable_declarator" => parent.child_by_field_name("name"),
            None => None,
        };
        name.map(|name| self.text(name).to_owned())
    }

    /// Whether `this.name`, written in a class, is nothing: by its field, its
    /// constructor's parameter of the name, and each value it is given there.
    fn field_is_nothing(&self, this: Node<'t>, name: &str, at: &At<'_>) -> Option<Vec<PathBefore>> {
        let mut class = self.outline.find(this)?;
        while !matches!(self.outline.kinds[class], "class_body" | "program") {
            class = self.outline.parent(class);
        }
        if self.outline.kinds[class] != "class_body" {
            return None;
        }
        let mut unless = Vec::new();
        let mut is_given = false;
        for inner in self.outline.range(class) {
            let node = self.outline.nodes[inner];
            let within = at.deeper(self.around[inner]);
            let field = |field: &str| node.child_by_field_name(field);
            match self.outline.kinds[inner] {
                "public_field_definition"
                    if self.outline.parent(inner) == class
                        && field("name").is_some_and(|n| self.text(n) == name) =>
                {
                    if let Some(value) = field("value") {
                        unless.extend(self.nothing(value, &within)?);
                        is_given = true;
                    }
                }
                // `constructor(private base = '')`.
                "accessibility_modifier" => {
                    let parameter = self.outline.nodes[self.outline.parent(inner)];
                    let pattern = parameter.child_by_field_name("pattern");
                    if pattern.is_some_and(|pattern| self.text(pattern) == name) {
                        let of = self.around[inner];
                        unless.extend(self.name_is_nothing(self.text(pattern?), &at.deeper(of))?);
                        is_given = true;
                    }
                }
                "assignment_expression" | "augmented_assignment_expression"
                    if field("left")
                        .and_then(|left| self.chain(left))
                        .is_some_and(|path| path == ["this", name]) =>
                {
                    if self.outline.kinds[inner] != "assignment_expression" {
                        return None;
                    }
                    unless.extend(self.nothing(field("right")?, &within)?);
                    is_given = true;
                }
                _ => {}
            }
        }
        is_given.then_some(unless)
    }

    /// What text put together from `parts` starts with, or holds later.
    fn joined(&self, parts: &[Node<'t>], at: &At<'_>) -> Vec<Given<'s>> {
        let mut out = Vec::new();
        // What stands before the next part; `None` once that is something.
        let mut before = Some(Vec::new());
        for part in parts {
            // What comes after a `?` is no part of the path.
            let kind = part.kind();
            if matches!(kind, "string" | "string_fragment") && self.text(*part).contains(['?', '#'])
            {
                break;
            }
            // A parameter may be both: `base` of `(base = '') => base + path`.
            out.extend(after(self.read(*part, at), before.as_deref()));
            if let Some(unless) = &mut before {
                match self.nothing(*part, at) {
                    Some(more) => unless.extend(more),
                    None => before = None,
                }
            }
        }
        out
    }

    /// `a + b + c`, in order.
    fn sum_parts(&self, sum: Node<'t>, out: &mut Vec<Node<'t>>) {
        let mut pending = vec![sum];
        while let Some(part) = pending.pop() {
            let part = unwrap_typescript_value(part);
            let is_sum = part.kind() == "binary_expression"
                && part
                    .child_by_field_name("operator")
                    .is_some_and(|operator| self.text(operator) == "+");
            if is_sum {
                pending.extend(part.child_by_field_name("right"));
                pending.extend(part.child_by_field_name("left"));
            } else {
                out.push(part);
            }
        }
    }

    /// What `name` holds in `function`, and which function binds it: that one,
    /// one around it, or the module.
    fn held(&self, name: &str, function: usize) -> Option<(usize, Held<'t, 's>)> {
        let mut around = function;
        loop {
            if let Some(held) = self.names_in(around).get(name) {
                let mut held = held.clone();
                held.values.truncate(MOST_VALUES);
                held.appended.truncate(MOST_VALUES);
                return Some((around, held));
            }
            if around == 0 {
                return None;
            }
            around = self.around[around];
        }
    }

    /// What the names a function binds hold, the module's for 0.
    fn names_in(&self, function: usize) -> Rc<Names<'t, 's>> {
        if let Some(names) = self.names.borrow().get(&function) {
            return Rc::clone(names);
        }
        let mut names = Names::new();
        if function > 0 {
            self.bind_parameters(self.outline.nodes[function], &mut names);
        }
        let mut at = self.outline.range(function).start + 1;
        let end = self.outline.range(function).end;
        while at < end {
            let kind = self.outline.kinds[at];
            let node = self.outline.nodes[at];
            if is_function_like(kind) {
                if kind.ends_with("function_declaration")
                    && let Some(name) = node.child_by_field_name("name")
                {
                    let held = names.entry(self.text(name)).or_default();
                    held.values.push(node);
                }
                at = self.outline.range(at).end;
                continue;
            }
            let value = |name: &str, value: &str| {
                node.child_by_field_name(name)
                    .map(|name| (name, node.child_by_field_name(value)))
            };
            match kind {
                "variable_declarator" => {
                    if let Some((name, value)) = value("name", "value") {
                        self.declare(name, value, &mut names);
                    }
                }
                "assignment_expression" => {
                    if let Some((left, Some(right))) = value("left", "right") {
                        self.assign(left, right, &mut names);
                    }
                }
                "augmented_assignment_expression" => {
                    if let Some((left, Some(right))) = value("left", "right")
                        && let Some(held) = names.get_mut(self.text(left))
                        && held.appended.len() <= MOST_VALUES
                    {
                        held.appended.push(right);
                    }
                }
                _ => {}
            }
            at += 1;
        }
        let names = Rc::new(names);
        self.names.borrow_mut().insert(function, Rc::clone(&names));
        names
    }

    fn declare(&self, name: Node<'t>, value: Option<Node<'t>>, names: &mut Names<'t, 's>) {
        if name.kind() == "identifier" {
            let held = names.entry(self.text(name)).or_default();
            held.values.extend(value);
        } else if name.kind() == "object_pattern"
            && let Some(value) = value
        {
            for (name, property) in self.pattern_names(name) {
                let held = names.entry(name).or_default();
                held.members.push((value, property));
            }
        }
    }

    /// `url = …`, and `url.pathname = …`, which gives an address another path.
    fn assign(&self, left: Node<'t>, right: Node<'t>, names: &mut Names<'t, 's>) {
        let name = match left.kind() {
            "identifier" => left,
            "member_expression" => {
                let property = left.child_by_field_name("property");
                let object = left.child_by_field_name("object");
                match (object, property.map(|property| self.text(property))) {
                    (Some(object), Some("pathname" | "href")) => object,
                    _ => return,
                }
            }
            _ => return,
        };
        if let Some(held) = names.get_mut(self.text(name))
            && held.values.len() <= MOST_VALUES
        {
            held.values.push(right);
        }
    }

    /// The names an object pattern binds, with the property each is.
    fn pattern_names(&self, pattern: Node<'t>) -> Vec<(&'s str, &'s str)> {
        // `{ path = '/' }`, `{ path: to = '/' }`.
        let plain = |node: Node<'t>| match node.kind() {
            "object_assignment_pattern" | "assignment_pattern" => {
                node.child_by_field_name("left").unwrap_or(node)
            }
            _ => node,
        };
        let mut cursor = pattern.walk();
        let named = pattern.named_children(&mut cursor).filter_map(|entry| {
            let entry = plain(entry);
            match entry.kind() {
                "shorthand_property_identifier_pattern" => {
                    let name = self.text(entry);
                    Some((name, name))
                }
                "pair_pattern" => {
                    let name = plain(entry.child_by_field_name("value")?);
                    let key = entry.child_by_field_name("key")?;
                    (name.kind() == "identifier").then(|| (self.text(name), self.text(key)))
                }
                _ => None,
            }
        });
        named.collect()
    }

    fn bind_parameters(&self, function: Node<'t>, names: &mut Names<'t, 's>) {
        let mut patterns: Vec<(Node<'t>, Option<Node<'t>>)> = Vec::new();
        patterns.extend(
            function
                .child_by_field_name("parameter")
                .map(|only| (only, None)),
        );
        if let Some(parameters) = function.child_by_field_name("parameters") {
            let mut cursor = parameters.walk();
            for parameter in parameters.named_children(&mut cursor) {
                if let Some(pattern) = parameter.child_by_field_name("pattern")
                    // `this: Client` is no parameter.
                    && pattern.kind() != "this"
                {
                    patterns.push((pattern, parameter.child_by_field_name("value")));
                }
            }
        }
        for (position, (pattern, default)) in (0..).zip(patterns) {
            let bound = match pattern.kind() {
                "identifier" => vec![(self.text(pattern), None)],
                "object_pattern" => self
                    .pattern_names(pattern)
                    .into_iter()
                    .map(|(name, property)| (name, Some(property)))
                    .collect(),
                _ => Vec::new(),
            };
            for (name, field) in bound {
                let held = names.entry(name).or_default();
                held.parameter = Some((position, field));
                held.default = default;
            }
        }
    }
}

impl Given<'_> {
    /// Notes that something stands before it.
    fn change(&mut self) {
        self.changed = true;
        self.before.clear();
        self.through.clear();
    }

    /// Whether it is what the function was given, as it was.
    fn is_untouched(&self) -> bool {
        !self.changed && self.before.is_empty() && self.through.is_empty()
    }
}

/// The texts and the values of a template, in order.
fn template_parts(template: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = template.walk();
    template
        .named_children(&mut cursor)
        .filter_map(|part| match part.kind() {
            "template_substitution" => part.named_child(0),
            _ => Some(part),
        })
        .collect()
}

/// What a value that is one or the other may start with.
fn either<'s>(mut one: Vec<Given<'s>>, other: Vec<Given<'s>>) -> Vec<Given<'s>> {
    for given in other {
        if !one.contains(&given) {
            one.push(given);
        }
    }
    one
}

/// The same after something: nothing under the conditions in `unless`, or
/// `None` for what is not nothing.
fn after<'s>(mut given: Vec<Given<'s>>, unless: Option<&[PathBefore]>) -> Vec<Given<'s>> {
    for given in &mut given {
        match unless {
            None => given.change(),
            Some(unless) if !given.changed => given.before.extend(unless.iter().cloned()),
            Some(_) => {}
        }
    }
    given
}

fn changed(given: Vec<Given<'_>>) -> Vec<Given<'_>> {
    after(given, None)
}
