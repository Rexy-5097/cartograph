//! The machine-readable output contract.
//!
//! # Why this is versioned
//!
//! `--json` is the integration boundary. Anything that consumes a Cartograph
//! graph without parsing terminal prose — an editor plugin, CI, a future
//! desktop client — reads this shape, and those consumers cannot be updated in
//! lockstep with the analyser. So the contract carries [`SCHEMA_VERSION`], and
//! changing a field's meaning means changing that number. Every `--json`
//! document carries it except `version`, which describes the binary rather
//! than an analysis and is serialised bare by `crate::version` (#208).
//!
//! # Why the edge shape is what it is
//!
//! `A -> B` is not a serialisable edge in this project. Every edge here
//! carries the four attributes the domain model requires — confidence,
//! provenance, evidence, location — because an edge that cannot explain itself
//! is not a fact, and a consumer that receives only the endpoints has been
//! given a claim without the case for it.
//!
//! Node and edge *identity* is exposed as `id`, and `source`/`target` are
//! those ids. That is deliberate: two edges naming the same handler are part
//! of one chain only if they share a node id, and no name-based encoding can
//! express that (ADR-0011).
//!
//! # Versions
//!
//! **1.0** — the shape M09 published. **1.1** — M12 adds the `blast` command,
//! whose payload occupies the same `result` slot `trace` already used. The
//! change is purely additive: `result` became a `oneOf` discriminated by
//! `command`, and the `trace` branch is byte-identical to 1.0, so a consumer
//! written against 1.0 keeps validating every `trace` document unchanged.
//! **1.2** — M13 adds the `diff` command and its `result` branch. **1.3** —
//! `repository` gains `skipped_directories`: the directories named `build`,
//! `dist`, `coverage` or `target` that discovery did not read, under the
//! rule [`crate::discovery::SKIP_RULE`] states (issue #123), and
//! `read_build_named_directories`, the ones it read because they hold source.
//! The `diff` result carries the skipped list for both of its trees. Only a
//! document that describes a repository carries `repository`; an error
//! document carries neither list. Additive: every 1.2 field is unchanged, and
//! a 1.2 consumer can ignore the new ones. **1.4** — `--exclude-tests` (#164)
//! adds `summary.excluded_tests`, what the filter left out, and the `diff`
//! result's `excluded_tests` for both trees. Only a document produced with
//! the flag carries them, and only such a document declares 1.4: every
//! document produced without it is byte-for-byte what it was, 1.3 included,
//! because `match`'s is the frozen input to the M07 benchmark. **1.5** — three
//! additive changes. A `trace` result says when it was cut short by something
//! other than the graph: `truncated` and `max_paths` when `--max-paths` stopped
//! the walk (#197), and the `stop` value `excluded-tests` where `--exclude-tests`
//! did (#206). The `diff` result gains `parsing`, each tree's failed-file count
//! and diagnostics (issue #179): the envelope's are the after tree's, so the
//! before tree's parse failures were reported nowhere. The `trace`, `blast` and
//! `diff` results gain `incomplete`, present only when something under the path
//! was not read (#256, #270). Only a document carrying one of these declares
//! 1.5; 1.5 keeps 1.4's optional `excluded_tests`. **1.6** — a `summary`,
//! `trace` or `blast` document says what the analysis passed over:
//! `summary.unsupported_files`, the source files in a language Cartograph does
//! not read (#303), and `summary.orm_ambiguous`, the model names two classes
//! share (#302). Each is present only when there is one, and only a document
//! carrying one declares 1.6. The `symbols` command (#305) and its `result`
//! branch are new in it, so its documents always do. **1.7** — a document says
//! what was held back from the graph: `result.refused` of a `blast`, requests
//! that may reach the target (#317); `unproved` on an entry of a `diff`'s
//! `removed` (#322); `summary.unread_routers` (#320). Only a document carrying
//! one of them declares 1.7. **1.8** — an edge says which defaults its route's
//! path rests on, `prefix_defaults`, and so does an entry of a `diff`; a
//! `summary` counts such edges, `default_prefix_edges`; a dependent in a `blast`
//! says that its route goes over one, `rests_on_default` (#328). Only a document
//! carrying one of them declares 1.8, a `match` document included.
//!
//! # Compatibility
//!
//! The `parse`, `normalize` and `match` payload bodies predate this module and
//! are consumed by the frozen M07/M08 benchmark harness. This module supplies
//! exactly the node and edge shape those payloads already used, so adding the
//! envelope around them is additive: existing readers keep working.

use cartograph_core::{EdgeKind, NodeKind, PrefixDefault, Provenance};
use cartograph_graph::ArchitectureGraph;
use serde::Serialize;

use crate::error::CliError;
use crate::pipeline::{Analysis, FileDiagnostic, Languages, Repository, Totals};
use cartograph_pipeline::exclude_tests::TestExclusion;
use cartograph_pipeline::unsupported::UnsupportedFiles;

/// The version of this output contract.
///
/// Bump the minor part for additive changes, the major part for anything a
/// consumer could be broken by. Documented in `docs/architecture/json-schema.md`.
pub const SCHEMA_VERSION: &str = "1.3";

/// The version a document produced with `--exclude-tests` declares.
///
/// One minor above [`SCHEMA_VERSION`], because such a document carries fields
/// 1.3 does not define, and a document without them is still exactly 1.3.
pub const SCHEMA_VERSION_EXCLUDING_TESTS: &str = "1.4";

/// The version a `diff` document carrying `result.parsing` declares.
///
/// One minor above [`SCHEMA_VERSION_EXCLUDING_TESTS`], whose optional fields
/// it keeps, because such a document carries a field 1.4 does not define.
pub const SCHEMA_VERSION_DIFF_PARSING: &str = "1.5";

/// The version a `trace` document declares when its walk was cut short by
/// something other than the graph: `--max-paths` (#197) or `--exclude-tests`
/// (#206).
///
/// One minor above [`SCHEMA_VERSION_EXCLUDING_TESTS`]: a 1.4 consumer reading
/// `stop` knows only `chain-end`, `max-depth` and `cycle`, and must not be
/// told `chain-end` where the walk stopped looking. A trace that neither cut
/// reached is unchanged and still declares 1.3 or 1.4.
pub const SCHEMA_VERSION_TRACE_CUT: &str = "1.5";

/// The version a `trace` or `blast` document declares when its result carries
/// `incomplete` (#256).
pub const SCHEMA_VERSION_INCOMPLETE: &str = "1.5";

/// The version a document declares when its summary carries a gap, see
/// [`Summary::with_gaps`], and every `symbols` document.
///
/// One minor above 1.5, whose optional fields it keeps.
pub const SCHEMA_VERSION_GAPS: &str = "1.6";

/// The version a document declares when it says what was held back: refused
/// requests that may reach the target of a `blast` (#317), registrations on a
/// router that is not read (#320), and a removed relationship the later tree
/// may still have (#322). Also when a `blast` document says that several models,
/// or a refused one, name the target table (#327).
///
/// One minor above 1.6, whose optional fields it keeps.
pub const SCHEMA_VERSION_HELD_BACK: &str = "1.7";

/// The version a document declares when it says that a relationship rests on a
/// default of the code, which a deployment may change (#328).
///
/// One minor above 1.7, whose optional fields it keeps.
pub const SCHEMA_VERSION_DEFAULTS: &str = "1.8";

/// The version a document with the edges of `analysis` declares, where
/// `otherwise` is the one its other fields call for.
#[must_use]
pub fn schema_version_with_defaults(analysis: &Analysis, otherwise: &'static str) -> &'static str {
    if analysis.default_prefix_edges() > 0 {
        SCHEMA_VERSION_DEFAULTS
    } else {
        otherwise
    }
}

/// The version a document with [`Summary::with_gaps`] declares, where
/// `otherwise` is the one its other fields call for.
#[must_use]
pub fn schema_version_with_gaps(analysis: &Analysis, otherwise: &'static str) -> &'static str {
    let otherwise = if !analysis.unread_routers.is_empty() {
        SCHEMA_VERSION_HELD_BACK
    } else if analysis.unsupported.is_empty() && analysis.totals.orm_ambiguous == 0 {
        otherwise
    } else {
        SCHEMA_VERSION_GAPS
    };
    schema_version_with_defaults(analysis, otherwise)
}

/// The version a document declares, given whether its analysis left test code
/// out.
#[must_use]
pub const fn schema_version(exclusion: Option<&TestExclusion>) -> &'static str {
    if exclusion.is_some() {
        SCHEMA_VERSION_EXCLUDING_TESTS
    } else {
        SCHEMA_VERSION
    }
}

/// One graph node.
#[derive(Debug, Clone, Serialize)]
pub struct JsonNode {
    /// Stable within one run. Referenced by [`JsonEdge::source`] and
    /// [`JsonEdge::target`].
    pub id: u64,
    /// What kind of artefact this is.
    pub kind: NodeKind,
    /// The symbol, route, model or table name.
    pub name: String,
    /// Repository-relative path, when the node has a source location.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// One-based line, when the node has a source location.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// One graph edge, with the case for believing it.
#[derive(Debug, Clone, Serialize)]
pub struct JsonEdge {
    /// Stable within one run.
    pub id: u64,
    /// [`JsonNode::id`] of the origin.
    pub source: u64,
    /// [`JsonNode::id`] of the destination.
    pub target: u64,
    /// The relationship.
    pub kind: EdgeKind,
    /// The specification's prior for this evidence class. Uncalibrated — see
    /// `docs/benchmarks/m08-confidence-policy.md`.
    pub confidence: f32,
    /// Which analysis produced it.
    pub provenance: Provenance,
    /// A structural description of the observation. Never source text
    /// (RULE 015).
    pub evidence: String,
    /// Repository-relative path where the claim was observed.
    pub file: String,
    /// One-based line where the claim was observed.
    pub line: u32,
    /// The defaults the route's path rests on, which a deployment may change.
    /// Absent when the code proves the path. Added in 1.8 (#328).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prefix_defaults: Vec<PrefixDefault>,
}

/// Serialises every node, in id order.
///
/// Id order rather than discovery order so two runs over the same tree produce
/// byte-identical output, which is what makes a golden fixture and a benchmark
/// comparison meaningful.
pub fn nodes(graph: &ArchitectureGraph) -> Vec<JsonNode> {
    let mut nodes: Vec<JsonNode> = graph
        .nodes()
        .map(|n| JsonNode {
            id: n.id().as_u64(),
            kind: n.kind(),
            name: n.name().to_owned(),
            file: n.location().map(|l| l.file().to_owned()),
            line: n.location().map(cartograph_core::SourceLocation::line),
        })
        .collect();
    nodes.sort_by_key(|n| n.id);
    nodes
}

/// Serialises every edge, in id order.
pub fn edges(graph: &ArchitectureGraph) -> Vec<JsonEdge> {
    let mut edges: Vec<JsonEdge> = graph.edges().map(json_edge).collect();
    edges.sort_by_key(|e| e.id);
    edges
}

/// Serialises one edge.
pub fn json_edge(edge: &cartograph_core::Edge) -> JsonEdge {
    JsonEdge {
        id: edge.id().as_u64(),
        source: edge.source().as_u64(),
        target: edge.target().as_u64(),
        kind: edge.kind(),
        confidence: edge.confidence().get(),
        provenance: edge.provenance(),
        evidence: edge.evidence().as_str().to_owned(),
        file: edge.location().file().to_owned(),
        line: edge.location().line(),
        prefix_defaults: edge.prefix_defaults().to_vec(),
    }
}

/// The counts a machine consumer reads, in the vocabulary the summary uses.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    /// Files opened and parsed.
    pub files: usize,
    /// Declared symbols across every parsed file.
    pub symbols: usize,
    /// Route declarations observed in source.
    pub routes_observed: usize,
    /// Syntactically HTTP-looking call sites observed in source.
    pub http_observed: usize,
    /// ORM models discovered.
    pub orm_models: usize,
    /// ORM models that resolved to a table.
    pub tables_resolved: usize,
    /// Nodes in the produced graph.
    pub nodes: usize,
    /// Edges in the produced graph.
    pub edges: usize,
    /// Edges whose endpoints were extracted by different grammars.
    pub cross_language_edges: usize,
    /// Client observations that produced an `HttpCall` edge.
    pub http_call_edges: usize,
    /// `Call` edges into a function that issues a request.
    pub client_call_edges: usize,
    /// `OrmAccess` and `Queries` edges.
    pub orm_edges: usize,
    /// Observations with rival candidates, which produce no edge.
    pub ambiguous: usize,
    /// Observations with no candidate route at all.
    pub no_match: usize,
    /// Observations that could not be linked safely: not comparable, or the
    /// route they fit not known to be served there.
    pub unsupported: usize,
    /// Observations the resolver declined to turn into an edge, in total.
    pub refused: usize,
    /// Parse diagnostics across every file.
    pub diagnostics: usize,
    /// Files that could not be parsed at all.
    pub files_failed: usize,
    /// Wall-clock milliseconds for extraction, resolution and construction.
    pub duration_ms: u128,
    /// What `--exclude-tests` left out; every count above already excludes
    /// it. Absent unless the flag was given. Added in 1.4.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded_tests: Option<TestExclusion>,
    /// Model names claimed by more than one class, none of which is in the
    /// graph. Not part of `ambiguous`, which counts client calls. Absent when
    /// there is none. Added in 1.6.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orm_ambiguous: Option<usize>,
    /// Source files in a language Cartograph does not read, by extension.
    /// Absent when there is none. Added in 1.6.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported_files: Option<UnsupportedFiles>,
    /// View sets registered on a Django REST Framework router, whose routes are
    /// not read. Absent when there is none. Added in 1.7 (#320).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_routers: Option<usize>,
    /// Edges whose route's path rests on a default, which a deployment may
    /// change. They are counted in `edges` and `http_call_edges` too. Absent
    /// when there is none. Added in 1.8 (#328).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_prefix_edges: Option<usize>,
}

impl Summary {
    /// Projects the pipeline's totals onto the published contract.
    #[must_use]
    pub fn from_totals(totals: &Totals, elapsed: std::time::Duration) -> Self {
        Self {
            files: totals.files,
            symbols: totals.symbols,
            routes_observed: totals.routes,
            http_observed: totals.http_observations,
            orm_models: totals.orm_models,
            tables_resolved: totals.orm_tables,
            nodes: totals.nodes,
            edges: totals.edges,
            cross_language_edges: totals.cross_language_edges,
            http_call_edges: totals.http_call_edges,
            client_call_edges: totals.client_call_edges,
            orm_edges: totals.orm_edges,
            ambiguous: totals.ambiguous,
            no_match: totals.no_match,
            unsupported: totals.unsupported,
            refused: totals.refused(),
            diagnostics: totals.diagnostics,
            files_failed: totals.files_failed,
            duration_ms: elapsed.as_millis(),
            excluded_tests: None,
            orm_ambiguous: None,
            unsupported_files: None,
            unread_routers: None,
            default_prefix_edges: None,
        }
    }

    /// The counts of one analysis, with what `--exclude-tests` left out of it
    /// when it was asked for, and the edges that rest on a default.
    #[must_use]
    pub fn of(analysis: &Analysis) -> Self {
        let defaults = analysis.default_prefix_edges();
        Self {
            default_prefix_edges: (defaults > 0).then_some(defaults),
            excluded_tests: analysis.test_exclusion.clone(),
            ..Self::from_totals(&analysis.totals, analysis.elapsed)
        }
    }

    /// [`Summary::of`], with what the analysis passed over: the refused model
    /// names and the files in an unread language. The document's version is
    /// [`schema_version_with_gaps`].
    #[must_use]
    pub fn with_gaps(analysis: &Analysis) -> Self {
        let totals = &analysis.totals;
        Self {
            orm_ambiguous: (totals.orm_ambiguous > 0).then_some(totals.orm_ambiguous),
            unsupported_files: (!analysis.unsupported.is_empty())
                .then(|| analysis.unsupported.clone()),
            unread_routers: (!analysis.unread_routers.is_empty())
                .then_some(analysis.unread_routers.len()),
            ..Self::of(analysis)
        }
    }
}

/// What `--exclude-tests` left out, as one plain sentence for the text forms.
///
/// The rule is named, and called a naming convention, wherever the count
/// appears: a reader must not take the remainder for production code only.
#[must_use]
pub fn describe_exclusion(exclusion: &TestExclusion) -> String {
    format!(
        "left out {} relationship{} whose source is in a test path ({} HTTP call, {} ORM, \
         {} client wrapper) and {} artefact{} left with none; test paths are recognised by \
         the naming convention {}, so a test named otherwise is still counted",
        exclusion.edges,
        plural(exclusion.edges),
        exclusion.http_call_edges,
        exclusion.orm_edges,
        exclusion.client_call_edges,
        exclusion.nodes,
        plural(exclusion.nodes),
        exclusion.rule,
    )
}

const fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// The top-level `--json` document.
///
/// Command-specific sections are omitted rather than emitted empty, so a
/// consumer can tell "this command does not produce traces" from "this trace
/// found nothing".
#[derive(Debug, Serialize)]
pub struct Envelope<'a, T: Serialize> {
    /// The version of this contract.
    pub schema_version: &'static str,
    /// Which command produced the document.
    pub command: &'static str,
    /// What was analysed. Never an absolute path.
    pub repository: &'a Repository,
    /// Files per language.
    pub languages: &'a Languages,
    /// The counts.
    pub summary: Summary,
    /// Every node in the produced graph.
    pub nodes: Vec<JsonNode>,
    /// Every edge in the produced graph, each with its own evidence.
    pub edges: Vec<JsonEdge>,
    /// Parse problems. Recoverable unless `files_failed` is non-zero.
    pub diagnostics: &'a [FileDiagnostic],
    /// Failures. Empty on success; a successful document always has this key
    /// so a consumer can check one field unconditionally.
    pub errors: Vec<&'a CliError>,
    /// The command-specific section, when the command has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
}

/// The `--json` document for a command that failed before producing a graph.
///
/// Emitted on stdout so a consumer parsing `--json` output always receives
/// JSON, whether the run succeeded or not.
#[derive(Debug, Serialize)]
pub struct ErrorEnvelope<'a> {
    /// The version of this contract.
    pub schema_version: &'static str,
    /// Which command was attempted.
    pub command: &'static str,
    /// The failures. Never empty in this document.
    pub errors: Vec<&'a CliError>,
}

impl<'a> ErrorEnvelope<'a> {
    /// Wraps one failure.
    #[must_use]
    pub fn new(command: &'static str, error: &'a CliError) -> Self {
        Self {
            // No earlier version knows the command's name.
            schema_version: if command == crate::symbols_cmd::COMMAND {
                SCHEMA_VERSION_GAPS
            } else {
                SCHEMA_VERSION
            },
            command,
            errors: vec![error],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn the_schema_version_is_declared() {
        assert_eq!(SCHEMA_VERSION, "1.3");
    }

    #[test]
    fn an_error_document_is_valid_json_with_the_schema_version() {
        let error = CliError::new(ErrorCode::SymbolNotFound, "no such symbol");
        let envelope = ErrorEnvelope::new("trace", &error);
        let text = serde_json::to_string(&envelope).expect("serialises");
        let value: serde_json::Value = serde_json::from_str(&text).expect("round-trips");

        assert_eq!(value["schema_version"], "1.3");
        assert_eq!(value["command"], "trace");
        assert_eq!(value["errors"][0]["code"], "symbol-not-found");
        assert_eq!(value["errors"][0]["message"], "no such symbol");
    }

    #[test]
    fn an_edge_never_serialises_as_only_its_endpoints() {
        // The rule this project is built on: no edge without its evidence.
        let edge = JsonEdge {
            id: 1,
            source: 2,
            target: 3,
            kind: EdgeKind::HttpCall,
            confidence: 0.98,
            provenance: Provenance::RouteMatcher,
            evidence: "POST /api/orders".to_owned(),
            file: "src/api.ts".to_owned(),
            line: 30,
            prefix_defaults: Vec::new(),
        };
        let value = serde_json::to_value(&edge).expect("serialises");

        for required in [
            "source",
            "target",
            "kind",
            "confidence",
            "provenance",
            "evidence",
            "file",
            "line",
        ] {
            assert!(
                value.get(required).is_some(),
                "edge lost its `{required}` field"
            );
        }
        assert_eq!(value["provenance"], "route-matcher");
        assert_eq!(value["kind"], "http-call");
        assert!(value.get("prefix_defaults").is_none(), "absent, not empty");
    }
}
