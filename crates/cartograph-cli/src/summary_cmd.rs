//! `cartograph <path>`: the first thing a developer runs.
//!
//! # What this command is for
//!
//! Answering "can Cartograph analyse this repository, and what did it find?"
//! in one screen. It is the first impression of the product, so what it must
//! not do is overclaim.
//!
//! # The vocabulary, and why it is chosen
//!
//! The summary never says "verified". It distinguishes:
//!
//! - **observed** — the source says this. A route declaration, an HTTP-looking
//!   call site. A syntactic fact, not a relationship.
//! - **resolved** — the resolver determined this from the observations. A
//!   model that resolved to a table; a call that matched a route.
//! - **refused** — the resolver declined to claim a relationship, because the
//!   candidates were ambiguous or absent, or the call could not be linked
//!   safely (not comparable, or its route not known to be served there).
//!
//! Those three are reported side by side, at the same weight. A tool that
//! prints its successes prominently and its refusals in small type is telling
//! the user something false about its own reliability, and Cartograph's whole
//! argument is that a refusal is a good outcome.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cartograph_core::{EdgeKind, Provenance};
use cartograph_pipeline::absence::NO_BACKEND_ROUTES;

use crate::discovery;
use crate::error::{CliError, ErrorCode, ExitCode};
use crate::json::{self, Envelope, Summary};
use crate::output;
use crate::pipeline::{self, Analysis};
use crate::symbols_cmd;
use crate::unread;
use crate::version::VersionInfo;

/// How many diagnostics are listed before the rest are summarised as a count.
const DIAGNOSTIC_PREVIEW: usize = 5;

/// Runs the pipeline over `path` and renders the summary.
///
/// # Errors
///
/// Whatever the pipeline could not do; see [`pipeline::run`].
pub fn run(
    path: &std::path::Path,
    as_json: bool,
    strict: bool,
) -> Result<(String, ExitCode), CliError> {
    let analysis = pipeline::run(path, pipeline::Options { quiet: as_json })?;

    // A partially-parsed repository is a normal outcome, not a failure: real
    // trees contain files no parser handles. It becomes an error only when the
    // caller asked for that with `--strict` — and even then the analysis is
    // still reported in full, because the results found are still results.
    let complaint = crate::partial_error(strict, &analysis.unread());
    let text = if as_json {
        render_json(&analysis, complaint.as_ref())?
    } else {
        render_text(&analysis)
    };

    Ok((text, crate::analysis_exit(complaint.as_ref(), as_json)))
}

fn render_json(analysis: &Analysis, complaint: Option<&CliError>) -> Result<String, CliError> {
    let envelope = Envelope::<()> {
        schema_version: json::schema_version_with_gaps(analysis, json::SCHEMA_VERSION),
        command: "summary",
        repository: &analysis.repository,
        languages: &analysis.languages,
        summary: Summary::with_gaps(analysis),
        nodes: json::nodes(&analysis.graph),
        edges: json::edges(&analysis.graph),
        diagnostics: &analysis.diagnostics,
        // Present but empty on success, so a consumer checks one field
        // unconditionally rather than testing for the key.
        errors: complaint.into_iter().collect(),
        result: None,
    };
    serialise(&envelope)
}

fn serialise<T: serde::Serialize>(value: &T) -> Result<String, CliError> {
    let mut text = serde_json::to_string_pretty(value).map_err(|error| {
        CliError::new(
            ErrorCode::AnalysisFailed,
            "the result could not be serialised as JSON",
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;
    text.push('\n');
    Ok(text)
}

#[allow(clippy::too_many_lines)] // One report; splitting it would hide its shape.
fn render_text(analysis: &Analysis) -> String {
    let totals = &analysis.totals;
    let mut out = String::with_capacity(2048);

    let version = VersionInfo::current();
    let _ = writeln!(
        out,
        "Cartograph {} — {}",
        version.version, analysis.repository.name
    );
    let _ = writeln!(out);

    let languages = analysis.languages.present();
    let languages = if languages.is_empty() {
        "none".to_owned()
    } else {
        languages.join(", ")
    };
    let _ = writeln!(out, "  path            {}", analysis.repository.requested);
    let _ = writeln!(out, "  languages       {languages}");
    let _ = writeln!(out, "  files analysed  {}", totals.files);
    // Counted so an empty result over a JavaScript or Vue front end has its
    // reason beside it (#303).
    if let Some(unsupported) = analysis.unsupported.describe() {
        let _ = writeln!(out, "  not read        {unsupported}");
    }
    // Named so the summary never implies the whole tree was read (#123).
    if let Some(skipped) = discovery::describe_skipped(&analysis.repository.skipped_directories) {
        let _ = writeln!(out, "  skipped         {skipped}");
    }
    if let Some(skipped) = discovery::describe_migrations(&analysis.skipped_migrations) {
        let _ = writeln!(out, "  skipped         {skipped}");
    }
    // Named too, because the rule reads what a directory holds, not how it
    // was made: a stale copy of the source in `build/` is read, and this
    // line is where it shows.
    if let Some(read) = discovery::describe_read(&analysis.repository.read_build_named_directories)
    {
        let _ = writeln!(out, "  read as source  {read}");
    }
    let _ = writeln!(out, "  symbols         {}", totals.symbols);
    let _ = writeln!(out, "  duration        {:.2?}", analysis.elapsed);
    let _ = writeln!(out);

    // ── Observed ────────────────────────────────────────────────────
    let _ = writeln!(out, "OBSERVED — what the source says");
    let _ = writeln!(
        out,
        "  routes                {:>7}   route declarations found in source",
        totals.routes
    );
    let _ = writeln!(
        out,
        "  HTTP call sites       {:>7}   calls read as HTTP requests",
        totals.http_observations
    );
    let _ = writeln!(
        out,
        "  ORM models            {:>7}   classes recognised as ORM models",
        totals.orm_models
    );
    let _ = writeln!(out);

    // ── Resolved ────────────────────────────────────────────────────
    let _ = writeln!(out, "RESOLVED — what the resolver determined");
    let _ = writeln!(
        out,
        "  database tables       {:>7}   models that resolved to a table name",
        totals.orm_tables
    );
    let _ = writeln!(
        out,
        "  graph                 {:>7}   nodes, {} edges",
        totals.nodes, totals.edges
    );
    let _ = writeln!(
        out,
        "  cross-language        {:>7}   edges whose endpoints are different languages",
        totals.cross_language_edges
    );

    let defaults = analysis.default_prefix_edges();
    if defaults > 0 {
        let _ = writeln!(
            out,
            "  default prefixes      {defaults:>7}   edges that hold while a setting keeps its default"
        );
    }

    let by_kind = count_by_kind(analysis);
    if !by_kind.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "  by relationship");
        for (kind, count) in &by_kind {
            let _ = writeln!(out, "    {:<20} {count:>7}", label_kind(*kind));
        }
    }

    let by_provenance = count_by_provenance(analysis);
    if !by_provenance.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "  by provenance");
        for (provenance, count) in &by_provenance {
            let _ = writeln!(
                out,
                "    {:<20} {count:>7}   {}",
                label_provenance(*provenance),
                if provenance.is_deterministic() {
                    "computed"
                } else {
                    "estimated"
                }
            );
        }
    }

    let by_confidence = count_by_confidence(analysis);
    if !by_confidence.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "  by confidence (uncalibrated priors)");
        for (value, count) in by_confidence.iter().rev() {
            let _ = writeln!(out, "    {:<20} {count:>7}", format_confidence(*value));
        }
    }
    let _ = writeln!(out);

    // ── Refused ─────────────────────────────────────────────────────
    let _ = writeln!(out, "REFUSED — what the resolver declined to claim");
    let _ = writeln!(
        out,
        "  ambiguous             {:>7}   rival candidates, no edge produced",
        totals.ambiguous
    );
    let _ = writeln!(
        out,
        "  no match              {:>7}   no candidate route",
        totals.no_match
    );
    let _ = writeln!(
        out,
        "  unsupported           {:>7}   could not be linked safely",
        totals.unsupported
    );
    // Its own line: `ambiguous` above counts client calls (#302).
    let _ = writeln!(
        out,
        "  ambiguous models      {:>7}   names claimed by more than one class, no table or edge",
        totals.orm_ambiguous
    );
    // Said only when there is one: most projects have none (#321).
    let possible = analysis.orm.unresolved_candidates.len();
    if possible > 0 {
        let _ = writeln!(
            out,
            "  possible models       {possible:>7}   may be models, but are not used: no table or edge"
        );
    }
    let _ = writeln!(out);
    if analysis.no_backend_routes() {
        let _ = writeln!(out, "{}\n", output::wrapped(NO_BACKEND_ROUTES));
    }
    if let Some(line) = analysis.unread_routers.describe() {
        let _ = writeln!(out, "{}\n", output::wrapped(&format!("Not read: {line}.")));
    }

    // ── Diagnostics ─────────────────────────────────────────────────
    render_diagnostics(&mut out, analysis);

    // ── The caveat, stated rather than implied ──────────────────────
    let _ = writeln!(
        out,
        "Nothing above is claimed to be verified. Confidence values are the"
    );
    let _ = writeln!(
        out,
        "specification's uncalibrated priors, not measured probabilities;"
    );
    let _ = writeln!(
        out,
        "see docs/benchmarks/m08-confidence-policy.md. Refusals are by design."
    );
    let _ = writeln!(out);
    render_next(&mut out, analysis);

    out
}

/// The commands to run next, with real names in them (#305): `trace` needs the
/// exact name of a symbol in the graph, and a count is no help in finding one.
fn render_next(out: &mut String, analysis: &Analysis) {
    let totals = &analysis.totals;
    let path = symbols_cmd::path_argument(analysis);
    let mut rows: Vec<(String, String)> = Vec::new();
    if totals.edges > 0 {
        // `trace` and `blast` read the current directory unless told.
        let at = if path == "." {
            String::new()
        } else {
            format!(" --path {path}")
        };
        let examples = symbols_cmd::examples(analysis);
        let or_any = |name: Option<String>| name.unwrap_or_else(|| "<symbol>".to_owned());
        rows.push((
            format!("cartograph trace {}{at}", or_any(examples.trace)),
            "follow one relationship, hop by hop".to_owned(),
        ));
        rows.push((
            format!("cartograph blast {}{at}", or_any(examples.blast)),
            "what depends on it".to_owned(),
        ));
        rows.push((
            format!("cartograph symbols {path}"),
            "every name these two accept".to_owned(),
        ));
    }
    // The question a first run actually provokes is "why was so much refused?",
    // and until M09 the summary reported the count without saying where the
    // answer lives. `match` prints the reason for every single one.
    let possible = analysis.orm.unresolved_candidates.len();
    let refused = totals.refused() + totals.orm_ambiguous + possible;
    if refused > 0 {
        rows.push((
            format!("cartograph match {path}"),
            if refused == 1 {
                "why the refusal happened".to_owned()
            } else {
                format!("why each of the {refused} refusals happened")
            },
        ));
    }
    rows.push(("--json".to_owned(), "the machine-readable graph".to_owned()));

    let width = rows
        .iter()
        .map(|(command, _)| command.chars().count())
        .max()
        .unwrap_or(0);
    let _ = writeln!(out, "NEXT");
    for (command, what) in rows {
        let _ = writeln!(out, "  {command:<width$}   {what}");
    }
}

fn count_by_kind(analysis: &Analysis) -> Vec<(EdgeKind, usize)> {
    let mut counts: BTreeMap<String, (EdgeKind, usize)> = BTreeMap::new();
    for edge in analysis.graph.edges() {
        let entry = counts
            .entry(label_kind(edge.kind()).to_owned())
            .or_insert((edge.kind(), 0));
        entry.1 += 1;
    }
    counts.into_values().collect()
}

fn count_by_provenance(analysis: &Analysis) -> Vec<(Provenance, usize)> {
    let mut counts: BTreeMap<String, (Provenance, usize)> = BTreeMap::new();
    for edge in analysis.graph.edges() {
        let entry = counts
            .entry(label_provenance(edge.provenance()).to_owned())
            .or_insert((edge.provenance(), 0));
        entry.1 += 1;
    }
    counts.into_values().collect()
}

/// Confidence values, keyed by their exact hundredths so a float never becomes
/// a map key.
fn count_by_confidence(analysis: &Analysis) -> Vec<(u32, usize)> {
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for edge in analysis.graph.edges() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let key = (edge.confidence().get() * 100.0).round() as u32;
        *counts.entry(key).or_insert(0) += 1;
    }
    counts.into_iter().collect()
}

fn format_confidence(hundredths: u32) -> String {
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

fn label_kind(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Import => "import",
        EdgeKind::Call => "call",
        EdgeKind::Inherits => "inherits",
        EdgeKind::Implements => "implements",
        EdgeKind::References => "references",
        EdgeKind::HttpCall => "http-call",
        EdgeKind::OrmAccess => "orm-access",
        EdgeKind::Queries => "queries",
        // EdgeKind is non-exhaustive: a kind added later renders neutrally
        // rather than failing to compile the CLI.
        _ => "other",
    }
}

fn label_provenance(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::LspSymbolResolution => "lsp-symbol",
        Provenance::RouteMatcher => "route-matcher",
        Provenance::OpenApiSpec => "openapi-spec",
        Provenance::StaticImportResolution => "static-import",
        Provenance::ConstantPropagation => "constant-propagation",
        Provenance::TemplateEvaluation => "template-evaluation",
        Provenance::OrmResolution => "orm-resolution",
        Provenance::ModelInference => "model-inference",
        _ => "other",
    }
}

pub(crate) fn render_diagnostics(out: &mut String, analysis: &Analysis) {
    let totals = &analysis.totals;
    let _ = writeln!(out, "DIAGNOSTICS");
    if totals.diagnostics == 0 {
        let _ = writeln!(out, "  none — every analysed file parsed cleanly");
    } else {
        let _ = write!(
            out,
            "  {} diagnostic(s) across {} file(s); {} file(s) could not be parsed",
            totals.diagnostics, totals.files_with_diagnostics, totals.files_failed
        );
        // Counted here because the list below ends before it reaches them
        // when enough files have a diagnostic.
        let unread = analysis.unread();
        if !unread.unlistable.is_empty() {
            let count = unread::count_unlistable(unread.unlistable.len());
            let _ = write!(out, "; {count}");
        }
        if !unread.non_utf8.is_empty() {
            let count = unread::count_non_utf8(unread.non_utf8.len());
            let _ = write!(out, "; {count}");
        }
        let _ = writeln!(out);
        for diagnostic in analysis.diagnostics.iter().take(DIAGNOSTIC_PREVIEW) {
            match diagnostic.line {
                Some(line) => {
                    let _ = writeln!(
                        out,
                        "    {}:{}  {}",
                        diagnostic.file, line, diagnostic.message
                    );
                }
                None => {
                    let _ = writeln!(out, "    {}  {}", diagnostic.file, diagnostic.message);
                }
            }
        }
        if analysis.diagnostics.len() > DIAGNOSTIC_PREVIEW {
            let _ = writeln!(
                out,
                "    … and {} more (see `cartograph parse` for the full list)",
                analysis.diagnostics.len() - DIAGNOSTIC_PREVIEW
            );
        }
    }
    let _ = writeln!(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confidence_renders_as_two_decimal_places() {
        assert_eq!(format_confidence(100), "1.00");
        assert_eq!(format_confidence(98), "0.98");
        assert_eq!(format_confidence(45), "0.45");
        assert_eq!(format_confidence(80), "0.80");
    }

    #[test]
    fn every_edge_kind_has_a_label() {
        for kind in [
            EdgeKind::Import,
            EdgeKind::Call,
            EdgeKind::Inherits,
            EdgeKind::Implements,
            EdgeKind::References,
            EdgeKind::HttpCall,
            EdgeKind::OrmAccess,
            EdgeKind::Queries,
        ] {
            assert_ne!(label_kind(kind), "other", "{kind:?} has no label");
        }
    }

    #[test]
    fn every_provenance_has_a_label() {
        for provenance in [
            Provenance::LspSymbolResolution,
            Provenance::RouteMatcher,
            Provenance::OpenApiSpec,
            Provenance::StaticImportResolution,
            Provenance::ConstantPropagation,
            Provenance::TemplateEvaluation,
            Provenance::OrmResolution,
            Provenance::ModelInference,
        ] {
            assert_ne!(
                label_provenance(provenance),
                "other",
                "{provenance:?} has no label"
            );
        }
    }
}
