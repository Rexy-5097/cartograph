//! Evaluating what a request's URL is made of (#343).
//!
//! [`crate::dynamic::resolve_url`] reads the text of the URL the call writes,
//! in the scope of the module. The parser reads the syntax tree instead, and
//! records the local constants the URL goes through and the operands of a
//! chain with a call in it ([`cartograph_parser::url_values`]). This puts the
//! module's constants and imports into that.
//!
//! The result is used only when it **starts with text**. A URL that does not
//! has an unknown prefix, or is not known to be a string at all, and what the
//! call writes decides what is said of it, as it did before.

use cartograph_parser::model::{FileAnalysis, HttpCallObservation, TemplatePart, UrlObservation};
use cartograph_parser::url_values::UrlValue;

use crate::dynamic::{ResolvedUrl, describe_substitutions, to_observation};
use crate::evaluator::{Scope, evaluate_expression};
use crate::symbolic::SymbolicValue;

/// Resolves a request's URL from what the parser read of it.
///
/// `None` when nothing was read, or the result does not start with text.
#[must_use]
pub fn resolve_url_value(
    call: &HttpCallObservation,
    file: &FileAnalysis,
    scope: &Scope,
) -> Option<ResolvedUrl> {
    let read = file.url_values.request(call.span)?.value.as_ref()?;
    let mut pieces = Vec::new();
    collect(read, scope, &mut pieces);
    let value = join(pieces);
    // A template is read this way whatever it holds. Anything else keeps what
    // is said of it as written: `"/api/orders" + suffix(id)` is refused.
    let is_template = matches!(call.url, UrlObservation::Template { .. });
    if !starts_with_text(&value) || (!is_template && goes_on_unread(&value)) {
        return None;
    }
    let derivation = match &call.url {
        UrlObservation::Dynamic { source } => {
            vec![format!("`{source}` read as what it is made of")]
        }
        UrlObservation::Template { parts } => {
            describe_substitutions(parts, &scope.at_line(call.span.start_line))
        }
        UrlObservation::Literal { .. } => Vec::new(),
    };
    Some(ResolvedUrl {
        observation: to_observation(&value, call.span),
        value,
        derivation,
    })
}

/// Whether a request that `fetch` is given no method for is a GET: its URL is
/// known to be a string, so it is not a `Request` with a method of its own.
#[must_use]
pub fn is_text(url: &UrlObservation) -> bool {
    match url {
        UrlObservation::Literal { value } => !value.is_empty(),
        UrlObservation::Template { parts } => {
            matches!(parts.first(), Some(TemplatePart::Text { value }) if !value.is_empty())
        }
        UrlObservation::Dynamic { .. } => false,
    }
}

/// A part of a URL.
enum Piece {
    Value(SymbolicValue),
    /// A query, or nothing; as the source writes it.
    QueryOrNothing(String),
}

fn collect(value: &UrlValue, scope: &Scope, pieces: &mut Vec<Piece>) {
    match value {
        UrlValue::Text(text) if text.is_empty() => {}
        UrlValue::Text(text) => pieces.push(Piece::Value(SymbolicValue::Literal {
            value: text.clone(),
        })),
        UrlValue::Joined(parts) => {
            for part in parts {
                collect(part, scope, pieces);
            }
        }
        UrlValue::QueryOrNothing(written) => {
            pieces.push(Piece::QueryOrNothing(written.clone()));
        }
        // The parser read the name where nothing hides the module's, so what
        // hides it at other lines of the file does not matter here.
        UrlValue::Name(name) => pieces.push(Piece::Value(evaluate_expression(name, scope))),
        UrlValue::Unread(written) => pieces.push(Piece::Value(unread(written))),
    }
}

/// An expression that is not read, as what the evaluator calls it: an
/// environment variable, an unknown name, or a form it does not interpret.
fn unread(written: &str) -> SymbolicValue {
    let value = evaluate_expression(written, &Scope::new());
    match value {
        SymbolicValue::Unknown { .. } | SymbolicValue::EnvVar { .. } => value,
        _ => SymbolicValue::Unsupported {
            source: written.to_owned(),
        },
    }
}

/// Whether something that is not read goes on with a word of the path, as in
/// `/api/orders{unknown}`. It may be a query, more of the path or the rest of
/// the word, and only the last is what one unknown segment would say.
fn goes_on_unread(value: &SymbolicValue) -> bool {
    let mut in_a_word = false;
    for part in value.parts() {
        match part {
            SymbolicValue::Literal { value } if value.contains(['?', '#']) => return false,
            SymbolicValue::Literal { value } => {
                in_a_word = value.ends_with(char::is_alphanumeric);
            }
            _ if in_a_word => return true,
            _ => {}
        }
    }
    false
}

/// The pieces as one value.
///
/// A query or nothing at the very end leaves the path as it is, so it is a
/// query: `/api/orders?{unknown}`. Before anything else it is an unknown part
/// of the path, because what follows it is in the path when it is nothing.
fn join(pieces: Vec<Piece>) -> SymbolicValue {
    let last = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Value(_)));
    let mut parts = Vec::new();
    for (at, piece) in pieces.into_iter().enumerate() {
        match piece {
            Piece::Value(value) => parts.push(value),
            Piece::QueryOrNothing(source) => {
                if last.is_some_and(|last| at > last) {
                    parts.push(SymbolicValue::Literal {
                        value: "?".to_owned(),
                    });
                }
                parts.push(SymbolicValue::Unsupported { source });
            }
        }
    }
    SymbolicValue::Concat { parts }.normalized()
}

fn starts_with_text(value: &SymbolicValue) -> bool {
    match value {
        SymbolicValue::Literal { value } => !value.is_empty(),
        SymbolicValue::Concat { parts } => {
            matches!(parts.first(), Some(SymbolicValue::Literal { .. }))
        }
        _ => false,
    }
}
