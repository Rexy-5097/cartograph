//! `cartograph symbols`: the names `trace` and `blast` accept (#305).
//!
//! Both need the exact name of a symbol in the graph, and the summary prints
//! counts. This command prints the names, by kind, each written as the query
//! that selects it: `Order` when one symbol has the name, and
//! `shop/models.py:Order` or `table:Order` when several do. Which query that
//! is belongs to [`cartograph_graph::trace::Selectors`], beside the lookup
//! that will read it.
//!
//! It lists the graph, not the source. A declared symbol that no relationship
//! touches cannot be traced, so it is not here.

use std::fmt::Write as _;

use cartograph_core::identity::{NODE_KINDS, kind_token};
use cartograph_core::{Node, NodeKind};
use cartograph_graph::trace::Selectors;
use serde::Serialize;

use crate::error::{CliError, ErrorCode, ExitCode};
use crate::json::{self, Envelope, JsonNode, Summary};
use crate::pipeline::{self, Analysis};
use crate::trace_cmd;

/// The command's name in documents and error envelopes.
pub const COMMAND: &str = "symbols";

/// The widest a name column gets before its location follows unaligned.
const MAX_COLUMN: usize = 48;

/// One symbol of the graph.
#[derive(Debug, Serialize)]
struct Symbol {
    /// The node, as in the envelope's `nodes`.
    #[serde(flatten)]
    node: JsonNode,
    /// The query that selects it. Absent when no form of query does.
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
}

/// The `result` section of a `symbols` document.
#[derive(Debug, Serialize)]
struct SymbolsResult {
    /// The kind asked for, when one was.
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    /// The symbols, by kind, name, file and line.
    symbols: Vec<Symbol>,
}

/// Lists the symbols in the graph built from `path`, or those of one kind.
///
/// # Errors
///
/// Whatever the pipeline could not do; see [`pipeline::run`].
pub fn run(
    path: &std::path::Path,
    kind: Option<NodeKind>,
    as_json: bool,
    strict: bool,
    tests: crate::Tests,
) -> Result<(String, ExitCode), CliError> {
    let analysis = tests.analyse(path, pipeline::Options { quiet: as_json })?;
    let result = SymbolsResult {
        kind: kind.map(kind_token),
        symbols: list(&analysis, kind),
    };

    let complaint = crate::partial_error(strict, &analysis.unread());
    let text = if as_json {
        render_json(&analysis, &result, complaint.as_ref())?
    } else {
        trace_cmd::with_notes(
            render_text(&result, analysis.test_exclusion.is_some()),
            &analysis,
        )
    };
    Ok((text, crate::analysis_exit(complaint.as_ref(), as_json)))
}

fn list(analysis: &Analysis, kind: Option<NodeKind>) -> Vec<Symbol> {
    let selectors = Selectors::of(&analysis.graph);
    let mut nodes: Vec<&Node> = analysis
        .graph
        .nodes()
        .filter(|node| kind.is_none_or(|kind| node.kind() == kind))
        .collect();
    nodes.sort_by_cached_key(|node| {
        (
            NODE_KINDS.iter().position(|kind| *kind == node.kind()),
            node.name().to_owned(),
            node.location()
                .map(|location| (location.file().to_owned(), location.line())),
            node.id().as_u64(),
        )
    });
    nodes
        .into_iter()
        .map(|node| Symbol {
            node: trace_cmd::node_json(&analysis.graph, node.id()),
            query: selectors.query(node),
        })
        .collect()
}

fn render_json(
    analysis: &Analysis,
    result: &SymbolsResult,
    complaint: Option<&CliError>,
) -> Result<String, CliError> {
    let envelope = Envelope {
        schema_version: json::schema_version_with_gaps(analysis, json::SCHEMA_VERSION_GAPS),
        command: COMMAND,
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
            "the symbols could not be serialised as JSON",
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;
    text.push('\n');
    Ok(text)
}

fn render_text(result: &SymbolsResult, tests_excluded: bool) -> String {
    let mut out = String::new();
    if result.symbols.is_empty() {
        match result.kind {
            Some(kind) => {
                let _ = writeln!(out, "No {kind} is in the graph.");
            }
            // What was left out is counted in the note that follows.
            None if tests_excluded => {
                out.push_str("No symbol is in the graph without what test paths assert.\n");
            }
            None => out.push_str(
                "No symbol is in the graph: Cartograph proved no relationship in what it read.\n",
            ),
        }
        return out;
    }

    for of_one_kind in result.symbols.chunk_by(|a, b| a.node.kind == b.node.kind) {
        let kind = kind_token(of_one_kind[0].node.kind);
        let _ = writeln!(out, "{} ({})", kind.to_uppercase(), of_one_kind.len());
        let width = of_one_kind
            .iter()
            .map(|symbol| shown(symbol).chars().count())
            .filter(|width| *width <= MAX_COLUMN)
            .max()
            .unwrap_or(0);
        for symbol in of_one_kind {
            let mut line = format!("  {:<width$}", shown(symbol));
            if let (Some(file), Some(at)) = (&symbol.node.file, symbol.node.line) {
                let _ = write!(line, "  {file}:{at}");
            }
            if symbol.query.is_none() {
                line.push_str("  (no query selects only this one)");
            }
            let _ = writeln!(out, "{}", line.trim_end());
        }
        out.push('\n');
    }

    let count = result.symbols.len();
    let _ = writeln!(
        out,
        "{count} symbol{} in the graph. `cartograph trace <symbol>` follows what one uses, and\n\
         `cartograph blast <symbol>` lists what depends on it. A symbol no relationship\n\
         touches is not listed.",
        if count == 1 { "" } else { "s" }
    );
    out
}

/// What to type to select a symbol, or its name when nothing does.
fn shown(symbol: &Symbol) -> &str {
    symbol.query.as_deref().unwrap_or(&symbol.node.name)
}

/// Two names worth trying first, each as the query that selects it: one to
/// follow with `trace` and one to ask `blast` about.
#[derive(Debug, Default)]
pub struct Examples {
    /// The source of an HTTP call, else of any relationship.
    pub trace: Option<String>,
    /// A table, else whatever a relationship reaches.
    pub blast: Option<String>,
}

/// The [`Examples`] of one graph. The same graph always gives the same two.
///
/// Only a name a shell passes on unchanged is offered, because it is printed
/// inside a command to copy.
pub fn examples(analysis: &Analysis) -> Examples {
    use cartograph_core::EdgeKind;

    let graph = &analysis.graph;
    let selectors = Selectors::of(graph);
    let query = |id| {
        graph
            .node(id)
            .and_then(|node| selectors.query(node))
            .filter(|query| survives_a_shell(query))
    };
    let mut edges: Vec<_> = graph.edges().collect();
    edges.sort_by_key(|edge| {
        (
            edge.location().file(),
            edge.location().line(),
            edge.id().as_u64(),
        )
    });

    let first = |kind: Option<EdgeKind>,
                 end: fn(&cartograph_core::Edge) -> cartograph_core::NodeId| {
        edges
            .iter()
            .filter(|edge| kind.is_none_or(|kind| edge.kind() == kind))
            .find_map(|edge| query(end(edge)))
    };
    Examples {
        trace: first(Some(EdgeKind::HttpCall), cartograph_core::Edge::source)
            .or_else(|| first(None, cartograph_core::Edge::source)),
        blast: first(Some(EdgeKind::Queries), cartograph_core::Edge::target)
            .or_else(|| first(None, cartograph_core::Edge::target)),
    }
}

/// Whether every common shell passes `word` on as it is.
fn survives_a_shell(word: &str) -> bool {
    !word.starts_with('-')
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':'))
}

/// The analysed path as a command's argument: as it was typed, or `<path>`
/// when it cannot be repeated. An absolute path is not, because output never
/// names the machine it was made on.
pub fn path_argument(analysis: &Analysis) -> &str {
    let requested = analysis.repository.requested.as_str();
    if !requested.is_empty() && survives_a_shell(requested) {
        requested
    } else {
        "<path>"
    }
}
