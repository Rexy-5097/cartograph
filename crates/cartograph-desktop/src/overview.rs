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
    self, AggregateError, ClassMatrix, Cut, Element, Grouping, KindSummary,
};
use cartograph_pipeline::overview::{
    ContextCounts, GroupIndex, LanguageCounts, OverviewIndex, RequestCounts, Split,
};
use cartograph_pipeline::test_path::TestClass;
use serde::{Deserialize, Serialize};

pub use cartograph_graph::aggregate::{PathClass, TestFilter};
pub use cartograph_graph::layout::overview::{OverviewLayout, OverviewParams, Region, SymbolPoint};
pub use cartograph_pipeline::overview::initial_cut::{
    InitialCut, InitialCutParams, InitialCutStep, PROVISIONAL_BUDGET, PROVISIONAL_CHILD_THRESHOLD,
};

use crate::error::{DesktopError, DesktopErrorKind};
use crate::evidence::{AnalysisId, AnalysisSession, EvidenceRecord, record};

/// The most rows one members page may hold. A larger `limit` is refused,
/// never clamped (13.1 §3.4 (d)).
pub const MAX_MEMBERS_PAGE: usize = 500;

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
        let aggregation = aggregate::aggregate(self.graph(), &grouping, &cut, tests)
            .map_err(|e| DesktopError::internal(format!("The overview cut failed: {e}.")))?;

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

        Ok(CutResult {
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
        })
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

        let members = aggregate::members(self.graph(), &grouping, key.kind, from, to, tests)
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
                    record: record(self.id(), self.graph(), m.edge)?,
                    source_test: m.source,
                    target_test: m.target,
                })
            })
            .collect::<Result<Vec<_>, DesktopError>>()?;

        Ok(MembersPage {
            analysis,
            key: key.clone(),
            tests,
            total,
            offset,
            limit,
            rows,
        })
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
