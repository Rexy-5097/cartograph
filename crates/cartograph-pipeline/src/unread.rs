//! What an analysis found under its path and could not read.
//!
//! Whatever such a file or directory holds is missing from the graph, so a
//! result that finds nothing is not a finding there. Every client that states
//! a result owes its reader this list, and every client words it here, so a
//! new way of not being read reaches all of them at once.

use std::fmt::Write as _;

/// How many paths of each kind are named before the rest are counted.
const SHOWN: usize = 5;

/// The parts of the tree that were found and not read, by why. Paths are
/// repository-relative with forward slashes, sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unread {
    /// Files that could not be read or parsed at all. A file with only a
    /// recoverable diagnostic was read, and is not here.
    pub files: Vec<String>,
    /// Directories that could not be listed (#198).
    pub unlistable: Vec<String>,
    /// Files and directories whose name is not valid UTF-8 (#271), each
    /// path with U+FFFD in place of what is not.
    pub non_utf8: Vec<String>,
}

impl Unread {
    /// Whether everything found was read.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.unlistable.is_empty() && self.non_utf8.is_empty()
    }

    /// What was not read, why, and the first five paths of each kind: `1 file
    /// could not be parsed (api/models.py); 1 directory could not be listed
    /// (pgdata)`. `None` when everything was read.
    #[must_use]
    pub fn describe(&self) -> Option<String> {
        let clauses: Vec<String> = [
            (&self.files, count_files as fn(usize) -> String),
            (&self.unlistable, count_unlistable),
            (&self.non_utf8, count_non_utf8),
        ]
        .into_iter()
        .filter(|(paths, _)| !paths.is_empty())
        .map(|(paths, count)| {
            format!(
                "{} ({})",
                count(paths.len()),
                name_some(paths, str::to_owned)
            )
        })
        .collect();
        (!clauses.is_empty()).then(|| clauses.join("; "))
    }
}

fn count_files(count: usize) -> String {
    format!(
        "{count} file{} could not be parsed",
        if count == 1 { "" } else { "s" }
    )
}

/// `1 directory could not be listed`, `2 directories could not be listed`.
#[must_use]
pub fn count_unlistable(count: usize) -> String {
    format!(
        "{count} director{} could not be listed",
        if count == 1 { "y" } else { "ies" }
    )
}

/// `1 file or directory name is not valid UTF-8`, and the plural.
#[must_use]
pub fn count_non_utf8(count: usize) -> String {
    format!(
        "{count} file or directory name{} not valid UTF-8",
        if count == 1 { " is" } else { "s are" }
    )
}

/// The first five of `paths`, each written by `path`, and how many more.
#[must_use]
pub fn name_some(paths: &[String], path: impl Fn(&str) -> String) -> String {
    let mut named = paths
        .iter()
        .take(SHOWN)
        .map(|p| path(p))
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > SHOWN {
        let _ = write!(named, ", and {} more", paths.len() - SHOWN);
    }
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|&n| n.to_owned()).collect()
    }

    #[test]
    fn everything_read_describes_nothing() {
        assert!(Unread::default().is_empty());
        assert_eq!(Unread::default().describe(), None);
    }

    #[test]
    fn each_kind_is_counted_and_named_apart() {
        let unread = Unread {
            files: paths(&["api/models.py"]),
            unlistable: paths(&["data", "pgdata"]),
            non_utf8: paths(&["caf\u{FFFD}"]),
        };
        assert!(!unread.is_empty());
        assert_eq!(
            unread.describe().as_deref(),
            Some(
                "1 file could not be parsed (api/models.py); 2 directories could not be \
                 listed (data, pgdata); 1 file or directory name is not valid UTF-8 \
                 (caf\u{FFFD})"
            )
        );
    }

    #[test]
    fn five_paths_are_named_and_the_rest_counted() {
        let unread = Unread {
            files: paths(&["a.py", "b.py", "c.py", "d.py", "e.py", "f.py", "g.py"]),
            ..Unread::default()
        };
        assert_eq!(
            unread.describe().as_deref(),
            Some("7 files could not be parsed (a.py, b.py, c.py, d.py, e.py, and 2 more)")
        );
    }
}
