//! R-6 of the Architecture Overview (ADR-0025, proposed): the limits the
//! session enforces for the overview API, through sessions that real
//! analyses produce.
//!
//! - the element cap and the start set's exemption (§3);
//! - the relationship guard, enforced during aggregation, on every cut (§5.5,
//!   §5.9);
//! - the bounded tree: lower bound, limited count, exact write (§5.8);
//! - the start-set record (§5.5);
//! - the prepare / run splits the server admits work between (§8.3).
//!
//! Limits are passed in, so each boundary is tested with small values on
//! small trees; test 14 and test 25 pin the production values, and test 39
//! exercises the production relationship limit itself.
//!
//! The numbers in test names refer to R-6 §9.2 and §9.5. Two tests are
//! ignored by default: `response_sizes` (18) runs over real repositories
//! named in `CARTOGRAPH_OVERVIEW_DATASETS` (separated by `;`), and
//! `members_cost_follows_the_key_not_the_page` (55) builds a 100,000-member
//! key. Both print figures; run them in release.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cartograph_desktop::error::{
    CutForm, CutLimit, DesktopError, DesktopErrorKind, RelationshipLimit, TreeLimit,
};
use cartograph_desktop::evidence::{AnalysisId, AnalysisSession};
use cartograph_desktop::overview::{
    AggregateKey, CutRequest, CutResult, Endpoint, InitialCutParams, MAX_CUT_ELEMENTS,
    MAX_CUT_RELATIONSHIPS, MAX_MEMBERS_PAGE, MAX_REQUEST_TARGET, MAX_TREE_BYTES, MIN_GROUP_ENTRY,
    MIN_NODE_ENTRY, OverviewLimits, PROVISIONAL_BUDGET, START_SET_CEILING, TestFilter,
    overview_tree_lower_bound,
};
use cartograph_desktop::repository::validate;
use cartograph_desktop::session::{AnalysisOptions, analyze_with};
use cartograph_pipeline::overview::{GroupIndex, GroupKind, OverviewIndex};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Repositories written to disk and analysed for real.

struct Repo {
    root: PathBuf,
}

impl Repo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-r6-api")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = Self { root };
        repo.write("pyproject.toml", "[project]\nname = 'r6'\n");
        repo
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, contents).expect("write");
    }

    /// `svc{s}/app.py`: `endpoints` routes, `/api/s{s}/e{j}/`.
    fn service(&self, s: usize, endpoints: usize) {
        let mut text = String::from("from fastapi import APIRouter\n\nrouter = APIRouter()\n");
        for j in 0..endpoints {
            write!(
                text,
                "\n\n@router.get('/api/s{s}/e{j}/')\ndef s{s}_e{j}():\n    return {j}\n"
            )
            .expect("writes");
        }
        self.write(&format!("svc{s:03}/app.py"), &text);
    }

    /// A TypeScript file whose functions each fetch the listed endpoints.
    fn client(&self, rel: &str, functions: &[&[(usize, usize)]]) {
        let mut text = String::new();
        for (k, calls) in functions.iter().enumerate() {
            writeln!(text, "export function call{k}() {{").expect("writes");
            for (s, e) in *calls {
                writeln!(text, "  fetch('/api/s{s}/e{e}/');").expect("writes");
            }
            text.push_str("  return 1;\n}\n");
        }
        self.write(rel, &text);
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn session(&self) -> AnalysisSession {
        analyse(self.path(), true)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn analyse(path: &Path, overview: bool) -> AnalysisSession {
    let repository = validate(path).expect("validates");
    let options = AnalysisOptions {
        report: false,
        overview,
    };
    let (_, _, session) =
        analyze_with(&repository, AnalysisId::first(), options).expect("analyses");
    session
}

/// Four services, four client folders (one of them test code) and a client
/// inside a service, so a cut has aggregates, hidden relationships and
/// internal entries.
fn standard(name: &str) -> Repo {
    let repo = Repo::new(name);
    for s in 0..4 {
        repo.service(s, 3);
    }
    repo.client(
        "web000/src/c.ts",
        &[&[(0, 0)], &[(1, 1)], &[(2, 0), (0, 1)]],
    );
    repo.client("web001/src/c.ts", &[&[(0, 1)], &[(3, 2)], &[(3, 0)]]);
    repo.client("web002/c.test.ts", &[&[(0, 0)], &[(2, 2)]]);
    repo.client("web003/src/a.ts", &[&[(1, 0)]]);
    repo.client("web003/src/b.ts", &[&[(1, 2), (2, 1)]]);
    repo.client("svc001/ui/client.ts", &[&[(1, 0)], &[(1, 1)]]);
    repo
}

/// `pads` top-level folders, each a route and a client calling it (a route
/// nobody calls is no node): a start set exactly `pads` wide, and every
/// relationship internal to its pad.
fn wide(name: &str, pads: usize) -> Repo {
    let repo = Repo::new(name);
    for p in 0..pads {
        repo.service(p, 1);
        repo.client(&format!("svc{p:03}/c.ts"), &[&[(p, 0)]]);
    }
    repo
}

/// `clients` client folders, each with one function fetching one route of
/// every one of `services` services: `clients × services` start-set keys.
/// Every `test_every`-th client is test code.
fn dense(name: &str, clients: usize, services: usize, test_every: usize) -> Repo {
    let repo = Repo::new(name);
    for s in 0..services {
        repo.service(s, 1);
    }
    let calls: Vec<(usize, usize)> = (0..services).map(|s| (s, 0)).collect();
    for c in 0..clients {
        let file = if test_every > 0 && c % test_every == 0 {
            format!("web{c:03}/c.test.ts")
        } else {
            format!("web{c:03}/c.ts")
        };
        repo.client(&file, &[&calls]);
    }
    repo
}

/// A random small repository: services, clients (some test code) and
/// pads of uncalled routes.
fn random_repo(name: &str, rng: &mut Lcg) -> Repo {
    let repo = Repo::new(name);
    let services = 1 + rng.below(6);
    for s in 0..services {
        repo.service(s, 1 + rng.below(3));
    }
    for c in 0..=rng.below(6) {
        let calls: Vec<(usize, usize)> = (0..=rng.below(4))
            .map(|_| (rng.below(services), 0))
            .collect();
        let file = if rng.below(3) == 0 {
            format!("web{c:03}/src/c.test.ts")
        } else {
            format!("web{c:03}/src/c.ts")
        };
        repo.client(&file, &[&calls]);
    }
    for p in 0..rng.below(30) {
        repo.service(100 + p, 1);
    }
    repo
}

/// R-6 §5.6's S2 shape, scaled down: `folders` top-level folders, each with
/// a route, a Django model, a client making `per_folder` calls to random
/// other folders' routes, and a view reading another folder's model. Two
/// edge kinds, every relationship crossing folders.
fn s2(name: &str, folders: usize, per_folder: usize, seed: u64) -> Repo {
    let repo = Repo::new(name);
    let mut rng = Lcg(seed);
    for f in 0..folders {
        repo.service(f, 1);
        repo.write(
            &format!("svc{f:03}/models.py"),
            &format!(
                "from django.db import models\n\n\nclass M{f}(models.Model):\n    class Meta:\n        db_table = 't{f}'\n"
            ),
        );
        let other = (f + 1 + rng.below(folders - 1)) % folders;
        repo.write(
            &format!("svc{f:03}/views.py"),
            &format!(
                "from svc{other:03}.models import M{other}\n\n\ndef read{f}():\n    return M{other}.objects.all()\n"
            ),
        );
        let mut targets: Vec<usize> = (0..folders).filter(|&t| t != f).collect();
        let functions: Vec<Vec<(usize, usize)>> = (0..per_folder.min(targets.len()))
            .map(|_| vec![(targets.swap_remove(rng.below(targets.len())), 0)])
            .collect();
        let functions: Vec<&[(usize, usize)]> = functions.iter().map(Vec::as_slice).collect();
        repo.client(&format!("svc{f:03}/ui/c.ts"), &functions);
    }
    repo
}

// ---------------------------------------------------------------------------
// Helpers.

const START: CutRequest = CutRequest::Expanded(Vec::new());
const FILTERS: [TestFilter; 2] = [TestFilter::Include, TestFilter::Exclude];

fn idx(session: &AnalysisSession) -> &OverviewIndex {
    session.overview().expect("built")
}

fn limits(cut: usize, ceiling: usize, relationships: usize) -> OverviewLimits {
    OverviewLimits {
        max_cut_elements: cut,
        start_set_ceiling: ceiling,
        max_cut_relationships: relationships,
        ..OverviewLimits::DEFAULT
    }
}

/// Generous limits: nothing but the bound under test refuses.
fn open() -> OverviewLimits {
    limits(1_000_000, 2_000_000, 1_000_000)
}

fn entries(result: &CutResult) -> usize {
    result.aggregates.len() + result.hidden_relationships.len() + result.summary.internal.len()
}

fn text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("serialises")
}

fn floor(session: &AnalysisSession) -> usize {
    session
        .overview_cut_size(session.id(), &START)
        .expect("start set")
}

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
        usize::try_from(self.next()).expect("fits") % n
    }
}

/// Each child of an expanded group is expanded with probability `1 / odds`.
fn random_cut(index: &OverviewIndex, rng: &mut Lcg, odds: u64) -> Vec<GroupIndex> {
    let mut on = vec![false; index.groups.len()];
    on[0] = true;
    for g in &index.groups[1..] {
        let parent = g.parent.expect("parent");
        if on[parent] && rng.next() % odds == 0 {
            on[g.index] = true;
        }
    }
    (1..on.len()).filter(|&g| on[g]).collect()
}

/// Random cuts in both forms, the start set first.
fn some_cuts(index: &OverviewIndex, seed: u64, count: usize) -> Vec<CutRequest> {
    let mut rng = Lcg(seed);
    let mut cuts = vec![START, CutRequest::ExpandAll];
    for i in 0..count {
        cuts.push(CutRequest::Expanded(random_cut(
            index,
            &mut rng,
            1 + (i as u64 % 3),
        )));
    }
    cuts
}

/// The top-level members of a JSON array or object, as raw text slices.
fn split_top(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    assert!(matches!(bytes.first(), Some(b'[' | b'{')), "{text}");
    let mut parts = Vec::new();
    let (mut depth, mut in_string, mut escaped, mut start) = (0usize, false, false, 1usize);
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 && i > start {
                    parts.push(&text[start..i]);
                }
            }
            b',' if depth == 1 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts
}

/// One member of a JSON object, as raw text.
fn field<'t>(object: &'t str, name: &str) -> Option<&'t str> {
    split_top(object).into_iter().find_map(|member| {
        let end = member[1..].find('"').expect("a key") + 1;
        (serde_json::from_str::<String>(&member[..=end]).expect("key") == name)
            .then(|| &member[end + 2..])
    })
}

fn must<'t>(object: &'t str, name: &str) -> &'t str {
    field(object, name).unwrap_or_else(|| panic!("no {name}"))
}

fn tree(session: &AnalysisSession, limits: &OverviewLimits) -> String {
    session
        .overview_tree_json(session.id(), InitialCutParams::default(), limits)
        .expect("tree")
}

// ---------------------------------------------------------------------------
// Tests 1–18: the tree and the element cap.

/// Test 1, with test 30's reference: every field of the tree, checked
/// against the index, the layout and the initial cut, number by number and
/// float by float in its exact text.
#[test]
#[allow(clippy::too_many_lines)]
fn the_tree_carries_every_group_node_and_region_verbatim() {
    let repo = standard("t01");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let layout = session.overview_layout(id).expect("layout");
    let json = tree(&session, &OverviewLimits::DEFAULT);

    assert_eq!(must(&json, "schema"), r#""cartograph.overview/1""#);
    assert_eq!(must(&json, "analysis"), id.as_u64().to_string());
    assert_eq!(
        serde_json::from_str::<Value>(must(&json, "rules")).expect("rules"),
        json!({ "boundary": index.boundary_rule, "tests": index.tests_rule })
    );
    assert_eq!(
        must(&json, "calibrated"),
        cartograph_core::confidence::CALIBRATED.to_string()
    );
    let split = |s: cartograph_pipeline::overview::Split| json!({ "total": s.total, "test": s.test, "nonTest": s.non_test, "unknown": s.unknown });
    let coverage = |c: cartograph_pipeline::overview::Coverage| {
        json!({
            "filesRead": split(c.files_read),
            "filesFailed": split(c.files_failed),
            "filesWithParts": split(c.files_with_parts),
            "filesWithDiagnostics": split(c.files_with_diagnostics),
        })
    };
    assert_eq!(
        serde_json::from_str::<Value>(must(&json, "coverage")).expect("coverage"),
        coverage(index.root().counts.coverage)
    );
    assert_eq!(
        serde_json::from_str::<Value>(must(&json, "repositoryOnly")).expect("repositoryOnly"),
        json!({ "ormAmbiguous": index.orm_ambiguous })
    );

    // Groups, in index order, each field verbatim.
    let groups = split_top(must(&json, "groups"));
    assert_eq!(groups.len(), index.groups.len());
    for (g, entry) in index.groups.iter().zip(&groups) {
        assert_eq!(must(entry, "id"), text(&g.id));
        assert_eq!(must(entry, "index"), g.index.to_string());
        assert_eq!(
            must(entry, "parent"),
            g.parent
                .map_or_else(|| "null".to_owned(), |p| text(&index.groups[p].id))
        );
        assert_eq!(must(entry, "depth"), g.depth.to_string());
        let kind = match g.kind {
            GroupKind::Repository => "repository",
            GroupKind::Project => "project",
            GroupKind::Folder => "folder",
            GroupKind::File => "file",
            GroupKind::Unlocated => "unlocated",
        };
        assert_eq!(must(entry, "kind"), text(&kind));
        assert_eq!(must(entry, "path"), text(&g.path));
        assert_eq!(must(entry, "label"), text(&g.label));
        assert_eq!(
            must(entry, "region"),
            text(&layout.regions[g.index]),
            "the region is the layout's, verbatim"
        );
        assert_eq!(
            field(entry, "test").map(str::to_owned),
            g.test.map(|t| text(&t))
        );
        assert_eq!(field(entry, "structural"), g.structural.then_some("true"));
        assert_eq!(
            field(entry, "rootManifests").map(str::to_owned),
            g.root_manifests.as_ref().map(text)
        );
        assert_eq!(
            field(entry, "basis").map(|b| serde_json::from_str::<Value>(b).expect("basis")),
            g.basis
                .as_ref()
                .map(|b| json!({ "rule": b.rule, "files": b.files, "nested": b.nested }))
        );
        let c = &g.counts;
        let r = &c.requests;
        let mut requests = json!({
            "exact": split(r.exact),
            "strong": split(r.strong),
            "ambiguous": split(r.ambiguous),
            "no-match": split(r.no_match),
            "unsupported": split(r.unsupported),
        });
        if r.other.total > 0 {
            requests["other"] = split(r.other);
        }
        assert_eq!(
            serde_json::from_str::<Value>(must(entry, "counts")).expect("counts"),
            json!({
                "parts": split(c.parts),
                "coverage": coverage(c.coverage),
                "residual": { "filesRead": split(c.residual_files_read) },
                "languages": { "ts": c.languages.ts, "py": c.languages.py, "other": c.languages.other },
                "requests": requests,
                "diagnostics": split(c.diagnostics),
                "childGroups": c.child_groups,
                "revealed": c.revealed,
            })
        );
    }

    // Nodes, sorted by id, at the layout's coordinates.
    let nodes = split_top(must(&json, "nodes"));
    assert_eq!(nodes.len(), index.nodes.len());
    assert_eq!(nodes.len(), session.graph().node_count());
    for ((node, point), entry) in index.nodes.iter().zip(&layout.symbols).zip(&nodes) {
        assert_eq!(must(entry, "id"), node.id.as_u64().to_string());
        assert_eq!(must(entry, "group"), text(&index.groups[node.group].id));
        assert_eq!(must(entry, "test"), text(&node.test));
        assert_eq!(must(entry, "x"), text(&point.x));
        assert_eq!(must(entry, "y"), text(&point.y));
    }
    assert!(index.nodes.windows(2).all(|w| w[0].id < w[1].id));

    let file_group = split_top(must(&json, "fileGroup"));
    assert_eq!(file_group.len(), index.files.len());
    for ((path, g), entry) in index.files.iter().zip(&file_group) {
        assert_eq!(*entry, text(&(path, &index.groups[*g].id)));
    }

    let params = InitialCutParams::default();
    let initial = session.overview_initial_cut(id, params).expect("initial");
    let step = match initial.step {
        cartograph_desktop::overview::InitialCutStep::Full => "full",
        cartograph_desktop::overview::InitialCutStep::OverBudget => "over-budget",
        cartograph_desktop::overview::InitialCutStep::Structural => "structural",
        cartograph_desktop::overview::InitialCutStep::Fallback => "fallback",
    };
    assert_eq!(
        serde_json::from_str::<Value>(must(&json, "initialCut")).expect("initialCut"),
        json!({
            "expanded": initial.expanded,
            "budget": initial.budget,
            "childThreshold": initial.child_threshold,
            "floor": initial.floor,
            "overBudget": initial.over_budget,
            "elements": initial.elements,
            "step": step,
        })
    );
    assert_eq!(initial.floor, floor(&session), "one floor everywhere");
    assert_eq!(must(&json, "extent"), text(&layout.extent));
    // Nothing else is on the wire.
    let keys: Vec<String> = split_top(&json)
        .iter()
        .map(|m| serde_json::from_str(&m[..=m[1..].find('"').expect("key") + 1]).expect("key"))
        .collect();
    assert_eq!(
        keys,
        [
            "schema",
            "analysis",
            "rules",
            "calibrated",
            "coverage",
            "repositoryOnly",
            "groups",
            "nodes",
            "fileGroup",
            "initialCut",
            "limits",
            "extent"
        ]
    );
}

/// Test 2.
#[test]
fn the_initial_cut_is_always_servable() {
    let mut rng = Lcg(0x0002);
    for case in 0..4 {
        let repo = random_repo(&format!("t02-{case}"), &mut rng);
        let session = repo.session();
        for _ in 0..5 {
            let params = InitialCutParams {
                budget: 1 + rng.below(MAX_CUT_ELEMENTS),
                child_threshold: 1 + rng.below(20),
            };
            let initial = session
                .overview_initial_cut(session.id(), params)
                .expect("initial");
            for tests in FILTERS {
                session
                    .overview_cut_within(
                        session.id(),
                        &CutRequest::Expanded(initial.expanded.clone()),
                        tests,
                        &OverviewLimits::DEFAULT,
                    )
                    .unwrap_or_else(|e| panic!("case {case}, {params:?}: {e:?}"));
            }
        }
    }
}

/// Test 3.
#[test]
fn the_start_set_is_exempt_up_to_the_ceiling() {
    let repo = wide("t03", 12);
    let session = repo.session();
    let f = floor(&session);
    assert_eq!(f, 12);
    let reference = session
        .overview_cut(session.id(), &START, TestFilter::Include)
        .expect("start set");
    // Floor = C + 1, and floor = H: served whole, nothing truncated.
    for ceiling in [f, f + 1, START_SET_CEILING] {
        let served = session
            .overview_cut_within(
                session.id(),
                &START,
                TestFilter::Include,
                &limits(f - 1, ceiling, MAX_CUT_RELATIONSHIPS),
            )
            .expect("exempt");
        assert_eq!(served.elements.len(), f);
        assert_eq!(served, reference);
    }
}

/// Test 4.
#[test]
fn the_ceiling_boundary_is_exact() {
    let repo = wide("t04", 9);
    let session = repo.session();
    let id = session.id();
    let f = floor(&session);
    let at = limits(1, f, MAX_CUT_RELATIONSHIPS);
    assert!(
        session
            .overview_cut_within(id, &START, TestFilter::Exclude, &at)
            .is_ok()
    );
    assert!(
        session
            .overview_tree_json(id, InitialCutParams::default(), &at)
            .is_ok()
    );

    let over = limits(1, f - 1, MAX_CUT_RELATIONSHIPS);
    let expected = CutLimit {
        requested_elements: f,
        max_elements: f - 1,
        form: CutForm::StartSet,
    };
    for tests in FILTERS {
        let refused = session
            .overview_cut_within(id, &START, tests, &over)
            .expect_err("too wide");
        assert_eq!(refused.kind, DesktopErrorKind::RepositoryTooWide);
        assert_eq!(refused.cut_limit.as_deref().copied(), Some(expected));
        let from_tree = session
            .overview_tree_json(id, InitialCutParams::default(), &over)
            .expect_err("too wide");
        assert_eq!(from_tree, refused, "the tree refuses with the same body");
    }
}

/// Test 5: the tampering case. Expanding a top-level group that reveals one
/// element gives a cut exactly as wide as the start set; it is not the start
/// set, so the cap applies to it.
#[test]
fn a_cut_with_the_floors_element_count_is_not_the_start_set() {
    let repo = standard("t05");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let f = floor(&session);
    // `svc000` holds one file and nothing else: expanding it swaps one
    // element for one.
    let top = *index
        .root()
        .children
        .iter()
        .find(|&&g| index.groups[g].counts.revealed == 1)
        .expect("a top-level group revealing one element");
    let request = CutRequest::Expanded(vec![top]);
    assert_eq!(session.overview_cut_size(id, &request).expect("size"), f);
    let refused = session
        .overview_cut_within(id, &request, TestFilter::Include, &limits(f - 1, f, 100))
        .expect_err("not exempt");
    assert_eq!(refused.kind, DesktopErrorKind::CutTooLarge);
    assert_eq!(
        refused.cut_limit.as_deref().copied(),
        Some(CutLimit {
            requested_elements: f,
            max_elements: f - 1,
            form: CutForm::Expanded,
        })
    );
    // The start set itself is served under the same limits.
    assert!(
        session
            .overview_cut_within(id, &START, TestFilter::Include, &limits(f - 1, f, 100))
            .is_ok()
    );
}

/// Test 6.
#[test]
fn root_listed_or_repeated_is_the_same_start_set() {
    let repo = standard("t06");
    let session = repo.session();
    let tight = limits(1, START_SET_CEILING, MAX_CUT_RELATIONSHIPS);
    for tests in FILTERS {
        let results: Vec<CutResult> = [vec![], vec![0], vec![0, 0]]
            .into_iter()
            .map(|list| {
                let request = CutRequest::Expanded(list);
                let result = session
                    .overview_cut_within(session.id(), &request, tests, &tight)
                    .expect("exempt");
                // Byte for byte R-4's own response to the same request.
                let reference = session
                    .overview_cut(session.id(), &request, tests)
                    .expect("R-4");
                assert_eq!(text(&result), text(&reference));
                result
            })
            .collect();
        // R-4 echoes the request's list, sorted and deduplicated; everything
        // else is the one start set.
        assert_eq!(results[0].expanded, Vec::<usize>::new());
        assert_eq!(results[1].expanded, vec![0]);
        assert_eq!(text(&results[1]), text(&results[2]));
        let mut echoed = results[0].clone();
        echoed.expanded = vec![0];
        assert_eq!(text(&echoed), text(&results[1]));
        let prepared = session
            .prepare_cut(
                session.id(),
                &CutRequest::Expanded(vec![0, 0]),
                tests,
                &tight,
            )
            .expect("prepared");
        assert!(prepared.is_start_set());
    }
}

/// Test 7.
#[test]
fn expand_all_is_never_exempt() {
    let repo = standard("t07");
    let session = repo.session();
    let id = session.id();
    let f = floor(&session);
    let all = session
        .overview_cut_size(id, &CutRequest::ExpandAll)
        .expect("size");
    assert!(f < all);
    let refused = session
        .overview_cut_within(
            id,
            &CutRequest::ExpandAll,
            TestFilter::Include,
            &limits(all - 1, START_SET_CEILING, MAX_CUT_RELATIONSHIPS),
        )
        .expect_err("capped");
    assert_eq!(refused.kind, DesktopErrorKind::CutTooLarge);
    assert_eq!(
        refused.cut_limit.as_deref().copied(),
        Some(CutLimit {
            requested_elements: all,
            max_elements: all - 1,
            form: CutForm::ExpandAll,
        })
    );
    assert!(
        session
            .overview_cut_within(
                id,
                &CutRequest::ExpandAll,
                TestFilter::Include,
                &limits(all, START_SET_CEILING, MAX_CUT_RELATIONSHIPS),
            )
            .is_ok()
    );
}

/// Test 8.
#[test]
fn every_non_start_cut_respects_the_cap() {
    let repo = standard("t08");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let f = floor(&session);
    let cap = f + 4;
    let bounds = limits(cap, START_SET_CEILING, MAX_CUT_RELATIONSHIPS);
    let (mut served, mut refused) = (0, 0);
    for request in some_cuts(index, 0x0008, 60) {
        let size = session.overview_cut_size(id, &request).expect("size");
        let prepared = session.prepare_cut(id, &request, TestFilter::Include, &bounds);
        let start = prepared
            .as_ref()
            .is_ok_and(cartograph_desktop::overview::PreparedCut::is_start_set);
        let result = session.overview_cut_within(id, &request, TestFilter::Include, &bounds);
        if start || size <= cap {
            assert!(result.is_ok(), "{request:?}: {size} elements");
            served += 1;
        } else {
            let error = result.expect_err("over the cap");
            assert_eq!(error.kind, DesktopErrorKind::CutTooLarge);
            let limit = error.cut_limit.as_deref().copied().expect("cutLimit");
            assert_eq!(limit.requested_elements, size);
            assert_eq!(limit.max_elements, cap);
            assert_ne!(limit.form, CutForm::StartSet);
            refused += 1;
        }
    }
    assert!(
        served > 0 && refused > 0,
        "{served} served, {refused} refused"
    );
}

/// Test 9.
#[test]
fn the_cap_decision_ignores_the_test_filter() {
    let repo = standard("t09");
    let session = repo.session();
    let index = idx(&session);
    let bounds = limits(
        floor(&session) + 3,
        START_SET_CEILING,
        MAX_CUT_RELATIONSHIPS,
    );
    for request in some_cuts(index, 0x0009, 60) {
        let decide = |tests| {
            session
                .overview_cut_within(session.id(), &request, tests, &bounds)
                .map(|_| ())
        };
        assert_eq!(
            decide(TestFilter::Include),
            decide(TestFilter::Exclude),
            "{request:?}"
        );
    }
}

/// Test 10.
#[test]
fn refusals_keep_their_order() {
    let repo = standard("t10");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let nothing = limits(0, 0, 0);
    let kind = |analysis, list: Vec<usize>| {
        session
            .overview_cut_within(
                analysis,
                &CutRequest::Expanded(list),
                TestFilter::Include,
                &nothing,
            )
            .expect_err("refused")
            .kind
    };
    let deep = index
        .groups
        .iter()
        .find(|g| g.depth == 2)
        .expect("a depth-2 group")
        .index;
    let stale = id.next();
    // Stale before an unknown index, before an unclosed cut, before the cap.
    assert_eq!(
        kind(stale, vec![deep, 9_999]),
        DesktopErrorKind::StaleSelection
    );
    assert_eq!(kind(id, vec![deep, 9_999]), DesktopErrorKind::UnknownGroup);
    assert_eq!(kind(id, vec![deep]), DesktopErrorKind::InvalidCut);
    assert_eq!(
        kind(id, vec![index.groups[deep].parent.expect("parent"), deep]),
        DesktopErrorKind::CutTooLarge
    );
    // The start set: stale and wide are still in order.
    assert_eq!(kind(stale, vec![]), DesktopErrorKind::StaleSelection);
    assert_eq!(kind(id, vec![]), DesktopErrorKind::RepositoryTooWide);
    // No overview at all.
    let bare = analyse(repo.path(), false);
    assert_eq!(
        bare.overview_cut_within(bare.id(), &START, TestFilter::Include, &nothing)
            .expect_err("no overview")
            .kind,
        DesktopErrorKind::NoOverview
    );
    assert_eq!(
        bare.overview_tree_json(bare.id(), InitialCutParams::default(), &nothing)
            .expect_err("no overview")
            .kind,
        DesktopErrorKind::NoOverview
    );
    // Nothing invalid or over a limit was ever aggregated.
    assert_eq!(session.overview_aggregations(), 0);
}

/// Test 11 (13.1 AC9).
#[test]
fn a_smaller_cut_after_a_refusal_is_unaffected() {
    let repo = standard("t11");
    let first = repo.session();
    let index = idx(&first);
    let bounds = limits(floor(&first) + 2, START_SET_CEILING, MAX_CUT_RELATIONSHIPS);
    let small = CutRequest::Expanded(vec![index.root().children[0]]);
    let alone = text(
        &first
            .overview_cut_within(first.id(), &small, TestFilter::Exclude, &bounds)
            .expect("small"),
    );
    let second = repo.session();
    let refused = second
        .overview_cut_within(
            second.id(),
            &CutRequest::ExpandAll,
            TestFilter::Exclude,
            &bounds,
        )
        .expect_err("too large");
    assert_eq!(refused.kind, DesktopErrorKind::CutTooLarge);
    let after = text(
        &second
            .overview_cut_within(second.id(), &small, TestFilter::Exclude, &bounds)
            .expect("small"),
    );
    assert_eq!(after, alone);
}

/// Test 12.
#[test]
fn existing_error_bodies_are_byte_identical() {
    let repo = standard("t12");
    let session = repo.session();
    let id = session.id();
    let stale = session
        .overview_cut(id.next(), &START, TestFilter::Include)
        .expect_err("stale");
    assert_eq!(
        text(&stale),
        r#"{"kind":"staleSelection","message":"That view belongs to an earlier analysis.","hint":"Open the Architecture Overview again for the current analysis."}"#
    );
    let deep = idx(&session)
        .groups
        .iter()
        .find(|g| g.depth == 2)
        .expect("depth 2")
        .index;
    let unclosed = session
        .overview_cut(id, &CutRequest::Expanded(vec![deep]), TestFilter::Include)
        .expect_err("unclosed");
    assert_eq!(
        text(&unclosed),
        format!(
            r#"{{"kind":"invalidCut","message":"Group {deep} is expanded, but the group containing it is not.","hint":"Expand a group only after expanding every group above it."}}"#
        )
    );
    assert_eq!(
        text(&DesktopError::internal("A defect.")),
        r#"{"kind":"internal","message":"A defect.","hint":"This is a defect in Cartograph. Please report it."}"#
    );
    // Every kind that existed before R-6 serialises exactly as before, and an
    // old body still reads back.
    let old = [
        (DesktopErrorKind::NotFound, "notFound"),
        (DesktopErrorKind::NotADirectory, "notADirectory"),
        (DesktopErrorKind::PermissionDenied, "permissionDenied"),
        (DesktopErrorKind::NoSupportedSources, "noSupportedSources"),
        (DesktopErrorKind::AnalysisFailed, "analysisFailed"),
        (DesktopErrorKind::Cancelled, "cancelled"),
        (DesktopErrorKind::StaleSelection, "staleSelection"),
        (DesktopErrorKind::UnknownEdge, "unknownEdge"),
        (DesktopErrorKind::UnknownNode, "unknownNode"),
        (DesktopErrorKind::NoAnalysis, "noAnalysis"),
        (DesktopErrorKind::InvalidQuestion, "invalidQuestion"),
        (DesktopErrorKind::NoOverview, "noOverview"),
        (DesktopErrorKind::UnknownGroup, "unknownGroup"),
        (DesktopErrorKind::InvalidCut, "invalidCut"),
        (DesktopErrorKind::InvalidMembersQuery, "invalidMembersQuery"),
        (DesktopErrorKind::Internal, "internal"),
    ];
    for (kind, name) in old {
        let plain = DesktopError::new(kind, "m");
        assert_eq!(
            text(&plain),
            format!(r#"{{"kind":"{name}","message":"m"}}"#)
        );
        let hinted = plain.clone().with_hint("h");
        let body = text(&hinted);
        assert_eq!(
            body,
            format!(r#"{{"kind":"{name}","message":"m","hint":"h"}}"#)
        );
        assert_eq!(
            serde_json::from_str::<DesktopError>(&body).expect("reads back"),
            hinted
        );
    }
}

/// Test 13.
#[test]
fn new_kinds_serialise_under_their_agreed_names() {
    for (kind, name) in [
        (DesktopErrorKind::CutTooLarge, "cutTooLarge"),
        (DesktopErrorKind::RepositoryTooWide, "repositoryTooWide"),
        (DesktopErrorKind::RepositoryTooDense, "repositoryTooDense"),
        (DesktopErrorKind::CutTooDense, "cutTooDense"),
        (DesktopErrorKind::OverviewTooLarge, "overviewTooLarge"),
    ] {
        assert_eq!(text(&kind), format!(r#""{name}""#));
    }
    for (form, name) in [
        (CutForm::Expanded, "expanded"),
        (CutForm::ExpandAll, "expandAll"),
        (CutForm::StartSet, "startSet"),
    ] {
        assert_eq!(text(&form), format!(r#""{name}""#));
    }
    let error = DesktopError::new(DesktopErrorKind::CutTooLarge, "m").with_cut_limit(CutLimit {
        requested_elements: 3,
        max_elements: 2,
        form: CutForm::ExpandAll,
    });
    assert_eq!(
        text(&error),
        r#"{"kind":"cutTooLarge","message":"m","cutLimit":{"requestedElements":3,"maxElements":2,"form":"expandAll"}}"#
    );
    let error = DesktopError::new(DesktopErrorKind::CutTooDense, "m").with_relationship_limit(
        RelationshipLimit {
            relationships_at_least: 11,
            max_relationships: 10,
            form: CutForm::Expanded,
        },
    );
    assert_eq!(
        text(&error),
        r#"{"kind":"cutTooDense","message":"m","relationshipLimit":{"relationshipsAtLeast":11,"maxRelationships":10,"form":"expanded"}}"#
    );
    let error =
        DesktopError::new(DesktopErrorKind::OverviewTooLarge, "m").with_tree_limit(TreeLimit {
            bytes_at_least: 9,
            max_bytes: 8,
            groups: 2,
            nodes: 1,
        });
    assert_eq!(
        text(&error),
        r#"{"kind":"overviewTooLarge","message":"m","treeLimit":{"bytesAtLeast":9,"maxBytes":8,"groups":2,"nodes":1}}"#
    );
    for body in [
        text(&error),
        r#"{"kind":"cutTooLarge","message":"m","cutLimit":{"requestedElements":3,"maxElements":2,"form":"startSet"}}"#.to_owned(),
    ] {
        let read: DesktopError = serde_json::from_str(&body).expect("reads back");
        assert_eq!(text(&read), body);
    }
}

/// Test 14.
#[test]
fn limits_are_ordered() {
    const _: () = assert!(PROVISIONAL_BUDGET <= MAX_CUT_ELEMENTS);
    const _: () = assert!(MAX_CUT_ELEMENTS < START_SET_CEILING);
    assert_eq!(MAX_CUT_ELEMENTS, 2_000);
    assert_eq!(START_SET_CEILING, 5_000);
    assert_eq!(MAX_CUT_RELATIONSHIPS, 10_000);
    assert_eq!(MAX_TREE_BYTES, 33_554_432);
    assert_eq!(MAX_REQUEST_TARGET, 12_288);
    assert_eq!(MAX_MEMBERS_PAGE, 500);
    assert_eq!(
        OverviewLimits::DEFAULT,
        OverviewLimits {
            max_cut_elements: MAX_CUT_ELEMENTS,
            start_set_ceiling: START_SET_CEILING,
            max_cut_relationships: MAX_CUT_RELATIONSHIPS,
            max_tree_bytes: MAX_TREE_BYTES,
            max_request_target: MAX_REQUEST_TARGET,
        }
    );
    assert_eq!(OverviewLimits::default(), OverviewLimits::DEFAULT);
}

/// Test 15: every cut the bounded path accepts is R-4's own result, figure
/// for figure, so R-4's conservation (which its suite checks on these same
/// cuts) carries over; K1 and K6 are rechecked here.
#[test]
fn bounded_cuts_still_conserve_everything() {
    let repo = standard("t15");
    let session = repo.session();
    let id = session.id();
    let mut accepted = 0;
    for request in some_cuts(idx(&session), 0x0015, 40) {
        for tests in FILTERS {
            let Ok(bounded) =
                session.overview_cut_within(id, &request, tests, &OverviewLimits::DEFAULT)
            else {
                continue;
            };
            let reference = session.overview_cut(id, &request, tests).expect("R-4");
            assert_eq!(text(&bounded), text(&reference), "{request:?} {tests:?}");
            let total: usize = bounded.summary.per_kind.iter().map(|k| k.total).sum();
            assert_eq!(total, session.graph().edge_count(), "K6");
            for k in &bounded.summary.per_kind {
                assert_eq!(k.total, k.excluded + k.aggregated + k.internal, "K1");
            }
            accepted += 1;
        }
    }
    assert!(accepted >= 80);
}

/// Test 16.
#[test]
fn empty_hollow_and_unlocated_only_trees() {
    // Files, but no node: the tree is the repository alone.
    let empty = Repo::new("t16-empty");
    empty.write("lib/util.py", "def helper():\n    return 1\n");
    let session = empty.session();
    assert_eq!(session.graph().node_count(), 0);
    assert_eq!(floor(&session), 0);
    let nothing = limits(0, 0, 0);
    let start = session
        .overview_cut_within(session.id(), &START, TestFilter::Include, &nothing)
        .expect("an empty start set is within every limit");
    assert!(start.elements.is_empty());
    assert!(
        session
            .overview_tree_json(
                session.id(),
                InitialCutParams::default(),
                &OverviewLimits::DEFAULT
            )
            .is_ok()
    );

    // Hollow projects only: each is a displayed group, counted in the floor.
    let hollow = Repo::new("t16-hollow");
    for p in 0..3 {
        hollow.write(&format!("p{p}/pyproject.toml"), "[project]\nname = 'p'\n");
        hollow.write(&format!("p{p}/m.py"), "def helper():\n    return 1\n");
    }
    let session = hollow.session();
    let index = idx(&session);
    let hollows = index.groups.iter().filter(|g| g.is_hollow()).count();
    assert_eq!(hollows, 3);
    assert_eq!(index.root().children.len(), 3, "the hollow projects alone");
    let f = floor(&session);
    assert_eq!(f, index.root().children.len());
    assert!(f >= hollows);
    assert!(
        session
            .overview_cut_within(session.id(), &START, TestFilter::Include, &limits(0, f, 10))
            .is_ok()
    );
    assert_eq!(
        session
            .overview_cut_within(
                session.id(),
                &START,
                TestFilter::Include,
                &limits(0, f - 1, 10)
            )
            .expect_err("wide")
            .kind,
        DesktopErrorKind::RepositoryTooWide
    );

    // Unlocated groups: an ORM table has no file; its `<Kind>` group is a
    // top-level group, counted in the floor like any other.
    let orm = Repo::new("t16-orm");
    orm.write(
        "api/shop/models.py",
        "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
    );
    orm.write(
        "api/shop/views.py",
        "from shop.models import Order\n\n\ndef list_orders():\n    return Order.objects.all()\n",
    );
    orm.write("api/pyproject.toml", "[project]\nname = 'api'\n");
    let session = orm.session();
    let index = idx(&session);
    let unlocated: Vec<usize> = index
        .groups
        .iter()
        .filter(|g| g.kind == GroupKind::Unlocated)
        .map(|g| g.index)
        .collect();
    assert!(!unlocated.is_empty(), "the table makes a <Kind> group");
    for g in &unlocated {
        assert_eq!(index.groups[*g].parent, Some(0));
    }
    assert_eq!(floor(&session), index.root().children.len());
    let start = session
        .overview_cut_within(session.id(), &START, TestFilter::Include, &open())
        .expect("start set");
    assert_eq!(start.elements.len(), floor(&session));
}

/// Test 17: on an S2-shaped tree, a cut over the relationship limit is
/// refused while it is aggregated, before any response is mapped or
/// serialised, and served at the limit.
#[test]
fn dense_cuts_are_refused_before_serialisation() {
    let repo = s2("t17", 24, 8, 0x17);
    let probe = repo.session();
    let index = idx(&probe);
    let start = probe
        .overview_cut(probe.id(), &START, TestFilter::Include)
        .expect("start set");
    let kinds = start
        .summary
        .per_kind
        .iter()
        .filter(|k| k.total > 0)
        .count();
    assert!(kinds >= 2, "S2 carries more than one kind: {kinds}");
    // 24 folders, plus the unlocated group the ORM tables sit in.
    let unlocated = index
        .root()
        .children
        .iter()
        .filter(|&&g| index.groups[g].kind == GroupKind::Unlocated)
        .count();
    assert!(unlocated >= 1);
    assert_eq!(floor(&probe), 24 + unlocated);
    let one = CutRequest::Expanded(vec![index.root().children[0]]);
    for (request, form) in [
        (START, CutForm::StartSet),
        (one, CutForm::Expanded),
        (CutRequest::ExpandAll, CutForm::ExpandAll),
    ] {
        for tests in FILTERS {
            let n = entries(
                &probe
                    .overview_cut(probe.id(), &request, tests)
                    .expect("cut"),
            );
            assert!(n > 100, "{form:?}: {n}");
            let session = repo.session();
            let at = session
                .overview_cut_within(session.id(), &request, tests, &limits(1_000, 1_000, n))
                .expect("at the limit");
            assert_eq!(entries(&at), n);
            let session = repo.session();
            let refused = session
                .overview_cut_within(session.id(), &request, tests, &limits(1_000, 1_000, n - 1))
                .expect_err("over the limit");
            let expected = if form == CutForm::StartSet {
                DesktopErrorKind::RepositoryTooDense
            } else {
                DesktopErrorKind::CutTooDense
            };
            assert_eq!(refused.kind, expected);
            assert_eq!(
                refused.relationship_limit.as_deref().copied(),
                Some(RelationshipLimit {
                    relationships_at_least: n,
                    max_relationships: n - 1,
                    form,
                })
            );
            assert_eq!(
                session.overview_aggregations(),
                1,
                "one bounded aggregation"
            );
        }
    }
}

/// Test 18: the measurement record over real repositories (ignored).
#[test]
#[ignore = "needs real repositories; set CARTOGRAPH_OVERVIEW_DATASETS"]
fn response_sizes() {
    let Ok(list) = std::env::var("CARTOGRAPH_OVERVIEW_DATASETS") else {
        println!("CARTOGRAPH_OVERVIEW_DATASETS is not set");
        return;
    };
    for path in list.split(';').filter(|p| !p.is_empty()) {
        let session = analyse(Path::new(path), true);
        let id = session.id();
        let started = Instant::now();
        let tree =
            session.overview_tree_json(id, InitialCutParams::default(), &OverviewLimits::DEFAULT);
        let tree_time = started.elapsed();
        println!(
            "{path}: groups {}, nodes {}, floor {}, tree {} in {tree_time:?}",
            idx(&session).groups.len(),
            idx(&session).nodes.len(),
            floor(&session),
            tree.as_ref()
                .map_or_else(|e| format!("{:?}", e.kind), |t| format!("{} B", t.len())),
        );
        let initial = session
            .overview_initial_cut(id, InitialCutParams::default())
            .expect("initial");
        for (label, request) in [
            ("start set", START),
            (
                "initial cut",
                CutRequest::Expanded(initial.expanded.clone()),
            ),
            ("expandAll", CutRequest::ExpandAll),
        ] {
            for tests in FILTERS {
                let started = Instant::now();
                let result =
                    session.overview_cut_within(id, &request, tests, &OverviewLimits::DEFAULT);
                let elapsed = started.elapsed();
                match result {
                    Ok(cut) => println!(
                        "  {label:<11} {tests:?}: elements {}, contexts {}, aggregates {}, hidden {}, internal {}, {} B, {elapsed:?}",
                        cut.elements.len(),
                        cut.contexts.len(),
                        cut.aggregates.len(),
                        cut.hidden_relationships.len(),
                        cut.summary.internal.len(),
                        text(&cut).len()
                    ),
                    Err(e) => {
                        println!("  {label:<11} {tests:?}: refused {:?}, {elapsed:?}", e.kind);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests 19–27, 39, 40 and 54: the relationship guard.

/// Test 19.
#[test]
fn the_relationship_guard_ignores_the_test_filter() {
    let repo = dense("t19", 5, 4, 2);
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let mut rng = Lcg(0x0019);
    for request in some_cuts(index, 0x0019, 30) {
        let count = |tests| entries(&session.overview_cut(id, &request, tests).expect("cut"));
        let n = count(TestFilter::Include);
        assert_eq!(n, count(TestFilter::Exclude), "{request:?}");
        let limit = rng.below(n + 2);
        // A fresh session each time, so no start-set record decides.
        let fresh = repo.session();
        let decide = |tests| {
            fresh
                .overview_cut_within(fresh.id(), &request, tests, &limits(1_000, 1_000, limit))
                .map(|_| ())
        };
        assert_eq!(decide(TestFilter::Include), decide(TestFilter::Exclude));
    }
}

/// Tests 20 and 40 (`relationshipsAtLeast`).
#[test]
fn a_dense_start_set_is_repository_too_dense() {
    let repo = dense("t20", 4, 5, 0);
    let probe = repo.session();
    let n = entries(
        &probe
            .overview_cut(probe.id(), &START, TestFilter::Include)
            .expect("start set"),
    );
    assert_eq!(n, 20, "four clients × five services");

    let session = repo.session();
    assert!(
        session
            .overview_cut_within(
                session.id(),
                &START,
                TestFilter::Include,
                &limits(1, 100, n)
            )
            .is_ok()
    );
    let session = repo.session();
    let refused = session
        .overview_cut_within(
            session.id(),
            &START,
            TestFilter::Include,
            &limits(1, 100, n - 1),
        )
        .expect_err("dense");
    assert_eq!(refused.kind, DesktopErrorKind::RepositoryTooDense);
    assert_eq!(
        refused.relationship_limit.as_deref().copied(),
        Some(RelationshipLimit {
            relationships_at_least: n,
            max_relationships: n - 1,
            form: CutForm::StartSet,
        })
    );
    assert!(
        refused.cut_limit.as_deref().copied().is_none()
            && refused.tree_limit.as_deref().copied().is_none()
    );
    // The tree is still served for the same analysis.
    assert!(
        session
            .overview_tree_json(
                session.id(),
                InitialCutParams::default(),
                &limits(1, 100, n - 1)
            )
            .is_ok()
    );
}

/// Tests 21 and 40.
#[test]
fn the_relationship_boundary_is_exact_for_ordinary_cuts() {
    let repo = dense("t21", 4, 5, 0);
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let one = CutRequest::Expanded(vec![index.root().children[0]]);
    for (request, form) in [
        (one, CutForm::Expanded),
        (CutRequest::ExpandAll, CutForm::ExpandAll),
    ] {
        let n = entries(
            &session
                .overview_cut(id, &request, TestFilter::Include)
                .expect("cut"),
        );
        assert!(n > 1);
        assert!(
            session
                .overview_cut_within(id, &request, TestFilter::Include, &limits(1_000, 1_000, n))
                .is_ok()
        );
        let refused = session
            .overview_cut_within(
                id,
                &request,
                TestFilter::Include,
                &limits(1_000, 1_000, n - 1),
            )
            .expect_err("dense");
        assert_eq!(refused.kind, DesktopErrorKind::CutTooDense);
        assert_eq!(
            refused.relationship_limit.as_deref().copied(),
            Some(RelationshipLimit {
                relationships_at_least: n,
                max_relationships: n - 1,
                form,
            })
        );
    }
}

/// Test 22.
#[test]
fn the_element_cap_is_checked_before_the_relationship_guard() {
    let repo = dense("t22", 4, 5, 0);
    let session = repo.session();
    let id = session.id();
    let both = limits(1, 1, 1);
    let refused = session
        .overview_cut_within(id, &CutRequest::ExpandAll, TestFilter::Include, &both)
        .expect_err("over both");
    assert_eq!(refused.kind, DesktopErrorKind::CutTooLarge);
    let refused = session
        .overview_cut_within(id, &START, TestFilter::Include, &both)
        .expect_err("over both");
    assert_eq!(refused.kind, DesktopErrorKind::RepositoryTooWide);
    assert_eq!(session.overview_aggregations(), 0, "no aggregation ran");
}

/// Test 23.
#[test]
fn a_density_refusal_leaves_later_cuts_unaffected() {
    let repo = dense("t23", 4, 5, 2);
    let first = repo.session();
    let index = idx(&first);
    let small_limit = limits(1_000, 1_000, 6);
    let small = CutRequest::Expanded(vec![index.root().children[0]]);
    let probe = entries(
        &first
            .overview_cut(first.id(), &small, TestFilter::Exclude)
            .expect("cut"),
    );
    let bounds = limits(1_000, 1_000, probe.max(small_limit.max_cut_relationships));
    let alone = text(
        &first
            .overview_cut_within(first.id(), &small, TestFilter::Exclude, &bounds)
            .expect("small"),
    );
    let second = repo.session();
    let refused = second
        .overview_cut_within(
            second.id(),
            &CutRequest::ExpandAll,
            TestFilter::Exclude,
            &limits(1_000, 1_000, probe - 1),
        )
        .expect_err("dense");
    assert_eq!(refused.kind, DesktopErrorKind::CutTooDense);
    let after = text(
        &second
            .overview_cut_within(second.id(), &small, TestFilter::Exclude, &bounds)
            .expect("small"),
    );
    assert_eq!(after, alone);
}

/// Test 25.
#[test]
fn limits_advertise_every_bound() {
    let repo = standard("t25");
    let session = repo.session();
    let json = tree(&session, &OverviewLimits::DEFAULT);
    assert_eq!(
        serde_json::from_str::<Value>(must(&json, "limits")).expect("limits"),
        json!({
            "maxCutElements": MAX_CUT_ELEMENTS,
            "startSetCeiling": START_SET_CEILING,
            "maxMembersPage": MAX_MEMBERS_PAGE,
            "maxCutRelationships": MAX_CUT_RELATIONSHIPS,
            "maxRequestTarget": MAX_REQUEST_TARGET,
            "maxTreeBytes": MAX_TREE_BYTES,
        })
    );
    assert!(
        field(must(&json, "limits"), "maxRequestHead").is_none(),
        "withdrawn"
    );
    // The limits passed in are the limits advertised.
    let custom = OverviewLimits {
        max_cut_elements: 7,
        start_set_ceiling: 1_000,
        max_cut_relationships: 11,
        max_tree_bytes: 1 << 24,
        max_request_target: 99,
    };
    let json = tree(&session, &custom);
    assert_eq!(
        serde_json::from_str::<Value>(must(&json, "limits")).expect("limits"),
        json!({
            "maxCutElements": 7,
            "startSetCeiling": 1_000,
            "maxMembersPage": MAX_MEMBERS_PAGE,
            "maxCutRelationships": 11,
            "maxRequestTarget": 99,
            "maxTreeBytes": 1 << 24,
        })
    );
}

/// Test 26: why a dense start set's refusal is final.
#[test]
fn expanding_never_lowers_the_relationship_count() {
    let repo = standard("t26");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let mut rng = Lcg(0x0026);
    for _ in 0..60 {
        let list = random_cut(index, &mut rng, 2);
        let expanded: Vec<bool> = (0..index.groups.len())
            .map(|g| g == 0 || list.contains(&g))
            .collect();
        // A collapsed group whose parent is expanded: expanding it keeps the
        // cut closed.
        let candidates: Vec<usize> = index.groups[1..]
            .iter()
            .filter(|g| !expanded[g.index] && g.parent.is_some_and(|p| expanded[p]))
            .map(|g| g.index)
            .collect();
        if candidates.is_empty() {
            continue;
        }
        let extra = candidates[rng.below(candidates.len())];
        let mut finer = list.clone();
        finer.push(extra);
        for tests in FILTERS {
            let before = entries(
                &session
                    .overview_cut(id, &CutRequest::Expanded(list.clone()), tests)
                    .expect("cut"),
            );
            let after = entries(
                &session
                    .overview_cut(id, &CutRequest::Expanded(finer.clone()), tests)
                    .expect("cut"),
            );
            assert!(after >= before, "{list:?} + {extra}: {before} → {after}");
        }
    }
}

/// Test 27.
#[test]
fn the_start_set_decision_is_recorded() {
    let repo = dense("t27", 4, 5, 2);
    // A refused start set: aggregated once, then answered from the record,
    // under either filter, with the same body.
    let session = repo.session();
    let id = session.id();
    let tight = limits(1, 100, 10);
    let first = session
        .overview_cut_within(id, &START, TestFilter::Include, &tight)
        .expect_err("dense");
    assert_eq!(session.overview_aggregations(), 1);
    for tests in [
        TestFilter::Include,
        TestFilter::Exclude,
        TestFilter::Include,
    ] {
        let again = session
            .overview_cut_within(id, &START, tests, &tight)
            .expect_err("dense");
        assert_eq!(text(&again), text(&first));
    }
    assert_eq!(session.overview_aggregations(), 1, "recorded, never re-run");
    // A smaller limit follows from the record too; a larger one does not.
    let smaller = session
        .overview_cut_within(id, &START, TestFilter::Include, &limits(1, 100, 3))
        .expect_err("dense");
    assert_eq!(
        smaller
            .relationship_limit
            .as_deref()
            .copied()
            .expect("limit")
            .relationships_at_least,
        4
    );
    assert_eq!(session.overview_aggregations(), 1);
    assert!(
        session
            .overview_cut_within(id, &START, TestFilter::Include, &limits(1, 100, 1_000))
            .is_ok()
    );
    assert_eq!(session.overview_aggregations(), 2);

    // An admitted start set: its bytes are unchanged by the record, and it is
    // aggregated each time (only the decision is kept, not the response).
    let session = repo.session();
    let id = session.id();
    let bodies: Vec<String> = (0..3)
        .map(|_| {
            text(
                &session
                    .overview_cut_within(id, &START, TestFilter::Exclude, &OverviewLimits::DEFAULT)
                    .expect("admitted"),
            )
        })
        .collect();
    assert!(bodies.windows(2).all(|w| w[0] == w[1]));
    assert_eq!(
        bodies[0],
        text(
            &session
                .overview_cut(id, &START, TestFilter::Exclude)
                .expect("R-4")
        )
    );
    // The admitted count answers a later, smaller limit without aggregating.
    let before = session.overview_aggregations();
    assert_eq!(
        session
            .overview_cut_within(id, &START, TestFilter::Include, &limits(1, 100, 5))
            .expect_err("over 5")
            .kind,
        DesktopErrorKind::RepositoryTooDense
    );
    assert_eq!(session.overview_aggregations(), before);
}

/// Test 39, at the production limit.
#[test]
fn a_dense_cut_is_refused_during_aggregation() {
    // 101 clients each fetch one route of 100 services: 10,100 start-set keys.
    let repo = dense("t39", 101, 100, 0);
    let session = repo.session();
    let id = session.id();
    assert_eq!(session.graph().edge_count(), 10_100);
    let mut bodies = Vec::new();
    for tests in FILTERS {
        let refused = session
            .overview_cut_within(id, &START, tests, &OverviewLimits::DEFAULT)
            .expect_err("dense");
        assert_eq!(refused.kind, DesktopErrorKind::RepositoryTooDense);
        assert_eq!(
            refused.relationship_limit.as_deref().copied(),
            Some(RelationshipLimit {
                relationships_at_least: 10_001,
                max_relationships: 10_000,
                form: CutForm::StartSet,
            })
        );
        bodies.push(text(&refused));
    }
    assert_eq!(bodies[0], bodies[1], "the same body under both filters");
    assert_eq!(
        session.overview_aggregations(),
        1,
        "the second request ran none"
    );
    assert!(tree(&session, &OverviewLimits::DEFAULT).starts_with('{'));

    let index = idx(&session);
    let one = CutRequest::Expanded(vec![index.root().children[0]]);
    let mut bodies = Vec::new();
    for tests in FILTERS {
        let refused = session
            .overview_cut_within(id, &one, tests, &OverviewLimits::DEFAULT)
            .expect_err("dense");
        assert_eq!(refused.kind, DesktopErrorKind::CutTooDense);
        assert_eq!(
            refused.relationship_limit.as_deref().copied(),
            Some(RelationshipLimit {
                relationships_at_least: 10_001,
                max_relationships: 10_000,
                form: CutForm::Expanded,
            })
        );
        bodies.push(text(&refused));
    }
    assert_eq!(bodies[0], bodies[1]);
}

/// Test 54.
#[test]
fn relationships_at_least_is_never_a_total() {
    let repo = dense("t54", 5, 6, 2);
    let index_session = repo.session();
    let index = idx(&index_session);
    let mut rng = Lcg(0x0054);
    let mut refusals = 0;
    for request in some_cuts(index, 0x0054, 20) {
        for tests in FILTERS {
            let total = entries(
                &index_session
                    .overview_cut(index_session.id(), &request, tests)
                    .expect("cut"),
            );
            for _ in 0..4 {
                let limit = rng.below(total + 1);
                let session = repo.session();
                match session.overview_cut_within(
                    session.id(),
                    &request,
                    tests,
                    &limits(1_000, 1_000, limit),
                ) {
                    Ok(cut) => assert!(entries(&cut) <= limit),
                    Err(error) => {
                        let at = error
                            .relationship_limit
                            .as_deref()
                            .copied()
                            .expect("relationshipLimit");
                        assert_eq!(
                            at.relationships_at_least,
                            limit + 1,
                            "never the total {total}"
                        );
                        assert_eq!(at.max_relationships, limit);
                        refusals += 1;
                    }
                }
            }
        }
    }
    assert!(refusals > 20);
}

// ---------------------------------------------------------------------------
// Tests 28–31 and 49: the bounded tree.

/// Test 28.
#[test]
fn the_tree_lower_bound_is_a_true_lower_bound() {
    let mut rng = Lcg(0x0028);
    let mut repos = vec![
        ("standard".to_owned(), standard("t28-standard")),
        ("wide".to_owned(), wide("t28-wide", 40)),
        ("dense".to_owned(), dense("t28-dense", 6, 6, 2)),
        ("s2".to_owned(), s2("t28-s2", 12, 5, 0x28)),
    ];
    for case in 0..4 {
        repos.push((
            format!("random{case}"),
            random_repo(&format!("t28-{case}"), &mut rng),
        ));
    }
    // The real datasets too, when named (as for `response_sizes`).
    let datasets: Vec<PathBuf> = std::env::var("CARTOGRAPH_OVERVIEW_DATASETS")
        .map(|list| {
            list.split(';')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();
    let sessions = repos
        .iter()
        .map(|(name, repo)| (name.clone(), repo.session()))
        .chain(
            datasets
                .iter()
                .map(|path| (path.display().to_string(), analyse(path, true))),
        );
    for (name, session) in sessions {
        let index = idx(&session);
        let json = tree(&session, &OverviewLimits::DEFAULT);
        for entry in split_top(must(&json, "groups")) {
            assert!(entry.len() + 1 >= MIN_GROUP_ENTRY, "{name}: {entry}");
        }
        for entry in split_top(must(&json, "nodes")) {
            assert!(entry.len() + 1 >= MIN_NODE_ENTRY, "{name}: {entry}");
        }
        assert!(overview_tree_lower_bound(index.groups.len(), index.nodes.len()) <= json.len());
    }
}

/// Test 29: a refused tree is refused before it is built, by the lower
/// bound (no layout, no serialisation) or by the count (no buffer).
#[test]
fn a_refused_tree_is_never_built() {
    let repo = standard("t29");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let length = tree(&session, &OverviewLimits::DEFAULT).len();
    let lower = overview_tree_lower_bound(index.groups.len(), index.nodes.len());
    assert!(lower < length);

    // Below the lower bound: refused by `prepare_tree`, with the bound.
    let bounds = OverviewLimits {
        max_tree_bytes: lower - 1,
        ..OverviewLimits::DEFAULT
    };
    let refused = session
        .prepare_tree(id, InitialCutParams::default(), &bounds)
        .expect_err("lower bound");
    assert_eq!(refused.kind, DesktopErrorKind::OverviewTooLarge);
    let limit = refused.tree_limit.as_deref().copied().expect("treeLimit");
    assert_eq!(
        limit,
        TreeLimit {
            bytes_at_least: lower,
            max_bytes: lower - 1,
            groups: index.groups.len(),
            nodes: index.nodes.len(),
        }
    );

    // Between the bound and the length: prepared, then refused by the count,
    // with the limit plus one: never an invented size. The tree advertises
    // `maxTreeBytes`, so its length under a limit `m` is the default-limit
    // length with that field's digits swapped for `m`'s.
    let digits = |n: usize| n.to_string().len();
    let length_under = |m: usize| length - digits(MAX_TREE_BYTES) + digits(m);
    let mut refusals = 0;
    for max in [
        lower,
        usize::midpoint(lower, length),
        length - 9,
        length - 1,
        length - 4,
        length,
    ] {
        let bounds = OverviewLimits {
            max_tree_bytes: max,
            ..OverviewLimits::DEFAULT
        };
        let prepared = session
            .prepare_tree(id, InitialCutParams::default(), &bounds)
            .expect("passes the bound");
        if length_under(max) <= max {
            let served = prepared.run().expect("fits");
            assert_eq!(served.len(), length_under(max));
            continue;
        }
        let refused = prepared.run().expect_err("over the limit");
        assert_eq!(refused.kind, DesktopErrorKind::OverviewTooLarge);
        let limit = refused.tree_limit.as_deref().copied().expect("treeLimit");
        assert_eq!(limit.bytes_at_least, max + 1);
        assert_eq!(limit.max_bytes, max);
        assert!(
            limit.bytes_at_least <= length_under(max),
            "a true lower bound"
        );
        refusals += 1;
    }
    assert!(refusals >= 3, "{refusals}");
}

/// Tests 30 and 49: the counted and written trees agree; a served tree's
/// buffer is exactly its length.
#[test]
fn the_counted_and_written_trees_agree() {
    for repo in [standard("t30-standard"), dense("t30-dense", 6, 6, 3)] {
        let session = repo.session();
        let id = session.id();
        let exact = tree(&session, &OverviewLimits::DEFAULT);
        assert_eq!(exact.capacity(), exact.len(), "no growth slack (test 49)");
        for max in [exact.len(), exact.len() + 1, usize::MAX] {
            let bounds = OverviewLimits {
                max_tree_bytes: max,
                ..OverviewLimits::DEFAULT
            };
            let served = session
                .overview_tree_json(id, InitialCutParams::default(), &bounds)
                .expect("fits");
            // `limits.maxTreeBytes` is the one field that differs.
            let normalise = |t: &str, m: usize| {
                t.replacen(&format!(r#""maxTreeBytes":{m}"#), r#""maxTreeBytes":0"#, 1)
            };
            assert_eq!(normalise(&served, max), normalise(&exact, MAX_TREE_BYTES));
        }
        let parsed: Value = serde_json::from_str(&exact).expect("valid JSON");
        assert!(parsed.is_object());
    }
}

/// The tree's length when `maxTreeBytes` is that length: the tree advertises
/// its own limit, so the fixed point is found in a step or two.
fn own_length(session: &AnalysisSession) -> usize {
    let mut max = 1_000_000;
    loop {
        let bounds = OverviewLimits {
            max_tree_bytes: max,
            ..OverviewLimits::DEFAULT
        };
        let length = tree(session, &bounds).len();
        if length == max {
            return length;
        }
        max = length;
    }
}

fn tree_bytes(max: usize) -> OverviewLimits {
    OverviewLimits {
        max_tree_bytes: max,
        ..OverviewLimits::DEFAULT
    }
}

/// Test 24.
#[test]
fn the_tree_byte_boundary_is_exact() {
    let repo = standard("t24");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let length = own_length(&session);
    assert_eq!(tree(&session, &tree_bytes(length)).len(), length);
    let under = tree_bytes(length - 1);
    let first = session
        .overview_tree_json(id, InitialCutParams::default(), &under)
        .expect_err("one byte over");
    assert_eq!(first.kind, DesktopErrorKind::OverviewTooLarge);
    assert_eq!(
        first.tree_limit.as_deref().copied(),
        Some(TreeLimit {
            bytes_at_least: length,
            max_bytes: length - 1,
            groups: index.groups.len(),
            nodes: index.nodes.len(),
        })
    );
    assert!(first.cut_limit.is_none() && first.relationship_limit.is_none());
    for _ in 0..3 {
        let again = session
            .overview_tree_json(id, InitialCutParams::default(), &under)
            .expect_err("still over");
        assert_eq!(text(&again), text(&first));
    }
    // The cut and members operations do not consult the tree limit.
    for request in [START, CutRequest::ExpandAll] {
        let cut = session
            .overview_cut_within(id, &request, TestFilter::Include, &under)
            .expect("cut unaffected");
        assert_eq!(
            text(&cut),
            text(
                &session
                    .overview_cut(id, &request, TestFilter::Include)
                    .expect("R-4")
            )
        );
        let a = cut.aggregates.first().expect("an aggregate");
        let key = AggregateKey {
            kind: a.kind,
            from: a.from.clone(),
            to: a.to.clone(),
        };
        let page = session.overview_members(id, &key, TestFilter::Include, 0, MAX_MEMBERS_PAGE);
        assert_eq!(page.expect("members unaffected").total, a.count);
    }
}

/// Test 31 (T1 mechanics): the boundary is decided by the limited count,
/// after the lower bound has passed. The refusal is the same on every
/// repetition; the cache that answers repeats without recounting belongs to
/// the server (Step 3).
#[test]
fn the_tree_boundary_is_exact() {
    let repo = dense("t31", 5, 5, 2);
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let length = own_length(&session);
    assert!(overview_tree_lower_bound(index.groups.len(), index.nodes.len()) < length - 1);
    let served = session
        .prepare_tree(id, InitialCutParams::default(), &tree_bytes(length))
        .expect("passes the bound")
        .run()
        .expect("served at exactly its length");
    assert_eq!(served.len(), length);
    assert_eq!(served.capacity(), length);
    let refusals: Vec<String> = (0..3)
        .map(|_| {
            let prepared = session
                .prepare_tree(id, InitialCutParams::default(), &tree_bytes(length - 1))
                .expect("passes the lower bound");
            text(&prepared.run().expect_err("refused by the count"))
        })
        .collect();
    assert!(refusals.windows(2).all(|w| w[0] == w[1]));
    let refusal: DesktopError = serde_json::from_str(&refusals[0]).expect("reads back");
    assert_eq!(refusal.kind, DesktopErrorKind::OverviewTooLarge);
    assert_eq!(
        refusal
            .tree_limit
            .as_deref()
            .copied()
            .map(|t| t.bytes_at_least),
        Some(length)
    );
}

// ---------------------------------------------------------------------------
// Tests 32, 55 and 56: the prepared operations.

/// Test 32.
#[test]
fn a_prepared_cut_equals_the_direct_cut() {
    let repo = dense("t32", 5, 4, 2);
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let mut rng = Lcg(0x0032);
    for request in some_cuts(index, 0x0032, 40) {
        for tests in FILTERS {
            let bounds = limits(
                floor(&session) + rng.below(8),
                START_SET_CEILING,
                rng.below(30),
            );
            // Fresh sessions, so neither sees the other's start-set record.
            let a = repo.session();
            let b = repo.session();
            let direct = a.overview_cut_within(a.id(), &request, tests, &bounds);
            let prepared = b.prepare_cut(b.id(), &request, tests, &bounds);
            let staged = match prepared {
                Ok(p) => {
                    assert!(direct.as_ref().err().is_none_or(|e| matches!(
                        e.kind,
                        DesktopErrorKind::CutTooDense | DesktopErrorKind::RepositoryTooDense
                    )));
                    p.run()
                }
                Err(e) => {
                    assert!(!matches!(
                        e.kind,
                        DesktopErrorKind::CutTooDense | DesktopErrorKind::RepositoryTooDense
                    ));
                    Err(e)
                }
            };
            assert_eq!(
                direct.map(|r| text(&r)),
                staged.map(|r| text(&r)),
                "{request:?} {tests:?} {bounds:?}"
            );
            let _ = id;
        }
    }
}

/// Test 56: `prepare_members` + `run` is `overview_members`, in R-4's
/// precedence, for valid and invalid keys, pages and filters.
#[test]
#[allow(clippy::too_many_lines)]
fn prepared_members_equals_overview_members() {
    let repo = standard("t56");
    let session = repo.session();
    let id = session.id();
    let index = idx(&session);
    let mut keys: Vec<AggregateKey> = Vec::new();
    for request in some_cuts(index, 0x0056, 6) {
        let cut = session
            .overview_cut(id, &request, TestFilter::Exclude)
            .expect("cut");
        for a in &cut.aggregates {
            keys.push(AggregateKey {
                kind: a.kind,
                from: a.from.clone(),
                to: a.to.clone(),
            });
        }
        for h in &cut.hidden_relationships {
            keys.push(AggregateKey {
                kind: h.kind,
                from: h.from.clone(),
                to: h.to.clone(),
            });
        }
    }
    assert!(!keys.is_empty());
    let group = |g: usize| Endpoint::Group {
        id: index.groups[g].id.clone(),
    };
    let first = keys[0].clone();
    let unknown_group = Endpoint::Group {
        id: "/nowhere".to_owned(),
    };
    let unknown_node = Endpoint::Symbol {
        id: cartograph_core::NodeId::from_raw(999_999),
    };
    // Invalid keys: overlapping ends, unknown ends on either side.
    keys.push(AggregateKey {
        kind: first.kind,
        from: group(0),
        to: first.to.clone(),
    });
    keys.push(AggregateKey {
        kind: first.kind,
        from: unknown_group.clone(),
        to: unknown_node.clone(),
    });
    keys.push(AggregateKey {
        kind: first.kind,
        from: first.from.clone(),
        to: unknown_node,
    });
    keys.push(AggregateKey {
        kind: first.kind,
        from: group(0),
        to: unknown_group,
    });

    let mut rng = Lcg(0x0056);
    let mut compared = 0;
    for key in &keys {
        for tests in FILTERS {
            let total = session
                .overview_members(id, key, tests, 0, 1)
                .map_or(3, |p| p.total);
            for (offset, limit) in [
                (0, 1),
                (0, MAX_MEMBERS_PAGE),
                (0, 0),
                (0, MAX_MEMBERS_PAGE + 1),
                (total, 3),
                (total + 1, 3),
                (total + 1, 0),
                (rng.below(total + 2), 1 + rng.below(4)),
            ] {
                for analysis in [id, id.next()] {
                    let direct = session.overview_members(analysis, key, tests, offset, limit);
                    let staged = session
                        .prepare_members(analysis, key, tests, offset, limit)
                        .and_then(cartograph_desktop::overview::PreparedMembers::run);
                    assert_eq!(
                        direct.as_ref().map(text),
                        staged.as_ref().map(text),
                        "{key:?} {tests:?} {offset} {limit}"
                    );
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 100);

    // R-4's precedence, pinned: the first fault wins.
    let overlap = AggregateKey {
        kind: first.kind,
        from: group(0),
        to: first.to.clone(),
    };
    let kind_of = |key: &AggregateKey, offset, limit| {
        session
            .overview_members(id, key, TestFilter::Include, offset, limit)
            .expect_err("refused")
    };
    // An overlap is reported before a bad page.
    let e = kind_of(&overlap, 99, 0);
    assert_eq!(e.kind, DesktopErrorKind::InvalidMembersQuery);
    assert!(e.message.contains("two ends"), "{}", e.message);
    // A bad limit before a bad offset.
    let e = kind_of(&first, usize::MAX, 0);
    assert!(e.message.contains("between 1 and"), "{}", e.message);
    // The `from` end is checked before the `to` end, and both before overlap.
    let both_unknown = AggregateKey {
        kind: first.kind,
        from: Endpoint::Symbol {
            id: cartograph_core::NodeId::from_raw(999_998),
        },
        to: Endpoint::Group {
            id: "/nowhere".to_owned(),
        },
    };
    assert_eq!(
        kind_of(&both_unknown, 0, 0).kind,
        DesktopErrorKind::UnknownNode
    );
    // Stale before everything.
    assert_eq!(
        session
            .prepare_members(id.next(), &both_unknown, TestFilter::Include, 0, 0)
            .expect_err("stale")
            .kind,
        DesktopErrorKind::StaleSelection
    );
}

/// Test 55: the members cost follows the key, not the page (ignored by
/// default; prints the §8.4 figures).
#[test]
#[ignore = "builds a 100,000-member key; run in release"]
fn members_cost_follows_the_key_not_the_page() {
    // 200 functions × 500 fetches of one route: one key, 100,000 members.
    let repo = Repo::new("t55");
    repo.service(0, 1);
    let calls: Vec<(usize, usize)> = vec![(0, 0); 500];
    let functions: Vec<&[(usize, usize)]> = (0..200).map(|_| calls.as_slice()).collect();
    repo.client("web000/c.ts", &functions);
    let session = repo.session();
    let id = session.id();
    let cut = session
        .overview_cut(id, &START, TestFilter::Include)
        .expect("cut");
    let a = cut
        .aggregates
        .iter()
        .max_by_key(|a| a.count)
        .expect("one key");
    println!("key members: {}", a.count);
    let key = AggregateKey {
        kind: a.kind,
        from: a.from.clone(),
        to: a.to.clone(),
    };
    let median = |limit: usize| {
        let mut runs: Vec<Duration> = (0..5)
            .map(|_| {
                let started = Instant::now();
                let page = session
                    .overview_members(id, &key, TestFilter::Include, 0, limit)
                    .expect("page");
                assert_eq!(page.rows.len(), limit.min(page.total));
                started.elapsed()
            })
            .collect();
        runs.sort();
        runs[2]
    };
    let one = median(1);
    let full = median(MAX_MEMBERS_PAGE);
    println!("1-row page {one:?}; {MAX_MEMBERS_PAGE}-row page {full:?}");
    assert!(full < one * 4 + Duration::from_millis(50), "comparable");
}
