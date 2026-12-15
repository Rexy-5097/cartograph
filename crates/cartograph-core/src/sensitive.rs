//! What must never be written down, and how to find it.
//!
//! # Why this is one module rather than one rule per caller
//!
//! RULE 015 says secrets, environment values, source contents and tokens never
//! reach a log. Two places in the product have to act on that, and they act
//! differently: an evidence bundle **refuses** to carry a value it should not
//! (`cartograph_graph::bundle`), and the tracing layer **rewrites** one that
//! reaches a log field (`cartograph_pipeline::redaction`).
//!
//! Different actions, one definition. A security rule kept in two places is a
//! security rule that will eventually be true in one of them.
//!
//! # Shapes, not cleverness
//!
//! The shapes are QG-005's, restated here so the same rule the gate applies to
//! tracked files applies to values at runtime. This is deliberately not a
//! general secret scanner: it recognises the forms this project has decided
//! matter, and a form it has never heard of is not caught. Defence in depth
//! sits under it — `SourceLocation` refuses absolute paths at construction,
//! `NodeKind::EnvVar` has no value field, and `RepositoryIdentity` redacts its
//! own `Debug`.
//!
//! # What is deliberately *not* sensitive
//!
//! A leading `/` is not a filesystem path. Route evidence legitimately reads
//! `GET /api/orders`, and a check that refused it would be a check nobody could
//! keep — it would fire on the product's ordinary output until someone turned
//! it off. Only a path rooted in somebody's home directory or on a drive is
//! treated as machine-specific.

use std::borrow::Cow;
use std::ops::Range;

/// The marker a redacted value is replaced with.
///
/// The same word `RepositoryIdentity`'s `Debug` already uses, so a reader
/// meets one vocabulary for "something was removed here" rather than two.
pub const REDACTED: &str = "<redacted>";

/// A kind of value that must not be written down.
///
/// Deliberately a category rather than the value: naming the category is
/// enough to debug, and repeating the value would put it in the very log the
/// check exists to keep it out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Sensitive {
    /// A path inside somebody's home directory, or rooted on a drive.
    MachinePath,
    /// A credential-shaped string: an API token, or a private key block.
    Secret,
}

impl std::fmt::Display for Sensitive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MachinePath => "a machine-specific path",
            Self::Secret => "a credential-shaped string",
        })
    }
}

/// The first kind of sensitive content in `text`, if any.
///
/// For callers that refuse rather than rewrite. A machine path is reported
/// before a secret when the text holds both.
///
/// Answered from the same spans [`redact`] replaces, so the two cannot
/// disagree about what is sensitive (#217): whatever this reports, `redact`
/// removes.
#[must_use]
pub fn found_in(text: &str) -> Option<Sensitive> {
    let spans = spans(text);
    if spans
        .iter()
        .any(|(_, kind)| *kind == Sensitive::MachinePath)
    {
        return Some(Sensitive::MachinePath);
    }
    spans.first().map(|(_, kind)| *kind)
}

/// Replaces sensitive content in `text`, leaving everything else alone.
///
/// Replacement is **whole-token**: a run of non-whitespace containing anything
/// sensitive is replaced entirely. Redacting only the matched span would leave
/// its neighbours behind — `key=ghp_…` would keep the part that says a
/// credential was there and lose only the proof — and a partly-redacted secret
/// is still a secret. Over-redacting a token costs a reader some context;
/// under-redacting one costs them the guarantee.
///
/// Two kinds of sensitive value span more than one token, and are replaced
/// by one marker from the first token to the last:
///
/// - **A private key block**, from `-----BEGIN ` through the `-----` that
///   closes its `-----END ` line, across spaces and newlines; to the end of the
///   text when there is no `-----END `, since a truncated key is still key
///   material.
/// - **A machine path with a space in a directory name**, such as a Windows
///   account named `First Last`. Whitespace never says where a path ends, so a
///   path reaches across single spaces to a later word, at most
///   [`MAX_BRIDGED_WORDS`] words on, that holds a separator after its first
///   character (`Last\project`). A word that *starts* with one begins a path
///   of its own — a route, `/api/orders` — and is not reached for. A last
///   directory name with a space and nothing after it (`…\First Last` at the
///   end of a line) cannot be told from the words that follow a path, and
///   keeps the part after its space.
///
/// Returns [`Cow::Borrowed`] when nothing matched, so the common case
/// allocates nothing.
#[must_use]
pub fn redact(text: &str) -> Cow<'_, str> {
    let mut found: Vec<Range<usize>> = spans(text).into_iter().map(|(span, _)| span).collect();
    if found.is_empty() {
        return Cow::Borrowed(text);
    }

    // Spans can overlap: a path bridges into a word that is itself a token,
    // and a key block can hold a token that looks like a credential.
    found.sort_by_key(|span| span.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for span in found {
        match merged.last_mut() {
            Some(last) if span.start < last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }

    // Everything outside the spans is copied as it was, whitespace included,
    // so a redacted line still reads as the line it was.
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for span in merged {
        out.push_str(&text[at..span.start]);
        out.push_str(REDACTED);
        at = span.end;
    }
    out.push_str(&text[at..]);
    Cow::Owned(out)
}

/// How many words a machine path reaches across, after a space, for the rest
/// of a directory name: `Mary Ann Smith\` is two words past `…\Mary`, and the
/// third holds the separator. A bound rather than "to the next separator in
/// the line", so a path followed by a sentence that later names a file does
/// not take the sentence with it.
pub const MAX_BRIDGED_WORDS: usize = 3;

/// Every sensitive span in `text`, by byte range, each widened to whole
/// tokens, in no particular order. One definition for [`found_in`] and
/// [`redact`].
fn spans(text: &str) -> Vec<(Range<usize>, Sensitive)> {
    let tokens = tokens(text);
    let mut found = Vec::new();

    for (index, token) in tokens.iter().enumerate() {
        let word = &text[token.clone()];
        if is_machine_path(word) || starts_spaced_home_path(text, &tokens, index) {
            let last = bridge(text, &tokens, index);
            found.push((token.start..tokens[last].end, Sensitive::MachinePath));
        } else if has_token_secret(word) {
            found.push((token.clone(), Sensitive::Secret));
        }
    }

    found.extend(
        private_key_blocks(text)
            .into_iter()
            .map(|span| (span, Sensitive::Secret)),
    );
    found
}

/// The byte ranges of `text`'s runs of non-whitespace: the same tokens
/// `split_whitespace` gives, with their positions.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let mut tokens = Vec::new();
    let mut start = None;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(from) = start.take() {
                tokens.push(from..at);
            }
        } else if start.is_none() {
            start = Some(at);
        }
    }
    if let Some(from) = start {
        tokens.push(from..text.len());
    }
    tokens
}

/// The separators a machine path uses.
const SEPARATORS: [char; 2] = ['/', '\\'];

/// The last token the machine path starting at `tokens[first]` reaches,
/// crossing single spaces into later directory names (see [`redact`]).
fn bridge(text: &str, tokens: &[Range<usize>], first: usize) -> usize {
    let mut last = first;
    'path: loop {
        for next in last + 1..tokens.len().min(last + 1 + MAX_BRIDGED_WORDS) {
            // A path holds single spaces; a tab, a newline or two spaces end
            // it.
            if &text[tokens[next - 1].end..tokens[next].start] != " " {
                break 'path;
            }
            match text[tokens[next].clone()].find(SEPARATORS) {
                // A word that starts with a separator begins its own path.
                Some(0) => break 'path,
                Some(_) => {
                    last = next;
                    continue 'path;
                }
                None => {}
            }
        }
        break;
    }
    last
}

/// Whether one whitespace-free token is a machine-specific path.
fn is_machine_path(token: &str) -> bool {
    has_home_path(token) || has_drive_path(token)
}

/// The characters an account name under [`has_home_path`] is made of.
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_.-".contains(c)
}

/// A path inside somebody's home directory: `/Users/<name>/`, `/home/<name>/`.
///
/// The name must be followed by a separator, which is what distinguishes a
/// real account from the bare directory and matches QG-005's own shape.
fn has_home_path(text: &str) -> bool {
    ["/Users/", "/home/"].iter().any(|prefix| {
        text.match_indices(prefix).any(|(at, _)| {
            let rest = &text[at + prefix.len()..];
            rest.split_once(SEPARATORS)
                .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(is_name_char))
        })
    })
}

/// Whether `tokens[index]` ends in a home path whose account name holds a
/// space: `/home/Jane` followed by ` Doe/clients`.
///
/// [`has_home_path`]'s shape with single spaces allowed inside the name: the
/// words that follow must be name characters up to one, within
/// [`MAX_BRIDGED_WORDS`], that holds a separator after at least one of them.
/// Prose that mentions `/home/` and later a path (`/home/ page links to a/b`)
/// fails that test at its first word.
///
/// Name characters alone cannot tell `Jane Doe/clients` from words that only
/// look like one, so a route under `/home` followed by plain words and then
/// a slash (`/home/dashboard and retry/loop`) is reported too, and a bundle
/// refuses evidence in that shape. Refusing is the side to err on; evidence
/// is a method and a path, where the next token is a method, an arrow or a
/// quote, and that ends the test.
fn starts_spaced_home_path(text: &str, tokens: &[Range<usize>], index: usize) -> bool {
    let word = &text[tokens[index].clone()];
    let ends_in_name = ["/Users/", "/home/"].iter().any(|prefix| {
        word.match_indices(prefix).any(|(at, _)| {
            let name = &word[at + prefix.len()..];
            !name.is_empty() && name.chars().all(is_name_char)
        })
    });
    if !ends_in_name {
        return false;
    }
    for next in index + 1..tokens.len().min(index + 1 + MAX_BRIDGED_WORDS) {
        if &text[tokens[next - 1].end..tokens[next].start] != " " {
            return false;
        }
        let word = &text[tokens[next].clone()];
        match word.find(SEPARATORS) {
            Some(at) => return at > 0 && word[..at].chars().all(is_name_char),
            None if word.chars().all(is_name_char) => {}
            None => return false,
        }
    }
    false
}

/// A drive-rooted path: `C:\...` or `C:/...`.
fn has_drive_path(text: &str) -> bool {
    text.as_bytes().windows(3).any(|window| {
        window[0].is_ascii_alphabetic()
            && window[1] == b':'
            && (window[2] == b'\\' || window[2] == b'/')
    })
}

/// The opening of a PEM block.
const PEM_BEGIN: &str = "-----BEGIN ";

/// Every private key block in `text`, widened to whole tokens.
///
/// QG-005's test is the whole text holding `-----BEGIN ` and `PRIVATE KEY`
/// together, and no single token of a PEM header holds both, which is how a
/// key went through a token-by-token check unchanged (#217). When the text
/// passes that test, every block that opens in it is a span, from its
/// `-----BEGIN ` to the `-----` closing its `-----END ` line, or to the end of
/// the text when it has none. Every block rather than only those labelled
/// `PRIVATE KEY`: the test does not say which block the key is in, and
/// removing every opening is what makes the test fail on the result.
fn private_key_blocks(text: &str) -> Vec<Range<usize>> {
    const PEM_END: &str = "-----END ";
    let mut blocks = Vec::new();
    if !(text.contains(PEM_BEGIN) && text.contains("PRIVATE KEY")) {
        return blocks;
    }

    let mut from = 0;
    while let Some(found) = text[from..].find(PEM_BEGIN) {
        let begin = from + found;
        let body = begin + PEM_BEGIN.len();
        let end = text[body..]
            .find(PEM_END)
            .and_then(|at| {
                let label = body + at + PEM_END.len();
                text[label..]
                    .find("-----")
                    .map(|close| label + close + "-----".len())
            })
            .unwrap_or(text.len());

        // Whole tokens: back to the whitespace before the header, on to the
        // whitespace after the footer.
        let start = text[..begin]
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(at, c)| at + c.len_utf8());
        let end = text[end..]
            .find(char::is_whitespace)
            .map_or(text.len(), |at| end + at);
        blocks.push(start..end);
        from = end;
    }
    blocks
}

/// A credential-shaped string inside one token, in QG-005's vocabulary. The
/// private key block, which spans tokens, is [`private_key_blocks`].
fn has_token_secret(text: &str) -> bool {
    const GITHUB: [&str; 5] = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"];

    if GITHUB.iter().any(|prefix| {
        text.match_indices(prefix).any(|(at, _)| {
            text[at + prefix.len()..]
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .count()
                >= 20
        })
    }) {
        return true;
    }
    if text.match_indices("AKIA").any(|(at, _)| {
        text[at + 4..]
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            .count()
            >= 16
    }) {
        return true;
    }
    ["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"]
        .iter()
        .any(|prefix| text.contains(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Credential shapes are assembled at runtime.
    ///
    /// QG-005 scans tracked files for exactly these forms and is right to: a
    /// credential-shaped literal in a fixture is still one in the history.
    /// Joining the parts here keeps the file clean while the test still
    /// exercises the real shape.
    fn github_token() -> String {
        format!("{}{}", "ghp_", "abcdefghijklmnopqrstuvwxyz0123456789")
    }

    fn aws_key() -> String {
        format!("{}{}", "AKIA", "ABCDEFGHIJKLMNOP")
    }

    fn slack_token() -> String {
        format!("{}{}", "xoxb-", "0000000000-not-a-real-token")
    }

    fn private_key() -> String {
        format!("-----BEGIN {} PRIVATE KEY-----", "RSA")
    }

    // -- what is sensitive ------------------------------------------

    #[test]
    fn a_unix_home_path_is_sensitive() {
        assert_eq!(
            found_in("resolved from /home/username/src/app.py"),
            Some(Sensitive::MachinePath)
        );
        assert_eq!(
            found_in("/Users/username/code/app.ts"),
            Some(Sensitive::MachinePath)
        );
    }

    #[test]
    fn a_drive_rooted_path_is_sensitive() {
        assert_eq!(
            found_in(r"C:\Users\username\app.py"),
            Some(Sensitive::MachinePath)
        );
        assert_eq!(found_in("D:/dev/thing"), Some(Sensitive::MachinePath));
    }

    #[test]
    fn credential_shapes_are_sensitive() {
        assert_eq!(found_in(&github_token()), Some(Sensitive::Secret));
        assert_eq!(found_in(&aws_key()), Some(Sensitive::Secret));
        assert_eq!(found_in(&private_key()), Some(Sensitive::Secret));
        assert_eq!(found_in(&slack_token()), Some(Sensitive::Secret));
    }

    // -- what is deliberately not ------------------------------------

    #[test]
    fn a_route_is_not_a_machine_path() {
        // The product's ordinary output. A rule that fired here is a rule
        // somebody would switch off.
        for safe in [
            "GET /api/orders",
            "UNKNOWN /api/orders matched UNKNOWN /api/orders",
            "/api/orders/{id}",
            "/health",
        ] {
            assert_eq!(found_in(safe), None, "false positive on {safe}");
        }
    }

    #[test]
    fn a_repository_relative_path_is_not_sensitive() {
        for safe in [
            "api/routes.py:8",
            "crates/cartograph-graph/src/bundle.rs",
            "web/src/orders.ts",
        ] {
            assert_eq!(found_in(safe), None, "false positive on {safe}");
        }
    }

    #[test]
    fn ordinary_evidence_is_not_sensitive() {
        for safe in [
            "Order maps to table \"orders\"; db_table = \"orders\"",
            "Order.objects.all(...) in list_orders at api/routes.py:8",
            "neither side declared a method; every path segment static and equal",
        ] {
            assert_eq!(found_in(safe), None, "false positive on {safe}");
        }
    }

    #[test]
    fn a_bare_prefix_without_a_body_is_not_a_secret() {
        // The detector must need the shape, not the hint, or the word "AKIA"
        // in a sentence would redact the sentence.
        assert_eq!(found_in("ghp_"), None);
        assert_eq!(found_in("AKIA"), None);
        assert_eq!(found_in("the prefix ghp_ identifies a GitHub token"), None);
    }

    // -- redaction ---------------------------------------------------

    #[test]
    fn nothing_sensitive_is_returned_untouched_and_unallocated() {
        let safe = "GET /api/orders matched at api/routes.py:6";
        assert!(matches!(redact(safe), Cow::Borrowed(_)));
        assert_eq!(redact(safe), safe);
    }

    #[test]
    fn a_secret_is_replaced_and_its_neighbours_are_kept() {
        let line = format!("authenticated with {} for the run", github_token());
        let out = redact(&line);

        assert!(!out.contains("ghp_"), "the token survived: {out}");
        assert!(
            out.contains("authenticated with"),
            "context was lost: {out}"
        );
        assert!(out.contains("for the run"), "context was lost: {out}");
        assert!(out.contains(REDACTED));
    }

    #[test]
    fn a_machine_path_is_replaced_whole() {
        let out = redact("analysing /home/username/secret-project/app.py now");

        assert!(!out.contains("/home/"));
        assert!(
            !out.contains("secret-project"),
            "a partly redacted path still names the directory: {out}"
        );
        assert!(out.contains("analysing") && out.contains("now"));
    }

    #[test]
    fn every_sensitive_token_in_a_line_is_replaced() {
        let line = format!(
            "{} then /home/username/x then {}",
            github_token(),
            aws_key()
        );
        let out = redact(&line);

        assert!(!out.contains("ghp_"));
        assert!(!out.contains("AKIA"));
        assert!(!out.contains("/home/"));
        assert_eq!(out.matches(REDACTED).count(), 3);
    }

    #[test]
    fn redaction_preserves_the_shape_of_the_line() {
        let out = redact("before /home/username/x after");
        assert_eq!(out, format!("before {REDACTED} after"));
    }

    #[test]
    fn a_route_survives_redaction_unchanged() {
        // The property that keeps this rule enforceable.
        let line = "GET /api/orders matched GET /api/orders at api/routes.py:6";
        assert_eq!(redact(line), line);
    }

    #[test]
    fn an_empty_value_is_handled() {
        assert_eq!(redact(""), "");
        assert_eq!(found_in(""), None);
    }
}
