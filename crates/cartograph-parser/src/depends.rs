//! What a Python file says of the functions `FastAPI` calls before an endpoint
//! (#318).
//!
//! ```text
//! CurrentUser = Annotated[User, Depends(get_current_user)]
//!
//! @router.get("/orders", dependencies=[Depends(verify_key)])
//! def read_orders(user: CurrentUser, order=Depends(current_order)): ...
//! ```
//!
//! No call to `get_current_user` is written anywhere: the framework makes it,
//! because a signature or a list names it. These facts are the signatures and
//! the lists, reduced to the few shapes that can name one. Whether a name in
//! them is a function of the project, and which routes a router's list holds
//! for, is for the resolver to decide (`cartograph_resolver::python_calls`).
//!
//! `Depends` and `Security` count under any name the file imports them by from
//! `fastapi`, and never by the name alone: other libraries have a `Depends`.

use crate::model::{NameBinding, Span};

/// The methods whose decorator puts a function on a path. Starlette's own
/// `route` and `websocket_route` hand the function a request and nothing else.
pub const ROUTE_DECORATORS: [&str; 10] = [
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "head",
    "options",
    "trace",
    "api_route",
    "websocket",
];

/// The facts of one file; see the [module documentation](self).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DependsFacts {
    /// The parameters that declare a dependency, or may through a name.
    pub parameters: Vec<DependsParameter>,
    /// The functions put on a path, by a decorator or a registration.
    pub endpoints: Vec<DependsEndpoint>,
    /// The `dependencies=` of routers, applications and inclusions.
    pub lists: Vec<DependsList>,
    /// The module's names that hold a dependency, or may through another name.
    pub names: Vec<DependsName>,
    /// The functions whose every `return` gives the one function defined in
    /// them, and that function: `require_role` and its `checker`.
    pub handed_out: Vec<(Span, Span)>,
    /// The classes with a metaclass that is not `ABCMeta`, which decides what
    /// calling one does.
    pub metaclasses: Vec<Span>,
    /// What replaces a dependency: `app.dependency_overrides[f] = g`.
    pub overrides: Vec<DependsOverride>,
    /// Every binding in a function or a class of a name used here.
    /// [`FileAnalysis::name_bindings`](crate::model::FileAnalysis::name_bindings)
    /// keeps only those of a name that is called.
    pub bindings: Vec<NameBinding>,
}

/// One parameter of a function or method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependsParameter {
    /// Where the function is: the span of its symbol.
    pub function: Span,
    /// The parameter's name.
    pub name: String,
    /// The whole parameter.
    pub at: Span,
    /// Its default, when that is or may be a dependency.
    pub default: Option<DependsValue>,
    /// Its annotation, when that states or may state one, or names the class
    /// that `Depends()` leaves out.
    pub annotation: Option<DependsValue>,
}

/// A function put on a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependsEndpoint {
    /// The decorator or the registering call, as
    /// [`RouteObservation::span`](crate::model::RouteObservation::span).
    pub at: Span,
    /// The router or application, as written: `router`, `self.app`.
    pub receiver: String,
    /// The function.
    pub handler: EndpointHandler,
    /// The `dependencies=` of the route itself.
    pub dependencies: Option<DependsValue>,
    /// The decorators between the route's and the function, as written. One
    /// may leave the framework another signature to read.
    pub wrapped_by: Vec<String>,
}

/// The function of a [`DependsEndpoint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointHandler {
    /// The decorated function: the span of its symbol.
    Function(Span),
    /// What a registration is given, as written.
    Reference(String),
}

/// The `dependencies=` of a router, an application or an inclusion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependsList {
    /// The [`RouterDeclaration`](crate::model::RouterDeclaration) or the
    /// [`RouterInclusion`](crate::model::RouterInclusion), by its span.
    pub on: Span,
    /// What it is given.
    pub value: DependsValue,
}

/// A name of the module and what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependsName {
    /// The name.
    pub name: String,
    /// The statement: the span of the name's symbol.
    pub at: Span,
    /// What it holds.
    pub value: DependsValue,
}

/// A statement that gives an application a replacement for a dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependsOverride {
    /// Where it is.
    pub at: Span,
    /// What it replaces.
    pub of: DependsCallable,
}

/// An expression that states dependencies, as far as it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependsValue {
    /// `Depends(…)` or `Security(…)`.
    Marker {
        /// What it is given.
        called: DependsCallable,
        /// Where it is.
        at: Span,
    },
    /// A name that may hold any of the others.
    Name {
        /// The name, dotted.
        name: String,
        /// Where it is.
        at: Span,
    },
    /// `Annotated[of, …]`.
    Annotated {
        /// The type, when it is a name.
        of: Option<String>,
        /// What may state a dependency among the rest, in order. A `Query()` is
        /// [`Unread`](Self::Unread): `FastAPI` goes by the last thing of its
        /// own.
        rest: Vec<DependsValue>,
    },
    /// A list, a tuple, or several joined with `+` or unpacked into one.
    List(Vec<DependsValue>),
    /// Something else, which may hold or replace a dependency.
    Unread,
}

/// What a `Depends(…)` is given to call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependsCallable {
    /// Nothing: the parameter's own type is called.
    Annotation,
    /// A name, dotted: `get_user`, `service.get`.
    Name(String),
    /// What a call returns, or a method of that: `RoleChecker("admin")`,
    /// `Service().get`.
    Made {
        /// What is called, dotted.
        callee: String,
        /// The method taken from the result.
        attribute: Option<String>,
    },
    /// Anything else: a `lambda`, `partial(f, 1)(…)`, a subscript.
    Unread,
}
