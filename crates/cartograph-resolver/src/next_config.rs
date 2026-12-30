//! What a `next.config.*` says of the paths its application serves (#325).
//!
//! The file is code, and may be wrapped in functions of other packages, so it
//! is searched for the few keys that matter and not parsed. What is found in
//! a comment, or belongs to `headers()` or `redirects()`, counts as well: that
//! can only keep a link between a request and a Python route, never refuse one.

use crate::canonical::Segment;

/// Whether a file of this name configures a Next.js application.
pub(crate) fn is_next_config(name: &str) -> bool {
    name.strip_prefix("next.config.")
        .is_some_and(|kind| matches!(kind, "js" | "mjs" | "cjs" | "ts" | "mts"))
}

/// One `next.config.*`, as far as it decides which requests a route file of
/// the application gets.
#[derive(Debug, Clone, Default)]
pub(crate) struct NextConfig {
    /// Its files may not have the path their place says, or not get what is sent
    /// there: the application is served under a `basePath`, or the file could
    /// not be read, or takes from another file what may be either, or rewrites.
    pub(crate) unclear: bool,
    /// Some rewrites come before every file, and not only before those with a
    /// `[param]`.
    pub(crate) before_files: bool,
    /// The fixed segments each rewrite's `source` begins with. An empty list
    /// covers every path.
    rewritten: Vec<Vec<String>>,
}

impl NextConfig {
    /// Reads the text of the file, `None` when that is not known.
    pub(crate) fn read(contents: Option<&str>) -> Self {
        let Some(text) = contents else {
            return Self {
                unclear: true,
                ..Self::default()
            };
        };
        let mut rewritten = Vec::new();
        if text.contains("rewrites") {
            rewritten.extend(
                values(text, "source").map(|source| source.map_or_else(Vec::new, fixed_segments)),
            );
            // They come from a package.
            if rewritten.is_empty() {
                rewritten.push(Vec::new());
            }
        }
        Self {
            unclear: values(text, "basePath").any(|base| base.is_some_and(|base| !base.is_empty()))
                || takes_from_a_file(text),
            before_files: text.contains("beforeFiles"),
            rewritten,
        }
    }

    /// Whether a rewrite may take a request to `path`.
    pub(crate) fn covers(&self, path: &[Segment]) -> bool {
        self.rewritten.iter().any(|source| {
            source.len() <= path.len()
                && source.iter().zip(path).all(|(fixed, segment)| {
                    !matches!(segment, Segment::Static { value } if value != fixed)
                })
        })
    }
}

/// Whether the configuration is given what another file of the project holds:
/// `const rewrites = require("./rewrites")`, `export { default } from "../next"`.
///
/// A file that checks the environment is imported by many, and one called `env`
/// is taken to hold variables only. So is `package.json`.
fn takes_from_a_file(text: &str) -> bool {
    ["from", "require", "import"].iter().any(|word| {
        text.match_indices(word).any(|(at, _)| {
            let rest = text[at + word.len()..].trim_start();
            let rest = match (*word, rest.strip_prefix('(')) {
                ("from", None) => rest,
                ("require" | "import", Some(given)) => given.trim_start(),
                _ => return false,
            };
            let Some(quote) = rest
                .chars()
                .next()
                .filter(|c| matches!(c, '"' | '\'' | '`'))
            else {
                return false;
            };
            let named = rest[1..].split(quote).next().unwrap_or_default();
            let file = named.rsplit('/').next().unwrap_or_default();
            named.starts_with('.')
                && !(file == "env" || file.starts_with("env.") || file == "package.json")
        })
    })
}

/// What `text` gives `key` in each object: the text of a string, or `None` for
/// any other value.
fn values<'t>(text: &'t str, key: &'t str) -> impl Iterator<Item = Option<&'t str>> {
    text.match_indices(key).filter_map(move |(at, _)| {
        // `resource:` and `sourceMaps:` are other keys.
        if text[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.')) {
            return None;
        }
        let rest = text[at + key.len()..].trim_start_matches(['"', '\'']);
        let rest = rest.trim_start();
        if rest.starts_with([',', '}']) {
            return Some(None);
        }
        let value = rest.strip_prefix(':')?.trim_start();
        let quote = value.chars().next()?;
        Some(if matches!(quote, '"' | '\'' | '`') {
            value[1..].split(quote).next()
        } else {
            None
        })
    })
}

/// The segments of a rewrite's `source` before the first that is a pattern.
fn fixed_segments(source: &str) -> Vec<String> {
    source
        .split('/')
        .filter(|segment| !segment.is_empty())
        .take_while(|segment| !segment.contains([':', '(', '*', '{', '$', '\\']))
        .map(ToOwned::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> Vec<Segment> {
        let segment = |value: &str| match value {
            "*" => Segment::Dynamic {
                source: "id".to_owned(),
            },
            _ => Segment::Static {
                value: value.to_owned(),
            },
        };
        text.split('/').skip(1).map(segment).collect()
    }

    #[test]
    fn a_rewrite_covers_what_begins_as_its_source_does() {
        for (config, request, covered) in [
            ("rewrites: [{ source: '/api/:path*' }]", "/api/orders", true),
            (
                "rewrites: [{ \"source\": \"/api/:path*\" }]",
                "/api/*",
                true,
            ),
            (
                "rewrites: [{ source: `/api/v2/:p*` }]",
                "/api/orders",
                false,
            ),
            ("rewrites: [{ source: '/api/v2/:p*' }]", "/api/*/x", true),
            ("rewrites: [{ source: '/api/orders/:id' }]", "/api", false),
            (
                "rewrites: [{ source: '/ingest/:p*' }]",
                "/api/orders",
                false,
            ),
            // Any of these may name the path.
            ("rewrites: [{ source, destination }]", "/api/orders", true),
            ("rewrites: [{ source: PREFIX + '/x' }]", "/api/orders", true),
            ("rewrites: acme.rewrites", "/api/orders", true),
            // Other keys, and no rewrites.
            (
                "rewrites: [{ source: '/ingest' }], sourceMaps: 1, m: { resource: /x/ }",
                "/api/orders",
                false,
            ),
            ("headers: [{ source: '/(.*)' }]", "/api/orders", false),
        ] {
            let read = NextConfig::read(Some(config));
            assert_eq!(read.covers(&path(request)), covered, "{config}: {request}");
        }
    }

    #[test]
    fn a_base_path_or_another_file_leaves_the_paths_unclear() {
        for (contents, unclear) in [
            (Some("module.exports = { basePath: '/docs' }"), true),
            (Some("module.exports = { basePath: '' }"), false),
            (Some("module.exports = { basePath: process.env.B }"), false),
            (Some("module.exports = { basePath }"), false),
            (Some("module.exports = {}"), false),
            (None, true),
            (Some("module.exports = require('../next.shared')"), true),
            (
                Some("module.exports = { ...require( \"./shared\" ) }"),
                true,
            ),
            (Some("export { default } from './config/next'"), true),
            (
                Some("const { rewrites } = await import('./rewrites')"),
                true,
            ),
            // These bring no rewrites.
            (Some("import { env } from './src/env.mjs'"), false),
            (Some("import './src/env.js'"), false),
            (Some("await import('./env')"), false),
            (Some("const { version } = require('./package.json')"), false),
            (Some("import analyze from '@next/bundle-analyzer'"), false),
            (Some("const intl = plugin('./src/i18n/request.ts')"), false),
            (Some("loader: require.resolve('./loader')"), false),
        ] {
            assert_eq!(NextConfig::read(contents).unclear, unclear, "{contents:?}");
        }
    }

    #[test]
    fn the_file_is_known_by_its_name() {
        for name in ["next.config.js", "next.config.mjs", "next.config.ts"] {
            assert!(is_next_config(name), "{name}");
        }
        for name in ["next.config.json", "next.config", "my.next.config.js"] {
            assert!(!is_next_config(name), "{name}");
        }
    }
}
