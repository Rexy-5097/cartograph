//! Requests that the front end answers itself (#325).
//!
//! `fetch("/api/orders")` in a page of a Next.js application goes to that
//! application's server first. With an `app/api/orders/route.ts` it is answered
//! there, and a Python route that has the same path is not reached by it, so
//! the two are not linked.
//!
//! Only the place of a route file is read, and never what it exports: Next.js
//! answers a method the file does not export with 405, and passes it on to
//! nobody. A file that itself sends the request on to Python does it with a
//! request of its own, which is judged on its own.
//!
//! # What is no evidence
//!
//! - A **catch-all** file, `app/api/[...path]/route.ts`, is how an application
//!   passes every request on to another server.
//! - A **`[param]`** where the Python route has a fixed segment says as little:
//!   `app/api/[resource]/route.ts` may be the same.
//! - A file with a `[param]` is asked only after the **rewrites** of
//!   `next.config.*`, and one without only after those in `beforeFiles`.
//! - A **generated client** is given its server's address apart from the path,
//!   `request(OpenAPI, { url })`, and may send past the application.

use std::collections::BTreeMap;

use cartograph_parser::model::SourceLanguage;

use crate::canonical::{CanonicalRoute, NormalizationNote, Segment};
use crate::imports::{ModuleIndex, is_python};
use crate::matching::{MatchResult, MatchStatus, UnsupportedReason};
use crate::packages::relative_to;

/// The route files of the project's Next.js applications.
pub struct FrontEndRoutes<'m> {
    modules: &'m ModuleIndex<'m>,
    /// By the directory of the application, those without a `[param]` first,
    /// as Next.js tries them.
    apps: BTreeMap<&'m str, Vec<RouteFile<'m>>>,
}

/// A route file, and the path that its place gives it.
struct RouteFile<'m> {
    path: &'m str,
    /// `None` for a `[param]`.
    segments: Vec<Option<&'m str>>,
}

impl RouteFile<'_> {
    fn has_param(&self) -> bool {
        self.segments.contains(&None)
    }

    /// Whether the file gets a request to `request`, which fits the Python
    /// route `route`.
    fn serves(&self, request: &[Segment], route: &[Segment]) -> bool {
        self.segments.len() == request.len()
            && self.segments.iter().enumerate().all(|(at, own)| match own {
                Some(fixed) => {
                    matches!(&request[at], Segment::Static { value } if value == fixed)
                }
                None => !route.get(at).is_some_and(Segment::is_static),
            })
    }
}

/// What a file of a Next.js application is, by its place in it.
#[derive(Debug, PartialEq)]
enum Placed<'p> {
    /// No route file.
    NotOne,
    /// One that serves no path, or that may pass on what it gets.
    Unclear,
    /// One that serves this path; `None` for a `[param]`.
    At(Vec<Option<&'p str>>),
}

impl<'m> FrontEndRoutes<'m> {
    /// Finds the route files among the files of `modules`.
    #[must_use]
    pub fn build(modules: &'m ModuleIndex<'m>) -> Self {
        let scripts = modules
            .files()
            .filter(|file| !is_python(file))
            .map(|file| file.path.as_str())
            .chain(modules.javascript_files())
            // The configuration is read only for a project that may need it.
            .filter(|path| may_be_placed(path));
        let mut apps: BTreeMap<&str, Vec<RouteFile>> = BTreeMap::new();
        for path in scripts {
            let Some(app) = modules.config().next_app(path) else {
                continue;
            };
            if let Placed::At(segments) = placed(relative_to(path, app).unwrap_or(path)) {
                apps.entry(app)
                    .or_default()
                    .push(RouteFile { path, segments });
            }
        }
        for files in apps.values_mut() {
            files.sort_by_key(|file| (file.has_param(), file.path));
        }
        Self { modules, apps }
    }

    /// `result`, refused when the front end answers the request itself.
    ///
    /// It is asked only about a result that would give an edge, and can only
    /// take that edge away. The candidates are kept as the evidence.
    #[must_use]
    pub fn refuse(&self, mut result: MatchResult) -> MatchResult {
        if let Some(path) = self.served_by(&result).map(ToOwned::to_owned) {
            result.status = MatchStatus::Unsupported;
            result.unsupported_reason = Some(UnsupportedReason::ServedByFrontEnd);
            let notes = &mut result.client.notes;
            notes.push(NormalizationNote::ServedByFrontEnd(path));
        }
        result
    }

    /// The route file that answers a request joined to a Python route.
    fn served_by(&self, result: &MatchResult) -> Option<&'m str> {
        let route = &result.accepted()?.route.path.segments;
        let client = &result.client;
        let from = client.provenance.file.as_str();
        if self.apps.is_empty()
            || client.provenance.language == SourceLanguage::Python
            || client.path.authority.is_some()
        {
            return None;
        }
        let app = self.modules.config().next_app(from)?;
        let files = self.apps.get(app)?;
        // There is no page in a route file: what it sends does not come back
        // to its own application.
        if placed(relative_to(from, app)?) != Placed::NotOne {
            return None;
        }
        let request = &client.path.segments;
        let file = files.iter().find(|file| file.serves(request, route))?;
        if self.is_given_settings(client) {
            return None;
        }
        let config = self.modules.config().next_config(app);
        let rewritten = config.is_some_and(|config| {
            config.unclear || ((config.before_files || file.has_param()) && config.covers(request))
        });
        (!rewritten).then_some(file.path)
    }

    /// Whether the request is described after something else that its sender is
    /// given, as generated clients do: in `request(OpenAPI, { url })` the first
    /// holds the server's address, which may be Python's.
    fn is_given_settings(&self, client: &CanonicalRoute) -> bool {
        let from = self.modules.file(&client.provenance.file);
        from.is_some_and(|file| {
            let described = &file.handed_on.described_second;
            described.contains(&client.provenance.span)
        })
    }
}

/// Whether [`placed`] may give this path anything but [`Placed::NotOne`],
/// whatever directory the application is in.
fn may_be_placed(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with("route.") || path.contains("pages/api/")
}

/// What the file at `path`, relative to its application, is.
///
/// [Route handlers](https://nextjs.org/docs/app/api-reference/file-conventions/route)
/// and [API routes](https://nextjs.org/docs/pages/building-your-application/routing/api-routes).
fn placed(path: &str) -> Placed<'_> {
    let path = path.strip_prefix("src/").unwrap_or(path);
    let Some((stem, "ts" | "tsx" | "js" | "jsx")) = path.rsplit_once('.') else {
        return Placed::NotOne;
    };
    let mut segments = Vec::new();
    if let Some(below) = stem.strip_prefix("app/") {
        let Some(directories) = below.strip_suffix("route") else {
            return Placed::NotOne;
        };
        if !(directories.is_empty() || directories.ends_with('/')) {
            return Placed::NotOne;
        }
        for name in directories.split('/').filter(|name| !name.is_empty()) {
            // `(group)` and `@slot` are not in the URL.
            if name.starts_with('@') || (name.starts_with('(') && name.ends_with(')')) {
                continue;
            }
            // A private directory, and one that intercepts another's path.
            if name.starts_with(['_', '(']) {
                return Placed::Unclear;
            }
            segments.push(name);
        }
    } else if let Some(below) = stem
        .strip_prefix("pages/")
        .filter(|p| p.starts_with("api/"))
    {
        segments.extend(below.split('/'));
        if segments.last() == Some(&"index") {
            segments.pop();
        }
    } else {
        return Placed::NotOne;
    }
    // `[...path]` and `[[...path]]`.
    if segments
        .iter()
        .any(|name| name.starts_with("[...") || name.starts_with("[["))
    {
        return Placed::Unclear;
    }
    let param = |name: &&str| name.starts_with('[') && name.ends_with(']');
    Placed::At(
        segments
            .into_iter()
            .map(|name| (!param(&name)).then_some(name))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_of_a_route_file_is_its_place() {
        for (path, served) in [
            ("app/api/orders/route.ts", "api orders"),
            ("src/app/api/orders/route.js", "api orders"),
            ("app/route.ts", ""),
            ("app/(shop)/api/@modal/orders/route.tsx", "api orders"),
            ("app/api/orders/[id]/route.ts", "api orders *"),
            ("pages/api/orders.ts", "api orders"),
            ("pages/api/orders/index.js", "api orders"),
            ("src/pages/api/orders/[id].ts", "api orders *"),
            ("pages/api/_old/(x).ts", "api _old (x)"),
        ] {
            let Placed::At(segments) = placed(path) else {
                panic!("{path} serves a path");
            };
            let segments: Vec<_> = segments.iter().map(|s| s.unwrap_or("*")).collect();
            assert_eq!(segments.join(" "), served, "{path}");
        }
        for path in [
            "app/api/[...path]/route.ts",
            "app/api/[[...route]]/route.ts",
            "pages/api/[...path].ts",
            "app/_lib/orders/route.ts",
            "app/(.)api/orders/route.ts",
        ] {
            assert_eq!(placed(path), Placed::Unclear, "{path}");
        }
        for path in [
            "app/api/orders/page.tsx",
            "app/api/orders/subroute.ts",
            "app/api/orders/route.test.ts",
            "app/api/orders/route.css",
            "pages/orders.tsx",
            "lib/app/api/orders/route.ts",
        ] {
            assert_eq!(placed(path), Placed::NotOne, "{path}");
        }
    }

    /// Every file that serves a path passes the test that comes before reading
    /// the configuration.
    #[test]
    fn no_route_file_is_passed_over() {
        for path in ["web/app/api/orders/route.ts", "route.js", "pages/api/a.ts"] {
            assert!(may_be_placed(path), "{path}");
        }
        assert!(!may_be_placed("web/app/api/orders/page.tsx"));
    }
}
