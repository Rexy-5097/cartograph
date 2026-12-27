//! Whether a function given a request's description sends it (#300).
//!
//! `{ url: '/api/orders' }` says where a request goes, and nothing about what
//! is done with it: `SupersetClient.get({ url })` sends it, `analytics.track({
//! url })` counts it, and `items.push({ url })` keeps it for a menu. So the
//! object alone is not a request. It is one when the function it is given to
//! is known to send requests, which is read from, in this order:
//!
//! - what the callee is bound to: an axios instance sends; a mock library, or
//!   Cypress's `cy.intercept`, answers requests and sends none;
//! - what the callee is called: a verb (`channel.post({ url })`), or a name
//!   that says so (`request`, `useFetch`, `$.ajax`, `apiClient`), and not one
//!   that says something else first (`logRequest`, `trackApi`);
//! - whether the object states a `method`, as a request's description does and
//!   a link does not, unless the name says something else.
//!
//! What is left is observed with [`RequestContext::SenderUnknown`]. The
//! resolver follows the callee to its declaration, and refuses the request in
//! the open when that does not show it being sent.

use tree_sitter::Node;

use super::{StatedMethod, Walker, declaration_of, unwrap_typescript_value};
use crate::model::{AxiosBinding, Callee, HttpMethodHint, RequestContext};
use crate::syntax::{callee_of, parent_of};

/// Packages that stand in for a server: what is described to them is answered,
/// not sent. Read by binding, as [`super::HTTP_CLIENT_MODULES`] is.
pub(super) const MOCK_PACKAGES: [&str; 17] = [
    "@fetch-mock/",
    "@mswjs/",
    "@pollyjs/",
    "axios-mock-adapter",
    "ember-cli-mirage",
    "fetch-mock",
    "fetch-mock-jest",
    "jest-fetch-mock",
    "jest-mock-axios",
    "miragejs",
    "mockttp",
    "moxios",
    "msw",
    "nock",
    "node-mocks-http",
    "openapi-msw",
    "pretender",
];

/// Those whose routes are declared on `this`.
const MOCKS_ON_THIS: [&str; 3] = ["ember-cli-mirage", "miragejs", "pretender"];

/// Words of a function's name that say it sends requests.
const SENDS: [&str; 27] = [
    "ajax",
    "api",
    "axios",
    "client",
    "download",
    "fetch",
    "fetcher",
    "got",
    "http",
    "https",
    "ky",
    "mutate",
    "mutation",
    "mutator",
    "needle",
    "query",
    "req",
    "request",
    "requests",
    "rest",
    "rp",
    "service",
    "superagent",
    "swr",
    "upload",
    "wretch",
    "xhr",
];

/// The same of the object a method is called on, `httpClient.run({ url })`.
const SENDING_OBJECTS: [&str; 13] = [
    "ajax",
    "api",
    "axios",
    "client",
    "fetcher",
    "got",
    "http",
    "ky",
    "needle",
    "request",
    "superagent",
    "wretch",
    "xhr",
];

/// Words that, coming first in a name, say the function does something else.
const DOES_ELSE: [&str; 27] = [
    "analytics",
    "assert",
    "capture",
    "debug",
    "error",
    "expect",
    "fatal",
    "identify",
    "info",
    "intercept",
    "invalidate",
    "is",
    "log",
    "logger",
    "navigate",
    "parse",
    "redirect",
    "set",
    "stringify",
    "trace",
    "track",
    "validate",
    "verbose",
    "verify",
    "warn",
    "warning",
    "with",
];

/// Whole names that say so.
const DOES_ELSE_ALONE: [&str; 16] = [
    "add", "emit", "json", "notify", "publish", "push", "reactive", "record", "ref", "register",
    "replace", "report", "unshift", "useref", "usestate", "write",
];

/// Words that say so anywhere in a name.
const STANDS_FOR: [&str; 9] = [
    "called", "equal", "equals", "logger", "mock", "mocked", "mocks", "spy", "stub",
];

/// Objects of the language whose functions send nothing.
const BUILT_IN: [&str; 7] = [
    "Array", "JSON", "Math", "Object", "Promise", "Reflect", "console",
];

/// What a call does with the request described to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sender {
    /// Sends it, as far as the file says.
    Known,
    /// Not known to send it.
    Unknown,
    /// Does something else with it.
    Not,
}

impl Sender {
    /// What the observation records of it.
    pub(super) fn context(self) -> Option<RequestContext> {
        (self == Self::Unknown).then_some(RequestContext::SenderUnknown)
    }
}

/// What a name says of a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Named {
    Sends,
    DoesElse,
    Nothing,
}

impl<'src> Walker<'src> {
    /// What `call` does with `config`, the request description it is given,
    /// which states `stated`.
    pub(super) fn sender(
        &self,
        callee: Option<&Callee>,
        call: Node<'_>,
        config: Node<'_>,
        stated: StatedMethod,
    ) -> Sender {
        let Some(function) = callee_of(call) else {
            return Sender::Unknown;
        };
        if self.stands_in(call) || self.asserts(function) {
            return Sender::Not;
        }
        if self.sends(callee, call, function, || {
            self.comes_from_a_sender(function)
        }) {
            return Sender::Known;
        }
        // `fastify.route({ method, url, handler })` declares a route.
        if self.is_built_in(callee, call) || self.states(config, "handler") {
            return Sender::Not;
        }
        let says_nothing = named(called_name(function, self.source).unwrap_or_default())
            == Named::Nothing
            && object_named(callee) != Named::DoesElse;
        if says_nothing && stated != StatedMethod::Absent {
            return Sender::Known;
        }
        // `request(Object.assign({ url }, options))`: built here, sent there.
        let sent = self.passed_to(call).into_iter().any(|outer| {
            callee_of(outer)
                .and_then(|function| called_name(function, self.source))
                .is_some_and(|name| self::named(name) == Named::Sends)
        });
        if sent { Sender::Known } else { Sender::Unknown }
    }

    /// Whether the function called is known to send what it is given, by what
    /// it is bound to or by its name, or by `made`: whether what sends gave the
    /// name its value.
    pub(super) fn sends(
        &self,
        callee: Option<&Callee>,
        call: Node<'_>,
        function: Node<'_>,
        made: impl FnOnce() -> bool,
    ) -> bool {
        if callee.is_some_and(|callee| self.is_an_instance(callee, call))
            || self.creates_baseless_instance(function).is_some()
        {
            return true;
        }
        match named(called_name(function, self.source).unwrap_or_default()) {
            Named::Sends => true,
            Named::DoesElse => false,
            Named::Nothing => {
                let object = object_named(callee);
                object == Named::Sends || (object == Named::Nothing && made())
            }
        }
    }

    /// Whether the name a callee starts from holds what a function named for
    /// sending gave it, `const { run } = useRequest()`, or is imported under
    /// another name than such a one.
    fn comes_from_a_sender(&self, function: Node<'_>) -> bool {
        let Some(root) = root_name(function) else {
            return false;
        };
        let name = self.slice(root);
        if let Some(value) = self.value_of(root) {
            return called_name(value, self.source).is_some_and(|made| named(made) == Named::Sends);
        }
        unwrap_typescript_value(function) == root
            && !self.is_shadowed(name, root)
            && self.is_imported_to_send(name)
    }

    /// Whether `name` is imported from a module, or as an export, named for
    /// sending: `import load from './request'`.
    pub(super) fn is_imported_to_send(&self, name: &str) -> bool {
        self.analysis.imports.iter().any(|import| {
            let module = import.specifier.rsplit('/').next().unwrap_or_default();
            (import.default_name.as_deref() == Some(name) && named(module) == Named::Sends)
                || import.named.iter().any(|import| {
                    import.local.as_deref() == Some(name) && named(&import.imported) == Named::Sends
                })
        })
    }

    /// Whether the callee is axios, or an instance this file creates.
    pub(super) fn is_an_instance(&self, callee: &Callee, call: Node<'_>) -> bool {
        self.is_axios_function(callee, call)
            || self.local_instance(callee, call).is_some()
            || matches!(callee, Callee::Member { object, .. }
                if object.len() == 1
                    && (self.axios_bases.contains_key(&object[0])
                        || self.bound_to_http_client(&object[0]))
                    && !self.is_shadowed(&object[0], call))
    }

    /// Whether what is called stands in for a server: it comes from a mock
    /// library, or is a Cypress command that is not named for sending.
    pub(super) fn stands_in(&self, call: Node<'_>) -> bool {
        let Some(function) = callee_of(call) else {
            return false;
        };
        let Some(root) = root_name(function) else {
            // `createServer({ routes() { this.get('/api/orders') } })`.
            return self.imports_a_mock(&MOCKS_ON_THIS)
                && matches!(self.callee_shape(function), Some(Callee::Member { object, .. })
                    if object == ["this"]);
        };
        let name = self.slice(root);
        if name == "cy" && !self.module_names.contains(name) && !self.is_shadowed(name, root) {
            // `cy.request`, or a project's own `cy.apiRequest`; `cy.get` takes
            // a selector.
            return !matches!(self.callee_shape(function), Some(Callee::Member { object, property })
                if object.len() == 1 && property != "get" && named(&property) == Named::Sends);
        }
        name == "fetchMock" || (self.imports_a_mock(&MOCK_PACKAGES) && self.is_mock(root, 0))
    }

    /// Whether the file imports, or requires, one of `packages`.
    pub(super) fn imports_a_mock(&self, packages: &[&str]) -> bool {
        *self
            .mentions_a_mock
            .get_or_init(|| MOCK_PACKAGES.iter().any(|name| self.source.contains(name)))
            && (self
                .analysis
                .imports
                .iter()
                .any(|import| !import.type_only && is_package(&import.specifier, packages))
                || self.analysis.axios.instances.iter().any(|instance| {
                    matches!(&instance.binding, AxiosBinding::Loaded { specifier, .. }
                        if is_package(specifier, packages))
                }))
    }

    /// Whether the name read at `node` is a mock library's, or holds what one
    /// made: `const http = createOpenApiHttp()`.
    fn is_mock(&self, node: Node<'_>, depth: usize) -> bool {
        const MAX_NAMES: usize = 4;
        let name = self.slice(node);
        let local = self.scopes.shadowing_binding(name, node, self.source);
        if local.is_none() && self.names_a_mock(name) {
            return true;
        }
        depth < MAX_NAMES
            && self
                .value_of(node)
                .and_then(root_name)
                .is_some_and(|root| self.slice(root) != name && self.is_mock(root, depth + 1))
    }

    /// The value a declaration gives the name read at `node`, whole or taken
    /// apart: `useRequest()` for the `run` of `const { run } = useRequest()`.
    fn value_of(&self, node: Node<'_>) -> Option<Node<'src>> {
        let name = self.slice(node);
        let binding = self
            .scopes
            .shadowing_binding(name, node, self.source)
            .or_else(|| self.module_binding(name))?;
        let holder = bound_by(binding)?;
        (holder.kind() == "variable_declarator")
            .then(|| holder.child_by_field_name("value"))
            .flatten()
    }

    /// Whether the file imports, or requires, `name` from a mock library.
    fn names_a_mock(&self, name: &str) -> bool {
        let imported = |import: &crate::model::Import| {
            import.default_name.as_deref() == Some(name)
                || import.namespace_name.as_deref() == Some(name)
                || import
                    .named
                    .iter()
                    .any(|named| named.local.as_deref().unwrap_or(&named.imported) == name)
        };
        self.analysis
            .imports
            .iter()
            .any(|import| is_package(&import.specifier, &MOCK_PACKAGES) && imported(import))
            || self.analysis.axios.instances.iter().any(|instance| {
                instance.name == name
                    && matches!(&instance.binding, AxiosBinding::Loaded { specifier, .. }
                        if is_package(specifier, &MOCK_PACKAGES))
            })
    }

    /// Where a declaration of the module's own binds `name`.
    fn module_binding(&self, name: &str) -> Option<Node<'src>> {
        let root = self.scopes.root;
        declaration_of(root, name, self.source).or_else(|| {
            let mut cursor = root.walk();
            root.named_children(&mut cursor)
                .filter(|statement| statement.kind() == "export_statement")
                .find_map(|statement| declaration_of(statement, name, self.source))
        })
    }

    /// `expect(sent).toEqual({ url })`, `assert.deepEqual(sent, { url })`.
    fn asserts(&self, function: Node<'_>) -> bool {
        root_name(function).is_some_and(|root| matches!(self.slice(root), "expect" | "assert"))
    }

    /// Whether the callee is a function of the language that only handles
    /// values. `Object.assign` builds a config, for whatever it is passed to.
    pub(super) fn is_built_in(&self, callee: Option<&Callee>, call: Node<'_>) -> bool {
        matches!(callee, Some(Callee::Member { object, property })
            if object.len() == 1
                && is_in(&BUILT_IN, &object[0])
                && (object[0] != "Object" || property != "assign")
                && !self.module_names.contains(&object[0])
                && !self.is_shadowed(&object[0], call))
    }

    /// Whether an object literal has the key `name`, in any form.
    fn states(&self, object: Node<'_>, name: &str) -> bool {
        let mut cursor = object.walk();
        object.named_children(&mut cursor).any(|member| {
            let key = match member.kind() {
                "pair" => member.child_by_field_name("key"),
                "method_definition" => member.child_by_field_name("name"),
                "shorthand_property_identifier" => Some(member),
                _ => None,
            };
            key.is_some_and(|key| self.slice(key).trim_matches(['"', '\'']) == name)
        })
    }
}

/// The name of the function called: `post` in `(o.client ?? client).post`, and
/// `useApi` in `useApi()({ url })` and in `await useApi()`.
pub(super) fn called_name<'s>(function: Node<'_>, source: &'s str) -> Option<&'s str> {
    let mut function = unwrap_typescript_value(function);
    loop {
        let next = match function.kind() {
            "identifier" => break,
            "member_expression" => {
                function = function.child_by_field_name("property")?;
                break;
            }
            "call_expression" => callee_of(function)?,
            "new_expression" => function.child_by_field_name("constructor")?,
            "await_expression" => function.named_child(0)?,
            _ => return None,
        };
        function = unwrap_typescript_value(next);
    }
    function.utf8_text(source.as_bytes()).ok()
}

/// The name a chain of members and calls starts from: `cy` in
/// `cy.get('a').click()`.
pub(super) fn root_name(node: Node<'_>) -> Option<Node<'_>> {
    let mut node = node;
    loop {
        node = unwrap_typescript_value(node);
        node = match node.kind() {
            "identifier" | "shorthand_property_identifier" => return Some(node),
            "member_expression" | "subscript_expression" => node.child_by_field_name("object")?,
            "call_expression" => callee_of(node)?,
            "new_expression" => node.child_by_field_name("constructor")?,
            "await_expression" => node.named_child(0)?,
            _ => return None,
        };
    }
}

/// Whether a specifier names one of `packages`, or a module of it: `msw/node`.
fn is_package(specifier: &str, packages: &[&str]) -> bool {
    packages.iter().any(|package| {
        specifier
            .strip_prefix(package)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || package.ends_with('/'))
    })
}

/// What holds the value a pattern takes `binding` from: a declarator, a
/// function's parameters, or an arrow function for its only parameter.
fn bound_by(binding: Node<'_>) -> Option<Node<'_>> {
    let mut node = binding;
    loop {
        node = parent_of(node)?;
        if !matches!(
            node.kind(),
            "object_pattern"
                | "array_pattern"
                | "pair_pattern"
                | "rest_pattern"
                | "assignment_pattern"
                | "object_assignment_pattern"
                | "required_parameter"
                | "optional_parameter"
        ) {
            return Some(node);
        }
    }
}

/// What the object a method is called on is named for: `httpClient` sends.
pub(super) fn object_named(callee: Option<&Callee>) -> Named {
    let Some(Callee::Member { object, .. }) = callee else {
        return Named::Nothing;
    };
    let words = words(object.last().map(String::as_str).unwrap_or_default());
    if words.first().is_some_and(|first| is_in(&DOES_ELSE, first))
        || words.iter().any(|word| is_in(&STANDS_FOR, word))
    {
        Named::DoesElse
    } else if words.iter().any(|word| is_in(&SENDING_OBJECTS, word)) {
        Named::Sends
    } else {
        Named::Nothing
    }
}

pub(super) fn named(name: &str) -> Named {
    if HttpMethodHint::from_name(name).is_some() {
        return Named::Sends;
    }
    let words = words(name);
    let first = words.first().map(String::as_str).unwrap_or_default();
    if is_in(&DOES_ELSE, first)
        || is_in(&DOES_ELSE_ALONE, &name.to_ascii_lowercase())
        || words.iter().any(|word| is_in(&STANDS_FOR, word))
    {
        Named::DoesElse
    } else if words.iter().any(|word| is_in(&SENDS, word)) {
        Named::Sends
    } else {
        Named::Nothing
    }
}

fn is_in(list: &[&str], word: &str) -> bool {
    list.contains(&word)
}

/// The words of a name, in lower case: `useHTTPClient` is `use`, `http` and
/// `client`.
pub(super) fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let characters: Vec<char> = name.chars().collect();
    for (at, &character) in characters.iter().enumerate() {
        let starts = character.is_uppercase()
            && at > 0
            && (!characters[at - 1].is_uppercase()
                || characters
                    .get(at + 1)
                    .is_some_and(|next| next.is_lowercase()));
        if (starts || !character.is_alphanumeric()) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if character.is_alphanumeric() {
            word.extend(character.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_read_by_its_words() {
        assert_eq!(words("useHTTPClient"), ["use", "http", "client"]);
        assert_eq!(words("__request"), ["request"]);
        assert_eq!(words("$http"), ["http"]);
        assert_eq!(words("get_api2"), ["get", "api2"]);
        assert!(words("$").is_empty());
    }

    #[test]
    fn a_name_says_what_its_function_does() {
        for name in [
            "get",
            "POST",
            "request",
            "__request",
            "$http",
            "useFetch",
            "ajax",
            "apiClient",
            "SupersetClient",
            "customAxios",
            "uploadFile",
            "fetchInfo",
        ] {
            assert_eq!(named(name), Named::Sends, "{name}");
        }
        for name in [
            "track",
            "trackApi",
            "info",
            "logRequest",
            "push",
            "setRequest",
            "createMockRequest",
            "intercept",
            "deepEqual",
            "toHaveBeenCalledWith",
            "useState",
            "navigateTo",
        ] {
            assert_eq!(named(name), Named::DoesElse, "{name}");
        }
        for name in [
            "customInstance",
            "render",
            "useTable",
            "assign",
            "merge",
            "",
            "settings",
        ] {
            assert_eq!(named(name), Named::Nothing, "{name}");
        }
    }
}
