//! Tree-sitter helpers shared by the language extractors.
//!
//! Private: this module names tree-sitter types, and nothing here is
//! re-exported. It exists so the TypeScript and Python extractors compute
//! spans and read node text identically — a span that means different things
//! in two languages would quietly corrupt every downstream location.

use tree_sitter::Node;

use crate::model::Span;

/// Converts a node's extent to a 1-based [`Span`].
pub(crate) fn span_of(node: Node<'_>) -> Span {
    let start = node.start_position();
    let end = node.end_position();
    #[allow(clippy::cast_possible_truncation)] // >4G-line files are not a real input
    Span {
        start_line: start.row as u32 + 1,
        start_column: start.column as u32 + 1,
        end_line: end.row as u32 + 1,
        end_column: end.column as u32 + 1,
    }
}

/// Where a request is: from the method name it invokes to the end of the call.
///
/// A call node starts where its whole callee starts, and a method call's
/// callee starts at its receiver. Written as a formatted chain —
///
/// ```text
/// return api
///   .post(apiUrl(ApiEndpoints.trace_end), {
/// ```
///
/// — that is the line holding `api`, not the request (#168; `InvenTree` writes
/// most of its requests this way). `method_name` is the invoked property of a
/// member callee; `None`, for a plain name such as `fetch`, keeps the call's
/// own start, which is already where its name is. Only the start moves: the
/// span still ends where the call does.
pub(crate) fn request_span(call: Node<'_>, method_name: Option<Node<'_>>) -> Span {
    let mut span = span_of(call);
    if let Some(name) = method_name {
        let start = span_of(name);
        span.start_line = start.start_line;
        span.start_column = start.start_column;
    }
    span
}

/// The node's source text, or empty when it is not valid UTF-8.
pub(crate) fn text_of(node: Node<'_>, source: &str) -> String {
    node.utf8_text(source.as_bytes())
        .unwrap_or_default()
        .to_owned()
}

/// Whether the node has a bare (unnamed) keyword token child with this text.
pub(crate) fn has_keyword_child(node: Node<'_>, keyword: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|c| !c.is_named() && c.kind() == keyword)
}

// Counts parent lookups, so the extractors' work-count tests see an ancestor
// climb if one comes back (issue #214). Nothing outside tests.
#[cfg(test)]
thread_local! {
    pub(crate) static PARENT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `node.parent()`: the only way the extractors take one, which
/// `clippy.toml` enforces.
///
/// tree-sitter answers it by searching down from the root, so it costs the
/// node's depth. Climbing every ancestor of every call this way made parsing
/// cubic in nesting depth (#214). Use it for a bounded number of steps only;
/// each lookup is counted in tests.
#[allow(clippy::disallowed_methods)]
pub(crate) fn parent_of(node: Node<'_>) -> Option<Node<'_>> {
    #[cfg(test)]
    PARENT_LOOKUPS.with(|v| v.set(v.get() + 1));
    node.parent()
}
