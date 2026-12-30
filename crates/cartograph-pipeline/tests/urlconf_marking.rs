//! Issue #122, through the real pipeline: a Django entry that is not known to
//! be served where it is placed is never joined to a request.
//!
//! The resolver's own tests (`cartograph-resolver/tests/urlconf.rs`) mark
//! routes the way `pipeline::resolve` does. This one runs the pipeline itself,
//! so a pipeline that stopped marking — or marked the wrong observation —
//! fails here, not only in a copy of its wiring.

use std::path::{Path, PathBuf};

use cartograph_pipeline::pipeline::{self, Options};
use cartograph_resolver::{MatchStatus, UnsupportedReason};

/// A throwaway repository, removed when the test finishes.
struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-urlconf-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp repository");
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create directory");
        }
        std::fs::write(path, contents).expect("write source");
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn an_entry_mounted_by_something_unresolved_is_never_joined_to_a_request() {
    let repo = TempRepo::new("unresolved");
    repo.write(
        "proj/urls.py",
        r#"from django.urls import include, path
from shop import api

urlpatterns = [
    path("items/<str:slug>/", BySlug.as_view()),
    path("items/latest/", Latest.as_view()),
    path("shop/", include(api.get_urls())),
]
"#,
    );
    // No `urlpatterns`, and mounted through a call this analysis does not
    // follow: where these entries are served is unknown.
    repo.write(
        "shop/api.py",
        r#"from django.urls import include, path

item_urls = [path("all/", AllItems.as_view())]
shop_urls = [path("items/", include(item_urls))]
"#,
    );
    repo.write(
        "web/client.ts",
        r#"import axios from "axios";
export const all = () => axios.get("/items/all/");
export const latest = () => axios.get("/items/latest/");
"#,
    );

    let analysis =
        pipeline::run(Path::new(&repo.root), Options { quiet: true }).expect("the tree analyses");

    let refused: Vec<_> = analysis
        .results
        .iter()
        .filter(|r| r.unsupported_reason == Some(UnsupportedReason::RoutePrefixUnknown))
        .collect();
    assert_eq!(refused.len(), 1, "{:#?}", analysis.results);
    assert_eq!(refused[0].status, MatchStatus::Unsupported);
    assert_eq!(
        refused[0].candidates[0].route.provenance.handler.as_deref(),
        Some("AllItems.as_view"),
        "placed at `items/all/`, outranking `BySlug`, and refused rather than \
         letting `BySlug` become the edge"
    );

    let accepted: Vec<_> = analysis
        .results
        .iter()
        .filter_map(|r| r.accepted())
        .filter_map(|c| c.route.provenance.handler.as_deref())
        .collect();
    assert_eq!(
        accepted,
        vec!["BySlug.as_view"],
        "only the call to a route served where it is placed becomes an edge, \
         and `items/latest/` is declared after `BySlug`, which takes it (#343)"
    );
}
