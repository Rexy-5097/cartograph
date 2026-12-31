//! `cartograph blast` — what depends on one artefact.
//!
//! # This file is an adapter
//!
//! Every semantic decision belongs to
//! [`cartograph_graph::blast::blast_radius`]: which edges count as
//! dependencies, how confidence propagates, how ties break, what order results
//! come back in. There is no traversal here, no edge filtering, and no
//! arithmetic on confidence. If any of those appear in this file, the core has
//! stopped being the oracle and two implementations can disagree.
//!
//! What this file does own is presentation: resolving a symbol a person typed
//! into a node, and rendering the result as text or JSON.
//!
//! # Symbol, never handle
//!
//! The target is named the way `trace` names it — a bare symbol, or
//! `file:name` or `kind:name` to disambiguate — and symbol resolution is
//! *shared with* `trace` rather than reimplemented, so the two commands cannot
//! drift about what a name means.
//!
//! `NodeId` is deliberately not a command-line input. It is graph-local and
//! restarts every analysis (ADR-0011), so accepting one would invite callers
//! to persist it and make the CLI quietly depend on a cross-run identity that
//! does not exist (ADR-0014).
//!
//! # Three outcomes that are easy to conflate
//!
//! - the symbol names nothing → [`ExitCode::NotFound`];
//! - the symbol names several things → [`ExitCode::Ambiguous`], listing them,
//!   choosing none;
//! - the symbol names one thing that no relationship reaches → **success with
//!   an empty result**. Reporting it as a failure would make a correct result
//!   look like an error. It is worded as what was found, not as "nothing
//!   depends on this": a use in a form no extractor reads leaves neither a
//!   relationship nor a refusal (#299).

use std::collections::BTreeMap;

use cartograph_core::{Node, NodeId, NodeKind, PrefixDefault};
use cartograph_graph::blast::{BlastRadius, blast_radius};
use cartograph_pipeline::error::{CliError, ErrorCode, ExitCode};
use cartograph_pipeline::pipeline::{self, Analysis};
use cartograph_pipeline::refused::Refused;
use cartograph_pipeline::table_names::{self, NamedBy};
use serde::Serialize;

use crate::json::{self, Envelope, JsonNode, Summary};
use crate::{output, trace_cmd};

/// One artefact in the blast radius.
#[derive(Debug, Clone, Serialize)]
pub struct ReachedJson {
    /// The dependent artefact.
    pub node: JsonNode,
    /// Hops from this artefact to the target along the reported route.
    pub depth: u32,
    /// Confidence of the best-supported route, per ADR-0018.
    ///
    /// The minimum along that route, maximised over routes. **Not a
    /// probability** — see `calibrated` on the result.
    pub confidence: f32,
    /// The edge this artefact reaches the target through, by id.
    ///
    /// An id rather than a copy: the envelope's `edges` array already carries
    /// that edge's kind, confidence, provenance, evidence and location, and
    /// duplicating them here would be two records of one fact that can drift.
    pub via: u64,
    /// Whether the reported route goes over an edge that rests on a default,
    /// which a deployment may change. That edge's `prefix_defaults` say which.
    /// Present, as `true`, only then. Added in 1.8 (#328).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rests_on_default: bool,
}

/// What depends on the target.
#[derive(Debug, Clone, Serialize)]
pub struct BlastJson {
    /// The artefact the query was about. Never appears in `reached`.
    pub target: JsonNode,
    /// The dependents, in the core's deterministic semantic order.
    pub reached: Vec<ReachedJson>,
    /// Always `false`: confidence is an uncalibrated prior (M08), not a
    /// likelihood. Carried as data so a consumer cannot miss it. Read from
    /// [`cartograph_core::confidence::CALIBRATED`], the one source (D8).
    pub calibrated: bool,
    /// Always `"representative"`.
    ///
    /// **One route is reported per artefact — the best-supported one — not
    /// every route that exists.** Stated in the payload because a consumer
    /// reading only JSON would otherwise be entitled to assume the paths are
    /// exhaustive.
    pub routes: &'static str,
    /// Whether something under the path was not read, so a dependent may be
    /// missing from `reached`. Each path is in the envelope's `diagnostics`.
    /// Present, as `true`, only then. Added in 1.5 (#256).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
    /// Requests that were refused and may reach the target, or something in
    /// `reached`: each may add a dependent that is not there. Present only
    /// when there is one. Added in 1.7 (#317).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refused>,
    /// The models that name the target, when it is a table and two or more do:
    /// they may be different tables of one name. Also when the only one was
    /// refused, so that what uses it is not in `reached`. Present only then.
    /// Added in 1.7 (#327).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub named_by: Vec<NamedBy>,
}

/// Runs a blast query.
///
/// # Errors
///
/// [`ErrorCode::SymbolNotFound`] when nothing carries the name and
/// [`ErrorCode::AmbiguousSymbol`] when several things do — both delegated to
/// the resolver `trace` uses. Analysis failures propagate from the pipeline.
pub fn run(
    path: &std::path::Path,
    symbol: &str,
    as_json: bool,
    strict: bool,
    tests: crate::Tests,
) -> Result<(String, ExitCode), CliError> {
    // `--exclude-tests` filters the graph before the query, so a test file is
    // neither a dependent nor a step on a dependent's route.
    let analysis = tests.analyse(path, pipeline::Options { quiet: as_json })?;
    let target = trace_cmd::resolve_symbol(&analysis, symbol, "blast")?;

    // The one call that matters. Everything below is presentation.
    let radius = blast_radius(&analysis.graph, target);
    let refused = analysis.refused_into(target, &radius);
    let named_by = analysis.named_by(target);

    let complaint = crate::partial_error(strict, &analysis.unread());
    let text = if as_json {
        let result = payload(&analysis, target, &radius, refused, named_by);
        render_json(&analysis, &result, complaint.as_ref())?
    } else {
        {
            let mut text = render_text(&analysis, symbol, target, &radius, &refused, &named_by);
            text.push_str(&render_refused(&refused));
            trace_cmd::with_notes(text, &analysis)
        }
    };

    // An empty radius is a successful query. See the module documentation.
    Ok((text, crate::analysis_exit(complaint.as_ref(), as_json)))
}

/// Shapes the core result for the wire, adding nothing to it.
fn payload(
    analysis: &Analysis,
    target: NodeId,
    radius: &BlastRadius,
    refused: Vec<Refused>,
    named_by: Vec<NamedBy>,
) -> BlastJson {
    let defaults = radius.prefix_defaults(&analysis.graph);
    BlastJson {
        target: trace_cmd::node_json(&analysis.graph, target),
        reached: radius
            .reached
            .iter()
            .map(|entry| ReachedJson {
                node: trace_cmd::node_json(&analysis.graph, entry.node),
                depth: entry.depth,
                // Copied, never recomputed or rounded.
                confidence: entry.confidence,
                via: entry.via.as_u64(),
                rests_on_default: defaults.contains_key(&entry.node),
            })
            .collect(),
        calibrated: cartograph_core::confidence::CALIBRATED,
        routes: "representative",
        incomplete: analysis.is_partial(),
        refused,
        named_by,
    }
}

fn render_json(
    analysis: &Analysis,
    result: &BlastJson,
    complaint: Option<&CliError>,
) -> Result<String, CliError> {
    let otherwise = if result.incomplete {
        json::SCHEMA_VERSION_INCOMPLETE
    } else {
        json::schema_version(analysis.test_exclusion.as_ref())
    };
    let schema_version = if result.refused.is_empty() && result.named_by.is_empty() {
        json::schema_version_with_gaps(analysis, otherwise)
    } else {
        json::schema_version_with_defaults(analysis, json::SCHEMA_VERSION_HELD_BACK)
    };
    let envelope = Envelope {
        schema_version,
        command: "blast",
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
            "the blast radius could not be serialised as JSON",
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;
    text.push('\n');
    Ok(text)
}

/// The human form.
///
/// Ordered by the core, not re-sorted here: a reader comparing the text and
/// the JSON must see the same sequence.
fn render_text(
    analysis: &Analysis,
    query: &str,
    target: NodeId,
    radius: &BlastRadius,
    refused: &[Refused],
    named_by: &[NamedBy],
) -> String {
    use std::fmt::Write as _;

    let graph = &analysis.graph;
    let mut out = String::new();
    let described = graph.node(target).map_or_else(
        || query.to_owned(),
        |node| {
            let location = node
                .location()
                .map_or_else(String::new, |l| format!(" {}:{}", l.file(), l.line()));
            format!("{:?} {}{}", node.kind(), node.name(), location)
        },
    );

    let _ = writeln!(out, "blast radius of {described}");

    if radius.is_empty() && analysis.is_partial() {
        // Not an answer: a dependent may be in what was not read.
        let _ = writeln!(
            out,
            "\n  no dependent was found, but the analysis is incomplete"
        );
        let _ = writeln!(out, "\n  one may be in what was not read, named below.");
        return out;
    }
    if radius.is_empty() && !refused.is_empty() {
        let _ = writeln!(out, "\n  no dependent was proved, but it may be in use");
        return out;
    }
    if radius.is_empty() {
        let _ = writeln!(out, "\n  no dependent was found");
        let _ = writeln!(
            out,
            "\n  no relationship in this analysis reaches it. That does not prove it is\n  \
             unused: a use written in a form Cartograph does not read is neither shown\n  \
             nor counted as refused. See \"What an empty result means\" in\n  \
             docs/development/cli.md."
        );
        if let Some(refused) = analysis.refused_elsewhere(target) {
            let _ = writeln!(out, "\n  {refused}:\n  `cartograph match` lists them.");
        }
        return out;
    }

    let _ = writeln!(
        out,
        "\n  {} artefact{} depend{} on it, up to {} hop{} away",
        radius.len(),
        if radius.len() == 1 { "" } else { "s" },
        if radius.len() == 1 { "s" } else { "" },
        radius.max_depth(),
        if radius.max_depth() == 1 { "" } else { "s" }
    );
    if let Some(node) = graph.node(target).filter(|_| !named_by.is_empty()) {
        out.push_str(&render_named_by(node.name(), named_by));
    }
    let _ = writeln!(
        out,
        "\n  {:>5}  {:>5}  {:<10} {:<34} reached through",
        "depth", "conf", "kind", "artefact"
    );

    let defaults = radius.prefix_defaults(graph);
    for entry in &radius.reached {
        let node = graph.node(entry.node);
        let (kind, name) = node.map_or_else(
            || ("?".to_owned(), "<unknown>".to_owned()),
            |n| (format!("{:?}", n.kind()), shortened(n, 34)),
        );
        let via = graph.edge(entry.via).map_or_else(
            || "-".to_owned(),
            |e| {
                format!(
                    "{:?} {}:{}",
                    e.kind(),
                    e.location().file(),
                    e.location().line()
                )
            },
        );
        let _ = writeln!(
            out,
            "  {:>5}  {:>5.3}  {:<10} {:<34} {via}{}",
            entry.depth,
            entry.confidence,
            kind,
            name,
            if defaults.contains_key(&entry.node) {
                "  (default)"
            } else {
                ""
            }
        );
    }
    out.push_str(&render_defaults(&defaults));

    // Both caveats are stated because both are ways a reader could over-read
    // this table.
    let _ = writeln!(
        out,
        "\n  confidence is an uncalibrated prior, not a probability, and is the\n  \
         weakest step of the route shown"
    );
    let _ = writeln!(
        out,
        "  one representative route is shown per artefact; others may exist"
    );
    out
}

/// The defaults that the rows marked `(default)` rest on, each once (#328).
fn render_defaults(defaults: &BTreeMap<NodeId, Vec<&PrefixDefault>>) -> String {
    use std::fmt::Write as _;

    let mut named: Vec<String> = defaults
        .values()
        .flatten()
        .map(|default| default.short())
        .collect();
    named.sort_unstable();
    named.dedup();
    let mut out = String::new();
    if !named.is_empty() {
        let _ = writeln!(
            out,
            "\n  (default): reached only while a deployment keeps the default of"
        );
        for default in named {
            let _ = writeln!(out, "    {default}");
        }
    }
    out
}

/// Which models name the target table (#327).
fn render_named_by(table: &str, named_by: &[NamedBy]) -> String {
    let mut said = table_names::describe(table, named_by);
    // The name of a refused model is not in the graph.
    if let Some(one) = table_names::one_to_ask(named_by) {
        said.push_str(" To ask about one of them, name its model: `cartograph blast ");
        said.push_str(&one.model);
        said.push_str("`.");
    }
    format!("\n  {}\n", output::wrapped(&said).replace('\n', "\n  "))
}

/// The refused requests that may add a dependent (#317), empty when there is
/// none.
fn render_refused(refused: &[Refused]) -> String {
    use std::fmt::Write as _;

    const SHOWN: usize = 5;
    let mut out = String::new();
    if refused.is_empty() {
        return out;
    }
    let one = refused.len() == 1;
    let _ = writeln!(
        out,
        "\n  {} request{} refused, and may reach {}:",
        refused.len(),
        if one { " was" } else { "s were" },
        several(refused)
    );
    for request in refused.iter().take(SHOWN) {
        let _ = writeln!(out, "    {}", request.describe());
    }
    if refused.len() > SHOWN {
        let _ = writeln!(out, "    and {} more", refused.len() - SHOWN);
    }
    let _ = writeln!(out, "  `cartograph match` says why each was refused.");
    out
}

/// The handlers refused requests may reach: `list_orders`, or `list_orders,
/// get_order and 3 more`.
fn several(refused: &[Refused]) -> String {
    const SHOWN: usize = 3;
    let mut names: Vec<&str> = Vec::new();
    for name in refused.iter().flat_map(|request| &request.may_reach) {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    match names.as_slice() {
        [only] => (*only).to_owned(),
        [first @ .., last] if names.len() <= SHOWN => format!("{} or {last}", first.join(", ")),
        _ => format!(
            "{} or {} more",
            names[..SHOWN].join(", "),
            names.len() - SHOWN
        ),
    }
}

/// Trims a name to fit the column without pretending it was shorter. Of
/// `CustomerRepository.create` it is the end that says which method it is.
fn shortened(node: &Node, width: usize) -> String {
    let name = node.name();
    let length = name.chars().count();
    if length <= width {
        return name.to_owned();
    }
    let kept = width.saturating_sub(1);
    if matches!(node.kind(), NodeKind::Function | NodeKind::Class) && name.contains('.') {
        let end: String = name.chars().skip(length - kept).collect();
        return format!("…{end}");
    }
    let start: String = name.chars().take(kept).collect();
    format!("{start}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_method_name_keeps_its_end_and_any_other_its_start() {
        let shown = |kind, name: &str| {
            let node = Node::new(NodeId::from_raw(0), kind, name, None).expect("a node");
            shortened(&node, 12)
        };
        assert_eq!(shown(NodeKind::Function, "Repo.create"), "Repo.create");
        assert_eq!(
            shown(NodeKind::Function, "OrderRepository.create"),
            "…tory.create"
        );
        assert_eq!(
            shown(NodeKind::Function, "create_all_the_orders"),
            "create_all_…"
        );
        assert_eq!(shown(NodeKind::File, "web/orders/api.ts"), "web/orders/…");
    }
}
