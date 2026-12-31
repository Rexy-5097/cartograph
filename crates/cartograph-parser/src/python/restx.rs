//! What a file says of where flask-restx serves a resource (#326).
//!
//! ```text
//! api = Api(app, prefix="/api")
//! users = Namespace("users")
//! api.add_namespace(users, path="/users")
//! @users.route("/me")
//! class Me(Resource): ...                     GET /api/users/me
//! ```
//!
//! flask-restplus is the same library under its former name. The library is not
//! read: its classes are known by their names and the file's imports, and the
//! resolver decides whether they are the library's.

use tree_sitter::Node;

use super::{Walker, first_name, is_known_registrar};
use crate::model::{
    HttpMethodHint, RouteDeclarationStyle, RouteObservation, RouterDeclaration, Span, SymbolKind,
    UrlObservation,
};
use crate::settings::StatedPath;
use crate::syntax::span_of;

/// Whether `library`, the first part of a module's name, is flask-restx.
fn is_restx(library: &str) -> bool {
    matches!(library, "flask_restx" | "flask_restplus")
}

/// What a class builds, as far as its name says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MadeAs {
    Api,
    Namespace,
}

impl MadeAs {
    fn by_name(class: &str) -> Option<Self> {
        if class.ends_with("Api") || class.ends_with("API") {
            Some(Self::Api)
        } else {
            class.ends_with("Namespace").then_some(Self::Namespace)
        }
    }
}

/// The HTTP method a function of a class called `name` serves: `get`, and not
/// `GET`, which Flask does not look for.
fn served(name: &str) -> Option<HttpMethodHint> {
    HttpMethodHint::from_name(name).filter(|_| name.bytes().all(|b| b.is_ascii_lowercase()))
}

impl Walker<'_, '_> {
    fn imports_restx(&self) -> bool {
        let mut imports = self.analysis.imports.iter();
        imports.any(|i| is_restx(first_name(&i.specifier)))
    }

    /// Records what may be a flask-restx object: with the routers when the file
    /// imports the library, else where only the resolver looks.
    pub(super) fn keep_restx(&mut self, declaration: RouterDeclaration) {
        if self.imports_restx() {
            self.analysis.routers.push(declaration);
        } else {
            self.analysis.router_facts.restx.push(declaration);
        }
    }

    /// Records what `return Api(app)` hands out, under the name `return`, which
    /// nothing else can have. Whether there is any.
    pub(super) fn keep_returned_restx(
        &mut self,
        returned: &[(Node<'_>, Option<Node<'_>>)],
    ) -> bool {
        if !self.imports_restx() {
            return false;
        }
        let found: Vec<_> = returned
            .iter()
            .filter_map(|(statement, value)| {
                let call = value.filter(|v| v.kind() == "call")?;
                let function = call.child_by_field_name("function")?;
                let arguments = call.child_by_field_name("arguments");
                let span = span_of(*statement, self.source);
                self.restx_object("return", function, arguments, span)
            })
            .collect();
        let any = !found.is_empty();
        self.analysis.router_facts.restx.extend(found);
        any
    }

    /// `name = api.namespace("users")`, which makes a namespace and adds it.
    pub(super) fn namespace_of_an_api(
        &self,
        name: &str,
        function: Node<'_>,
        arguments: Option<Node<'_>>,
        span: Span,
    ) -> Option<RouterDeclaration> {
        let attribute = function.child_by_field_name("attribute")?;
        if self.slice(attribute) != "namespace" || arguments?.named_child_count() == 0 {
            return None;
        }
        let object = function.child_by_field_name("object")?;
        let prefix = self.namespace_path(arguments);
        Some(RouterDeclaration {
            name: name.to_owned(),
            prefix: prefix.literal,
            prefix_unresolved: prefix.unresolved,
            prefix_expression: prefix.expression,
            constructor: "namespace".to_owned(),
            arguments: Vec::new(),
            flask_restx: true,
            made_on: Some(self.router_value(object).written()),
            span,
        })
    }

    /// `name = Api(app, prefix="/v1")` or `name = Namespace("users")`, by any
    /// class of such a name: projects derive their own from both.
    pub(super) fn restx_object(
        &self,
        name: &str,
        function: Node<'_>,
        arguments: Option<Node<'_>>,
        span: Span,
    ) -> Option<RouterDeclaration> {
        let (_, class) = self.library_class(function)?;
        let kind = MadeAs::by_name(&class).or_else(|| self.derived_here(&class))?;
        let (prefix, made_on) = if kind == MadeAs::Api {
            // Its place among the arguments the library's `Api` takes.
            let prefix = self.path_argument(arguments, "prefix", Some(18));
            (prefix, self.application_given(arguments))
        } else {
            (self.namespace_path(arguments), None)
        };
        Some(RouterDeclaration {
            name: name.to_owned(),
            prefix: prefix.literal,
            prefix_unresolved: prefix.unresolved,
            prefix_expression: prefix.expression,
            constructor: self.dotted(function)?,
            arguments: Vec::new(),
            flask_restx: true,
            made_on,
            span,
        })
    }

    /// What a class of this file is by the names of its bases, `class
    /// Rest(Api)`, in a file that imports the library.
    fn derived_here(&self, class: &str) -> Option<MadeAs> {
        if !self.imports_restx() {
            return None;
        }
        let mut symbols = self.analysis.symbols.iter();
        let declared = symbols.find(|s| s.kind == SymbolKind::Class && s.name == class)?;
        declared.bases.iter().find_map(|base| MadeAs::by_name(base))
    }

    /// The `app` of `Api(app)` or `Api(app=app)`, as written. `None` when there
    /// is none: the `Api` is given it later, by `init_app`.
    fn application_given(&self, arguments: Option<Node<'_>>) -> Option<String> {
        let arguments = arguments?;
        let mut cursor = arguments.walk();
        let given: Vec<_> = arguments.named_children(&mut cursor).collect();
        let first = given.iter().find(|n| n.kind() != "comment")?;
        let value = match first.kind() {
            "list_splat" => return None,
            "keyword_argument" | "dictionary_splat" => given
                .iter()
                .filter(|n| n.kind() == "keyword_argument")
                .find(|n| {
                    n.child_by_field_name("name")
                        .is_some_and(|name| self.slice(name) == "app")
                })?
                .child_by_field_name("value")?,
            _ => *first,
        };
        (value.kind() != "none").then(|| self.router_value(value).written())
    }

    /// The path a namespace is served under, and whether it is not known: its
    /// `path`, or `/` and its name when that is absent or empty. The library
    /// takes the slashes off the end.
    fn namespace_path(&self, arguments: Option<Node<'_>>) -> StatedPath {
        let stated = self.path_argument(arguments, "path", Some(2));
        let path = match stated.literal {
            Some(path) if !path.is_empty() => path,
            None if stated.unresolved => return stated,
            _ => match self.path_argument(arguments, "name", Some(0)).literal {
                Some(name) => format!("/{name}"),
                None => return StatedPath::unseen(),
            },
        };
        StatedPath::literal(path.trim_end_matches('/').to_owned())
    }

    /// `@ns.route("/me", "/self")` on a class, in a file that imports
    /// flask-restx: one route for each URL. An empty one is served at the
    /// namespace's own path. Whether this is such a decorator.
    pub(super) fn extract_restx_routes(
        &mut self,
        object: &[String],
        arguments: Option<Node<'_>>,
        decorator: Node<'_>,
        decorated: Node<'_>,
    ) -> bool {
        let class = decorated
            .child_by_field_name("definition")
            .filter(|definition| definition.kind() == "class_definition");
        let (Some(class), Some(arguments)) = (class, arguments) else {
            return false;
        };
        if !self.imports_restx() {
            return false;
        }
        let mut cursor = arguments.walk();
        let urls: Vec<_> = arguments
            .named_children(&mut cursor)
            .filter(|n| {
                !matches!(
                    n.kind(),
                    "comment" | "keyword_argument" | "dictionary_splat"
                )
            })
            .collect();
        if urls.is_empty() {
            return false;
        }
        let known_registrar = is_known_registrar(object);
        let methods = self.resource_methods(arguments, class);
        let handler = class.child_by_field_name("name").map(|n| self.text(n));
        for url in urls {
            let path = self.url_observation(url);
            let read = match &path {
                // `users` + `me` is one word to the library, which refuses it
                // or serves `/usersme`: not a path this analysis reads.
                UrlObservation::Literal { value } => value.is_empty() || value.starts_with('/'),
                _ => known_registrar || self.is_path_literal(url),
            };
            if read {
                self.analysis.routes.push(RouteObservation {
                    style: RouteDeclarationStyle::RouteDecorator,
                    methods: methods.clone(),
                    receiver: Some(object.join(".")),
                    path,
                    handler: handler.clone(),
                    span: span_of(decorator, self.source),
                });
            }
        }
        true
    }

    /// The methods a resource serves: those the decorator states, or the ones
    /// its class defines functions for, as Flask reads it. Empty when the class
    /// may have others: from another base, or put there by anything but a plain
    /// `def`.
    fn resource_methods(&self, arguments: Node<'_>, class: Node<'_>) -> Vec<HttpMethodHint> {
        let mut cursor = arguments.walk();
        let stated = arguments.named_children(&mut cursor).any(|n| {
            n.kind() == "dictionary_splat"
                || n.child_by_field_name("name")
                    .is_some_and(|name| self.slice(name) == "methods")
        });
        if stated {
            return self.route_decorator_methods(Some(arguments));
        }
        let (Some(bases), Some(body)) = (
            class.child_by_field_name("superclasses"),
            class.child_by_field_name("body"),
        ) else {
            return Vec::new();
        };
        let mut bases = bases.named_children(&mut cursor).peekable();
        if bases.peek().is_none() || !bases.all(|base| self.is_the_resource(base)) {
            return Vec::new();
        }
        let mut methods = Vec::new();
        for statement in body.named_children(&mut body.walk()) {
            let defined = match statement.kind() {
                "decorated_definition" => statement.child_by_field_name("definition"),
                _ => Some(statement),
            };
            let name = defined.and_then(|d| match d.kind() {
                "function_definition" | "class_definition" => d.child_by_field_name("name"),
                "expression_statement" => plainly_bound(d),
                _ => None,
            });
            match (name.map(|n| self.slice(n)), defined.map(|d| d.kind())) {
                (_, Some("comment" | "pass_statement")) => {}
                (Some(name), Some("function_definition")) => methods.extend(served(name)),
                (Some(name), _) if name != "methods" && served(name).is_none() => {}
                (None, Some("expression_statement")) if binds_nothing(statement) => {}
                _ => return Vec::new(),
            }
        }
        methods
    }

    /// Whether a base class is flask-restx's `Resource`, which serves no method
    /// itself, and not one of the file's own under that name.
    fn is_the_resource(&self, base: Node<'_>) -> bool {
        base.kind() == "comment"
            || self
                .library_class(base)
                .is_some_and(|(library, class)| is_restx(library) && class == "Resource")
                && !self
                    .analysis
                    .symbols
                    .iter()
                    .any(|s| s.enclosing.is_none() && s.name == self.slice(base))
    }
}

/// The one name a statement such as `method_decorators = [login]` binds.
fn plainly_bound(statement: Node<'_>) -> Option<Node<'_>> {
    let assignment = statement
        .named_child(0)
        .filter(|n| n.kind() == "assignment")?;
    // `get = post = view` binds two.
    let right = assignment.child_by_field_name("right");
    if right.is_some_and(|right| right.kind() == "assignment") {
        return None;
    }
    let left = assignment.child_by_field_name("left")?;
    (left.kind() == "identifier").then_some(left)
}

/// Whether a statement is a docstring or `...`.
fn binds_nothing(statement: Node<'_>) -> bool {
    let only = statement.named_child(0);
    statement.named_child_count() == 1
        && only.is_some_and(|n| matches!(n.kind(), "string" | "concatenated_string" | "ellipsis"))
}
