//! Tree-sitter helpers shared by the language extractors.
//!
//! Private: this module names tree-sitter types, and nothing here is
//! re-exported. It exists so the TypeScript and Python extractors compute
//! spans and read node text identically — a span that means different things
//! in two languages would quietly corrupt every downstream location.

use tree_sitter::Node;

use crate::model::Span;

/// How many bytes apart [`Source`] notes its character counts.
const STRIDE: usize = 64;

/// One file's text, as the extractors read it, with what [`span_of`] needs to
/// give a column in characters.
///
/// tree-sitter counts a column in bytes. Counting the characters from the
/// start of the line for every node would be quadratic in a minified file,
/// which is one long line, so the counts are taken once, every [`STRIDE`]
/// bytes.
pub(crate) struct Source<'a> {
    text: &'a str,
    /// How many characters start before each multiple of [`STRIDE`]. Empty
    /// for an ASCII file, where bytes and characters are the same.
    characters: Vec<u32>,
}

impl<'a> Source<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let mut characters = Vec::new();
        if !text.is_ascii() {
            let mut before = 0;
            characters.reserve_exact(text.len() / STRIDE + 1);
            characters.push(before);
            for block in text.as_bytes().chunks_exact(STRIDE) {
                before += characters_in(block);
                characters.push(before);
            }
        }
        Self { text, characters }
    }

    /// The 1-based character column of a position tree-sitter gives as a byte
    /// offset in the file and one in the line.
    fn column(&self, byte: usize, in_line: usize) -> u32 {
        #[allow(clippy::cast_possible_truncation)] // >4G-column lines are not a real input
        let bytes = in_line as u32;
        if self.characters.is_empty() {
            return bytes + 1;
        }
        self.characters_before(byte) - self.characters_before(byte - in_line) + 1
    }

    /// How many characters start before a byte offset.
    fn characters_before(&self, byte: usize) -> u32 {
        let block = byte / STRIDE;
        self.characters[block] + characters_in(&self.text.as_bytes()[block * STRIDE..byte])
    }
}

/// Every reader of the text itself takes a `&str`.
impl std::ops::Deref for Source<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        self.text
    }
}

/// How many characters start in `bytes`, which are UTF-8: every byte but a
/// continuation byte starts one.
fn characters_in(bytes: &[u8]) -> u32 {
    bytes.iter().map(|b| u32::from(b & 0xC0 != 0x80)).sum()
}

/// Converts a node's extent to a 1-based [`Span`], columns in characters.
///
/// The only place a span is made from a node: spans are compared with each
/// other throughout the resolver, so all of them must count the same thing.
pub(crate) fn span_of(node: Node<'_>, source: &Source<'_>) -> Span {
    let start = node.start_position();
    let end = node.end_position();
    #[allow(clippy::cast_possible_truncation)] // >4G-line files are not a real input
    Span {
        start_line: start.row as u32 + 1,
        start_column: source.column(node.start_byte(), start.column),
        end_line: end.row as u32 + 1,
        end_column: source.column(node.end_byte(), end.column),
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
pub(crate) fn request_span(
    call: Node<'_>,
    method_name: Option<Node<'_>>,
    source: &Source<'_>,
) -> Span {
    let mut span = span_of(call, source);
    if let Some(name) = method_name {
        let start = span_of(name, source);
        span.start_line = start.start_line;
        span.start_column = start.start_column;
    }
    span
}

/// What a call of the `TypeScript` grammar calls.
///
/// With type arguments, the grammar gives the call an operator that applies to
/// what it returns: `await f<T>(x)` is read as a call of `await f`, and so are
/// `void f<T>(x)`, `!f<T>(x)` and `a + f<T>(x)` (#307). An operator is called
/// only in parentheses, `(await f)(x)`, so one that is not is never the callee.
pub(crate) fn callee_of(call: Node<'_>) -> Option<Node<'_>> {
    call.child_by_field_name("function").map(operand)
}

/// The operand a call with type arguments is of; see [`callee_of`].
pub(crate) fn operand(mut callee: Node<'_>) -> Node<'_> {
    while is_operator(callee.kind()) {
        let mut cursor = callee.walk();
        let last = callee
            .named_children(&mut cursor)
            .filter(|child| child.kind() != "comment")
            .last();
        let Some(last) = last else { break };
        callee = last;
    }
    callee
}

/// Whether a node of this kind applies an operator, to its last operand.
pub(crate) fn is_operator(kind: &str) -> bool {
    matches!(
        kind,
        "await_expression" | "unary_expression" | "binary_expression"
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A column is one more than the characters before it on its line, at
    /// every character of a text longer than several strides.
    #[test]
    fn a_column_counts_the_characters_before_it_on_the_line() {
        let line = "aéb☕c日本 d😀e ".repeat(40);
        for text in [
            format!("{line}\n\n{line}{line}\nplain\né"),
            "only ASCII\non two lines, longer than one stride of sixty-four bytes".into(),
            String::new(),
        ] {
            let source = Source::new(&text);
            assert_eq!(source.characters.is_empty(), text.is_ascii());
            let (mut line_start, mut column) = (0, 1);
            for (byte, character) in text.char_indices().chain([(text.len(), ' ')]) {
                assert_eq!(source.column(byte, byte - line_start), column, "{byte}");
                column += 1;
                if character == '\n' {
                    (line_start, column) = (byte + 1, 1);
                }
            }
        }
    }
}
