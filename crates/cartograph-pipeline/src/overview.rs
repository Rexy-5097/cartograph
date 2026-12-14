//! The Architecture Overview's group tree: which group every node, request,
//! diagnostic and read file belongs to, and what each group holds.
//!
//! **Experimental (ADR-0025, proposed; slice R-3).** Nothing here is
//! serialised, and no client payload changes because it exists. The desktop
//! session builds it only when asked to (`cartograph-desktop`, behind an
//! explicit option) and keeps it beside the graph; the routes that will serve
//! it, the aggregation over cuts and the overview layout are later slices.
//!
//! # The tree
//!
//! ```text
//! Repository "/"                       always present
//!  ├─ Project | Folder  "/path"         projects by manifest-path/1; folders by named files or project branches
//!  │   ├─ Project (nested) | Folder …
//!  │   │   └─ File  "/path/file.py"     named files only
//!  │   │        └─ (nodes)              scene nodes, by NodeId
//!  │   └─ (residual)                    read files with nothing named: a count, not a group
//!  └─ <Kind>  "<table>"                 nodes with no location, one group per kind
//! ```
//!
//! Every rule below reads facts the analysis already holds. Nothing is
//! inferred: a project is a folder holding `package.json` or `pyproject.toml`,
//! never an "application", and nothing here decides whether anything is built
//! or deployed.
//!
//! - **G1, named files.** A file is *named* when the analysis attaches
//!   something to it: a node's location, a request decision's client file, a
//!   route candidate's file, or a diagnostic's file. Every named file is a
//!   [`GroupKind::File`] group.
//! - **G2, existence.** A project exists when a **read** file lies under it,
//!   so a project whose files hold nothing named is shown *hollow* (owner
//!   decision D11). A manifest folder with no read file under it is not a
//!   group. An ordinary folder exists when either
//!   (a) a named file lies under it, or
//!   (b) two or more of its immediate sub-folders each lead to a project
//!   group, at any depth (R-3.2, policy "B2").
//!   A folder that exists by (b) alone is [`Group::structural`]: it has no
//!   named file beneath it. Several projects down one sub-folder count as one
//!   branch, and a single project-bearing sub-folder creates nothing: that
//!   project's label carries the path instead (`clients/python`).
//! - **G3, chain merge.** An ordinary folder whose only child group is another
//!   ordinary folder merges into that child, which keeps its own, deepest,
//!   path. A folder holding a named file of its own has a file child, so it
//!   never merges. Projects never merge in either direction: a project is
//!   always its own group, and a folder whose only child is a project stays.
//!   A structural folder has a distinct child group in each of its two or
//!   more branches, so it never merges into a child.
//! - **G4, membership.** A located node belongs to its file's group, an
//!   unlocated one to its kind's group. A request decision and a diagnostic
//!   belong to their file's group. A route candidate names its file (G1) but
//!   is counted nowhere: it stays inside its decision.
//! - **G5, residual.** A read file that is not named counts in
//!   `residual.files_read` of its deepest group ancestor, so coverage
//!   conserves.
//! - **G6, identity.** Ids come from paths: `/` for the repository, `/` plus
//!   the repository-relative path for projects, folders and files (a merged
//!   chain takes its deepest path), and `<kind>` for an unlocated group. Never
//!   a `NodeId`, a walk order or a hash order. Groups are sorted by id.
//!
//! # The partition
//!
//! Every node, request decision and diagnostic has exactly one leaf group, and
//! every read file exactly one *home*: its file group when it is named,
//! otherwise the group whose residual counts it. A group's counts are the sum
//! of its own home counts and its children's counts, so for any cut through
//! the tree, the displayed groups (and the displayed symbols, for nodes) plus
//! the [`ContextCounts`] of the expanded ones account for every item exactly
//! once. A folder-level group's context is its residual; a file group's is
//! its own file, requests and diagnostics (R-4, 13.1 §14.2).
//!
//! Test classes come from [`crate::test_path`] (`path-test/1`): a read file's
//! class is its [`ReadFile::test`], and a node, request or diagnostic takes
//! its file's class. A node with no location is `unknown`. Languages come from
//! [`crate::map::language_family`]. Neither is decided again here.

use std::collections::{BTreeMap, BTreeSet};

use cartograph_core::{NodeId, NodeKind};
use cartograph_parser::model::ParseStatus;
use cartograph_resolver::MatchStatus;

use crate::discovery::{MANIFEST_RULE, ManifestInventory};
use crate::pipeline::{Analysis, ReadFile};
use crate::test_path::{self, TEST_PATH_RULE, TestClass};

/// The first screen (**experimental**, R-5): 13.1 §6 with rules A and C.
pub mod initial_cut;

/// The position of a group in [`OverviewIndex::groups`], which is sorted by
/// id. Scoped to one analysis.
pub type GroupIndex = usize;

/// What a group is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GroupKind {
    /// The analysed folder: always the root, never a project.
    Repository,
    /// A folder holding `package.json` or `pyproject.toml`, with at least one
    /// read file under it (`manifest-path/1`).
    Project,
    /// Any other folder with a named file under it.
    Folder,
    /// A named file.
    File,
    /// The nodes of one kind that have no location, such as tables.
    Unlocated,
}

/// A count split by `path-test/1` class.
///
/// `test + non_test + unknown == total`, always: every count is added through
/// [`Split::add`], which keeps the four in step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Split {
    /// Everything counted.
    pub total: usize,
    /// In test paths.
    pub test: usize,
    /// Not in test paths.
    pub non_test: usize,
    /// With no path to classify.
    pub unknown: usize,
}

impl Split {
    /// Counts one item of the given class.
    pub const fn add(&mut self, class: TestClass) {
        self.total += 1;
        match class {
            TestClass::Test => self.test += 1,
            TestClass::NonTest => self.non_test += 1,
            TestClass::Unknown => self.unknown += 1,
        }
    }

    /// Adds another split, component by component.
    pub const fn absorb(&mut self, other: &Self) {
        self.total += other.total;
        self.test += other.test;
        self.non_test += other.non_test;
        self.unknown += other.unknown;
    }

    /// Whether the three classes sum to the total.
    #[must_use]
    pub const fn is_consistent(&self) -> bool {
        self.test + self.non_test + self.unknown == self.total
    }
}

/// File coverage under a group. Never filtered by test class.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Read files: discovered and opened by the parser, failed ones included.
    /// At the repository, equal to `Totals.files`.
    pub files_read: Split,
    /// Read files the parser marked [`ParseStatus::Failed`]. At the
    /// repository, equal to `Totals.files_failed`.
    pub files_failed: Split,
    /// Distinct files holding at least one node.
    pub files_with_parts: Split,
    /// Distinct files with at least one diagnostic. At the repository, equal
    /// to `Totals.files_with_diagnostics`.
    pub files_with_diagnostics: Split,
}

impl Coverage {
    const fn absorb(&mut self, other: &Self) {
        self.files_read.absorb(&other.files_read);
        self.files_failed.absorb(&other.files_failed);
        self.files_with_parts.absorb(&other.files_with_parts);
        self.files_with_diagnostics
            .absorb(&other.files_with_diagnostics);
    }
}

/// Read files under a group by [`crate::map::language_family`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LanguageCounts {
    /// The `"ts"` family: TypeScript and TSX.
    pub ts: usize,
    /// The `"py"` family.
    pub py: usize,
    /// Any other family: a language the parser reads but the family rule does
    /// not name yet.
    pub other: usize,
}

impl LanguageCounts {
    fn add(&mut self, family: &str) {
        match family {
            "ts" => self.ts += 1,
            "py" => self.py += 1,
            _ => self.other += 1,
        }
    }

    const fn absorb(&mut self, other: &Self) {
        self.ts += other.ts;
        self.py += other.py;
        self.other += other.other;
    }

    /// Every file counted.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.ts + self.py + self.other
    }
}

/// A request decision's status, as the resolver decided it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RequestStatus {
    /// Matched exactly.
    Exact,
    /// Matched strongly.
    Strong,
    /// Rival candidates, so no edge.
    Ambiguous,
    /// No compatible route.
    NoMatch,
    /// Outside the supported subset.
    Unsupported,
    /// A status the resolver adds later. Always zero today; it exists so a
    /// new status is counted rather than dropped from the partition.
    Other,
}

impl From<MatchStatus> for RequestStatus {
    fn from(status: MatchStatus) -> Self {
        match status {
            MatchStatus::Exact => Self::Exact,
            MatchStatus::Strong => Self::Strong,
            MatchStatus::Ambiguous => Self::Ambiguous,
            MatchStatus::NoMatch => Self::NoMatch,
            MatchStatus::Unsupported => Self::Unsupported,
            _ => Self::Other,
        }
    }
}

/// Request decisions under a group, by status, each split by the class of the
/// decision's client file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestCounts {
    /// `exact`.
    pub exact: Split,
    /// `strong`.
    pub strong: Split,
    /// `ambiguous`.
    pub ambiguous: Split,
    /// `no-match`.
    pub no_match: Split,
    /// `unsupported`.
    pub unsupported: Split,
    /// A status added to the resolver after this was written; zero today.
    pub other: Split,
}

impl RequestCounts {
    const fn slot(&mut self, status: RequestStatus) -> &mut Split {
        match status {
            RequestStatus::Exact => &mut self.exact,
            RequestStatus::Strong => &mut self.strong,
            RequestStatus::Ambiguous => &mut self.ambiguous,
            RequestStatus::NoMatch => &mut self.no_match,
            RequestStatus::Unsupported => &mut self.unsupported,
            RequestStatus::Other => &mut self.other,
        }
    }

    /// The count for one status.
    #[must_use]
    pub const fn get(&self, status: RequestStatus) -> Split {
        match status {
            RequestStatus::Exact => self.exact,
            RequestStatus::Strong => self.strong,
            RequestStatus::Ambiguous => self.ambiguous,
            RequestStatus::NoMatch => self.no_match,
            RequestStatus::Unsupported => self.unsupported,
            RequestStatus::Other => self.other,
        }
    }

    const fn absorb(&mut self, other: &Self) {
        self.exact.absorb(&other.exact);
        self.strong.absorb(&other.strong);
        self.ambiguous.absorb(&other.ambiguous);
        self.no_match.absorb(&other.no_match);
        self.unsupported.absorb(&other.unsupported);
        self.other.absorb(&other.other);
    }

    /// Every decision, whatever its status.
    #[must_use]
    pub const fn total(&self) -> Split {
        let mut all = Split {
            total: 0,
            test: 0,
            non_test: 0,
            unknown: 0,
        };
        all.absorb(&self.exact);
        all.absorb(&self.strong);
        all.absorb(&self.ambiguous);
        all.absorb(&self.no_match);
        all.absorb(&self.unsupported);
        all.absorb(&self.other);
        all
    }
}

/// What one group holds. Every figure but `residual`, `child_groups` and
/// `revealed` is over the whole subtree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupCounts {
    /// Nodes under the group. `unknown` counts nodes with no location.
    pub parts: Split,
    /// File coverage under the group, residual files included.
    pub coverage: Coverage,
    /// Read files counted **directly** here because no deeper group holds
    /// them (G5). Not summed into ancestors' residuals: an expanded group's
    /// residual is exactly what its children do not show.
    pub residual_files_read: Split,
    /// Read files under the group by language family.
    pub languages: LanguageCounts,
    /// Request decisions under the group, by status.
    pub requests: RequestCounts,
    /// Diagnostic records under the group.
    pub diagnostics: Split,
    /// Named files under the group: its file-group descendants, or 1 for a
    /// file group. A project with none is hollow.
    pub named_files: usize,
    /// Direct child groups.
    pub child_groups: usize,
    /// What expanding this group would display: its child groups, or, for a
    /// file or unlocated group, its nodes. Advisory; it gates nothing here.
    pub revealed: usize,
}

impl GroupCounts {
    /// Adds a child's subtree figures. `residual`, `child_groups` and
    /// `revealed` are per group and are not summed.
    const fn absorb(&mut self, child: &Self) {
        self.parts.absorb(&child.parts);
        self.coverage.absorb(&child.coverage);
        self.languages.absorb(&child.languages);
        self.requests.absorb(&child.requests);
        self.diagnostics.absorb(&child.diagnostics);
        self.named_files += child.named_files;
    }
}

/// What one group holds **directly**: its own figures, without any child
/// group's (R-4; the context summary of 13.1 §14.2).
///
/// When a cut expands a group, its children are displayed and its own
/// figures would otherwise belong to nothing on screen. This carries them:
///
/// - a repository, project or folder (structural or not) holds only its
///   residual read files, with their failures and languages;
/// - a file group holds the file itself, every request decision on it and
///   every diagnostic on it;
/// - an unlocated group holds nodes only, so everything here is zero;
/// - a nested project holds its own residual, never its parent's.
///
/// It equals the group's [`GroupCounts`] minus the sum of its children's,
/// over every figure here, and holds no node count: nodes are displayed as
/// child groups or symbols, never as context. It is filter-independent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextCounts {
    /// Read files held directly: the residual for a folder-level group, the
    /// file itself (at most one) for a file group.
    pub files_read: Split,
    /// Of those, the ones the parser marked failed.
    pub files_failed: Split,
    /// Of those, the ones holding a node (only ever a file group's own).
    pub files_with_parts: Split,
    /// Of those, the ones with a diagnostic (only ever a file group's own).
    pub files_with_diagnostics: Split,
    /// The read files held directly, by language family.
    pub languages: LanguageCounts,
    /// Request decisions held directly (only ever on a file group).
    pub requests: RequestCounts,
    /// Diagnostic records held directly (only ever on a file group).
    pub diagnostics: Split,
}

impl ContextCounts {
    /// A group's home figures, read before any child is added.
    const fn home(counts: &GroupCounts) -> Self {
        Self {
            files_read: counts.coverage.files_read,
            files_failed: counts.coverage.files_failed,
            files_with_parts: counts.coverage.files_with_parts,
            files_with_diagnostics: counts.coverage.files_with_diagnostics,
            languages: counts.languages,
            requests: counts.requests,
            diagnostics: counts.diagnostics,
        }
    }

    /// Whether every figure is zero. A context with nothing in it is not
    /// listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Adds another context's figures, component by component.
    pub const fn absorb(&mut self, other: &Self) {
        self.files_read.absorb(&other.files_read);
        self.files_failed.absorb(&other.files_failed);
        self.files_with_parts.absorb(&other.files_with_parts);
        self.files_with_diagnostics
            .absorb(&other.files_with_diagnostics);
        self.languages.absorb(&other.languages);
        self.requests.absorb(&other.requests);
        self.diagnostics.absorb(&other.diagnostics);
    }

    /// The same figures, read from a group's subtree counts. Summed over a
    /// cut's displayed groups and its contexts, they make the repository's.
    #[must_use]
    pub const fn of_subtree(counts: &GroupCounts) -> Self {
        Self::home(counts)
    }
}

/// Why a folder is a project: the manifests found in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectBasis {
    /// The boundary rule, [`MANIFEST_RULE`].
    pub rule: &'static str,
    /// The manifest file names in the folder, sorted. Listed, never ranked.
    pub files: Vec<String>,
    /// Whether another project contains this one.
    pub nested: bool,
}

/// One group of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The deterministic id (G6).
    pub id: String,
    /// This group's position in [`OverviewIndex::groups`].
    pub index: GroupIndex,
    /// The parent group; `None` only for the repository.
    pub parent: Option<GroupIndex>,
    /// Steps from the repository, which is 0.
    pub depth: usize,
    /// What the group is.
    pub kind: GroupKind,
    /// The repository-relative path: empty for the repository, the deepest
    /// path for a merged chain, and empty for an unlocated group.
    pub path: String,
    /// A readable name: the repository's name, the path relative to the
    /// parent's (so a merged chain reads `a/b/c`), or `<Kind>`.
    pub label: String,
    /// For a project: the manifests that make it one.
    pub basis: Option<ProjectBasis>,
    /// For an ordinary folder: whether it exists by G2(b) alone, as the
    /// branch point of two or more project-bearing sub-folders, with no named
    /// file anywhere beneath it. Always `false` for every other kind.
    pub structural: bool,
    /// For the repository: the manifests in the analysed folder itself. They
    /// make no group.
    pub root_manifests: Option<Vec<String>>,
    /// For a file group: the file's class.
    pub test: Option<TestClass>,
    /// For an unlocated group: the node kind it holds.
    pub node_kind: Option<NodeKind>,
    /// Child groups, in index order.
    pub children: Vec<GroupIndex>,
    /// What the group holds.
    pub counts: GroupCounts,
    /// What the group holds directly, shown as its context summary when a
    /// cut expands it (R-4).
    pub context: ContextCounts,
}

impl Group {
    /// A project whose read files hold nothing named (D11).
    #[must_use]
    pub const fn is_hollow(&self) -> bool {
        matches!(self.kind, GroupKind::Project) && self.counts.named_files == 0
    }
}

/// A node's place in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewNode {
    /// The scene node.
    pub id: NodeId,
    /// Its leaf group: a file group, or its kind's unlocated group.
    pub group: GroupIndex,
    /// Its file's class; `unknown` with no location.
    pub test: TestClass,
}

/// The computed tree with its memberships: what survives an analysis for the
/// overview, without keeping the [`Analysis`] itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewIndex {
    /// The project-boundary rule, [`MANIFEST_RULE`].
    pub boundary_rule: &'static str,
    /// The test-path rule, [`TEST_PATH_RULE`].
    pub tests_rule: &'static str,
    /// Ambiguous ORM model names. They have no file, so they are reported
    /// for the repository only and never placed in a group.
    pub orm_ambiguous: usize,
    /// Every group, sorted by id, parent-linked.
    pub groups: Vec<Group>,
    /// Every node, sorted by id.
    pub nodes: Vec<OverviewNode>,
    /// Every named file and its file group, sorted by path.
    pub files: Vec<(String, GroupIndex)>,
    /// The file group of each request decision, in the analysis's decision
    /// order (`Analysis::results`, and the report's `decisions`).
    pub decisions: Vec<GroupIndex>,
    /// The file group of each diagnostic record, in the analysis's order
    /// (`Analysis::diagnostics`, and the report's `diagnostics`).
    pub diagnostics: Vec<GroupIndex>,
}

/// A node as the tree needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFact {
    /// Its id.
    pub id: NodeId,
    /// Its kind, which names its group when it has no location.
    pub kind: NodeKind,
    /// Its file, when it has a location.
    pub file: Option<String>,
}

/// A request decision as the tree needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionFact {
    /// The file holding the request.
    pub client_file: String,
    /// What the resolver decided.
    pub status: RequestStatus,
    /// The files of the routes it was compared with. They are named files
    /// (G1) and nothing more: never a relationship.
    pub candidate_files: Vec<String>,
}

/// Everything the tree is built from, as plain values.
///
/// [`OverviewIndex::build`] reads these from an [`Analysis`]; tests build them
/// directly. The result depends on their content, never on their order,
/// except that `decisions` and `diagnostics` map position for position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverviewFacts {
    /// The repository's display name.
    pub repository: String,
    /// The read-file inventory.
    pub files: Vec<ReadFile>,
    /// The manifests discovery found.
    pub manifests: ManifestInventory,
    /// Every node in the graph.
    pub nodes: Vec<NodeFact>,
    /// Every request decision.
    pub decisions: Vec<DecisionFact>,
    /// The file of every diagnostic record.
    pub diagnostics: Vec<String>,
    /// How many ORM model names were ambiguous.
    pub orm_ambiguous: usize,
}

impl OverviewFacts {
    /// Reads the facts out of a finished analysis.
    #[must_use]
    pub fn from_analysis(analysis: &Analysis) -> Self {
        Self {
            repository: analysis.repository.name.clone(),
            files: analysis.read_files.clone(),
            manifests: analysis.manifests.clone(),
            nodes: analysis
                .graph
                .nodes()
                .map(|node| NodeFact {
                    id: node.id(),
                    kind: node.kind(),
                    file: node.location().map(|l| l.file().to_owned()),
                })
                .collect(),
            decisions: analysis
                .results
                .iter()
                .map(|result| DecisionFact {
                    client_file: result.client.provenance.file.clone(),
                    status: result.status.into(),
                    candidate_files: result
                        .candidates
                        .iter()
                        .map(|c| c.route.provenance.file.clone())
                        .collect(),
                })
                .collect(),
            diagnostics: analysis
                .diagnostics
                .iter()
                .map(|d| d.file.clone())
                .collect(),
            orm_ambiguous: analysis.orm.ambiguous.len(),
        }
    }
}

/// The id of the group holding a repository-relative path.
fn located_id(path: &str) -> String {
    format!("/{path}")
}

/// The id of the group holding nodes of `kind` with no location: `<table>`.
///
/// The kind's serialised name, which is kebab-case, between angle brackets.
/// It cannot collide with a located id, which starts with `/`.
fn unlocated_id(kind: NodeKind) -> String {
    format!("<{}>", kebab(&format!("{kind:?}")))
}

/// `ExternalService` → `external-service`: serde's `kebab-case` rename, which
/// `NodeKind` uses, applied to the variant name.
fn kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Every proper ancestor folder of a path, nearest first: `a/b/c.py` gives
/// `a/b`, then `a`.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = path;
    std::iter::from_fn(move || {
        let (parent, _) = rest.rsplit_once('/')?;
        rest = parent;
        Some(parent)
    })
}

/// The nearest proper ancestor folder of `path` that `keep` accepts.
fn nearest(path: &str, keep: impl Fn(&str) -> bool) -> Option<&str> {
    ancestors(path).find(|a| keep(a))
}

/// Whether any read file lies under `folder`.
fn has_read_file_under(read: &BTreeMap<&str, &ReadFile>, folder: &str) -> bool {
    let prefix = format!("{folder}/");
    read.range(prefix.as_str()..)
        .next()
        .is_some_and(|(path, _)| path.starts_with(&prefix))
}

/// A folder-level group before indices are assigned.
struct Folder {
    kind: GroupKind,
    basis: Option<ProjectBasis>,
    /// Exists by G2(b) alone.
    structural: bool,
}

impl OverviewIndex {
    /// Builds the tree from a finished analysis.
    #[must_use]
    pub fn build(analysis: &Analysis) -> Self {
        Self::from_facts(&OverviewFacts::from_analysis(analysis))
    }

    /// Builds the tree from plain facts.
    #[must_use]
    #[allow(clippy::too_many_lines)] // One construction, in the order the rules state it.
    pub fn from_facts(facts: &OverviewFacts) -> Self {
        // Read files by path, and each one's class: the one classification
        // (R-2), never repeated for a file that was read.
        let read: BTreeMap<&str, &ReadFile> =
            facts.files.iter().map(|f| (f.path.as_str(), f)).collect();
        let class_of = |path: &str| {
            read.get(path)
                .map_or_else(|| test_path::classify(Some(path)), |f| f.test)
        };

        // G1: named files.
        let mut named: BTreeSet<&str> = BTreeSet::new();
        named.extend(facts.nodes.iter().filter_map(|n| n.file.as_deref()));
        for decision in &facts.decisions {
            named.insert(&decision.client_file);
            named.extend(decision.candidate_files.iter().map(String::as_str));
        }
        named.extend(facts.diagnostics.iter().map(String::as_str));

        // Projects (manifest-path/1, G2): a manifest's folder, when a read
        // file lies under it.
        let mut manifest_folders: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for manifest in &facts.manifests.project_manifests {
            if let Some((folder, name)) = manifest.rsplit_once('/') {
                manifest_folders.entry(folder).or_default().insert(name);
            }
        }
        let projects: BTreeSet<&str> = manifest_folders
            .keys()
            .copied()
            .filter(|folder| has_read_file_under(&read, folder))
            .collect();

        // Folder-level groups before merging: every project, and every folder
        // with a named file under it (G2(a)).
        let mut folders: BTreeMap<&str, Folder> = BTreeMap::new();
        for &project in &projects {
            let nested = ancestors(project).any(|a| projects.contains(a));
            let files = manifest_folders[project]
                .iter()
                .map(|&n| n.to_owned())
                .collect();
            folders.insert(
                project,
                Folder {
                    kind: GroupKind::Project,
                    basis: Some(ProjectBasis {
                        rule: MANIFEST_RULE,
                        files,
                        nested,
                    }),
                    structural: false,
                },
            );
        }
        for &file in &named {
            for folder in ancestors(file) {
                folders.entry(folder).or_insert(Folder {
                    kind: GroupKind::Folder,
                    basis: None,
                    structural: false,
                });
            }
        }

        // G2(b): a folder where two or more immediate sub-folders each lead
        // to a project group. A branch is named by the sub-folder the walk up
        // from a project passes through, so several projects down one branch
        // count once. Only `projects` count: a manifest folder with no read
        // file is no project, and so never a branch. A folder that already
        // exists keeps its kind and is not structural.
        let mut branches: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for &project in &projects {
            let mut below = project;
            for folder in ancestors(project) {
                branches.entry(folder).or_default().insert(below);
                below = folder;
            }
        }
        for (folder, below) in branches {
            if below.len() >= 2 {
                folders.entry(folder).or_insert(Folder {
                    kind: GroupKind::Folder,
                    basis: None,
                    structural: true,
                });
            }
        }

        // The nearest folder-level group above a path, before merging.
        let is_folder = |a: &str| folders.contains_key(a);

        // G3: an ordinary folder merges into its only child when that child is
        // also an ordinary folder. Whether one folder merges does not change
        // another's children (its parent swaps one folder child for another),
        // so each decision reads the unmerged tree.
        let mut children_of: BTreeMap<&str, Vec<(&str, GroupKind)>> = BTreeMap::new();
        for (&path, folder) in &folders {
            if let Some(parent) = nearest(path, is_folder) {
                children_of
                    .entry(parent)
                    .or_default()
                    .push((path, folder.kind));
            }
        }
        for &file in &named {
            if let Some(parent) = nearest(file, is_folder) {
                children_of
                    .entry(parent)
                    .or_default()
                    .push((file, GroupKind::File));
            }
        }
        let merged: BTreeSet<&str> = folders
            .iter()
            .filter(|(path, folder)| {
                folder.kind == GroupKind::Folder
                    && matches!(
                        children_of.get(*path).map(Vec::as_slice),
                        Some([(_, GroupKind::Folder)])
                    )
            })
            .map(|(&path, _)| path)
            .collect();

        // The deepest surviving folder-level group above a path, if any.
        let is_live = |a: &str| folders.contains_key(a) && !merged.contains(a);

        // Every group, by id. A located group's parent is its live parent's
        // id, or the repository's.
        let root = "/".to_owned();
        let mut drafts: BTreeMap<String, Group> = BTreeMap::new();
        let blank = |id: String, kind: GroupKind, path: String| Group {
            id,
            index: 0,
            parent: None,
            depth: 0,
            kind,
            path,
            label: String::new(),
            basis: None,
            structural: false,
            root_manifests: None,
            test: None,
            node_kind: None,
            children: Vec::new(),
            counts: GroupCounts::default(),
            context: ContextCounts::default(),
        };
        let mut parent_id: BTreeMap<String, String> = BTreeMap::new();

        let mut repository = blank(root.clone(), GroupKind::Repository, String::new());
        repository.label.clone_from(&facts.repository);
        repository.root_manifests = Some(facts.manifests.root_manifests.clone());
        drafts.insert(root.clone(), repository);

        let parent_of =
            |path: &str| nearest(path, is_live).map_or_else(|| root.clone(), located_id);
        for (&path, folder) in folders.iter().filter(|(p, _)| !merged.contains(*p)) {
            let mut group = blank(located_id(path), folder.kind, path.to_owned());
            group.basis.clone_from(&folder.basis);
            group.structural = folder.structural;
            parent_id.insert(group.id.clone(), parent_of(path));
            drafts.insert(group.id.clone(), group);
        }
        for &file in &named {
            let mut group = blank(located_id(file), GroupKind::File, file.to_owned());
            group.test = Some(class_of(file));
            parent_id.insert(group.id.clone(), parent_of(file));
            drafts.insert(group.id.clone(), group);
        }
        for node in facts.nodes.iter().filter(|n| n.file.is_none()) {
            let id = unlocated_id(node.kind);
            drafts.entry(id.clone()).or_insert_with(|| {
                let mut group = blank(id.clone(), GroupKind::Unlocated, String::new());
                group.label = format!("<{:?}>", node.kind);
                group.node_kind = Some(node.kind);
                group
            });
            parent_id.insert(id, root.clone());
        }

        // Indices follow id order. A parent's id is a proper prefix of its
        // child's (or "/" for everything), so it always sorts first.
        let mut groups: Vec<Group> = drafts.into_values().collect();
        let index_of: BTreeMap<String, GroupIndex> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.clone(), i))
            .collect();
        for i in 0..groups.len() {
            groups[i].index = i;
            if let Some(parent) = parent_id.get(&groups[i].id) {
                let p = index_of[parent];
                debug_assert!(p < i, "a parent sorts before its child");
                groups[i].parent = Some(p);
                groups[i].depth = groups[p].depth + 1;
                groups[p].children.push(i);
                if groups[i].kind != GroupKind::Unlocated {
                    let base = &groups[p].path;
                    let path = &groups[i].path;
                    groups[i].label = if base.is_empty() {
                        path.clone()
                    } else {
                        path.strip_prefix(&format!("{base}/"))
                            .unwrap_or(path)
                            .to_owned()
                    };
                }
            }
        }
        let group_of = |id: &str| index_of[id];

        // Home counts: what each group holds directly.
        for file in &facts.files {
            let home = if named.contains(file.path.as_str()) {
                group_of(&located_id(&file.path))
            } else {
                let home = group_of(&parent_of(&file.path));
                groups[home].counts.residual_files_read.add(file.test);
                home
            };
            let counts = &mut groups[home].counts;
            counts.coverage.files_read.add(file.test);
            if file.status == ParseStatus::Failed {
                counts.coverage.files_failed.add(file.test);
            }
            counts.languages.add(file.family());
        }

        let mut nodes: Vec<OverviewNode> = facts
            .nodes
            .iter()
            .map(|node| {
                let (group, test) = node.file.as_deref().map_or_else(
                    || (group_of(&unlocated_id(node.kind)), TestClass::Unknown),
                    |file| (group_of(&located_id(file)), class_of(file)),
                );
                OverviewNode {
                    id: node.id,
                    group,
                    test,
                }
            })
            .collect();
        nodes.sort_by_key(|n| n.id);
        for node in &nodes {
            groups[node.group].counts.parts.add(node.test);
        }
        let part_files: BTreeSet<&str> = facts
            .nodes
            .iter()
            .filter_map(|n| n.file.as_deref())
            .collect();
        for &file in &part_files {
            groups[group_of(&located_id(file))]
                .counts
                .coverage
                .files_with_parts
                .add(class_of(file));
        }

        let decisions: Vec<GroupIndex> = facts
            .decisions
            .iter()
            .map(|decision| {
                let group = group_of(&located_id(&decision.client_file));
                groups[group]
                    .counts
                    .requests
                    .slot(decision.status)
                    .add(class_of(&decision.client_file));
                group
            })
            .collect();

        let diagnostics: Vec<GroupIndex> = facts
            .diagnostics
            .iter()
            .map(|file| {
                let group = group_of(&located_id(file));
                groups[group].counts.diagnostics.add(class_of(file));
                group
            })
            .collect();
        let diagnostic_files: BTreeSet<&str> =
            facts.diagnostics.iter().map(String::as_str).collect();
        for &file in &diagnostic_files {
            groups[group_of(&located_id(file))]
                .counts
                .coverage
                .files_with_diagnostics
                .add(class_of(file));
        }

        // Every home figure is in place and no child has been added yet, so
        // this is exactly what each group holds directly: its context.
        for group in &mut groups {
            group.context = ContextCounts::home(&group.counts);
        }

        // Subtree figures: children before parents, so each child's totals
        // are complete when added to its parent.
        for i in (0..groups.len()).rev() {
            let group = &mut groups[i];
            let child_groups = group.children.len();
            let counts = &mut group.counts;
            if group.kind == GroupKind::File {
                counts.named_files = 1;
            }
            counts.child_groups = child_groups;
            counts.revealed = match group.kind {
                GroupKind::File | GroupKind::Unlocated => counts.parts.total,
                _ => child_groups,
            };
            if let Some(p) = group.parent {
                let child = group.counts;
                groups[p].counts.absorb(&child);
            }
        }

        let files = named
            .iter()
            .map(|&file| (file.to_owned(), group_of(&located_id(file))))
            .collect();

        Self {
            boundary_rule: MANIFEST_RULE,
            tests_rule: TEST_PATH_RULE,
            orm_ambiguous: facts.orm_ambiguous,
            groups,
            nodes,
            files,
            decisions,
            diagnostics,
        }
    }

    /// The repository group, always index 0.
    #[must_use]
    pub fn root(&self) -> &Group {
        &self.groups[0]
    }

    /// The group with this id.
    #[must_use]
    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups
            .binary_search_by(|g| g.id.as_str().cmp(id))
            .ok()
            .map(|i| &self.groups[i])
    }

    /// A node's place in the tree.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&OverviewNode> {
        self.nodes
            .binary_search_by_key(&id, |n| n.id)
            .ok()
            .map(|i| &self.nodes[i])
    }

    /// The file group of a named file.
    #[must_use]
    pub fn file_group(&self, path: &str) -> Option<GroupIndex> {
        self.files
            .binary_search_by(|(p, _)| p.as_str().cmp(path))
            .ok()
            .map(|i| self.files[i].1)
    }
}
