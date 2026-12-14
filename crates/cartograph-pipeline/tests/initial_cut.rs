//! R-5 of the Architecture Overview (ADR-0025, proposed): the initial cut,
//! 13.1 §6 with rules A and C (§14.3).
//!
//! Every tree is built from hand-written [`OverviewFacts`], so each rule is
//! checked on the smallest tree that shows it, then a seeded sweep checks the
//! policy's guarantees on many random trees and many K and N. Every cut is
//! also counted independently, by the graph layer's own element counter.

use cartograph_core::{NodeId, NodeKind};
use cartograph_graph::aggregate::{self, Cut, Grouping, PathClass};
use cartograph_parser::model::{ParseStatus, SourceLanguage};
use cartograph_pipeline::discovery::ManifestInventory;
use cartograph_pipeline::overview::initial_cut::{
    InitialCut, InitialCutParams, InitialCutStep, PROVISIONAL_BUDGET, PROVISIONAL_CHILD_THRESHOLD,
};
use cartograph_pipeline::overview::{
    GroupIndex, GroupKind, NodeFact, OverviewFacts, OverviewIndex,
};
use cartograph_pipeline::pipeline::ReadFile;
use cartograph_pipeline::test_path::classify;

// ---------------------------------------------------------------- facts

/// A repository: each entry is a file and how many nodes it holds.
struct Repo {
    files: Vec<(String, usize)>,
    projects: Vec<String>,
    unlocated: usize,
}

impl Repo {
    fn new(files: &[(&str, usize)]) -> Self {
        Self {
            files: files.iter().map(|&(f, n)| (f.to_owned(), n)).collect(),
            projects: Vec::new(),
            unlocated: 0,
        }
    }

    fn projects(mut self, manifests: &[&str]) -> Self {
        self.projects = manifests.iter().map(|&m| m.to_owned()).collect();
        self
    }

    fn facts(&self) -> OverviewFacts {
        let mut nodes = Vec::new();
        let mut next = 1;
        for (file, count) in &self.files {
            for _ in 0..*count {
                nodes.push(NodeFact {
                    id: NodeId::from_raw(next),
                    kind: NodeKind::Function,
                    file: Some(file.clone()),
                });
                next += 1;
            }
        }
        for _ in 0..self.unlocated {
            nodes.push(NodeFact {
                id: NodeId::from_raw(next),
                kind: NodeKind::Table,
                file: None,
            });
            next += 1;
        }
        OverviewFacts {
            repository: "repo".to_owned(),
            files: self
                .files
                .iter()
                .map(|(path, _)| ReadFile {
                    path: path.clone(),
                    language: SourceLanguage::from_path(path).expect("a supported extension"),
                    status: ParseStatus::Complete,
                    test: classify(Some(path)),
                })
                .collect(),
            manifests: ManifestInventory {
                root_manifests: Vec::new(),
                project_manifests: self.projects.clone(),
            },
            nodes,
            ..OverviewFacts::default()
        }
    }

    fn index(&self) -> OverviewIndex {
        OverviewIndex::from_facts(&self.facts())
    }
}

fn params(budget: usize, child_threshold: usize) -> InitialCutParams {
    InitialCutParams {
        budget,
        child_threshold,
    }
}

fn at(index: &OverviewIndex, id: &str) -> GroupIndex {
    index
        .group(id)
        .unwrap_or_else(|| {
            let ids: Vec<&str> = index.groups.iter().map(|g| g.id.as_str()).collect();
            panic!("no group {id}; groups are {ids:?}")
        })
        .index
}

fn ids(index: &OverviewIndex, groups: &[GroupIndex]) -> Vec<String> {
    groups.iter().map(|&g| index.groups[g].id.clone()).collect()
}

fn weight(index: &OverviewIndex, g: GroupIndex) -> usize {
    let counts = &index.groups[g].counts;
    counts.parts.total + counts.requests.total().total
}

/// The cut, with everything that must hold of any initial cut checked.
fn cut(index: &OverviewIndex, p: InitialCutParams) -> InitialCut {
    let cut = index.initial_cut(p);
    check(index, p, &cut);
    cut
}

/// The policy's guarantees, whatever the tree, K and N.
fn check(index: &OverviewIndex, p: InitialCutParams, cut: &InitialCut) {
    let groups = &index.groups;
    let root_children = groups.first().map_or(0, |r| r.children.len());
    assert_eq!(cut.floor, root_children, "the floor is the start set");
    assert_eq!(cut.floor, index.floor());
    assert_eq!(
        (cut.budget, cut.child_threshold),
        (p.budget, p.child_threshold)
    );
    assert_eq!(cut.over_budget, cut.floor > p.budget);

    // A valid Form 1 cut, sorted, root implied; its size agrees with the
    // graph layer's count.
    assert!(cut.expanded.windows(2).all(|w| w[0] < w[1]), "sorted");
    assert!(!cut.expanded.contains(&0), "the repository is implied");
    let grouping = Grouping::new(
        groups.iter().map(|g| g.parent).collect(),
        index
            .nodes
            .iter()
            .map(|n| (n.id, n.group, PathClass::Unknown)),
    )
    .expect("the tree is a grouping");
    let flags = Cut::new(&grouping, cut.expanded.iter().copied()).expect("closed under ancestors");
    assert_eq!(cut.elements, aggregate::element_count(&grouping, &flags));
    let mut auto = cut.auto_expanded.clone();
    auto.sort_unstable();
    assert_eq!(
        auto, cut.expanded,
        "everything expanded was expanded by the policy"
    );

    // Rule A: no top-level item hidden, and within N unless the floor is not.
    assert!(cut.elements >= cut.floor);
    if cut.over_budget {
        assert_eq!(cut.step, InitialCutStep::OverBudget);
        assert!(cut.expanded.is_empty());
        assert_eq!(cut.elements, cut.floor);
    } else {
        assert!(
            cut.elements <= p.budget,
            "{} > N = {}",
            cut.elements,
            p.budget
        );
    }

    // Rule C: never expand a group into nothing, nor one without mapped code.
    for &g in &cut.expanded {
        assert!(weight(index, g) > 0, "{} has no mapped code", groups[g].id);
        assert!(
            groups[g].counts.revealed > 0,
            "{} reveals nothing",
            groups[g].id
        );
    }

    let structural = groups.iter().any(|g| g.kind == GroupKind::Project);
    let displayed = |g: &&cartograph_pipeline::overview::Group| {
        g.parent.is_some_and(|q| q == 0 || flags.is_expanded(q)) && !flags.is_expanded(g.index)
    };
    match cut.step {
        InitialCutStep::Full => {
            // Nothing displayed could still be expanded with mapped code.
            for g in groups.iter().filter(displayed) {
                assert!(
                    weight(index, g.index) == 0 || g.counts.revealed == 0,
                    "{} was left collapsed",
                    g.id
                );
            }
        }
        InitialCutStep::OverBudget => {}
        InitialCutStep::Structural | InitialCutStep::Fallback => {
            assert_eq!(cut.step == InitialCutStep::Structural, structural);
            for &g in &cut.expanded {
                let group = &groups[g];
                assert!(
                    group.counts.revealed <= p.child_threshold,
                    "K bounds {}",
                    group.id
                );
                match group.kind {
                    GroupKind::Folder => {}
                    GroupKind::File => assert!(!structural, "files only in the fallback"),
                    other => panic!("{} ({other:?}) auto-expanded", group.id),
                }
            }
            // The loop ran to the end: nothing eligible still fits.
            for g in groups.iter().filter(displayed) {
                let eligible = weight(index, g.index) > 0
                    && g.counts.revealed > 0
                    && g.counts.revealed <= p.child_threshold
                    && match g.kind {
                        GroupKind::Folder => !structural || has_project_beneath(index, g.index),
                        GroupKind::File => !structural,
                        _ => false,
                    };
                if eligible {
                    assert!(
                        cut.elements - 1 + g.counts.revealed > p.budget,
                        "{} still fits",
                        g.id
                    );
                }
            }
        }
    }
}

fn has_project_beneath(index: &OverviewIndex, g: GroupIndex) -> bool {
    index.groups[g]
        .children
        .iter()
        .any(|&c| index.groups[c].kind == GroupKind::Project || has_project_beneath(index, c))
}

// ------------------------------------------------------ step 1: small graphs

#[test]
fn a_small_graph_is_fully_expanded() {
    let index = Repo::new(&[("a/x.py", 2), ("a/y.py", 1), ("b.py", 3)]).index();
    let c = cut(&index, InitialCutParams::default());
    assert_eq!(c.step, InitialCutStep::Full);
    assert_eq!(
        ids(&index, &c.expanded),
        ["/a", "/a/x.py", "/a/y.py", "/b.py"]
    );
    assert_eq!(c.elements, 6, "every symbol");
    assert_eq!(c.floor, 2);
    assert!(!c.over_budget);
}

#[test]
fn the_defaults_are_the_provisional_values() {
    assert_eq!(
        InitialCutParams::default(),
        params(PROVISIONAL_BUDGET, PROVISIONAL_CHILD_THRESHOLD)
    );
    assert_eq!((PROVISIONAL_BUDGET, PROVISIONAL_CHILD_THRESHOLD), (30, 12));
}

#[test]
fn an_empty_repository_shows_nothing() {
    let index = Repo::new(&[]).index();
    let c = cut(&index, InitialCutParams::default());
    assert_eq!((c.step, c.elements, c.floor), (InitialCutStep::Full, 0, 0));
    assert!(c.expanded.is_empty());
}

#[test]
fn step_one_keeps_hollow_and_codeless_groups_visible() {
    // `web` is a hollow project (a read file, nothing named in it); `docs`
    // holds a file named only by a diagnostic, so no mapped code. Expanding
    // either would replace it with nothing on the map.
    let mut facts = Repo::new(&[("app/m.py", 2), ("web/a.ts", 0), ("docs/d.py", 0)])
        .projects(&["web/package.json"])
        .facts();
    facts.diagnostics = vec!["docs/d.py".to_owned()];
    let index = OverviewIndex::from_facts(&facts);
    assert!(index.groups[at(&index, "/web")].is_hollow());
    assert_eq!(weight(&index, at(&index, "/docs")), 0);
    let c = cut(&index, InitialCutParams::default());
    assert_eq!(c.step, InitialCutStep::Full);
    assert_eq!(ids(&index, &c.expanded), ["/app", "/app/m.py"]);
    assert_eq!(c.elements, 4, "two symbols, `docs` and `web`");
}

#[test]
fn unlocated_nodes_are_expanded_only_by_step_one() {
    let mut repo = Repo::new(&[("a.py", 1)]);
    repo.unlocated = 3;
    let index = repo.index();
    let c = cut(&index, InitialCutParams::default());
    assert_eq!(c.step, InitialCutStep::Full);
    assert_eq!(c.elements, 4);

    // Past step 1, an unlocated group stays a group.
    let c = cut(&index, params(3, 12));
    assert_eq!(c.step, InitialCutStep::Fallback);
    let unlocated = index
        .groups
        .iter()
        .find(|g| g.kind == GroupKind::Unlocated)
        .expect("an unlocated group")
        .index;
    assert!(!c.expanded.contains(&unlocated));
    assert_eq!(ids(&index, &c.expanded), ["/a.py"]);
}

// ------------------------------------------------------- step 2: rule A

/// `count` top-level files of one node each: floor = full = `count`.
fn flat(count: usize) -> OverviewIndex {
    let files: Vec<String> = (0..count).map(|i| format!("f{i:02}.py")).collect();
    let refs: Vec<(&str, usize)> = files.iter().map(|f| (f.as_str(), 1)).collect();
    Repo::new(&refs).index()
}

#[test]
fn the_floor_is_reported_and_never_cut_below() {
    let index = flat(20);
    assert_eq!(index.floor(), 20);

    // N = floor − 1: over budget, the start set as is.
    let c = cut(&index, params(19, 12));
    assert_eq!(c.step, InitialCutStep::OverBudget);
    assert!(c.over_budget);
    assert_eq!((c.elements, c.floor), (20, 20));
    assert!(c.expanded.is_empty() && c.auto_expanded.is_empty());

    // N = floor: within budget, and every file expands in place.
    let c = cut(&index, params(20, 12));
    assert!(!c.over_budget);
    assert_eq!(c.step, InitialCutStep::Full);
    assert_eq!(c.elements, 20);
}

#[test]
fn an_over_budget_floor_hides_nothing_and_synthesises_nothing() {
    // Airflow's shape: many hollow top-level projects. Nothing hollow is
    // ever expanded, nothing is folded into an overflow element.
    let mut files = vec![("core/a.py".to_owned(), 5)];
    let mut manifests = Vec::new();
    for i in 0..40 {
        files.push((format!("p{i:02}/x.py"), 0));
        manifests.push(format!("p{i:02}/pyproject.toml"));
    }
    let refs: Vec<(&str, usize)> = files.iter().map(|(f, n)| (f.as_str(), *n)).collect();
    let manifest_refs: Vec<&str> = manifests.iter().map(String::as_str).collect();
    let index = Repo::new(&refs).projects(&manifest_refs).index();
    let c = cut(&index, params(30, 12));
    assert_eq!(c.floor, 41);
    assert!(c.over_budget);
    assert_eq!(c.elements, 41, "every top-level item, and only those");
}

// ------------------------------------------------ steps 3 and 4: K and N

/// No project: a folder `d` with `k` files of two nodes each, beside three
/// top-level files heavy enough that step 1 cannot apply. Floor 4.
fn folder_of(k: usize) -> OverviewIndex {
    let names: Vec<String> = (0..k).map(|i| format!("d/f{i:02}.py")).collect();
    let mut files: Vec<(&str, usize)> = names.iter().map(|f| (f.as_str(), 2)).collect();
    files.extend([("x.py", 40), ("y.py", 40), ("z.py", 40)]);
    Repo::new(&files).index()
}

#[test]
fn the_child_threshold_is_inclusive() {
    let index = folder_of(12);
    let d = at(&index, "/d");
    // revealed = K: expanded. 4 − 1 + 12 = 15 elements.
    let c = cut(&index, params(30, 12));
    assert_eq!(c.step, InitialCutStep::Fallback);
    assert_eq!(c.auto_expanded.first(), Some(&d));
    // revealed = K + 1: not.
    let c = cut(&index, params(30, 11));
    assert!(!c.expanded.contains(&d));
    assert_eq!(c.elements, 4);
}

#[test]
fn the_budget_is_inclusive() {
    let index = folder_of(12);
    let d = at(&index, "/d");
    // Exactly N after expanding `d`: expanded, and then nothing else fits
    // (each file adds one).
    let c = cut(&index, params(15, 12));
    assert_eq!(c.expanded, [d]);
    assert_eq!(c.elements, 15);
    // One short: `d` does not fit and nothing else is eligible within N.
    let c = cut(&index, params(14, 12));
    assert!(c.expanded.is_empty());
    assert_eq!(c.elements, 4);
    // One more: one file expands, the heaviest-then-first.
    let c = cut(&index, params(16, 12));
    assert_eq!(ids(&index, &c.auto_expanded), ["/d", "/d/f00.py"]);
    assert_eq!(c.elements, 16);
}

#[test]
fn the_fallback_expands_folders_before_files_then_by_weight_and_id() {
    // Folder `f` (weight 1) before the heavier files; `g` (5) before `h`
    // (3); `h` does not fit, and the file inside `f` still does.
    let index = Repo::new(&[("f/a.py", 1), ("g.py", 5), ("h.py", 3)]).index();
    let c = cut(&index, params(8, 12));
    assert_eq!(c.step, InitialCutStep::Fallback);
    assert_eq!(ids(&index, &c.auto_expanded), ["/f", "/g.py", "/f/a.py"]);
    assert_eq!(c.elements, 7);

    // Equal weights: the smaller id first.
    let index = Repo::new(&[("b.py", 3), ("a.py", 3), ("c.py", 9)]).index();
    let c = cut(&index, params(6, 12));
    assert_eq!(ids(&index, &c.auto_expanded), ["/a.py"]);
}

/// Plane's shape: `packages` is a structural folder of projects with code;
/// `docs` is a folder with code and no project beneath; `apps/admin` is
/// hollow. Heavy enough that step 1 cannot apply.
fn plane_like() -> OverviewIndex {
    Repo::new(&[
        ("packages/ui/a.ts", 30),
        ("packages/types/b.ts", 30),
        ("packages/utils/c.ts", 30),
        ("apps/web/w.ts", 30),
        ("apps/admin/x.ts", 0),
        ("docs/d.py", 30),
    ])
    .projects(&[
        "packages/ui/package.json",
        "packages/types/package.json",
        "packages/utils/package.json",
        "apps/web/package.json",
        "apps/admin/package.json",
    ])
    .index()
}

#[test]
fn the_structural_pass_opens_folders_of_projects_and_never_a_project() {
    let index = plane_like();
    assert_eq!(index.floor(), 3);
    let c = cut(&index, params(30, 12));
    assert_eq!(c.step, InitialCutStep::Structural);
    // `packages` (90) before `apps` (30); `docs` has no project beneath.
    assert_eq!(ids(&index, &c.auto_expanded), ["/packages", "/apps"]);
    assert_eq!(c.elements, 3 - 1 + 3 - 1 + 2);
    for &g in &c.expanded {
        assert_ne!(index.groups[g].kind, GroupKind::Project);
    }
    // K = 2 stops `packages` (three projects) but not `apps` (two).
    let c = cut(&index, params(30, 2));
    assert_eq!(ids(&index, &c.auto_expanded), ["/apps"]);
}

#[test]
fn a_folder_with_no_mapped_code_is_never_auto_expanded() {
    // Airflow's `shared`: a structural folder whose projects are hollow.
    let index = Repo::new(&[
        ("shared/p1/a.py", 0),
        ("shared/p2/b.py", 0),
        ("core/c.py", 50),
        ("task/t.py", 50),
    ])
    .projects(&[
        "shared/p1/pyproject.toml",
        "shared/p2/pyproject.toml",
        "task/pyproject.toml",
    ])
    .index();
    let shared = at(&index, "/shared");
    assert!(index.groups[shared].structural);
    assert_eq!(weight(&index, shared), 0);
    // However generous K and N are, step 1 and the structural pass both
    // leave it collapsed.
    for (budget, k) in [(3, 12), (10, 12), (99, 99), (10_000, 10_000)] {
        let c = cut(&index, params(budget, k));
        assert!(!c.expanded.contains(&shared), "N = {budget}, K = {k}");
    }
}

// ---------------------------------------------------------- determinism

/// A small deterministic generator (64-bit LCG, Knuth's constants).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next()).expect("31 bits fit") % n
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

fn random_repo(rng: &mut Lcg) -> Repo {
    const DIRS: [&str; 7] = ["a", "a/b", "a/b/c", "d", "d/e", "f/g", "h"];
    let mut files = Vec::new();
    for i in 0..=rng.below(40) {
        let dir = DIRS[rng.below(DIRS.len())];
        let ext = if rng.below(2) == 0 { "py" } else { "ts" };
        let nodes = [0, 0, 1, 1, 2, 3, 8][rng.below(7)];
        let path = if rng.below(6) == 0 {
            format!("t{i}.{ext}")
        } else {
            format!("{dir}/m{i}.{ext}")
        };
        files.push((path, nodes));
    }
    let projects = DIRS
        .iter()
        .filter(|_| rng.below(3) == 0)
        .map(|d| format!("{d}/package.json"))
        .collect();
    Repo {
        files,
        projects,
        unlocated: [0, 0, 2][rng.below(3)],
    }
}

#[test]
fn the_policy_holds_on_random_trees_for_every_k_and_n() {
    let mut rng = Lcg(0x5EED_0005);
    for _ in 0..150 {
        let index = random_repo(&mut rng).index();
        for budget in [0, 1, 2, 3, 5, 8, 13, 20, 30, 60] {
            for k in [0, 1, 2, 4, 12] {
                cut(&index, params(budget, k));
            }
        }
    }
}

#[test]
fn the_cut_does_not_depend_on_input_order() {
    let mut rng = Lcg(0xD1CE);
    for _ in 0..60 {
        let repo = random_repo(&mut rng);
        let baseline = repo.index();
        let mut facts = repo.facts();
        rng.shuffle(&mut facts.files);
        rng.shuffle(&mut facts.nodes);
        rng.shuffle(&mut facts.manifests.project_manifests);
        let shuffled = OverviewIndex::from_facts(&facts);
        for p in [params(4, 2), params(30, 12), params(9, 12)] {
            assert_eq!(baseline.initial_cut(p), shuffled.initial_cut(p));
            assert_eq!(baseline.initial_cut(p), baseline.initial_cut(p));
        }
    }
}

// --------------------------------------- minimum cut (R-6 cap analysis)

/// The fewest elements any Form 1 cut displays, rules A and C aside: a
/// collapsed group shows 1, an expanded one shows what its children and own
/// symbols show at their least. Only expanding into nothing goes below 1.
fn absolute_minimum(index: &OverviewIndex) -> usize {
    let mut least = vec![0; index.groups.len()];
    for g in index.groups.iter().rev() {
        let own = g.counts.revealed - g.children.len();
        let expanded = own + g.children.iter().map(|&c| least[c]).sum::<usize>();
        least[g.index] = if g.parent.is_none() {
            expanded
        } else {
            expanded.min(1)
        };
    }
    least.first().copied().unwrap_or(0)
}

#[test]
fn the_floor_is_the_least_any_cut_shows_without_hiding_a_group() {
    let mut rng = Lcg(0xF100);
    for _ in 0..150 {
        let index = random_repo(&mut rng).index();
        let floor = index.floor();
        // Below the floor only by expanding a top-level subtree into nothing,
        // which rules A and C forbid.
        let least = absolute_minimum(&index);
        assert!(least <= floor);
        let empty_top_level = index.groups.first().map_or(0, |r| {
            r.children
                .iter()
                .filter(|&&c| index.groups[c].counts.parts.total == 0)
                .count()
        });
        assert!(floor - least <= empty_top_level);
        // Every policy cut honours it.
        for budget in [0, 5, 30] {
            assert!(index.initial_cut(params(budget, 12)).elements >= floor);
        }
    }
}
