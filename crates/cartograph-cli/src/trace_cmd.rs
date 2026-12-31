//! `cartograph trace <symbol>`: follow one relationship across the stack.
//!
//! # Why this is the command that matters
//!
//! The summary tells a developer that 102 HTTP boundary crossings exist. It
//! does not tell them that *this button* posts to *that handler* which writes
//! *that table*. Trace does, and it is the only place the product's thesis —
//! "compute the architecture, prove the relationships" — becomes something a
//! person can check line by line.
//!
//! # This module renders; it does not walk
//!
//! The traversal and the symbol lookup live in [`cartograph_graph::trace`]
//! (M15 Slice 1, ADR-0019). They were here until the MCP server became the
//! third client and a binary crate turned out to be undependable — the same
//! discovery ADR-0016 made at M11. What is left is presentation: the JSON
//! document, the indented text, and the labels.
//!
//! Two things stay here because they are not graph facts. **Refusals** are
//! observations the *resolver* declined, and they live in `Analysis::results`;
//! reaching them from `cartograph-graph` would invert the dependency
//! direction. **How a candidate is described to a person** is a client's
//! choice, so the graph returns [`NodeId`]s and this module formats them.
//!
//! Every hop still reports the confidence, provenance, evidence and location
//! that the edge itself carries. If the rendered path and the graph disagree,
//! the rendering is wrong — there is no second opinion to consult.
//!
//! # Ambiguity is not resolved by choosing
//!
//! Two symbols named `User` in different files are two different things. This
//! command lists both and exits [`ExitCode::Ambiguous`] rather than tracing
//! whichever the graph happened to number first — picking one would make the
//! output depend on iteration order, which is exactly the class of quiet
//! wrongness the project's refusal rules exist to prevent.

use std::fmt::Write as _;

use cartograph_core::{EdgeKind, NodeId, NodeKind, Provenance};
use cartograph_graph::ArchitectureGraph;
use cartograph_graph::trace::{self, Stop, SymbolError, TraceStep};
use cartograph_pipeline::absence::NO_BACKEND_ROUTES;
use serde::{Serialize, Serializer};

use crate::discovery;
use crate::error::{CliError, ErrorCode, ExitCode};
use crate::json::{self, Envelope, JsonEdge, JsonNode, Summary};
use crate::output;
use crate::pipeline::{self, Analysis};

/// How deep a trace walks before stopping.
///
/// Re-exported so `--max-depth`'s default and the traversal that honours it
/// cannot drift apart.
pub const DEFAULT_MAX_DEPTH: usize = trace::DEFAULT_MAX_DEPTH;

/// How many paths a trace reports before it stops, re-exported for the same
/// reason as [`DEFAULT_MAX_DEPTH`].
pub const DEFAULT_MAX_PATHS: usize = trace::DEFAULT_MAX_PATHS;

/// The largest `--max-depth` accepted (#197).
pub const MAX_DEPTH_LIMIT: usize = trace::MAX_DEPTH_LIMIT;

/// The sentence shown for a stop reason.
///
/// Wording is presentation, so it lives here rather than on the graph's
/// [`Stop`]; `--max-depth` is named because it is the flag the reader would
/// change.
fn describe_stop(stop: Stop) -> &'static str {
    match stop {
        Stop::ChainEnd => "chain ends here — no outgoing edge from this node",
        Stop::MaxDepth => "stopped at --max-depth — the chain may continue",
        Stop::Cycle => "stopped — this node is already on the path",
    }
}

/// Why the walk stopped at a node, as the document reports it.
///
/// The graph's [`Stop`] plus one reason only this client knows. Under
/// `--exclude-tests` a node in a test path has had every relationship it is
/// the source of left out, so the graph sees no outgoing edge and says
/// `chain-end` — "the chain genuinely ends here", which states as a fact
/// about the code what is a choice of the reader's (#206). The text said so
/// already; the JSON now says it too, as `excluded-tests`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepStop {
    /// A reason the graph gave.
    Graph(Stop),
    /// `--exclude-tests` left out every relationship this node is the source
    /// of. The chain may continue in the code. Added in schema 1.5.
    ExcludedTests,
}

/// Whether `--exclude-tests` left out any relationship at all, which is what
/// [`StepStop::at`] needs: when it ran and removed nothing, no node lost an
/// outgoing edge to it, so every `chain-end` is genuine and must stay one.
fn cut_by_exclusion(analysis: &Analysis) -> bool {
    analysis
        .test_exclusion
        .as_ref()
        .is_some_and(|exclusion| exclusion.edges > 0)
}

impl StepStop {
    /// The reason at `node`, given whether the filter removed anything.
    fn at(stop: Stop, node: &JsonNode, excluded: bool) -> Self {
        let in_test_path = node
            .file
            .as_deref()
            .is_some_and(cartograph_pipeline::exclude_tests::is_test);
        if stop == Stop::ChainEnd && excluded && in_test_path {
            Self::ExcludedTests
        } else {
            Self::Graph(stop)
        }
    }

    /// The sentence shown for it.
    fn describe(self) -> &'static str {
        match self {
            Self::Graph(stop) => describe_stop(stop),
            Self::ExcludedTests => {
                "chain ends here — this node is in a test path, and --exclude-tests left out \
                 every relationship it is the source of"
            }
        }
    }
}

/// The graph's slugs for its own reasons, so the two cannot drift apart.
impl Serialize for StepStop {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Graph(stop) => stop.serialize(serializer),
            Self::ExcludedTests => serializer.serialize_str("excluded-tests"),
        }
    }
}

/// One hop, and everything reachable through it.
#[derive(Debug, Serialize)]
struct Step {
    /// The relationship traversed, with its full evidence. Boxed to keep the
    /// frames small of what recurses over the steps, 500 deep at the most.
    edge: Box<JsonEdge>,
    /// Where it led.
    to: JsonNode,
    /// Further hops from there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    next: Vec<Step>,
    /// Why the walk stopped, when it stopped here.
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<StepStop>,
    /// Refusals recorded in the same file as this node, when the chain broke.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    refusals: Vec<Refusal>,
}

/// An observation the resolver declined to turn into an edge.
///
/// Reported at a break so the output can say "the chain stops here, and here
/// is something nearby that was refused" instead of implying nothing exists.
#[derive(Debug, Clone, Serialize)]
struct Refusal {
    /// Repository-relative path.
    file: String,
    /// One-based line.
    line: u32,
    /// The canonical form of the observation.
    observation: String,
    /// `ambiguous`, `no-match` or `unsupported`.
    status: &'static str,
    /// Why, when the resolver recorded a reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// The `result` section of a trace document.
#[derive(Debug, Serialize)]
struct TraceResult {
    /// The symbol as requested.
    symbol: String,
    /// The node the walk started from.
    from: JsonNode,
    /// The hops.
    steps: Vec<Step>,
    /// Whether any path reached a database table. It says nothing about an
    /// HTTP edge: the closing sentence checks for one separately (T-001).
    reaches_table: bool,
    /// Why the walk stopped, when it stopped immediately.
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<StepStop>,
    /// Refusals in the same file, when the walk stopped immediately.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    refusals: Vec<Refusal>,
    /// The depth limit that was in force.
    max_depth: usize,
    /// Whether `--max-paths` cut the walk, so more paths exist than `steps`
    /// holds. Present, as `true`, only when it did: a document whose walk
    /// was complete is unchanged. Added in schema 1.5 (#197).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
    /// The path limit, present only when it cut the walk. Added in 1.5.
    #[serde(skip_serializing_if = "Option::is_none")]
    max_paths: Option<usize>,
    /// Whether something under the path was not read, so a hop may be missing
    /// and a `chain-end` is only the end of what was read. Each path is in
    /// the envelope's `diagnostics`. Present, as `true`, only then. Added in
    /// 1.5 (#256).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    incomplete: bool,
}

/// Traces `symbol` through the graph built from `path`.
///
/// # Errors
///
/// [`ErrorCode::SymbolNotFound`] when no node carries the name, and
/// [`ErrorCode::AmbiguousSymbol`] when more than one does.
pub fn run(
    path: &std::path::Path,
    symbol: &str,
    max_depth: usize,
    max_paths: usize,
    as_json: bool,
    strict: bool,
    tests: crate::Tests,
) -> Result<(String, ExitCode), CliError> {
    // `--exclude-tests` filters the graph before the walk, so no step leaves
    // from a test file.
    let analysis = tests.analyse(path, pipeline::Options { quiet: as_json })?;
    let start = resolve_symbol(&analysis, symbol, "trace")?;

    let walk = trace::trace_with(&analysis.graph, start, max_depth, max_paths);
    let steps = render_steps_of(&analysis, &walk.steps);
    let from = node_json(&analysis.graph, start);
    let excluded = cut_by_exclusion(&analysis);

    let refusals = if steps.is_empty() {
        refusals_near(&analysis, start)
    } else {
        Vec::new()
    };

    let result = TraceResult {
        symbol: symbol.to_owned(),
        reaches_table: reaches_table(&steps),
        steps,
        stop: walk.stop.map(|stop| StepStop::at(stop, &from, excluded)),
        from,
        refusals,
        max_depth: walk.max_depth,
        truncated: walk.truncated,
        max_paths: walk.truncated.then_some(walk.max_paths),
        incomplete: analysis.is_partial(),
    };

    let complaint = crate::partial_error(strict, &analysis.unread());
    let text = if as_json {
        render_json(&analysis, &result, complaint.as_ref())?
    } else {
        with_notes(render_text(&analysis, &result), &analysis)
    };

    Ok((text, crate::analysis_exit(complaint.as_ref(), as_json)))
}

// ── symbol resolution ───────────────────────────────────────────────

/// Finds the single node a query names, as a CLI error when it cannot.
///
/// The lookup itself is [`trace::resolve_symbol`]; what is here is how a
/// failure is *said*. The graph returns candidate [`NodeId`]s precisely so
/// that this decision stays in the client. `command` is the subcommand that
/// asked — `trace` or `blast` — so the hint's example is one the user can run
/// as typed.
pub(crate) fn resolve_symbol(
    analysis: &Analysis,
    query: &str,
    command: &str,
) -> Result<NodeId, CliError> {
    let graph = &analysis.graph;
    trace::resolve_symbol(graph, query).map_err(|error| match error {
        SymbolError::NotFound { near } => not_found(analysis, query, &near),
        SymbolError::Ambiguous { matches } => CliError::new(
            ErrorCode::AmbiguousSymbol,
            format!("`{query}` matches {} symbols", matches.len()),
        )
        .with_candidates(describe_all(graph, &matches))
        .with_hint(ambiguity_hint(graph, &matches, command)),
    })
}

/// How to select one of several symbols that share a name.
///
/// A file qualifier can only reach a node that has a file, and a table found
/// through an ORM model has none, so a hint that offered only `file:name`
/// when a table was listed suggested something that cannot select it (#205).
/// Which forms can work is [`trace::qualifiers`]' decision, shared with the
/// MCP server; each example it returns is checked against the lookup, so the
/// hint never offers a query that would not select its candidate.
fn ambiguity_hint(graph: &ArchitectureGraph, matches: &[NodeId], command: &str) -> String {
    let offered = trace::qualifiers(graph, matches);
    let first = offered.note_on_numbers();

    let by_file = offered
        .by_file
        .map(|qualified| format!("with its file, for example `cartograph {command} {qualified}`"));
    let by_kind = offered
        .by_kind
        .map(|qualified| format!("with its kind, for example `cartograph {command} {qualified}`"));

    let by_name = offered.by_name.map(|full| {
        format!("select one of them by its full name, for example `cartograph {command} {full}`")
    });
    let qualified = match (by_file, by_kind) {
        (Some(file), Some(kind)) => Some(format!(
            "by qualifying the name {file}, or, for a symbol listed without a file, {kind}"
        )),
        (Some(one), None) | (None, Some(one)) => Some(format!("by qualifying the name {one}")),
        (None, None) => None,
    };
    let hint = match (by_name, qualified) {
        (Some(name), Some(qualified)) => format!("{name}, or {qualified}"),
        (Some(name), None) => name,
        (None, Some(qualified)) => format!("select one of them {qualified}"),
        (None, None) => {
            "no `file:name` or `kind:name` qualifier selects just one of these symbols".to_owned()
        }
    };
    format!("{hint}{first}")
}

/// Describes each node, in the order given.
fn describe_all(graph: &ArchitectureGraph, ids: &[NodeId]) -> Vec<String> {
    ids.iter()
        .filter_map(|id| graph.node(*id))
        .map(describe_node)
        .collect()
}

/// The not-found error, with near-misses when there are any, why the symbol is
/// absent when the source has it (#302, #305), and what was passed over, where
/// it may be: what could not be read (#256), files in an unread language
/// (#303) and the directories discovery skipped (#123).
fn not_found(analysis: &Analysis, query: &str, near: &[NodeId]) -> CliError {
    // Sorted, de-duplicated and capped on the *rendered* description: two
    // nodes can describe identically, and the list a person reads is what must
    // not repeat itself.
    let mut near: Vec<String> = describe_all(&analysis.graph, near);
    near.sort();
    near.dedup();
    near.truncate(10);

    let error = CliError::new(
        ErrorCode::SymbolNotFound,
        format!("no symbol named `{query}` is in the graph"),
    );

    let listed = format!(
        "`cartograph symbols {}` lists every symbol in it",
        crate::symbols_cmd::path_argument(analysis)
    );
    let mut hint = match (near.is_empty(), analysis.why_absent(query)) {
        (_, Some(why)) => format!("{why}. {listed}"),
        (false, None) => format!("one of the above may be the symbol you meant; {listed}"),
        (true, None) => format!(
            "the graph contains only symbols that participate in a resolved relationship; {listed}"
        ),
    };
    let error = if near.is_empty() {
        error
    } else {
        error.with_candidates(near)
    };
    // `Table:Customer` was read as a file qualifier and matched no file.
    if let Some(token) = trace::miscased_kind(query) {
        let (_, name) = trace::split_query(query);
        let _ = write!(
            hint,
            ". Kind tokens are lowercase: `{token}:{name}` qualifies the name by its kind"
        );
    }
    if let Some(line) = analysis.unread().describe() {
        let _ = write!(
            hint,
            ". Not read, so a symbol in it is not in the graph: {line}"
        );
    }
    if let Some(line) = analysis.unsupported.describe() {
        let _ = write!(hint, ". Not read: {line}");
    }
    if analysis.no_backend_routes() {
        let _ = write!(hint, ". {}", NO_BACKEND_ROUTES.trim_end_matches('.'));
    }
    if let Some(line) = discovery::describe_skipped(&analysis.repository.skipped_directories) {
        let _ = write!(hint, ". Skipped: {line}");
    }
    if let Some(line) = discovery::describe_migrations(&analysis.skipped_migrations) {
        let _ = write!(hint, ". Skipped: {line}");
    }
    // Said as a possibility, not a finding: whether the symbol was one of the
    // artefacts left out would take the unfiltered analysis to know.
    if analysis.test_exclusion.is_some() {
        let _ = write!(
            hint,
            ". --exclude-tests left out every relationship whose source is in a test path, \
             and every artefact left with none, so a test symbol is not in the graph, and \
             neither is a production symbol reached only from tests; run without it to \
             include them"
        );
    }
    error.with_hint(hint)
}

/// Text output with everything a reader needs to know was left out of it
/// stated at the end: what could not be read, that no back end was found,
/// files in a language that is not read, what `--exclude-tests` left out, and
/// the directories discovery skipped.
pub(crate) fn with_notes(text: String, analysis: &Analysis) -> String {
    with_skipped(
        with_exclusion(with_gaps(with_unread(text, analysis), analysis), analysis),
        analysis,
    )
}

/// Text output with the two reasons a whole side of the stack can be missing
/// from it: no backend route was found (#304), and source files in a language
/// that is not read (#303).
fn with_gaps(mut text: String, analysis: &Analysis) -> String {
    if analysis.no_backend_routes() {
        let _ = writeln!(text, "\n{}", output::wrapped(NO_BACKEND_ROUTES));
    }
    if let Some(line) = analysis.unread_routers.describe() {
        let _ = writeln!(text, "\n{}", output::wrapped(&format!("Not read: {line}.")));
    }
    if let Some(line) = analysis.unsupported.describe() {
        let _ = writeln!(text, "\nNot read: {line}.");
    }
    text
}

/// Text output with what was found and not read named at the end, when there
/// is any (#256).
fn with_unread(mut text: String, analysis: &Analysis) -> String {
    if let Some(line) = analysis.unread().describe() {
        let _ = writeln!(
            text,
            "\nIncomplete: {line}. What was not read is not in the graph, so a relationship \
             may be missing above."
        );
    }
    text
}

/// Text output with what `--exclude-tests` left out stated at the end, when
/// it was given, so no answer reads as covering the test code it omits.
fn with_exclusion(mut text: String, analysis: &Analysis) -> String {
    if let Some(exclusion) = &analysis.test_exclusion {
        let _ = writeln!(
            text,
            "\nTests excluded: {}.",
            json::describe_exclusion(exclusion)
        );
    }
    text
}

/// Text output with the directories discovery skipped named at the end, when
/// it skipped any, so no answer implies the whole tree was read (#123).
fn with_skipped(mut text: String, analysis: &Analysis) -> String {
    if let Some(line) = discovery::describe_skipped(&analysis.repository.skipped_directories) {
        let _ = writeln!(text, "\nSkipped: {line}.");
    }
    text
}

fn describe_node(node: &cartograph_core::Node) -> String {
    match node.location() {
        Some(location) => format!(
            "{}  ({})  {}:{}",
            node.name(),
            label_node_kind(node.kind()),
            location.file(),
            location.line()
        ),
        None => format!("{}  ({})", node.name(), label_node_kind(node.kind())),
    }
}

// ── from graph identifiers to a renderable document ──────────────────

/// Turns the graph's hops into the shape the document reports.
///
/// The walk hands back node and edge identifiers; this attaches the evidence
/// each one stands for, and the refusals recorded near a break. Order is the
/// graph's — nothing is re-sorted here, because branch order is a traversal
/// decision and having two of them is how they disagree.
///
/// An identifier that does not resolve drops its hop rather than filling one
/// in. It cannot happen — the ids come from the graph being read, and
/// `cartograph_graph::trace`'s own test asserts every reported id resolves —
/// but if a graph were ever corrupt, a missing edge is the one thing that must
/// not be invented: an edge without real confidence, provenance and evidence
/// is exactly what RULES 004-006 exist to prevent.
fn render_steps_of(analysis: &Analysis, steps: &[TraceStep]) -> Vec<Step> {
    let excluded = cut_by_exclusion(analysis);
    steps
        .iter()
        .filter_map(|step| {
            let next = render_steps_of(analysis, &step.next);

            // A break is only worth annotating when the chain stopped short of
            // data. Reaching a table is an ending, not a break.
            let refusals = if next.is_empty() && step.stop == Some(Stop::ChainEnd) {
                refusals_near(analysis, step.to)
            } else {
                Vec::new()
            };

            analysis.graph.edge(step.edge).map(|edge| {
                let to = node_json(&analysis.graph, step.to);
                Step {
                    edge: Box::new(json::json_edge(edge)),
                    stop: step.stop.map(|stop| StepStop::at(stop, &to, excluded)),
                    to,
                    next,
                    refusals,
                }
            })
        })
        .collect()
}

pub(crate) fn node_json(graph: &ArchitectureGraph, id: NodeId) -> JsonNode {
    graph.node(id).map_or_else(
        || JsonNode {
            id: id.as_u64(),
            kind: NodeKind::Module,
            name: "<unknown>".to_owned(),
            file: None,
            line: None,
        },
        |node| JsonNode {
            id: node.id().as_u64(),
            kind: node.kind(),
            name: node.name().to_owned(),
            file: node.location().map(|l| l.file().to_owned()),
            line: node.location().map(cartograph_core::SourceLocation::line),
        },
    )
}

/// Whether any branch reached a database table.
fn reaches_table(steps: &[Step]) -> bool {
    steps
        .iter()
        .any(|step| matches!(step.to.kind, NodeKind::Table) || reaches_table(&step.next))
}

/// Whether the walk, or any branch of it, stopped at the depth limit.
fn stopped_at_depth(stop: Option<StepStop>, steps: &[Step]) -> bool {
    matches!(stop, Some(StepStop::Graph(Stop::MaxDepth)))
        || steps
            .iter()
            .any(|step| stopped_at_depth(step.stop, &step.next))
}

/// Whether some single path reaches a database table **through** an
/// `HttpCall` edge.
///
/// The closing sentence claims an HTTP boundary crossing, so the claim needs
/// the edge that makes it true, on the same path as the table (T-001). A
/// table reached on one branch and an HTTP call on another is not a crossing:
/// `crossed` is carried down each path, never shared between branches.
fn reaches_table_through_http(steps: &[Step], crossed: bool) -> bool {
    steps.iter().any(|step| {
        let crossed = crossed || matches!(step.edge.kind, EdgeKind::HttpCall);
        (crossed && matches!(step.to.kind, NodeKind::Table))
            || reaches_table_through_http(&step.next, crossed)
    })
}

/// Observations in the same file as `node` that the resolver refused.
///
/// Scoped to the file, and labelled as such. This does not claim the refusal
/// belongs to this symbol — it says something nearby was declined, which is
/// the difference between an honest break and a silent one.
fn refusals_near(analysis: &Analysis, node: NodeId) -> Vec<Refusal> {
    let refused = analysis.refused_beside(node, 3).into_iter();
    refused
        .map(|refused| Refusal {
            file: refused.file,
            line: refused.line,
            observation: refused.observation,
            status: refused.status,
            reason: refused.reason,
        })
        .collect()
}

// ── rendering ───────────────────────────────────────────────────────

fn render_json(
    analysis: &Analysis,
    result: &TraceResult,
    complaint: Option<&CliError>,
) -> Result<String, CliError> {
    // Only a document carrying what 1.5 added declares it, as 1.4 did.
    let otherwise = if result.truncated || stopped_by_exclusion(result.stop, &result.steps) {
        json::SCHEMA_VERSION_TRACE_CUT
    } else if result.incomplete {
        json::SCHEMA_VERSION_INCOMPLETE
    } else {
        json::schema_version(analysis.test_exclusion.as_ref())
    };
    let envelope = Envelope {
        schema_version: json::schema_version_with_gaps(analysis, otherwise),
        command: "trace",
        repository: &analysis.repository,
        languages: &analysis.languages,
        summary: Summary::with_gaps(analysis),
        nodes: json::nodes(&analysis.graph),
        edges: json::edges(&analysis.graph),
        diagnostics: &analysis.diagnostics,
        errors: complaint.into_iter().collect(),
        result: Some(result),
    };

    let mut text = serde_json::to_string_pretty(&envelope).map_err(|error| {
        CliError::new(
            ErrorCode::AnalysisFailed,
            "the trace could not be serialised as JSON",
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;
    text.push('\n');
    Ok(text)
}

fn render_text(analysis: &Analysis, result: &TraceResult) -> String {
    let mut out = String::with_capacity(1024);

    let excluded = analysis.test_exclusion.is_some();
    let _ = writeln!(out, "{}", render_node(&result.from));
    render_steps(&mut out, analysis, &result.steps, "");

    if let Some(stop) = result.stop {
        let _ = writeln!(out, "  ⊘ {}", why_it_ends(analysis, stop, &result.from));
        render_refusals(&mut out, &result.refusals, "  ");
    }
    if let Some(max_paths) = result.max_paths {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "⊘ stopped after {max_paths} paths at --max-paths — more paths exist than are \
             shown; raise --max-paths to see them"
        );
    }

    let _ = writeln!(out);
    if reaches_table_through_http(&result.steps, false) {
        let _ = writeln!(
            out,
            "This path crosses the HTTP boundary and reaches a database table."
        );
    } else if result.truncated {
        // Paths past --max-paths were never looked at, so neither "reaches a
        // table without crossing" nor "does not reach a table" is known. This
        // is checked before the depth limit: a walk cut by both was not
        // searched "within --max-depth" at all, only as far as the paths
        // shown, so the depth sentence alone would overstate it.
        let _ = writeln!(
            out,
            "No path shown crosses the HTTP boundary and reaches a database table, but the"
        );
        if stopped_at_depth(result.stop, &result.steps) {
            let _ = writeln!(
                out,
                "walk stopped at --max-paths, and some paths at --max-depth: a path not shown,"
            );
            let _ = writeln!(out, "or one continuing past the depth limit, may.");
        } else {
            let _ = writeln!(out, "walk stopped at --max-paths: a path not shown may.");
        }
    } else if stopped_at_depth(result.stop, &result.steps) {
        // The walk was cut short, so the closing sentence for a finished one
        // would be untrue: the table may be one hop past the limit (review
        // R-14).
        let _ = writeln!(
            out,
            "No path within --max-depth was found to cross the HTTP boundary and reach a"
        );
        let _ = writeln!(
            out,
            "database table, but the walk stopped at the limit: a path may continue past it."
        );
    } else if result.reaches_table {
        let _ = writeln!(
            out,
            "This path reaches a database table without crossing the HTTP boundary:"
        );
        let _ = writeln!(out, "no HTTP-call edge is on it.");
    } else if result.steps.is_empty() && matches!(result.from.kind, NodeKind::Table) {
        let _ = writeln!(
            out,
            "A trace follows what a symbol uses, and a table uses nothing. To see what\n\
             reaches it, run `cartograph blast` on it."
        );
    } else {
        render_no_table(&mut out, result.incomplete, excluded);
    }
    let defaults = hops_on_a_default(&result.steps);
    if defaults > 0 {
        let _ = writeln!(
            out,
            "{defaults} hop{} on a default that a deployment may change: the evidence names it.",
            if defaults == 1 { " rests" } else { "s rest" }
        );
    }
    let _ = writeln!(
        out,
        "Confidence values are uncalibrated priors, not measured probabilities."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Repository {} — {} nodes, {} edges, analysed in {:.2?}.",
        analysis.repository.name, analysis.totals.nodes, analysis.totals.edges, analysis.elapsed
    );

    out
}

/// How many hops shown rest on a default of the code (#328).
fn hops_on_a_default(steps: &[Step]) -> usize {
    let mut left: Vec<&Step> = steps.iter().collect();
    let mut count = 0;
    while let Some(step) = left.pop() {
        count += usize::from(!step.edge.prefix_defaults.is_empty());
        left.extend(&step.next);
    }
    count
}

/// The closing sentence for a finished walk that met no table.
///
/// It says what was established: none was reached. Why a hop is missing is not
/// known here. A use in a form no extractor reads leaves neither an edge nor a
/// refusal, so "refused, not hidden" was false for it (#299), and it is always
/// one of the reasons given. `--exclude-tests`, and a file or directory that
/// was not read, are the others when they apply.
fn render_no_table(out: &mut String, incomplete: bool, excluded: bool) {
    let mut reasons = vec!["was refused"];
    if excluded {
        reasons.push("was left out by --exclude-tests because its source is in a test path");
    }
    if incomplete {
        reasons.push("is in what was not read (named below)");
    }
    let sentence = format!(
        "No database table was reached{}. Every hop shown is an edge the resolver produced. A \
         hop that is missing {}, or is written in a form Cartograph does not read.",
        if incomplete {
            ", but the analysis is incomplete"
        } else {
            ""
        },
        reasons.join(", ")
    );
    let _ = writeln!(out, "{}", output::wrapped(&sentence));
}

/// Renders the hops below a node.
///
/// # Why branches are labelled
///
/// A node with two outgoing edges is not a chain, and printing its two
/// successors one after another would read as one — `A → B → C` when the graph
/// says `A → B` and `A → C`. That misreading is the whole failure mode this
/// command exists to avoid, so a fork announces itself and its branches are
/// indented under it.
///
/// `pad` is the column the *node* on this level starts at; the edge that leads
/// to it is drawn two columns further in, so the arrow always sits under the
/// node it leaves.
fn render_steps(out: &mut String, analysis: &Analysis, steps: &[Step], pad: &str) {
    let branching = steps.len() > 1;

    for (index, step) in steps.iter().enumerate() {
        let inner = if branching {
            let _ = writeln!(out, "{pad}├─ branch {} of {}", index + 1, steps.len());
            format!("{pad}   ")
        } else {
            pad.to_owned()
        };

        // The relationship, with the four attributes that make it checkable.
        let _ = writeln!(out, "{inner}  │");
        let _ = writeln!(
            out,
            "{inner}  ↓ {}   confidence {:.2}   provenance {}",
            label_edge_kind(step.edge.kind).to_uppercase(),
            step.edge.confidence,
            label_provenance(step.edge.provenance)
        );
        let _ = writeln!(out, "{inner}  │   evidence   {}", step.edge.evidence);
        let _ = writeln!(
            out,
            "{inner}  │   observed   {}:{}",
            step.edge.file, step.edge.line
        );
        let _ = writeln!(out, "{inner}  │");
        let _ = writeln!(out, "{inner}{}", render_node(&step.to));

        if let Some(stop) = step.stop {
            // A chain that ends at a table has arrived, not stalled.
            if !(stop == StepStop::Graph(Stop::ChainEnd) && matches!(step.to.kind, NodeKind::Table))
            {
                let why = why_it_ends(analysis, stop, &step.to);
                let _ = writeln!(out, "{inner}  ⊘ {why}");
            }
            render_refusals(out, &step.refusals, &format!("{inner}  "));
        }

        render_steps(out, analysis, &step.next, &inner);
    }
}

/// The sentence for a stop at `node`. A walk that ends at a model says that the
/// name of its table is what is missing (#329), which `match --json` lists as
/// the model's `table_evidence`.
fn why_it_ends(analysis: &Analysis, stop: StepStop, node: &JsonNode) -> String {
    let model = analysis.orm.models.get(&node.name).filter(|model| {
        node.kind == NodeKind::Class
            && node.file.as_ref() == Some(&model.file)
            && stop == StepStop::Graph(Stop::ChainEnd)
    });
    match model.map(|model| &model.table) {
        Some(cartograph_resolver::TableName::Unresolved { reason }) => {
            format!("chain ends here — this is an ORM model whose table is not known: {reason}")
        }
        _ => stop.describe().to_owned(),
    }
}

/// Whether the walk, or any branch of it, stopped because `--exclude-tests`
/// left out where it would have gone.
fn stopped_by_exclusion(stop: Option<StepStop>, steps: &[Step]) -> bool {
    stop == Some(StepStop::ExcludedTests)
        || steps
            .iter()
            .any(|step| stopped_by_exclusion(step.stop, &step.next))
}

fn render_refusals(out: &mut String, refusals: &[Refusal], pad: &str) {
    if refusals.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "{pad}refused in the same file (not necessarily from this symbol):"
    );
    for refusal in refusals {
        let reason = refusal
            .reason
            .as_ref()
            .map(|r| format!(" — {r}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{pad}  {}:{}  {}  [{}{}]",
            refusal.file, refusal.line, refusal.observation, refusal.status, reason
        );
    }
}

fn render_node(node: &JsonNode) -> String {
    match (&node.file, node.line) {
        (Some(file), Some(line)) => format!(
            "{}  ({})  {file}:{line}",
            node.name,
            label_node_kind(node.kind)
        ),
        _ => format!("{}  ({})", node.name, label_node_kind(node.kind)),
    }
}

fn label_node_kind(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Repository => "repository",
        NodeKind::Package => "package",
        NodeKind::Directory => "directory",
        NodeKind::File => "file",
        NodeKind::Module => "module",
        NodeKind::Class => "class",
        NodeKind::Function => "function",
        NodeKind::Method => "method",
        NodeKind::Variable => "variable",
        NodeKind::Route => "route",
        NodeKind::Table => "table",
        NodeKind::Column => "column",
        NodeKind::ExternalService => "external service",
        NodeKind::EnvVar => "env var",
        _ => "node",
    }
}

fn label_edge_kind(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Import => "import",
        EdgeKind::Call => "call",
        EdgeKind::Inherits => "inherits",
        EdgeKind::Implements => "implements",
        EdgeKind::References => "references",
        EdgeKind::HttpCall => "http-call",
        EdgeKind::OrmAccess => "orm-access",
        EdgeKind::Queries => "queries",
        _ => "edge",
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

#[cfg(test)]
mod tests {
    use super::*;

    // Path-hint matching, the traversal and the serialised stop slugs are
    // tested in `cartograph_graph::trace`, which now owns them.

    #[test]
    fn every_stop_reason_explains_itself() {
        for stop in [Stop::ChainEnd, Stop::MaxDepth, Stop::Cycle] {
            assert!(!describe_stop(stop).is_empty());
        }
        assert!(describe_stop(Stop::MaxDepth).contains("may continue"));
    }

    /// The flag's default and the traversal's default are the same number.
    #[test]
    fn the_depth_default_is_the_graph_layer_default() {
        assert_eq!(DEFAULT_MAX_DEPTH, trace::DEFAULT_MAX_DEPTH);
    }

    fn step(edge: EdgeKind, to: NodeKind, next: Vec<Step>) -> Step {
        Step {
            edge: Box::new(JsonEdge {
                id: 0,
                source: 0,
                target: 0,
                kind: edge,
                confidence: 0.8,
                provenance: Provenance::RouteMatcher,
                evidence: String::new(),
                file: "f".to_owned(),
                line: 1,
                prefix_defaults: Vec::new(),
            }),
            to: JsonNode {
                id: 0,
                kind: to,
                name: "n".to_owned(),
                file: None,
                line: None,
            },
            next,
            stop: None,
            refusals: Vec::new(),
        }
    }

    /// T-001: the HTTP claim needs an `HttpCall` edge on the path to the table.
    #[test]
    fn a_table_reached_without_an_http_edge_is_not_a_boundary_crossing() {
        // class -> table
        let model_only = vec![step(EdgeKind::Queries, NodeKind::Table, Vec::new())];
        assert!(reaches_table(&model_only));
        assert!(!reaches_table_through_http(&model_only, false));

        // handler -> class -> table
        let handler = vec![step(EdgeKind::OrmAccess, NodeKind::Class, model_only)];
        assert!(reaches_table(&handler));
        assert!(!reaches_table_through_http(&handler, false));
    }

    #[test]
    fn a_table_reached_through_an_http_edge_is_a_boundary_crossing() {
        let chain = vec![step(
            EdgeKind::HttpCall,
            NodeKind::Function,
            vec![step(
                EdgeKind::OrmAccess,
                NodeKind::Class,
                vec![step(EdgeKind::Queries, NodeKind::Table, Vec::new())],
            )],
        )];
        assert!(reaches_table_through_http(&chain, false));

        // A wrapper call before the request changes nothing.
        let wrapped = vec![step(EdgeKind::Call, NodeKind::Function, chain)];
        assert!(reaches_table_through_http(&wrapped, false));
    }

    #[test]
    fn an_http_edge_on_one_branch_does_not_vouch_for_a_table_on_another() {
        let forked = vec![
            // branch 1: a request whose handler touches no model
            step(EdgeKind::HttpCall, NodeKind::Function, Vec::new()),
            // branch 2: a direct model access
            step(
                EdgeKind::OrmAccess,
                NodeKind::Class,
                vec![step(EdgeKind::Queries, NodeKind::Table, Vec::new())],
            ),
        ];
        assert!(reaches_table(&forked));
        assert!(!reaches_table_through_http(&forked, false));
    }

    #[test]
    fn an_http_edge_with_no_table_behind_it_reaches_nothing() {
        let request_only = vec![step(EdgeKind::HttpCall, NodeKind::Function, Vec::new())];
        assert!(!reaches_table(&request_only));
        assert!(!reaches_table_through_http(&request_only, false));
    }

    #[test]
    fn every_node_kind_has_a_label() {
        for kind in [
            NodeKind::Repository,
            NodeKind::Package,
            NodeKind::Directory,
            NodeKind::File,
            NodeKind::Module,
            NodeKind::Class,
            NodeKind::Function,
            NodeKind::Method,
            NodeKind::Variable,
            NodeKind::Route,
            NodeKind::Table,
            NodeKind::Column,
            NodeKind::ExternalService,
            NodeKind::EnvVar,
        ] {
            assert_ne!(label_node_kind(kind), "node", "{kind:?} has no label");
        }
    }
}
