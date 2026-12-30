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
    /// Something that is not read, as the source writes it.
    Unread(String),
}
