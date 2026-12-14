//! R-3 of the Architecture Overview (ADR-0025, proposed): the group tree, its
//! memberships, its counts, and the partition they form.
//!
//! Most tests build [`OverviewFacts`] by hand, so each rule is checked on the
//! smallest tree that shows it. The rest run the real pipeline on a temporary
//! repository, so the facts are the analysis's own.

use std::collections::BTreeSet;
use std::path::PathBuf;

use cartograph_core::{NodeId, NodeKind};
use cartograph_parser::model::{ParseStatus, SourceLanguage};
use cartograph_pipeline::discovery::{MANIFEST_RULE, ManifestInventory};
use cartograph_pipeline::overview::{
    DecisionFact, GroupIndex, GroupKind, NodeFact, OverviewFacts, OverviewIndex, RequestStatus,
    Split,
};
use cartograph_pipeline::pipeline::{self, Options, ReadFile};
use cartograph_pipeline::test_path::{TEST_PATH_RULE, TestClass, classify};

// ---------------------------------------------------------------- facts

fn read_as(path: &str, status: ParseStatus) -> ReadFile {
    ReadFile {
        path: path.to_owned(),
        language: SourceLanguage::from_path(path).expect("a supported extension"),
        status,
        test: classify(Some(path)),
    }
}

fn read(path: &str) -> ReadFile {
    read_as(path, ParseStatus::Complete)
}

fn located(id: u64, file: &str) -> NodeFact {
    NodeFact {
        id: NodeId::from_raw(id),
        kind: NodeKind::Function,
        file: Some(file.to_owned()),
    }
}

fn unlocated(id: u64, kind: NodeKind) -> NodeFact {
    NodeFact {
        id: NodeId::from_raw(id),
        kind,
        file: None,
    }
}

fn request(client: &str, status: RequestStatus, candidates: &[&str]) -> DecisionFact {
    DecisionFact {
        client_file: client.to_owned(),
        status,
        candidate_files: candidates.iter().map(|&c| c.to_owned()).collect(),
    }
}

fn facts(files: &[&str]) -> OverviewFacts {
    OverviewFacts {
        repository: "repo".to_owned(),
        files: files.iter().map(|&f| read(f)).collect(),
        ..OverviewFacts::default()
    }
}

fn manifests(root: &[&str], projects: &[&str]) -> ManifestInventory {
    ManifestInventory {
        root_manifests: root.iter().map(|&m| m.to_owned()).collect(),
        project_manifests: projects.iter().map(|&m| m.to_owned()).collect(),
    }
}

fn build(facts: &OverviewFacts) -> OverviewIndex {
    let index = OverviewIndex::from_facts(facts);
    check_invariants(facts, &index);
    index
}

fn ids(index: &OverviewIndex) -> Vec<&str> {
    index.groups.iter().map(|g| g.id.as_str()).collect()
}

fn group<'a>(index: &'a OverviewIndex, id: &str) -> &'a cartograph_pipeline::overview::Group {
    index
        .group(id)
        .unwrap_or_else(|| panic!("no group {id}; groups are {:?}", ids(index)))
}

fn parent_id<'a>(index: &'a OverviewIndex, id: &str) -> Option<&'a str> {
    group(index, id).parent.map(|p| index.groups[p].id.as_str())
}

// ------------------------------------------------- invariants, every tree

const STATUSES: [RequestStatus; 6] = [
    RequestStatus::Exact,
    RequestStatus::Strong,
    RequestStatus::Ambiguous,
    RequestStatus::NoMatch,
    RequestStatus::Unsupported,
    RequestStatus::Other,
];

/// What must hold of any tree, checked on every tree a test builds.
fn check_invariants(facts: &OverviewFacts, index: &OverviewIndex) {
    assert_eq!(index.boundary_rule, MANIFEST_RULE);
    assert_eq!(index.tests_rule, TEST_PATH_RULE);

    // Sorted by id, indices are positions, parents sort first and link back.
    let root = index.root();
    assert_eq!(
        (root.id.as_str(), root.kind, root.parent),
        ("/", GroupKind::Repository, None)
    );
    for (i, g) in index.groups.iter().enumerate() {
        assert_eq!(g.index, i);
        if i > 0 {
            assert!(index.groups[i - 1].id < g.id, "groups sorted by id");
            let p = g.parent.expect("every group but the root has a parent");
            assert!(p < i);
            assert!(index.groups[p].children.contains(&i));
            assert_eq!(g.depth, index.groups[p].depth + 1);
        }
        assert_eq!(g.counts.child_groups, g.children.len());
        for &c in &g.children {
            assert_eq!(index.groups[c].parent, Some(i));
        }
    }

    // Every Split sums; the fields that cannot have an unknown have none.
    for g in &index.groups {
        let c = &g.counts;
        let mut splits = vec![
            c.parts,
            c.residual_files_read,
            c.diagnostics,
            c.coverage.files_read,
            c.coverage.files_failed,
            c.coverage.files_with_parts,
            c.coverage.files_with_diagnostics,
        ];
        splits.extend(STATUSES.iter().map(|&s| c.requests.get(s)));
        for split in &splits {
            assert!(split.is_consistent(), "{}: {split:?}", g.id);
        }
        for split in &splits[1..] {
            assert_eq!(split.unknown, 0, "{}: only parts can be unknown", g.id);
        }
        assert_eq!(c.languages.total(), c.coverage.files_read.total, "{}", g.id);
    }

    // The repository's figures are the facts' own.
    let c = &root.counts;
    assert_eq!(c.coverage.files_read.total, facts.files.len());
    assert_eq!(
        c.coverage.files_failed.total,
        facts
            .files
            .iter()
            .filter(|f| f.status == ParseStatus::Failed)
            .count()
    );
    assert_eq!(c.parts.total, facts.nodes.len());
    assert_eq!(c.requests.total().total, facts.decisions.len());
    for status in STATUSES {
        assert_eq!(
            c.requests.get(status).total,
            facts
                .decisions
                .iter()
                .filter(|d| d.status == status)
                .count()
        );
    }
    assert_eq!(c.diagnostics.total, facts.diagnostics.len());
    let part_files: BTreeSet<&str> = facts
        .nodes
        .iter()
        .filter_map(|n| n.file.as_deref())
        .collect();
    assert_eq!(c.coverage.files_with_parts.total, part_files.len());
    let diagnostic_files: BTreeSet<&str> = facts.diagnostics.iter().map(String::as_str).collect();
    assert_eq!(
        c.coverage.files_with_diagnostics.total,
        diagnostic_files.len()
    );
    assert_eq!(index.orm_ambiguous, facts.orm_ambiguous);

    check_memberships(facts, index);
    check_folder_existence(index);

    // The partition holds with nothing expanded but the root, and with
    // everything expanded.
    check_cut(facts, index, &[0].into_iter().collect());
    let all: BTreeSet<GroupIndex> = index
        .groups
        .iter()
        .filter(|g| !matches!(g.kind, GroupKind::File | GroupKind::Unlocated))
        .map(|g| g.index)
        .collect();
    check_cut(facts, index, &all);
}

/// Every node, decision and diagnostic has one leaf; every named file one
/// file group, and nothing else is a file group.
fn check_memberships(facts: &OverviewFacts, index: &OverviewIndex) {
    // Memberships: one entry per node, decision and diagnostic, each a leaf.
    assert_eq!(index.nodes.len(), facts.nodes.len());
    assert!(index.nodes.windows(2).all(|w| w[0].id < w[1].id));
    for node in &index.nodes {
        let kind = index.groups[node.group].kind;
        assert!(matches!(kind, GroupKind::File | GroupKind::Unlocated));
    }
    assert_eq!(index.decisions.len(), facts.decisions.len());
    for (decision, &g) in facts.decisions.iter().zip(&index.decisions) {
        assert_eq!(index.groups[g].path, decision.client_file);
        assert_eq!(index.groups[g].kind, GroupKind::File);
    }
    assert_eq!(index.diagnostics.len(), facts.diagnostics.len());
    for (file, &g) in facts.diagnostics.iter().zip(&index.diagnostics) {
        assert_eq!(&index.groups[g].path, file);
    }

    // Every named file has exactly one file group, and nothing else does.
    let file_groups: Vec<&str> = index
        .groups
        .iter()
        .filter(|g| g.kind == GroupKind::File)
        .map(|g| g.path.as_str())
        .collect();
    let mapped: Vec<&str> = index.files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(file_groups, mapped);
    for (path, g) in &index.files {
        assert_eq!(&index.groups[*g].path, path);
    }
}

/// The sub-folders of `folder`, one per branch, through which some project
/// group lies: `shared` with projects `shared/a` and `shared/b/c` gives
/// `shared/a` and `shared/b`.
fn project_branches<'a>(index: &'a OverviewIndex, folder: &str) -> BTreeSet<&'a str> {
    let prefix = format!("{folder}/");
    index
        .groups
        .iter()
        .filter(|g| g.kind == GroupKind::Project)
        .filter_map(|g| g.path.strip_prefix(&prefix).map(|rest| (g, rest)))
        .map(|(g, rest)| {
            let step = rest.split('/').next().expect("a non-empty rest");
            &g.path[..prefix.len() + step.len()]
        })
        .collect()
}

/// G2 both ways: every ordinary folder exists by a named file beneath it
/// (a) or as a branch point of projects (b), is structural exactly when only
/// (b) holds, and every branch point of projects is a group.
fn check_folder_existence(index: &OverviewIndex) {
    for g in &index.groups {
        if g.kind != GroupKind::Folder {
            assert!(!g.structural, "{}: only folders are structural", g.id);
            continue;
        }
        let named = g.counts.named_files > 0;
        let branches = project_branches(index, &g.path).len();
        assert!(named || branches >= 2, "{} exists by neither rule", g.id);
        assert_eq!(g.structural, !named, "{}", g.id);
        if g.structural {
            assert!(g.children.len() >= 2, "{}: a branch point", g.id);
        }
    }
    let mut points: BTreeSet<&str> = BTreeSet::new();
    for g in index.groups.iter().filter(|g| g.kind == GroupKind::Project) {
        let mut rest = g.path.as_str();
        while let Some((parent, _)) = rest.rsplit_once('/') {
            points.insert(parent);
            rest = parent;
        }
    }
    for folder in points {
        if project_branches(index, folder).len() >= 2 {
            assert!(
                index.group(&format!("/{folder}")).is_some(),
                "/{folder} is a branch point of projects but no group"
            );
        }
    }
}

// ---------------------------------------------------------------- cuts

/// Whether every ancestor of an expanded group is expanded, so the set
/// describes a cut through the tree.
fn is_closed(index: &OverviewIndex, expanded: &BTreeSet<GroupIndex>) -> bool {
    expanded.contains(&0)
        && expanded
            .iter()
            .all(|&g| index.groups[g].parent.is_none_or(|p| expanded.contains(&p)))
}

/// The groups a cut displays: the children of expanded groups that are not
/// themselves expanded.
fn displayed(index: &OverviewIndex, expanded: &BTreeSet<GroupIndex>) -> Vec<GroupIndex> {
    expanded
        .iter()
        .flat_map(|&g| index.groups[g].children.iter().copied())
        .filter(|c| !expanded.contains(c))
        .collect()
}

/// The one displayed group at or above `group`, or `None` when the item sits
/// directly in an expanded group.
fn covering(
    index: &OverviewIndex,
    shown: &BTreeSet<GroupIndex>,
    mut group: GroupIndex,
) -> Option<GroupIndex> {
    let mut found = None;
    loop {
        if shown.contains(&group) {
            assert!(found.is_none(), "two displayed groups contain one item");
            found = Some(group);
        }
        match index.groups[group].parent {
            Some(p) => group = p,
            None => return found,
        }
    }
}

/// G7: a cut covers every node, decision, diagnostic and read file exactly
/// once, and the displayed counts plus the expanded residuals add up to the
/// repository's, class by class.
fn check_cut(facts: &OverviewFacts, index: &OverviewIndex, expanded: &BTreeSet<GroupIndex>) {
    assert!(is_closed(index, expanded));
    let shown_list = displayed(index, expanded);
    let shown: BTreeSet<GroupIndex> = shown_list.iter().copied().collect();
    assert_eq!(shown.len(), shown_list.len(), "no group is displayed twice");

    // Leaves are never expanded here, so every node, decision and diagnostic
    // sits in exactly one displayed group.
    for node in &index.nodes {
        assert!(
            covering(index, &shown, node.group).is_some(),
            "{:?}",
            node.id
        );
    }
    for &g in index.decisions.iter().chain(&index.diagnostics) {
        assert!(covering(index, &shown, g).is_some());
    }

    // Read files: a named file is in its file group; any other is covered by
    // a displayed group, or else by the residual of the expanded group whose
    // residual counts it.
    for file in &facts.files {
        let home = index
            .file_group(&file.path)
            .unwrap_or_else(|| residual_home(index, &file.path));
        if covering(index, &shown, home).is_none() {
            assert!(expanded.contains(&home), "{} is lost", file.path);
            assert!(index.file_group(&file.path).is_none());
        }
    }

    // The sums, class by class.
    let root = &index.root().counts;
    let mut files = Split::default();
    let mut parts = Split::default();
    let mut diagnostics = Split::default();
    let mut requests = [Split::default(); 6];
    for &g in &shown {
        let c = &index.groups[g].counts;
        files.absorb(&c.coverage.files_read);
        parts.absorb(&c.parts);
        diagnostics.absorb(&c.diagnostics);
        for (slot, status) in requests.iter_mut().zip(STATUSES) {
            slot.absorb(&c.requests.get(status));
        }
    }
    for &g in expanded {
        files.absorb(&index.groups[g].counts.residual_files_read);
    }
    assert_eq!(files, root.coverage.files_read);
    assert_eq!(parts, root.parts);
    assert_eq!(diagnostics, root.diagnostics);
    for (slot, status) in requests.iter().zip(STATUSES) {
        assert_eq!(*slot, root.requests.get(status));
    }
}

/// The group whose residual counts an unnamed read file: its deepest group
/// ancestor (G5).
fn residual_home(index: &OverviewIndex, path: &str) -> GroupIndex {
    let mut rest = path;
    while let Some((parent, _)) = rest.rsplit_once('/') {
        if let Some(g) = index.group(&format!("/{parent}")) {
            return g.index;
        }
        rest = parent;
    }
    0
}

/// A small deterministic generator, so random cuts need no dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// A random closed set of expanded groups: each expandable child of an
/// expanded group is expanded with probability one half.
fn random_cut(index: &OverviewIndex, rng: &mut Lcg) -> BTreeSet<GroupIndex> {
    let mut expanded: BTreeSet<GroupIndex> = [0].into_iter().collect();
    for g in &index.groups {
        let expandable = !matches!(g.kind, GroupKind::File | GroupKind::Unlocated);
        if expandable && g.parent.is_some_and(|p| expanded.contains(&p)) && rng.next() % 2 == 0 {
            expanded.insert(g.index);
        }
    }
    expanded
}

// ---------------------------------------------------------- a rich tree

/// Projects, a nested project, a hollow project, a manifest folder with no
/// read file, a single-child chain, residuals, an unlocated kind, every
/// request status, test and non-test paths, a failed file and diagnostics.
fn rich() -> OverviewFacts {
    let mut facts = facts(&[
        "README_helper.py",
        "apps/api/app/models.py",
        "apps/api/app/views.py",
        "apps/api/tests/test_views.py",
        "apps/api/manage.py",
        "apps/web/src/page.tsx",
        "apps/web/src/page.test.tsx",
        "apps/web/src/ui/button.tsx",
        "apps/web/src/ui/plugin/www/app.ts",
        "apps/admin/src/index.ts",
        "apps/admin/src/util.ts",
        "libs/deep/chain/only/thing.py",
        "libs/deep/chain/only/other.py",
        "libs/deep/stray.py",
        "scripts/run.py",
    ]);
    facts
        .files
        .push(read_as("apps/web/src/broken.ts", ParseStatus::Failed));
    facts.files.push(read_as(
        "apps/web/src/messy.ts",
        ParseStatus::CompleteWithErrors,
    ));
    facts.manifests = manifests(
        &["package.json"],
        &[
            "apps/api/package.json",
            "apps/api/pyproject.toml",
            "apps/web/package.json",
            "apps/web/src/ui/plugin/www/package.json",
            "apps/admin/package.json",
            "apps/empty/package.json",
        ],
    );
    facts.nodes = vec![
        located(1, "apps/api/app/models.py"),
        located(2, "apps/api/app/models.py"),
        located(3, "apps/api/app/views.py"),
        located(4, "apps/api/tests/test_views.py"),
        located(5, "apps/web/src/page.tsx"),
        located(6, "apps/web/src/page.test.tsx"),
        located(7, "libs/deep/chain/only/thing.py"),
        located(8, "apps/web/src/ui/plugin/www/app.ts"),
        unlocated(9, NodeKind::Table),
        unlocated(10, NodeKind::Table),
        unlocated(11, NodeKind::ExternalService),
    ];
    facts.decisions = vec![
        request(
            "apps/web/src/page.tsx",
            RequestStatus::Exact,
            &["apps/api/app/views.py"],
        ),
        request("apps/web/src/page.tsx", RequestStatus::NoMatch, &[]),
        request(
            "apps/web/src/page.test.tsx",
            RequestStatus::Ambiguous,
            &["apps/api/app/views.py", "apps/api/manage.py"],
        ),
        request(
            "apps/api/tests/test_views.py",
            RequestStatus::Strong,
            &["apps/api/app/views.py"],
        ),
        request(
            "apps/web/src/ui/button.tsx",
            RequestStatus::Unsupported,
            &[],
        ),
    ];
    facts.diagnostics = vec![
        "apps/web/src/broken.ts".to_owned(),
        "apps/web/src/messy.ts".to_owned(),
        "apps/web/src/messy.ts".to_owned(),
    ];
    facts.orm_ambiguous = 2;
    facts
}

// ================================================================ shape

#[test]
fn the_repository_root_always_exists_even_with_nothing_named() {
    let index = build(&facts(&["a/b.py", "c.py"]));
    assert_eq!(ids(&index), ["/"]);
    let root = index.root();
    assert_eq!(root.label, "repo");
    assert_eq!(root.path, "");
    assert_eq!(root.depth, 0);
    assert_eq!(root.counts.residual_files_read.total, 2);
    assert_eq!(root.counts.coverage.files_read.total, 2);
}

#[test]
fn root_manifests_create_no_project_group() {
    let mut f = facts(&["app/main.py"]);
    f.manifests = manifests(&["package.json", "pyproject.toml"], &[]);
    f.nodes = vec![located(1, "app/main.py")];
    let index = build(&f);
    assert!(index.groups.iter().all(|g| g.kind != GroupKind::Project));
    assert_eq!(
        index.root().root_manifests.as_deref(),
        Some(&["package.json".to_owned(), "pyproject.toml".to_owned()][..])
    );
    assert_eq!(group(&index, "/app").kind, GroupKind::Folder);
}

#[test]
fn two_manifests_in_one_folder_make_one_project_listing_both() {
    let index = build(&rich());
    let api = group(&index, "/apps/api");
    assert_eq!(api.kind, GroupKind::Project);
    let basis = api.basis.as_ref().expect("a project has a basis");
    assert_eq!(basis.rule, "manifest-path/1");
    assert_eq!(basis.files, ["package.json", "pyproject.toml"]);
    assert!(!basis.nested);
}

#[test]
fn a_nested_project_is_its_own_group_and_is_marked_nested() {
    let index = build(&rich());
    let www = group(&index, "/apps/web/src/ui/plugin/www");
    assert_eq!(www.kind, GroupKind::Project);
    assert!(www.basis.as_ref().is_some_and(|b| b.nested));
    assert!(!group(&index, "/apps/web").basis.as_ref().unwrap().nested);
    // It hangs under the deepest group above it. `plugin` holds only the
    // project, and a folder whose only child is a project does not merge.
    assert_eq!(
        parent_id(&index, "/apps/web/src/ui/plugin/www"),
        Some("/apps/web/src/ui/plugin")
    );
    assert_eq!(www.label, "www");
    assert_eq!(
        group(&index, "/apps/web/src/ui/plugin").kind,
        GroupKind::Folder
    );
    // Nothing disappears into the outer project: its node counts once, in it.
    assert_eq!(www.counts.parts.total, 1);
    assert_eq!(group(&index, "/apps/web").counts.parts.total, 3);
}

#[test]
fn nested_project_folders_keep_their_own_parents() {
    let mut f = facts(&["outer/a.py", "outer/inner/b.py", "outer/inner/deeper/c.py"]);
    f.manifests = manifests(
        &[],
        &[
            "outer/pyproject.toml",
            "outer/inner/pyproject.toml",
            "outer/inner/deeper/package.json",
        ],
    );
    f.nodes = vec![located(1, "outer/inner/deeper/c.py")];
    let index = build(&f);
    assert_eq!(parent_id(&index, "/outer"), Some("/"));
    assert_eq!(parent_id(&index, "/outer/inner"), Some("/outer"));
    assert_eq!(
        parent_id(&index, "/outer/inner/deeper"),
        Some("/outer/inner")
    );
    for id in ["/outer/inner", "/outer/inner/deeper"] {
        assert!(group(&index, id).basis.as_ref().unwrap().nested, "{id}");
    }
    assert!(!group(&index, "/outer").basis.as_ref().unwrap().nested);
    // Residuals stay in the project that holds them.
    assert_eq!(group(&index, "/outer").counts.residual_files_read.total, 1);
    assert_eq!(
        group(&index, "/outer/inner")
            .counts
            .residual_files_read
            .total,
        1
    );
}

#[test]
fn ordinary_folders_follow_the_file_paths() {
    let mut f = facts(&["web/a.ts", "web/b.ts", "api/x.py"]);
    f.nodes = vec![located(1, "web/a.ts"), located(2, "api/x.py")];
    f.diagnostics = vec!["web/b.ts".to_owned()];
    let index = build(&f);
    assert_eq!(
        ids(&index),
        ["/", "/api", "/api/x.py", "/web", "/web/a.ts", "/web/b.ts"]
    );
    assert_eq!(group(&index, "/web").kind, GroupKind::Folder);
    assert_eq!(group(&index, "/web/a.ts").label, "a.ts");
    assert_eq!(group(&index, "/web").counts.child_groups, 2);
}

#[test]
fn a_single_child_folder_chain_merges_into_its_deepest_folder() {
    let index = build(&rich());
    // libs → deep → chain → only: `libs` has one child (`deep`), so it merges.
    // `deep` has a residual file of its own (stray.py) but no *named* file, and
    // one child, so it merges too; so does `chain`. `only` holds named files.
    assert!(index.group("/libs").is_none());
    assert!(index.group("/libs/deep").is_none());
    assert!(index.group("/libs/deep/chain").is_none());
    let only = group(&index, "/libs/deep/chain/only");
    assert_eq!(only.kind, GroupKind::Folder);
    assert_eq!(only.label, "libs/deep/chain/only");
    assert_eq!(parent_id(&index, "/libs/deep/chain/only"), Some("/"));
    assert_eq!(only.depth, 1);
    // stray.py lived in a merged folder, so its deepest group ancestor is the
    // root, and it is counted there, once.
    assert_eq!(only.counts.coverage.files_read.total, 2);
    assert_eq!(index.root().counts.residual_files_read.total, 3);
}

#[test]
fn a_folder_with_a_named_file_of_its_own_never_merges() {
    let mut f = facts(&["a/top.py", "a/b/leaf.py"]);
    f.nodes = vec![located(1, "a/top.py"), located(2, "a/b/leaf.py")];
    let index = build(&f);
    assert_eq!(
        ids(&index),
        ["/", "/a", "/a/b", "/a/b/leaf.py", "/a/top.py"]
    );
}

#[test]
fn project_roots_are_never_chain_merged_in_either_direction() {
    let mut f = facts(&["x/proj/src/pkg/mod.py"]);
    f.manifests = manifests(&[], &["x/proj/pyproject.toml"]);
    f.nodes = vec![located(1, "x/proj/src/pkg/mod.py")];
    let index = build(&f);
    // `x`'s only child is a project: `x` stays, and the project stays.
    assert_eq!(group(&index, "/x").kind, GroupKind::Folder);
    assert_eq!(group(&index, "/x/proj").kind, GroupKind::Project);
    assert_eq!(parent_id(&index, "/x/proj"), Some("/x"));
    // Below the project, the chain src → pkg merges, and begins below it.
    assert!(index.group("/x/proj/src").is_none());
    let pkg = group(&index, "/x/proj/src/pkg");
    assert_eq!(pkg.label, "src/pkg");
    assert_eq!(parent_id(&index, "/x/proj/src/pkg"), Some("/x/proj"));
}

// ================================================ structural folders (R-3.2)

/// Facts with read files, the given project manifests, and one named file
/// outside every project, `app/m.py`, so the tree is not trivially empty.
fn with_projects(files: &[&str], projects: &[&str]) -> OverviewFacts {
    let mut all = vec!["app/m.py"];
    all.extend_from_slice(files);
    let mut f = facts(&all);
    f.manifests = manifests(&[], projects);
    f.nodes = vec![located(1, "app/m.py")];
    f
}

fn child_ids<'a>(index: &'a OverviewIndex, id: &str) -> Vec<&'a str> {
    group(index, id)
        .children
        .iter()
        .map(|&c| index.groups[c].id.as_str())
        .collect()
}

#[test]
fn two_project_bearing_branches_create_a_structural_parent() {
    let index = build(&with_projects(
        &["shared/p1/a.py", "shared/p2/b.ts"],
        &["shared/p1/pyproject.toml", "shared/p2/package.json"],
    ));
    let shared = group(&index, "/shared");
    assert_eq!(shared.kind, GroupKind::Folder);
    assert!(shared.structural);
    assert_eq!(shared.label, "shared");
    assert_eq!(parent_id(&index, "/shared"), Some("/"));
    assert_eq!(child_ids(&index, "/shared"), ["/shared/p1", "/shared/p2"]);
    assert_eq!(group(&index, "/shared/p1").label, "p1");
    assert!(group(&index, "/shared/p2").is_hollow());
    // A structural folder holds no named file, only its projects' files.
    assert_eq!(shared.counts.named_files, 0);
    assert_eq!(shared.counts.coverage.files_read.total, 2);
    assert_eq!(shared.counts.parts.total, 0);
    // Folders that exist by a named file are never structural.
    assert!(!group(&index, "/app").structural);
}

#[test]
fn one_project_bearing_branch_creates_no_parent_unless_named_files_require_it() {
    // One branch: no folder; the project's label carries the path.
    let index = build(&with_projects(
        &["clients/python/c.py"],
        &["clients/python/pyproject.toml"],
    ));
    assert!(index.group("/clients").is_none());
    assert_eq!(parent_id(&index, "/clients/python"), Some("/"));
    assert_eq!(group(&index, "/clients/python").label, "clients/python");

    // A manifest folder with no read file is no project, so no second branch.
    let index = build(&with_projects(
        &["clients/python/c.py"],
        &["clients/python/pyproject.toml", "clients/js/package.json"],
    ));
    assert!(index.group("/clients").is_none());
    assert!(index.group("/clients/js").is_none());

    // A named file beneath the folder still creates it, by G2(a).
    let mut f = with_projects(
        &["clients/python/c.py", "clients/tool.py"],
        &["clients/python/pyproject.toml"],
    );
    f.nodes.push(located(2, "clients/tool.py"));
    let index = build(&f);
    let clients = group(&index, "/clients");
    assert!(!clients.structural);
    assert_eq!(
        child_ids(&index, "/clients"),
        ["/clients/python", "/clients/tool.py"]
    );
    assert_eq!(group(&index, "/clients/python").label, "python");
}

#[test]
fn several_projects_down_one_branch_count_as_one() {
    // `shared` has one branch, `p1`, however many projects lie down it.
    let index = build(&with_projects(
        &["shared/p1/a.py", "shared/p1/sub/inner/b.py"],
        &[
            "shared/p1/pyproject.toml",
            "shared/p1/sub/inner/package.json",
        ],
    ));
    assert!(index.group("/shared").is_none());
    assert_eq!(parent_id(&index, "/shared/p1"), Some("/"));
    assert_eq!(
        parent_id(&index, "/shared/p1/sub/inner"),
        Some("/shared/p1")
    );
    assert_eq!(group(&index, "/shared/p1/sub/inner").label, "sub/inner");

    // Two projects under `libs/x`: `x` is a branch point, `libs` is not.
    let index = build(&with_projects(
        &["libs/x/p1/a.py", "libs/x/p2/b.py"],
        &["libs/x/p1/pyproject.toml", "libs/x/p2/pyproject.toml"],
    ));
    assert!(index.group("/libs").is_none());
    let x = group(&index, "/libs/x");
    assert!(x.structural);
    assert_eq!(x.label, "libs/x");
    assert_eq!(parent_id(&index, "/libs/x"), Some("/"));
}

#[test]
fn projects_in_separate_branches_count_independently() {
    // Branches `a` and `b` differ in depth; only the branch point is created.
    let index = build(&with_projects(
        &["shared/a/p1/x.py", "shared/b/c/p2/y.py"],
        &["shared/a/p1/pyproject.toml", "shared/b/c/p2/pyproject.toml"],
    ));
    assert!(group(&index, "/shared").structural);
    for absent in ["/shared/a", "/shared/b", "/shared/b/c"] {
        assert!(index.group(absent).is_none(), "{absent}");
    }
    assert_eq!(
        child_ids(&index, "/shared"),
        ["/shared/a/p1", "/shared/b/c/p2"]
    );
    assert_eq!(group(&index, "/shared/a/p1").label, "a/p1");
    assert_eq!(group(&index, "/shared/b/c/p2").label, "b/c/p2");

    // Inside a project, the branch point of two nested projects is a folder
    // of that project; the one-project folders below it are not.
    let mut f = with_projects(
        &["outer/o.py", "outer/a/b/i1/x.py", "outer/a/c/i2/y.py"],
        &[
            "outer/pyproject.toml",
            "outer/a/b/i1/pyproject.toml",
            "outer/a/c/i2/pyproject.toml",
        ],
    );
    f.nodes.push(located(2, "outer/o.py"));
    let index = build(&f);
    let a = group(&index, "/outer/a");
    assert!(a.structural);
    assert_eq!(parent_id(&index, "/outer/a"), Some("/outer"));
    assert!(index.group("/outer/a/b").is_none());
    assert!(index.group("/outer/a/c").is_none());
    assert_eq!(group(&index, "/outer/a/b/i1").label, "b/i1");
    assert!(
        group(&index, "/outer/a/b/i1")
            .basis
            .as_ref()
            .unwrap()
            .nested
    );
}

#[test]
fn a_structural_parent_preserves_every_descendant() {
    let mut f = with_projects(
        &[
            "shared/p1/a.py",
            "shared/p1/b.py",
            "shared/p2/src/c.ts",
            "shared/p2/sub/q/d.py",
            "shared/README_tools.py",
            "shared/docs/conf.py",
        ],
        &[
            "shared/p1/pyproject.toml",
            "shared/p2/package.json",
            "shared/p2/sub/q/pyproject.toml",
        ],
    );
    f.nodes.push(located(2, "shared/p1/a.py"));
    f.decisions = vec![request("shared/p1/a.py", RequestStatus::NoMatch, &[])];
    f.diagnostics = vec!["shared/p2/src/c.ts".to_owned()];
    let index = build(&f);

    // `p1` now holds a named file, so `shared` exists by both rules and is
    // not structural; drop the names and it is, with the same descendants.
    assert!(!group(&index, "/shared").structural);
    let mut bare = f.clone();
    bare.nodes.truncate(1);
    bare.decisions.clear();
    bare.diagnostics.clear();
    let structural = build(&bare);
    assert!(group(&structural, "/shared").structural);

    for index in [&index, &structural] {
        let shared = group(index, "/shared");
        // Two loose files are its own residual; the rest are its projects'.
        assert_eq!(shared.counts.residual_files_read.total, 2);
        assert_eq!(shared.counts.coverage.files_read.total, 6);
        assert_eq!(index.root().counts.residual_files_read.total, 0);
        assert_eq!(parent_id(index, "/shared/p2/sub/q"), Some("/shared/p2"));
        for project in ["/shared/p1", "/shared/p2"] {
            assert_eq!(parent_id(index, project), Some("/shared"));
        }
    }
    let mut rng = Lcg(11);
    for _ in 0..100 {
        check_cut(&bare, &structural, &random_cut(&structural, &mut rng));
        check_cut(&f, &index, &random_cut(&index, &mut rng));
    }
}

#[test]
fn chain_merging_stays_deterministic_around_structural_folders() {
    let base = ["top/shared/p1/a.py", "top/shared/p2/b.py"];
    let projects = [
        "top/shared/p1/pyproject.toml",
        "top/shared/p2/pyproject.toml",
    ];

    // Only `top/shared` is a branch point: `top` is never created.
    let index = build(&with_projects(&base, &projects));
    assert!(index.group("/top").is_none());
    let shared = group(&index, "/top/shared");
    assert!(shared.structural);
    assert_eq!(shared.label, "top/shared");

    // A named file inside a project makes `top` and `top/shared` exist by
    // G2(a); `top`'s only child is the folder `top/shared`, so it merges.
    let mut f = with_projects(&base, &projects);
    f.nodes.push(located(2, "top/shared/p1/a.py"));
    let index = build(&f);
    assert!(index.group("/top").is_none());
    assert!(!group(&index, "/top/shared").structural);
    assert_eq!(group(&index, "/top/shared").label, "top/shared");

    // A named file of `top`'s own stops the merge; `top/shared` stays
    // structural, below it.
    let mut f = with_projects(&[&base[..], &["top/readme.py"]].concat(), &projects);
    f.nodes.push(located(2, "top/readme.py"));
    let index = build(&f);
    assert!(!group(&index, "/top").structural);
    assert!(group(&index, "/top/shared").structural);
    assert_eq!(group(&index, "/top/shared").label, "shared");

    // The same facts in any order build the same tree.
    let mut rng = Lcg(5);
    for _ in 0..20 {
        let mut shuffled = f.clone();
        shuffle(&mut shuffled.files, &mut rng);
        shuffle(&mut shuffled.manifests.project_manifests, &mut rng);
        assert_eq!(build(&shuffled).groups, index.groups);
    }
}

#[test]
fn structural_folders_change_no_membership_and_move_only_residuals() {
    let files = [
        "shared/p1/a.py",
        "shared/p2/b.py",
        "shared/loose.py",
        "app/test_m.py",
    ];
    let build_with = |projects: &[&str]| {
        let mut f = with_projects(&files, projects);
        f.nodes.push(located(2, "app/test_m.py"));
        f.decisions = vec![request(
            "app/m.py",
            RequestStatus::Exact,
            &["app/test_m.py"],
        )];
        f.diagnostics = vec!["app/m.py".to_owned()];
        let index = build(&f);
        (f, index)
    };
    let (_, with) = build_with(&["shared/p1/pyproject.toml", "shared/p2/pyproject.toml"]);
    let (_, without) = build_with(&["shared/p1/pyproject.toml"]);
    assert!(group(&with, "/shared").structural);
    assert!(without.group("/shared").is_none());

    // Nodes, decisions, diagnostics and named files keep their groups.
    let leaf_ids = |index: &OverviewIndex| {
        let id = |g: GroupIndex| index.groups[g].id.clone();
        (
            index
                .nodes
                .iter()
                .map(|n| (n.id, id(n.group), n.test))
                .collect::<Vec<_>>(),
            index.decisions.iter().map(|&g| id(g)).collect::<Vec<_>>(),
            index.diagnostics.iter().map(|&g| id(g)).collect::<Vec<_>>(),
            index
                .files
                .iter()
                .map(|(p, g)| (p.clone(), id(*g)))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(leaf_ids(&with), leaf_ids(&without));
    let (a, b) = (&with.root().counts, &without.root().counts);
    assert_eq!(a.parts, b.parts);
    assert_eq!(a.requests, b.requests);
    assert_eq!(a.diagnostics, b.diagnostics);
    assert_eq!(a.coverage, b.coverage);
    assert_eq!(a.languages, b.languages);

    // Only the unnamed file's home moves: from the root to `shared`.
    assert_eq!(
        residual_home(&with, "shared/loose.py"),
        group(&with, "/shared").index
    );
    assert_eq!(residual_home(&without, "shared/loose.py"), 0);
}

#[test]
fn a_project_with_read_files_and_nothing_named_is_hollow() {
    let index = build(&rich());
    let admin = group(&index, "/apps/admin");
    assert_eq!(admin.kind, GroupKind::Project);
    assert!(admin.is_hollow());
    assert_eq!(admin.counts.coverage.files_read.total, 2);
    assert_eq!(admin.counts.residual_files_read.total, 2);
    assert_eq!(admin.counts.parts.total, 0);
    assert!(admin.children.is_empty());
    assert!(!group(&index, "/apps/api").is_hollow());
}

#[test]
fn a_manifest_folder_with_no_read_file_is_not_a_group() {
    let index = build(&rich());
    assert!(index.group("/apps/empty").is_none());
}

#[test]
fn every_kind_of_naming_makes_a_file_group() {
    let index = build(&rich());
    // A node, a request's client, a route candidate, a diagnostic.
    for file in [
        "apps/api/app/models.py",
        "apps/web/src/ui/button.tsx",
        "apps/api/manage.py",
        "apps/web/src/broken.ts",
    ] {
        let g = group(&index, &format!("/{file}"));
        assert_eq!(g.kind, GroupKind::File, "{file}");
        assert_eq!(g.test, Some(classify(Some(file))));
        assert_eq!(index.file_group(file), Some(g.index));
    }
    // A read file nothing names is not a group.
    assert!(index.group("/scripts/run.py").is_none());
    assert!(index.group("/scripts").is_none());
    assert_eq!(index.file_group("scripts/run.py"), None);
}

// =========================================================== membership

#[test]
fn located_and_unlocated_nodes_belong_to_one_leaf_each() {
    let index = build(&rich());
    let at = |raw: u64| index.node(NodeId::from_raw(raw)).expect("node indexed");
    assert_eq!(index.groups[at(1).group].id, "/apps/api/app/models.py");
    assert_eq!(at(1).test, TestClass::NonTest);
    assert_eq!(
        index.groups[at(4).group].id,
        "/apps/api/tests/test_views.py"
    );
    assert_eq!(at(4).test, TestClass::Test);

    let table = group(&index, "<table>");
    assert_eq!(table.kind, GroupKind::Unlocated);
    assert_eq!(table.label, "<Table>");
    assert_eq!(table.node_kind, Some(NodeKind::Table));
    assert_eq!(table.parent, Some(0));
    assert_eq!(
        table.counts.parts,
        Split {
            total: 2,
            test: 0,
            non_test: 0,
            unknown: 2
        }
    );
    assert_eq!(table.counts.revealed, 2);
    assert_eq!(index.groups[at(9).group].id, "<table>");
    assert_eq!(at(9).test, TestClass::Unknown);
    assert_eq!(index.groups[at(11).group].id, "<external-service>");
    // An unlocated group invents no location and no file.
    assert_eq!(table.path, "");
    assert_eq!(table.counts.coverage.files_read.total, 0);
}

#[test]
fn requests_count_on_their_client_file_by_status_and_class() {
    let index = build(&rich());
    let page = &group(&index, "/apps/web/src/page.tsx").counts.requests;
    assert_eq!(page.exact.total, 1);
    assert_eq!(page.no_match.non_test, 1);
    let test_page = &group(&index, "/apps/web/src/page.test.tsx").counts.requests;
    assert_eq!(
        test_page.ambiguous,
        Split {
            total: 1,
            test: 1,
            non_test: 0,
            unknown: 0
        }
    );
    let web = &group(&index, "/apps/web").counts.requests;
    assert_eq!(
        web.total(),
        Split {
            total: 4,
            test: 1,
            non_test: 3,
            unknown: 0
        }
    );
    let api = &group(&index, "/apps/api").counts.requests;
    assert_eq!(
        api.strong,
        Split {
            total: 1,
            test: 1,
            non_test: 0,
            unknown: 0
        }
    );
    assert_eq!(index.decisions.len(), 5);
}

#[test]
fn route_candidates_name_files_but_are_counted_nowhere() {
    let index = build(&rich());
    // manage.py is only ever a candidate: a file group with nothing in it.
    let manage = group(&index, "/apps/api/manage.py");
    assert_eq!(manage.counts.requests.total().total, 0);
    assert_eq!(manage.counts.parts.total, 0);
    assert_eq!(manage.counts.coverage.files_read.total, 1);
    // views.py is a candidate three times and a client never: its requests
    // stay with the decisions' clients.
    assert_eq!(
        group(&index, "/apps/api/app/views.py")
            .counts
            .requests
            .total()
            .total,
        0
    );
    let candidates: usize = rich()
        .decisions
        .iter()
        .map(|d| d.candidate_files.len())
        .sum();
    assert_eq!(candidates, 4);
    assert_eq!(index.root().counts.requests.total().total, 5);
}

#[test]
fn diagnostics_count_on_their_file_and_files_count_once() {
    let index = build(&rich());
    let messy = group(&index, "/apps/web/src/messy.ts");
    assert_eq!(messy.counts.diagnostics.total, 2);
    assert_eq!(messy.counts.coverage.files_with_diagnostics.total, 1);
    let web = group(&index, "/apps/web");
    assert_eq!(web.counts.diagnostics.total, 3);
    assert_eq!(web.counts.coverage.files_with_diagnostics.total, 2);
    assert_eq!(index.diagnostics.len(), 3);
    assert_eq!(
        index.groups[index.diagnostics[0]].path,
        "apps/web/src/broken.ts"
    );
}

#[test]
fn every_named_file_maps_to_its_file_group() {
    let f = rich();
    let index = build(&f);
    let mut named: BTreeSet<&str> = f.nodes.iter().filter_map(|n| n.file.as_deref()).collect();
    for d in &f.decisions {
        named.insert(&d.client_file);
        named.extend(d.candidate_files.iter().map(String::as_str));
    }
    named.extend(f.diagnostics.iter().map(String::as_str));
    let mapped: Vec<&str> = index.files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(mapped, named.into_iter().collect::<Vec<_>>());
}

#[test]
fn ambiguous_orm_models_stay_at_repository_level() {
    let index = build(&rich());
    assert_eq!(index.orm_ambiguous, 2);
    // No group carries them: there is no field for them below the index.
    assert_eq!(index.root().counts.parts.total, rich().nodes.len());
}

// ============================================================= coverage

#[test]
fn coverage_reconciles_status_parts_diagnostics_residuals_and_languages() {
    let f = rich();
    let index = build(&f);
    let root = &index.root().counts;
    assert_eq!(root.coverage.files_read.total, 17);
    assert_eq!(
        root.coverage.files_failed.total, 1,
        "CompleteWithErrors is not failed"
    );
    // Two nodes share models.py: files with parts count distinct paths.
    assert_eq!(root.coverage.files_with_parts.total, 7);
    assert_eq!(root.coverage.files_with_diagnostics.total, 2);
    let residual: usize = index
        .groups
        .iter()
        .map(|g| g.counts.residual_files_read.total)
        .sum();
    let named_read = f
        .files
        .iter()
        .filter(|r| index.file_group(&r.path).is_some())
        .count();
    assert_eq!(residual + named_read, 17);
    assert_eq!(root.languages.ts, 8);
    assert_eq!(root.languages.py, 9);
    assert_eq!(root.languages.other, 0);
    // Classes reconcile component by component.
    let tests = f.files.iter().filter(|r| r.test == TestClass::Test).count();
    assert_eq!(root.coverage.files_read.test, tests);
    assert_eq!(root.coverage.files_read.non_test, 17 - tests);
    assert_eq!(
        root.parts,
        Split {
            total: 11,
            test: 2,
            non_test: 6,
            unknown: 3
        }
    );
}

#[test]
fn coverage_and_shape_never_depend_on_the_test_class() {
    // Re-classify every read file: the tree and every total stay the same;
    // only the class columns move.
    let f = rich();
    let index = build(&f);
    assert!(
        index.root().counts.coverage.files_read.test > 0,
        "precondition"
    );
    let mut flipped = f.clone();
    for file in &mut flipped.files {
        file.test = TestClass::NonTest;
    }
    let again = OverviewIndex::from_facts(&flipped);
    assert_eq!(ids(&again), ids(&index));
    for (a, b) in index.groups.iter().zip(&again.groups) {
        let (x, y) = (&a.counts.coverage, &b.counts.coverage);
        assert_eq!(x.files_read.total, y.files_read.total, "{}", a.id);
        assert_eq!(x.files_failed.total, y.files_failed.total, "{}", a.id);
        assert_eq!(
            x.files_with_parts.total, y.files_with_parts.total,
            "{}",
            a.id
        );
        assert_eq!(
            x.files_with_diagnostics.total, y.files_with_diagnostics.total,
            "{}",
            a.id
        );
        assert_eq!(
            a.counts.residual_files_read.total,
            b.counts.residual_files_read.total
        );
        assert_eq!(a.parent, b.parent);
    }
    assert_eq!(again.root().counts.coverage.files_read.test, 0);
}

// ============================================================ partition

#[test]
fn every_random_cut_is_a_partition() {
    let f = rich();
    let index = build(&f);
    let mut rng = Lcg(7);
    let mut seen = BTreeSet::new();
    for _ in 0..200 {
        let cut = random_cut(&index, &mut rng);
        check_cut(&f, &index, &cut);
        seen.insert(cut);
    }
    assert!(
        seen.len() > 20,
        "the sampler explores many cuts: {}",
        seen.len()
    );
}

#[test]
fn expanding_a_nested_project_conserves_everything() {
    let f = rich();
    let index = build(&f);
    let path = [
        "/",
        "/apps",
        "/apps/web",
        "/apps/web/src",
        "/apps/web/src/ui",
        "/apps/web/src/ui/plugin",
        "/apps/web/src/ui/plugin/www",
    ];
    let mut expanded = BTreeSet::new();
    for id in path {
        expanded.insert(group(&index, id).index);
        check_cut(&f, &index, &expanded);
    }
}

#[test]
fn a_parents_figures_are_its_residual_plus_its_childrens() {
    let index = build(&rich());
    for g in &index.groups {
        if g.children.is_empty() {
            continue;
        }
        let mut files = g.counts.residual_files_read;
        let mut parts = Split::default();
        for &c in &g.children {
            files.absorb(&index.groups[c].counts.coverage.files_read);
            parts.absorb(&index.groups[c].counts.parts);
        }
        assert_eq!(files, g.counts.coverage.files_read, "{}", g.id);
        assert_eq!(parts, g.counts.parts, "{}", g.id);
    }
}

#[test]
fn shuffled_inputs_build_the_identical_tree() {
    let f = rich();
    let index = build(&f);
    let mut rng = Lcg(42);
    for _ in 0..20 {
        let mut shuffled = f.clone();
        shuffle(&mut shuffled.files, &mut rng);
        shuffle(&mut shuffled.nodes, &mut rng);
        shuffle(&mut shuffled.manifests.project_manifests, &mut rng);
        for d in &mut shuffled.decisions {
            shuffle(&mut d.candidate_files, &mut rng);
        }
        // Decisions and diagnostics map position for position, so shuffle
        // them together with the expected mapping.
        let mut order: Vec<usize> = (0..f.decisions.len()).collect();
        shuffle(&mut order, &mut rng);
        shuffled.decisions = order
            .iter()
            .map(|&i| shuffled.decisions[i].clone())
            .collect();
        let mut dorder: Vec<usize> = (0..f.diagnostics.len()).collect();
        shuffle(&mut dorder, &mut rng);
        shuffled.diagnostics = dorder.iter().map(|&i| f.diagnostics[i].clone()).collect();

        let again = build(&shuffled);
        assert_eq!(again.groups, index.groups);
        assert_eq!(again.nodes, index.nodes);
        assert_eq!(again.files, index.files);
        let expect: Vec<GroupIndex> = order.iter().map(|&i| index.decisions[i]).collect();
        assert_eq!(again.decisions, expect);
        let expect: Vec<GroupIndex> = dorder.iter().map(|&i| index.diagnostics[i]).collect();
        assert_eq!(again.diagnostics, expect);
    }
}

fn shuffle<T>(items: &mut [T], rng: &mut Lcg) {
    for i in (1..items.len()).rev() {
        let j = usize::try_from(rng.next()).expect("fits") % (i + 1);
        items.swap(i, j);
    }
}

#[test]
fn ids_come_from_paths_and_kinds_alone() {
    // Renumbering every node changes no group id and no membership.
    let f = rich();
    let index = build(&f);
    let mut renumbered = f.clone();
    for (i, node) in renumbered.nodes.iter_mut().enumerate() {
        node.id = NodeId::from_raw(1_000 - u64::try_from(i).expect("small"));
    }
    let again = build(&renumbered);
    assert_eq!(ids(&again), ids(&index));
    for (old, new) in f.nodes.iter().zip(&renumbered.nodes) {
        let a = index.node(old.id).expect("old");
        let b = again.node(new.id).expect("new");
        assert_eq!(index.groups[a.group].id, again.groups[b.group].id);
    }
}

#[test]
fn unlocated_ids_are_the_kinds_serialised_names() {
    let kinds = [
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
    ];
    let mut f = facts(&[]);
    f.nodes = kinds
        .iter()
        .zip(1..)
        .map(|(&kind, id)| unlocated(id, kind))
        .collect();
    let index = build(&f);
    for kind in kinds {
        let name = serde_json::to_value(kind).expect("serialises");
        let id = format!("<{}>", name.as_str().expect("a string"));
        assert_eq!(group(&index, &id).node_kind, Some(kind), "{id}");
    }
}

// ======================================================= real pipeline

struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-r3")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, text).expect("write");
        }
        Self { root }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The README's own example: three files, four parts.
fn readme() -> Tree {
    Tree::new(
        "readme",
        &[
            (
                "web/checkout.ts",
                "export async function placeOrder(order) {\n  return fetch('/api/orders', { method: 'POST', body: JSON.stringify(order) });\n}\n",
            ),
            (
                "api/routes.py",
                "from fastapi import FastAPI\nfrom .models import Order\n\napp = FastAPI()\n\n\n@app.post(\"/api/orders\")\ndef create_order(payload: dict):\n    return Order(**payload)\n",
            ),
            (
                "api/models.py",
                "from sqlalchemy.orm import DeclarativeBase\n\n\nclass Base(DeclarativeBase):\n    pass\n\n\nclass Order(Base):\n    __tablename__ = \"orders\"\n",
            ),
        ],
    )
}

#[test]
fn the_readme_example_builds_its_tree_from_the_analysis() {
    let tree = readme();
    let analysis = pipeline::run(&tree.root, Options { quiet: true }).expect("analyses");
    let index = OverviewIndex::build(&analysis);
    check_invariants(&OverviewFacts::from_analysis(&analysis), &index);

    assert_eq!(
        ids(&index),
        [
            "/",
            "/api",
            "/api/models.py",
            "/api/routes.py",
            "/web",
            "/web/checkout.ts",
            "<table>"
        ]
    );
    let root = &index.root().counts;
    assert_eq!(root.parts.total, 4);
    assert_eq!(root.parts.total, analysis.totals.nodes);
    assert_eq!(root.coverage.files_read.total, analysis.totals.files);
    assert_eq!(root.requests.exact.total, 1);

    let group_of = |name: &str| {
        let node = analysis
            .graph
            .nodes()
            .find(|n| n.name() == name)
            .unwrap_or_else(|| panic!("{name} is a node"));
        index.groups[index.node(node.id()).expect("indexed").group]
            .id
            .as_str()
    };
    assert_eq!(group_of("placeOrder"), "/web/checkout.ts");
    assert_eq!(group_of("create_order"), "/api/routes.py");
    assert_eq!(group_of("Order"), "/api/models.py");
    assert_eq!(group_of("orders"), "<table>");
}

#[test]
fn on_a_real_analysis_coverage_equals_the_pipeline_totals() {
    let tree = Tree::new(
        "totals",
        &[
            ("pyproject.toml", "[project]\nname = 'root'\n"),
            ("svc/pyproject.toml", "[project]\nname = 'svc'\n"),
            (
                "svc/app/routes.py",
                "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get('/items')\ndef items():\n    return []\n",
            ),
            (
                "svc/tests/test_routes.py",
                "def test_items(client):\n    client.get('/items')\n",
            ),
            ("web/package.json", "{}\n"),
            (
                "web/src/api.ts",
                "export function load() {\n  return fetch('/items');\n}\nexport function lost() {\n  return fetch('/nowhere');\n}\n",
            ),
            ("web/src/broken.ts", "export function (\n"),
            ("web/src/plain.ts", "export const x = 1;\n"),
            ("hollow/package.json", "{}\n"),
            ("hollow/index.ts", "export const y = 2;\n"),
            ("empty/package.json", "{}\n"),
        ],
    );
    let analysis = pipeline::run(&tree.root, Options { quiet: true }).expect("analyses");
    let index = OverviewIndex::build(&analysis);
    check_invariants(&OverviewFacts::from_analysis(&analysis), &index);

    let t = &analysis.totals;
    let c = &index.root().counts;
    assert_eq!(c.coverage.files_read.total, t.files);
    assert_eq!(c.coverage.files_failed.total, t.files_failed);
    assert_eq!(
        c.coverage.files_with_diagnostics.total,
        t.files_with_diagnostics
    );
    assert_eq!(c.diagnostics.total, t.diagnostics);
    assert_eq!(c.parts.total, t.nodes);
    assert_eq!(c.requests.exact.total, t.exact);
    assert_eq!(c.requests.strong.total, t.strong);
    assert_eq!(c.requests.ambiguous.total, t.ambiguous);
    assert_eq!(c.requests.no_match.total, t.no_match);
    assert_eq!(c.requests.unsupported.total, t.unsupported);
    assert_eq!(
        c.languages.ts,
        analysis.languages.typescript + analysis.languages.tsx
    );
    assert_eq!(c.languages.py, analysis.languages.python);
    // Every read file's class is the inventory's own.
    for file in &analysis.read_files {
        if let Some(g) = index.file_group(&file.path) {
            assert_eq!(index.groups[g].test, Some(file.test));
        }
    }

    assert!(group(&index, "/hollow").is_hollow());
    assert!(index.group("/empty").is_none());
    assert_eq!(group(&index, "/svc").kind, GroupKind::Project);
    assert_eq!(
        index.root().root_manifests.as_deref(),
        Some(&["pyproject.toml".to_owned()][..])
    );
    assert!(
        t.diagnostics > 0,
        "precondition: the broken file is diagnosed"
    );
}
