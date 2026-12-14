//! R-3 of the Architecture Overview (ADR-0025, proposed): the session keeps
//! the overview index, and only when asked.
//!
//! The index is built in `session::run` while the whole `Analysis` is alive,
//! then the `Analysis` is dropped and only the graph and the index survive.
//! These tests check that what survives is complete, that nothing is built
//! without the opt-in, and that evidence, BLAST and the payload are the same
//! either way.

use std::path::{Path, PathBuf};

use cartograph_desktop::blast;
use cartograph_desktop::evidence::AnalysisId;
use cartograph_desktop::repository::validate;
use cartograph_desktop::session::{AnalysisOptions, analyze_as, analyze_report_as, analyze_with};
use cartograph_pipeline::overview::{GroupKind, OverviewIndex};
use cartograph_pipeline::pipeline::{self, Options};

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .join("cartograph-r3-session")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fixture = Self { root };
        fixture.write("pyproject.toml", "[project]\nname = 'shop'\n");
        fixture.write("api/pyproject.toml", "[project]\nname = 'api'\n");
        fixture.write(
            "api/shop/models.py",
            "from django.db import models\n\n\nclass Order(models.Model):\n    class Meta:\n        db_table = 'orders'\n",
        );
        fixture.write(
            "api/shop/views.py",
            "from fastapi import APIRouter\nfrom shop.models import Order\n\nrouter = APIRouter()\n\n\n@router.get('/api/orders/')\ndef list_orders():\n    return Order.objects.all()\n",
        );
        fixture.write("web/package.json", "{}\n");
        fixture.write(
            "web/src/api.ts",
            "export function loadOrders() {\n  return fetch('/api/orders/');\n}\nexport function loadMissing() {\n  return fetch('/api/missing/');\n}\n",
        );
        fixture.write(
            "web/src/api.test.ts",
            "export function probe() {\n  return fetch('/api/orders/');\n}\n",
        );
        fixture.write("admin/package.json", "{}\n");
        fixture.write("admin/index.ts", "export const unused = 1;\n");
        fixture
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, contents).expect("write");
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const WITH_OVERVIEW: AnalysisOptions = AnalysisOptions {
    report: false,
    overview: true,
};

#[test]
fn the_overview_survives_the_analysis_it_was_built_from() {
    let fixture = Fixture::new("survives");
    let repository = validate(fixture.path()).expect("validates");
    let id = AnalysisId::first();
    // `run` drops its `Analysis` before returning; only the session is left.
    let (_, _, session) = analyze_with(&repository, id, WITH_OVERVIEW).expect("analyses");
    let overview = session.overview().expect("the opt-in builds the overview");

    // What survives is the whole index: the same one a fresh analysis builds.
    let fresh = pipeline::run(repository.path(), Options { quiet: true }).expect("analyses");
    assert_eq!(overview, &OverviewIndex::build(&fresh));

    // Its memberships are keyed by this session's graph.
    let graph = session.graph();
    assert_eq!(overview.nodes.len(), graph.node_count());
    for node in graph.nodes() {
        let placed = overview
            .node(node.id())
            .expect("every graph node is placed");
        let group = &overview.groups[placed.group];
        match node.location() {
            Some(location) => assert_eq!(group.path, location.file()),
            None => assert_eq!(group.kind, GroupKind::Unlocated),
        }
    }

    // The tree, the counts and the file memberships are all there.
    let root = overview.root();
    assert_eq!(root.counts.coverage.files_read.total, fresh.totals.files);
    assert_eq!(
        fresh.totals.files, 5,
        "five sources; manifests are not read"
    );
    assert_eq!(
        root.root_manifests.as_deref(),
        Some(&["pyproject.toml".to_owned()][..])
    );
    for project in ["/api", "/web", "/admin"] {
        assert_eq!(
            overview.group(project).expect(project).kind,
            GroupKind::Project
        );
    }
    assert!(overview.group("/admin").expect("admin").is_hollow());
    assert!(overview.file_group("web/src/api.ts").is_some());
    assert_eq!(overview.decisions.len(), root.counts.requests.total().total);
    assert!(
        root.counts.requests.total().test > 0,
        "the test client counts as test"
    );
}

#[test]
fn nothing_is_built_without_the_opt_in() {
    let fixture = Fixture::new("optin");
    let repository = validate(fixture.path()).expect("validates");
    let id = AnalysisId::first();

    let (_, session) = analyze_as(&repository, id).expect("analyses");
    assert!(session.overview().is_none());
    let (_, _, session) = analyze_report_as(&repository, id).expect("analyses");
    assert!(session.overview().is_none());
    let (_, report, session) =
        analyze_with(&repository, id, AnalysisOptions::default()).expect("analyses");
    assert!(session.overview().is_none());
    assert!(report.is_none());
}

#[test]
fn the_payload_and_report_are_identical_with_or_without_the_overview() {
    let fixture = Fixture::new("payload");
    let repository = validate(fixture.path()).expect("validates");
    let id = AnalysisId::first();

    let (plain, plain_report, _) = analyze_report_as(&repository, id).expect("analyses");
    let both = AnalysisOptions {
        report: true,
        overview: true,
    };
    let (payload, report, session) = analyze_with(&repository, id, both).expect("analyses");
    assert!(session.overview().is_some());
    assert_eq!(payload, plain);
    let report = report.expect("asked for");
    // The report carries a wall-clock time; everything else must match.
    let mut a = serde_json::to_value(&report).expect("json");
    let mut b = serde_json::to_value(&plain_report).expect("json");
    for value in [&mut a, &mut b] {
        value
            .as_object_mut()
            .expect("an object")
            .remove("elapsedMs");
    }
    assert_eq!(a, b);
    // The payload carries no overview field, serialised or otherwise.
    let json = serde_json::to_value(&payload).expect("json");
    assert!(json.get("overview").is_none());
    assert!(
        serde_json::to_value(&report)
            .expect("json")
            .get("overview")
            .is_none()
    );
}

#[test]
fn evidence_and_blast_answer_the_same_with_the_overview_retained() {
    let fixture = Fixture::new("evidence");
    let repository = validate(fixture.path()).expect("validates");
    let id = AnalysisId::first();

    let (_, plain) = analyze_as(&repository, id).expect("analyses");
    let (_, _, kept) = analyze_with(&repository, id, WITH_OVERVIEW).expect("analyses");
    assert!(kept.overview().is_some());
    assert!(
        plain.graph().edge_count() > 0,
        "precondition: there are edges"
    );

    for edge in plain.graph().edges() {
        assert_eq!(
            kept.evidence(id, edge.id()).expect("kept answers"),
            plain.evidence(id, edge.id()).expect("plain answers")
        );
    }
    for node in plain.graph().nodes() {
        assert_eq!(
            blast::radius(&kept, id, node.id()).expect("kept answers"),
            blast::radius(&plain, id, node.id()).expect("plain answers")
        );
    }
    // A stale analysis is still refused, overview or not.
    let stale = id.next();
    let edge = plain.graph().edges().next().expect("an edge").id();
    assert!(kept.evidence(stale, edge).is_err());
}
