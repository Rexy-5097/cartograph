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
//! The envelope's languages, summary and diagnostics are the after tree's
//! too; the before tree's are not reported there. Two of its facts are
//! reported in `result`, beside the after tree's. `result.skipped` holds
//! which directories each tree's discovery skipped. Discovery decides by what
//! a directory holds (issue #123), so a build-named directory can be read in
//! one tree and skipped in the other, and every relationship below it then
//! looks added or removed although no code changed. The text and Markdown
//! forms warn whenever that happens.
//!
//! `result.parsing` holds each tree's parse problems, present whenever either
//! tree has one (issue #179). A file one tree could not parse is missing from
//! that side of the comparison, so an empty diff over it is not evidence that
//! nothing changed; folding the before tree's failures into the envelope's
//! after-tree counts would mislabel them, and leaving them out hid them. The
//! text and Markdown forms name each tree's unparsed files and, when nothing
//! differs, call the comparison incomplete rather than saying the trees
//! agree; `--strict` counts each tree apart in its error.
//!
//! # Without test code
//!
//! `--exclude-tests` applies one filter to **both** trees before they are
//! compared, so the review compares like with like: a relationship from a test
//! file is absent on both sides rather than reported as removed because one
//! side filtered it. Each tree's count of what was left out is reported in
//! every form, because the two can differ and the difference is not a change
//! in the code under test.
//!
//! # Exit codes
//!
//! `0` when the comparison succeeds, whether or not anything differs — an
//! empty diff is a true answer about two identical trees, not a failure.
//! Unreadable paths surface as `3` through the analyser's own error, exactly
//! as they do for every other command.

use std::path::Path;

use cartograph_core::{PrefixDefault, Provenance};
use serde::Serialize;

use cartograph_graph::diff::{ChangedEdge, EdgeAppearance, EdgeFacts, GraphDiff, diff};
use cartograph_pipeline::discovery::describe_skipped_with;
use cartograph_pipeline::error::{CliError, ErrorCode, ExitCode};
use cartograph_pipeline::exclude_tests::TestExclusion;
use cartograph_pipeline::pipeline::{self, Analysis, FileDiagnostic};
use cartograph_pipeline::unproved::Unproved;
use cartograph_pipeline::unread::{count_non_utf8, count_unlistable, name_some};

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
    /// The defaults the route's path rests on, as an edge of the envelope has
    /// them, and under the same name. Absent when there is none. Added in 1.8
    /// (#328).
    #[serde(rename = "prefix_defaults", skip_serializing_if = "Vec::is_empty")]
    pub prefix_defaults: Vec<PrefixDefault>,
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
    /// On a removed relationship: why the later tree may still have it, though
    /// its analysis does not prove it. Present only then. Added in 1.7 (#322).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unproved: Option<Unproved>,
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

/// The directories each tree's discovery skipped.
#[derive(Debug, Clone, Serialize)]
pub struct SkippedJson {
    /// The earlier tree's `repository.skipped_directories`.
    pub before: Vec<String>,
    /// The later tree's, the same list the envelope's `repository` carries.
    pub after: Vec<String>,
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
    /// The directories each tree's discovery skipped. Added in 1.3.
    pub skipped: SkippedJson,
    /// What `--exclude-tests` left out of each tree. Absent unless the flag
    /// was given. Added in 1.4. Named as `summary.excluded_tests` is, and
    /// holding the same shape, so one key means one thing in the document.
    #[serde(rename = "excluded_tests", skip_serializing_if = "Option::is_none")]
    pub excluded_tests: Option<ExcludedJson>,
    /// Each tree's parse problems. Absent unless either tree has one, so a
    /// comparison of two clean trees is the document it always was. Added
    /// in 1.5 (issue #179).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsing: Option<ParsingJson>,
    /// Whether something in either tree was not read, so an empty diff does
    /// not say the trees agree. Each path is in `parsing`, which is then
    /// present. Present, as `true`, only then. Added in 1.5 (issue #270).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// Each tree's parse problems.
#[derive(Debug, Clone, Serialize)]
pub struct ParsingJson {
    /// The earlier tree's, reported nowhere else in the document.
    pub before: TreeParsingJson,
    /// The later tree's, the same as the envelope's `summary.files_failed`
    /// and `diagnostics`.
    pub after: TreeParsingJson,
}

/// One tree's parse problems, in the envelope's own vocabulary: the count
/// `summary.files_failed` carries and the list `diagnostics` carries.
#[derive(Debug, Clone, Serialize)]
pub struct TreeParsingJson {
    /// Files that could not be parsed at all. Whatever they hold is missing
    /// from this side of the comparison.
    pub files_failed: usize,
    /// Every parse problem, recoverable or not, in file order.
    pub diagnostics: Vec<FileDiagnostic>,
}

/// Both trees' parse problems, when either has one.
fn parsing(left: &Analysis, right: &Analysis) -> Option<ParsingJson> {
    let has_problems = |a: &Analysis| a.totals.files_failed > 0 || !a.diagnostics.is_empty();
    let side = |a: &Analysis| TreeParsingJson {
        files_failed: a.totals.files_failed,
        diagnostics: a.diagnostics.clone(),
    };
    (has_problems(left) || has_problems(right)).then(|| ParsingJson {
        before: side(left),
        after: side(right),
    })
}

/// The `--strict` failure, with each tree's count apart: the sum alone sent a
/// reader looking in the after tree for a file only the before tree held.
fn partial_error(strict: bool, left: &Analysis, right: &Analysis) -> Option<CliError> {
    let (mut unread, later) = (left.unread(), right.unread());
    let (before, after) = (unread.files.len(), later.files.len());
    unread.files.extend(later.files);
    unread.unlistable.extend(later.unlistable);
    unread.non_utf8.extend(later.non_utf8);
    if !unread.unlistable.is_empty() || !unread.non_utf8.is_empty() {
        // Reported the way every other command reports it (#198, #271); the
        // per-tree split below is for files.
        return crate::partial_error(strict, &unread);
    }
    (strict && before + after > 0).then(|| {
        CliError::new(
            ErrorCode::PartialAnalysis,
            format!(
                "{} file(s) could not be parsed ({before} in the before tree, {after} in the \
                 after tree), and --strict treats that as a failure",
                before + after
            ),
        )
        .with_hint(
            "the report names each tree's unparsed files, `result.parsing` in --json; run \
             `cartograph parse` on a tree to see every diagnostic, or drop --strict",
        )
    })
}

/// What either tree found and did not read, by kind, for the headline of an
/// empty diff: `unparsed files and unlistable directories`. `None` when both
/// were read in full. An empty diff over such a tree cannot say the trees
/// agree, only that nothing differed in what both sides read. A recoverable
/// diagnostic does not count: its file is still in the graph.
fn missing_kinds(left: &Analysis, right: &Analysis) -> Option<String> {
    let (left, right) = (left.unread(), right.unread());
    let kinds: Vec<&str> = [
        (&left.files, &right.files, "unparsed files"),
        (
            &left.unlistable,
            &right.unlistable,
            "unlistable directories",
        ),
        (
            &left.non_utf8,
            &right.non_utf8,
            "paths that are not valid UTF-8",
        ),
    ]
    .into_iter()
    .filter(|(before, after, _)| !before.is_empty() || !after.is_empty())
    .map(|(_, _, kind)| kind)
    .collect();
    (!kinds.is_empty()).then(|| kinds.join(" and "))
}

/// Each tree's unparsed files, for the text and Markdown forms: one line per
/// tree that has any. Only files that failed outright are named; a
/// recoverable diagnostic left the file in the graph. Each path is written by
/// `path`, so Markdown can put it in a code span.
fn parse_notes(left: &Analysis, right: &Analysis, path: impl Fn(&str) -> String) -> Vec<String> {
    [("Before", left), ("After", right)]
        .into_iter()
        .filter_map(|(side, analysis)| {
            let failed = analysis.unread().files;
            if failed.is_empty() {
                return None;
            }
            let named = name_some(&failed, &path);
            let one = failed.len() == 1;
            Some(format!(
                "{side}: {} file{} could not be parsed, so whatever {} is missing from \
                 this comparison: {named}.",
                failed.len(),
                if one { "" } else { "s" },
                if one { "it holds" } else { "they hold" },
            ))
        })
        .collect()
}

/// What `--exclude-tests` left out of each tree.
#[derive(Debug, Clone, Serialize)]
pub struct ExcludedJson {
    /// The earlier tree's.
    pub before: TestExclusion,
    /// The later tree's, the same count the envelope's `summary` carries.
    pub after: TestExclusion,
}

fn facts(f: &EdgeFacts) -> FactsJson {
    FactsJson {
        confidence: f.confidence,
        provenance: f.provenance,
        file: f.file.clone(),
        line: f.line,
        evidence: f.evidence.clone(),
        prefix_defaults: f.prefix_defaults.clone(),
    }
}

fn payload(left: &Analysis, right: &Analysis, result: &GraphDiff) -> DiffJson {
    DiffJson {
        before: left.repository.name.clone(),
        after: right.repository.name.clone(),
        added: result
            .added
            .iter()
            .map(|a| AppearanceJson {
                source: a.identity.source.as_str().to_owned(),
                target: a.identity.target.as_str().to_owned(),
                kind: a.identity.kind,
                facts: facts(&a.facts),
                unproved: None,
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
                unproved: right.why_unproved(left, a),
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
        skipped: SkippedJson {
            before: left.repository.skipped_directories.clone(),
            after: right.repository.skipped_directories.clone(),
        },
        excluded_tests: excluded(left, right),
        parsing: parsing(left, right),
        incomplete: left.is_partial() || right.is_partial(),
    }
}

/// Both trees' exclusions, when the filter ran. It runs on both or neither,
/// so one without the other is not a state a diff can be in.
fn excluded(left: &Analysis, right: &Analysis) -> Option<ExcludedJson> {
    match (&left.test_exclusion, &right.test_exclusion) {
        (Some(before), Some(after)) => Some(ExcludedJson {
            before: before.clone(),
            after: after.clone(),
        }),
        _ => None,
    }
}

/// The exclusion note for the text and Markdown forms, when the filter ran.
/// The rule's name is written by `name`, so Markdown can put it in a code
/// span.
fn exclusion_note(
    left: &Analysis,
    right: &Analysis,
    name: impl Fn(&str) -> String,
) -> Option<String> {
    let both = excluded(left, right)?;
    Some(format!(
        "Tests excluded from both trees: {} relationship{} before and {} after whose \
         source is in a test path were left out, by the naming convention {}, so a \
         test named otherwise is still compared.",
        both.before.edges,
        if both.before.edges == 1 { "" } else { "s" },
        both.after.edges,
        name(both.after.rule),
    ))
}

/// What each tree's discovery skipped, for the text and Markdown forms: a
/// line per tree that skipped anything, then a warning naming the
/// directories skipped in one tree and read in the other. Each path, and
/// each file name the rule states, is written by `path`, so Markdown can put
/// it in a code span.
///
/// "Read in the other" is checked against that tree's files, not inferred
/// from the two lists. A directory missing from the other tree, or sitting
/// under one it skipped, was read in neither, and changed nothing: a fresh
/// worktree compared with a checkout holding untracked `target/` or `dist/`
/// is the usual case, and it gets no warning.
fn skipped_notes(
    left: &Analysis,
    right: &Analysis,
    path: impl Fn(&str) -> String,
) -> (Vec<String>, Option<String>) {
    use std::fmt::Write as _;

    const SHOWN: usize = 5;
    let before = &left.repository.skipped_directories;
    let after = &right.repository.skipped_directories;
    let mut notes: Vec<String> = [("Before", before), ("After", after)]
        .into_iter()
        .filter_map(|(side, skipped)| {
            describe_skipped_with(skipped, &path).map(|line| format!("{side}: {line}."))
        })
        .collect();
    notes.extend(unread_notes(left, right, &path));
    let one_side: Vec<String> = before
        .iter()
        .filter(|d| !after.contains(d) && read_under(&right.files, d))
        .map(|d| format!("{} (read only in the after tree)", path(d)))
        .chain(
            after
                .iter()
                .filter(|d| !before.contains(d) && read_under(&left.files, d))
                .map(|d| format!("{} (read only in the before tree)", path(d))),
        )
        .collect();
    let warning = (!one_side.is_empty()).then(|| {
        let mut named = one_side
            .iter()
            .take(SHOWN)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if one_side.len() > SHOWN {
            let _ = write!(named, ", and {} more", one_side.len() - SHOWN);
        }
        format!(
            "discovery read {} in one tree only, so relationships below {} may be \
             reported as added or removed although the code did not change: {named}.",
            if one_side.len() == 1 {
                "a directory"
            } else {
                "directories"
            },
            if one_side.len() == 1 { "it" } else { "them" },
        )
    });
    (notes, warning)
}

/// What each tree could not list or name, for the text and Markdown forms.
///
/// Such a directory was read in neither sense: nothing under it is in that
/// tree's graph, so everything there looks removed, or added, whatever the
/// code did. Named whatever the other tree holds, because whether it changed
/// there cannot be known.
fn unread_notes(left: &Analysis, right: &Analysis, path: impl Fn(&str) -> String) -> Vec<String> {
    let trees = [("Before", left.unread()), ("After", right.unread())];
    let note = |side: &str, paths: &[String], count: fn(usize) -> String| {
        let them = if paths.len() == 1 { "it" } else { "them" };
        (!paths.is_empty()).then(|| {
            format!(
                "{side}: {}, so nothing in {them} was analysed, and relationships below {them} \
                 may be reported as added or removed although the code did not change: {}.",
                count(paths.len()),
                name_some(paths, &path)
            )
        })
    };
    let unlistable = trees
        .iter()
        .filter_map(|(side, unread)| note(side, &unread.unlistable, count_unlistable));
    let non_utf8 = trees
        .iter()
        .filter_map(|(side, unread)| note(side, &unread.non_utf8, count_non_utf8));
    unlistable.chain(non_utf8).collect()
}

/// Whether the analysis read a file below `dir`.
fn read_under(files: &[String], dir: &str) -> bool {
    let prefix = format!("{dir}/");
    files.iter().any(|file| file.starts_with(&prefix))
}

/// A path as one Markdown code span, whatever backticks it holds.
///
/// `CommonMark` ends a code span at the first run of backticks as long as the
/// one that opened it, so the fence is one backtick longer than the longest
/// run in the path. A path that starts or ends with a backtick is padded
/// with a space on each side, which `CommonMark` strips, so its backtick is not
/// read as part of the fence. C0 control characters and DEL appear as their
/// Unicode control pictures (`␊` for a line feed): a directory name may hold a
/// line break, and a raw one would end the blockquote the note sits in and
/// let the name write Markdown of its own.
fn code(path: &str) -> String {
    let path: String = path
        .chars()
        .map(|ch| match ch {
            '\u{0}'..='\u{1F}' => char::from_u32(0x2400 + u32::from(ch)).unwrap_or('\u{FFFD}'),
            '\u{7F}' => '\u{2421}',
            other => other,
        })
        .collect();
    let longest = path.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if path.starts_with('`') || path.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{path}{pad}{fence}")
}

/// Which rendering of the comparison the caller asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The human form, for a terminal.
    Text,
    /// The machine form, against schema 1.3, or the later minor whose
    /// fields the document carries.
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
pub fn run(
    before: &Path,
    after: &Path,
    form: Form,
    strict: bool,
    tests: crate::Tests,
) -> Result<(String, ExitCode), CliError> {
    // Progress chatter belongs on a terminal. Both machine forms are consumed
    // by something that parses or posts them, so the analyser stays quiet.
    let quiet = form != Form::Text;
    // One choice, applied to both trees: see the module documentation.
    let left = tests.analyse(before, pipeline::Options { quiet })?;
    let right = tests.analyse(after, pipeline::Options { quiet })?;

    let result = diff(&left.graph, &right.graph);

    let complaint = partial_error(strict, &left, &right);
    let text = match form {
        Form::Json => render_json(&left, &right, &result, complaint.as_ref())?,
        Form::Text => render_text(&left, &right, &result),
        Form::Markdown => render_markdown(&left, &right, &result),
    };
    // An empty diff is a true answer about two identical trees, so the exit
    // code depends only on strict parsing. A script asking "did anything change?"
    // reads the counts, not the status.
    Ok((
        text,
        crate::analysis_exit(complaint.as_ref(), form == Form::Json),
    ))
}

fn render_json(
    left: &Analysis,
    right: &Analysis,
    result: &GraphDiff,
    complaint: Option<&CliError>,
) -> Result<String, CliError> {
    let section = payload(left, right, result);
    // A document carrying `parsing` declares the version that defines it;
    // every other document is exactly what it was before #179.
    let otherwise = if section.removed.iter().any(|gone| gone.unproved.is_some()) {
        json::SCHEMA_VERSION_HELD_BACK
    } else if section.parsing.is_some() {
        json::SCHEMA_VERSION_DIFF_PARSING
    } else {
        json::schema_version(right.test_exclusion.as_ref())
    };
    // The before tree's defaults are in the document only where it differs.
    let gone = section.removed.iter().map(|gone| &gone.facts);
    let mut before = gone.chain(section.changed.iter().map(|change| &change.before));
    let schema_version = if before.any(|facts| !facts.prefix_defaults.is_empty()) {
        json::SCHEMA_VERSION_DEFAULTS
    } else {
        json::schema_version_with_defaults(right, otherwise)
    };
    let envelope = Envelope {
        schema_version,
        command: "diff",
        repository: &right.repository,
        languages: &right.languages,
        summary: Summary::of(right),
        nodes: json::nodes(&right.graph),
        edges: json::edges(&right.graph),
        diagnostics: &right.diagnostics,
        errors: complaint.into_iter().collect(),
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
    let (notes, warning) = skipped_notes(left, right, str::to_owned);
    for note in notes {
        let _ = writeln!(out, "{note}");
    }
    if let Some(warning) = warning {
        let _ = writeln!(out, "Warning: {warning}");
    }
    for note in parse_notes(left, right, str::to_owned) {
        let _ = writeln!(out, "{note}");
    }
    if let Some(note) = exclusion_note(left, right, str::to_owned) {
        let _ = writeln!(out, "{note}");
    }

    if result.is_empty() {
        if let Some(missing) = missing_kinds(left, right) {
            let _ = writeln!(
                out,
                "\nNo architectural difference was found, but the comparison is incomplete: \
                 the {missing} named above are missing from it."
            );
        } else {
            let _ = writeln!(
                out,
                "\nNo architectural difference: the two trees assert the same relationships."
            );
        }
        let _ = writeln!(out, "{} relationships unchanged.", result.unchanged);
        return out;
    }

    let (removed, unproved) = split_removed(left, right, result);
    let _ = writeln!(
        out,
        "\n{} added, {} removed{}, {} changed; {} unchanged.",
        result.added.len(),
        removed.len(),
        match unproved.len() {
            0 => String::new(),
            count => format!(", {count} no longer proved"),
        },
        result.changed.len(),
        result.unchanged
    );

    section(&mut out, "ADDED", '+', result.added.iter());
    section(&mut out, "REMOVED", '-', removed.into_iter());
    if !unproved.is_empty() {
        let _ = writeln!(
            out,
            "\nNO LONGER PROVED — the later tree may still have these"
        );
        for (entry, why) in &unproved {
            let _ = writeln!(out, "{}", side_line('?', entry));
            let _ = writeln!(out, "      {}", why.detail);
        }
    }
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
fn section<'e>(
    out: &mut String,
    heading: &str,
    marker: char,
    entries: impl Iterator<Item = &'e EdgeAppearance>,
) {
    use std::fmt::Write as _;

    let mut entries = entries.peekable();
    if entries.peek().is_none() {
        return;
    }
    let _ = writeln!(out, "\n{heading}");
    for entry in entries {
        let _ = writeln!(out, "{}", side_line(marker, entry));
    }
}

/// Marks a relationship that rests on a default a deployment may change
/// (#328). Its evidence, in the JSON form, names the setting.
fn default_mark(facts: &EdgeFacts) -> &'static str {
    if facts.prefix_defaults.is_empty() {
        ""
    } else {
        " (default prefix)"
    }
}

/// One relationship that only one side asserts.
fn side_line(marker: char, entry: &EdgeAppearance) -> String {
    format!(
        "  {marker} {} -> {} [{}]  {:.2} {}  {}:{}{}",
        short(&entry.identity.source),
        short(&entry.identity.target),
        entry.identity.kind,
        entry.facts.confidence,
        provenance_token(entry.facts.provenance),
        entry.facts.file,
        entry.facts.line,
        default_mark(&entry.facts)
    )
}

/// The relationships only the earlier tree asserts: those the later tree gives
/// no sign of, and those it may still have, each with why it does not assert it
/// (#322).
fn split_removed<'e>(
    left: &Analysis,
    right: &Analysis,
    result: &'e GraphDiff,
) -> (Vec<&'e EdgeAppearance>, Vec<(&'e EdgeAppearance, Unproved)>) {
    let mut removed = Vec::new();
    let mut unproved = Vec::new();
    for entry in &result.removed {
        match right.why_unproved(left, entry) {
            Some(why) => unproved.push((entry, why)),
            None => removed.push(entry),
        }
    }
    (removed, unproved)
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
                "      {label} {:.2} {}  {}:{}{}",
                facts.confidence,
                provenance_token(facts.provenance),
                facts.file,
                facts.line,
                default_mark(facts)
            );
            if let Some((request, served)) = &facts.http_contract {
                let _ = writeln!(out, "             {request} → {served}");
            }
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
fn render_markdown(left: &Analysis, right: &Analysis, result: &GraphDiff) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "## Cartograph — architecture review");
    let _ = writeln!(out);

    // Before any count, because a directory read in one tree only changes
    // what the counts mean.
    let (notes, warning) = skipped_notes(left, right, code);
    let notes: Vec<String> = notes
        .into_iter()
        .chain(warning.map(|w| format!("**Warning:** {w}")))
        .chain(parse_notes(left, right, code))
        .chain(exclusion_note(left, right, code))
        .collect();
    if !notes.is_empty() {
        let _ = writeln!(out, "> {}", notes.join("\n>\n> "));
        let _ = writeln!(out);
    }

    if result.is_empty() {
        if let Some(missing) = missing_kinds(left, right) {
            let _ = writeln!(
                out,
                "**No architectural change found, but the comparison is incomplete.** \
                 The {missing} named above are missing from it; {} relationships \
                 were compared.",
                result.unchanged
            );
        } else {
            let _ = writeln!(
                out,
                "**No architectural change.** The relationships between artefacts are \
                 the same on both sides; {} were compared.",
                result.unchanged
            );
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "{FOOTNOTE}");
        return out;
    }

    let (removed, unproved) = split_removed(left, right, result);
    let _ = writeln!(
        out,
        "**{} added · {} removed{} · {} changed**, with {} unchanged.",
        result.added.len(),
        removed.len(),
        match unproved.len() {
            0 => String::new(),
            count => format!(" · {count} no longer proved"),
        },
        result.changed.len(),
        result.unchanged
    );

    table(
        &mut out,
        "Added relationships",
        "These are claims the later tree makes and the earlier one did not.",
        &result.added.iter().collect::<Vec<_>>(),
    );
    table(
        &mut out,
        "Removed relationships",
        "These are claims the earlier tree made and the later one does not.",
        &removed,
    );
    unproved_table(&mut out, &unproved);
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
fn table(out: &mut String, heading: &str, note: &str, entries: &[&EdgeAppearance]) {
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
            "| {} | {} | `{}` | {:.2}{} | {} |",
            code_span(&short(&entry.identity.source)),
            code_span(&short(&entry.identity.target)),
            entry.identity.kind,
            entry.facts.confidence,
            default_mark(&entry.facts),
            code_span(&format!("{}:{}", entry.facts.file, entry.facts.line)),
        );
    }
}

/// The relationships the later tree may still have, with why its analysis does
/// not prove them.
fn unproved_table(out: &mut String, entries: &[(&EdgeAppearance, Unproved)]) {
    use std::fmt::Write as _;

    if entries.is_empty() {
        return;
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "### No longer proved ({})", entries.len());
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "The earlier tree proved these. The later one may still have them, but Cartograph \
         refused what would show it or could not read it, so they are not counted as removed."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "| From | To | Kind | Was observed at | Why |");
    let _ = writeln!(out, "|---|---|---|---|---|");
    for (entry, why) in entries {
        let _ = writeln!(
            out,
            "| {} | {} | `{}` | {}{} | {} |",
            code_span(&short(&entry.identity.source)),
            code_span(&short(&entry.identity.target)),
            entry.identity.kind,
            code_span(&format!("{}:{}", entry.facts.file, entry.facts.line)),
            default_mark(&entry.facts),
            code_span(&why.detail),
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
            "| {} | {} | `{}` | {} | {:.2}{} {} {} | {:.2}{} {} {} |",
            code_span(&short(&entry.identity.source)),
            code_span(&short(&entry.identity.target)),
            entry.identity.kind,
            fields.join(", "),
            entry.before.confidence,
            default_mark(&entry.before),
            provenance_token(entry.before.provenance),
            code_span(&format!("{}:{}", entry.before.file, entry.before.line)),
            entry.after.confidence,
            default_mark(&entry.after),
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

// Named apart from `tests` so it can sit beside the escaping tests of PR #118.
#[cfg(test)]
mod code_tests {
    use super::code;

    /// Review finding (issue #123, fourth review): a line break in a directory
    /// name would end the note's blockquote; it is shown as a control picture.
    #[test]
    fn control_characters_in_a_path_are_shown_not_obeyed() {
        let rendered = code("a\n\n[x](https://example.invalid)\r\tb\u{7f}/build");
        assert_eq!(rendered, "`a␊␊[x](https://example.invalid)␍␉b␡/build`");
        assert!(!rendered.chars().any(char::is_control));
    }

    #[test]
    fn a_path_without_backticks_gets_one_backtick() {
        assert_eq!(code("shop/build"), "`shop/build`");
    }

    /// The fence is one longer than the longest run of backticks in the path,
    /// so no run inside it can close the span.
    #[test]
    fn a_path_holding_backticks_stays_in_one_code_span() {
        assert_eq!(code("a`b/dist"), "``a`b/dist``");
        assert_eq!(code("a``b/dist"), "```a``b/dist```");
        assert_eq!(
            code("x``[pwned](evil)``y/dist"),
            "```x``[pwned](evil)``y/dist```"
        );
        assert_eq!(code("a`b```c/dist"), "````a`b```c/dist````");
    }

    /// A backtick at either end is padded with a space, which `CommonMark`
    /// strips: without it the backtick would join the fence.
    #[test]
    fn a_backtick_at_either_end_is_padded() {
        assert_eq!(code("`a/dist"), "`` `a/dist ``");
        assert_eq!(code("a/dist`"), "`` a/dist` ``");
        assert_eq!(code("``"), "``` `` ```");
    }
}
