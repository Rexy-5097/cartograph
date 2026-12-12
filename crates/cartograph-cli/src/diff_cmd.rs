//! `cartograph diff` — what changed architecturally between two checkouts.
//!
//! # Two paths, not two revisions
//!
//! The command takes two already-checked-out trees rather than two git
//! revisions. Cartograph has no git dependency and gains none here: resolving
//! a revision would mean either linking a git library or spawning `git`, and
//! both are a larger capability than the milestone needs. Two paths keep the
//! analyser doing what it already does — read a directory — and let the caller
//! decide how the trees came to exist (`git worktree add` is the usual answer).
//!
//! # What the document carries
//!
//! The envelope describes the **after** analysis: its repository, summary,
//! nodes and edges. A diff has two graphs and the envelope has room for one,
//! and the after side is the one a reader is looking at.
//!
//! Every diff entry therefore carries its evidence **inline** — confidence,
//! provenance, file, line and the observation itself — on both sides of a
//! change. A removed edge is not in the after graph's `edges` array by
//! definition, so an id alone could not be resolved; inline evidence is what
//! makes every reported edge explain itself rather than only those that
//! survived.
//!
//! # Exit codes
//!
//! `0` when the comparison succeeds, whether or not anything differs — an
//! empty diff is a true answer about two identical trees, not a failure.
//! Unreadable paths surface as `3` through the analyser's own error, exactly
//! as they do for every other command.

use std::path::Path;

use cartograph_core::Provenance;
use serde::Serialize;

use cartograph_graph::diff::{ChangedEdge, EdgeAppearance, GraphDiff, diff};
use cartograph_pipeline::error::{CliError, ExitCode};
use cartograph_pipeline::pipeline::{self, Analysis};

use crate::json::{self, Envelope, Summary};

/// The evidence behind one observation, as reported by the diff.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactsJson {
    /// An uncalibrated prior selected by evidence class, not a probability.
    pub confidence: f32,
    /// Which analysis produced the edge.
    pub provenance: Provenance,
    /// Repository-relative file the claim was observed in.
    pub file: String,
    /// One-based line. Reported, but a line shift alone is not a change.
    pub line: u32,
    /// The observation supporting the edge.
    pub evidence: String,
}

/// An edge present on one side only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceJson {
    /// Stable identity of the node the relationship starts at.
    pub source: String,
    /// Stable identity of the node it points to.
    pub target: String,
    /// The relationship kind.
    pub kind: &'static str,
    /// The evidence behind it.
    pub facts: FactsJson,
}

/// An edge both sides assert, with differing evidence.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeJson {
    /// Stable identity of the node the relationship starts at.
    pub source: String,
    /// Stable identity of the node it points to.
    pub target: String,
    /// The relationship kind — identical on both sides, by definition.
    pub kind: &'static str,
    /// Which fields differ.
    pub fields: Vec<&'static str>,
    /// What the earlier analysis observed.
    pub before: FactsJson,
    /// What the later analysis observed.
    pub after: FactsJson,
}

/// The `diff` section of the document.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffJson {
    /// The tree analysed as the earlier state. Never an absolute path.
    pub before: String,
    /// The tree analysed as the later state. Never an absolute path.
    pub after: String,
    /// Relationships the later analysis asserts and the earlier did not.
    pub added: Vec<AppearanceJson>,
    /// Relationships the earlier asserted and the later does not.
    pub removed: Vec<AppearanceJson>,
    /// Relationships both assert, with differing evidence.
    pub changed: Vec<ChangeJson>,
    /// Relationships both assert identically. Counted, not listed.
    pub unchanged: usize,
    /// Correspondence is by stable `(kind, name, file)` identity, never by
    /// `NodeId`. Stated on the wire so a consumer need not infer it.
    pub correspondence: &'static str,
}

fn facts(f: &cartograph_graph::diff::EdgeFacts) -> FactsJson {
    FactsJson {
        confidence: f.confidence,
        provenance: f.provenance,
        file: f.file.clone(),
        line: f.line,
        evidence: f.evidence.clone(),
    }
}

fn payload(before_name: &str, after_name: &str, result: &GraphDiff) -> DiffJson {
    DiffJson {
        before: before_name.to_owned(),
        after: after_name.to_owned(),
        added: result
            .added
            .iter()
            .map(|a| AppearanceJson {
                source: a.identity.source.as_str().to_owned(),
                target: a.identity.target.as_str().to_owned(),
                kind: a.identity.kind,
                facts: facts(&a.facts),
            })
            .collect(),
        removed: result
            .removed
            .iter()
            .map(|a| AppearanceJson {
                source: a.identity.source.as_str().to_owned(),
                target: a.identity.target.as_str().to_owned(),
                kind: a.identity.kind,
                facts: facts(&a.facts),
            })
            .collect(),
        changed: result
            .changed
            .iter()
            .map(|c| ChangeJson {
                source: c.identity.source.as_str().to_owned(),
                target: c.identity.target.as_str().to_owned(),
                kind: c.identity.kind,
                fields: c.fields.iter().map(|f| f.token()).collect(),
                before: facts(&c.before),
                after: facts(&c.after),
            })
            .collect(),
        unchanged: result.unchanged,
        correspondence: "stable-identity",
    }
}

/// Which rendering of the comparison the caller asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The human form, for a terminal.
    Text,
    /// The machine form, against schema 1.2.
    Json,
    /// The architecture review, as Markdown for a pull request comment.
    Markdown,
}

/// Runs the comparison.
///
/// # Errors
///
/// Propagates the analyser's error for either path — an unreadable tree is an
/// input problem and exits `3`, the same as for every other command.
pub fn run(before: &Path, after: &Path, form: Form) -> Result<(String, ExitCode), CliError> {
    // Progress chatter belongs on a terminal. Both machine forms are consumed
    // by something that parses or posts them, so the analyser stays quiet.
    let quiet = form != Form::Text;
    let left = pipeline::run(before, pipeline::Options { quiet })?;
    let right = pipeline::run(after, pipeline::Options { quiet })?;

    let result = diff(&left.graph, &right.graph);

    let text = match form {
        Form::Json => render_json(&left, &right, &result)?,
        Form::Text => render_text(&left, &right, &result),
        Form::Markdown => render_markdown(&result),
    };
    // An empty diff is a true answer about two identical trees, so the exit
    // code says success either way. A script asking "did anything change?"
    // reads the counts, not the status.
    Ok((text, ExitCode::Success))
}

fn render_json(left: &Analysis, right: &Analysis, result: &GraphDiff) -> Result<String, CliError> {
    let section = payload(&left.repository.name, &right.repository.name, result);
    let envelope = Envelope {
        schema_version: json::SCHEMA_VERSION,
        command: "diff",
        repository: &right.repository,
        languages: &right.languages,
        summary: Summary::from_totals(&right.totals, right.elapsed),
        nodes: json::nodes(&right.graph),
        edges: json::edges(&right.graph),
        diagnostics: &right.diagnostics,
        errors: Vec::new(),
        result: Some(&section),
    };

    let mut text = serde_json::to_string_pretty(&envelope).map_err(|error| {
        CliError::new(
            cartograph_pipeline::error::ErrorCode::AnalysisFailed,
            "the diff could not be serialised as JSON",
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;
    text.push('\n');
    Ok(text)
}

/// The human form.
///
/// Ordered by the diff engine, not re-sorted here: a reader comparing the text
/// and the JSON must see the same sequence.
fn render_text(left: &Analysis, right: &Analysis, result: &GraphDiff) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "{} -> {}", left.repository.name, right.repository.name);

    if result.is_empty() {
        let _ = writeln!(
            out,
            "\nNo architectural difference: the two trees assert the same relationships."
        );
        let _ = writeln!(out, "{} relationships unchanged.", result.unchanged);
        return out;
    }

    let _ = writeln!(
        out,
        "\n{} added, {} removed, {} changed; {} unchanged.",
        result.added.len(),
        result.removed.len(),
        result.changed.len(),
        result.unchanged
    );

    section(&mut out, "ADDED", '+', &result.added);
    section(&mut out, "REMOVED", '-', &result.removed);
    changes(&mut out, &result.changed);

    let _ = writeln!(
        out,
        "\nConfidence is an uncalibrated prior selected by evidence class, not a probability."
    );
    out
}

/// One side-only section of the text form.
///
/// Added and removed differ only in their heading and marker, so they share a
/// renderer rather than two copies that could drift apart.
fn section(out: &mut String, heading: &str, marker: char, entries: &[EdgeAppearance]) {
    use std::fmt::Write as _;

    if entries.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n{heading}");
    for entry in entries {
        let _ = writeln!(
            out,
            "  {marker} {} -> {} [{}]  {:.2} {}  {}:{}",
            short(&entry.identity.source),
            short(&entry.identity.target),
            entry.identity.kind,
            entry.facts.confidence,
            provenance_token(entry.facts.provenance),
            entry.facts.file,
            entry.facts.line
        );
    }
}

/// The changed section, which shows both observations so a reader can see what
/// moved rather than being told only that something did.
fn changes(out: &mut String, entries: &[ChangedEdge]) {
    use std::fmt::Write as _;

    if entries.is_empty() {
        return;
    }
    let _ = writeln!(out, "\nCHANGED");
    for c in entries {
        let fields: Vec<&str> = c.fields.iter().map(|f| f.token()).collect();
        let _ = writeln!(
            out,
            "  ~ {} -> {} [{}]  {}",
            short(&c.identity.source),
            short(&c.identity.target),
            c.identity.kind,
            fields.join(", ")
        );
        for (label, facts) in [("before", &c.before), ("after ", &c.after)] {
            let _ = writeln!(
                out,
                "      {label} {:.2} {}  {}:{}",
                facts.confidence,
                provenance_token(facts.provenance),
                facts.file,
                facts.line
            );
        }
    }
}

/// The readable part of an identity, for the text form.
///
/// The canonical encoding is exact but noisy to read; the name and file are
/// what a person scanning a diff is looking for. The JSON keeps the full
/// identity, so nothing is lost.
fn short(identity: &cartograph_core::NodeIdentity) -> String {
    let raw = identity.as_str();
    let parts: Vec<&str> = raw.split('|').collect();
    match parts.as_slice() {
        [kind, name, "1", file] => format!("{name} ({kind} in {file})"),
        [kind, name, ..] => format!("{name} ({kind})"),
        _ => raw.to_owned(),
    }
}

fn provenance_token(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::LspSymbolResolution => "lsp",
        Provenance::RouteMatcher => "route-matcher",
        Provenance::OpenApiSpec => "openapi",
        Provenance::StaticImportResolution => "static-import",
        Provenance::ConstantPropagation => "constant-propagation",
        Provenance::TemplateEvaluation => "template-evaluation",
        Provenance::OrmResolution => "orm",
        Provenance::ModelInference => "model-inference",
        // `Provenance` is non-exhaustive, so a new variant must not stop the
        // diff rendering. Naming it unknown is honest; guessing would not be.
        _ => "unknown",
    }
}

/// The architecture review, as Markdown for a pull request comment.
///
/// # Why this lives in the binary
///
/// M14's Action *runs the binary* in the user's own CI — `ROADMAP.md` states
/// that explicitly, and adds that keeping analysis out of hosted
/// infrastructure holds operating cost at zero. So the Action is a thin
/// wrapper: it obtains two trees, runs this, and posts what comes back. Every
/// other command renders its own output in Rust for the same reason, and a
/// renderer living in a YAML file could not be tested by this suite at all.
///
/// # What it says, and what it refuses to say
///
/// It reports what changed architecturally and nothing more. There is no
/// verdict, no score, and no approve/reject: Cartograph reports evidence and
/// leaves judgement to the reader (RULE 006, RULE 009). A review that told a
/// team their pull request was "risky" would be asserting something the
/// analysis cannot support.
///
/// Confidence is shown as the uncalibrated prior it is, with the caveat
/// attached wherever a number appears.
///
/// # Determinism
///
/// The diff engine orders its own results, and nothing here re-sorts them, so
/// the same pair of trees always produces byte-identical Markdown. That
/// matters more than usual here: a comment that reshuffled between runs would
/// make every re-run look like a change.
fn render_markdown(result: &GraphDiff) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "## Cartograph — architecture review");
    let _ = writeln!(out);

    if result.is_empty() {
        let _ = writeln!(
            out,
            "**No architectural change.** The relationships between artefacts are \
             the same on both sides; {} were compared.",
            result.unchanged
        );
        let _ = writeln!(out);
        let _ = writeln!(out, "{FOOTNOTE}");
        return out;
    }

    let _ = writeln!(
        out,
        "**{} added · {} removed · {} changed**, with {} unchanged.",
        result.added.len(),
        result.removed.len(),
        result.changed.len(),
        result.unchanged
    );

    table(
        &mut out,
        "Added relationships",
        "These are claims the later tree makes and the earlier one did not.",
        &result.added,
    );
    table(
        &mut out,
        "Removed relationships",
        "These are claims the earlier tree made and the later one does not.",
        &result.removed,
    );
    changed_table(&mut out, &result.changed);

    let _ = writeln!(out);
    let _ = writeln!(out, "{FOOTNOTE}");
    out
}

/// The caveat that travels with every confidence number.
const FOOTNOTE: &str = "> Confidence is an uncalibrated prior selected by evidence class, not a \
     probability, and must not be thresholded as one. Correspondence between \
     the two trees is by stable `(kind, name, file)` identity, so an artefact \
     that merely moved within its file is not reported.";

/// One side-only section of the review.
fn table(out: &mut String, heading: &str, note: &str, entries: &[EdgeAppearance]) {
    use std::fmt::Write as _;

    if entries.is_empty() {
        return;
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "### {heading} ({})", entries.len());
    let _ = writeln!(out);
    let _ = writeln!(out, "{note}");
    let _ = writeln!(out);
    let _ = writeln!(out, "| From | To | Kind | Confidence | Observed at |");
    let _ = writeln!(out, "|---|---|---|---:|---|");
    for entry in entries {
        let _ = writeln!(
            out,
            "| {} | {} | `{}` | {:.2} | {} |",
            code_span(&short(&entry.identity.source)),
            code_span(&short(&entry.identity.target)),
            entry.identity.kind,
            entry.facts.confidence,
            code_span(&format!("{}:{}", entry.facts.file, entry.facts.line)),
        );
    }
}

/// The changed section, showing both observations so a reader can see what moved.
fn changed_table(out: &mut String, entries: &[ChangedEdge]) {
    use std::fmt::Write as _;

    if entries.is_empty() {
        return;
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "### Changed relationships ({})", entries.len());
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "The same claim on both sides, with different evidence. A different \
         endpoint or kind is reported as a removal and an addition instead."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "| From | To | Kind | Changed | Before | After |");
    let _ = writeln!(out, "|---|---|---|---|---|---|");
    for entry in entries {
        let fields: Vec<&str> = entry.fields.iter().map(|f| f.token()).collect();
        let _ = writeln!(
            out,
            "| {} | {} | `{}` | {} | {:.2} {} {} | {:.2} {} {} |",
            code_span(&short(&entry.identity.source)),
            code_span(&short(&entry.identity.target)),
            entry.identity.kind,
            fields.join(", "),
            entry.before.confidence,
            provenance_token(entry.before.provenance),
            code_span(&format!("{}:{}", entry.before.file, entry.before.line)),
            entry.after.confidence,
            provenance_token(entry.after.provenance),
            code_span(&format!("{}:{}", entry.after.file, entry.after.line)),
        );
    }
}

/// Renders a name or path as one inert inline code span for a table cell.
///
/// Names and paths come from the analysed code, which in a review means from
/// the pull request's author. As plain table text, a table name such as
/// `[docs](https://…)`, `![x](https://…)`, `<img src=…>` or `@someone` rendered
/// as a link, an image or a live mention in the comment the bot posts. Inside a
/// code span GitHub interprets none of it. Three things keep the span intact,
/// each checked against GitHub's renderer:
///
/// - The fence is one backtick longer than the longest run of backticks in the
///   value, so a backtick in a name cannot close it. The value is padded with a
///   space when it begins or ends with a backtick, or with spaces, because
///   Markdown strips one space from each end of such a span.
/// - `|` is written `\|`. GFM splits a table row into cells before it parses
///   code spans, and unescapes `\|` inside the cell, so the span shows `|`.
///   Backslashes are literal in a code span and are left alone.
/// - C0 control characters and DEL appear as their Unicode control pictures
///   (`␊` for a line feed). A raw line break would end the table row, and a
///   file name may contain one.
///
/// Source is never quoted here, only names and repository-relative paths
/// (RULE 015).
fn code_span(value: &str) -> String {
    let mut body = String::with_capacity(value.len() + 2);
    for ch in value.chars() {
        match ch {
            '|' => body.push_str("\\|"),
            '\u{0}'..='\u{1F}' => {
                body.push(char::from_u32(0x2400 + u32::from(ch)).unwrap_or('\u{FFFD}'));
            }
            '\u{7F}' => body.push('\u{2421}'),
            other => body.push(other),
        }
    }
    if body.is_empty() {
        return "` `".to_owned();
    }

    let longest_run = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run + 1);
    let pad = body.starts_with('`')
        || body.ends_with('`')
        || (body.starts_with(' ') && body.ends_with(' ') && body.chars().any(|c| c != ' '));
    if pad {
        format!("{fence} {body} {fence}")
    } else {
        format!("{fence}{body}{fence}")
    }
}

#[cfg(test)]
mod tests {
    use super::code_span;

    /// What GitHub displays for a cell holding exactly one code span, by the
    /// rules `code_span` relies on. `None` means the cell is not one span.
    fn displayed(cell: &str) -> Option<String> {
        let fence = cell.chars().take_while(|&c| c == '`').count();
        if fence == 0 || cell.len() < 2 * fence + 1 || !cell.ends_with(&"`".repeat(fence)) {
            return None;
        }
        let inner = &cell[fence..cell.len() - fence];
        if inner.ends_with('`') {
            return None;
        }
        let mut run = 0;
        for ch in inner.chars().chain(std::iter::once(' ')) {
            if ch == '`' {
                run += 1;
            } else {
                if run == fence {
                    return None;
                }
                run = 0;
            }
        }
        // GFM's cell splitter: an unescaped `|` would have ended the cell.
        let mut previous = '\0';
        for ch in inner.chars() {
            if ch == '|' && previous != '\\' {
                return None;
            }
            previous = ch;
        }
        let shown = if inner.len() > 1
            && inner.starts_with(' ')
            && inner.ends_with(' ')
            && inner.chars().any(|c| c != ' ')
        {
            &inner[1..inner.len() - 1]
        } else {
            inner
        };
        Some(shown.replace("\\|", "|"))
    }

    #[test]
    fn a_plain_name_is_one_span() {
        assert_eq!(
            code_span("Order (class in api/models.py)"),
            "`Order (class in api/models.py)`"
        );
    }

    /// The exact forms probed against GitHub's renderer.
    #[test]
    fn the_forms_github_was_checked_against() {
        assert_eq!(code_span("a|b"), "`a\\|b`");
        assert_eq!(code_span("back\\|slash"), "`back\\\\|slash`");
        assert_eq!(code_span("c:\\dir"), "`c:\\dir`");
        assert_eq!(code_span("a`b"), "``a`b``");
        assert_eq!(code_span("`x`"), "`` `x` ``");
        assert_eq!(code_span("  pad  "), "`   pad   `");
        assert_eq!(
            code_span("[docs](https://example.com/x)"),
            "`[docs](https://example.com/x)`"
        );
    }

    #[test]
    fn the_fence_outgrows_the_longest_backtick_run() {
        assert_eq!(code_span("a```b`c"), "````a```b`c````");
        assert_eq!(code_span("``"), "``` `` ```");
    }

    /// A line break would end the table row and smuggle in a row of its own.
    #[test]
    fn control_characters_are_shown_never_emitted() {
        let span = code_span("x\n| forged | row |\r\t\u{0}\u{1B}\u{7F}");
        assert!(!span.chars().any(char::is_control), "{span:?}");
        assert_eq!(span, "`x␊\\| forged \\| row \\|␍␉␀␛␡`");
    }

    #[test]
    fn an_empty_value_is_still_one_span() {
        assert_eq!(displayed(&code_span("")).as_deref(), Some(" "));
    }

    /// Every value comes back exactly as written: the span hides nothing,
    /// adds nothing, and is never anything but one span.
    #[test]
    fn what_github_shows_is_what_the_code_says() {
        for value in [
            "Order",
            "or|ders",
            "a\\|b",
            "\\",
            "|",
            "`",
            "a`b",
            "``x",
            "x``",
            "` `",
            " lead",
            "trail ",
            "  both  ",
            "   ",
            "[docs](https://example.com/x)",
            "![pixel](https://example.com/p.png)",
            "<img src=https://example.com/i.png>",
            "x<!-- hidden -->y",
            "@octocat #1 **b** _e_ ~~s~~",
            "梅Ω→ (table)",
        ] {
            let span = code_span(value);
            assert_eq!(
                displayed(&span).as_deref(),
                Some(value),
                "{value:?} rendered as {span:?}"
            );
        }
    }
}
