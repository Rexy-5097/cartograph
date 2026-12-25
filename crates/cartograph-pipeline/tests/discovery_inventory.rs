//! R-1 of the Architecture Overview (ADR-0025): what discovery and the
//! pipeline now retain.
//!
//! Two facts the overview needs and the engine used to throw away:
//!
//! - **project-boundary manifests** (`manifest-path/1`): the paths of every
//!   `package.json` and `pyproject.toml` the discovery walk passes, recorded
//!   and never opened;
//! - **the read-file inventory**: every file discovery returned and the parser
//!   opened, with its language and parse status, reconciling exactly with
//!   `Totals.files`.
//!
//! Each test builds its own small tree under the system temporary directory,
//! so nothing here depends on a corpus or mutates the repository.

use std::path::{Path, PathBuf};

use cartograph_parser::model::{ParseStatus, SourceLanguage};
use cartograph_pipeline::discovery::{
    self, MANIFEST_RULE, ManifestInventory, PROJECT_MANIFESTS, discover,
};
use cartograph_pipeline::incremental::IncrementalState;
use cartograph_pipeline::map::language_family;
use cartograph_pipeline::pipeline::{self, Analysis, Options};

/// A throwaway tree, removed when dropped.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Self {
        // A counter, not a timestamp: two trees made in the same instant must
        // not collide, and a timestamp in a path is nondeterministic.
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir()
            .join("cartograph-r1")
            .join(format!("{name}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture root");
        Self { root }
    }

    fn write(&self, rel: &str, contents: impl AsRef<[u8]>) -> &Self {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent");
        }
        std::fs::write(path, contents).expect("write fixture");
        self
    }

    fn manifests(&self) -> ManifestInventory {
        discover(&self.root)
            .expect("the tree is discoverable")
            .manifests
    }

    fn analyse(&self) -> Analysis {
        pipeline::run(&self.root, Options { quiet: true }).expect("the tree analyses")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

const SOURCE: &str = "export const x = 1;\n";

// ---------------------------------------------------------------------------
// Manifest discovery: manifest-path/1
// ---------------------------------------------------------------------------

#[test]
fn the_rule_is_named_and_recognises_exactly_two_manifest_names() {
    assert_eq!(MANIFEST_RULE, "manifest-path/1");
    assert_eq!(PROJECT_MANIFESTS, ["package.json", "pyproject.toml"]);
    assert_eq!(ManifestInventory::default().rule(), MANIFEST_RULE);
}

#[test]
fn a_root_package_json_is_a_root_manifest_not_a_project_manifest() {
    let tree = Tree::new("root-package");
    tree.write("package.json", "{}").write("src/a.ts", SOURCE);

    let manifests = tree.manifests();
    assert_eq!(manifests.root_manifests, strings(&["package.json"]));
    assert!(manifests.project_manifests.is_empty(), "{manifests:?}");
}

#[test]
fn a_root_pyproject_toml_is_a_root_manifest_not_a_project_manifest() {
    let tree = Tree::new("root-pyproject");
    tree.write("pyproject.toml", "[project]\n")
        .write("app/main.py", "x = 1\n");

    let manifests = tree.manifests();
    assert_eq!(manifests.root_manifests, strings(&["pyproject.toml"]));
    assert!(manifests.project_manifests.is_empty(), "{manifests:?}");
}

#[test]
fn a_nested_package_json_is_discovered_by_its_repository_relative_path() {
    let tree = Tree::new("nested-package");
    tree.write("apps/web/package.json", "{}")
        .write("apps/web/src/page.tsx", SOURCE);

    let manifests = tree.manifests();
    assert!(manifests.root_manifests.is_empty(), "{manifests:?}");
    assert_eq!(
        manifests.project_manifests,
        strings(&["apps/web/package.json"])
    );
}

#[test]
fn a_nested_pyproject_toml_is_discovered_by_its_repository_relative_path() {
    let tree = Tree::new("nested-pyproject");
    tree.write("services/api/pyproject.toml", "[project]\n")
        .write("services/api/app.py", "x = 1\n");

    assert_eq!(
        tree.manifests().project_manifests,
        strings(&["services/api/pyproject.toml"])
    );
}

#[test]
fn both_manifests_in_one_folder_are_both_retained() {
    let tree = Tree::new("both");
    tree.write("apps/api/package.json", "{}")
        .write("apps/api/pyproject.toml", "[project]\n")
        .write("apps/api/manage.py", "x = 1\n")
        .write("package.json", "{}")
        .write("pyproject.toml", "[project]\n");

    let manifests = tree.manifests();
    assert_eq!(
        manifests.root_manifests,
        strings(&["package.json", "pyproject.toml"])
    );
    assert_eq!(
        manifests.project_manifests,
        strings(&["apps/api/package.json", "apps/api/pyproject.toml"])
    );
}

#[test]
fn a_project_nested_inside_another_project_is_retained_independently() {
    // The Airflow shape: a UI package inside a Python package.
    let tree = Tree::new("nested-projects");
    tree.write("airflow-core/pyproject.toml", "[project]\n")
        .write("airflow-core/src/airflow/models.py", "x = 1\n")
        .write("airflow-core/src/airflow/ui/package.json", "{}")
        .write("airflow-core/src/airflow/ui/src/main.tsx", SOURCE);

    assert_eq!(
        tree.manifests().project_manifests,
        strings(&[
            "airflow-core/pyproject.toml",
            "airflow-core/src/airflow/ui/package.json",
        ])
    );
}

#[test]
fn setup_py_setup_cfg_and_manage_py_are_not_manifests() {
    let tree = Tree::new("not-markers");
    tree.write("legacy/setup.py", "x = 1\n")
        .write("legacy/setup.cfg", "[metadata]\n")
        .write("site/manage.py", "x = 1\n")
        .write("setup.py", "x = 1\n")
        .write("setup.cfg", "[metadata]\n")
        .write("manage.py", "x = 1\n");

    assert_eq!(tree.manifests(), ManifestInventory::default());

    // They remain ordinary Python source where their extension says so: the
    // rule only decides what marks a project, not what is read.
    let files = discover(&tree.root).expect("discoverable").files;
    assert!(files.contains(&"legacy/setup.py".to_owned()), "{files:?}");
    assert!(files.contains(&"manage.py".to_owned()), "{files:?}");
}

#[test]
fn manifest_names_are_matched_exactly() {
    let tree = Tree::new("exact-names");
    tree.write("a/Package.json", "{}")
        .write("b/package.json.bak", "{}")
        .write("c/my-package.json", "{}")
        .write("d/pyproject.toml.orig", "")
        .write("e/package-lock.json", "{}")
        .write("src/a.ts", SOURCE);

    assert_eq!(tree.manifests(), ManifestInventory::default());
}

/// A build-named directory that holds the project's own source is read
/// (issue #123), and a manifest in it is recorded like any other: the walk
/// that reads the source is the walk that finds the manifest. One that holds
/// only build output is skipped, and so is its manifest.
#[test]
fn a_manifest_in_a_build_named_directory_counts_only_when_it_is_read() {
    let tree = Tree::new("build-named-manifest");
    tree.write("dist/index.ts", SOURCE)
        .write("dist/package.json", "{}")
        .write("build/out.js", "export const x = 1;\n")
        .write("build/out.d.ts", "export declare const x: number;\n")
        .write("build/package.json", "{}");

    let manifests = tree.manifests();
    assert_eq!(manifests.project_manifests, strings(&["dist/package.json"]));
}

#[test]
fn manifests_inside_excluded_directories_are_ignored() {
    let tree = Tree::new("excluded");
    // Every directory discovery refuses to enter, plus a dot-directory.
    for skipped in [
        "node_modules/left-pad",
        "dist",
        "build",
        "coverage",
        "target",
        "__pycache__",
        "site-packages/requests",
        "venv",
        ".venv",
        "migrations",
        ".github",
        "deep/down/node_modules/pkg",
    ] {
        tree.write(&format!("{skipped}/package.json"), "{}");
        tree.write(&format!("{skipped}/pyproject.toml"), "[project]\n");
    }
    tree.write("apps/web/package.json", "{}")
        .write("apps/web/a.ts", SOURCE);

    let manifests = tree.manifests();
    assert!(manifests.root_manifests.is_empty(), "{manifests:?}");
    assert_eq!(
        manifests.project_manifests,
        strings(&["apps/web/package.json"])
    );
}

#[test]
fn a_template_manifest_is_still_a_manifest_because_contents_are_never_read() {
    // The Airflow `react_plugin_template` shape. Accepted limitation of v1:
    // the rule looks at names, not contents.
    let tree = Tree::new("template");
    tree.write(
        "dev/plugin_template/package.json",
        r#"{ "name": "{{PROJECT_NAME}}" }"#,
    )
    // Not JSON at all, and not TOML: still recorded, because nothing parses it.
    .write("broken/package.json", "this is not json {{{")
    .write("broken/pyproject.toml", "[[[ not toml")
    .write("src/a.ts", SOURCE);

    assert_eq!(
        tree.manifests().project_manifests,
        strings(&[
            "broken/package.json",
            "broken/pyproject.toml",
            "dev/plugin_template/package.json",
        ])
    );
}

#[test]
fn manifest_order_is_sorted_and_independent_of_creation_order() {
    let paths = [
        "zeta/package.json",
        "alpha/pyproject.toml",
        "alpha/package.json",
        "mid/deep/package.json",
        "mid/pyproject.toml",
        "pyproject.toml",
        "package.json",
    ];

    let forward = Tree::new("order-forward");
    for path in paths {
        forward.write(path, "x");
    }
    let backward = Tree::new("order-backward");
    for path in paths.iter().rev() {
        backward.write(path, "x");
    }

    let first = forward.manifests();
    assert_eq!(
        first.root_manifests,
        strings(&["package.json", "pyproject.toml"])
    );
    assert_eq!(
        first.project_manifests,
        strings(&[
            "alpha/package.json",
            "alpha/pyproject.toml",
            "mid/deep/package.json",
            "mid/pyproject.toml",
            "zeta/package.json",
        ])
    );
    assert_eq!(first, forward.manifests(), "two walks of one tree differ");
    assert_eq!(
        first,
        backward.manifests(),
        "creation order leaked into output"
    );
}

#[test]
fn manifest_paths_are_repository_relative_with_forward_slashes() {
    let tree = Tree::new("relative");
    tree.write("a/b/c/package.json", "{}")
        .write("pyproject.toml", "");

    let manifests = tree.manifests();
    for path in manifests
        .root_manifests
        .iter()
        .chain(&manifests.project_manifests)
    {
        assert!(!path.contains('\\'), "backslash in {path}");
        assert!(!Path::new(path).is_absolute(), "absolute path {path}");
        assert!(!path.starts_with('/'), "rooted path {path}");
        assert!(!path.contains(".."), "traversal in {path}");
    }
}

#[test]
fn discover_still_returns_exactly_what_it_returned_before() {
    // The manifests come from the same walk as the files, and none of them
    // is among the files.
    let tree = Tree::new("discover-compat");
    tree.write("package.json", "{}")
        .write("apps/web/package.json", "{}")
        .write("apps/web/b.tsx", SOURCE)
        .write("apps/api/pyproject.toml", "")
        .write("apps/api/a.py", "x = 1\n")
        .write("node_modules/x/index.ts", SOURCE);

    let found = discover(&tree.root).expect("discoverable");
    assert_eq!(found.files, strings(&["apps/api/a.py", "apps/web/b.tsx"]));
}

#[test]
fn naming_a_single_file_records_no_manifests() {
    let tree = Tree::new("single-file");
    tree.write("package.json", "{}").write("a.ts", SOURCE);

    let found = discover(&tree.root.join("a.ts")).expect("a .ts file is analysable");
    assert_eq!(found.files, strings(&["a.ts"]));
    assert_eq!(found.manifests, ManifestInventory::default());
}

// ---------------------------------------------------------------------------
// Read-file inventory
// ---------------------------------------------------------------------------

/// A tree with one file in each parse outcome, plus files discovery skips.
fn mixed_tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    tree.write("web/ok.ts", SOURCE)
        .write("web/view.tsx", "export const V = () => <div />;\n")
        // Parses, with a syntax error: the parser keeps what it can.
        .write("web/broken.ts", "export function (\n")
        .write("api/ok.py", "def handler():\n    return 1\n")
        .write("api/types.pyi", "x: int\n")
        // Not UTF-8: opened, then refused by the parser.
        .write(
            "api/latin1.py",
            [b'x', b' ', b'=', b' ', b'"', 0xE9, b'"', b'\n'],
        )
        // Never read: unsupported, excluded or hidden.
        .write("README.md", "# readme\n")
        .write("package.json", "{}")
        .write("web/package.json", "{}")
        .write("node_modules/dep/index.ts", SOURCE)
        .write("migrations/0001.py", "x = 1\n")
        .write(".hidden/secret.py", "x = 1\n")
        // Build output: `tsc`'s JavaScript and declaration, so the
        // build-named directory holds no source of its own (issue #123).
        .write("dist/bundle.js", "export const x = 1;\n")
        .write("dist/bundle.d.ts", "export declare const x: number;\n");
    tree
}

#[test]
fn every_parsed_and_every_failed_file_is_in_the_inventory_with_the_parsers_status() {
    let tree = mixed_tree("inventory-status");
    let analysis = tree.analyse();

    let status = |path: &str| {
        analysis
            .read_files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} missing from the inventory"))
            .status
    };
    assert_eq!(status("web/ok.ts"), ParseStatus::Complete);
    assert_eq!(status("web/view.tsx"), ParseStatus::Complete);
    assert_eq!(status("api/ok.py"), ParseStatus::Complete);
    assert_eq!(status("api/types.pyi"), ParseStatus::Complete);
    assert_eq!(status("web/broken.ts"), ParseStatus::CompleteWithErrors);
    assert_eq!(status("api/latin1.py"), ParseStatus::Failed);
}

#[test]
fn skipped_and_unsupported_files_are_not_in_the_inventory() {
    let tree = mixed_tree("inventory-skipped");
    let analysis = tree.analyse();

    let paths: Vec<&str> = analysis
        .read_files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "api/latin1.py",
            "api/ok.py",
            "api/types.pyi",
            "web/broken.ts",
            "web/ok.ts",
            "web/view.tsx",
        ],
        "the inventory is exactly the discovered files, in discovery order"
    );
}

#[test]
fn the_inventory_is_exactly_what_discovery_returned() {
    let tree = mixed_tree("inventory-discovery");
    let analysis = tree.analyse();
    let found = discover(&tree.root).expect("discoverable");

    let paths: Vec<String> = analysis.read_files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, found.files);
    assert_eq!(analysis.manifests, found.manifests);
    assert_eq!(
        analysis.manifests.root_manifests,
        strings(&["package.json"])
    );
    assert_eq!(
        analysis.manifests.project_manifests,
        strings(&["web/package.json"])
    );
}

#[test]
fn inventory_paths_are_repository_relative_with_forward_slashes() {
    let tree = mixed_tree("inventory-paths");
    for file in &tree.analyse().read_files {
        assert!(!file.path.contains('\\'), "backslash in {}", file.path);
        assert!(!Path::new(&file.path).is_absolute(), "{}", file.path);
        assert!(!file.path.starts_with('/'), "{}", file.path);
        assert!(!file.path.contains(".."), "{}", file.path);
    }
}

#[test]
fn inventory_languages_are_the_existing_classification() {
    let tree = mixed_tree("inventory-languages");
    let analysis = tree.analyse();

    for file in &analysis.read_files {
        assert_eq!(
            Some(file.language),
            SourceLanguage::from_path(&file.path),
            "{} was not classified by the parser's own rule",
            file.path
        );
        assert_eq!(
            file.family(),
            language_family(file.language),
            "{}",
            file.path
        );
    }
    let language = |path: &str| {
        analysis
            .read_files
            .iter()
            .find(|f| f.path == path)
            .map(|f| (f.language, f.family()))
    };
    assert_eq!(
        language("web/ok.ts"),
        Some((SourceLanguage::TypeScript, "ts"))
    );
    assert_eq!(language("web/view.tsx"), Some((SourceLanguage::Tsx, "ts")));
    assert_eq!(language("api/ok.py"), Some((SourceLanguage::Python, "py")));
    assert_eq!(
        language("api/types.pyi"),
        Some((SourceLanguage::Python, "py"))
    );
    // A file that failed still has the language it was opened as.
    assert_eq!(
        language("api/latin1.py"),
        Some((SourceLanguage::Python, "py"))
    );
}

/// The reconciliation every later slice relies on.
fn assert_reconciles(analysis: &Analysis, label: &str) {
    let totals = &analysis.totals;
    assert_eq!(analysis.read_files.len(), totals.files, "{label}: files");
    let failed = analysis
        .read_files
        .iter()
        .filter(|f| f.status == ParseStatus::Failed)
        .count();
    assert_eq!(failed, totals.files_failed, "{label}: files_failed");

    let languages = &analysis.languages;
    let count = |language: SourceLanguage| {
        analysis
            .read_files
            .iter()
            .filter(|f| f.language == language)
            .count()
    };
    assert_eq!(
        count(SourceLanguage::TypeScript),
        languages.typescript,
        "{label}: ts"
    );
    assert_eq!(count(SourceLanguage::Tsx), languages.tsx, "{label}: tsx");
    assert_eq!(
        count(SourceLanguage::Python),
        languages.python,
        "{label}: py"
    );

    // Every diagnostic names a file in the inventory.
    for diagnostic in &analysis.diagnostics {
        assert!(
            analysis
                .read_files
                .iter()
                .any(|f| f.path == diagnostic.file),
            "{label}: diagnostic for {} which was not read",
            diagnostic.file
        );
    }
}

#[test]
fn the_inventory_total_equals_totals_files() {
    let tree = mixed_tree("inventory-totals");
    let analysis = tree.analyse();
    assert_reconciles(&analysis, "mixed tree");
    assert_eq!(analysis.totals.files, 6);
    assert_eq!(analysis.totals.files_failed, 1);
}

#[test]
fn an_incremental_rerun_keeps_the_same_inventory_and_manifests() {
    // A cache hit must not change what the inventory says was read.
    let tree = mixed_tree("inventory-incremental");
    let mut state = cartograph_pipeline::incremental::IncrementalState::new();
    let quiet = Options { quiet: true };
    let first = pipeline::run_with_cache(&tree.root, quiet, &mut state).expect("first run");
    let second = pipeline::run_with_cache(&tree.root, quiet, &mut state).expect("cached run");
    assert_eq!(first.read_files, second.read_files);
    assert_eq!(first.manifests, second.manifests);
    assert_reconciles(&second, "cached run");
}

/// This repository, which is always present: a real tree with real manifests
/// (the desktop, docs and site packages) and real skipped directories.
#[test]
fn the_cartograph_repository_reconciles_and_records_its_manifests() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate sits two levels below the repository root");
    let analysis = pipeline::run(root, Options { quiet: true }).expect("the repository analyses");

    assert_reconciles(&analysis, "cartograph");
    assert_eq!(
        analysis.manifests,
        discovery::discover(root).expect("discoverable").manifests
    );
    for manifest in analysis
        .manifests
        .root_manifests
        .iter()
        .chain(&analysis.manifests.project_manifests)
    {
        let name = manifest.rsplit('/').next().unwrap_or(manifest);
        assert!(PROJECT_MANIFESTS.contains(&name), "{manifest}");
        assert!(
            !manifest.split('/').any(|segment| segment == "node_modules"
                || segment == "target"
                || segment.starts_with('.')),
            "{manifest} lies in an excluded directory"
        );
    }
    assert!(
        analysis
            .manifests
            .project_manifests
            .iter()
            .any(|m| m == "desktop/package.json"),
        "the desktop front end's manifest must be found: {:?}",
        analysis.manifests
    );
}

/// A re-analysis that reuses its cache walks the tree again, so source under a
/// name that is not valid UTF-8 (#271) is reported when it appears and no
/// longer once it is gone.
#[test]
fn a_cached_run_reports_a_name_that_is_not_utf_8_like_a_clean_one() {
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(b"caf\xE9.py").to_owned()
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        let units: Vec<u16> = "caf"
            .encode_utf16()
            .chain([0xDCE9])
            .chain(".py".encode_utf16())
            .collect();
        std::ffi::OsString::from_wide(&units)
    };

    let tree = Tree::new("non-utf8-cached");
    tree.write("app.py", "x = 1\n");
    let mut state = IncrementalState::new();
    let mut run = || {
        pipeline::run_with_cache(&tree.root, Options { quiet: true }, &mut state)
            .expect("the tree analyses")
    };
    assert!(!run().is_partial());

    let path = tree.root.join(name);
    if std::fs::write(&path, "y = 2\n").is_err() {
        eprintln!("skipped: this file system takes only UTF-8 names");
        return;
    }
    let cached = run();
    let clean = tree.analyse();
    for analysis in [&cached, &clean] {
        assert!(analysis.is_partial());
        assert_eq!(analysis.non_utf8_names, ["caf\u{FFFD}.py"]);
        assert_eq!(analysis.totals.diagnostics, analysis.diagnostics.len());
        assert_eq!(analysis.diagnostics[0].kind, pipeline::NON_UTF8_NAME);
        // Never opened, so counted with no file that was.
        assert_eq!(analysis.totals.files, 1);
        assert_eq!(analysis.totals.files_failed, 0);
    }

    std::fs::remove_file(&path).expect("remove");
    assert!(!run().is_partial());
}
