//! The Architecture Overview's cut and members operations.
//!
//! **Experimental (ADR-0025, proposed; slice R-4).** No route, command or
//! client calls these yet: the browser server gains them in R-6, Tauri in
//! R-11. Nothing here changes the scene, the flat layout, the analysis
//! payload or the report.
//!
//! # What this module owns, and what it does not
//!
//! - **The tree** is the pipeline's, built once per analysis and retained in
//!   the session ([`AnalysisSession::overview`]). Nothing here rediscovers,
//!   reclassifies or regroups.
//! - **The aggregation** is `cartograph-graph`'s pure function over the
//!   session's graph. This module only translates group indices into the
//!   tree's ids and adds what the graph layer does not know about: context
//!   summaries, aggregate ids and evidence rows.
//! - **The evidence** is the graph's. A member row is the
//!   [`EvidenceRecord`] the single-edge lookup builds, through the same
//!   function, so the two cannot disagree. There is no second evidence store.
//!
//! # Validation
//!
//! Every request is checked before anything is computed, in a fixed order,
//! and the first failure is returned. No partial result is ever returned and
//! nothing is truncated or clamped.

use cartograph_core::{EdgeKind, NodeId, Provenance};
use cartograph_graph::aggregate::{
    self, AggregateError, Aggregation, ClassMatrix, Cut, Element, Grouping, KindSummary,
    WithinError,
};
use cartograph_pipeline::overview::{
    ContextCounts, Coverage, GroupIndex, GroupKind, LanguageCounts, OverviewIndex, RequestCounts,
    Split,
};
use cartograph_pipeline::test_path::TestClass;
use serde::{Deserialize, Serialize};

pub use cartograph_graph::aggregate::{PathClass, TestFilter};
pub use cartograph_graph::layout::overview::{OverviewLayout, OverviewParams, Region, SymbolPoint};
pub use cartograph_pipeline::overview::initial_cut::{
    InitialCut, InitialCutParams, InitialCutStep, PROVISIONAL_BUDGET, PROVISIONAL_CHILD_THRESHOLD,
};

use crate::error::{
    CutForm, CutLimit, DesktopError, DesktopErrorKind, RelationshipLimit, TreeLimit,
};
use crate::evidence::{AnalysisId, AnalysisSession, EvidenceRecord, record};

/// The most rows one members page may hold. A larger `limit` is refused,
/// never clamped (13.1 §3.4 (d)).
pub const MAX_MEMBERS_PAGE: usize = 500;

/// The most elements a cut other than the start set may display
/// (**experimental**, R-6; R6-D2). A larger cut is refused as
/// [`DesktopErrorKind::CutTooLarge`], never truncated.
pub const MAX_CUT_ELEMENTS: usize = 2_000;

/// The most elements the start set may display (**experimental**, R-6;
/// R6-D1). The start set is exempt from [`MAX_CUT_ELEMENTS`] and bounded by
/// this instead; a wider repository is [`DesktopErrorKind::RepositoryTooWide`].
pub const START_SET_CEILING: usize = 5_000;

/// The most relationship entries (aggregates, hidden relationships and
/// internal entries) one cut may carry, the start set included
/// (**experimental**, R-6; R6-D4). Enforced during aggregation.
pub const MAX_CUT_RELATIONSHIPS: usize = 10_000;

/// The most bytes the serialised overview tree may take (**experimental**,
/// R-6; R6-D7): 32 MiB. A larger tree is refused without being built.
pub const MAX_TREE_BYTES: usize = 32 * 1024 * 1024;

/// The longest request target an overview route accepts, in bytes
/// (**experimental**, R-6; R6-D10). The server enforces it; it is mirrored
/// here so `limits` advertises it from the one place the others live.
pub const MAX_REQUEST_TARGET: usize = 12_288;

// The exemption is only meaningful if the ceiling is above the cap, and the
// initial cut's default budget must fit under the cap.
const _: () = assert!(PROVISIONAL_BUDGET <= MAX_CUT_ELEMENTS);
const _: () = assert!(MAX_CUT_ELEMENTS < START_SET_CEILING);

/// The bounds the overview operations enforce (**experimental**, R-6).
///
/// Passed in rather than read from the constants, so each boundary can be
/// tested with small values on small trees. Production uses
/// [`OverviewLimits::DEFAULT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewLimits {
    /// [`MAX_CUT_ELEMENTS`].
    pub max_cut_elements: usize,
    /// [`START_SET_CEILING`].
    pub start_set_ceiling: usize,
    /// [`MAX_CUT_RELATIONSHIPS`].
    pub max_cut_relationships: usize,
    /// [`MAX_TREE_BYTES`].
    pub max_tree_bytes: usize,
    /// [`MAX_REQUEST_TARGET`]; advertised, enforced by the server.
    pub max_request_target: usize,
}

impl OverviewLimits {
    /// The approved values.
    pub const DEFAULT: Self = Self {
        max_cut_elements: MAX_CUT_ELEMENTS,
        start_set_ceiling: START_SET_CEILING,
        max_cut_relationships: MAX_CUT_RELATIONSHIPS,
        max_tree_bytes: MAX_TREE_BYTES,
        max_request_target: MAX_REQUEST_TARGET,
    };
}

impl Default for OverviewLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A displayed element, tagged: a group by its tree id, or a symbol by its
/// `NodeId`. Both are analysis-scoped.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Endpoint {
    /// A collapsed group.
    Group {
        /// The group's id: `/`, `/` plus a path, or `<kind>`.
        id: String,
    },
    /// One graph node.
    Symbol {
        /// The node.
        id: NodeId,
    },
}

/// What identifies a relationship: its kind and its two ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AggregateKey {
    /// The relationship kind.
    pub kind: EdgeKind,
    /// Where it starts.
    pub from: Endpoint,
    /// Where it ends.
    pub to: Endpoint,
}

/// The two forms of a cut. Exactly one is used; there is no precedence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutRequest {
    /// The listed groups are expanded, with the repository implied. Must be
    /// closed under ancestors.
    Expanded(Vec<GroupIndex>),
    /// Every group is expanded, file and unlocated groups included, so every
    /// displayed element is a symbol.
    ExpandAll,
}

/// A `Split` as the wire carries it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitCounts {
    /// Everything counted.
    pub total: usize,
    /// In test paths.
    pub test: usize,
    /// Not in test paths.
    pub non_test: usize,
    /// With no path to classify.
    pub unknown: usize,
}

impl From<Split> for SplitCounts {
    fn from(split: Split) -> Self {
        Self {
            total: split.total,
            test: split.test,
            non_test: split.non_test,
            unknown: split.unknown,
        }
    }
}

/// Read files by language family.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Languages {
    /// TypeScript and TSX.
    pub ts: usize,
    /// Python.
    pub py: usize,
    /// Any other family.
    pub other: usize,
}

impl From<LanguageCounts> for Languages {
    fn from(languages: LanguageCounts) -> Self {
        Self {
            ts: languages.ts,
            py: languages.py,
            other: languages.other,
        }
    }
}

/// Request decisions by status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct Requests {
    /// `exact`.
    pub exact: SplitCounts,
    /// `strong`.
    pub strong: SplitCounts,
    /// `ambiguous`.
    pub ambiguous: SplitCounts,
    /// `no-match`.
    pub no_match: SplitCounts,
    /// `unsupported`.
    pub unsupported: SplitCounts,
    /// A status the resolver adds later. Zero today, and then not emitted;
    /// kept so a new status is counted rather than dropped.
    #[serde(skip_serializing_if = "is_zero")]
    pub other: SplitCounts,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference.
fn is_zero(split: &SplitCounts) -> bool {
    split.total == 0
}

impl From<RequestCounts> for Requests {
    fn from(requests: RequestCounts) -> Self {
        Self {
            exact: requests.exact.into(),
            strong: requests.strong.into(),
            ambiguous: requests.ambiguous.into(),
            no_match: requests.no_match.into(),
            unsupported: requests.unsupported.into(),
            other: requests.other.into(),
        }
    }
}

/// What an expanded group holds directly, which no displayed element shows.
///
/// **Not an element**: never an endpoint, an aggregate end, an internal
/// entry or a members key, and not counted against any element budget. It
/// carries no node count and no edge count, so it duplicates no symbol and
/// no relationship. Independent of the test filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSummary {
    /// The expanded group. Never also an element of the same cut.
    pub group: String,
    /// Read files held directly.
    pub files_read: SplitCounts,
    /// Of those, the ones that failed to parse.
    pub files_failed: SplitCounts,
    /// Of those, the ones holding a node.
    pub files_with_parts: SplitCounts,
    /// Of those, the ones with a diagnostic.
    pub files_with_diagnostics: SplitCounts,
    /// The read files held directly, by language family.
    pub languages: Languages,
    /// Request decisions held directly, by status.
    pub requests: Requests,
    /// Diagnostic records held directly.
    pub diagnostics: SplitCounts,
}

impl ContextSummary {
    fn new(group: String, context: &ContextCounts) -> Self {
        Self {
            group,
            files_read: context.files_read.into(),
            files_failed: context.files_failed.into(),
            files_with_parts: context.files_with_parts.into(),
            files_with_diagnostics: context.files_with_diagnostics.into(),
            languages: context.languages.into(),
            requests: context.requests.into(),
            diagnostics: context.diagnostics.into(),
        }
    }
}

/// One bucket of a confidence histogram.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ConfidenceCount {
    /// The analysis that produced these edges.
    pub provenance: Provenance,
    /// Their confidence, exactly as each edge stores it.
    pub value: f32,
    /// Derived from `provenance`.
    pub deterministic: bool,
    /// How many visible members fall here.
    pub count: usize,
}

/// A drawable relationship between two displayed elements: a summary of real
/// edges, **not a direct dependency between the two** unless `direct`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AggregateEdge {
    /// Deterministic for the analysis; opaque to clients.
    pub id: String,
    /// The relationship kind.
    pub kind: EdgeKind,
    /// Where it starts.
    pub from: Endpoint,
    /// Where it ends.
    pub to: Endpoint,
    /// Visible members under the filter. At least 1.
    pub count: usize,
    /// Members the filter removed.
    pub hidden: usize,
    /// Members with either endpoint in a test path; filter-independent.
    pub test_involved: usize,
    /// Visible members by class pair; the nine sum to `count`.
    pub classes: ClassMatrix,
    /// Hidden members by class pair; the nine sum to `hidden`.
    pub hidden_classes: ClassMatrix,
    /// Distinct source nodes among the visible members.
    pub distinct_sources: usize,
    /// Distinct target nodes among the visible members.
    pub distinct_targets: usize,
    /// Distinct pairs among the visible members.
    pub distinct_pairs: usize,
    /// Visible members by `(provenance, value)`. Never averaged.
    pub confidence: Vec<ConfidenceCount>,
    /// Both ends are symbols.
    pub direct: bool,
}

/// Why a relationship is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HiddenReason {
    /// Every member involves a test path, and the filter excludes those.
    TestFilter,
}

/// A key every member of which the test filter removed. **Not a dependency
/// claim**: there is deliberately no count, confidence or `direct` field, so
/// nothing here can be drawn or read as an established relationship. Its
/// evidence is reached through the members query with tests included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenRelationship {
    /// The id this key has as an [`AggregateEdge`] with tests included.
    pub id: String,
    /// The relationship kind.
    pub kind: EdgeKind,
    /// Where it starts.
    pub from: Endpoint,
    /// Where it ends.
    pub to: Endpoint,
    /// The members removed: all of them. At least 1.
    pub hidden: usize,
    /// The hidden members by class pair; the nine sum to `hidden`.
    pub hidden_classes: ClassMatrix,
    /// Always the test filter in v1.
    pub reason: HiddenReason,
}

/// Relationships inside one displayed element, of one kind. Never a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalEntry {
    /// The element both ends resolve to.
    pub element: Endpoint,
    /// The relationship kind.
    pub kind: EdgeKind,
    /// Visible members.
    pub count: usize,
    /// Members the filter removed.
    pub hidden: usize,
    /// Members with either endpoint in a test path.
    pub test_involved: usize,
    /// Visible members by class pair.
    pub classes: ClassMatrix,
    /// Hidden members by class pair.
    pub hidden_classes: ClassMatrix,
}

/// Per-kind conservation: `total = excluded + aggregated + internal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindTotals {
    /// The kind.
    pub kind: EdgeKind,
    /// Graph edges of this kind, unfiltered.
    pub total: usize,
    /// Of those, test-involved; independent of filter and cut.
    pub test_involved: usize,
    /// Removed by the filter.
    pub excluded: usize,
    /// Visible members of aggregates.
    pub aggregated: usize,
    /// Visible members of internal entries.
    pub internal: usize,
}

impl From<KindSummary> for KindTotals {
    fn from(k: KindSummary) -> Self {
        Self {
            kind: k.kind,
            total: k.total,
            test_involved: k.test_involved,
            excluded: k.excluded,
            aggregated: k.aggregated,
            internal: k.internal,
        }
    }
}

/// The conservation figures of a cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CutSummary {
    /// Every kind present in the graph, in kind order.
    pub per_kind: Vec<KindTotals>,
    /// Per element per kind, where anything is counted.
    pub internal: Vec<InternalEntry>,
}

/// One cut through the overview, with every relationship it displays.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CutResult {
    /// The analysis this belongs to.
    pub analysis: AnalysisId,
    /// The expanded groups, sorted and deduplicated; every index under
    /// `expandAll`.
    pub expanded: Vec<GroupIndex>,
    /// Whether the cut was requested as `expandAll`.
    pub expand_all: bool,
    /// The test filter in force.
    pub tests: TestFilter,
    /// The displayed elements: groups (by id) before symbols (by `NodeId`).
    pub elements: Vec<Endpoint>,
    /// What expanded groups hold directly. Metadata, never elements.
    pub contexts: Vec<ContextSummary>,
    /// Drawable relationships, each with at least one visible member.
    pub aggregates: Vec<AggregateEdge>,
    /// Keys whose every member the filter removed. Never drawn; always empty
    /// with tests included.
    pub hidden_relationships: Vec<HiddenRelationship>,
    /// Conservation figures.
    pub summary: CutSummary,
}

/// One evidence row of a members page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberRow {
    /// The edge's evidence, exactly as the single-edge lookup returns it.
    #[serde(flatten)]
    pub record: EvidenceRecord,
    /// The source node's class.
    pub source_test: PathClass,
    /// The target node's class.
    pub target_test: PathClass,
}

/// One page of the edges behind a key.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MembersPage {
    /// The analysis this belongs to.
    pub analysis: AnalysisId,
    /// The key asked about.
    pub key: AggregateKey,
    /// The filter in force.
    pub tests: TestFilter,
    /// Every matching edge, across all pages.
    pub total: usize,
    /// Where this page starts.
    pub offset: usize,
    /// The most rows asked for.
    pub limit: usize,
    /// The rows, in the total member order.
    pub rows: Vec<MemberRow>,
}

/// A path-test class as the graph layer takes it.
const fn path_class(class: TestClass) -> PathClass {
    match class {
        TestClass::Test => PathClass::Test,
        TestClass::NonTest => PathClass::NonTest,
        TestClass::Unknown => PathClass::Unknown,
    }
}

/// The plain grouping the graph layer aggregates through: the tree's parent
/// links and every node's leaf group and class, read from the retained index.
fn grouping(index: &OverviewIndex) -> Result<Grouping, DesktopError> {
    Grouping::new(
        index.groups.iter().map(|g| g.parent).collect(),
        index
            .nodes
            .iter()
            .map(|n| (n.id, n.group, path_class(n.test))),
    )
    .map_err(|e| DesktopError::internal(format!("The overview tree is inconsistent: {e}.")))
}

/// `%XX` for every byte outside `A–Z a–z 0–9 - . _ ~ /`, so `|` and `%`
/// never appear raw in an id.
fn percent_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

/// The endpoint's part of an aggregate id: `g` plus the encoded group id, or
/// `n` plus the node number.
fn encode(endpoint: &Endpoint) -> String {
    match endpoint {
        Endpoint::Group { id } => format!("g{}", percent_encode(id)),
        Endpoint::Symbol { id } => format!("n{}", id.as_u64()),
    }
}

/// The deterministic aggregate id, `kind|from|to`. Depends on nothing but
/// the key: not on display order, coordinates or the filter.
#[must_use]
pub fn aggregate_id(kind: EdgeKind, from: &Endpoint, to: &Endpoint) -> String {
    format!(
        "{}|{}|{}",
        cartograph_graph::diff::edge_kind_token(kind),
        encode(from),
        encode(to)
    )
}

impl AnalysisSession {
    /// The retained overview index for a current analysis.
    fn current_overview(&self, analysis: AnalysisId) -> Result<&OverviewIndex, DesktopError> {
        if analysis != self.id() {
            return Err(DesktopError::new(
                DesktopErrorKind::StaleSelection,
                "That view belongs to an earlier analysis.",
            )
            .with_hint("Open the Architecture Overview again for the current analysis."));
        }
        self.overview().ok_or_else(|| {
            DesktopError::new(
                DesktopErrorKind::NoOverview,
                "This analysis was run without the Architecture Overview.",
            )
            .with_hint("Analyse the repository again with the overview enabled.")
        })
    }

    /// Validates a cut request against the tree: stale analysis first, then
    /// an unknown group, then a group whose parent is not expanded.
    fn validate_cut(
        &self,
        analysis: AnalysisId,
        request: &CutRequest,
    ) -> Result<(&OverviewIndex, Grouping, Cut), DesktopError> {
        let index = self.current_overview(analysis)?;
        let grouping = grouping(index)?;
        let cut = match request {
            CutRequest::ExpandAll => Cut::all(&grouping),
            CutRequest::Expanded(list) => {
                Cut::new(&grouping, list.iter().copied()).map_err(|e| match e {
                    AggregateError::UnknownGroup(g) => DesktopError::new(
                        DesktopErrorKind::UnknownGroup,
                        format!("Group {g} is not part of this analysis."),
                    )
                    .with_hint("Open the Architecture Overview again for the current analysis."),
                    AggregateError::NotClosed(g) => DesktopError::new(
                        DesktopErrorKind::InvalidCut,
                        format!("Group {g} is expanded, but the group containing it is not."),
                    )
                    .with_hint("Expand a group only after expanding every group above it."),
                    other => DesktopError::internal(format!("The cut could not be read: {other}.")),
                })?
            }
        };
        Ok((index, grouping, cut))
    }

    /// How many elements a cut would display, counted from the tree before
    /// anything is aggregated: the check a server makes against its element
    /// cap (R-6). Context summaries are not elements and are not counted.
    ///
    /// # Errors
    ///
    /// As [`AnalysisSession::overview_cut`], before aggregation.
    pub fn overview_cut_size(
        &self,
        analysis: AnalysisId,
        request: &CutRequest,
    ) -> Result<usize, DesktopError> {
        let (_, grouping, cut) = self.validate_cut(analysis, request)?;
        Ok(aggregate::element_count(&grouping, &cut))
    }

    /// One cut through the overview (**experimental**, ADR-0025 proposed,
    /// R-4): its elements, context summaries, aggregates, hidden
    /// relationships and conservation figures, under the test filter.
    ///
    /// # Errors
    ///
    /// In this order, the first failure only:
    /// - [`DesktopErrorKind::StaleSelection`] if `analysis` is not current;
    /// - [`DesktopErrorKind::NoOverview`] if the analysis built no tree;
    /// - [`DesktopErrorKind::UnknownGroup`] for an index that does not exist;
    /// - [`DesktopErrorKind::InvalidCut`] for an expanded group whose parent
    ///   is not expanded, naming the first;
    /// - [`DesktopErrorKind::Internal`] if the graph and the tree disagree,
    ///   which would be a defect.
    pub fn overview_cut(
        &self,
        analysis: AnalysisId,
        request: &CutRequest,
        tests: TestFilter,
    ) -> Result<CutResult, DesktopError> {
        let (index, grouping, cut) = self.validate_cut(analysis, request)?;
        self.count_aggregation();
        let aggregation = aggregate::aggregate(self.graph(), &grouping, &cut, tests)
            .map_err(|e| DesktopError::internal(format!("The overview cut failed: {e}.")))?;
        Ok(cut_result(
            index,
            analysis,
            request,
            &cut,
            tests,
            aggregation,
        ))
    }

    /// One page of the edges behind a key (**experimental**, ADR-0025
    /// proposed, R-4), as evidence rows built by the single-edge lookup's
    /// own function.
    ///
    /// The key does not depend on a cut. Under [`TestFilter::Exclude`] the
    /// rows omit test-involved edges, so `total` is the aggregate's `count`;
    /// under [`TestFilter::Include`] it is `count + hidden`, which is how the
    /// evidence behind a hidden relationship is read.
    ///
    /// # Errors
    ///
    /// In this order, the first failure only:
    /// - [`DesktopErrorKind::StaleSelection`] / [`DesktopErrorKind::NoOverview`]
    ///   as for a cut;
    /// - [`DesktopErrorKind::UnknownGroup`] / [`DesktopErrorKind::UnknownNode`]
    ///   for an endpoint not in this analysis;
    /// - [`DesktopErrorKind::InvalidMembersQuery`] when the endpoints are
    ///   equal or one lies inside the other;
    /// - [`DesktopErrorKind::InvalidMembersQuery`] when `limit` is 0 or above
    ///   [`MAX_MEMBERS_PAGE`] (refused, never clamped);
    /// - [`DesktopErrorKind::InvalidMembersQuery`] when `offset` is beyond
    ///   `total`. An `offset` equal to `total` is an empty last page.
    pub fn overview_members(
        &self,
        analysis: AnalysisId,
        key: &AggregateKey,
        tests: TestFilter,
        offset: usize,
        limit: usize,
    ) -> Result<MembersPage, DesktopError> {
        self.prepare_members(analysis, key, tests, offset, limit)?
            .run()
    }

    /// The cheap half of [`AnalysisSession::overview_members`]
    /// (**experimental**, R-6): every check that reads only the tree and the
    /// graph's node table, in R-4's order, with no scan of the edges.
    ///
    /// A server runs this before admitting the request to expensive work,
    /// then calls [`PreparedMembers::run`]. The composition is exactly
    /// [`AnalysisSession::overview_members`].
    ///
    /// # Errors
    ///
    /// The first failure only: [`DesktopErrorKind::StaleSelection`],
    /// [`DesktopErrorKind::NoOverview`], then
    /// [`DesktopErrorKind::UnknownGroup`] / [`DesktopErrorKind::UnknownNode`]
    /// for `from`, then for `to`.
    pub fn prepare_members(
        &self,
        analysis: AnalysisId,
        key: &AggregateKey,
        tests: TestFilter,
        offset: usize,
        limit: usize,
    ) -> Result<PreparedMembers<'_>, DesktopError> {
        let index = self.current_overview(analysis)?;
        let grouping = grouping(index)?;
        let element = |endpoint: &Endpoint| -> Result<Element, DesktopError> {
            match endpoint {
                Endpoint::Group { id } => index
                    .group(id)
                    .map(|g| Element::Group(g.index))
                    .ok_or_else(|| {
                        DesktopError::new(
                            DesktopErrorKind::UnknownGroup,
                            "That group is not part of this analysis.",
                        )
                        .with_hint("Open the Architecture Overview again for the current analysis.")
                    }),
                Endpoint::Symbol { id } => self
                    .graph()
                    .node(*id)
                    .map(|_| Element::Symbol(*id))
                    .ok_or_else(|| {
                        DesktopError::new(
                            DesktopErrorKind::UnknownNode,
                            "That artefact is not part of this analysis.",
                        )
                        .with_hint("Open the Architecture Overview again for the current analysis.")
                    }),
            }
        };
        let from = element(&key.from)?;
        let to = element(&key.to)?;
        Ok(PreparedMembers {
            session: self,
            analysis,
            key: key.clone(),
            grouping,
            from,
            to,
            tests,
            offset,
            limit,
        })
    }
}

/// A members query that passed every cheap check (**experimental**, R-6),
/// from [`AnalysisSession::prepare_members`].
#[derive(Debug)]
pub struct PreparedMembers<'s> {
    session: &'s AnalysisSession,
    analysis: AnalysisId,
    key: AggregateKey,
    grouping: Grouping,
    from: Element,
    to: Element,
    tests: TestFilter,
    offset: usize,
    limit: usize,
}

impl PreparedMembers<'_> {
    /// The expensive half: scans and orders the key's members, then checks
    /// the page, then builds its rows. Exactly R-4's order, so a request
    /// with two faults gets the same error as before.
    ///
    /// # Errors
    ///
    /// The first failure only: [`DesktopErrorKind::InvalidMembersQuery`]
    /// when the endpoints overlap, then when `limit` is 0 or above
    /// [`MAX_MEMBERS_PAGE`], then when `offset` is beyond `total`;
    /// [`DesktopErrorKind::Internal`] for a defect.
    pub fn run(self) -> Result<MembersPage, DesktopError> {
        let Self {
            session,
            analysis,
            key,
            grouping,
            from,
            to,
            tests,
            offset,
            limit,
        } = self;
        let members = aggregate::members(session.graph(), &grouping, key.kind, from, to, tests)
            .map_err(|e| match e {
                AggregateError::OverlappingEndpoints => invalid_members(
                    "A relationship's two ends must be separate: neither may contain the other."
                        .to_owned(),
                ),
                other => DesktopError::internal(format!("The members query failed: {other}.")),
            })?;
        if limit == 0 || limit > MAX_MEMBERS_PAGE {
            return Err(invalid_members(format!(
                "A page holds between 1 and {MAX_MEMBERS_PAGE} rows; {limit} were asked for."
            )));
        }
        let total = members.len();
        if offset > total {
            return Err(invalid_members(format!(
                "The page starts at {offset}, beyond the {total} matching relationships."
            )));
        }

        let rows = members
            .iter()
            .skip(offset)
            .take(limit)
            .map(|m| {
                Ok(MemberRow {
                    record: record(session.id(), session.graph(), m.edge)?,
                    source_test: m.source,
                    target_test: m.target,
                })
            })
            .collect::<Result<Vec<_>, DesktopError>>()?;

        Ok(MembersPage {
            analysis,
            key,
            tests,
            total,
            offset,
            limit,
            rows,
        })
    }
}

/// R-4's mapping of an aggregation to the wire, shared by
/// [`AnalysisSession::overview_cut`] and [`PreparedCut::run`] so the two
/// cannot drift apart: the bounded path changes when a cut is refused, never
/// what an accepted cut returns.
fn cut_result(
    index: &OverviewIndex,
    analysis: AnalysisId,
    request: &CutRequest,
    cut: &Cut,
    tests: TestFilter,
    aggregation: Aggregation,
) -> CutResult {
    let endpoint = |element: Element| match element {
        Element::Group(g) => Endpoint::Group {
            id: index.groups[g].id.clone(),
        },
        Element::Symbol(id) => Endpoint::Symbol { id },
    };

    let aggregates = aggregation
        .aggregates
        .into_iter()
        .map(|a| {
            let from = endpoint(a.from);
            let to = endpoint(a.to);
            AggregateEdge {
                id: aggregate_id(a.kind, &from, &to),
                kind: a.kind,
                from,
                to,
                count: a.count,
                hidden: a.hidden,
                test_involved: a.test_involved,
                classes: a.classes,
                hidden_classes: a.hidden_classes,
                distinct_sources: a.distinct_sources,
                distinct_targets: a.distinct_targets,
                distinct_pairs: a.distinct_pairs,
                confidence: a
                    .confidence
                    .into_iter()
                    .map(|c| ConfidenceCount {
                        provenance: c.provenance,
                        value: c.value,
                        deterministic: c.deterministic,
                        count: c.count,
                    })
                    .collect(),
                direct: a.direct,
            }
        })
        .collect();
    let hidden_relationships = aggregation
        .hidden_relationships
        .into_iter()
        .map(|h| {
            let from = endpoint(h.from);
            let to = endpoint(h.to);
            HiddenRelationship {
                id: aggregate_id(h.kind, &from, &to),
                kind: h.kind,
                from,
                to,
                hidden: h.hidden,
                hidden_classes: h.hidden_classes,
                reason: HiddenReason::TestFilter,
            }
        })
        .collect();
    let internal = aggregation
        .internal
        .into_iter()
        .map(|i| InternalEntry {
            element: endpoint(i.element),
            kind: i.kind,
            count: i.count,
            hidden: i.hidden,
            test_involved: i.test_involved,
            classes: i.classes,
            hidden_classes: i.hidden_classes,
        })
        .collect();

    // Contexts: one per expanded group holding anything directly, in
    // index order, which is id order.
    let contexts = cut
        .expanded()
        .filter(|&g| !index.groups[g].context.is_empty())
        .map(|g| ContextSummary::new(index.groups[g].id.clone(), &index.groups[g].context))
        .collect();

    let expanded = match request {
        CutRequest::ExpandAll => (0..index.groups.len()).collect(),
        CutRequest::Expanded(list) => {
            let mut list = list.clone();
            list.sort_unstable();
            list.dedup();
            list
        }
    };

    CutResult {
        analysis,
        expanded,
        expand_all: matches!(request, CutRequest::ExpandAll),
        tests,
        elements: aggregation.elements.into_iter().map(endpoint).collect(),
        contexts,
        aggregates,
        hidden_relationships,
        summary: CutSummary {
            per_kind: aggregation.per_kind.into_iter().map(Into::into).collect(),
            internal,
        },
    }
}

impl AnalysisSession {
    /// The overview's geometry (**experimental**, ADR-0025 proposed, R-5):
    /// one region per group, by group index, and one point per node.
    ///
    /// Computed on first use from the graph and the retained tree, then kept
    /// for the life of the session: once per analysis, and never with a cut,
    /// so expanding or collapsing cannot move anything (I6).
    ///
    /// # Errors
    ///
    /// [`DesktopErrorKind::StaleSelection`] or [`DesktopErrorKind::NoOverview`]
    /// as for a cut; [`DesktopErrorKind::Internal`] if the graph and the tree
    /// disagree, which would be a defect.
    pub fn overview_layout(&self, analysis: AnalysisId) -> Result<&OverviewLayout, DesktopError> {
        let index = self.current_overview(analysis)?;
        if let Some(layout) = self.overview_layout.get() {
            return Ok(layout);
        }
        let grouping = grouping(index)?;
        let keys: Vec<String> = index.groups.iter().map(|g| g.id.clone()).collect();
        let layout = cartograph_graph::layout::overview::overview(
            self.graph(),
            &grouping,
            &keys,
            &OverviewParams::default(),
        )
        .map_err(|e| DesktopError::internal(format!("The overview layout failed: {e}.")))?;
        Ok(self.overview_layout.get_or_init(|| layout))
    }

    /// The first screen under K and N (**experimental**, R-5): 13.1 §6 with
    /// rules A and C. Its `expanded` list is a valid cut for
    /// [`AnalysisSession::overview_cut`].
    ///
    /// # Errors
    ///
    /// [`DesktopErrorKind::StaleSelection`] or [`DesktopErrorKind::NoOverview`].
    pub fn overview_initial_cut(
        &self,
        analysis: AnalysisId,
        params: InitialCutParams,
    ) -> Result<InitialCut, DesktopError> {
        Ok(self.current_overview(analysis)?.initial_cut(params))
    }
}

fn invalid_members(message: String) -> DesktopError {
    DesktopError::new(DesktopErrorKind::InvalidMembersQuery, message)
}

// ---------------------------------------------------------------------------
// R-6: bounded cuts, the start-set record and the bounded tree
// (**experimental**, ADR-0025 proposed).

/// The start set's relationship decision, recorded once per analysis.
///
/// It records the limit it was decided under, so a request under another
/// limit is answered from it only when the answer follows: an admitted count
/// above the new limit, or a refusal at a limit at least as large.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartSetRecord {
    /// Aggregated and accepted, with exactly this many entries.
    Admitted {
        /// `aggregates + hidden_relationships + internal`, filter-independent.
        entries: usize,
    },
    /// Refused: more entries than this limit.
    Refused {
        /// The limit that was passed.
        limit: usize,
    },
}

impl StartSetRecord {
    /// Whether the record alone proves the start set is over `limit`.
    const fn refuses(self, limit: usize) -> bool {
        match self {
            Self::Admitted { entries } => entries > limit,
            Self::Refused { limit: passed } => limit <= passed,
        }
    }
}

/// The start set's width: the repository's children, each displayed as a
/// group. One definition for the tree and the cut, so both refuse alike.
fn start_set_floor(index: &OverviewIndex) -> usize {
    index.root().children.len()
}

/// `1234567` as `1,234,567`, for messages.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A byte count for messages: whole MiB as such, anything else in bytes.
fn byte_size(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB && bytes % MIB == 0 {
        format!("{} MiB", grouped(bytes / MIB))
    } else {
        format!("{} bytes", grouped(bytes))
    }
}

fn cut_too_large(requested: usize, max: usize, form: CutForm) -> DesktopError {
    DesktopError::new(
        DesktopErrorKind::CutTooLarge,
        format!(
            "This view would show {} elements. The most one view can show is {}.",
            grouped(requested),
            grouped(max)
        ),
    )
    .with_hint("Expand a smaller group, or collapse one first.")
    .with_cut_limit(CutLimit {
        requested_elements: requested,
        max_elements: max,
        form,
    })
}

fn repository_too_wide(floor: usize, ceiling: usize) -> DesktopError {
    DesktopError::new(
        DesktopErrorKind::RepositoryTooWide,
        format!(
            "This repository has {} top-level groups. The overview can show at most {} at once.",
            grouped(floor),
            grouped(ceiling)
        ),
    )
    .with_hint("Analyse one of its folders instead.")
    .with_cut_limit(CutLimit {
        requested_elements: floor,
        max_elements: ceiling,
        form: CutForm::StartSet,
    })
}

/// A density refusal. `limit + 1` is all an early stop knows, so it is all
/// the error claims.
fn too_dense(limit: usize, form: CutForm) -> DesktopError {
    let error = if form == CutForm::StartSet {
        DesktopError::new(
            DesktopErrorKind::RepositoryTooDense,
            format!(
                "The top level of this repository has more than {0} relationships. \
                 The overview can carry at most {0} in one view.",
                grouped(limit)
            ),
        )
        .with_hint("Analyse one of its folders instead.")
    } else {
        DesktopError::new(
            DesktopErrorKind::CutTooDense,
            format!(
                "This view would carry more than {} relationships, the most one view can carry.",
                grouped(limit)
            ),
        )
        .with_hint("Expand a smaller group, or collapse one first.")
    };
    error.with_relationship_limit(RelationshipLimit {
        relationships_at_least: limit + 1,
        max_relationships: limit,
        form,
    })
}

fn overview_too_large(bytes_at_least: usize, max: usize, index: &OverviewIndex) -> DesktopError {
    DesktopError::new(
        DesktopErrorKind::OverviewTooLarge,
        format!(
            "This repository's overview is larger than {}, the most the overview sends.",
            byte_size(max)
        ),
    )
    .with_hint("Analyse one of its folders instead.")
    .with_tree_limit(TreeLimit {
        bytes_at_least,
        max_bytes: max,
        groups: index.groups.len(),
        nodes: index.nodes.len(),
    })
}

impl AnalysisSession {
    /// Counts one overview aggregation.
    fn count_aggregation(&self) {
        self.aggregations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// How many overview aggregations this session has run. Observability
    /// for tests, which use it to prove that a refusal aggregated nothing;
    /// not part of the overview contract.
    #[doc(hidden)]
    #[must_use]
    pub fn overview_aggregations(&self) -> usize {
        self.aggregations.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The cheap half of [`AnalysisSession::overview_cut_within`]
    /// (**experimental**, ADR-0025 proposed, R-6): validation and the element
    /// limits, from the tree alone, with nothing aggregated.
    ///
    /// The **start set** is the cut whose only expanded group is the
    /// repository, recognised structurally after validation: `[]`, `[0]`
    /// and `[0, 0]` are all it. It is exempt from the element cap and
    /// bounded by the start-set ceiling instead. Every other cut, whatever
    /// its element count, is held to the cap.
    ///
    /// # Errors
    ///
    /// The first failure only, in this order:
    /// - as [`AnalysisSession::overview_cut`]: stale, no overview, unknown
    ///   group, unclosed cut;
    /// - for the start set, [`DesktopErrorKind::RepositoryTooWide`] when its
    ///   floor exceeds the ceiling, then
    ///   [`DesktopErrorKind::RepositoryTooDense`] when this analysis has
    ///   already recorded it as over the relationship limit;
    /// - for any other cut, [`DesktopErrorKind::CutTooLarge`] when it would
    ///   display more elements than the cap.
    pub fn prepare_cut(
        &self,
        analysis: AnalysisId,
        request: &CutRequest,
        tests: TestFilter,
        limits: &OverviewLimits,
    ) -> Result<PreparedCut<'_>, DesktopError> {
        let (index, grouping, cut) = self.validate_cut(analysis, request)?;
        let start = Cut::new(&grouping, std::iter::empty())
            .map_err(|e| DesktopError::internal(format!("The cut could not be read: {e}.")))?;
        let form = if cut == start {
            CutForm::StartSet
        } else if matches!(request, CutRequest::ExpandAll) {
            CutForm::ExpandAll
        } else {
            CutForm::Expanded
        };
        if form == CutForm::StartSet {
            let floor = start_set_floor(index);
            if floor > limits.start_set_ceiling {
                return Err(repository_too_wide(floor, limits.start_set_ceiling));
            }
            if self
                .start_set
                .get()
                .is_some_and(|record| record.refuses(limits.max_cut_relationships))
            {
                return Err(too_dense(limits.max_cut_relationships, form));
            }
        } else {
            let elements = aggregate::element_count(&grouping, &cut);
            if elements > limits.max_cut_elements {
                return Err(cut_too_large(elements, limits.max_cut_elements, form));
            }
        }
        Ok(PreparedCut {
            session: self,
            index,
            analysis,
            request: request.clone(),
            grouping,
            cut,
            tests,
            form,
            max_relationships: limits.max_cut_relationships,
        })
    }

    /// One cut through the overview under the R-6 limits (**experimental**,
    /// ADR-0025 proposed): [`AnalysisSession::prepare_cut`], then
    /// [`PreparedCut::run`]. An accepted cut is exactly what
    /// [`AnalysisSession::overview_cut`] returns.
    ///
    /// # Errors
    ///
    /// As [`AnalysisSession::prepare_cut`], then as [`PreparedCut::run`].
    pub fn overview_cut_within(
        &self,
        analysis: AnalysisId,
        request: &CutRequest,
        tests: TestFilter,
        limits: &OverviewLimits,
    ) -> Result<CutResult, DesktopError> {
        self.prepare_cut(analysis, request, tests, limits)?.run()
    }
}

/// A cut that passed every check the tree alone can make (**experimental**,
/// R-6), from [`AnalysisSession::prepare_cut`].
#[derive(Debug)]
pub struct PreparedCut<'s> {
    session: &'s AnalysisSession,
    index: &'s OverviewIndex,
    analysis: AnalysisId,
    request: CutRequest,
    grouping: Grouping,
    cut: Cut,
    tests: TestFilter,
    form: CutForm,
    max_relationships: usize,
}

impl PreparedCut<'_> {
    /// Whether this is the start set.
    #[must_use]
    pub fn is_start_set(&self) -> bool {
        self.form == CutForm::StartSet
    }

    /// The expensive half: aggregates under the relationship limit, which
    /// stops as soon as the cut is provably over it, then maps the result
    /// exactly as R-4 does.
    ///
    /// The start set's decision is recorded for the analysis, so a dense
    /// start set is aggregated at most once.
    ///
    /// # Errors
    ///
    /// - [`DesktopErrorKind::Internal`] for a defect, such as a node the
    ///   tree does not hold. It is reported even when the limit is passed
    ///   first: a defect is never masked by the guard;
    /// - [`DesktopErrorKind::RepositoryTooDense`] for the start set, or
    ///   [`DesktopErrorKind::CutTooDense`] for any other cut, when its
    ///   relationship entries exceed the limit, with
    ///   `relationshipsAtLeast = limit + 1`.
    pub fn run(self) -> Result<CutResult, DesktopError> {
        let Self {
            session,
            index,
            analysis,
            request,
            grouping,
            cut,
            tests,
            form,
            max_relationships,
        } = self;
        session.count_aggregation();
        match aggregate::aggregate_within(
            session.graph(),
            &grouping,
            &cut,
            tests,
            max_relationships,
        ) {
            Ok(aggregation) => {
                if form == CutForm::StartSet {
                    let entries = aggregation.aggregates.len()
                        + aggregation.hidden_relationships.len()
                        + aggregation.internal.len();
                    // A concurrent first request may have recorded it already;
                    // the two decisions are the same.
                    let _ = session.start_set.set(StartSetRecord::Admitted { entries });
                }
                Ok(cut_result(
                    index,
                    analysis,
                    &request,
                    &cut,
                    tests,
                    aggregation,
                ))
            }
            Err(WithinError::TooManyEntries(over)) => {
                if form == CutForm::StartSet {
                    let _ = session
                        .start_set
                        .set(StartSetRecord::Refused { limit: over.limit });
                }
                Err(too_dense(over.limit, form))
            }
            Err(WithinError::Aggregate(e)) => Err(DesktopError::internal(format!(
                "The overview cut failed: {e}."
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// The overview tree's wire form (13.1 §3.2 with R-6's `limits`), serialised
// straight from the retained index and layout: lazy views over index ranges,
// so no vector of wire groups or nodes is ever built.

/// The schema tag of the tree.
const TREE_SCHEMA: &str = "cartograph.overview/1";

/// The shortest possible serialised group entry, plus its separating comma:
/// empty strings, zero counts, `"file"`, a `""` parent (shorter than any real
/// one and than `null`), `0.0` coordinates and every optional field absent.
/// A lower bound on every real entry, which a test checks.
pub const MIN_GROUP_ENTRY: usize = 923;

/// The shortest possible serialised node entry, plus its comma: node 0, a
/// `""` group, `"test"`, and `0.0` coordinates.
pub const MIN_NODE_ENTRY: usize = 50;

/// The wire names are the schema's; the field names are short only so they
/// do not all share a prefix.
#[derive(Serialize)]
struct CoverageWire {
    #[serde(rename = "filesRead")]
    read: SplitCounts,
    #[serde(rename = "filesFailed")]
    failed: SplitCounts,
    #[serde(rename = "filesWithParts")]
    with_parts: SplitCounts,
    #[serde(rename = "filesWithDiagnostics")]
    with_diagnostics: SplitCounts,
}

impl From<Coverage> for CoverageWire {
    fn from(c: Coverage) -> Self {
        Self {
            read: c.files_read.into(),
            failed: c.files_failed.into(),
            with_parts: c.files_with_parts.into(),
            with_diagnostics: c.files_with_diagnostics.into(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResidualWire {
    files_read: SplitCounts,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CountsWire {
    parts: SplitCounts,
    coverage: CoverageWire,
    residual: ResidualWire,
    languages: Languages,
    requests: Requests,
    diagnostics: SplitCounts,
    child_groups: usize,
    revealed: usize,
}

#[derive(Serialize)]
struct BasisWire<'a> {
    rule: &'a str,
    files: &'a [String],
    nested: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GroupView<'a> {
    id: &'a str,
    index: GroupIndex,
    parent: Option<&'a str>,
    depth: usize,
    kind: &'static str,
    path: &'a str,
    label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    basis: Option<BasisWire<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    structural: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    root_manifests: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    test: Option<TestClass>,
    region: Region,
    counts: CountsWire,
}

#[derive(Serialize)]
struct NodeView<'a> {
    id: NodeId,
    group: &'a str,
    test: TestClass,
    x: f64,
    y: f64,
}

const fn group_kind(kind: GroupKind) -> &'static str {
    match kind {
        GroupKind::Repository => "repository",
        GroupKind::Project => "project",
        GroupKind::Folder => "folder",
        GroupKind::File => "file",
        GroupKind::Unlocated => "unlocated",
    }
}

const fn step_token(step: InitialCutStep) -> &'static str {
    match step {
        InitialCutStep::Full => "full",
        InitialCutStep::OverBudget => "over-budget",
        InitialCutStep::Structural => "structural",
        InitialCutStep::Fallback => "fallback",
    }
}

fn group_view<'a>(index: &'a OverviewIndex, layout: &OverviewLayout, g: usize) -> GroupView<'a> {
    let group = &index.groups[g];
    let c = &group.counts;
    GroupView {
        id: &group.id,
        index: group.index,
        parent: group.parent.map(|p| index.groups[p].id.as_str()),
        depth: group.depth,
        kind: group_kind(group.kind),
        path: &group.path,
        label: &group.label,
        basis: group.basis.as_ref().map(|b| BasisWire {
            rule: b.rule,
            files: &b.files,
            nested: b.nested,
        }),
        structural: group.structural.then_some(true),
        root_manifests: group.root_manifests.as_deref(),
        test: group.test,
        region: layout.regions[g],
        counts: CountsWire {
            parts: c.parts.into(),
            coverage: c.coverage.into(),
            residual: ResidualWire {
                files_read: c.residual_files_read.into(),
            },
            languages: c.languages.into(),
            requests: c.requests.into(),
            diagnostics: c.diagnostics.into(),
            child_groups: c.child_groups,
            revealed: c.revealed,
        },
    }
}

/// Every group, serialised one at a time from the index.
struct GroupsView<'a> {
    index: &'a OverviewIndex,
    layout: &'a OverviewLayout,
}

impl Serialize for GroupsView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.index.groups.len()))?;
        for g in 0..self.index.groups.len() {
            seq.serialize_element(&group_view(self.index, self.layout, g))?;
        }
        seq.end()
    }
}

/// Every node, sorted by `NodeId`, with its overview coordinates.
struct NodesView<'a> {
    index: &'a OverviewIndex,
    layout: &'a OverviewLayout,
}

impl Serialize for NodesView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.index.nodes.len()))?;
        for (node, point) in self.index.nodes.iter().zip(&self.layout.symbols) {
            seq.serialize_element(&NodeView {
                id: node.id,
                group: &self.index.groups[node.group].id,
                test: node.test,
                x: point.x,
                y: point.y,
            })?;
        }
        seq.end()
    }
}

/// Every named file and its group's id, sorted by path.
struct FileGroupView<'a> {
    index: &'a OverviewIndex,
}

impl Serialize for FileGroupView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.index.files.len()))?;
        for (path, g) in &self.index.files {
            seq.serialize_element(&(path.as_str(), self.index.groups[*g].id.as_str()))?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct RulesWire {
    boundary: &'static str,
    tests: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryOnlyWire {
    orm_ambiguous: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InitialCutWire<'a> {
    expanded: &'a [GroupIndex],
    budget: usize,
    child_threshold: usize,
    floor: usize,
    over_budget: bool,
    elements: usize,
    step: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LimitsWire {
    max_cut_elements: usize,
    start_set_ceiling: usize,
    max_members_page: usize,
    max_cut_relationships: usize,
    max_request_target: usize,
    max_tree_bytes: usize,
}

/// `OverviewTree`, 13.1 §3.2 plus R-6's `limits`, as borrowed views.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OverviewTree<'a> {
    schema: &'static str,
    analysis: AnalysisId,
    rules: RulesWire,
    calibrated: bool,
    coverage: CoverageWire,
    repository_only: RepositoryOnlyWire,
    groups: GroupsView<'a>,
    nodes: NodesView<'a>,
    file_group: FileGroupView<'a>,
    initial_cut: InitialCutWire<'a>,
    limits: LimitsWire,
    extent: f64,
}

/// A writer that keeps nothing, counts bytes, and fails at the first write
/// that would take the total past `limit`.
struct LimitedCount {
    bytes: usize,
    limit: usize,
    over: bool,
}

impl std::io::Write for LimitedCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.limit - self.bytes {
            self.over = true;
            return Err(std::io::Error::other("over the tree limit"));
        }
        self.bytes += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A lower bound on the serialised tree, from its counts alone: O(1).
///
/// Each entry but the last of an array is followed by a comma, and the
/// document's braces and keys outweigh the two missing ones, so counting a
/// comma per entry still never exceeds the real length.
#[must_use]
pub const fn overview_tree_lower_bound(groups: usize, nodes: usize) -> usize {
    groups
        .saturating_mul(MIN_GROUP_ENTRY)
        .saturating_add(nodes.saturating_mul(MIN_NODE_ENTRY))
}

/// The layout must place exactly the tree's groups and nodes, in its order.
fn check_layout(index: &OverviewIndex, layout: &OverviewLayout) -> Result<(), DesktopError> {
    if layout.regions.len() != index.groups.len()
        || layout.symbols.len() != index.nodes.len()
        || index
            .nodes
            .iter()
            .zip(&layout.symbols)
            .any(|(node, point)| node.id != point.id)
    {
        return Err(DesktopError::internal(
            "The overview layout does not match its tree.",
        ));
    }
    Ok(())
}

/// The tree's wire value: borrowed views, nothing serialised yet.
fn tree_wire<'a>(
    index: &'a OverviewIndex,
    layout: &'a OverviewLayout,
    analysis: AnalysisId,
    initial: &'a InitialCut,
    limits: &OverviewLimits,
) -> OverviewTree<'a> {
    OverviewTree {
        schema: TREE_SCHEMA,
        analysis,
        rules: RulesWire {
            boundary: index.boundary_rule,
            tests: index.tests_rule,
        },
        calibrated: cartograph_core::confidence::CALIBRATED,
        coverage: index.root().counts.coverage.into(),
        repository_only: RepositoryOnlyWire {
            orm_ambiguous: index.orm_ambiguous,
        },
        groups: GroupsView { index, layout },
        nodes: NodesView { index, layout },
        file_group: FileGroupView { index },
        initial_cut: InitialCutWire {
            expanded: &initial.expanded,
            budget: initial.budget,
            child_threshold: initial.child_threshold,
            floor: initial.floor,
            over_budget: initial.over_budget,
            elements: initial.elements,
            step: step_token(initial.step),
        },
        limits: LimitsWire {
            max_cut_elements: limits.max_cut_elements,
            start_set_ceiling: limits.start_set_ceiling,
            max_members_page: MAX_MEMBERS_PAGE,
            max_cut_relationships: limits.max_cut_relationships,
            max_request_target: limits.max_request_target,
            max_tree_bytes: limits.max_tree_bytes,
        },
        extent: layout.extent,
    }
}

impl AnalysisSession {
    /// The cheap half of [`AnalysisSession::overview_tree_json`]
    /// (**experimental**, ADR-0025 proposed, R-6): the checks that need no
    /// layout and no serialisation.
    ///
    /// # Errors
    ///
    /// The first failure only: [`DesktopErrorKind::StaleSelection`],
    /// [`DesktopErrorKind::NoOverview`],
    /// [`DesktopErrorKind::RepositoryTooWide`] when the start set exceeds the
    /// ceiling, then [`DesktopErrorKind::OverviewTooLarge`] when the tree's
    /// lower bound already exceeds the byte limit, with that bound as
    /// `bytesAtLeast`.
    pub fn prepare_tree(
        &self,
        analysis: AnalysisId,
        params: InitialCutParams,
        limits: &OverviewLimits,
    ) -> Result<PreparedTree<'_>, DesktopError> {
        let index = self.current_overview(analysis)?;
        let floor = start_set_floor(index);
        if floor > limits.start_set_ceiling {
            return Err(repository_too_wide(floor, limits.start_set_ceiling));
        }
        let lower = overview_tree_lower_bound(index.groups.len(), index.nodes.len());
        if lower > limits.max_tree_bytes {
            return Err(overview_too_large(lower, limits.max_tree_bytes, index));
        }
        Ok(PreparedTree {
            session: self,
            index,
            analysis,
            params,
            limits: *limits,
        })
    }

    /// The overview tree, serialised (**experimental**, ADR-0025 proposed,
    /// R-6): [`AnalysisSession::prepare_tree`], then [`PreparedTree::run`].
    ///
    /// # Errors
    ///
    /// As [`AnalysisSession::prepare_tree`], then as [`PreparedTree::run`].
    pub fn overview_tree_json(
        &self,
        analysis: AnalysisId,
        params: InitialCutParams,
        limits: &OverviewLimits,
    ) -> Result<String, DesktopError> {
        self.prepare_tree(analysis, params, limits)?.run()
    }
}

/// A tree request that passed every cheap check (**experimental**, R-6),
/// from [`AnalysisSession::prepare_tree`].
#[derive(Debug)]
pub struct PreparedTree<'s> {
    session: &'s AnalysisSession,
    index: &'s OverviewIndex,
    analysis: AnalysisId,
    params: InitialCutParams,
    limits: OverviewLimits,
}

impl PreparedTree<'_> {
    /// The expensive half: the layout (once per analysis), the initial cut,
    /// then a count that stops at the byte limit, then, only if the tree
    /// fits, one exact write into a buffer of exactly its size.
    ///
    /// Both passes serialise the same immutable views, so they write the
    /// same bytes. No buffer larger than the limit is ever allocated, and a
    /// refused tree allocates no payload buffer at all.
    ///
    /// # Errors
    ///
    /// [`DesktopErrorKind::OverviewTooLarge`] when the count passes the
    /// limit, with `bytesAtLeast = limit + 1`;
    /// [`DesktopErrorKind::Internal`] if the layout and the tree disagree.
    pub fn run(self) -> Result<String, DesktopError> {
        let Self {
            session,
            index,
            analysis,
            params,
            limits,
        } = self;
        let layout = session.overview_layout(analysis)?;
        check_layout(index, layout)?;
        let initial = index.initial_cut(params);
        let tree = tree_wire(index, layout, analysis, &initial, &limits);

        let mut count = LimitedCount {
            bytes: 0,
            limit: limits.max_tree_bytes,
            over: false,
        };
        if let Err(e) = serde_json::to_writer(&mut count, &tree) {
            return Err(if count.over {
                overview_too_large(
                    limits.max_tree_bytes.saturating_add(1),
                    limits.max_tree_bytes,
                    index,
                )
            } else {
                DesktopError::internal(format!("The overview tree could not be written: {e}."))
            });
        }
        let mut buffer = Vec::with_capacity(count.bytes);
        serde_json::to_writer(&mut buffer, &tree).map_err(|e| {
            DesktopError::internal(format!("The overview tree could not be written: {e}."))
        })?;
        if buffer.len() != count.bytes {
            return Err(DesktopError::internal(
                "The overview tree changed between counting and writing it.",
            ));
        }
        String::from_utf8(buffer)
            .map_err(|_| DesktopError::internal("The overview tree was not valid text."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shortest group entry the wire can hold: every string empty, every
    /// count zero, the shortest kind, every optional field absent.
    fn shortest_group() -> String {
        let zero: SplitCounts = Split::default().into();
        let entry = GroupView {
            id: "",
            index: 0,
            parent: Some(""),
            depth: 0,
            kind: ["repository", "project", "folder", "file", "unlocated"]
                .into_iter()
                .min_by_key(|k| k.len())
                .expect("kinds"),
            path: "",
            label: "",
            basis: None,
            structural: None,
            root_manifests: None,
            test: None,
            region: Region {
                x: 0.0,
                y: 0.0,
                r: 0.0,
            },
            counts: CountsWire {
                parts: zero,
                coverage: Coverage::default().into(),
                residual: ResidualWire { files_read: zero },
                languages: LanguageCounts::default().into(),
                requests: RequestCounts::default().into(),
                diagnostics: zero,
                child_groups: 0,
                revealed: 0,
            },
        };
        let with_parent = serde_json::to_string(&entry).expect("group");
        let without = serde_json::to_string(&GroupView {
            parent: None,
            ..entry
        })
        .expect("group");
        if with_parent.len() <= without.len() {
            with_parent
        } else {
            without
        }
    }

    /// The shortest node entry: node 0, an empty group, the shortest class.
    fn shortest_node() -> String {
        [TestClass::Test, TestClass::NonTest, TestClass::Unknown]
            .into_iter()
            .map(|test| {
                serde_json::to_string(&NodeView {
                    id: NodeId::from_raw(0),
                    group: "",
                    test,
                    x: 0.0,
                    y: 0.0,
                })
                .expect("node")
            })
            .min_by_key(String::len)
            .expect("classes")
    }

    /// Test 30's reference: the served tree is byte for byte the same value
    /// serialised the ordinary, unbounded way, under every limit it fits.
    #[test]
    fn the_served_tree_equals_an_unbounded_serialisation() {
        let root = std::env::temp_dir()
            .join("cartograph-r6-unit")
            .join(format!("reference-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, text).expect("write");
        };
        write("pyproject.toml", "[project]\nname = 'r'\n");
        write(
            "api/app.py",
            "from fastapi import APIRouter\n\nrouter = APIRouter()\n\n\n\
             @router.get('/api/a/')\ndef a():\n    return 1\n",
        );
        write(
            "web/src/c.ts",
            "export function one() {\n  return fetch('/api/a/');\n}\n",
        );
        write(
            "web/src/c.test.ts",
            "export function two() {\n  return fetch('/api/a/');\n}\n",
        );
        let repository = crate::repository::validate(&root).expect("validates");
        let (_, _, session) = crate::session::analyze_with(
            &repository,
            AnalysisId::first(),
            crate::session::AnalysisOptions {
                report: false,
                overview: true,
            },
        )
        .expect("analyses");
        let id = session.id();
        let index = session.overview().expect("built");
        assert!(!index.nodes.is_empty());
        let layout = session.overview_layout(id).expect("layout");
        let params = InitialCutParams::default();
        let initial = index.initial_cut(params);
        let reference = serde_json::to_string(&tree_wire(
            index,
            layout,
            id,
            &initial,
            &OverviewLimits::DEFAULT,
        ))
        .expect("serialises");
        let served = session
            .overview_tree_json(id, params, &OverviewLimits::DEFAULT)
            .expect("served");
        assert_eq!(served, reference);
        assert_eq!(served.capacity(), served.len());
        // At a limit of exactly its own length (same digit count as the
        // default), still the same bytes.
        let exact = OverviewLimits {
            max_tree_bytes: reference.len(),
            ..OverviewLimits::DEFAULT
        };
        let reference = serde_json::to_string(&tree_wire(index, layout, id, &initial, &exact))
            .expect("serialises");
        if reference.len() <= exact.max_tree_bytes {
            assert_eq!(
                session
                    .overview_tree_json(id, params, &exact)
                    .expect("fits"),
                reference
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_minimum_entries_are_the_shortest_serialisable_entries() {
        let group = shortest_group();
        let node = shortest_node();
        assert_eq!(MIN_GROUP_ENTRY, group.len() + 1, "{group}");
        assert_eq!(MIN_NODE_ENTRY, node.len() + 1, "{node}");
    }
}
