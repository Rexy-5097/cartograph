//! R-2 of the Architecture Overview (ADR-0025): `path-test/1`, the one Rust
//! definition of "is this path test code?".
//!
//! The cases are not written here. They live in
//! `tests/fixtures/path-test-1.json`, which the TypeScript parity test
//! (`desktop/src/browser/path-test-parity.test.ts`) reads as well, so the two
//! implementations are checked against one table rather than two copies that
//! could drift apart.

use std::path::{Path, PathBuf};

use cartograph_core::NodeKind;
use cartograph_pipeline::pipeline::{self, Options};
use cartograph_pipeline::test_path::{TEST_PATH_RULE, TestClass, classify};
use serde_json::Value;

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/path-test-1.json")
}

fn fixture() -> Value {
    let text = std::fs::read_to_string(fixture_path()).expect("the shared fixture is readable");
    serde_json::from_str(&text).expect("the shared fixture is JSON")
}

fn class(name: &str) -> TestClass {
    match name {
        "test" => TestClass::Test,
        "non-test" => TestClass::NonTest,
        "unknown" => TestClass::Unknown,
        other => panic!("the fixture names an unknown class {other:?}"),
    }
}

/// `(path, expected, why)` for every case in the fixture.
fn cases(fixture: &Value) -> Vec<(Option<String>, TestClass, String)> {
    fixture["cases"]
        .as_array()
        .expect("cases is an array")
        .iter()
        .map(|case| {
            (
                case["path"].as_str().map(ToOwned::to_owned),
                class(case["expected"].as_str().expect("expected is a string")),
                case["why"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[test]
fn the_fixture_is_for_this_rule() {
    assert_eq!(TEST_PATH_RULE, "path-test/1");
    assert_eq!(fixture()["rule"].as_str(), Some(TEST_PATH_RULE));
}

#[test]
fn every_shared_case_classifies_as_the_fixture_says() {
    let fixture = fixture();
    let cases = cases(&fixture);
    let failures: Vec<String> = cases
        .iter()
        .filter(|(path, expected, _)| classify(path.as_deref()) != *expected)
        .map(|(path, expected, why)| {
            format!(
                "{path:?}: expected {expected:?}, got {:?} ({why})",
                classify(path.as_deref())
            )
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} cases disagree:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn backslash_inputs_classify_like_their_forward_slash_form() {
    let fixture = fixture();
    let entries = fixture["backslashInputs"]["cases"]
        .as_array()
        .expect("backslashInputs.cases is an array");
    assert!(!entries.is_empty());
    for entry in entries {
        let raw = entry["path"].as_str().expect("path");
        let normalised = entry["normalised"].as_str().expect("normalised");
        let expected = class(entry["expected"].as_str().expect("expected"));
        assert!(raw.contains('\\') && !normalised.contains('\\'), "{raw}");
        assert_eq!(normalised, raw.replace('\\', "/"), "{raw}");
        assert_eq!(classify(Some(raw)), expected, "{raw}");
        assert_eq!(classify(Some(normalised)), expected, "{normalised}");
    }
}

/// The cases the R-2 brief names must stay in the shared table, so the table
/// cannot be thinned without this failing.
#[test]
fn the_fixture_keeps_every_required_case() {
    let fixture = fixture();
    let cases = cases(&fixture);
    let expect = |path: Option<&str>, class: TestClass| {
        assert!(
            cases
                .iter()
                .any(|(p, c, _)| p.as_deref() == path && *c == class),
            "the shared fixture must contain {path:?} as {class:?}"
        );
    };

    for path in [
        "tests/example.py",
        "test/example.py",
        "__tests__/component.test.ts",
        "e2e/login.spec.ts",
        "testing/example.py",
        "test_parser.py",
        "parser_test.py",
        "parser_tests.py",
        "conftest.py",
        "component.test.ts",
        "component.spec.tsx",
        "component.test.js",
        "component.spec.jsx",
    ] {
        expect(Some(path), TestClass::Test);
    }
    for path in [
        "src/testing_utils/example.py",
        "tests.py",
        "test.py",
        "example.pyi",
        "example.mts",
        "example.cts",
        "fixtures/example.py",
        "mocks/example.py",
        "__mocks__/example.ts",
        "cypress/example.ts",
        "playwright/example.ts",
    ] {
        expect(Some(path), TestClass::NonTest);
    }
    expect(None, TestClass::Unknown);

    // Mixed case, in both directions of the rule.
    assert!(
        cases.iter().any(|(p, c, _)| *c == TestClass::Test
            && p.as_deref()
                .is_some_and(|p| p.chars().any(|ch| ch.is_ascii_uppercase()))),
        "the fixture needs mixed-case positives"
    );
    // No path appears twice, so no case can silently shadow another.
    let mut seen = std::collections::BTreeSet::new();
    for (path, _, _) in &cases {
        assert!(seen.insert(path.clone()), "{path:?} appears twice");
    }
}

#[test]
fn no_path_is_unknown_and_any_usable_path_is_test_or_non_test() {
    assert_eq!(classify(None), TestClass::Unknown);
    assert_eq!(classify(Some("")), TestClass::Unknown);
    assert_eq!(classify(Some(" \t ")), TestClass::Unknown);
    assert_eq!(classify(Some("a.py")), TestClass::NonTest);
    assert_eq!(classify(Some("tests/a.py")), TestClass::Test);
}

#[test]
fn classification_is_deterministic() {
    for (path, _, _) in cases(&fixture()) {
        let first = classify(path.as_deref());
        for _ in 0..3 {
            assert_eq!(classify(path.as_deref()), first, "{path:?}");
        }
    }
}

#[test]
fn the_class_serialises_as_the_overview_payload_names_it() {
    assert_eq!(
        serde_json::to_string(&[TestClass::Test, TestClass::NonTest, TestClass::Unknown])
            .expect("serialises"),
        r#"["test","non-test","unknown"]"#
    );
}

/// An unlocated node — a table — has no path, so it is `Unknown`. This is how
/// R-3 will classify nodes: by the node's location, never by a guess.
#[test]
fn an_unlocated_node_is_unknown_and_a_located_one_is_classified_by_its_file() {
    let table = cartograph_testkit::node(1, NodeKind::Table, "orders", None);
    let handler = cartograph_testkit::node(
        2,
        NodeKind::Function,
        "test_create",
        Some(("api/tests/test_orders.py", 3)),
    );
    let page = cartograph_testkit::node(3, NodeKind::Function, "Page", Some(("web/page.tsx", 1)));

    let of = |node: &cartograph_core::Node| {
        classify(node.location().map(cartograph_core::SourceLocation::file))
    };
    assert_eq!(of(&table), TestClass::Unknown);
    assert_eq!(of(&handler), TestClass::Test);
    assert_eq!(of(&page), TestClass::NonTest);
}

/// R-1's inventory carries the class, computed from the same path, so R-3
/// never classifies a file a second time.
#[test]
fn every_read_file_carries_its_class_from_the_same_rule() {
    let root = std::env::temp_dir()
        .join("cartograph-r2")
        .join(format!("inventory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    };
    write("app/main.py", "x = 1\n");
    write("app/tests/test_main.py", "x = 1\n");
    write("app/conftest.py", "x = 1\n");
    write("web/page.tsx", "export const P = 1;\n");
    write("web/page.test.tsx", "export const T = 1;\n");
    write("web/e2e/flow.ts", "export const F = 1;\n");

    let analysis = pipeline::run(&root, Options { quiet: true }).expect("analyses");
    let _ = std::fs::remove_dir_all(&root);

    let got: Vec<(&str, TestClass)> = analysis
        .read_files
        .iter()
        .map(|f| (f.path.as_str(), f.test))
        .collect();
    assert_eq!(
        got,
        [
            ("app/conftest.py", TestClass::Test),
            ("app/main.py", TestClass::NonTest),
            ("app/tests/test_main.py", TestClass::Test),
            ("web/e2e/flow.ts", TestClass::Test),
            ("web/page.test.tsx", TestClass::Test),
            ("web/page.tsx", TestClass::NonTest),
        ]
    );
    for file in &analysis.read_files {
        assert_eq!(file.test, classify(Some(&file.path)), "{}", file.path);
        assert_ne!(file.test, TestClass::Unknown, "{} has a path", file.path);
    }
}
