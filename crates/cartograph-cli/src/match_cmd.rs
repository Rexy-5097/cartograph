//! The `cartograph match` command: join client HTTP calls to backend routes.
//!
//! Reports, for each client observation, the candidates and the decision.
//!
//! # What it shows
//!
//! Accepted matches, and equally importantly the ones that were refused: an
//! ambiguous result lists its rival candidates, and an unsupported one says
//! why no edge was drawn — the client could not be compared, or the route it
//! fits is not known to be served at that path. A resolver is only as trustworthy as its
//! refusals, so the refusals are on screen rather than filtered out.
//!
//! # Why the payload shape is frozen
//!
//! This command's `--json` document is the input to the M07 benchmark and the
//! M08 calibration dataset, both of which are accepted, digest-bound
//! artefacts. Its `totals`, `graph`, `matches` and `orm` sections are
//! therefore extended but never reshaped: M09 adds the `schema_version`,
//! `command` and `repository` keys and removes `root`, which used to carry an
//! absolute filesystem path into serialised output (PART 12).

use std::fmt::Write as _;
use std::path::Path;

use cartograph_core::PrefixDefault;
use cartograph_pipeline::absence::NO_BACKEND_ROUTES;
use cartograph_resolver::matching::{AmbiguityReason, Candidate};
use cartograph_resolver::{
    CanonicalRoute, MatchResult, MatchStatus, NormalizationNote, UnsupportedReason,
};
use serde::Serialize;

use crate::error::{CliError, ErrorCode, ExitCode};
use crate::json::{self, JsonEdge, JsonNode};
use crate::output;
use crate::pipeline::{self, Analysis};
use cartograph_pipeline::exclude_tests::TestExclusion;

/// Aggregate counts across a run.
///
/// Field names are a contract: `benchmarks/run_benchmark.py` reads them by
/// name, and the M07 results in `benchmarks/results/` were recorded through
/// them. Renaming one silently invalidates a measurement.
///
/// Two fields are optional. `excluded_tests` is present only under
/// `--exclude-tests`, and `default_prefix_edges` only when there is such an
/// edge (#328), so every other document is unchanged.
#[derive(Debug, Default, Serialize)]
struct Totals {
    files_failed: usize,
    files: usize,
    backend_routes: usize,
    client_calls: usize,
    exact: usize,
    strong: usize,
    ambiguous: usize,
    no_match: usize,
    unsupported: usize,
    edges: usize,
    test_path_http_edges: usize,
    /// ORM models discovered, and how many resolved a table (M06).
    orm_models: usize,
    orm_tables: usize,
    orm_edges: usize,
    orm_ambiguous: usize,
    /// Routes whose served path was composed from enclosing router prefixes.
    routes_composed: usize,
    unresolved_mounts: usize,
    /// Calls from a caller into a client wrapper that issues a request.
    client_call_edges: usize,
    /// Dynamic URLs the evaluator fully determined (M05).
    dynamic_resolved: usize,
    /// Dynamic URLs partly determined, with the gaps kept explicit.
    dynamic_partial: usize,
    /// Edges that rest on a default, counted in `edges` too. Absent when there
    /// is none (schema 1.8).
    #[serde(skip_serializing_if = "Option::is_none")]
    default_prefix_edges: Option<usize>,
    /// What `--exclude-tests` left out; every count above already excludes
    /// it. Absent unless the flag was given (schema 1.4).
    #[serde(skip_serializing_if = "Option::is_none")]
    excluded_tests: Option<TestExclusion>,
}

impl Totals {
    /// Projects an analysis's counts onto this command's frozen field names.
    fn of(analysis: &Analysis) -> Self {
        let defaults = analysis.default_prefix_edges();
        Self {
            default_prefix_edges: (defaults > 0).then_some(defaults),
            excluded_tests: analysis.test_exclusion.clone(),
            ..Self::from_pipeline(&analysis.totals)
        }
    }

    /// Projects the pipeline's counts onto this command's frozen field names.
    fn from_pipeline(totals: &pipeline::Totals) -> Self {
        Self {
            files_failed: totals.files_failed,
            files: totals.files,
            backend_routes: totals.routes,
            client_calls: totals.http_observations,
            exact: totals.exact,
            strong: totals.strong,
            ambiguous: totals.ambiguous,
            no_match: totals.no_match,
            unsupported: totals.unsupported,
            edges: totals.http_call_edges,
            test_path_http_edges: totals.test_path_http_edges,
            orm_models: totals.orm_models,
            orm_tables: totals.orm_tables,
            orm_edges: totals.orm_edges,
            orm_ambiguous: totals.orm_ambiguous,
            routes_composed: totals.routes_composed,
            unresolved_mounts: totals.unresolved_mounts,
            client_call_edges: totals.client_call_edges,
            dynamic_resolved: totals.dynamic_resolved,
            dynamic_partial: totals.dynamic_partial,
            default_prefix_edges: None,
            excluded_tests: None,
        }
    }
}

/// One decision, in the shape `--json` promises.
#[derive(Debug, Serialize)]
struct JsonMatch {
    client_file: String,
    client_test_path: bool,
    client_line: u32,
    client_route: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    unsupported_reason: Option<String>,
    /// The route that may serve the request instead (#323).
    #[serde(skip_serializing_if = "Option::is_none")]
    unread_route: Option<JsonRoute>,
    candidates: Vec<JsonCandidate>,
}

/// A route whose path is not read, as it is written.
#[derive(Debug, Serialize)]
struct JsonRoute {
    file: String,
    line: u32,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    handler: Option<String>,
}

#[derive(Debug, Serialize)]
struct JsonCandidate {
    mount_prefix_unresolved: bool,
    route: String,
    file: String,
    line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    handler: Option<String>,
    confidence: f32,
    method_compatibility: String,
    path_compatibility: String,
    reasons: Vec<String>,
    /// The defaults the route's path rests on. Absent when the code proves it
    /// (schema 1.8).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    prefix_defaults: Vec<PrefixDefault>,
}

/// One ORM relationship, in the shape `--json` promises.
#[derive(Debug, Serialize)]
struct JsonOrm {
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<String>,
    table_evidence: String,
    flavor: String,
    base: String,
    file: String,
    line: u32,
    /// Handlers that access this model, with the call that evidenced it.
    accessed_by: Vec<String>,
}

/// The graph a run produced, as built — not a re-derivation.
///
/// Exported so a reader — or the M07 benchmark — can verify **node identity**
/// rather than infer it. Two edges that name the same handler are only part of
/// one chain if they share a node id, and no summary can show that (ADR-0011).
#[derive(Debug, Serialize)]
struct JsonGraph {
    node_count: usize,
    edge_count: usize,
    nodes: Vec<JsonNode>,
    edges: Vec<JsonEdge>,
}

#[derive(Debug, Serialize)]
struct JsonReport<'a> {
    /// The version of the output contract.
    schema_version: &'static str,
    /// Which command produced the document.
    command: &'static str,
    /// What was analysed. Never the absolute path (PART 12).
    repository: &'a crate::pipeline::Repository,
    /// Wall-clock time for extraction, resolution and graph construction.
    elapsed_ms: u128,
    errors: Vec<&'a CliError>,
    diagnostics: &'a [pipeline::FileDiagnostic],
    confidence_calibrated: bool,
    totals: Totals,
    /// The graph itself, so traversal can be checked rather than assumed.
    graph: JsonGraph,
    matches: Vec<JsonMatch>,
    orm: Vec<JsonOrm>,
    /// Model names claimed by more than one class, which resolve to nothing.
    orm_ambiguous: Vec<String>,
}

/// Matches every client observation under `path` against the routes found there.
///
/// # Errors
///
/// Whatever the pipeline could not do; see [`pipeline::run`].
pub fn run(
    path: &Path,
    json: bool,
    strict: bool,
    tests: crate::Tests,
) -> Result<(String, ExitCode), CliError> {
    let analysis = tests.analyse(path, pipeline::Options { quiet: json })?;

    let complaint = crate::partial_error(strict, &analysis.unread());
    let text = if json {
        render_json(&analysis, complaint.as_ref())?
    } else {
        render_text(&analysis)
    };

    Ok((text, crate::analysis_exit(complaint.as_ref(), json)))
}

fn render_json(analysis: &Analysis, complaint: Option<&CliError>) -> Result<String, CliError> {
    let orm = &analysis.orm;

    let mut orm_rows: Vec<JsonOrm> = orm
        .models
        .values()
        .map(|m| JsonOrm {
            model: m.name.clone(),
            table: m.table.name().map(ToOwned::to_owned),
            table_evidence: m.table.explain(),
            flavor: format!("{:?}", m.flavor),
            base: m.base.clone(),
            file: m.file.clone(),
            line: m.span.start_line,
            accessed_by: orm
                .accesses
                .iter()
                .filter(|a| a.model == m.name)
                .filter_map(|a| {
                    a.handler.as_ref().map(|h| {
                        format!(
                            "{h} via {} at {}:{}",
                            a.call("()"),
                            a.file,
                            a.span.start_line
                        )
                    })
                })
                .collect(),
        })
        .collect();
    // A class that may be a model, but whose base (#162) or `table` (#321) is
    // not read, is listed in the shape every unresolved model already has: no
    // `table`, a `table_evidence` that says what is not read, and no accessor,
    // since no access is attributed to it. Not counted in `totals`. So is a
    // SQLModel that gives way to another model of its name.
    orm_rows.extend(orm.unresolved_candidates.iter().map(|m| JsonOrm {
        model: m.name.clone(),
        table: None,
        table_evidence: m.table.explain(),
        flavor: format!("{:?}", m.flavor),
        base: m.base.clone(),
        file: m.file.clone(),
        line: m.span.start_line,
        accessed_by: Vec::new(),
    }));
    // Stable whatever the source: by name, then where it is declared.
    orm_rows.sort_by(|a, b| (&a.model, &a.file, a.line).cmp(&(&b.model, &b.file, b.line)));

    let report = JsonReport {
        schema_version: schema_version(analysis),
        command: "match",
        repository: &analysis.repository,
        elapsed_ms: analysis.elapsed.as_millis(),
        errors: complaint.into_iter().collect(),
        diagnostics: &analysis.diagnostics,
        confidence_calibrated: cartograph_core::confidence::CALIBRATED,
        totals: Totals::of(analysis),
        graph: JsonGraph {
            node_count: analysis.graph.node_count(),
            edge_count: analysis.graph.edge_count(),
            nodes: json::nodes(&analysis.graph),
            edges: json::edges(&analysis.graph),
        },
        matches: analysis.results.iter().map(json_match).collect(),
        orm: orm_rows,
        orm_ambiguous: orm.ambiguous.clone(),
    };

    let mut text = serde_json::to_string_pretty(&report).map_err(|error| {
        CliError::new(
            ErrorCode::AnalysisFailed,
            "the result could not be serialised as JSON",
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;
    text.push('\n');
    Ok(text)
}

/// The version the document declares. A candidate that rests on a default may be
/// one of an ambiguous request, which gives no edge.
fn schema_version(analysis: &Analysis) -> &'static str {
    let mut candidates = analysis.results.iter().flat_map(|r| &r.candidates);
    if candidates.any(cartograph_resolver::matching::Candidate::rests_on_a_default) {
        json::SCHEMA_VERSION_DEFAULTS
    } else {
        json::schema_version(analysis.test_exclusion.as_ref())
    }
}

fn status_name(status: MatchStatus) -> &'static str {
    match status {
        MatchStatus::Exact => "exact",
        MatchStatus::Strong => "strong",
        MatchStatus::Ambiguous => "ambiguous",
        MatchStatus::NoMatch => "no-match",
        MatchStatus::Unsupported => "unsupported",
        _ => "other",
    }
}

fn json_match(result: &MatchResult) -> JsonMatch {
    JsonMatch {
        client_file: result.client.provenance.file.clone(),
        client_test_path: pipeline::is_test_path(&result.client.provenance.file),
        client_line: result.client.provenance.span.start_line,
        client_route: result.client.to_string(),
        status: status_name(result.status).to_owned(),
        unsupported_reason: result.unsupported_reason.map(|r| format!("{r:?}")),
        unread_route: result.unread_route.as_ref().map(|route| JsonRoute {
            file: route.file.clone(),
            line: route.span.start_line,
            path: one_line(&route.raw_path),
            handler: route.handler.clone(),
        }),
        candidates: result
            .candidates
            .iter()
            .map(|c| JsonCandidate {
                mount_prefix_unresolved: c
                    .route
                    .notes
                    .contains(&cartograph_resolver::NormalizationNote::MountPrefixUnknown),
                route: c.route.to_string(),
                file: c.route.provenance.file.clone(),
                line: c.route.provenance.span.start_line,
                handler: c.route.provenance.handler.clone(),
                confidence: c.confidence.get(),
                method_compatibility: format!("{:?}", c.method),
                path_compatibility: format!("{:?}", c.path),
                reasons: c.reasons.iter().map(|r| format!("{r:?}")).collect(),
                prefix_defaults: c.route.dispatch.prefix_defaults.clone(),
            })
            .collect(),
    }
}

fn render_text(analysis: &Analysis) -> String {
    let totals = Totals::of(analysis);
    let mut out = String::with_capacity(4096);
    render_decisions(&mut out, analysis);
    if !analysis.diagnostics.is_empty() {
        crate::summary_cmd::render_diagnostics(&mut out, analysis);
    }
    render_totals(&mut out, &totals, analysis);
    if analysis.no_backend_routes() {
        let _ = writeln!(out, "\n{}", output::wrapped(NO_BACKEND_ROUTES));
    }
    if let Some(line) = analysis.unread_routers.describe() {
        let _ = writeln!(out, "\n{}", output::wrapped(&format!("Not read: {line}.")));
    }
    out
}

/// Why an ambiguous result produced no edge, in words (#220).
///
/// Only a tie is "equally plausible", and it counts the tied routes alone: a
/// weaker candidate listed beside them is not one of them, and a single
/// candidate is never a tie.
fn ambiguity_text(result: &MatchResult) -> String {
    let total = result.candidates.len();
    match result.ambiguity() {
        Some(AmbiguityReason::Tied(tied)) if tied < total => {
            format!("{tied} equally plausible routes of {total} candidates")
        }
        Some(AmbiguityReason::Tied(tied)) => format!("{tied} equally plausible routes"),
        Some(AmbiguityReason::UnknownValueAgainstLiteral) => "no discriminating evidence: \
            an unknown client value would have to equal a literal route segment"
            .to_owned(),
        Some(AmbiguityReason::NoDiscriminatingStaticSegment) => "no discriminating evidence: \
            the best route shares no static segment with the call"
            .to_owned(),
        Some(AmbiguityReason::ProvedRivalOfADefault) => "the best route's prefix is only a \
            default, and a route whose prefix is fixed fits too"
            .to_owned(),
        Some(AmbiguityReason::IntConverterRefusesLiteral) => "the best route's converter \
            does not accept this literal, and a rival route remains"
            .to_owned(),
        // A reason this renderer does not know yet: state the count, not a tie.
        _ => format!("{total} candidate{}", if total == 1 { "" } else { "s" }),
    }
}

/// One block per client observation: what it is, and what was decided.
fn render_decisions(out: &mut String, analysis: &Analysis) {
    for result in &analysis.results {
        let client = &result.client.provenance;
        let _ = writeln!(
            out,
            "{}:{}  {}",
            client.file, client.span.start_line, result.client
        );

        match result.status {
            MatchStatus::Exact | MatchStatus::Strong => {
                let Some(candidate) = result.accepted() else {
                    // An accepted status without a candidate would be a
                    // resolver defect; say so rather than panic in a renderer.
                    let _ = writeln!(out, "    ↓ MATCH — candidate missing (defect)");
                    continue;
                };
                let route = &candidate.route.provenance;
                let _ = writeln!(
                    out,
                    "    ↓ MATCH ({})   confidence {}   provenance route_matcher",
                    status_name(result.status),
                    candidate.confidence
                );
                let _ = writeln!(
                    out,
                    "      {}:{}  {}{}",
                    route.file,
                    route.span.start_line,
                    candidate.route,
                    route
                        .handler
                        .as_ref()
                        .map(|h| format!("  → {h}"))
                        .unwrap_or_default()
                );
                render_defaults(out, candidate, "      ");
            }
            MatchStatus::Ambiguous => {
                let _ = writeln!(
                    out,
                    "    ↓ AMBIGUOUS — {}, no edge produced",
                    ambiguity_text(result)
                );
                for candidate in &result.candidates {
                    let _ = writeln!(
                        out,
                        "      candidate {}:{}  {}",
                        candidate.route.provenance.file,
                        candidate.route.provenance.span.start_line,
                        candidate.route
                    );
                    render_defaults(out, candidate, "        ");
                }
            }
            MatchStatus::Unsupported => render_refusal(out, result),
            _ => {
                let _ = writeln!(out, "    ↓ no matching route");
                render_behind_a_prefix(out, &analysis.may_be_behind_a_prefix(result));
            }
        }
    }
}

/// The defaults a candidate's path rests on, a line each (#328).
fn render_defaults(out: &mut String, candidate: &Candidate, pad: &str) {
    for default in &candidate.route.dispatch.prefix_defaults {
        let _ = writeln!(out, "{pad}rests on a default: {}", default.short());
    }
}

/// The routes a request without a match may be one to, had their prefix been
/// read (#328). The `--json` payload is frozen, so only the text says it.
fn render_behind_a_prefix(out: &mut String, routes: &[CanonicalRoute]) {
    const SHOWN: usize = 3;
    let mut said: Vec<String> = Vec::new();
    for route in routes {
        let declared = &route.provenance;
        let handler = declared.handler.as_ref();
        let unread = route.dispatch.prefix_unread.as_ref();
        let line = format!(
            "{}:{}  {route}{}  ({})",
            declared.file,
            declared.span.start_line,
            handler.map(|h| format!("  → {h}")).unwrap_or_default(),
            unread.map_or("", |unread| unread.reason.as_str())
        );
        // A router that is included twice has each of its routes twice.
        if !said.contains(&line) {
            said.push(line);
        }
    }
    for line in said.iter().take(SHOWN) {
        let _ = writeln!(out, "      may be {line}");
    }
    if said.len() > SHOWN {
        let _ = writeln!(out, "      and {} more", said.len() - SHOWN);
    }
}

/// Names the route that may serve the request instead of the one it fits.
fn render_unread_route(out: &mut String, result: &MatchResult) {
    let Some(route) = &result.unread_route else {
        return;
    };
    let handler = route.handler.as_ref();
    let _ = writeln!(
        out,
        "      other {}:{}  {}{}  (Cartograph did not read its path)",
        route.file,
        route.span.start_line,
        one_line(&route.raw_path),
        handler.map(|h| format!("  → {h}")).unwrap_or_default()
    );
}

/// Why a request was refused, and the route it fits when that is what is in
/// doubt.
fn render_refusal(out: &mut String, result: &MatchResult) {
    let _ = writeln!(
        out,
        "    ↓ UNSUPPORTED — {}",
        result
            .unsupported_reason
            .map_or_else(|| "not comparable".to_owned(), |r| format!("{r:?}"))
    );
    // A URL that is an uninterpreted expression has no canonical
    // path to print above (it shows as `/`), so name the
    // expression: it is what was not followed (#165).
    if result
        .client
        .notes
        .contains(&NormalizationNote::DynamicPathNotInterpreted)
    {
        let _ = writeln!(
            out,
            "      url `{}` is an expression Cartograph does not interpret",
            one_line(&result.client.provenance.raw_path)
        );
    }
    // A URL with no path also prints as `/`, and one with a dot
    // segment prints a path the client never requests, so say
    // which the URL is (#219).
    if let Some(why) = unresolved_text(result) {
        let _ = writeln!(
            out,
            "      url `{}` {why}",
            one_line(&result.client.provenance.raw_path)
        );
    }
    if let Some(file) = served_by(result) {
        // The path with the client's base, which may not be the one written.
        let _ = writeln!(
            out,
            "      path `{}` is served by the front end itself, in {file}",
            result.client.path
        );
    }
    if let Some(doubt) = route_doubt(result) {
        if let Some(best) = result.candidates.first() {
            let _ = writeln!(
                out,
                "      route {}:{}  {}{}  ({doubt})",
                best.route.provenance.file,
                best.route.provenance.span.start_line,
                best.route,
                best.route
                    .provenance
                    .handler
                    .as_ref()
                    .map(|h| format!("  → {h}"))
                    .unwrap_or_default()
            );
            if let Some(unread) = &best.route.dispatch.prefix_unread {
                let _ = writeln!(out, "        {}", unread.reason);
            }
            render_defaults(out, best, "      ");
        }
    }
    render_unread_route(out, result);
}

/// Source text on one line: a call written across lines is still one URL.
fn one_line(source: &str) -> String {
    source.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What is in doubt about the route a refused client was compared with and
/// fits: whether it is served there, whether the call is a request, or whether
/// the request gets that far.
fn route_doubt(result: &MatchResult) -> Option<&'static str> {
    match result.unsupported_reason? {
        UnsupportedReason::RoutePrefixUnknown => Some("not known to be served at this path"),
        UnsupportedReason::SenderUnknown => Some("fits, if it is a request"),
        UnsupportedReason::UnreadRouteMayServe => Some("fits, unless the other takes it first"),
        UnsupportedReason::ServedByFrontEnd => {
            Some("same path, reached only if that file passes the request on")
        }
        _ => None,
    }
}

/// The file of the front end that answers the request itself (#325).
fn served_by(result: &MatchResult) -> Option<&str> {
    result.client.notes.iter().find_map(|note| match note {
        NormalizationNote::ServedByFrontEnd(file) => Some(file.as_str()),
        _ => None,
    })
}

/// Why a client URL refused as `ClientPathNotCanonical` for its own text was
/// refused: it has no path (`''`, `?page=2`, `#top`), which the issuing page
/// supplies; a `.` or `..` segment (`./orders`, `/a/../orders`), which the
/// client resolves before sending; or no leading `/` (`orders`), which again
/// leaves it to the page. An expression keeps its own explanation.
///
/// A URL sent on an axios base that is not known for the call prints behind
/// an unknown `{*}` prefix, whatever its refusal: say whose, as `normalize`
/// does with its note (#218).
fn unresolved_text(result: &MatchResult) -> Option<&'static str> {
    if result.unsupported_reason == Some(UnsupportedReason::SenderUnknown) {
        return Some("is given to a function that is not known to send requests");
    }
    if result
        .client
        .notes
        .contains(&NormalizationNote::AxiosBaseUnresolved)
    {
        return Some("is sent on an axios `baseURL` Cartograph did not resolve");
    }
    if result
        .client
        .notes
        .contains(&NormalizationNote::ClientBaseUnresolved)
    {
        return Some("is sent on a client whose base URL Cartograph did not resolve");
    }
    if result
        .client
        .notes
        .contains(&NormalizationNote::WrapperRebases)
    {
        return Some("goes through a function that puts something before it");
    }
    if result.unsupported_reason != Some(UnsupportedReason::ClientPathNotCanonical)
        || result
            .client
            .notes
            .contains(&NormalizationNote::DynamicPathNotInterpreted)
    {
        return None;
    }
    if result.client.provenance.raw_path.split(['?', '#']).next() == Some("") {
        Some("has no path: it resolves against the page that issues it")
    } else if result.client.path.has_dot_segment() {
        Some("has a `.` or `..` segment, which Cartograph does not resolve")
    } else {
        Some("has no leading `/`: it resolves against the page that issues it")
    }
}

/// The run's aggregate counts.
#[allow(clippy::too_many_lines)] // One report; splitting it would hide its shape.
fn render_totals(out: &mut String, totals: &Totals, analysis: &Analysis) {
    let _ = writeln!(out);
    let _ = writeln!(out, "Files              {}", totals.files);
    // The `--json` payload is frozen, so only the text says it (#303).
    if let Some(unsupported) = analysis.unsupported.describe() {
        let _ = writeln!(out, "Not read           {unsupported}");
    }
    // Nor does it carry these (#343).
    if let Some(skipped) = crate::discovery::describe_migrations(&analysis.skipped_migrations) {
        let _ = writeln!(out, "Skipped            {skipped}");
    }
    let _ = writeln!(out, "Backend routes     {}", totals.backend_routes);
    let _ = writeln!(out, "Client calls       {}", totals.client_calls);
    let _ = writeln!(
        out,
        "Decisions          {} exact, {} strong, {} ambiguous, {} no-match, {} unsupported",
        totals.exact, totals.strong, totals.ambiguous, totals.no_match, totals.unsupported
    );
    let _ = writeln!(
        out,
        "Dynamic URLs       {} fully resolved, {} partially",
        totals.dynamic_resolved, totals.dynamic_partial
    );
    let _ = writeln!(
        out,
        "Routers            {} route(s) given a composed served path",
        totals.routes_composed
    );
    let _ = writeln!(
        out,
        "Client wrappers    {} call edge(s) into a function that issues a request",
        totals.client_call_edges
    );
    if totals.unresolved_mounts > 0 {
        let _ = writeln!(
            out,
            "Unresolved mounts  {} routes ineligible for edges (dynamic or ambiguous prefix)",
            totals.unresolved_mounts
        );
    }
    let _ = writeln!(out, "HttpCall edges     {}", totals.edges);
    if let Some(defaults) = totals.default_prefix_edges {
        let _ = writeln!(
            out,
            "  default prefix   {defaults} (true while a setting keeps its default)"
        );
    }
    if totals.test_path_http_edges > 0 {
        let _ = writeln!(
            out,
            "  from test paths  {} (by filename or directory)",
            totals.test_path_http_edges
        );
    }
    let _ = writeln!(
        out,
        "ORM                {} models ({} with a resolved table), {} edges",
        totals.orm_models, totals.orm_tables, totals.orm_edges
    );
    if totals.orm_ambiguous > 0 {
        let _ = writeln!(
            out,
            "                   {} model name(s) claimed by more than one class — no edge",
            totals.orm_ambiguous
        );
        for classes in analysis.orm.rivals.chunk_by(|a, b| a.name == b.name) {
            let places: Vec<String> = classes
                .iter()
                .map(|model| format!("{}:{}", model.file, model.span.start_line))
                .collect();
            let _ = writeln!(
                out,
                "                     {}: {}",
                classes[0].name,
                places.join(", ")
            );
        }
    }
    // Classes that may be models: a base that is not read (#162, #255), or a
    // `table` that is no literal (#321). And a SQLModel that shares its name
    // with the model that is used.
    let candidates = &analysis.orm.unresolved_candidates;
    if !candidates.is_empty() {
        let _ = writeln!(
            out,
            "                   {} possible model(s), not used — no table, no edge",
            candidates.len()
        );
        for model in candidates {
            let _ = writeln!(
                out,
                "                     {}: {}:{}\n                       {}",
                model.name,
                model.file,
                model.span.start_line,
                model.table.explain()
            );
        }
    }
    if let Some(exclusion) = &totals.excluded_tests {
        let _ = writeln!(
            out,
            "Tests excluded     {} client call(s) in test paths, with their decisions; also {}",
            exclusion.client_calls,
            json::describe_exclusion(exclusion)
        );
    }
    let _ = writeln!(out, "Completed in       {:.2?}", analysis.elapsed);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Edges are produced only for exact and strong matches. Ambiguous results"
    );
    let _ = writeln!(
        out,
        "keep their candidates and produce no edge. Confidence values are the"
    );
    let _ = writeln!(
        out,
        "specification's uncalibrated priors; see docs/benchmarks/m08-confidence-policy.md."
    );
}
