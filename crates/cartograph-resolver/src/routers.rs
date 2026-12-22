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
//!
//! An `include_router` this analysis cannot fully identify is never dropped
//! (issue #189). Dropping it left the child looking like a root router, so
//! its routes were matched, with a strong edge, at a path the application
//! does not serve. An unidentified parent makes the child's prefix
//! unresolved; an unidentified child makes every router the project never
//! visibly mounts unresolved, because any one of them may be it.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{FileAnalysis, RouteObservation, RouterInclusion, UrlObservation};

use crate::imports::{AmbiguousName, ModuleIndex, PythonModule, Resolution};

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

/// The mounts each router may have, through an import that matches several
/// files.
type PossibleMounts = HashMap<RouterId, Vec<PossibleMount>>;

/// Whether an inclusion adds a prefix of its own, or one it does not state as
/// a literal, and the parent, when that is identified.
type PossibleMount = (Option<RouterId>, bool);

fn possible_mount(parent: Option<RouterId>, inclusion: &RouterInclusion) -> PossibleMount {
    let bare = inclusion.prefix.as_deref().unwrap_or("").is_empty();
    (parent, inclusion.prefix_unresolved || !bare)
}

/// How deep an inclusion chain may go before it is treated as a cycle.
const MAX_INCLUSION_DEPTH: usize = 12;

/// What [`compose`] reads: the routers and every mount recorded between them.
struct Mounts {
    declared: HashMap<RouterId, OwnPrefix>,
    parents: HashMap<RouterId, Vec<Mount>>,
    /// Inclusions of a router under a parent this analysis cannot identify,
    /// counted per router.
    unknown_parents: HashMap<RouterId, usize>,
    /// The `FastAPI` applications. An application is never the child of an
    /// `include_router`, so it is not suspected of being an unidentified one.
    applications: HashSet<RouterId>,
    /// Inclusions whose child's import matches more than one project file, by
    /// each router it may be, with the parent when that is known.
    possible: PossibleMounts,
    /// Whether some `include_router` names a child this analysis cannot
    /// identify, which may be any router not visibly mounted.
    unidentified_child: bool,
}

/// Every router the project declares, and the prefix each composes to.
pub struct RouterIndex {
    prefixes: HashMap<RouterId, PrefixResolution>,
    defaults: HashMap<RouterId, PrefixResolution>,
    /// A decorator's receiver that names a router declared elsewhere, by the
    /// file the decorator is in and the name it uses, mapped to the router
    /// (issue #201).
    receivers: HashMap<RouterId, RouterId>,
}

impl RouterIndex {
    /// Builds the index from an analysed project.
    #[must_use]
    pub fn build(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Self {
        let declared = declared_routers(files);
        let mut defaults = HashMap::new();
        // Who includes whom. A name at an inclusion site is resolved through
        // that file's imports, so `authenticated_router.include_router(
        // assets_router)` finds the assets_router declared in another module.
        let mut parents: HashMap<RouterId, Vec<Mount>> = HashMap::new();
        let mut unknown_parents: HashMap<RouterId, usize> = HashMap::new();
        // Included, but not built by a constructor recognised as a router.
        let mut unrecognised: HashSet<RouterId> = HashSet::new();
        let mut possible = PossibleMounts::new();
        let mut unidentified_child = false;
        for file in files {
            for inclusion in &file.router_inclusions {
                let child = locate(modules, file, &inclusion.child);
                // A test app mounting a production router is not evidence
                // about its deployed path. Do not mix these two contexts.
                let test_child = matches!(&child, Located::At(id) if is_test_path(&id.0));
                if is_test_path(&file.path) && !test_child {
                    continue;
                }
                let child = match child {
                    Located::At(id) if declared.contains_key(&id) => id,
                    Located::At(id) => {
                        unrecognised.insert(id);
                        continue;
                    }
                    // A router from a package this project does not contain
                    // serves no route this analysis observes.
                    Located::External => continue,
                    // One of these is mounted here, and which is not known.
                    Located::Ambiguous(child) => {
                        unidentified_child |= !child.complete;
                        let parent = resolve_router(modules, file, &inclusion.parent, &declared);
                        for id in child.declarations {
                            if declared.contains_key(&id) {
                                let mount = possible_mount(parent.clone(), inclusion);
                                possible.entry(id).or_default().push(mount);
                            } else {
                                unrecognised.insert(id);
                            }
                        }
                        continue;
                    }
                    Located::Unknown => {
                        unidentified_child = true;
                        continue;
                    }
                };
                let Some(parent) = resolve_router(modules, file, &inclusion.parent, &declared)
                else {
                    *unknown_parents.entry(child).or_default() += 1;
                    continue;
                };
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

        let mut mounts = Mounts {
            declared,
            parents,
            unknown_parents,
            applications: applications(files),
            possible,
            unidentified_child,
        };
        let mut prefixes = HashMap::new();
        for id in mounts.declared.keys() {
            let mut seen = HashSet::new();
            let resolution = compose(id, &mounts, &mut seen, 0);
            prefixes.insert(id.clone(), resolution);
        }
        // Mounted somewhere, so its routes are not served at their own paths,
        // and its prefix is unknown because nothing declares one.
        for id in unrecognised {
            let reason = format!("`{}` is included but not built as a router", id.1);
            prefixes.insert(id, PrefixResolution::Unresolved { reason });
        }
        // Recompose in a separate pass. Defaults can only provide review
        // candidates, never an eligible route or an accepted graph edge.
        let mut conditional = HashMap::new();
        if !defaults.is_empty() {
            for (id, default) in defaults {
                if let Some([(_, prefix, unresolved)]) =
                    mounts.parents.get_mut(&id).map(Vec::as_mut_slice)
                {
                    *prefix = Some(default);
                    *unresolved = false;
                }
            }
            for (id, known) in &prefixes {
                if known.known().is_none() && mounts.declared.contains_key(id) {
                    let candidate = compose(id, &mounts, &mut HashSet::new(), 0);
                    if candidate.known().is_some() {
                        conditional.insert(id.clone(), candidate);
                    }
                }
            }
        }

        Self {
            receivers: imported_receivers(files, modules, &mut prefixes),
            prefixes,
            defaults: conditional,
        }
    }

    /// The router a route's receiver in `file` names, by its declaration.
    fn router_for(&self, file: &str, receiver: &str) -> RouterId {
        let here = (file.to_owned(), receiver.to_owned());
        self.receivers.get(&here).cloned().unwrap_or(here)
    }

    /// The composed prefix for a route's receiver, used in `file`.
    ///
    /// The receiver may be declared in `file` or imported into it.
    #[must_use]
    pub fn prefix_for(&self, file: &str, receiver: &str) -> Option<&PrefixResolution> {
        self.prefixes.get(&self.router_for(file, receiver))
    }

    /// Prefix using a declared settings default, for refused candidates only.
    #[must_use]
    pub fn conditional_prefix(&self, file: &str, receiver: &str) -> Option<&PrefixResolution> {
        self.defaults.get(&self.router_for(file, receiver))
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

/// The routers the project declares, and their own prefix.
fn declared_routers(files: &[FileAnalysis]) -> HashMap<RouterId, OwnPrefix> {
    files
        .iter()
        .flat_map(|file| {
            file.routers.iter().map(|router| {
                (
                    (file.path.clone(), router.name.clone()),
                    (router.prefix.clone(), router.prefix_unresolved),
                )
            })
        })
        .collect()
}

/// The `FastAPI` applications the project declares.
fn applications(files: &[FileAnalysis]) -> HashSet<RouterId> {
    files
        .iter()
        .flat_map(|file| {
            file.routers
                .iter()
                .filter(|r| r.constructor == "FastAPI")
                .map(|r| (file.path.clone(), r.name.clone()))
        })
        .collect()
}

/// Decorators on a router imported from another module (issue #201).
///
/// `from server.api.base import router`, then `@router.get(...)`: the route is
/// the imported router's, and gets its mounts. Only a name that resolves to a
/// router with a recorded prefix is mapped; any other receiver keeps the
/// behaviour it had, which for a Flask application imported into a views
/// module is its own path. A receiver whose import matches several files is
/// refused when one of them declares a router served under a prefix.
fn imported_receivers(
    files: &[FileAnalysis],
    modules: &ModuleIndex<'_>,
    prefixes: &mut HashMap<RouterId, PrefixResolution>,
) -> HashMap<RouterId, RouterId> {
    let mut receivers = HashMap::new();
    for file in files.iter().filter(|f| crate::imports::is_python(f)) {
        for receiver in file.routes.iter().filter_map(|r| r.receiver.as_ref()) {
            let here = (file.path.clone(), receiver.clone());
            if prefixes.contains_key(&here) || receivers.contains_key(&here) {
                continue;
            }
            match locate(modules, file, receiver) {
                Located::At(id) if id != here && prefixes.contains_key(&id) => {
                    receivers.insert(here, id);
                }
                Located::Ambiguous(router)
                    if router.declarations.iter().any(|id| {
                        prefixes
                            .get(id)
                            .is_some_and(|prefix| prefix.known() != Some(""))
                    }) =>
                {
                    let reason = format!(
                        "the import of `{receiver}` matches more than one file in this project"
                    );
                    prefixes.insert(here, PrefixResolution::Unresolved { reason });
                }
                _ => {}
            }
        }
    }
    receivers
}

/// Resolves a router name used in `file` to the declared router it refers to.
fn resolve_router(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    name: &str,
    declared: &HashMap<RouterId, OwnPrefix>,
) -> Option<RouterId> {
    match locate(modules, file, name) {
        Located::At(id) if declared.contains_key(&id) => Some(id),
        _ => None,
    }
}

/// What a name at an inclusion site or on a decorator refers to.
enum Located {
    /// A module-level binding in a project file, named as that file names it.
    /// It may or may not be a declared router.
    At(RouterId),
    /// A name imported from a module this project does not contain.
    External,
    /// One of several project declarations, because an import on the way
    /// matches more than one file.
    Ambiguous(AmbiguousName),
    /// Nothing this analysis can follow: a loop variable, a function-local
    /// name, an attribute of an object, two imports of one name.
    Unknown,
}

/// Finds the binding a router name used in `file` refers to.
///
/// An imported router is looked up in its own module by the name that module
/// declares it under, not the name it was imported as. With `from
/// polar.customer.endpoints import router as customer_router`, the module
/// declares `router`; asking it for `customer_router` found nothing, and the
/// inclusion — and every prefix composed through it — was silently dropped.
fn locate(modules: &ModuleIndex<'_>, file: &FileAnalysis, name: &str) -> Located {
    if !file.routers.iter().any(|r| r.name == name)
        && let Some(found) = modules.ambiguous_python(file, name)
    {
        return Located::Ambiguous(found);
    }
    if let Some((qualifier, attribute)) = name.rsplit_once('.') {
        return locate_attribute(modules, file, qualifier, attribute);
    }
    let here = (file.path.clone(), name.to_owned());
    // The parser declares a router wherever it is built, a factory function
    // included, and a function-local name is no symbol the import index sees.
    if file.routers.iter().any(|r| r.name == name) {
        return Located::At(here);
    }
    // The import that binds the name, when it is the only one. Its module not
    // being in the project means the name is someone else's.
    let mut imports = file
        .imports
        .iter()
        .filter(|i| {
            i.named
                .iter()
                .any(|n| n.local.as_deref().unwrap_or(&n.imported) == name)
        })
        .map(|i| modules.resolve_python_module(&i.specifier, &file.path));
    let imported = imports.next();
    if imports.next().is_none() && matches!(imported, Some(None)) {
        return Located::External;
    }
    match modules.resolve_python(file, name) {
        Resolution::Local { .. } => Located::At(here),
        Resolution::Declared {
            file: at,
            name: declared_as,
            ..
        } => Located::At((at, declared_as)),
        _ => Located::Unknown,
    }
}

/// `module.router`, where `module` is bound by an import of a module.
///
/// ```text
/// from app.api.routes import users as accounts     accounts.router
/// import app.routes.items as items_mod             items_mod.router
/// import app.routes.items                          app.routes.items.router
/// ```
fn locate_attribute(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    qualifier: &str,
    attribute: &str,
) -> Located {
    let binding = qualifier.split('.').next().unwrap_or(qualifier);
    // An attribute of an object, not of a module.
    if file.symbols.iter().any(|s| s.name == binding) {
        return Located::Unknown;
    }
    let mut modules_named = Vec::new();
    for import in &file.imports {
        // `from package import module as alias`, which binds one name.
        for named in &import.named {
            if named.local.as_deref().unwrap_or(&named.imported) == qualifier {
                let join = if import.specifier.ends_with('.') {
                    ""
                } else {
                    "."
                };
                modules_named.push((
                    format!("{}{join}{}", import.specifier, named.imported),
                    Some(import.specifier.as_str()),
                ));
            }
        }
        // `import a.b.c as alias` binds the alias; `import a.b.c` binds `a`
        // and is named in full.
        if import.named.is_empty() && import.namespace_name.as_deref() != Some("*") {
            let bound = import
                .namespace_name
                .as_deref()
                .unwrap_or(&import.specifier);
            if bound == qualifier {
                modules_named.push((import.specifier.clone(), None));
            }
        }
    }
    let [(module, package)] = modules_named.as_slice() else {
        // Bound by nothing, or by two imports: which one is meant is not known.
        return Located::Unknown;
    };
    if let Some(path) = modules.resolve_python_module(module, &file.path) {
        return Located::At((path, attribute.to_owned()));
    }
    // `from package import name` where `name` is not a module: an object
    // inside a project module, whose attribute this analysis does not follow.
    let in_project =
        |module: &str| modules.python_module(module, &file.path) != PythonModule::Outside;
    let in_project = package.map_or_else(
        || module.split('.').next().is_some_and(in_project),
        in_project,
    );
    if in_project {
        Located::Unknown
    } else {
        Located::External
    }
}

/// Whether an inclusion that only may mean `id` would serve it anywhere but at
/// its own prefix.
fn possibly_moved(id: &RouterId, graph: &Mounts, seen: &HashSet<RouterId>, depth: usize) -> bool {
    graph.possible.get(id).is_some_and(|mounts| {
        mounts.iter().any(|(parent, prefixed)| {
            let at_root = |parent: &RouterId| {
                compose(parent, graph, &mut seen.clone(), depth + 1).known() == Some("")
            };
            *prefixed || !parent.as_ref().is_some_and(at_root)
        })
    })
}

/// Walks a router's inclusion chain outward, accumulating prefixes.
fn compose(
    id: &RouterId,
    graph: &Mounts,
    seen: &mut HashSet<RouterId>,
    depth: usize,
) -> PrefixResolution {
    if depth > MAX_INCLUSION_DEPTH || !seen.insert(id.clone()) {
        return PrefixResolution::Unresolved {
            reason: "inclusion chain cycles or is deeper than this analysis follows".to_owned(),
        };
    }

    let Some((own_prefix, own_unresolved)) = graph.declared.get(id) else {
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
    let mounts = graph.parents.get(id).map(Vec::as_slice).unwrap_or_default();
    let unknown_parents = graph.unknown_parents.get(id).copied().unwrap_or(0);

    match mounts.len() + unknown_parents {
        // Possibly the router an unidentified `include_router` mounts.
        0 if graph.unidentified_child && !graph.applications.contains(id) => {
            PrefixResolution::Unresolved {
                reason: format!(
                    "`{}` is mounted nowhere this analysis can see, and the project \
                     includes a router it cannot identify",
                    id.1
                ),
            }
        }
        // Mounted by an import that matches this file among others. Where
        // that adds nothing to the path, being mounted and not being mounted
        // are the same; anywhere else the path is unknown.
        0 if possibly_moved(id, graph, seen, depth) => PrefixResolution::Unresolved {
            reason: format!(
                "`{}` may be mounted by an import that matches more than one file \
                 in this project",
                id.1
            ),
        },
        // A root router: its own prefix is the whole prefix.
        0 => PrefixResolution::Known {
            prefix: own,
            chain: vec![id.1.clone()],
        },
        1 if unknown_parents == 1 => PrefixResolution::Unresolved {
            reason: format!(
                "`{}` is included by a parent this analysis cannot identify",
                id.1
            ),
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
            match compose(parent, graph, seen, depth + 1) {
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
