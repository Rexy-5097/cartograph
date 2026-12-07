//! Finding the source files a command should analyse.
//!
//! Shared by every command so they cannot disagree about which files belong to
//! a project — a divergence there would make two commands silently report on
//! different corpora.
//!
//! # Path handling
//!
//! A path may be `.`, relative, or absolute; all three resolve to the same
//! analysis. What comes *out* is always repository-relative with forward
//! slashes, because a graph is a set of facts about a repository and the
//! absolute location of that repository is a fact about this machine
//! (PART 12).
//!
//! Symbolic links are not followed, for either files or directories. A
//! repository that links to a tree elsewhere on the disk would otherwise pull
//! source from outside the path the user named, and paths outside the analysis
//! root cannot be expressed repository-relative anyway.

use std::path::{Path, PathBuf};

use cartograph_parser::model::SourceLanguage;

use crate::error::{CliError, ErrorCode};

/// Directories never worth descending into.
const SKIP_DIRS: [&str; 11] = [
    "node_modules",
    ".git",
    "dist",
    "build",
    "coverage",
    "target",
    // Python equivalents: vendored or generated trees whose contents are not
    // the project's own source.
    "__pycache__",
    "site-packages",
    "venv",
    ".venv",
    "migrations",
];

/// The file extensions Cartograph reads, for error messages.
const SUPPORTED: &str = ".ts, .tsx, .mts, .cts, .py, .pyi";

/// The name of the project-boundary rule [`PROJECT_MANIFESTS`] implements.
///
/// Carried with every manifest inventory so a later change to the marker set
/// is a new rule (`manifest-path/2`), never a silent edit to this one.
pub const MANIFEST_RULE: &str = "manifest-path/1";

/// The file names that mark a project folder under [`MANIFEST_RULE`].
///
/// Matched exactly and case-sensitively against a file's name, which is how
/// npm and PEP 518 name them. `setup.py`, `setup.cfg` and `manage.py` are
/// deliberately absent: on the measured corpora they marked modules that were
/// not projects (Task 13.1 §1.1).
///
/// A manifest is a *fact about the tree*, not a claim about what the folder
/// is. Nothing here says the folder is built, run or deployed on its own, and
/// a manifest's contents are never read — so a template `package.json` still
/// counts. That is an accepted limitation of v1, not an oversight.
pub const PROJECT_MANIFESTS: [&str; 2] = ["package.json", "pyproject.toml"];

/// The project-boundary manifests discovery found, by path only.
///
/// Both lists are repository-relative with forward slashes, sorted, and
/// subject to exactly the same exclusions as source files: nothing inside a
/// skipped or `.`-prefixed directory, and no symbolic link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestInventory {
    /// Manifests in the analysed folder itself.
    ///
    /// Kept apart because the analysed folder is the repository, never a
    /// project inside it: a workspace-root `package.json` describes the whole
    /// tree, not one part of it.
    pub root_manifests: Vec<String>,
    /// Manifests below the analysed folder. Two manifests in one folder are
    /// two entries, and a manifest beneath another manifest's folder is kept
    /// on its own: nesting is left for the reader of this list to work out.
    pub project_manifests: Vec<String>,
}

impl ManifestInventory {
    /// The rule these manifests were found under.
    #[must_use]
    pub const fn rule(&self) -> &'static str {
        MANIFEST_RULE
    }
}

/// Everything one discovery walk found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// The analysis root.
    pub root: PathBuf,
    /// Repository-relative source files, sorted: what the parser will open.
    pub files: Vec<String>,
    /// Project-boundary manifests, by path. Empty when a single file was
    /// named, because a file has no project structure beneath it.
    pub manifests: ManifestInventory,
}

/// Finds the analysis root and the repository-relative candidate files.
///
/// # Errors
///
/// [`ErrorCode::InvalidPath`] when the path does not exist, cannot be read, or
/// is a file in a language Cartograph does not parse.
pub fn discover(path: &Path) -> Result<(PathBuf, Vec<String>), CliError> {
    discover_all(path).map(|found| (found.root, found.files))
}

/// [`discover`], together with the project-boundary manifests the same walk
/// passed.
///
/// One walk, not two: a second walk could disagree with the first about which
/// directories it may enter, and then the manifests would describe a
/// different tree from the files.
///
/// # Errors
///
/// The same conditions as [`discover`].
pub fn discover_all(path: &Path) -> Result<Discovery, CliError> {
    let shown = display(path);

    let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            CliError::new(ErrorCode::InvalidPath, format!("`{shown}` does not exist"))
                .with_hint("give a path to a repository directory, or `.` for the current one")
        }
        std::io::ErrorKind::PermissionDenied => CliError::new(
            ErrorCode::InvalidPath,
            format!("`{shown}` cannot be read: permission denied"),
        ),
        _ => CliError::new(ErrorCode::InvalidPath, format!("`{shown}` cannot be read"))
            .with_hint(format!("underlying cause: {error}")),
    })?;

    if metadata.is_file() {
        let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                CliError::new(
                    ErrorCode::InvalidPath,
                    "that file's name is not valid UTF-8, so it has no repository-relative form",
                )
            })?
            .to_owned();

        if SourceLanguage::from_path(&name).is_none() {
            return Err(CliError::new(
                ErrorCode::InvalidPath,
                format!("`{name}` is not a file Cartograph can parse"),
            )
            .with_hint(format!("supported extensions are {SUPPORTED}")));
        }
        return Ok(Discovery {
            root,
            files: vec![name],
            manifests: ManifestInventory::default(),
        });
    }

    if !metadata.is_dir() {
        return Err(CliError::new(
            ErrorCode::InvalidPath,
            format!("`{shown}` is neither a file nor a directory"),
        ));
    }

    let mut found = Found::default();
    walk(path, path, &mut found)?;

    // Sorted, so neither the file system's listing order nor the platform can
    // change what discovery reports.
    found.files.sort();
    let (mut root_manifests, mut project_manifests): (Vec<String>, Vec<String>) = found
        .manifests
        .into_iter()
        .partition(|manifest| !manifest.contains('/'));
    root_manifests.sort();
    project_manifests.sort();

    Ok(Discovery {
        root: path.to_path_buf(),
        files: found.files,
        manifests: ManifestInventory {
            root_manifests,
            project_manifests,
        },
    })
}

/// What a walk accumulates, before sorting.
#[derive(Default)]
struct Found {
    files: Vec<String>,
    manifests: Vec<String>,
}

/// Whether a path names a location outside the repository, and so must never
/// be reproduced in output.
///
/// `is_absolute()` alone is not this question on Windows. There it requires a
/// drive or UNC prefix, so `\rooted\secret` and `/rooted/secret` — both legal,
/// both resolved against the current drive — report `false` and would be
/// echoed back in full. `has_root()` is `true` for them, and the pair together
/// is the invariant the domain model already enforces by string in
/// `cartograph_core::SourceLocation::new`.
///
/// On Unix the two are equivalent (each means a leading `/`), so this is a
/// no-op there rather than a platform branch. Every relative form stays
/// relative: `..\secret`, `.\secret` and the drive-relative `C:secret` are all
/// `false`, so repository-relative paths are still echoed as typed.
///
/// Public because it is a *rule*, not a helper. Every client that shows a path
/// back to the user owes the same redaction, and a second client answering the
/// question its own way is how the M09 defect would return — that one came
/// from two call sites disagreeing about what "absolute" meant. There is one
/// predicate, and it lives here.
#[must_use]
pub fn is_rooted(path: &Path) -> bool {
    path.is_absolute() || path.has_root()
}

/// How a path is named back to the user.
///
/// A relative path is echoed as typed. A rooted path is reduced to its
/// final component: the user knows which repository they asked about, and the
/// directories above it are not Cartograph's to repeat (PART 12, PART 21).
fn display(path: &Path) -> String {
    if is_rooted(path) {
        path.file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| "<absolute>".to_owned(), ToOwned::to_owned)
    } else {
        path.to_string_lossy().replace('\\', "/")
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Found) -> Result<(), CliError> {
    let entries = std::fs::read_dir(dir).map_err(|error| {
        CliError::new(
            ErrorCode::InvalidPath,
            format!("`{}` cannot be listed", display(dir)),
        )
        .with_hint(format!("underlying cause: {error}"))
    })?;

    for entry in entries {
        // A single unreadable entry does not abort the walk: the rest of the
        // repository is still analysable, and refusing all of it because of
        // one bad directory entry would be the wrong trade.
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue; // non-UTF-8 names cannot become repository-relative paths
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        // `file_type` describes the entry itself, so a symlink is never
        // mistaken for the directory or file it points at.
        if file_type.is_symlink() {
            continue;
        }

        if file_type.is_dir() {
            if name.starts_with('.') || SKIP_DIRS.contains(&name) {
                continue;
            }
            walk(root, &path, out)?;
        } else if SourceLanguage::from_path(name).is_some() {
            if let Some(rel) = relative(root, &path) {
                out.files.push(rel);
            }
        } else if PROJECT_MANIFESTS.contains(&name) {
            // Recorded by path and never opened (manifest-path/1).
            if let Some(rel) = relative(root, &path) {
                out.manifests.push(rel);
            }
        }
    }
    Ok(())
}

/// A repository-relative fact path, with forward slashes.
fn relative(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_path_is_an_input_error_naming_the_path() {
        let error = discover(Path::new("definitely/not/here")).expect_err("must fail");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        assert!(error.message.contains("definitely/not/here"), "{error}");
        assert!(error.hint.is_some(), "an actionable hint is expected");
    }

    #[test]
    fn an_absolute_missing_path_is_not_echoed_in_full() {
        let error = discover(Path::new("/nonexistent-root-xyz/secret-project")).expect_err("fails");
        assert!(
            !error.message.contains("/nonexistent-root-xyz"),
            "the absolute path leaked into the message: {error}"
        );
        assert!(error.message.contains("secret-project"), "{error}");
    }

    /// The classification `display` depends on, pinned per form.
    ///
    /// A leading `/` is rooted on both platforms. The backslash and drive
    /// forms are Windows-only *by definition*: on Unix a backslash is an
    /// ordinary filename character, so `C:\workspace\secret` is one relative
    /// filename there and asserting otherwise would encode Windows semantics
    /// into a Unix run. The relative rows guard the other direction — a fix
    /// that redacted everything would be no fix at all.
    #[test]
    fn every_rooted_form_is_rooted_and_no_relative_form_is() {
        for rooted in ["/rooted/secret-project", "/"] {
            assert!(
                is_rooted(Path::new(rooted)),
                "{rooted} must be treated as rooted on every platform"
            );
        }

        #[cfg(windows)]
        for rooted in [
            r"C:\workspace\secret-project",
            "C:/secret-project",
            r"\rooted\secret-project",
            concat!(r"\", r"\", r"server\share\secret-project"),
        ] {
            assert!(
                is_rooted(Path::new(rooted)),
                "{rooted} must be treated as rooted on Windows"
            );
        }

        // Relative on every platform: on Unix the backslash forms are single
        // filenames, on Windows they are relative paths. Either way, echoed.
        for relative in [
            "relative/path",
            r"relative\path",
            "./relative/path",
            r".\secret-project",
            r"..\secret-project",
            "../sibling",
            "C:secret-project", // drive-relative, not rooted
            ".",
        ] {
            assert!(
                !is_rooted(Path::new(relative)),
                "{relative} must stay relative and be echoed as typed"
            );
        }
    }

    /// A path rooted on the current drive, with no drive letter. On Windows
    /// `is_absolute()` is false for it, which is exactly how it leaked; the
    /// forward-slash form is rooted on Unix too, so it runs everywhere.
    #[test]
    fn a_rooted_drive_less_missing_path_is_not_echoed_in_full() {
        #[cfg(windows)]
        const ROOTED: &[&str] = &[
            "/nonexistent-root-xyz/secret-project",
            r"\nonexistent-root-xyz\secret-project",
        ];
        #[cfg(not(windows))]
        const ROOTED: &[&str] = &["/nonexistent-root-xyz/secret-project"];

        for &rooted in ROOTED {
            let error = discover(Path::new(rooted)).expect_err("fails");
            assert!(
                !error.message.contains("nonexistent-root-xyz"),
                "the rooted path leaked into the message for {rooted}: {error}"
            );
            assert!(
                error.message.contains("secret-project"),
                "the repository name is still owed to the user: {error}"
            );
        }
    }

    /// A relative path is the user's own words and is echoed unchanged, so the
    /// redaction cannot be implemented by redacting everything.
    #[test]
    fn a_relative_path_is_echoed_as_typed() {
        assert_eq!(display(Path::new("crates/x")), "crates/x");
        assert_eq!(display(Path::new(r"crates\x")), "crates/x");
        assert_eq!(display(Path::new("../sibling")), "../sibling");
    }

    #[test]
    fn an_unsupported_file_names_the_supported_extensions() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let error = discover(&manifest).expect_err("Cargo.toml is not parseable source");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        assert!(error.hint.unwrap_or_default().contains(".tsx"));
    }

    #[test]
    fn a_supported_file_analyses_just_that_file() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("cartograph-parser/tests/fixtures/http.ts");
        let (_, files) = discover(&fixture).expect("a .ts file is analysable");
        assert_eq!(files, vec!["http.ts".to_owned()]);
    }

    #[test]
    fn discovered_paths_are_relative_and_use_forward_slashes() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("cartograph-parser/tests/fixtures");
        let (_, files) = discover(&fixtures).expect("fixtures exist");
        assert!(!files.is_empty());
        for file in &files {
            assert!(!file.contains('\\'), "backslash in {file}");
            assert!(!Path::new(file).is_absolute(), "absolute path {file}");
            assert!(!file.contains(".."), "traversal in {file}");
        }
        assert!(files.iter().any(|f| f.starts_with("python/")));
    }

    #[test]
    fn python_files_are_discovered_alongside_typescript() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("cartograph-parser/tests/fixtures");
        let (_, files) = discover(&fixtures).expect("fixtures exist");
        let language = |name: &str| SourceLanguage::from_path(name);
        assert!(
            files
                .iter()
                .any(|f| language(f) == Some(SourceLanguage::Python)),
            "no Python found"
        );
        assert!(
            files
                .iter()
                .any(|f| language(f) == Some(SourceLanguage::TypeScript)),
            "no TypeScript found"
        );
    }
}
