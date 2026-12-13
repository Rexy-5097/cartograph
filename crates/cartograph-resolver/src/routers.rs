//! Composing the path a route is actually served on.
//!
//! ```text
//! @pools_router.post("")                     the decorator states ""
//! pools_router = AirflowRouter(prefix="/pools")
//! public_router = AirflowRouter(prefix="/api/v2")
//! public_router.include_router(authenticated_router)
//! authenticated_router.include_router(pools_router)
//!                                            ─► POST /api/v2/pools
//! ```
//!
//! # Why a route's own path is not its path
//!
//! M07 measured 1,458 `HttpCall` edges of which twelve had a TypeScript
//! client. One reason was this: a frontend asks for `/api/v2/pools` and the
//! decorator says `""`. Comparing those two is comparing a served path against
//! a fragment.
//!
//! # What refuses
//!
//! A prefix that is not a string literal, a router included in more than one
//! parent, an inclusion cycle, and a receiver that names no router this
//! project declares. Each produces [`PrefixResolution::Unresolved`] or
//! [`PrefixResolution::Ambiguous`]. A settings default can supply a
//! candidate for review, but an unresolved mount can never create an edge.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{FileAnalysis, RouteObservation, UrlObservation};

use crate::imports::{ModuleIndex, Resolution};

/// A naming convention only. Keep every edge and never infer that an
/// unmarked file is production code.
#[must_use]
pub fn is_test_path(path: &str) -> bool {
    let mut parts = path.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or_default();
    parts.any(|p| matches!(p, "test" | "tests" | "__tests__"))
        || file.rsplit_once('.').is_some_and(|(stem, ext)| match ext {
            "py" => stem == "tests" || stem.starts_with("test_") || stem.ends_with("_test"),
            "ts" | "tsx" | "cts" | "mts" => {
                matches!(stem.rsplit_once('.'), Some((_, "spec" | "test")))
            }
            _ => false,
        })
}

#[test]
fn inventree_audit_test_names_do_not_classify_similar_application_paths() {
    for path in [
        "app/tests.py",
        "part/test_api.py",
        "feature/tests/a.ts",
        "a.spec.tsx",
        r"src\__tests__\a.ts",
    ] {
        assert!(is_test_path(path));
    }
    for path in [
        "contest/client.ts",
        "testsuite/api.py",
        "latest.py",
        "testimonials.ts",
        "api/test_results.ts",
    ] {
        assert!(!is_test_path(path));
    }
}

/// A router's composed prefix, or why there is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefixResolution {
    /// The full prefix, composed from every enclosing router.
    ///
    /// May be empty: a router with no prefix, included nowhere, composes to
    /// the empty string, which is a fact rather than a failure.
    Known {
        /// The composed prefix, e.g. `/api/v2/pools`.
        prefix: String,
        /// The routers it was composed from, outermost first, for evidence.
        chain: Vec<String>,
    },
    /// A prefix exists somewhere in the chain and could not be read.
    Unresolved {
        /// Why, for the record.
        reason: String,
    },
    /// The router is mounted in more than one place.
    Ambiguous {
        /// How many distinct parents claim it.
        parents: usize,
    },
}

impl PrefixResolution {
    /// The prefix, when it is known.
    #[must_use]
    pub fn known(&self) -> Option<&str> {
        match self {
            Self::Known { prefix, .. } => Some(prefix),
            _ => None,
        }
    }

    /// A phrase for an edge's evidence. Never contains source text.
    #[must_use]
    pub fn explain(&self) -> String {
        match self {
            Self::Known { prefix, chain } if chain.is_empty() => {
                format!("router prefix {prefix:?}")
            }
            Self::Known { prefix, chain } => {
                format!("composed prefix {prefix:?} from {}", chain.join(" → "))
            }
            Self::Unresolved { reason } => format!("prefix not composed: {reason}"),
            Self::Ambiguous { parents } => {
                format!("router is mounted in {parents} places; no single served path")
            }
        }
    }
}

/// A router, identified by the file that declares it and its name.
type RouterId = (String, String);

/// A router's own prefix, and whether one was stated but not readable.
type OwnPrefix = (Option<String>, bool);

/// Where a router is mounted: the parent, the prefix stated at the inclusion
/// site, and whether that prefix was present but not a literal.
type Mount = (RouterId, Option<String>, bool);

/// How deep an inclusion chain may go before it is treated as a cycle.
const MAX_INCLUSION_DEPTH: usize = 12;

/// Every router the project declares, and the prefix each composes to.
pub struct RouterIndex {
    prefixes: HashMap<RouterId, PrefixResolution>,
    defaults: HashMap<RouterId, PrefixResolution>,
}

impl RouterIndex {
    /// Builds the index from an analysed project.
    #[must_use]
    pub fn build(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Self {
        // Declared routers, and their own prefix.
        let mut declared: HashMap<RouterId, OwnPrefix> = HashMap::new();
        for file in files {
            for router in &file.routers {
                declared.insert(
                    (file.path.clone(), router.name.clone()),
                    (router.prefix.clone(), router.prefix_unresolved),
                );
            }
        }

        let mut defaults = HashMap::new();
        // Who includes whom. A name at an inclusion site is resolved through
        // that file's imports, so `authenticated_router.include_router(
        // assets_router)` finds the assets_router declared in another module.
        let mut parents: HashMap<RouterId, Vec<Mount>> = HashMap::new();
        for file in files {
            for inclusion in &file.router_inclusions {
                let (Some(child), Some(parent)) = (
                    resolve_router(modules, file, &inclusion.child, &declared),
                    resolve_router(modules, file, &inclusion.parent, &declared),
                ) else {
                    continue; // a router this project does not declare
                };
                // A test app mounting a production router is not evidence
                // about its deployed path. Do not mix these two contexts.
                if is_test_path(&file.path) && !is_test_path(&child.0) {
                    continue;
                }
                if let Some(default) = inclusion
                    .prefix_attribute
                    .as_ref()
                    .and_then(|(name, field)| setting_default(modules, file, name, field))
                {
                    defaults.insert(child.clone(), default);
                }
                parents.entry(child).or_default().push((
                    parent,
                    inclusion.prefix.clone(),
                    inclusion.prefix_unresolved,
                ));
            }
        }

        let mut prefixes = HashMap::new();
        for id in declared.keys() {
            let mut seen = HashSet::new();
            let resolution = compose(id, &declared, &parents, &mut seen, 0);
            prefixes.insert(id.clone(), resolution);
        }
        // Recompose in a separate pass. Defaults can only provide review
        // candidates, never an eligible route or an accepted graph edge.
        let mut conditional = HashMap::new();
        if !defaults.is_empty() {
            for (id, default) in defaults {
                if let Some([(_, prefix, unresolved)]) = parents.get_mut(&id).map(Vec::as_mut_slice)
                {
                    *prefix = Some(default);
                    *unresolved = false;
                }
            }
            for (id, known) in &prefixes {
                if known.known().is_none() {
                    let candidate = compose(id, &declared, &parents, &mut HashSet::new(), 0);
                    if candidate.known().is_some() {
                        conditional.insert(id.clone(), candidate);
                    }
                }
            }
        }
        Self {
            prefixes,
            defaults: conditional,
        }
    }

    /// The composed prefix for a route's receiver, declared in `file`.
    #[must_use]
    pub fn prefix_for(&self, file: &str, receiver: &str) -> Option<&PrefixResolution> {
        self.prefixes.get(&(file.to_owned(), receiver.to_owned()))
    }

    /// Prefix using a declared settings default, for refused candidates only.
    #[must_use]
    pub fn conditional_prefix(&self, file: &str, receiver: &str) -> Option<&PrefixResolution> {
        self.defaults.get(&(file.to_owned(), receiver.to_owned()))
    }

    /// How many routers were indexed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.prefixes.len()
    }

    /// Whether the project declares any router.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.prefixes.is_empty()
    }
}

// Read only a literal path on the exact settings class constructed without
// overrides. No environment lookup and no execution of project code.
fn setting_default(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    binding: &str,
    field: &str,
) -> Option<String> {
    use cartograph_parser::model::{Callee, StringFact, SymbolKind};
    let (owner, name) = match modules.resolve_python(file, binding) {
        Resolution::Declared { file, name, .. } => (modules.file(&file)?, name),
        Resolution::Local { .. } => (file, binding.to_owned()),
        _ => return None,
    };
    let mut bindings = owner
        .symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none());
    let init = bindings.next()?.value_span?;
    if bindings.next().is_some() {
        return None;
    }
    let call = owner
        .calls
        .iter()
        .find(|c| c.span == init && c.argument_count == 0)?;
    let Callee::Identifier { name: class } = &call.callee else {
        return None;
    };
    let mut classes = owner
        .symbols
        .iter()
        .filter(|s| s.name == *class && s.enclosing.is_none());
    let settings = classes.next()?;
    if classes.next().is_some()
        || settings.kind != SymbolKind::Class
        || !settings.bases.iter().any(|base| base == "BaseSettings")
    {
        return None;
    }
    let mut fields = owner
        .symbols
        .iter()
        .filter(|s| s.name == field && s.enclosing.as_ref() == Some(class));
    let span = fields.next()?.value_span?;
    if fields.next().is_some() {
        return None;
    }
    owner.strings.iter().find_map(|fact| match fact {
        StringFact::Literal { value, span: at }
            if *at == span
                && value.starts_with('/')
                && !value.starts_with("//")
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/_-".contains(c)) =>
        {
            Some(value.clone())
        }
        _ => None,
    })
}

/// Resolves a router name used in `file` to the router it refers to.
///
/// An imported router is looked up in its own module by the name that module
/// declares it under, not the name it was imported as. With `from
/// polar.customer.endpoints import router as customer_router`, the module
/// declares `router`; asking it for `customer_router` found nothing, and the
/// inclusion — and every prefix composed through it — was silently dropped.
fn resolve_router(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    name: &str,
    declared: &HashMap<RouterId, OwnPrefix>,
) -> Option<RouterId> {
    // from app.api.routes import users as accounts
    // api_router.include_router(accounts.router)
    if let Some((binding, attribute)) = name.split_once('.') {
        if attribute.contains('.') || file.symbols.iter().any(|s| s.name == binding) {
            return None;
        }
        let mut imports = file
            .imports
            .iter()
            .flat_map(|i| i.named.iter().map(move |n| (i, n)))
            .filter(|(_, n)| n.local.as_deref().unwrap_or(&n.imported) == binding);
        let (import, named) = imports.next()?;
        if imports.next().is_some() {
            return None;
        }
        let join = if import.specifier.ends_with('.') {
            ""
        } else {
            "."
        };
        let module = format!("{}{join}{}", import.specifier, named.imported);
        let path = modules.resolve_python_module(&module, &file.path)?;
        let id = (path, attribute.to_owned());
        return declared.contains_key(&id).then_some(id);
    }
    let here = (file.path.clone(), name.to_owned());
    if declared.contains_key(&here) {
        return Some(here);
    }
    match modules.resolve_python(file, name) {
        Resolution::Declared {
            file: at,
            name: declared_as,
            ..
        } => {
            let there = (at, declared_as);
            declared.contains_key(&there).then_some(there)
        }
        _ => None,
    }
}

/// Walks a router's inclusion chain outward, accumulating prefixes.
fn compose(
    id: &RouterId,
    declared: &HashMap<RouterId, OwnPrefix>,
    parents: &HashMap<RouterId, Vec<Mount>>,
    seen: &mut HashSet<RouterId>,
    depth: usize,
) -> PrefixResolution {
    if depth > MAX_INCLUSION_DEPTH || !seen.insert(id.clone()) {
        return PrefixResolution::Unresolved {
            reason: "inclusion chain cycles or is deeper than this analysis follows".to_owned(),
        };
    }

    let Some((own_prefix, own_unresolved)) = declared.get(id) else {
        return PrefixResolution::Unresolved {
            reason: "not a router this project declares".to_owned(),
        };
    };
    if *own_unresolved {
        return PrefixResolution::Unresolved {
            reason: format!("`{}` has a prefix that is not a string literal", id.1),
        };
    }

    let own = own_prefix.clone().unwrap_or_default();
    let mounts = parents.get(id).map(Vec::as_slice).unwrap_or_default();

    match mounts.len() {
        // A root router: its own prefix is the whole prefix.
        0 => PrefixResolution::Known {
            prefix: own,
            chain: vec![id.1.clone()],
        },
        1 => {
            let (parent, at_inclusion, inclusion_unresolved) = &mounts[0];
            if *inclusion_unresolved {
                return PrefixResolution::Unresolved {
                    reason: format!(
                        "`{}` is included with a prefix that is not a string literal",
                        id.1
                    ),
                };
            }
            match compose(parent, declared, parents, seen, depth + 1) {
                PrefixResolution::Known {
                    prefix: outer,
                    mut chain,
                } => {
                    chain.push(id.1.clone());
                    let mut composed = outer;
                    composed.push_str(at_inclusion.as_deref().unwrap_or(""));
                    composed.push_str(&own);
                    PrefixResolution::Known {
                        prefix: composed,
                        chain,
                    }
                }
                other => other,
            }
        }
        // Mounted twice under different parents: the same decorator serves two
        // paths, and choosing one would invent an endpoint.
        n => PrefixResolution::Ambiguous { parents: n },
    }
}

/// Restates a route with its composed prefix applied.
///
/// Returns `None` when there is nothing to apply — no receiver, no router, an
/// unresolved or ambiguous prefix, an empty prefix, or a path this analysis
/// cannot rebuild. In every one of those the caller keeps the original
/// observation, so composition can only ever make a path more complete.
#[must_use]
pub fn with_composed_prefix(
    route: &RouteObservation,
    resolution: &PrefixResolution,
) -> Option<RouteObservation> {
    let prefix = resolution.known()?;
    if prefix.is_empty() {
        return None;
    }
    let composed = match &route.path {
        UrlObservation::Literal { value } => UrlObservation::Literal {
            value: join_paths(prefix, value),
        },
        // A templated path keeps its parts; only the leading text moves.
        UrlObservation::Template { parts } => {
            let mut parts = parts.clone();
            match parts.first_mut() {
                Some(cartograph_parser::model::TemplatePart::Text { value }) => {
                    *value = join_paths(prefix, value);
                }
                _ => parts.insert(
                    0,
                    cartograph_parser::model::TemplatePart::Text {
                        value: prefix.to_owned(),
                    },
                ),
            }
            UrlObservation::Template { parts }
        }
        // A dynamic path is unknown; prefixing an unknown yields an unknown.
        UrlObservation::Dynamic { .. } => return None,
    };
    Some(RouteObservation {
        path: composed,
        ..route.clone()
    })
}

/// Joins a prefix and a route path without inventing or losing a separator.
fn join_paths(prefix: &str, path: &str) -> String {
    let left = prefix.strip_suffix('/').unwrap_or(prefix);
    if path.is_empty() || path == "/" {
        // `@router.post("")` under prefix `/pools` serves `/pools`, and
        // `@router.get("/")` serves `/pools/`. The trailing slash is a
        // distinction M03 preserves, so it is preserved here too.
        return if path == "/" {
            format!("{left}/")
        } else {
            left.to_owned()
        };
    }
    if path.starts_with('/') {
        format!("{left}{path}")
    } else {
        format!("{left}/{path}")
    }
}
