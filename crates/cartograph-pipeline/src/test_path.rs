//! Whether a repository path is test code: the rule `path-test/1`.
//!
//! # What this is, and what it is not
//!
//! A **path heuristic**, not a test-code detector. It reads nothing but the
//! path: no file contents, no imports, no framework. It is the one Rust
//! definition of the rule the Explorer applies in TypeScript today
//! (`desktop/src/browser/model.ts`, `isTestPath`), reproduced exactly so that
//! moving the decision into the engine changes no answer:
//!
//! ```text
//! /(^|\/)(tests?|__tests__|e2e|testing)\/|(^|\/)test_[^/]*\.py$|_tests?\.py$|(^|\/)conftest\.py$|\.(test|spec)\.[jt]sx?$/i
//! ```
//!
//! Restated without a regular expression (the workspace has no `regex`
//! dependency and this needs none). Letters compare ASCII
//! case-insensitively. A path is [`TestClass::Test`] when **any** of these
//! holds:
//!
//! 1. a **folder** segment — any segment but the last — is exactly `test`,
//!    `tests`, `__tests__`, `e2e` or `testing`;
//! 2. the file name starts with `test_` and ends with `.py`;
//! 3. the file name ends with `_test.py` or `_tests.py`;
//! 4. the file name is exactly `conftest.py`;
//! 5. the file name ends with `.test.` or `.spec.` followed by `ts`, `tsx`,
//!    `js` or `jsx`.
//!
//! Otherwise a path is [`TestClass::NonTest`]. No path at all is
//! [`TestClass::Unknown`]: today that means an unlocated node, such as a
//! database table.
//!
//! # Known misses, kept on purpose
//!
//! `path-test/1` is today's rule, unchanged, and its gaps are part of it:
//!
//! - Django's `tests.py` and a plain `test.py` are **not** matched;
//! - nor are test files ending `.pyi`, `.mts` or `.cts`;
//! - nor are folders named `fixtures/`, `mocks/`, `__mocks__/`, `cypress/`
//!   or `playwright/`.
//!
//! In the other direction, a production folder literally named `testing` or
//! `e2e` **is** matched, and everything beneath it is classified as test.
//!
//! **Any change to this behaviour is a new rule, `path-test/2`**, with its own
//! name in [`TEST_PATH_RULE`]'s place, never an edit to this one. Payloads
//! carry the rule's name so a reader can tell which rule produced a count.
//!
//! # Input normalisation
//!
//! Paths are repository-relative with forward slashes everywhere in the
//! engine: discovery, the parser and [`cartograph_core::SourceLocation`] all
//! produce or require that form. As a defence, a backslash is read as a
//! separator here, as the domain model's own path checks read it, so
//! `tests\a.py` and `tests/a.py` agree. For every path the engine produces
//! this changes nothing. The TypeScript copy does not do this; it only ever
//! receives engine paths, which contain no backslash.
//!
//! An empty or whitespace-only path is [`TestClass::Unknown`]: the domain
//! model rejects it as a location (`SourceLocation::new`), so it names no
//! file to classify.
//!
//! The shared cases both languages are tested against live in
//! `tests/fixtures/path-test-1.json`.

use serde::Serialize;

/// The name of the rule [`classify`] implements.
///
/// Carried into every overview payload, so that a count can always be traced
/// to the rule that produced it.
pub const TEST_PATH_RULE: &str = "path-test/1";

/// What [`classify`] says about one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TestClass {
    /// The path matches `path-test/1`.
    Test,
    /// The path is a usable location that does not match.
    NonTest,
    /// There is no path to classify.
    Unknown,
}

/// Folder names that make everything beneath them test code (condition 1).
const TEST_FOLDERS: [&str; 5] = ["test", "tests", "__tests__", "e2e", "testing"];

/// File-name endings that make a file test code (conditions 3 and 5).
const TEST_SUFFIXES: [&str; 10] = [
    "_test.py",
    "_tests.py",
    ".test.ts",
    ".test.tsx",
    ".test.js",
    ".test.jsx",
    ".spec.ts",
    ".spec.tsx",
    ".spec.js",
    ".spec.jsx",
];

/// Classifies a repository-relative path by `path-test/1`.
///
/// The single Rust definition of the rule; every engine consumer calls this.
/// Deterministic: the result depends on the string alone.
#[must_use]
pub fn classify(path: Option<&str>) -> TestClass {
    let Some(path) = path else {
        return TestClass::Unknown;
    };
    if path.trim().is_empty() {
        return TestClass::Unknown;
    }

    // ASCII-only folding is what the original's `/i` does without `/u`: a
    // non-ASCII letter never matches an ASCII one, whatever its case.
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let (folders, file) = match path.rsplit_once('/') {
        Some((folders, file)) => (folders, file),
        None => ("", path.as_str()),
    };

    let in_test_folder = !folders.is_empty()
        && folders
            .split('/')
            .any(|segment| TEST_FOLDERS.contains(&segment));
    // `file` is already ASCII-lowercased above, so this comparison is case-insensitive.
    #[allow(clippy::case_sensitive_file_extension_comparisons)]
    let test_file = (file.starts_with("test_") && file.ends_with(".py"))
        || file == "conftest.py"
        || TEST_SUFFIXES.iter().any(|suffix| file.ends_with(suffix));

    if in_test_folder || test_file {
        TestClass::Test
    } else {
        TestClass::NonTest
    }
}
