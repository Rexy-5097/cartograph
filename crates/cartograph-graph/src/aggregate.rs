//! Aggregate relationships over a cut through a grouping of the graph.
//!
//! **Experimental (ADR-0025, proposed; slice R-4).** Nothing here is
//! serialised by any existing payload, and nothing here changes the graph,
//! the flat layout or the scene.
//!
//! # What this answers
//!
//! The Architecture Overview shows the graph through a *cut*: some groups
//! collapsed, some expanded into their children, and some file groups
//! expanded into their symbols. A relationship drawn between two displayed
//! elements is an **aggregate**: a summary of the real symbol-level edges
//! that run between them. It is never a claim of its own. Two groups are
//! related here only because at least one actual edge connects something in
//! one to something in the other (R1). Proximity, names, imports that did not
//! resolve and route candidates create nothing.
//!
//! # The inputs are plain
//!
//! This crate does not depend on the pipeline (ADR-0025 §4). The grouping
//! arrives as a [`Grouping`]: a parent link per group and, per node, its leaf
//! group and its [`PathClass`]. The pipeline's tree and its `path-test/1`
//! classifier produce those; nothing here classifies a path or derives a
//! group. Group indices must follow the caller's group order. The overview's
//! groups are sorted by id, so index order is id order and the endpoint order
//! below is the specification's.
//!
//! # The rules
//!
//! - **R1, existence.** An aggregate exists only when one or more graph edges
//!   of its kind run between its two displayed elements.
//! - **R2, kinds.** Kinds are never merged.
//! - **R3, direction.** `A → B` and `B → A` are separate aggregates.
//! - **R4, counts.** `count` is the number of underlying edges, parallel
//!   edges included, under the current [`TestFilter`]. Distinct sources,
//!   targets and pairs use the same filter.
//! - **R5, internal.** An edge whose endpoints resolve to the same displayed
//!   element is internal: reported per element and kind, never a self-loop.
//! - **R6, conservation.** Per kind, `total = excluded + aggregated +
//!   internal`, and the totals sum to `graph.edge_count()`. Every edge is in
//!   exactly one term.
//! - **R7, mixed cuts.** Elements are groups or symbols, so all four endpoint
//!   pairs occur. Symbol → symbol is `direct`.
//! - **R8, confidence.** A histogram keyed by `(provenance, value)`, read off
//!   each edge. Never averaged, never reduced to one score.
//!
//! # The test filter
//!
//! A relationship is **test-involved** when either endpoint is `test`. Under
//! [`TestFilter::Exclude`] those edges are removed before counting, and they
//! remain visible as `hidden` counts. A key whose every member is hidden is
//! not drawable: it is reported as a [`HiddenRelationship`], which has no
//! count, confidence or `direct` field to draw or rank by.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::fmt;

use cartograph_core::{Edge, EdgeKind, NodeId, Provenance};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use crate::ArchitectureGraph;
use crate::diff::edge_kind_token;

/// A node's class under the test-path rule, as the caller's classifier
/// decided it. Never computed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PathClass {
    /// The node's file is a test path.
    Test,
    /// The node's file is not a test path.
    NonTest,
    /// The node has no file to classify, such as a table.
    Unknown,
}

impl PathClass {
    /// The three classes, in matrix order.
    pub const ALL: [Self; 3] = [Self::Test, Self::NonTest, Self::Unknown];

    const fn index(self) -> usize {
        match self {
            Self::Test => 0,
            Self::NonTest => 1,
            Self::Unknown => 2,
        }
    }

    /// The serialised name: `test`, `non-test` or `unknown`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::NonTest => "non-test",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether test-involved relationships are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TestFilter {
    /// Every relationship is counted; nothing is hidden.
    Include,
    /// Test-involved relationships are removed from every count and reported
    /// as hidden instead (the default, D1).
    Exclude,
}

/// Whether an edge between these classes is test-involved: either endpoint
/// is `test`. `unknown → test` is; `unknown → non-test` is not.
#[must_use]
pub const fn is_test_involved(source: PathClass, target: PathClass) -> bool {
    matches!(source, PathClass::Test) || matches!(target, PathClass::Test)
}

/// Counts by (source class, target class): the nine buckets. Every bucket is
/// always present, so a zero is a measured zero rather than a missing key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClassMatrix([usize; 9]);

impl ClassMatrix {
    /// One count in the bucket for this pair.
    pub const fn add(&mut self, source: PathClass, target: PathClass) {
        self.0[source.index() * 3 + target.index()] += 1;
    }

    /// The count in one bucket.
    #[must_use]
    pub const fn get(&self, source: PathClass, target: PathClass) -> usize {
        self.0[source.index() * 3 + target.index()]
    }

    /// The sum of all nine buckets.
    #[must_use]
    pub fn total(&self) -> usize {
        self.0.iter().sum()
    }

    /// The sum of the five test-involved buckets.
    #[must_use]
    pub fn test_involved(&self) -> usize {
        Self::pairs()
            .filter(|&(s, t)| is_test_involved(s, t))
            .map(|(s, t)| self.get(s, t))
            .sum()
    }

    /// Every pair, in the order the buckets are reported: source class, then
    /// target class, each `test`, `non-test`, `unknown`.
    pub fn pairs() -> impl Iterator<Item = (PathClass, PathClass)> {
        PathClass::ALL
            .into_iter()
            .flat_map(|s| PathClass::ALL.into_iter().map(move |t| (s, t)))
    }

    /// The serialised bucket name, `test>non-test`.
    #[must_use]
    pub fn pair_name(source: PathClass, target: PathClass) -> String {
        format!("{}>{}", source.name(), target.name())
    }
}

impl Serialize for ClassMatrix {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(9))?;
        for (s, t) in Self::pairs() {
            map.serialize_entry(&Self::pair_name(s, t), &self.get(s, t))?;
        }
        map.end()
    }
}

/// Why a grouping, cut or key was refused. Nothing is partially computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AggregateError {
    /// The grouping is not a tree rooted at group 0 whose parents precede
    /// their children.
    MalformedGrouping(String),
    /// A node is listed twice in the grouping.
    DuplicateNode(NodeId),
    /// A graph node has no leaf group, or a key names a node the grouping
    /// does not hold.
    UnmappedNode(NodeId),
    /// A group index that does not exist.
    UnknownGroup(usize),
    /// An expanded group whose parent is not expanded: the first such index.
    NotClosed(usize),
    /// A key's endpoints are equal or one lies inside the other.
    OverlappingEndpoints,
}

impl fmt::Display for AggregateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedGrouping(why) => write!(f, "malformed grouping: {why}"),
            Self::DuplicateNode(id) => write!(f, "node {id} is listed twice"),
            Self::UnmappedNode(id) => write!(f, "node {id} has no group"),
            Self::UnknownGroup(g) => write!(f, "group {g} does not exist"),
            Self::NotClosed(g) => write!(f, "group {g} is expanded but its parent is not"),
            Self::OverlappingEndpoints => f.write_str("the endpoints overlap"),
        }
    }
}

impl std::error::Error for AggregateError {}

/// The grouping a cut is taken through: a tree of groups, and each node's
/// leaf group and class.
#[derive(Debug, Clone)]
pub struct Grouping {
    parents: Vec<Option<usize>>,
    leaves: HashMap<NodeId, (usize, PathClass)>,
    /// Nodes whose leaf is each group, so a cut's size is O(groups).
    leaf_nodes: Vec<usize>,
}

impl Grouping {
    /// A grouping from parent links and node memberships.
    ///
    /// Group 0 is the root and the only group without a parent. Every other
    /// group's parent has a smaller index, which the overview's id order
    /// guarantees (a parent's id is a prefix of its child's).
    ///
    /// # Errors
    ///
    /// [`AggregateError::MalformedGrouping`] if the parents are not such a
    /// tree or a leaf index is out of range; [`AggregateError::DuplicateNode`]
    /// if a node appears twice.
    pub fn new(
        parents: Vec<Option<usize>>,
        leaves: impl IntoIterator<Item = (NodeId, usize, PathClass)>,
    ) -> Result<Self, AggregateError> {
        if parents.first() != Some(&None) {
            return Err(AggregateError::MalformedGrouping(
                "group 0 must be the root".to_owned(),
            ));
        }
        for (i, parent) in parents.iter().enumerate().skip(1) {
            match parent {
                Some(p) if *p < i => {}
                _ => {
                    return Err(AggregateError::MalformedGrouping(format!(
                        "group {i} must have a parent with a smaller index"
                    )));
                }
            }
        }
        let mut map = HashMap::new();
        let mut leaf_nodes = vec![0; parents.len()];
        for (node, leaf, class) in leaves {
            if leaf >= parents.len() {
                return Err(AggregateError::MalformedGrouping(format!(
                    "node {node} names group {leaf}, which does not exist"
                )));
            }
            if map.insert(node, (leaf, class)).is_some() {
                return Err(AggregateError::DuplicateNode(node));
            }
            leaf_nodes[leaf] += 1;
        }
        Ok(Self {
            parents,
            leaves: map,
            leaf_nodes,
        })
    }

    /// How many groups there are.
    #[must_use]
    pub fn group_count(&self) -> usize {
        self.parents.len()
    }

    /// A group's parent; `None` for the root.
    #[must_use]
    pub fn parent(&self, group: usize) -> Option<usize> {
        self.parents.get(group).copied().flatten()
    }

    /// A node's leaf group and class.
    #[must_use]
    pub fn leaf(&self, node: NodeId) -> Option<(usize, PathClass)> {
        self.leaves.get(&node).copied()
    }

    /// Every node with its leaf group and class, in no particular order.
    /// Callers that need an order sort what they read (the overview layout
    /// does).
    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, usize, PathClass)> + '_ {
        self.leaves
            .iter()
            .map(|(&node, &(leaf, class))| (node, leaf, class))
    }

    /// Whether `group` is `ancestor` or lies beneath it.
    #[must_use]
    pub fn within(&self, group: usize, ancestor: usize) -> bool {
        let mut at = Some(group);
        while let Some(g) = at {
            if g == ancestor {
                return true;
            }
            if g < ancestor {
                // Parents have smaller indices, so nothing above `g` can be
                // `ancestor` any more.
                return false;
            }
            at = self.parent(g);
        }
        false
    }

    /// Every group at or beneath `group`, as a membership table.
    fn subtree(&self, group: usize) -> Vec<bool> {
        let mut inside = vec![false; self.parents.len()];
        if group < inside.len() {
            inside[group] = true;
            for g in group + 1..inside.len() {
                if let Some(p) = self.parents[g] {
                    inside[g] = inside[p];
                }
            }
        }
        inside
    }
}

/// Which groups are expanded. The root always is, and every expanded group's
/// parent is expanded too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    expanded: Vec<bool>,
}

impl Cut {
    /// A cut expanding the root and the listed groups.
    ///
    /// # Errors
    ///
    /// [`AggregateError::UnknownGroup`] for an index that does not exist,
    /// checked first; then [`AggregateError::NotClosed`] naming the smallest
    /// expanded index whose parent is not expanded.
    pub fn new(
        grouping: &Grouping,
        expanded: impl IntoIterator<Item = usize>,
    ) -> Result<Self, AggregateError> {
        let mut flags = vec![false; grouping.group_count()];
        if let Some(root) = flags.first_mut() {
            *root = true;
        }
        let mut listed: Vec<usize> = expanded.into_iter().collect();
        listed.sort_unstable();
        listed.dedup();
        if let Some(&bad) = listed.iter().find(|&&g| g >= flags.len()) {
            return Err(AggregateError::UnknownGroup(bad));
        }
        for &g in &listed {
            flags[g] = true;
        }
        for &g in &listed {
            if let Some(p) = grouping.parent(g) {
                if !flags[p] {
                    return Err(AggregateError::NotClosed(g));
                }
            }
        }
        Ok(Self { expanded: flags })
    }

    /// Every group expanded: the analysis at symbol level.
    #[must_use]
    pub fn all(grouping: &Grouping) -> Self {
        Self {
            expanded: vec![true; grouping.group_count()],
        }
    }

    /// Whether a group is expanded.
    #[must_use]
    pub fn is_expanded(&self, group: usize) -> bool {
        self.expanded.get(group).copied().unwrap_or(false)
    }

    /// The expanded groups, in index order, the root included.
    pub fn expanded(&self) -> impl Iterator<Item = usize> + '_ {
        self.expanded
            .iter()
            .enumerate()
            .filter_map(|(g, &on)| on.then_some(g))
    }

    /// For each group, the displayed group that stands for it: itself when it
    /// is displayed, its displayed ancestor when it lies inside a collapsed
    /// group, and `None` when it is expanded.
    fn display(&self, grouping: &Grouping) -> Vec<Option<usize>> {
        let mut shown: Vec<Option<usize>> = vec![None; grouping.group_count()];
        for g in 0..shown.len() {
            if self.expanded[g] {
                continue;
            }
            shown[g] = match grouping.parent(g) {
                Some(p) if self.expanded[p] => Some(g),
                Some(p) => shown[p],
                None => Some(g),
            };
        }
        shown
    }
}

/// One displayed element: a group, or a symbol whose leaf group is expanded.
///
/// The derived order is the specification's endpoint order: groups before
/// symbols, groups by index (which is id order), symbols by `NodeId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Element {
    /// A collapsed group, by index.
    Group(usize),
    /// A symbol: one graph node.
    Symbol(NodeId),
}

/// Resolves nodes to the element that displays them under one cut.
struct Resolver<'a> {
    grouping: &'a Grouping,
    cut: &'a Cut,
    display: Vec<Option<usize>>,
}

impl<'a> Resolver<'a> {
    fn new(grouping: &'a Grouping, cut: &'a Cut) -> Self {
        Self {
            grouping,
            cut,
            display: cut.display(grouping),
        }
    }

    /// The element showing `node`, and the node's class.
    fn resolve(&self, node: NodeId) -> Result<(Element, PathClass), AggregateError> {
        let (leaf, class) = self
            .grouping
            .leaf(node)
            .ok_or(AggregateError::UnmappedNode(node))?;
        let element = if self.cut.is_expanded(leaf) {
            Element::Symbol(node)
        } else {
            // A leaf that is not expanded is displayed or inside a displayed
            // group: the root is always expanded, so a collapsed ancestor
            // exists below it.
            Element::Group(self.display[leaf].ok_or(AggregateError::UnmappedNode(node))?)
        };
        Ok((element, class))
    }
}

/// The displayed elements of a cut, in endpoint order.
#[must_use]
pub fn elements(grouping: &Grouping, cut: &Cut) -> Vec<Element> {
    let mut out: Vec<Element> = (0..grouping.group_count())
        .filter(|&g| !cut.is_expanded(g) && grouping.parent(g).is_some_and(|p| cut.is_expanded(p)))
        .map(Element::Group)
        .collect();
    let mut symbols: Vec<NodeId> = grouping
        .leaves
        .iter()
        .filter(|(_, (leaf, _))| cut.is_expanded(*leaf))
        .map(|(&node, _)| node)
        .collect();
    symbols.sort_unstable();
    out.extend(symbols.into_iter().map(Element::Symbol));
    out
}

/// How many elements a cut displays, in O(groups) and without building them:
/// the unexpanded children of expanded groups, plus the nodes of expanded
/// leaf groups. The check a server makes before aggregating anything.
#[must_use]
pub fn element_count(grouping: &Grouping, cut: &Cut) -> usize {
    (0..grouping.group_count())
        .map(|g| {
            if cut.is_expanded(g) {
                grouping.leaf_nodes[g]
            } else {
                usize::from(grouping.parent(g).is_some_and(|p| cut.is_expanded(p)))
            }
        })
        .sum()
}

/// One bucket of an aggregate's confidence histogram.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ConfidenceBucket {
    /// The analysis that produced these edges, read off each edge.
    pub provenance: Provenance,
    /// The edges' confidence, exactly as stored on each edge.
    pub value: f32,
    /// Derived from `provenance`; never a separate key.
    pub deterministic: bool,
    /// How many visible members have this provenance and value.
    pub count: usize,
}

/// A drawable relationship: at least one visible member.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    /// The relationship kind, never merged with another.
    pub kind: EdgeKind,
    /// Where the members start.
    pub from: Element,
    /// Where they end. Never equal to `from`.
    pub to: Element,
    /// Visible members under the filter. Always at least 1 here.
    pub count: usize,
    /// Members the filter removed: `test_involved` under exclude, else 0.
    pub hidden: usize,
    /// Members with either endpoint `test`, whatever the filter.
    pub test_involved: usize,
    /// The visible members by class pair; sums to `count`.
    pub classes: ClassMatrix,
    /// The hidden members by class pair; sums to `hidden`.
    pub hidden_classes: ClassMatrix,
    /// Distinct source nodes among the visible members.
    pub distinct_sources: usize,
    /// Distinct target nodes among the visible members.
    pub distinct_targets: usize,
    /// Distinct (source, target) pairs among the visible members.
    pub distinct_pairs: usize,
    /// The visible members by `(provenance, value)`: provenance name
    /// ascending, then value descending. Sums to `count`.
    pub confidence: Vec<ConfidenceBucket>,
    /// Both endpoints are symbols.
    pub direct: bool,
}

/// A key whose every member the filter removed. **Not** a dependency claim:
/// nothing here can be drawn or ranked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenRelationship {
    /// The relationship kind.
    pub kind: EdgeKind,
    /// Where the members start.
    pub from: Element,
    /// Where they end.
    pub to: Element,
    /// The members removed: all of them. At least 1.
    pub hidden: usize,
    /// The hidden members by class pair; sums to `hidden`.
    pub hidden_classes: ClassMatrix,
}

/// Relationships inside one displayed element, of one kind. Never a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalEntry {
    /// The element both endpoints resolve to.
    pub element: Element,
    /// The relationship kind.
    pub kind: EdgeKind,
    /// Visible members.
    pub count: usize,
    /// Members the filter removed.
    pub hidden: usize,
    /// Members with either endpoint `test`.
    pub test_involved: usize,
    /// The visible members by class pair.
    pub classes: ClassMatrix,
    /// The hidden members by class pair.
    pub hidden_classes: ClassMatrix,
}

/// Per-kind conservation: `total = excluded + aggregated + internal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindSummary {
    /// The kind.
    pub kind: EdgeKind,
    /// Graph edges of this kind, whole analysis, unfiltered.
    pub total: usize,
    /// Of those, the test-involved ones; independent of filter and cut.
    pub test_involved: usize,
    /// Removed by the filter.
    pub excluded: usize,
    /// Visible members of aggregates of this kind.
    pub aggregated: usize,
    /// Visible members of internal entries of this kind.
    pub internal: usize,
}

/// Everything one cut shows about relationships.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregation {
    /// The displayed elements, in endpoint order.
    pub elements: Vec<Element>,
    /// Drawable relationships, in key order.
    pub aggregates: Vec<Aggregate>,
    /// Keys every member of which the filter removed, in key order. Always
    /// empty under [`TestFilter::Include`].
    pub hidden_relationships: Vec<HiddenRelationship>,
    /// Relationships inside one element, by (element, kind).
    pub internal: Vec<InternalEntry>,
    /// Every kind present in the graph, in kind order.
    pub per_kind: Vec<KindSummary>,
}

/// The kind order: the serialised name, then the variant name, which only
/// matters for kinds added after this was written.
fn kind_order(kind: EdgeKind) -> (&'static str, String) {
    (edge_kind_token(kind), format!("{kind:?}"))
}

#[derive(Default)]
struct Members {
    count: usize,
    hidden: usize,
    test_involved: usize,
    classes: ClassMatrix,
    hidden_classes: ClassMatrix,
}

impl Members {
    /// Counts one edge, returning whether it is visible under the filter.
    fn add(&mut self, source: PathClass, target: PathClass, filter: TestFilter) -> bool {
        let involved = is_test_involved(source, target);
        if involved {
            self.test_involved += 1;
        }
        if involved && filter == TestFilter::Exclude {
            self.hidden += 1;
            self.hidden_classes.add(source, target);
            false
        } else {
            self.count += 1;
            self.classes.add(source, target);
            true
        }
    }
}

#[derive(Default)]
struct Pending {
    members: Members,
    sources: BTreeSet<NodeId>,
    targets: BTreeSet<NodeId>,
    pairs: BTreeSet<(NodeId, NodeId)>,
    /// Keyed by the confidence's bits: the value as stored, never rounded.
    confidence: HashMap<(Provenance, u32), usize>,
}

/// The relationships a cut displays, from every edge of the graph.
///
/// One pass over the edges: each is resolved to its two displayed elements,
/// classified, filtered, and counted in exactly one of excluded, internal or
/// aggregated. Every output list is sorted explicitly, so neither the
/// graph's edge order nor any hash order reaches the result.
///
/// # Errors
///
/// [`AggregateError::UnmappedNode`] if an edge touches a node the grouping
/// does not hold. Nothing is returned in part.
pub fn aggregate(
    graph: &ArchitectureGraph,
    grouping: &Grouping,
    cut: &Cut,
    filter: TestFilter,
) -> Result<Aggregation, AggregateError> {
    aggregate_with(graph, grouping, cut, filter, &Unlimited).map_err(|stop| match stop {
        Stop::Error(error) => error,
        Stop::Over(never) => match never {},
    })
}

/// [`aggregate`], refusing as soon as the cut's relationship entries would
/// exceed `limit`.
///
/// An entry is a cross-element key, which becomes exactly one aggregate or
/// one hidden relationship, or an internal `(element, kind)` entry. So the
/// count is `aggregates + hidden_relationships + internal`, whatever the
/// filter. It only grows as edges are read, so the first entry beyond
/// `limit` proves the whole cut is over it: the decision is exactly the one
/// a full aggregation followed by a count would make.
///
/// An accepted result is exactly [`aggregate`]'s. A refused one allocates no
/// entry beyond the limit and returns no partial data.
///
/// # Errors
///
/// - [`WithinError::Aggregate`] with exactly the error [`aggregate`] returns
///   for the same input. A defect anywhere in the graph is reported even
///   when the limit is passed first: after stopping, the remaining edges are
///   still resolved, without counting.
/// - [`WithinError::TooManyEntries`] when the entries exceed `limit`, with
///   `at_least = limit + 1`: where counting stopped, never a total.
pub fn aggregate_within(
    graph: &ArchitectureGraph,
    grouping: &Grouping,
    cut: &Cut,
    filter: TestFilter,
    limit: usize,
) -> Result<Aggregation, WithinError> {
    aggregate_with(graph, grouping, cut, filter, &AtMost(limit)).map_err(|stop| match stop {
        Stop::Error(error) => WithinError::Aggregate(error),
        Stop::Over(over) => WithinError::TooManyEntries(over),
    })
}

/// Proof that a cut has more relationship entries than a limit allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyEntries {
    /// The count reached when counting stopped: always `limit + 1`. A lower
    /// bound on the cut's entries, never their total.
    pub at_least: usize,
    /// The limit that was passed.
    pub limit: usize,
}

/// Why [`aggregate_within`] returned no aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithinError {
    /// The error [`aggregate`] returns for the same input.
    Aggregate(AggregateError),
    /// More relationship entries than the limit allows.
    TooManyEntries(TooManyEntries),
}

impl fmt::Display for WithinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aggregate(error) => error.fmt(f),
            Self::TooManyEntries(over) => write!(
                f,
                "more than {} relationship entries (at least {})",
                over.limit, over.at_least
            ),
        }
    }
}

impl std::error::Error for WithinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Aggregate(error) => Some(error),
            Self::TooManyEntries(_) => None,
        }
    }
}

/// How many relationship entries one aggregation may create.
trait EntryBudget {
    /// What passing the budget yields: uninhabited when it cannot happen.
    type Over;

    /// Called before an entry is created, with the count it would make.
    fn admit(&self, entries: usize) -> Result<(), Self::Over>;
}

/// [`aggregate`]'s budget. Its `Over` is uninhabited, so the check compiles
/// away and [`aggregate`] gains no error path.
struct Unlimited;

impl EntryBudget for Unlimited {
    type Over = std::convert::Infallible;

    #[inline]
    fn admit(&self, _entries: usize) -> Result<(), Self::Over> {
        Ok(())
    }
}

/// [`aggregate_within`]'s budget: at most `.0` entries.
struct AtMost(usize);

impl EntryBudget for AtMost {
    type Over = TooManyEntries;

    #[inline]
    fn admit(&self, entries: usize) -> Result<(), TooManyEntries> {
        if entries > self.0 {
            Err(TooManyEntries {
                at_least: entries,
                limit: self.0,
            })
        } else {
            Ok(())
        }
    }
}

/// Why the shared loop stopped without a result.
enum Stop<O> {
    /// A defect in the input, as [`aggregate`] reports it.
    Error(AggregateError),
    /// The budget was passed.
    Over(O),
}

/// The one aggregation loop behind [`aggregate`] and [`aggregate_within`].
///
/// The budget is consulted only when an entry would be created, never when
/// an existing one is updated, so entries are counted one at a time and a
/// refusal stops at exactly the first entry beyond the budget.
fn aggregate_with<B: EntryBudget>(
    graph: &ArchitectureGraph,
    grouping: &Grouping,
    cut: &Cut,
    filter: TestFilter,
    budget: &B,
) -> Result<Aggregation, Stop<B::Over>> {
    let resolver = Resolver::new(grouping, cut);
    let mut keys: HashMap<(EdgeKind, Element, Element), Pending> = HashMap::new();
    let mut inside: HashMap<(Element, EdgeKind), Members> = HashMap::new();
    let mut kinds: HashMap<EdgeKind, KindSummary> = HashMap::new();
    let mut over = None;

    let mut edges = graph.edges();
    for edge in edges.by_ref() {
        let (from, source) = resolver.resolve(edge.source()).map_err(Stop::Error)?;
        let (to, target) = resolver.resolve(edge.target()).map_err(Stop::Error)?;
        let kind = edge.kind();
        let summary = kinds.entry(kind).or_insert(KindSummary {
            kind,
            total: 0,
            test_involved: 0,
            excluded: 0,
            aggregated: 0,
            internal: 0,
        });
        summary.total += 1;
        if is_test_involved(source, target) {
            summary.test_involved += 1;
        }

        let entries = keys.len() + inside.len();

        if from == to {
            let entry = match inside.entry((from, kind)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => match budget.admit(entries + 1) {
                    Ok(()) => entry.insert(Members::default()),
                    Err(passed) => {
                        over = Some(passed);
                        break;
                    }
                },
            };
            if entry.add(source, target, filter) {
                summary.internal += 1;
            } else {
                summary.excluded += 1;
            }
            continue;
        }

        let pending = match keys.entry((kind, from, to)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => match budget.admit(entries + 1) {
                Ok(()) => entry.insert(Pending::default()),
                Err(passed) => {
                    over = Some(passed);
                    break;
                }
            },
        };
        if pending.members.add(source, target, filter) {
            summary.aggregated += 1;
            pending.sources.insert(edge.source());
            pending.targets.insert(edge.target());
            pending.pairs.insert((edge.source(), edge.target()));
            *pending
                .confidence
                .entry((edge.provenance(), edge.confidence().get().to_bits()))
                .or_default() += 1;
        } else {
            summary.excluded += 1;
        }
    }

    if let Some(passed) = over {
        // Nothing partial survives: the maps go before the rest is read.
        drop((keys, inside, kinds));
        return Err(match first_unmapped(&resolver, edges) {
            Some(error) => Stop::Error(error),
            None => Stop::Over(passed),
        });
    }

    let mut aggregates = Vec::new();
    let mut hidden_relationships = Vec::new();
    for ((kind, from, to), pending) in keys {
        match pending.finish(kind, from, to) {
            Ok(aggregate) => aggregates.push(aggregate),
            Err(hidden) => hidden_relationships.push(hidden),
        }
    }
    aggregates.sort_by(|a, b| {
        kind_order(a.kind)
            .cmp(&kind_order(b.kind))
            .then_with(|| (a.from, a.to).cmp(&(b.from, b.to)))
    });
    hidden_relationships.sort_by(|a, b| {
        kind_order(a.kind)
            .cmp(&kind_order(b.kind))
            .then_with(|| (a.from, a.to).cmp(&(b.from, b.to)))
    });

    let mut per_kind: Vec<KindSummary> = kinds.into_values().collect();
    per_kind.sort_by(|a, b| kind_order(a.kind).cmp(&kind_order(b.kind)));

    Ok(Aggregation {
        elements: elements(grouping, cut),
        aggregates,
        hidden_relationships,
        internal: finish_internal(inside),
        per_kind,
    })
}

/// After an early stop: the first defect among the edges not yet read, in
/// the order [`aggregate`] would meet it, so the guard never masks one.
fn first_unmapped<'g>(
    resolver: &Resolver<'_>,
    rest: impl Iterator<Item = &'g Edge>,
) -> Option<AggregateError> {
    for edge in rest {
        if let Err(error) = resolver.resolve(edge.source()) {
            return Some(error);
        }
        if let Err(error) = resolver.resolve(edge.target()) {
            return Some(error);
        }
    }
    None
}

impl Pending {
    /// A drawable aggregate when any member is visible; otherwise the hidden
    /// relationship, which carries nothing that could be drawn.
    fn finish(
        self,
        kind: EdgeKind,
        from: Element,
        to: Element,
    ) -> Result<Aggregate, HiddenRelationship> {
        let members = self.members;
        if members.count == 0 {
            return Err(HiddenRelationship {
                kind,
                from,
                to,
                hidden: members.hidden,
                hidden_classes: members.hidden_classes,
            });
        }
        let mut confidence: Vec<ConfidenceBucket> = self
            .confidence
            .into_iter()
            .map(|((provenance, bits), count)| ConfidenceBucket {
                provenance,
                value: f32::from_bits(bits),
                deterministic: provenance.is_deterministic(),
                count,
            })
            .collect();
        confidence.sort_by(|a, b| {
            a.provenance
                .to_string()
                .cmp(&b.provenance.to_string())
                .then_with(|| b.value.total_cmp(&a.value))
        });
        Ok(Aggregate {
            kind,
            from,
            to,
            count: members.count,
            hidden: members.hidden,
            test_involved: members.test_involved,
            classes: members.classes,
            hidden_classes: members.hidden_classes,
            distinct_sources: self.sources.len(),
            distinct_targets: self.targets.len(),
            distinct_pairs: self.pairs.len(),
            confidence,
            direct: matches!((from, to), (Element::Symbol(_), Element::Symbol(_))),
        })
    }
}

/// Internal entries in (element, kind) order.
fn finish_internal(inside: HashMap<(Element, EdgeKind), Members>) -> Vec<InternalEntry> {
    let mut internal: Vec<InternalEntry> = inside
        .into_iter()
        .map(|((element, kind), m)| InternalEntry {
            element,
            kind,
            count: m.count,
            hidden: m.hidden,
            test_involved: m.test_involved,
            classes: m.classes,
            hidden_classes: m.hidden_classes,
        })
        .collect();
    internal.sort_by(|a, b| {
        a.element
            .cmp(&b.element)
            .then_with(|| kind_order(a.kind).cmp(&kind_order(b.kind)))
    });
    internal
}

/// One underlying edge of a key, with its endpoint classes.
#[derive(Debug, Clone, Copy)]
pub struct Member<'g> {
    /// The edge, exactly as the graph holds it.
    pub edge: &'g Edge,
    /// The source node's class.
    pub source: PathClass,
    /// The target node's class.
    pub target: PathClass,
}

/// The edges behind a key `(kind, from, to)`, in a total order, under the
/// filter.
///
/// The key does not depend on a cut: `from` and `to` name any two disjoint
/// elements, and an edge belongs when its source lies in `from` and its
/// target in `to`. For a key a cut displays, these are exactly the members
/// [`aggregate`] counted.
///
/// One pass over the graph's edges, never a lookup per member
/// ([`ArchitectureGraph::edge`] is a linear scan). The order is the edge's
/// observed location (file, line, column with none as 0), then the target
/// node's file (none first), the target `NodeId`, and the `EdgeId`, which is
/// unique, so the order is total.
///
/// # Errors
///
/// - [`AggregateError::UnknownGroup`] for a group that does not exist;
/// - [`AggregateError::UnmappedNode`] for a symbol the grouping does not
///   hold;
/// - [`AggregateError::OverlappingEndpoints`] when the endpoints are equal or
///   one lies inside the other.
pub fn members<'g>(
    graph: &'g ArchitectureGraph,
    grouping: &Grouping,
    kind: EdgeKind,
    from: Element,
    to: Element,
    filter: TestFilter,
) -> Result<Vec<Member<'g>>, AggregateError> {
    let side = |element: Element| -> Result<Side, AggregateError> {
        match element {
            Element::Group(g) if g < grouping.group_count() => Ok(Side::Group(grouping.subtree(g))),
            Element::Group(g) => Err(AggregateError::UnknownGroup(g)),
            Element::Symbol(n) => grouping
                .leaf(n)
                .map(|(leaf, _)| Side::Symbol(n, leaf))
                .ok_or(AggregateError::UnmappedNode(n)),
        }
    };
    let source_side = side(from)?;
    let target_side = side(to)?;
    if source_side.overlaps(&target_side, from, to) {
        return Err(AggregateError::OverlappingEndpoints);
    }

    let mut selected = Vec::new();
    for edge in graph.edges().filter(|e| e.kind() == kind) {
        let Some((source_leaf, source)) = grouping.leaf(edge.source()) else {
            return Err(AggregateError::UnmappedNode(edge.source()));
        };
        let Some((target_leaf, target)) = grouping.leaf(edge.target()) else {
            return Err(AggregateError::UnmappedNode(edge.target()));
        };
        if !source_side.holds(edge.source(), source_leaf)
            || !target_side.holds(edge.target(), target_leaf)
        {
            continue;
        }
        if filter == TestFilter::Exclude && is_test_involved(source, target) {
            continue;
        }
        selected.push(Member {
            edge,
            source,
            target,
        });
    }

    let target_file = |m: &Member<'_>| {
        graph
            .node(m.edge.target())
            .and_then(|n| n.location())
            .map(|l| l.file().to_owned())
    };
    let mut keyed: Vec<(MemberKey, Member<'g>)> = selected
        .into_iter()
        .map(|m| {
            let location = m.edge.location();
            (
                MemberKey {
                    file: location.file().to_owned(),
                    line: location.line(),
                    column: location.column().unwrap_or(0),
                    target_file: target_file(&m),
                    target: m.edge.target(),
                    edge: m.edge.id(),
                },
                m,
            )
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(keyed.into_iter().map(|(_, m)| m).collect())
}

/// The member order (13.1 §3.4).
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct MemberKey {
    file: String,
    line: u32,
    column: u32,
    target_file: Option<String>,
    target: NodeId,
    edge: cartograph_core::EdgeId,
}

/// One end of a members key.
enum Side {
    /// A group, as the set of groups at or beneath it.
    Group(Vec<bool>),
    /// A symbol, with its leaf group.
    Symbol(NodeId, usize),
}

impl Side {
    fn holds(&self, node: NodeId, leaf: usize) -> bool {
        match self {
            Self::Group(inside) => inside[leaf],
            Self::Symbol(id, _) => *id == node,
        }
    }

    /// Whether the two ends share a node: equal, or one inside the other.
    fn overlaps(&self, other: &Self, from: Element, to: Element) -> bool {
        if from == to {
            return true;
        }
        match (self, other) {
            (Self::Group(a), Self::Group(b)) => {
                // Two subtrees overlap only when one contains the other's
                // root, so either set holding the other's root is enough.
                let (Element::Group(fg), Element::Group(tg)) = (from, to) else {
                    return false;
                };
                a[tg] || b[fg]
            }
            (Self::Group(inside), Self::Symbol(_, leaf))
            | (Self::Symbol(_, leaf), Self::Group(inside)) => inside[*leaf],
            (Self::Symbol(..), Self::Symbol(..)) => false,
        }
    }
}
