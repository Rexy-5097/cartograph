//! Source files in a language Cartograph does not read (#303).
//!
//! The analysis covers TypeScript, TSX and Python. A front end in plain
//! JavaScript or Vue, or a back end in Go, leaves no trace in the graph, so a
//! result over such a tree that finds nothing says nothing about them. The CLI and
//! the MCP server say how many files of which kind were passed over.
//!
//! This is not [`crate::unread::Unread`]. A file there is one Cartograph reads
//! and could not; a file here is one it never reads, so `--strict` passes.
//!
//! # What is counted
//!
//! A file with one of [`EXTENSIONS`], found by the walk that finds the source
//! files, unless it is evidently not the project's own program:
//!
//! - configuration and build scripts, by name (`vite.config.js`,
//!   `karma.conf.js`, `gulpfile.js`, `.eslintrc.js`);
//! - minified or bundled output, by name (`jquery.min.js`);
//! - anything under a folder named for vendored code (`vendor/`);
//! - compiled output beside its TypeScript source (`index.js` with
//!   `index.ts`).
//!
//! These are conventions, not a detector. The count is a reason to doubt an
//! empty result, never a fact about the graph.

use std::collections::{BTreeMap, HashSet};

/// The extensions counted, lower case: JavaScript and the single-file
/// component formats a web front end is written in, and the languages a web
/// back end commonly is.
pub const EXTENSIONS: [&str; 14] = [
    "astro", "cjs", "cs", "go", "java", "js", "jsx", "kt", "mjs", "php", "rb", "rs", "svelte",
    "vue",
];

/// The extensions a TypeScript compiler writes beside its source.
const COMPILED: [&str; 4] = ["js", "jsx", "mjs", "cjs"];

/// The extensions of that source.
const TYPESCRIPT: [&str; 4] = ["ts", "tsx", "mts", "cts"];

/// The folder names that hold other people's code.
const VENDORED: [&str; 8] = [
    "bower_components",
    "jspm_packages",
    "staticfiles",
    "third-party",
    "third_party",
    "vendor",
    "vendored",
    "vendors",
];

/// How many source files of each unread language were found, by extension.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(transparent)]
pub struct UnsupportedFiles(BTreeMap<String, usize>);

impl UnsupportedFiles {
    /// Counts `candidates`, the paths [`is_candidate`] kept, leaving out each
    /// that is compiled from a TypeScript file among `sources` beside it. An
    /// `app.js` beside `app.py` is a program of its own.
    #[must_use]
    pub fn count(candidates: &[String], sources: &[String]) -> Self {
        let compiled_from: HashSet<&str> = sources
            .iter()
            .filter_map(|path| path.rsplit_once('.'))
            .filter(|(_, extension)| TYPESCRIPT.contains(extension))
            .map(|(stem, _)| stem)
            .collect();
        let mut counts = BTreeMap::new();
        for path in candidates {
            let Some((stem, extension)) = path.rsplit_once('.') else {
                continue;
            };
            let extension = extension.to_ascii_lowercase();
            if COMPILED.contains(&extension.as_str()) && compiled_from.contains(stem) {
                continue;
            }
            *counts.entry(extension).or_insert(0) += 1;
        }
        Self(counts)
    }

    /// Whether none was found.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `3 .js, 1 .vue (language not supported)`, or `None` when none was
    /// found. One wording for every client.
    #[must_use]
    pub fn describe(&self) -> Option<String> {
        let counts: Vec<String> = self
            .0
            .iter()
            .map(|(extension, count)| format!("{count} .{extension}"))
            .collect();
        (!counts.is_empty()).then(|| format!("{} (language not supported)", counts.join(", ")))
    }
}

/// Whether the file at `path`, repository-relative with forward slashes, is
/// source in an unread language, by its name and the folders it is in.
#[must_use]
pub fn is_candidate(path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name = name.to_ascii_lowercase();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    if !EXTENSIONS.contains(&extension) || stem.is_empty() || name.starts_with('.') {
        return false;
    }
    if COMPILED.contains(&extension) && is_tooling(stem) {
        return false;
    }
    !folders
        .split('/')
        .any(|folder| VENDORED.contains(&folder.to_ascii_lowercase().as_str()))
}

/// Whether a JavaScript file's name, without its extension and in lower case,
/// is that of a configuration file, a build script or packed output.
fn is_tooling(stem: &str) -> bool {
    matches!(stem, "gulpfile" | "gruntfile")
        || stem.starts_with("webpack.")
        || [".config", ".conf", ".min", "-min", ".bundle", ".chunk"]
            .iter()
            .any(|suffix| stem.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|&n| n.to_owned()).collect()
    }

    #[test]
    fn source_in_an_unread_language_is_a_candidate() {
        for path in [
            "src/App.jsx",
            "src/Page.vue",
            "util.js",
            "server/index.mjs",
            "cmd/api/main.go",
            "src/Old.JS",
            "src/config.js",
            "src/vendoring.js",
        ] {
            assert!(is_candidate(path), "{path}");
        }
    }

    #[test]
    fn configuration_packed_and_vendored_files_are_not() {
        for path in [
            "vite.config.js",
            "web/eslint.config.mjs",
            "karma.conf.js",
            ".eslintrc.js",
            "webpack.prod.js",
            "Gruntfile.js",
            "static/jquery.min.js",
            "static/jquery-min.js",
            "vendor/github.com/x/y.go",
            "web/third_party/d3.js",
            "README.md",
            "app.py",
            "web.ts",
            "js",
            ".js",
        ] {
            assert!(!is_candidate(path), "{path}");
        }
    }

    #[test]
    fn output_beside_its_typescript_source_is_not_counted() {
        let found = UnsupportedFiles::count(
            &paths(&["src/a.js", "src/b.js", "src/c.vue", "lib/a.js", "app.js"]),
            &paths(&["src/a.ts", "src/b.d.ts", "src/c.ts", "app.py"]),
        );
        // `b.d.ts` only declares the types of a `b.js` written by hand, and
        // nothing compiles `app.py` to `app.js`.
        assert_eq!(
            found.describe().as_deref(),
            Some("3 .js, 1 .vue (language not supported)")
        );
    }

    #[test]
    fn nothing_found_describes_nothing() {
        assert!(UnsupportedFiles::default().is_empty());
        assert_eq!(UnsupportedFiles::default().describe(), None);
    }
}
