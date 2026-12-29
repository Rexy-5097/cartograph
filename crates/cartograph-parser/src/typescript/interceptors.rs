//! Whether an axios interceptor leaves a request's address alone (#310).
//!
//! `api.interceptors.request.use(config => …)` is given every request on `api`
//! before it is sent, and may give it another base. Most only add a header.
//! One whose code can be read, and does nothing to the address, leaves the
//! base of the instance what it was created with. Any other makes it unknown.
//!
//! A response interceptor is given a response: the request was sent already.
//! Sending it again, or signing out, is a request of its own.

use super::outline::Outline;
use super::{Walker, is_assigned};
use crate::syntax::text_of;

/// The parts of a request's config that say where it is sent, or by what.
const ADDRESS: [&str; 8] = [
    "url",
    "baseURL",
    "allowAbsoluteUrls",
    "method",
    "adapter",
    "proxy",
    "socketPath",
    "beforeRedirect",
];

fn is_address(name: &str) -> bool {
    ADDRESS.contains(&name)
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function"
            | "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "method_definition"
    )
}

impl Walker<'_> {
    /// Whether what is done with an instance's `interceptors`, the member
    /// expression at `at`, leaves the address of its requests alone.
    pub(super) fn leaves_the_address(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        // `api.interceptors.request.use(…)`: each is the object of the next.
        let Some((which, property)) = self.member_of(at, outline) else {
            return false;
        };
        if property == "response" {
            return true;
        }
        let Some((method, name)) = self.member_of(which, outline) else {
            return false;
        };
        if property != "request" {
            return false;
        }
        let call = outline.parent(method);
        if outline.kinds[call] != "call_expression"
            || outline.nodes[call].child_by_field_name("function") != Some(outline.nodes[method])
        {
            return false;
        }
        match name.as_str() {
            "eject" | "clear" => true,
            "use" => outline.nodes[call]
                .child_by_field_name("arguments")
                .and_then(|arguments| outline.find(arguments))
                .and_then(|arguments| {
                    let mut given = outline.children(arguments);
                    given.find(|at| outline.kinds[*at] != "comment")
                })
                .is_some_and(|handler| self.handler_leaves_the_address(handler, outline)),
            _ => false,
        }
    }

    /// The member expression the node at `at` is the object of, with the name
    /// of the member.
    fn member_of(&self, at: usize, outline: &Outline<'_, '_>) -> Option<(usize, String)> {
        let parent = outline.parent(at);
        let member = outline.nodes[parent];
        (outline.kinds[parent] == "member_expression"
            && member.child_by_field_name("object") == Some(outline.nodes[at]))
        .then_some(())?;
        let name = member.child_by_field_name("property")?;
        Some((parent, self.text(name)))
    }

    /// Whether a request interceptor's handler leaves the address alone:
    /// nothing in it does anything to its config but what
    /// [`Self::use_leaves_the_address`] accepts.
    fn handler_leaves_the_address(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        let handler = match outline.kinds[at] {
            "null" | "undefined" => return true,
            "arrow_function" | "function_expression" => at,
            "identifier" => match self.function_called(at, outline) {
                Some(function) => function,
                None => return false,
            },
            _ => return false,
        };
        let node = outline.nodes[handler];
        let parameter = node.child_by_field_name("parameter").or_else(|| {
            let parameters = node.child_by_field_name("parameters")?;
            let mut cursor = parameters.walk();
            let first = parameters
                .named_children(&mut cursor)
                .find(|parameter| parameter.kind() != "comment")?;
            // Not `{ headers, ...rest }`, nor `config = {}`.
            (first.child_by_field_name("value").is_none())
                .then(|| first.child_by_field_name("pattern"))
                .flatten()
        });
        let Some(parameter) = parameter.filter(|name| name.kind() == "identifier") else {
            return false;
        };
        let config = text_of(parameter, self.source);
        self.gives_back_the_config(handler, &config, outline)
            && outline.range(handler).all(|at| {
                let kind = outline.kinds[at];
                if !matches!(kind, "identifier" | "shorthand_property_identifier") {
                    return true;
                }
                let node = outline.nodes[at];
                let name = self.slice(node);
                // `arguments[0]` is the config under another name.
                name != "arguments"
                    && (name != config
                        || node == parameter
                        || self.use_leaves_the_address(at, outline))
            })
    }

    /// The function a name of the module's own is declared as, once.
    fn function_called(&self, at: usize, outline: &Outline<'_, '_>) -> Option<usize> {
        let name = self.slice(outline.nodes[at]);
        if self.is_shadowed(name, outline.nodes[at]) {
            return None;
        }
        let mut declared = (0..outline.len()).filter(|&at| {
            let is_named = |node: tree_sitter::Node<'_>| {
                node.child_by_field_name("name")
                    .is_some_and(|n| self.slice(n) == name)
            };
            matches!(
                outline.kinds[at],
                "function_declaration" | "variable_declarator"
            ) && is_named(outline.nodes[at])
        });
        let (only, None) = (declared.next()?, declared.next()) else {
            return None;
        };
        if outline.kinds[only] == "function_declaration" {
            return Some(only);
        }
        // `const`, so that nothing gives the name another function.
        let is_const = outline.nodes[outline.parent(only)]
            .child(0)
            .is_some_and(|keyword| keyword.kind() == "const");
        let value = outline.nodes[only].child_by_field_name("value")?;
        (is_const && matches!(value.kind(), "arrow_function" | "function_expression"))
            .then(|| outline.find(value))
            .flatten()
    }

    /// Whether one use of the config, the identifier at `at`, leaves the
    /// address alone.
    fn use_leaves_the_address(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        let node = outline.nodes[at];
        let parent = outline.parent(at);
        let holder = outline.nodes[parent];
        match outline.kinds[parent] {
            // `config.headers.Authorization = …`, or a read of `config.url`.
            "member_expression" => {
                holder.child_by_field_name("object") == Some(node)
                    && holder.child_by_field_name("property").is_some_and(|name| {
                        !is_address(self.slice(name)) || !Self::may_write(parent, outline)
                    })
            }
            // `const { headers } = config`.
            "variable_declarator" => holder.child_by_field_name("name").is_some_and(|pattern| {
                let mut cursor = pattern.walk();
                pattern.kind() == "object_pattern"
                    && pattern
                        .named_children(&mut cursor)
                        .all(|entry| entry.kind() != "rest_pattern")
            }),
            // `{ ...config, headers }`, given back.
            "spread_element" => {
                let object = outline.parent(parent);
                outline.kinds[object] == "object"
                    && self.states_no_address(object, parent, outline)
                    && self.is_given_back(object, outline)
            }
            // `if (config && config.headers)`.
            "binary_expression"
            | "unary_expression"
            | "if_statement"
            | "parenthesized_expression"
                if Self::is_a_condition(at, outline) =>
            {
                true
            }
            _ => self.is_given_back(at, outline),
        }
    }

    /// Whether an object's entries, but for the spread at `spread`, name no
    /// part of an address.
    fn states_no_address(&self, object: usize, spread: usize, outline: &Outline<'_, '_>) -> bool {
        outline.children(object).all(|entry| {
            let node = outline.nodes[entry];
            entry == spread
                || match outline.kinds[entry] {
                    "comment" => true,
                    "shorthand_property_identifier" => !is_address(self.slice(node)),
                    "pair" => node.child_by_field_name("key").is_some_and(|key| {
                        key.kind() == "property_identifier" && !is_address(self.slice(key))
                    }),
                    _ => false,
                }
        })
    }

    /// Whether the value at `at` is what a function gives back:
    /// `return config`, `=> config`, `return Promise.resolve(config)`.
    fn is_given_back(&self, at: usize, outline: &Outline<'_, '_>) -> bool {
        let mut value = at;
        loop {
            let parent = outline.parent(value);
            let holder = outline.nodes[parent];
            match outline.kinds[parent] {
                "return_statement" => return true,
                "arrow_function" => {
                    return holder.child_by_field_name("body") == Some(outline.nodes[value]);
                }
                "parenthesized_expression"
                | "as_expression"
                | "satisfies_expression"
                | "non_null_expression"
                | "ternary_expression" => value = parent,
                "arguments" => {
                    let call = outline.parent(parent);
                    if self.called(call, outline) != Some("Promise.resolve") {
                        return false;
                    }
                    value = call;
                }
                _ => return false,
            }
        }
    }

    /// What the call at `at` calls, as written.
    fn called(&self, at: usize, outline: &Outline<'_, '_>) -> Option<&str> {
        let function = outline.nodes[at].child_by_field_name("function")?;
        Some(self.slice(function))
    }

    /// Whether everything a function gives back is the config: another object,
    /// `{ url: '/v2' + config.url }`, may say another address.
    fn gives_back_the_config(
        &self,
        function: usize,
        config: &str,
        outline: &Outline<'_, '_>,
    ) -> bool {
        let body = outline.nodes[function].child_by_field_name("body");
        let body = body.and_then(|body| outline.find(body));
        if let Some(body) = body.filter(|body| outline.kinds[*body] != "statement_block") {
            return self.is_the_config(body, config, outline);
        }
        outline.range(function).all(|at| {
            if outline.kinds[at] != "return_statement" {
                return true;
            }
            let mut around = outline.parent(at);
            while !is_function(outline.kinds[around]) && around > 0 {
                around = outline.parent(around);
            }
            around != function
                || outline
                    .children(at)
                    .find(|value| outline.kinds[*value] != "comment")
                    .is_none_or(|value| self.is_the_config(value, config, outline))
        })
    }

    fn is_the_config(&self, at: usize, config: &str, outline: &Outline<'_, '_>) -> bool {
        let inner = |at: usize| {
            let mut children = outline.children(at);
            children.find(|child| outline.kinds[*child] != "comment")
        };
        match outline.kinds[at] {
            "identifier" => self.slice(outline.nodes[at]) == config,
            // What it states is read where its spread is.
            "object" => outline.children(at).any(|entry| {
                outline.kinds[entry] == "spread_element"
                    && inner(entry).is_some_and(|of| self.slice(outline.nodes[of]) == config)
            }),
            "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "await_expression" => {
                inner(at).is_some_and(|value| self.is_the_config(value, config, outline))
            }
            "ternary_expression" => ["consequence", "alternative"].iter().all(|branch| {
                outline.nodes[at]
                    .child_by_field_name(branch)
                    .and_then(|value| outline.find(value))
                    .is_some_and(|value| self.is_the_config(value, config, outline))
            }),
            "call_expression" => {
                let given = outline.nodes[at]
                    .child_by_field_name("arguments")
                    .and_then(|arguments| outline.find(arguments));
                let Some((called, given)) = self.called(at, outline).zip(given) else {
                    return false;
                };
                let mut given = outline
                    .children(given)
                    .filter(|value| outline.kinds[*value] != "comment");
                match called.rsplit_once('.') {
                    Some(("Promise", "reject")) => true,
                    Some(("Promise", "resolve")) => given
                        .next()
                        .is_some_and(|value| self.is_the_config(value, config, outline)),
                    // `getToken().then((token) => { …; return config; })`.
                    Some((_, "then")) => given.all(|value| {
                        is_function(outline.kinds[value])
                            && self.gives_back_the_config(value, config, outline)
                    }),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether the node at `at` is only asked whether it is there.
    fn is_a_condition(at: usize, outline: &Outline<'_, '_>) -> bool {
        let mut asked = at;
        loop {
            let parent = outline.parent(asked);
            match outline.kinds[parent] {
                "binary_expression" | "unary_expression" | "parenthesized_expression" => {
                    asked = parent;
                }
                "if_statement" => {
                    return outline.nodes[parent].child_by_field_name("condition")
                        == Some(outline.nodes[asked]);
                }
                _ => return false,
            }
        }
    }

    /// Whether the member at `at` may be given another value where it stands.
    fn may_write(at: usize, outline: &Outline<'_, '_>) -> bool {
        let parent = outline.parent(at);
        match outline.kinds[parent] {
            "assignment_expression" => is_assigned(at, outline),
            "augmented_assignment_expression" => {
                outline.nodes[parent].child_by_field_name("left") == Some(outline.nodes[at])
            }
            // `if (config.url)`, `config.url.startsWith(…)`, `f(config.url)`:
            // a string, which nothing can change.
            "member_expression"
            | "subscript_expression"
            | "arguments"
            | "binary_expression"
            | "parenthesized_expression"
            | "variable_declarator"
            | "template_substitution"
            | "ternary_expression"
            | "return_statement"
            | "pair" => false,
            "unary_expression" => super::is_delete(outline.nodes[parent]),
            _ => true,
        }
    }
}
