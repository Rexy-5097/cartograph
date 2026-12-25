//! What an analysis did not read, in the form an MCP answer carries.
//!
//! The graph holds only what was read, so a symbol missing from it, an empty
//! list of dependents or a removed relationship may be about a file the
//! analyser could not parse rather than about the code. Every answer over such
//! a tree says so twice: a one-sentence `warning`, and a [`Parsing`] block with
//! the counts and the paths. An answer over a tree with no parse problem
//! carries neither.
//!
//! The source is the one the CLI's `--json` reads: `Analysis.totals`,
//! `Analysis.unlistable_directories` and `Analysis.diagnostics`. Whether a
//! diagnostic is about something unread is decided by its path, not its kind: a
//! path that is not among the files the parser read is one whose contents are
//! missing, whatever the reason.

use std::collections::HashSet;

use cartograph_parser::model::ParseStatus;
use cartograph_pipeline::pipeline::{Analysis, FileDiagnostic};

/// How many diagnostics one tree's block lists.
const MAX_LISTED: usize = 10;

/// How many paths an error message names.
const MAX_NAMED: usize = 5;

/// One tree's parse problems.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Parsing {
    /// Files that could not be parsed at all: the CLI's `files_failed`.
    pub files_failed: usize,
    /// Directories below the root that could not be listed, so nothing in them
    /// was analysed.
    pub directories_not_listed: usize,
    /// The CLI's diagnostics, one for each path and at most ten, those about a
    /// path that was not read first. A diagnostic on a file that was read marks
    /// a region the parser could not follow.
    pub diagnostics: Vec<FileDiagnostic>,
    /// Diagnostics of this tree that are not in `diagnostics`.
    pub diagnostics_omitted: usize,
}

/// Both trees' parse problems, for a diff.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DiffParsing {
    /// The earlier tree's.
    pub before: Parsing,
    /// The later tree's.
    pub after: Parsing,
}

/// One diagnostic for each path, apart by whether the path was read.
struct Problems<'a> {
    unread: Vec<&'a FileDiagnostic>,
    partly_read: Vec<&'a FileDiagnostic>,
}

impl<'a> Problems<'a> {
    fn of(analysis: &'a Analysis) -> Self {
        let read: HashSet<&str> = analysis
            .read_files
            .iter()
            .filter(|file| file.status != ParseStatus::Failed)
            .map(|file| file.path.as_str())
            .collect();
        let mut seen = HashSet::new();
        let (partly_read, unread) = analysis
            .diagnostics
            .iter()
            .filter(|diagnostic| seen.insert(diagnostic.file.as_str()))
            .partition(|diagnostic| read.contains(diagnostic.file.as_str()));
        Self {
            unread,
            partly_read,
        }
    }
}

/// How many files and directories were not read.
///
/// The totals bound it from below, so a path counted there without a
/// diagnostic of its own is still reported.
fn unread_count(analysis: &Analysis, problems: &Problems<'_>) -> usize {
    problems
        .unread
        .len()
        .max(analysis.totals.files_failed + analysis.unlistable_directories.len())
}

fn has_problems(analysis: &Analysis) -> bool {
    analysis.totals.files_failed > 0
        || !analysis.unlistable_directories.is_empty()
        || !analysis.diagnostics.is_empty()
}

fn block(analysis: &Analysis) -> Parsing {
    let problems = Problems::of(analysis);
    let diagnostics: Vec<FileDiagnostic> = problems
        .unread
        .iter()
        .chain(&problems.partly_read)
        .take(MAX_LISTED)
        .map(|diagnostic| (*diagnostic).clone())
        .collect();
    Parsing {
        files_failed: analysis.totals.files_failed,
        directories_not_listed: analysis.unlistable_directories.len(),
        diagnostics_omitted: analysis.diagnostics.len() - diagnostics.len(),
        diagnostics,
    }
}

/// The tree's parse problems, or nothing when it has none.
pub(crate) fn parsing(analysis: &Analysis) -> Option<Parsing> {
    has_problems(analysis).then(|| block(analysis))
}

/// Both trees' parse problems, when either has one.
pub(crate) fn diff_parsing(before: &Analysis, after: &Analysis) -> Option<DiffParsing> {
    (has_problems(before) || has_problems(after)).then(|| DiffParsing {
        before: block(before),
        after: block(after),
    })
}

/// `1 file or directory`, `3 files or directories`.
fn counted(count: usize) -> String {
    if count == 1 {
        "1 file or directory".to_owned()
    } else {
        format!("{count} files or directories")
    }
}

/// The warning on an answer over one tree, when something in it was not read.
pub(crate) fn warning(analysis: &Analysis) -> Option<String> {
    let count = unread_count(analysis, &Problems::of(analysis));
    (count > 0).then(|| {
        format!(
            "{} in this tree could not be read, so whatever {} is missing from this answer; \
             see `parsing`",
            counted(count),
            if count == 1 { "it holds" } else { "they hold" },
        )
    })
}

/// The warning on a diff, when something in either tree was not read.
pub(crate) fn diff_warning(before: &Analysis, after: &Analysis) -> Option<String> {
    let sides: Vec<String> = [("before", before), ("after", after)]
        .into_iter()
        .filter_map(|(side, analysis)| {
            let count = unread_count(analysis, &Problems::of(analysis));
            (count > 0).then(|| format!("{} in the {side} tree", counted(count)))
        })
        .collect();
    (!sides.is_empty()).then(|| {
        format!(
            "this comparison is incomplete: {} could not be read, so a relationship there may be \
             missing from these counts, or counted as added or removed although the code did not \
             change; see `parsing`",
            sides.join(" and "),
        )
    })
}

/// `a.py (file is not valid UTF-8), b.py (…), and 3 more`, or nothing when no
/// path is known.
fn named(diagnostics: &[&FileDiagnostic], count: usize, reasons: bool) -> String {
    if diagnostics.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = diagnostics
        .iter()
        .take(MAX_NAMED)
        .map(|diagnostic| {
            if reasons {
                format!("{} ({})", diagnostic.file, diagnostic.message)
            } else {
                diagnostic.file.clone()
            }
        })
        .collect();
    let more = count.saturating_sub(parts.len());
    if more > 0 {
        parts.push(format!("and {more} more"));
    }
    format!(": {}", parts.join(", "))
}

/// What a not-found or ambiguous message adds when the tree was not read in
/// full: a tool error is text alone, so there is no [`Parsing`] block to look
/// at. Empty when every file was read without a problem.
pub(crate) fn error_note(analysis: &Analysis) -> String {
    use std::fmt::Write as _;

    let problems = Problems::of(analysis);
    let mut note = String::new();
    let count = unread_count(analysis, &problems);
    if count > 0 {
        let _ = write!(
            note,
            ". {} in this tree could not be read, so whatever {} is missing from the graph{}",
            counted(count),
            if count == 1 { "it holds" } else { "they hold" },
            named(&problems.unread, count, true),
        );
    }
    let partly = problems.partly_read.len();
    if partly > 0 {
        let _ = write!(
            note,
            ". {partly} file{} read only in part because of syntax errors, so a symbol there may \
             be missing too{}",
            if partly == 1 { " was" } else { "s were" },
            named(&problems.partly_read, partly, false),
        );
    }
    note
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cartograph_pipeline::pipeline::{self, Options};

    use super::*;

    /// A throwaway tree, removed when the test finishes.
    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str, files: &[(&str, &[u8])]) -> Self {
            let root = std::env::temp_dir().join(format!(
                "cartograph-mcp-parsing-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            for (path, bytes) in files {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().expect("a parent")).expect("create");
                std::fs::write(path, bytes).expect("write");
            }
            Self(root)
        }

        fn analyse(&self) -> Analysis {
            pipeline::run(&self.0, Options { quiet: true }).expect("analyses")
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn unread_path(file: &str, kind: &str) -> FileDiagnostic {
        FileDiagnostic {
            file: file.to_owned(),
            severity: "warning".to_owned(),
            kind: kind.to_owned(),
            message: "not read".to_owned(),
            line: None,
        }
    }

    #[test]
    fn a_tree_read_without_a_problem_adds_nothing() {
        let analysis = Tree::new("clean", &[("a.py", b"x = 1\n")]).analyse();
        assert!(parsing(&analysis).is_none());
        assert!(warning(&analysis).is_none());
        assert!(diff_parsing(&analysis, &analysis).is_none());
        assert!(diff_warning(&analysis, &analysis).is_none());
        assert_eq!(error_note(&analysis), "");
    }

    /// A directory that could not be listed, and a kind of diagnostic this
    /// module has never heard of, are both about a path that was not read.
    #[test]
    fn a_path_that_was_not_read_is_reported_whatever_its_kind() {
        let tree = Tree::new("kinds", &[("a.py", b"x = 1\n")]);

        let mut analysis = tree.analyse();
        analysis.unlistable_directories.push("data/pg".to_owned());
        analysis
            .diagnostics
            .push(unread_path("data/pg", pipeline::UNLISTABLE_DIRECTORY));
        let block = parsing(&analysis).expect("a problem");
        assert_eq!((block.files_failed, block.directories_not_listed), (0, 1));
        assert_eq!(block.diagnostics[0].file, "data/pg");
        assert!(
            warning(&analysis)
                .expect("warns")
                .starts_with("1 file or directory")
        );

        let mut analysis = tree.analyse();
        analysis
            .diagnostics
            .push(unread_path("b?.py", "SomethingNew"));
        assert!(warning(&analysis).is_some());
        assert!(error_note(&analysis).contains("b?.py (not read)"));
        assert!(diff_warning(&tree.analyse(), &analysis).is_some());
    }

    /// A count with no diagnostic behind it is still said, without a list.
    #[test]
    fn a_total_without_a_diagnostic_is_still_reported() {
        let mut analysis = Tree::new("count", &[("a.py", b"x = 1\n")]).analyse();
        analysis.totals.files_failed = 2;
        assert_eq!(parsing(&analysis).expect("a problem").files_failed, 2);
        assert!(
            warning(&analysis)
                .expect("warns")
                .starts_with("2 files or directories")
        );
        assert!(error_note(&analysis).ends_with("missing from the graph"));
    }

    /// Many unread files and one badly broken one: the lists stay bounded, name
    /// what was not read first, and count the rest.
    #[test]
    fn the_lists_are_bounded_and_put_unread_paths_first() {
        let names: Vec<String> = (0..12).map(|i| format!("z{i:02}.py")).collect();
        let broken = "def ok():\n    x = )\n\n".repeat(8);
        let mut files: Vec<(&str, &[u8])> = vec![("a.py", broken.as_bytes())];
        files.extend(names.iter().map(|name| (name.as_str(), &b"# \xe9\n"[..])));
        let analysis = Tree::new("bounded", &files).analyse();
        assert!(analysis.diagnostics.len() > 13, "a.py has several");

        let block = parsing(&analysis).expect("a problem");
        assert_eq!(block.files_failed, 12);
        assert_eq!(block.diagnostics.len(), MAX_LISTED);
        assert!(block.diagnostics.iter().all(|d| d.kind == "NotUtf8"));
        assert_eq!(
            block.diagnostics.len() + block.diagnostics_omitted,
            analysis.diagnostics.len()
        );

        let note = error_note(&analysis);
        assert!(
            note.contains("z04.py (file is not valid UTF-8), and 7 more."),
            "{note}"
        );
        assert!(
            note.ends_with(
                "1 file was read only in part because of syntax errors, so a symbol there may be \
                 missing too: a.py"
            ),
            "{note}"
        );
    }

    /// A file with a syntax error was read, so it is listed and nothing is
    /// said to be missing.
    #[test]
    fn a_file_with_a_syntax_error_is_listed_without_a_warning() {
        let source = b"def ok():\n    pass\n\ndef (((:\n";
        let analysis = Tree::new("partly", &[("a.py", source)]).analyse();
        let block = parsing(&analysis).expect("a problem");
        assert_eq!(block.files_failed, 0);
        assert_eq!(block.diagnostics[0].file, "a.py");
        assert!(warning(&analysis).is_none());
        assert!(diff_warning(&analysis, &analysis).is_none());
    }
}
