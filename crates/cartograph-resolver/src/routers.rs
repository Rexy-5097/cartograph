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

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    FileAnalysis, RouteObservation, RouterBinding, RouterBindingSource, RouterReturn, RouterValue,
    Span, Symbol, SymbolKind, UrlObservation,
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
        let mut unknown_parents = names.wrapped();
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
    /// Each file's facts by scope, sorted out when first asked for.
    scopes: HashMap<&'a str, OnceCell<FileScopes<'a>>>,
    /// The name of every function and method outside test files.
    functions: OnceCell<HashSet<&'a str>>,
}

/// What binds a name where it is used.
enum Bound<'a> {
    /// The declaration of a router.
    Router(RouterId),
    /// Something else in the function around the use, or on the instance.
    /// `Some` when one statement binds it.
    Local(RouterId, Option<&'a RouterBinding>),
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
        kind: Kind,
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

/// Whether an object no declaration names is a router, as far as is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Its class or its annotation says so.
    Router,
    /// It is an instance of a library class not named as a router: Flask's
    /// `Blueprint`, aiohttp's `RouteTableDef`.
    Other,
    /// Nothing says.
    Unsaid,
}

/// The routers found so far, and the assignments and `return`s looked into.
#[derive(Default)]
struct Mentions<'a> {
    found: Vec<RouterId>,
    seen: HashSet<(&'a str, Span)>,
}

impl<'a> Mentions<'a> {
    /// Whether this is the first look at the statement at `span`.
    fn visit(&mut self, file: &'a FileAnalysis, span: Span) -> bool {
        self.seen.insert((&file.path, span))
    }
}

/// What a call produces.
enum Called {
    /// A declared router.
    Router(RouterId),
    /// An object no declaration names.
    Fresh(Kind),
    /// Something this analysis cannot follow.
    Unknown,
}

/// Whether `outer` contains `inner`, and is not it.
fn contains(outer: Span, inner: Span) -> bool {
    count_span_compared();
    outer != inner
        && (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
        && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
}

// Counts the spans compared, so a test can check that finding what a name
// means does not grow with the square of a file's functions. Nothing outside
// tests.
#[cfg(test)]
thread_local! {
    static SPANS_COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn count_span_compared() {
    #[cfg(test)]
    SPANS_COMPARED.with(|v| v.set(v.get() + 1));
}

fn start(span: Span) -> (u32, u32) {
    (span.start_line, span.start_column)
}

/// Definitions of one kind in a file, which nest and never overlap.
struct Nesting {
    /// In source order, each with the one directly around it.
    spans: Vec<(Span, Option<usize>)>,
}

impl Nesting {
    fn new(file: &FileAnalysis, wanted: fn(SymbolKind) -> bool) -> Self {
        let mut sorted: Vec<Span> = file
            .symbols
            .iter()
            .filter(|s| wanted(s.kind))
            .map(|s| s.span)
            .collect();
        sorted.sort_by_key(|s| (start(*s), std::cmp::Reverse((s.end_line, s.end_column))));
        let mut spans: Vec<(Span, Option<usize>)> = Vec::with_capacity(sorted.len());
        for span in sorted {
            let mut around = spans.len().checked_sub(1);
            while let Some(index) = around {
                if contains(spans[index].0, span) {
                    break;
                }
                around = spans[index].1;
            }
            spans.push((span, around));
        }
        Self { spans }
    }

    /// The definitions around `at`, innermost first.
    fn around(&self, at: Span) -> impl Iterator<Item = Span> + '_ {
        let mut next = self
            .spans
            .partition_point(|(span, _)| start(*span) <= start(at))
            .checked_sub(1);
        std::iter::from_fn(move || {
            while let Some(index) = next {
                let (span, around) = self.spans[index];
                next = around;
                if contains(span, at) {
                    return Some(span);
                }
            }
            None
        })
    }
}

/// One file's facts by the function they are directly in, `None` for the
/// module. Looking through all of them for each name made a file of many
/// small functions cubic.
struct FileScopes<'a> {
    functions: Nesting,
    classes: Nesting,
    bindings: HashMap<&'a str, HashMap<Option<Span>, Vec<&'a RouterBinding>>>,
    globals: HashSet<(Span, &'a str)>,
    /// Functions and classes defined in a function.
    defined: HashSet<(Span, &'a str)>,
    /// Names imported in a function.
    imported: HashSet<(Span, &'a str)>,
    returns: HashMap<Span, Vec<&'a RouterReturn>>,
    /// Module-level symbols; `None` for a name declared more than once.
    module: HashMap<&'a str, Option<&'a Symbol>>,
}

impl<'a> FileScopes<'a> {
    fn new(file: &'a FileAnalysis) -> Self {
        let functions = Nesting::new(file, is_function);
        let function_of = |at| functions.around(at).next();
        let mut bindings: HashMap<_, HashMap<_, Vec<&RouterBinding>>> = HashMap::new();
        let mut globals = HashSet::new();
        for binding in &file.router_facts.bindings {
            let function = function_of(binding.span);
            match (&binding.source, function) {
                (RouterBindingSource::Global, Some(function)) => {
                    globals.insert((function, binding.name.as_str()));
                }
                _ => bindings
                    .entry(binding.name.as_str())
                    .or_default()
                    .entry(function)
                    .or_default()
                    .push(binding),
            }
        }
        let mut defined = HashSet::new();
        let mut module: HashMap<&str, Option<&Symbol>> = HashMap::new();
        for symbol in &file.symbols {
            if symbol.enclosing.is_none() {
                module
                    .entry(&symbol.name)
                    .and_modify(|only| *only = None)
                    .or_insert(Some(symbol));
            } else if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Class) {
                if let Some(function) = function_of(symbol.span) {
                    defined.insert((function, symbol.name.as_str()));
                }
            }
        }
        let mut imported = HashSet::new();
        for import in &file.imports {
            if let Some(function) = function_of(import.span) {
                imported.extend(
                    import
                        .named
                        .iter()
                        .map(|n| (function, n.local.as_deref().unwrap_or(&n.imported))),
                );
            }
        }
        let mut returns: HashMap<Span, Vec<&RouterReturn>> = HashMap::new();
        for returned in &file.router_facts.returns {
            if let Some(function) = function_of(returned.span) {
                returns.entry(function).or_default().push(returned);
            }
        }
        Self {
            classes: Nesting::new(file, is_class),
            functions,
            bindings,
            globals,
            defined,
            imported,
            returns,
            module,
        }
    }

    fn bindings(&self, function: Option<Span>, name: &str) -> &[&'a RouterBinding] {
        self.bindings
            .get(name)
            .and_then(|by_function| by_function.get(&function))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The value a module-level variable is given, and where.
    fn module_value(&self, name: &str) -> Option<(&'a RouterValue, Span)> {
        let symbol = self.module.get(name).copied().flatten()?;
        self.bindings(None, name)
            .iter()
            .find(|b| start(b.span) == start(symbol.span))
            .and_then(|b| assigned(b))
    }
}

/// The value an assignment gives, and where.
fn assigned(binding: &RouterBinding) -> Option<(&RouterValue, Span)> {
    match &binding.source {
        RouterBindingSource::Assigned(value) => Some((value, binding.span)),
        _ => None,
    }
}

fn is_function(kind: SymbolKind) -> bool {
    matches!(kind, SymbolKind::Function | SymbolKind::Method)
}

fn is_class(kind: SymbolKind) -> bool {
    kind == SymbolKind::Class
}

/// Whether a name is one routers are given: `router`, `items_router`.
fn is_router_name(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    last == "router" || last.ends_with("_router")
}

/// Whether a name is the `router` of something named as an application, which
/// `FastAPI`, Starlette and aiohttp applications have: `app.router`. A package
/// imported as `app` is not one.
fn is_applications_router(file: &FileAnalysis, name: &str) -> bool {
    let Some(of) = name.strip_suffix(".router") else {
        return false;
    };
    let last = of.rsplit('.').next().unwrap_or(of);
    (matches!(last, "app" | "application") || last.ends_with("_app"))
        && !file.imports.iter().any(|i| {
            i.named.is_empty()
                && i.namespace_name
                    .as_deref()
                    .or_else(|| i.specifier.split('.').next())
                    == Some(last)
        })
}

impl<'a> Names<'a> {
    /// Collects every router the project declares, each in its own scope.
    fn new(files: &'a [FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        let mut names = Self {
            files,
            modules,
            declared: HashMap::new(),
            scopes: files
                .iter()
                .map(|f| (f.path.as_str(), OnceCell::new()))
                .collect(),
            functions: OnceCell::new(),
        };
        let mut declared: HashMap<RouterId, Declared> = HashMap::new();
        for file in files.iter().filter(|f| !f.routers.is_empty()) {
            let scopes = names.scopes(file);
            let built: HashSet<(u32, u32)> = file.routers.iter().map(|r| start(r.span)).collect();
            for router in &file.routers {
                let scope = if router.name.starts_with("self.") {
                    names.class_of(file, router.span)
                } else {
                    names
                        .function_of(file, router.span)
                        .filter(|f| !scopes.globals.contains(&(*f, router.name.as_str())))
                };
                let application = router.constructor == "FastAPI";
                // `if router is None: router = APIRouter()`: which of the two
                // the function goes on to use is decided when it runs.
                let rebound = !application
                    && scope.is_some()
                    && scopes
                        .bindings(scope, &router.name)
                        .iter()
                        .any(|b| !built.contains(&start(b.span)));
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
        names.declared = declared;
        names
    }

    /// The file's facts by scope.
    fn scopes(&self, file: &FileAnalysis) -> &FileScopes<'a> {
        let (path, cell) = self
            .scopes
            .get_key_value(file.path.as_str())
            .expect("every analysed file has an entry");
        cell.get_or_init(|| {
            let file = self.modules.file(path).expect("the index holds every file");
            FileScopes::new(file)
        })
    }

    /// The function `at` is directly in.
    fn function_of(&self, file: &FileAnalysis, at: Span) -> Option<Span> {
        self.scopes(file).functions.around(at).next()
    }

    /// The class `at` is in, a method's body included.
    fn class_of(&self, file: &FileAnalysis, at: Span) -> Option<Span> {
        self.scopes(file).classes.around(at).next()
    }

    fn is_application(&self, id: &RouterId) -> bool {
        self.declared.get(id).is_some_and(|d| d.application)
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
        let result = match value {
            RouterValue::Name(name) => {
                return match (self.locate(file, name, at, hops), variable) {
                    // The alias is all there is to name it by.
                    (Located::External, Some(id)) => Located::Opaque {
                        id,
                        suspect: false,
                        kind: Kind::Unsaid,
                    },
                    (Located::Unknown | Located::Unbound, Some(id)) => Located::Opaque {
                        id,
                        suspect: true,
                        kind: Kind::Unsaid,
                    },
                    (located, _) => located,
                };
            }
            RouterValue::Call { callee, .. } => self.call(file, callee, at, hops),
            RouterValue::CallAttribute {
                callee, attribute, ..
            } => self
                .instance_of(file, callee, at)
                .and_then(|(module, class)| self.held_by(module, class, attribute))
                .map_or(Called::Unknown, Called::Router),
            RouterValue::Expression(_) => Called::Unknown,
        };
        match (result, variable) {
            (Called::Router(id), _) if id.scope.is_none() || self.is_application(&id) => {
                Located::At(id)
            }
            (Called::Router(router), variable) => Located::Returned { router, variable },
            (Called::Fresh(kind), Some(id)) => Located::Opaque {
                id,
                suspect: false,
                kind,
            },
            (Called::Fresh(_), None) => Located::External,
            (Called::Unknown, Some(id)) => Located::Opaque {
                id,
                suspect: true,
                kind: Kind::Unsaid,
            },
            (Called::Unknown, None) => Located::Unknown,
        }
    }

    /// The router `name`, used in `file` at `at`, refers to.
    fn locate(&self, file: &'a FileAnalysis, name: &str, at: Span, hops: usize) -> Located {
        if hops > MAX_VALUE_HOPS {
            return Located::Unknown;
        }
        if let Some(held) = self.attribute_of(file, name, at, hops) {
            return held;
        }
        match self.bind(file, name, at) {
            Bound::Router(id) => Located::At(id),
            Bound::External => Located::External,
            Bound::Unknown => Located::Unknown,
            Bound::Unbound => Located::Unbound,
            Bound::Local(id, binding) => {
                if let Some((value, span)) = binding.and_then(assigned) {
                    return self.value(file, value, span, Some(id), hops + 1);
                }
                let annotated =
                    binding.is_some_and(|b| b.source == RouterBindingSource::RouterParameter);
                Located::Opaque {
                    id,
                    suspect: true,
                    kind: if annotated {
                        Kind::Router
                    } else {
                        Kind::Unsaid
                    },
                }
            }
            // `router = views.router`, `router = get_router()`.
            Bound::Module(module, name) => {
                let id = RouterId::module(&module.path, &name);
                let scopes = self.scopes(module);
                if let Some((value, span)) = scopes.module_value(&name) {
                    return self.value(module, value, span, Some(id), hops + 1);
                }
                let symbol = scopes.module.get(name.as_str()).copied().flatten();
                Located::Opaque {
                    id,
                    // Bound more than once, or to something not followed.
                    suspect: symbol.is_none_or(|s| s.kind == SymbolKind::Variable),
                    kind: Kind::Unsaid,
                }
            }
        }
    }

    /// The router an object holds: `app.router`, an application's own, which
    /// has no prefix, or `users.router` after `users = UserController()`.
    fn attribute_of(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        at: Span,
        hops: usize,
    ) -> Option<Located> {
        let (of, attribute) = name.rsplit_once('.').filter(|(of, _)| *of != "self")?;
        if attribute == "router" {
            if let Located::At(id) = self.locate(file, of, at, hops + 1) {
                return self.is_application(&id).then_some(Located::At(id));
            }
        }
        let (module, value, span) = self.assigned_to(file, of, at)?;
        let RouterValue::Call { callee, .. } = value else {
            return None;
        };
        let (class_file, class) = self.instance_of(module, callee, span)?;
        let router = self.held_by(class_file, class, attribute)?;
        Some(if router.scope.is_none() {
            Located::At(router)
        } else {
            Located::Returned {
                router,
                // What is added to one instance's router is not on every
                // instance's.
                variable: Some(RouterId::module(&file.path, name)),
            }
        })
    }

    /// The one assignment that gives `name` its value, and the file it is in.
    fn assigned_to(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        at: Span,
    ) -> Option<(&'a FileAnalysis, &'a RouterValue, Span)> {
        match self.bind(file, name, at) {
            Bound::Local(_, binding) => {
                let (value, span) = binding.and_then(assigned)?;
                Some((file, value, span))
            }
            Bound::Module(module, name) => {
                let (value, span) = self.scopes(module).module_value(&name)?;
                Some((module, value, span))
            }
            _ => None,
        }
    }

    /// The project class `callee` names, when calling it makes an instance of
    /// that class and nothing decorates it.
    fn instance_of(
        &self,
        file: &'a FileAnalysis,
        callee: &str,
        at: Span,
    ) -> Option<(&'a FileAnalysis, Span)> {
        let Bound::Module(module, name) = self.bind(file, callee, at) else {
            return None;
        };
        let symbol = self.scopes(module).module.get(name.as_str()).copied()??;
        (symbol.kind == SymbolKind::Class && symbol.decorators.is_empty())
            .then_some((module, symbol.span))
    }

    /// What calling `callee` at `at` produces. A router handed to the call is
    /// a separate question; see [`handed`](Self::handed).
    fn call(&self, file: &'a FileAnalysis, callee: &str, at: Span, hops: usize) -> Called {
        // `from fastapi import APIRouter as AR`: the class's own name says
        // what it is.
        let class = file
            .imports
            .iter()
            .flat_map(|i| &i.named)
            .find(|n| n.local.as_deref() == Some(callee))
            .map_or(callee, |n| n.imported.as_str());
        let last = class.rsplit('.').next().unwrap_or(class);
        if last.ends_with("Router") {
            return Called::Fresh(Kind::Router);
        }
        match self.bind(file, callee, at) {
            Bound::External if last.starts_with(char::is_uppercase) => Called::Fresh(Kind::Other),
            Bound::External => Called::Fresh(Kind::Unsaid),
            Bound::Module(module, name) => {
                match self.scopes(module).module.get(name.as_str()).copied() {
                    Some(Some(symbol)) if symbol.kind == SymbolKind::Function => {
                        self.returned(module, symbol, hops)
                    }
                    Some(Some(symbol)) if symbol.kind == SymbolKind::Class => {
                        let router = symbol.bases.iter().any(|b| b.ends_with("Router"));
                        Called::Fresh(if router { Kind::Router } else { Kind::Unsaid })
                    }
                    _ => Called::Unknown,
                }
            }
            // `fastapi_users.get_auth_router(backend)`: a method of a
            // library's object, or one no code in this project defines,
            // returns nothing this project declares.
            _ => match callee.rsplit_once('.') {
                Some((object, method))
                    if self.is_library_object(file, object, at, hops)
                        || !self.project_functions().contains(method) =>
                {
                    Called::Fresh(Kind::Unsaid)
                }
                _ => Called::Unknown,
            },
        }
    }

    /// Whether `name` is an instance of a class this project does not define,
    /// or comes from outside it.
    fn is_library_object(&self, file: &'a FileAnalysis, name: &str, at: Span, hops: usize) -> bool {
        if hops > MAX_VALUE_HOPS {
            return false;
        }
        let Some((module, value, span)) = self.assigned_to(file, name, at) else {
            return matches!(self.bind(file, name, at), Bound::External);
        };
        match value {
            RouterValue::Name(other) => self.is_library_object(module, other, span, hops + 1),
            RouterValue::Call { callee, .. } => {
                matches!(self.bind(module, callee, span), Bound::External)
                    || callee.rsplit_once('.').is_some_and(|(object, _)| {
                        self.is_library_object(module, object, span, hops + 1)
                    })
            }
            _ => false,
        }
    }

    fn project_functions(&self) -> &HashSet<&'a str> {
        self.functions.get_or_init(|| {
            self.files
                .iter()
                .filter(|f| !is_test_path(&f.path))
                .flat_map(|f| &f.symbols)
                .filter(|s| is_function(s.kind))
                .map(|s| s.name.as_str())
                .collect()
        })
    }

    /// What a helper function returns, when every `return` says the same and
    /// nothing wraps the function.
    fn returned(&self, file: &'a FileAnalysis, function: &Symbol, hops: usize) -> Called {
        if hops > MAX_VALUE_HOPS || function.is_async || !function.decorators.is_empty() {
            return Called::Unknown;
        }
        let returns = self.scopes(file).returns.get(&function.span);
        let Some((first, others)) = returns.and_then(|r| r.split_first()) else {
            return Called::Unknown;
        };
        if others.iter().any(|r| r.value != first.value) {
            return Called::Unknown;
        }
        if let RouterValue::Call { callee, .. } = &first.value {
            return self.call(file, callee, first.span, hops + 1);
        }
        match self.value(file, &first.value, first.span, None, hops + 1) {
            Located::At(id) | Located::Returned { router: id, .. } => Called::Router(id),
            Located::Opaque {
                suspect: false,
                kind,
                ..
            } => Called::Fresh(kind),
            Located::External => Called::Fresh(Kind::Unsaid),
            _ => Called::Unknown,
        }
    }

    /// How often each router is handed to code that mounts it under a path only
    /// that code knows: a router built from it, `VersionedRouter(items.router)`,
    /// or a call whose result is included.
    fn wrapped(&self) -> HashMap<RouterId, usize> {
        let mut wrapped = HashMap::new();
        for file in self.files {
            let in_test = is_test_path(&file.path);
            let built = file
                .routers
                .iter()
                .filter(|r| r.constructor != "FastAPI")
                .flat_map(|r| self.mentioned(file, &r.arguments, r.span));
            let included = file
                .router_inclusions
                .iter()
                .flat_map(|i| self.handed(file, &i.child_value, i.span));
            for router in built.chain(included) {
                if !in_test || is_test_path(&router.file) {
                    *wrapped.entry(router).or_default() += 1;
                }
            }
        }
        wrapped
    }

    /// The routers handed to the calls an included value comes from:
    /// `versioned(items.router)`. What the call makes of them, and under what
    /// path, is not read, so each is mounted by an unknown parent.
    fn handed(&self, file: &'a FileAnalysis, value: &RouterValue, at: Span) -> Vec<RouterId> {
        let mut search = Mentions::default();
        self.handed_in(file, value, at, &mut search);
        search.found
    }

    fn handed_in(
        &self,
        file: &'a FileAnalysis,
        value: &RouterValue,
        at: Span,
        search: &mut Mentions<'a>,
    ) {
        match value {
            RouterValue::Name(name) => {
                if let Some((module, value, span)) = self.assigned_to(file, name, at) {
                    if search.visit(module, span) {
                        self.handed_in(module, value, span, search);
                    }
                }
            }
            RouterValue::Call { callee, arguments }
            | RouterValue::CallAttribute {
                callee, arguments, ..
            } => {
                self.mentioned_in(file, arguments, at, search);
                // `versions = Versions(items.router)`, then `versions.build()`.
                if let Some((object, _)) = callee.rsplit_once('.') {
                    self.handed_in(file, &RouterValue::Name(object.to_owned()), at, search);
                }
                for (module, returned) in self.returns_of(file, callee, at) {
                    if search.visit(module, returned.span) {
                        self.handed_in(module, &returned.value, returned.span, search);
                    }
                }
            }
            // Not followed at all: the child is unidentified.
            RouterValue::Expression(_) => {}
        }
    }

    /// The routers `names` name, directly or through the assignments of the
    /// variables among them.
    fn mentioned(&self, file: &'a FileAnalysis, names: &[String], at: Span) -> Vec<RouterId> {
        let mut search = Mentions::default();
        self.mentioned_in(file, names, at, &mut search);
        search.found
    }

    fn mentioned_in(
        &self,
        file: &'a FileAnalysis,
        names: &[String],
        at: Span,
        search: &mut Mentions<'a>,
    ) {
        for name in names {
            // `items.router.routes` hands on what `items.router` serves;
            // `items.router.prefix` only reads it.
            let whole = name.as_str();
            let prefixes = std::iter::successors(Some(name.as_str()), |n| {
                n.rsplit_once('.').map(|(of, _)| of)
            });
            for name in prefixes {
                match self.locate(file, name, at, 0) {
                    Located::At(id) | Located::Returned { router: id, .. } => {
                        let served = matches!(&whole[name.len()..], "" | ".routes");
                        // An application is no child of anything.
                        if served && !self.is_application(&id) && !search.found.contains(&id) {
                            search.found.push(id);
                        }
                        break;
                    }
                    _ => {}
                }
                if let Some((module, value, span)) = self.assigned_to(file, name, at) {
                    if search.visit(module, span) {
                        let inner = match value {
                            RouterValue::Name(name) => std::slice::from_ref(name),
                            RouterValue::Call { arguments, .. }
                            | RouterValue::CallAttribute { arguments, .. } => arguments,
                            RouterValue::Expression(names) => names,
                        };
                        self.mentioned_in(module, inner, span, search);
                    }
                    break;
                }
            }
        }
    }

    /// The `return`s of the project function `callee` names.
    fn returns_of(
        &self,
        file: &'a FileAnalysis,
        callee: &str,
        at: Span,
    ) -> Vec<(&'a FileAnalysis, &'a RouterReturn)> {
        let Bound::Module(module, name) = self.bind(file, callee, at) else {
            return Vec::new();
        };
        let scopes = self.scopes(module);
        let symbol = scopes.module.get(name.as_str()).copied().flatten();
        symbol
            .and_then(|s| scopes.returns.get(&s.span))
            .into_iter()
            .flatten()
            .map(|r| (module, *r))
            .collect()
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
        let scopes = self.scopes(file);
        for function in scopes.functions.around(at) {
            if scopes.globals.contains(&(function, root)) {
                break;
            }
            let id = RouterId {
                file: file.path.clone(),
                name: root.to_owned(),
                scope: Some(function),
            };
            let declared = self.declared.contains_key(&id);
            let bindings = scopes.bindings(Some(function), root);
            let defined = scopes.defined.contains(&(function, root));
            if declared || !bindings.is_empty() || defined {
                return match bindings {
                    _ if root != name => Bound::Unknown, // an attribute of an object
                    _ if declared => Bound::Router(id),
                    [only] if !defined => Bound::Local(id, Some(*only)),
                    _ => Bound::Local(id, None),
                };
            }
            if scopes.imported.contains(&(function, root)) {
                // The import wins over a module-level binding of the name,
                // which is what the module's lookup would answer with.
                if scopes.module.contains_key(root) {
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
        let Some(class) = self.class_of(file, at) else {
            return Bound::Unknown;
        };
        if attribute.contains('.') {
            return Bound::Unknown;
        }
        self.held_by(file, class, attribute).map_or_else(
            || {
                let id = RouterId {
                    file: file.path.clone(),
                    name: format!("self.{attribute}"),
                    scope: Some(class),
                };
                Bound::Local(id, None)
            },
            Bound::Router,
        )
    }

    /// The router instances of `class` hold as `attribute`: one a method
    /// assigns to `self`, or one the class body declares.
    fn held_by(&self, file: &FileAnalysis, class: Span, attribute: &str) -> Option<RouterId> {
        let id = RouterId {
            file: file.path.clone(),
            name: format!("self.{attribute}"),
            scope: Some(class),
        };
        if self.declared.contains_key(&id) {
            return Some(id);
        }
        file.routers
            .iter()
            .any(|r| {
                r.name == attribute
                    && self.class_of(file, r.span) == Some(class)
                    && self.function_of(file, r.span).is_none()
            })
            .then(|| RouterId::module(&file.path, attribute))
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
        let mut placed: HashMap<_, Option<RouterId>> = HashMap::new();
        for route in &file.routes {
            let Some(receiver) = &route.receiver else {
                continue;
            };
            let router_name = is_router_name(receiver) && !is_applications_router(file, receiver);
            let place = (
                names.function_of(file, route.span),
                names.class_of(file, route.span),
                receiver.as_str(),
            );
            // One name means one thing throughout a function.
            if let Some(same) = placed.get(&place) {
                if let Some(id) = same {
                    found.insert(route.span, RouterId::clone(id));
                }
                continue;
            }
            placed.insert(place, None);
            let (id, refused) = match names.locate(file, receiver, route.span, 0) {
                Located::At(id) => (id, false),
                Located::Returned { router, variable } => (variable.unwrap_or(router), true),
                Located::Opaque { id, kind, .. } => {
                    let local = id.scope.is_some();
                    let refused = match kind {
                        Kind::Router => true,
                        Kind::Other => false,
                        Kind::Unsaid => local && router_name,
                    };
                    (id, refused)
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
                placed.insert(place, Some(id.clone()));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Spans compared indexing one file of `n` factories, each with an
    /// application and a router of the same names, a route on each and an
    /// inclusion.
    fn work(n: usize) -> usize {
        let mut source = String::from("from fastapi import APIRouter, FastAPI\n");
        for i in 0..n {
            source.push_str("def create_");
            source.push_str(&i.to_string());
            source.push_str(
                "():\n    app = FastAPI()\n    r = APIRouter(prefix='/r')\n    @app.get('/a')\n    def a(): ...\n    @r.get('/b')\n    def b(): ...\n    app.include_router(r)\n    return app\n",
            );
        }
        let file = cartograph_parser::Analyzer::new()
            .expect("grammars load")
            .analyze_source("app/main.py", &source)
            .expect("the source parses");
        let files = [file];
        let modules = ModuleIndex::build(&files);
        SPANS_COMPARED.with(|v| v.set(0));
        let index = RouterIndex::build(&files, &modules);
        assert_eq!(index.len(), 2 * n);
        for route in &files[0].routes {
            let prefix = index
                .prefix_for_route("app/main.py", route)
                .and_then(PrefixResolution::known);
            assert!(matches!(prefix, Some("" | "/r")), "{prefix:?}");
        }
        SPANS_COMPARED.with(std::cell::Cell::get)
    }

    #[test]
    fn scope_lookups_grow_with_the_functions_not_with_their_square() {
        let (small, large) = (work(100), work(400));
        assert!(small > 0);
        // Four times the functions, four times the work; looking through
        // every function for each name takes sixteen times it at least.
        assert!(
            large <= small * 5,
            "{small} spans compared for 100 functions, {large} for 400"
        );
    }
}
