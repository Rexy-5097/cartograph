//! What a request's URL is made of (#343).
//!
//! [`HttpCallObservation::url`](crate::model::HttpCallObservation::url) keeps
//! the URL as the call writes it. When that is a name, `fetch(url)`, or a
//! chain with a call in it, `"/api/orders?" + query.toString()`, the text says
//! little. The facts here are read from the syntax tree beside it: what the
//! names in scope at the call hold, and which parts are not known.

use crate::model::Span;

/// What a `TypeScript` file says about the values its URLs are made of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlValues {
    /// One entry for each request whose URL is more than a plain string,
    /// sorted by where the request is.
    pub requests: Vec<RequestUrl>,
    /// The module's own `const`s that text, or an object holding text, may be
    /// read from, and its functions that give text, in source order.
    pub named: Vec<NamedUrlValue>,
    /// What the file does to the objects its module-level names hold that may
    /// leave another value in them.
    pub changes: Vec<UrlChange>,
}

impl UrlValues {
    /// Requests come nearly in order: one inside the receiver of another,
    /// `api.get(url).then(…)`, starts before the outer one's method does.
    pub(crate) fn add(&mut self, request: RequestUrl) {
        self.requests.insert(self.at(request.span), request);
    }

    fn at(&self, span: Span) -> usize {
        self.requests
            .partition_point(|request| place(request.span) < place(span))
    }

    /// What is read of the URL of the request at `span`.
    #[must_use]
    pub fn request(&self, span: Span) -> Option<&RequestUrl> {
        self.requests
            .get(self.at(span))
            .filter(|found| found.span == span)
    }

    /// Whether the request at `span` is one the global `fetch` sends without a
    /// method, so that it is a GET if its URL is a string.
    #[must_use]
    pub fn sends_get(&self, span: Span) -> bool {
        self.request(span).is_some_and(|request| request.sends_get)
    }
}

/// The order [`UrlValues::requests`] is kept in.
fn place(span: Span) -> (u32, u32, u32, u32) {
    (
        span.start_line,
        span.start_column,
        span.end_line,
        span.end_column,
    )
}

/// A `const` or a function of the module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedUrlValue {
    /// Its name.
    pub name: String,
    /// What it is declared as.
    pub value: UrlValue,
    /// Whether code that is given the object may write to it.
    pub sealed: Sealed,
}

/// What keeps other code from writing to an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sealed {
    /// Nothing.
    No,
    /// `Object.freeze(…)`: only the objects in it can be written to.
    Outside,
    /// `as const`: nothing in it can be written to.
    Whole,
}

/// Something that may leave another value in an object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UrlChange {
    /// The name the object is reached by, an import or a `const` of the file,
    /// and the members after it, `*` for one that is computed.
    pub path: Vec<String>,
    /// What is done there.
    pub how: UrlChangeKind,
}

/// See [`UrlChange`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UrlChangeKind {
    /// It is written to, deleted, or merged into.
    Written,
    /// It is given to other code, which may write to what it holds.
    Handed,
    /// It is held by another `const` of the file, through which it may be
    /// changed: `const ENDPOINTS = { orders: ORDERS }`.
    Held(String),
}

/// The URL of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestUrl {
    /// The request, by its [`HttpCallObservation::span`](crate::model::HttpCallObservation::span).
    pub span: Span,
    /// What the URL is made of; `None` when nothing of it can be read.
    pub value: Option<UrlValue>,
    /// Whether the global `fetch` is given no method, and the call does not
    /// itself show that its URL is a string. `fetch(new Request(url, init))`
    /// looks the same and sends the method of `init`.
    pub sends_get: bool,
}

/// A value a URL is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlValue {
    /// This text.
    Text(String),
    /// These values, one after another.
    Joined(Vec<UrlValue>),
    /// A choice of which every outcome is empty or starts with `?` or `#`, as
    /// the source writes it: `` q ? `?q=${q}` : "" ``.
    QueryOrNothing(String),
    /// What a name of the module holds: a constant of its own, or an import.
    Name(String),
    /// A member of an object, by a name the source states: `URLS.orders`.
    Member {
        /// The object.
        of: Box<UrlValue>,
        /// The member.
        key: String,
        /// The whole expression, as the source writes it.
        written: String,
    },
    /// An object literal, by its entries in source order.
    Object(Vec<UrlEntry>),
    /// A function that gives this value, whatever it is called with.
    Function(Box<UrlValue>),
    /// The argument in this place, in what a [`Function`](Self::Function)
    /// gives.
    Argument(u32),
    /// The argument in this place, or this value when the call leaves it out:
    /// `(id = "") => …`.
    ArgumentOr {
        /// The place of the argument.
        position: u32,
        /// What the parameter is when nothing is given.
        default: Box<UrlValue>,
    },
    /// What a function gives for these arguments.
    Call {
        /// The function.
        of: Box<UrlValue>,
        /// The arguments, in order.
        args: Vec<UrlValue>,
        /// Whether one of them is a spread, so that there may be more or fewer
        /// than `args` says.
        is_spread: bool,
        /// The whole call, as the source writes it.
        written: String,
    },
    /// Something that is not read, as the source writes it.
    Unread(String),
}

/// An entry of an object literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlEntry {
    /// `name: value`.
    Property {
        /// The member it gives a value.
        name: String,
        /// The value.
        value: UrlValue,
    },
    /// `...value`.
    Spread(UrlValue),
    /// Something that may give any member a value: a computed key.
    Open,
}
