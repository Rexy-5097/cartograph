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
//!
//! # Which router a name means
//!
//! A name is read where it is used. Two functions may each build a router
//! called `r`, and a package may hand on, under any name, a router one of its
//! submodules declares. [`Names`] follows both to the declaration (issues
//! #250 and #251). A router built in a function is served only where that
//! function's code, or its caller, mounts it, so with no mount in sight it is
//! unresolved rather than taken for a root router.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    Callee, FileAnalysis, RouteObservation, RouterBindingSource, RouterValue, Span, Symbol,
    SymbolKind, UrlObservation,
};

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

/// A router, identified by where it is declared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RouterId {
    /// The file that declares it.
    file: String,
    /// The name it is declared under; `self.router` for an instance's.
    name: String,
    /// The function it is local to, or the class whose instances hold it.
    /// `None` at module scope.
    scope: Option<Span>,
}

impl RouterId {
    fn module(file: &str, name: &str) -> Self {
        Self {
            file: file.to_owned(),
            name: name.to_owned(),
            scope: None,
        }
    }
}

/// What a router's declaration says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Declared {
    /// The router's own prefix.
    prefix: Option<String>,
    /// Why that prefix is not known, when one may exist and was not read.
    unreadable: Option<&'static str>,
    /// Whether this is a `FastAPI` application. An application is never the
    /// child of an `include_router`, so it is not suspected of being an
    /// unidentified one, and it is a root wherever it is built.
    application: bool,
}

/// Where a router is mounted: the parent, the prefix stated at the inclusion
/// site, and whether that prefix was present but not a literal.
type Mount = (RouterId, Option<String>, bool);

/// How deep an inclusion chain may go before it is treated as a cycle.
const MAX_INCLUSION_DEPTH: usize = 12;

/// What [`compose`] reads: the routers and every mount recorded between them.
struct Mounts {
    declared: HashMap<RouterId, Declared>,
    parents: HashMap<RouterId, Vec<Mount>>,
    /// Inclusions of a router under a parent this analysis cannot identify,
    /// counted per router.
    unknown_parents: HashMap<RouterId, usize>,
    /// Whether some `include_router` names a child this analysis cannot
    /// identify, which may be any router not visibly mounted.
    unidentified_child: bool,
}

/// Every router the project declares, and the prefix each composes to.
pub struct RouterIndex {
    prefixes: HashMap<RouterId, PrefixResolution>,
    defaults: HashMap<RouterId, PrefixResolution>,
    /// The router each route is registered on, by the route's file and span:
    /// one name may mean different routers in two functions of a file (issue
    /// #251), or a router declared in another (issue #201).
    routes: HashMap<String, HashMap<Span, RouterId>>,
}

impl RouterIndex {
    /// Builds the index from an analysed project.
    #[must_use]
    pub fn build(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Self {
        let names = Names::new(files, modules);

        let mut defaults = HashMap::new();
        // Who includes whom. A name at an inclusion site is resolved through
        // that file's imports, so `authenticated_router.include_router(
        // assets_router)` finds the assets_router declared in another module.
        let mut parents: HashMap<RouterId, Vec<Mount>> = HashMap::new();
        let mut unknown_parents: HashMap<RouterId, usize> = HashMap::new();
        // Included, but not built by a constructor recognised as a router.
        let mut unrecognised: HashSet<RouterId> = HashSet::new();
        let mut unidentified_child = false;
        // Applications known only by the name another of the file has.
        let mut same_named: Vec<RouterId> = Vec::new();
        for file in files {
            for inclusion in &file.router_inclusions {
                let child = names.value(file, &inclusion.child_value, inclusion.span, None, 0);
                let in_test = is_test_path(&file.path);
                // A test app mounting a production router is not evidence
                // about its deployed path. Do not mix these two contexts.
                if in_test && !child.id().is_some_and(|id| is_test_path(&id.file)) {
                    continue;
                }
                let child = match child {
                    Located::At(id) => id,
                    Located::Returned { router, variable } => {
                        // Routes added to the caller's variable are on this
                        // one call's router, not on every one the helper
                        // returns.
                        unrecognised.extend(variable);
                        router
                    }
                    Located::Opaque { id, suspect, .. } => {
                        unrecognised.insert(id);
                        unidentified_child |= suspect && !in_test;
                        continue;
                    }
                    // A router from a package this project does not contain
                    // serves no route this analysis observes.
                    Located::External => continue,
                    Located::Unknown | Located::Unbound => {
                        unidentified_child = true;
                        continue;
                    }
                };
                let parent = names.parent(file, &inclusion.parent, inclusion.span);
                let Some(parent) = parent else {
                    *unknown_parents.entry(child).or_default() += 1;
                    continue;
                };
                if !names.declared.contains_key(&parent) {
                    same_named.push(parent.clone());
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

        let mut declared = names.declared.clone();
        for id in same_named {
            declared.entry(id).or_insert(Declared {
                application: true,
                ..Declared::default()
            });
        }
        let mut mounts = Mounts {
            declared,
            parents,
            unknown_parents,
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
            let reason = format!("`{}` is included but not built as a router", id.name);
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
            routes: receivers(&names, &mut prefixes),
            prefixes,
            defaults: conditional,
        }
    }

    /// The composed prefix of the router bound to `name` at `file`'s module
    /// scope.
    #[must_use]
    pub fn prefix_for(&self, file: &str, name: &str) -> Option<&PrefixResolution> {
        self.prefixes.get(&RouterId::module(file, name))
    }

    /// The composed prefix for a route declared in `file`.
    ///
    /// Its receiver may be declared in `file`, at module scope or in a
    /// function around the route, or imported into it.
    #[must_use]
    pub fn prefix_for_route(
        &self,
        file: &str,
        route: &RouteObservation,
    ) -> Option<&PrefixResolution> {
        self.prefixes.get(self.router_of(file, route)?)
    }

    /// Prefix using a declared settings default, for refused candidates only.
    #[must_use]
    pub fn conditional_prefix_for_route(
        &self,
        file: &str,
        route: &RouteObservation,
    ) -> Option<&PrefixResolution> {
        self.defaults.get(self.router_of(file, route)?)
    }

    fn router_of(&self, file: &str, route: &RouteObservation) -> Option<&RouterId> {
        self.routes.get(file)?.get(&route.span)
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

/// How many aliases, helper calls and attribute lookups one name is followed
/// through.
const MAX_VALUE_HOPS: usize = 8;

/// Reads the names at inclusion sites and on decorators.
struct Names<'a> {
    files: &'a [FileAnalysis],
    modules: &'a ModuleIndex<'a>,
    declared: HashMap<RouterId, Declared>,
}

/// What binds a name where it is used.
enum Bound<'a> {
    /// The declaration of a router.
    Router(RouterId),
    /// Something else in the function around the use, or on the instance.
    /// `Some` when one statement binds it.
    Local(
        RouterId,
        Option<&'a cartograph_parser::model::RouterBinding>,
    ),
    /// A module-level binding that is not a router's declaration.
    Module(&'a FileAnalysis, String),
    /// A name imported from a module this project does not contain.
    External,
    /// Bound, but by something this analysis cannot follow: an ambiguous
    /// import, an attribute of an object.
    Unknown,
    /// Bound by nothing the file states.
    Unbound,
}

/// The router a name or an expression refers to.
enum Located {
    /// A declared router.
    At(RouterId),
    /// A router the called helper builds anew on each call, and the caller's
    /// variable the result is bound to, if any.
    Returned {
        router: RouterId,
        variable: Option<RouterId>,
    },
    /// A binding known by its place, whose value is not a declared router.
    Opaque {
        id: RouterId,
        /// Whether that value may be a router declared elsewhere.
        suspect: bool,
        /// Whether that value is certainly a router.
        router: bool,
    },
    /// Nothing this project declares.
    External,
    /// Something this analysis cannot follow.
    Unknown,
    /// A name bound by nothing the file states.
    Unbound,
}

impl Located {
    /// The binding or declaration found, when there is one.
    fn id(&self) -> Option<&RouterId> {
        match self {
            Self::At(id) | Self::Opaque { id, .. } | Self::Returned { router: id, .. } => Some(id),
            _ => None,
        }
    }
}

/// What a call produces.
enum Called {
    /// A declared router.
    Router(RouterId),
    /// An object no declaration names; whether it is certainly a router.
    Fresh { router: bool },
    /// Something this analysis cannot follow.
    Unknown,
}

/// Whether `outer` contains `inner`, and is not it.
fn contains(outer: Span, inner: Span) -> bool {
    outer != inner
        && (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
        && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
}

/// The definitions around `at` whose kind `wanted` accepts, innermost first.
fn around(file: &FileAnalysis, at: Span, wanted: fn(SymbolKind) -> bool) -> Vec<Span> {
    let mut spans: Vec<Span> = file
        .symbols
        .iter()
        .filter(|s| wanted(s.kind) && contains(s.span, at))
        .map(|s| s.span)
        .collect();
    spans.sort_by_key(|s| std::cmp::Reverse((s.start_line, s.start_column)));
    spans
}

fn is_function(kind: SymbolKind) -> bool {
    matches!(kind, SymbolKind::Function | SymbolKind::Method)
}

fn is_class(kind: SymbolKind) -> bool {
    kind == SymbolKind::Class
}

/// The function `at` is directly in.
fn function_of(file: &FileAnalysis, at: Span) -> Option<Span> {
    around(file, at, is_function).first().copied()
}

/// Whether `function` declares `name` global.
fn is_global(file: &FileAnalysis, name: &str, function: Span) -> bool {
    file.router_facts.bindings.iter().any(|b| {
        b.name == name
            && b.source == RouterBindingSource::Global
            && function_of(file, b.span) == Some(function)
    })
}

/// Whether a name is one routers are given: `router`, `items_router`.
fn is_router_name(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    last == "router" || last.ends_with("_router")
}

/// The one module-level symbol called `name`.
fn module_symbol<'f>(file: &'f FileAnalysis, name: &str) -> Option<&'f Symbol> {
    let mut named = file
        .symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none());
    named.next().filter(|_| named.next().is_none())
}

impl<'a> Names<'a> {
    /// Collects every router the project declares, each in its own scope.
    fn new(files: &'a [FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        let mut declared: HashMap<RouterId, Declared> = HashMap::new();
        for file in files {
            for router in &file.routers {
                let scope = if router.name.starts_with("self.") {
                    around(file, router.span, is_class).first().copied()
                } else {
                    function_of(file, router.span).filter(|f| !is_global(file, &router.name, *f))
                };
                let application = router.constructor == "FastAPI";
                // `if router is None: router = APIRouter()`: which of the two
                // the function goes on to use is decided when it runs.
                let rebound = !application
                    && scope.is_some()
                    && file.router_facts.bindings.iter().any(|b| {
                        b.name == router.name
                            && !file.routers.iter().any(|r| {
                                r.name == b.name
                                    && (r.span.start_line, r.span.start_column)
                                        == (b.span.start_line, b.span.start_column)
                            })
                            && function_of(file, b.span) == scope
                    });
                let mut this = Declared {
                    prefix: router.prefix.clone(),
                    unreadable: if rebound {
                        Some("is bound more than once in the function that builds it")
                    } else if router.prefix_unresolved {
                        Some("has a prefix that is not a string literal")
                    } else {
                        None
                    },
                    application,
                };
                let id = RouterId {
                    file: file.path.clone(),
                    name: router.name.clone(),
                    scope,
                };
                if declared.get(&id).is_some_and(|other| *other != this) {
                    this.unreadable = Some("is built more than once, differently");
                }
                declared.insert(id, this);
            }
        }
        Self {
            files,
            modules,
            declared,
        }
    }

    /// The router an included expression at `at` refers to. `variable` is the
    /// name the expression's value is bound to, when that is what is followed.
    fn value(
        &self,
        file: &'a FileAnalysis,
        value: &RouterValue,
        at: Span,
        variable: Option<RouterId>,
        hops: usize,
    ) -> Located {
        let called = match value {
            RouterValue::Name(name) => {
                return match (self.locate(file, name, at, hops), variable) {
                    // The alias is all there is to name it by.
                    (Located::External, Some(id)) => Located::Opaque {
                        id,
                        suspect: false,
                        router: false,
                    },
                    (Located::Unknown | Located::Unbound, Some(id)) => Located::Opaque {
                        id,
                        suspect: true,
                        router: false,
                    },
                    (located, _) => located,
                };
            }
            RouterValue::Call { callee, arguments } => {
                // Through one alias at most: following every argument of every
                // call an argument came from is exponential in the hops.
                let near = MAX_VALUE_HOPS.max(hops + 2) - 1;
                let given_router = arguments.iter().any(|argument| {
                    matches!(
                        self.locate(file, argument, at, near),
                        Located::At(_) | Located::Returned { .. }
                    )
                });
                self.call(file, callee, at, given_router, hops)
            }
            RouterValue::Other => Called::Unknown,
        };
        self.called(called, variable)
    }

    fn called(&self, called: Called, variable: Option<RouterId>) -> Located {
        match (called, variable) {
            (Called::Router(id), _)
                if id.scope.is_none() || self.declared.get(&id).is_some_and(|d| d.application) =>
            {
                Located::At(id)
            }
            (Called::Router(router), variable) => Located::Returned { router, variable },
            (Called::Fresh { router }, Some(id)) => Located::Opaque {
                id,
                suspect: false,
                router,
            },
            (Called::Fresh { .. }, None) => Located::External,
            (Called::Unknown, Some(id)) => Located::Opaque {
                id,
                suspect: true,
                router: false,
            },
            (Called::Unknown, None) => Located::Unknown,
        }
    }

    /// The router `name`, used in `file` at `at`, refers to.
    fn locate(&self, file: &'a FileAnalysis, name: &str, at: Span, hops: usize) -> Located {
        if hops > MAX_VALUE_HOPS {
            return Located::Unknown;
        }
        match self.bind(file, name, at) {
            Bound::Router(id) => Located::At(id),
            Bound::External => Located::External,
            Bound::Unknown => Located::Unknown,
            Bound::Unbound => Located::Unbound,
            Bound::Local(id, binding) => match binding.map(|b| (&b.source, b.span)) {
                Some((RouterBindingSource::Assigned(value), span)) => {
                    self.value(file, value, span, Some(id), hops + 1)
                }
                source => Located::Opaque {
                    id,
                    suspect: true,
                    router: matches!(source, Some((RouterBindingSource::RouterParameter, _))),
                },
            },
            Bound::Module(module, name) => self.module_value(module, &name, hops),
        }
    }

    /// The router a module-level binding that declares none refers to:
    /// `router = views.router`, `router = get_router()`.
    fn module_value(&self, file: &'a FileAnalysis, name: &str, hops: usize) -> Located {
        let id = RouterId::module(&file.path, name);
        let opaque = |suspect| Located::Opaque {
            id: id.clone(),
            suspect,
            router: false,
        };
        let Some(symbol) = module_symbol(file, name) else {
            return opaque(true); // bound more than once
        };
        if symbol.kind != SymbolKind::Variable {
            return opaque(false);
        }
        let alias = file.router_facts.bindings.iter().find(|b| {
            (b.span.start_line, b.span.start_column)
                == (symbol.span.start_line, symbol.span.start_column)
        });
        if let Some(RouterBindingSource::Assigned(value)) = alias.map(|b| &b.source) {
            return self.value(file, value, symbol.span, Some(id), hops + 1);
        }
        let call = symbol
            .value_span
            .and_then(|span| file.calls.iter().find(|c| c.span == span));
        let Some(call) = call else {
            return opaque(true);
        };
        let callee = match &call.callee {
            Callee::Identifier { name } => name.clone(),
            Callee::Member { object, property } => format!("{}.{property}", object.join(".")),
        };
        // Which arguments a module-level call is given is not recorded, so
        // any argument may be the router.
        let result = self.call(file, &callee, call.span, call.argument_count > 0, hops + 1);
        self.called(result, Some(id))
    }

    /// What calling `callee` at `at` produces. `given_router` says whether an
    /// argument may be a declared router, which the result may then be.
    fn call(
        &self,
        file: &'a FileAnalysis,
        callee: &str,
        at: Span,
        given_router: bool,
        hops: usize,
    ) -> Called {
        let last = callee.rsplit('.').next().unwrap_or(callee);
        if last.ends_with("Router") {
            return Called::Fresh { router: true };
        }
        let foreign = || {
            if given_router {
                Called::Unknown
            } else {
                Called::Fresh { router: false }
            }
        };
        match self.bind(file, callee, at) {
            Bound::External => foreign(),
            Bound::Module(module, name) => match module_symbol(module, &name) {
                Some(symbol) if symbol.kind == SymbolKind::Function => {
                    self.returned(module, symbol, hops)
                }
                Some(symbol) if symbol.kind == SymbolKind::Class => foreign(),
                _ => Called::Unknown,
            },
            // `fastapi_users.get_auth_router(backend)`: a method no code in
            // this project defines returns nothing this project declares.
            _ if callee.contains('.')
                && !self.files.iter().any(|f| {
                    f.symbols
                        .iter()
                        .any(|s| is_function(s.kind) && s.name == last)
                }) =>
            {
                foreign()
            }
            _ => Called::Unknown,
        }
    }

    /// What a helper function returns, when every `return` says the same and
    /// nothing wraps the function.
    fn returned(&self, file: &'a FileAnalysis, function: &Symbol, hops: usize) -> Called {
        if hops > MAX_VALUE_HOPS || function.is_async || !function.decorators.is_empty() {
            return Called::Unknown;
        }
        let mut returns = file
            .router_facts
            .returns
            .iter()
            .filter(|r| function_of(file, r.span) == Some(function.span));
        let Some(first) = returns.next() else {
            return Called::Unknown;
        };
        if returns.any(|r| r.value != first.value) {
            return Called::Unknown;
        }
        match self.value(file, &first.value, first.span, None, hops + 1) {
            Located::At(id) | Located::Returned { router: id, .. } => Called::Router(id),
            Located::Opaque {
                suspect: false,
                router,
                ..
            } => Called::Fresh { router },
            Located::External => Called::Fresh {
                router: matches!(&first.value, RouterValue::Call { callee, .. } if callee.ends_with("Router")),
            },
            _ => Called::Unknown,
        }
    }

    /// The router a name an `include_router` is called on refers to.
    ///
    /// Failing that, a name the same file gives to an application and to
    /// nothing else that mounts routers is taken for one: `def register(app)`
    /// beside `app = FastAPI()`. An application has no prefix, so which of
    /// them it is does not change a path.
    fn parent(&self, file: &'a FileAnalysis, name: &str, at: Span) -> Option<RouterId> {
        let (path, name) = match self.locate(file, name, at, 0) {
            Located::At(id) => return Some(id),
            Located::Opaque { id, .. } => (id.file, id.name),
            Located::Unbound => (file.path.clone(), name.to_owned()),
            // Which of the helper's routers this is depends on the call.
            Located::Returned { .. } | Located::External | Located::Unknown => return None,
        };
        let mut same = self
            .modules
            .file(&path)?
            .routers
            .iter()
            .filter(|r| r.name == name)
            .peekable();
        same.peek()?;
        same.all(|r| r.constructor == "FastAPI")
            .then(|| RouterId::module(&path, &name))
    }

    /// What binds `name` at `at`: the functions around it, innermost first,
    /// then the module.
    fn bind(&self, file: &'a FileAnalysis, name: &str, at: Span) -> Bound<'a> {
        if let Some(attribute) = name.strip_prefix("self.") {
            return self.bind_instance(file, attribute, at);
        }
        let root = name.split('.').next().unwrap_or(name);
        for function in around(file, at, is_function) {
            if is_global(file, root, function) {
                break;
            }
            let id = RouterId {
                file: file.path.clone(),
                name: root.to_owned(),
                scope: Some(function),
            };
            let declared = self.declared.contains_key(&id);
            let mut bindings = file
                .router_facts
                .bindings
                .iter()
                .filter(|b| b.name == root && function_of(file, b.span) == Some(function));
            let binding = bindings.next();
            let defined = file.symbols.iter().any(|s| {
                s.name == root
                    && matches!(s.kind, SymbolKind::Function | SymbolKind::Class)
                    && function_of(file, s.span) == Some(function)
            });
            if declared || binding.is_some() || defined {
                return if root != name {
                    Bound::Unknown // an attribute of an object
                } else if declared {
                    Bound::Router(id)
                } else {
                    let only = bindings.next().is_none() && !defined;
                    Bound::Local(id, binding.filter(|_| only))
                };
            }
            let imported_here = file
                .imports
                .iter()
                .any(|i| contains(function, i.span) && imports_name(i, root));
            if imported_here {
                // The import wins over a module-level binding of the name,
                // which is what the module's lookup would answer with.
                if file
                    .symbols
                    .iter()
                    .any(|s| s.name == root && s.enclosing.is_none())
                {
                    return Bound::Unknown;
                }
                break;
            }
        }
        match name.rsplit_once('.') {
            Some((qualifier, attribute)) => self.bind_attribute(file, qualifier, attribute),
            None => self.bind_module(file, name),
        }
    }

    /// `self.router`: assigned by a method of the class around `at`, or in
    /// its body.
    fn bind_instance(&self, file: &FileAnalysis, attribute: &str, at: Span) -> Bound<'a> {
        let Some(class) = around(file, at, is_class).first().copied() else {
            return Bound::Unknown;
        };
        if attribute.contains('.') {
            return Bound::Unknown;
        }
        let id = RouterId {
            file: file.path.clone(),
            name: format!("self.{attribute}"),
            scope: Some(class),
        };
        if self.declared.contains_key(&id) {
            return Bound::Router(id);
        }
        let in_body = file.routers.iter().any(|r| {
            r.name == attribute
                && around(file, r.span, is_class).first() == Some(&class)
                && function_of(file, r.span).is_none()
        });
        if in_body {
            return Bound::Router(RouterId::module(&file.path, attribute));
        }
        Bound::Local(id, None)
    }

    /// Finds the module-level binding a name used in `file` refers to.
    ///
    /// An imported router is looked up in its own module by the name that
    /// module declares it under, not the name it was imported as. With `from
    /// polar.customer.endpoints import router as customer_router`, the module
    /// declares `router`; asking it for `customer_router` found nothing, and
    /// the inclusion, and every prefix composed through it, was silently
    /// dropped.
    fn bind_module(&self, file: &'a FileAnalysis, name: &str) -> Bound<'a> {
        let here = RouterId::module(&file.path, name);
        if self.declared.contains_key(&here) {
            return Bound::Router(here);
        }
        // The import that binds the name, when it is the only one. Its module
        // not being in the project means the name is someone else's.
        let mut imports = file
            .imports
            .iter()
            .filter(|i| imports_name(i, name))
            .map(|i| self.modules.resolve_python_module(&i.specifier, &file.path));
        let imported = imports.next();
        if imports.next().is_none() && matches!(imported, Some(None)) {
            return Bound::External;
        }
        let resolution = match self.modules.resolve_python(file, name) {
            // Only a star import can bind it now (#250).
            Resolution::NotBound => self.modules.resolve_python_star(file, name),
            resolution => resolution,
        };
        match resolution {
            Resolution::Local { .. } => Bound::Module(file, name.to_owned()),
            Resolution::Declared {
                file: at,
                name: declared_as,
                ..
            } => {
                let id = RouterId::module(&at, &declared_as);
                if self.declared.contains_key(&id) {
                    return Bound::Router(id);
                }
                self.modules
                    .file(&at)
                    .map_or(Bound::Unknown, |module| Bound::Module(module, declared_as))
            }
            Resolution::NotBound => Bound::Unbound,
            _ => Bound::Unknown,
        }
    }

    /// `module.router`, where `module` is bound by an import of a module.
    ///
    /// ```text
    /// from app.api.routes import users as accounts     accounts.router
    /// import app.routes.items as items_mod             items_mod.router
    /// import app.routes.items                          app.routes.items.router
    /// ```
    ///
    /// The module may be a package whose `__init__.py` imports the router
    /// from the submodule that declares it, so the attribute is looked up
    /// there like any other name (issue #250).
    fn bind_attribute(
        &self,
        file: &'a FileAnalysis,
        qualifier: &str,
        attribute: &str,
    ) -> Bound<'a> {
        let binding = qualifier.split('.').next().unwrap_or(qualifier);
        // An attribute of an object, not of a module.
        if file.symbols.iter().any(|s| s.name == binding) {
            return Bound::Unknown;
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
            // `import a.b.c as alias` binds the alias; `import a.b.c` binds
            // `a` and is named in full.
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
            // Bound by nothing, or by two imports: which one is meant is not
            // known.
            return Bound::Unknown;
        };
        if let Some(path) = self.modules.resolve_python_module(module, &file.path) {
            return match self
                .modules
                .file(&path)
                .map(|m| self.bind_module(m, attribute))
            {
                Some(Bound::Unbound) | None => Bound::Unknown,
                Some(bound) => bound,
            };
        }
        // `from package import name` where `name` is not a module: an object
        // inside a project module, whose attribute this analysis does not
        // follow.
        let in_project = package.map_or_else(
            || {
                module
                    .split('.')
                    .next()
                    .and_then(|top| self.modules.resolve_python_module(top, &file.path))
                    .is_some()
            },
            |package| {
                self.modules
                    .resolve_python_module(package, &file.path)
                    .is_some()
            },
        );
        if in_project {
            Bound::Unknown
        } else {
            Bound::External
        }
    }
}

/// Whether `from m import …` binds `name`.
fn imports_name(import: &cartograph_parser::model::Import, name: &str) -> bool {
    import
        .named
        .iter()
        .any(|n| n.local.as_deref().unwrap_or(&n.imported) == name)
}

/// The router each route's decorator is on, by file and route.
///
/// `from server.api.base import router`, then `@router.get(...)`: the route is
/// the imported router's, and gets its mounts (issue #201). A receiver that is
/// no declared router keeps the path in its decorator, which is right for a
/// Flask application imported into a views module. It is refused when it is
/// certainly a router, or is named like one and cannot be followed: such a
/// router may be mounted anywhere (issue #251).
fn receivers(
    names: &Names<'_>,
    prefixes: &mut HashMap<RouterId, PrefixResolution>,
) -> HashMap<String, HashMap<Span, RouterId>> {
    let mut routes: HashMap<String, HashMap<Span, RouterId>> = HashMap::new();
    for file in names.files.iter().filter(|f| crate::imports::is_python(f)) {
        let mut found = HashMap::new();
        for route in &file.routes {
            let Some(receiver) = &route.receiver else {
                continue;
            };
            let router_name = is_router_name(receiver);
            let (id, refused) = match names.locate(file, receiver, route.span, 0) {
                Located::At(id) => (id, false),
                Located::Returned { router, variable } => (variable.unwrap_or(router), true),
                Located::Opaque { id, router, .. } => {
                    let local = id.scope.is_some();
                    (id, router || (local && router_name))
                }
                Located::Unknown => (RouterId::module(&file.path, receiver), router_name),
                Located::External | Located::Unbound => continue,
            };
            if refused && !prefixes.contains_key(&id) {
                let reason = format!(
                    "`{}` is a router whose declaration this analysis cannot identify",
                    id.name
                );
                prefixes.insert(id.clone(), PrefixResolution::Unresolved { reason });
            }
            if prefixes.contains_key(&id) {
                found.insert(route.span, id);
            }
        }
        if !found.is_empty() {
            routes.insert(file.path.clone(), found);
        }
    }
    routes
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

    let Some(declared) = graph.declared.get(id) else {
        return PrefixResolution::Unresolved {
            reason: "not a router this project declares".to_owned(),
        };
    };
    if let Some(reason) = declared.unreadable {
        return PrefixResolution::Unresolved {
            reason: format!("`{}` {reason}", id.name),
        };
    }

    let own = declared.prefix.clone().unwrap_or_default();
    let mounts = graph.parents.get(id).map(Vec::as_slice).unwrap_or_default();
    let unknown_parents = graph.unknown_parents.get(id).copied().unwrap_or(0);

    match mounts.len() + unknown_parents {
        // Mounted by whoever the function hands it to, or not served at all.
        0 if id.scope.is_some() && !declared.application => PrefixResolution::Unresolved {
            reason: format!(
                "`{}` is built in a function and mounted nowhere this analysis can see",
                id.name
            ),
        },
        // Possibly the router an unidentified `include_router` mounts.
        0 if graph.unidentified_child && !declared.application => PrefixResolution::Unresolved {
            reason: format!(
                "`{}` is mounted nowhere this analysis can see, and the project \
                     includes a router it cannot identify",
                id.name
            ),
        },
        // A root router: its own prefix is the whole prefix.
        0 => PrefixResolution::Known {
            prefix: own,
            chain: vec![id.name.clone()],
        },
        1 if unknown_parents == 1 => PrefixResolution::Unresolved {
            reason: format!(
                "`{}` is included by a parent this analysis cannot identify",
                id.name
            ),
        },
        1 => {
            let (parent, at_inclusion, inclusion_unresolved) = &mounts[0];
            if *inclusion_unresolved {
                return PrefixResolution::Unresolved {
                    reason: format!(
                        "`{}` is included with a prefix that is not a string literal",
                        id.name
                    ),
                };
            }
            match compose(parent, graph, seen, depth + 1) {
                PrefixResolution::Known {
                    prefix: outer,
                    mut chain,
                } => {
                    chain.push(id.name.clone());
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
