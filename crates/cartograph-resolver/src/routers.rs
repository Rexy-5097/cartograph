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
//! A prefix that is not known, a router included in more than one parent, an
//! inclusion cycle, and a receiver that names no router this project declares.
//! Each produces [`PrefixResolution::Unresolved`] or
//! [`PrefixResolution::Ambiguous`]. A setting's default can supply a
//! candidate for review, but an unresolved mount can never create an edge.
//!
//! A prefix is known when it is a string literal or a name that one stands for:
//! see [`prefix`] (issue #328).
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
//!
//! An import whose module name matches several project files is not one from
//! outside the project (issues #253 and #254). It names one router of those
//! files, so each it may name is refused unless it is mounted elsewhere, and
//! no other router is.
//!
//! # Flask blueprints
//!
//! A blueprint is a router too, and `register_blueprint` mounts it (issue
//! #285), with two differences. The `url_prefix` of a registration replaces
//! the blueprint's own rather than going before it. And what registers it is
//! nearly always handed to a function, `def init_app(app)`, so a parent that is
//! not found is taken for the application when it is named as one; a parent
//! that may be another blueprint refuses.
//!
//! # django-ninja
//!
//! A `NinjaAPI` is mounted by a Django URL conf, `path("api/", api.urls)`, and
//! its `add_router("/x", router)` adds routers (issue #262). Neither is served
//! until then, so one with no mount in sight is unresolved: see
//! [`compose_ninja`].
//!
//! # flask-restx
//!
//! An `Api` puts its prefix, and the path of a `Namespace`, before its routes
//! (issue #326). It is made on an application or a blueprint, whose prefix goes
//! before that: see [`restx`].

mod levels;
mod prefix;
mod restx;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_core::PrefixDefault;
use cartograph_parser::model::{
    CallSite, Callee, FileAnalysis, NamedImport, RouteDeclarationStyle, RouteObservation,
    RouterArguments, RouterBinding, RouterBindingSource, RouterDeclaration, RouterInclusion,
    RouterReturn, RouterValue, Span, Symbol, SymbolKind, UrlObservation,
};

use crate::dispatch::{Choice, Place, Step};
use crate::handlers::{is_literal, package_rebinding};
use crate::imports::{ModuleIndex, PythonModule, Resolution};
use crate::urlconf::UrlConfIndex;

use self::levels::Levels;
pub(crate) use self::levels::{Holds, LevelOf};
use self::prefix::{Doubts, Given as GivenPrefix, ModuleValues, Stated, Writes, add_defaults};
use self::restx::{Restx, RestxMounts, compose_restx, declarations, is_restx_class};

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
        /// The defaults it holds with (#328). Empty when the code proves it.
        rests_on: Vec<PrefixDefault>,
    },
    /// A prefix exists somewhere in the chain and could not be read.
    Unresolved {
        /// Why, for the record.
        reason: String,
        /// What the prefix is known to end with, which is served after the part
        /// that is not known: the `/users` of `APIRouter(prefix="/users")`.
        /// Empty when nothing of it is known.
        ends_with: String,
    },
    /// The router is mounted in more than one place.
    Ambiguous {
        /// How many distinct parents claim it.
        parents: usize,
    },
}

impl PrefixResolution {
    /// One that is not known, and `reason`.
    pub(crate) fn unresolved(reason: String) -> Self {
        Self::Unresolved {
            reason,
            ends_with: String::new(),
        }
    }

    /// One that is not known, with `inner` after it, put together by `join`. An
    /// `inner` that is not known either, `None`, or that is only a default,
    /// leaves nothing known of the end.
    fn followed_by(self, inner: Option<GivenPrefix<'_>>, join: fn(&str, &str) -> String) -> Self {
        match self {
            Self::Unresolved { reason, ends_with } => Self::Unresolved {
                reason,
                ends_with: inner
                    .filter(|inner| inner.rests_on.is_empty())
                    .map(|inner| join(&ends_with, inner.text()))
                    .unwrap_or_default(),
            },
            known => known,
        }
    }

    /// The prefix, when it is known.
    #[must_use]
    pub fn known(&self) -> Option<&str> {
        match self {
            Self::Known { prefix, .. } => Some(prefix),
            _ => None,
        }
    }

    /// The defaults the prefix rests on. None when the code proves it, and when
    /// it is not known.
    #[must_use]
    pub fn rests_on(&self) -> &[PrefixDefault] {
        match self {
            Self::Known { rests_on, .. } => rests_on,
            _ => &[],
        }
    }

    /// Whether the code proves that there is no prefix.
    fn is_none(&self) -> bool {
        self.known() == Some("") && self.rests_on().is_empty()
    }

    /// Whether the two are known to be the same prefix.
    fn agrees_with(&self, other: &Self) -> bool {
        self.known().is_some() && self.known() == other.known()
    }

    /// A phrase for an edge's evidence. Never contains source text.
    #[must_use]
    pub fn explain(&self) -> String {
        match self {
            Self::Known { prefix, chain, .. } if chain.is_empty() => {
                format!("router prefix {prefix:?}")
            }
            Self::Known { prefix, chain, .. } => {
                format!("composed prefix {prefix:?} from {}", chain.join(" → "))
            }
            Self::Unresolved { reason, .. } => format!("prefix not composed: {reason}"),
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
// Independent facts, not a state.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Declared {
    /// The prefix its constructor is given.
    prefix: Stated,
    /// Why the router's own prefix is another one, or not known.
    unreadable: Option<&'static str>,
    /// Whether that is said of the prefix only, which a blueprint's
    /// registration may replace.
    only_prefix_unread: bool,
    /// Whether this is a Flask blueprint; see [`compose_blueprint`].
    blueprint: bool,
    /// Whether this is an application, `FastAPI`'s or Flask's. One is never the
    /// child of an `include_router`, so it is not suspected of being an
    /// unidentified one, and it is a root wherever it is built.
    application: bool,
    /// How the framework it is of chooses between its routes, when it is one
    /// this analysis knows by its constructor.
    choice: Option<Choice>,
    /// Whether its class is Flask's, Quart's or `FastAPI`'s own.
    plain: bool,
    /// Whether this is django-ninja's, an API or a router; see
    /// [`compose_ninja`].
    ninja: Option<Ninja>,
    /// Whether this is flask-restx's; see [`compose_restx`].
    restx: Option<Restx>,
}

impl Declared {
    /// The router's own prefix, or why it is not known. See [`Stated::read`].
    fn own_prefix(&self, trusting: bool) -> Result<GivenPrefix<'_>, String> {
        if let Some(reason) = self.unreadable {
            return Err(reason.to_owned());
        }
        self.prefix
            .read(trusting)
            .map_err(|why| format!("has a prefix {why}"))
    }

    /// The same router built again, `other`, when the two differ in nothing but
    /// what a prefix that is no literal says.
    fn differs_by_its_prefix_only(&self, other: &Self) -> bool {
        let without = |this: &Self| Self {
            prefix: Stated::default(),
            ..this.clone()
        };
        self.prefix.written && other.prefix.written && without(self) == without(other)
    }
}

/// What a django-ninja object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ninja {
    Api,
    Router,
}

/// Where django-ninja adds a router: the parent, when it is known, and the
/// prefix.
type NinjaMount = (Option<RouterId>, Stated);

/// Where a router is mounted.
#[derive(Debug, Clone)]
struct Mount {
    parent: RouterId,
    /// The prefix stated at the inclusion site.
    prefix: Stated,
    /// The inclusion itself, among those of its file.
    step: Step,
}

/// An `include_router` whose router is not identified: it may be any.
#[derive(Debug)]
struct UnidentifiedMount {
    /// What it is included in, where that is known.
    parent: Option<RouterId>,
    file: String,
    line: u32,
}

/// The mounts each router may have, through an import that matches several
/// files.
type PossibleMounts = HashMap<RouterId, Vec<PossibleMount>>;

/// Whether an inclusion may add a prefix of its own, and the parent, when that
/// is identified.
type PossibleMount = (Option<RouterId>, bool);

fn possible_mount(
    parent: Option<RouterId>,
    inclusion: &RouterInclusion,
    prefix: &Stated,
) -> PossibleMount {
    // An empty `url_prefix` still replaces the blueprint's own.
    let replaces = inclusion.registers_blueprint && prefix.is_given();
    (parent, replaces || !prefix.adds_nothing())
}

/// Notes that `mount` may be of any of `children`, and gives those of them that
/// are not built as routers.
fn mount_one_of(
    children: Vec<Located>,
    mount: &PossibleMount,
    possible: &mut PossibleMounts,
) -> Vec<RouterId> {
    let mut unrecognised = Vec::new();
    for child in children {
        let (router, not_built) = child.mounted();
        unrecognised.extend(not_built);
        if let Some(id) = router {
            possible.entry(id).or_default().push(mount.clone());
        }
    }
    unrecognised
}

/// How deep an inclusion chain may go before it is treated as a cycle.
const MAX_INCLUSION_DEPTH: usize = 12;

/// What [`compose`] reads: the routers and every mount recorded between them.
struct Mounts {
    declared: HashMap<RouterId, Declared>,
    parents: HashMap<RouterId, Vec<Mount>>,
    /// Inclusions of a router under a parent this analysis cannot identify,
    /// counted per router.
    unknown_parents: HashMap<RouterId, usize>,
    /// Inclusions whose child's import matches more than one project file, by
    /// each router it may be.
    possible: PossibleMounts,
    /// Each `include_router` that names a child this analysis cannot identify,
    /// which may be any router not visibly mounted.
    unidentified_children: Vec<UnidentifiedMount>,
    /// The same for a `register_blueprint` that may move what it registers,
    /// and the blueprints. One that adds no prefix, on an application, leaves
    /// whichever it registers at its own.
    unidentified_blueprint: bool,
    /// Where each django-ninja API is mounted, by the URL confs.
    ninja_apis: HashMap<RouterId, PrefixResolution>,
    /// Where each django-ninja router is added.
    ninja_parents: HashMap<RouterId, Vec<NinjaMount>>,
    /// Where each flask-restx object is made or added.
    restx: RestxMounts,
    /// Whether a default that may not hold is taken for the prefix, for a
    /// candidate that is only shown.
    trusting: bool,
    /// What each blueprint composes to, by how deep in a chain it was asked:
    /// blueprints that each register several others are met many times.
    composed: RefCell<HashMap<(RouterId, usize), PrefixResolution>>,
}

/// Every router the project declares, and the prefix each composes to.
pub struct RouterIndex {
    prefixes: HashMap<RouterId, PrefixResolution>,
    defaults: HashMap<RouterId, PrefixResolution>,
    /// The router each route is registered on, by the route's file and span:
    /// one name may mean different routers in two functions of a file (issue
    /// #251), or a router declared in another (issue #201). Several when the
    /// receiver is a parameter that calls give routers with different prefixes.
    routes: HashMap<String, HashMap<Span, Vec<RouterId>>>,
    /// The URL-conf entries that mount a django-ninja API, by file.
    url_mounts: HashMap<String, HashSet<Span>>,
    /// The routers of Flask's and `FastAPI`'s own classes.
    plain: HashSet<RouterId>,
    /// Where each route stands among those of its application, by file.
    places: HashMap<String, HashMap<Span, Place>>,
    /// The `dependencies=` that hold for each endpoint (#318).
    levels: Levels,
}

/// Notes each router mounted at the root of something not identified that is
/// mounted elsewhere too: it is served at two paths.
fn served_twice(
    at_a_root: Vec<RouterId>,
    parents: &HashMap<RouterId, Vec<Mount>>,
    unknown_parents: &mut HashMap<RouterId, usize>,
) {
    for child in at_a_root.into_iter().filter(|c| parents.contains_key(c)) {
        *unknown_parents.entry(child).or_default() += 1;
    }
}

impl RouterIndex {
    /// Builds the index from an analysed project.
    #[must_use]
    pub fn build(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Self {
        let names = Names::new(files, modules);

        // Who includes whom. A name at an inclusion site is resolved through
        // that file's imports, so `authenticated_router.include_router(
        // assets_router)` finds the assets_router declared in another module.
        let mut parents: HashMap<RouterId, Vec<Mount>> = HashMap::new();
        let (mut unknown_parents, mut possible) = names.wrapped();
        // Included, but not built by a constructor recognised as a router.
        let mut unrecognised: HashSet<RouterId> = HashSet::new();
        let (mut unidentified_children, mut unidentified_blueprint) = (Vec::new(), false);
        // Applications known only by the name another of the file has, and those
        // mounted at the root of something that is not identified.
        let (mut same_named, mut at_a_root) = (Vec::new(), Vec::new());
        let (ninja_apis, url_mounts) = ninja_apis(&names, files, modules);
        let ninja_parents = names.ninja_parents(&mut unrecognised);
        let restx = names.restx_mounts(&mut unrecognised, &mut same_named);
        for file in files {
            for inclusion in inclusions(file) {
                let child = names.child(file, inclusion);
                if inclusion.mounts_application && !names.is_mounted_application(&child) {
                    continue;
                }
                let in_test = is_test_path(&file.path);
                // A test app mounting a production router is not evidence
                // about its deployed path. Do not mix these two contexts.
                if in_test && !child.id().is_some_and(|id| is_test_path(&id.file)) {
                    continue;
                }
                let prefix = names.prefix_of(file, inclusion);
                let (parent, moves) = names.mounted_on(file, inclusion, &prefix);
                if let Some(parent) = &parent {
                    if inclusion.registers_blueprint && !names.declared.contains_key(parent) {
                        same_named.push(parent.clone());
                    }
                }
                if moves && !in_test && child.may_be_unidentified() {
                    if inclusion.registers_blueprint {
                        unidentified_blueprint = true;
                    } else {
                        unidentified_children.push(UnidentifiedMount {
                            parent: parent.clone(),
                            file: file.path.clone(),
                            line: inclusion.span.start_line,
                        });
                    }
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
                    Located::Opaque { id, .. } => {
                        unrecognised.insert(id);
                        continue;
                    }
                    // A router from a package this project does not contain
                    // serves no route this analysis observes. One that is not
                    // identified is noted above.
                    Located::External | Located::Unknown | Located::Unbound => continue,
                    // One of these is mounted here, and which is not known.
                    Located::OneOf(children) => {
                        let mount = possible_mount(parent, inclusion, &prefix);
                        unrecognised.extend(mount_one_of(children, &mount, &mut possible));
                        continue;
                    }
                };
                let Some(parent) = parent else {
                    // `Starlette().mount("/", app)` leaves it at its own path.
                    if is_mount_at_the_root(file, inclusion, &prefix) {
                        at_a_root.push(child);
                        continue;
                    }
                    *unknown_parents.entry(child).or_default() += 1;
                    continue;
                };
                if !names.declared.contains_key(&parent) {
                    same_named.push(parent.clone());
                }
                let mount = Mount {
                    parent,
                    prefix,
                    step: names.step(file, inclusion.span),
                };
                parents.entry(child).or_default().push(mount);
            }
        }

        served_twice(at_a_root, &parents, &mut unknown_parents);

        let mut mounts = Mounts {
            declared: with_applications(names.declared.clone(), same_named),
            parents,
            unknown_parents,
            possible,
            unidentified_children,
            unidentified_blueprint,
            ninja_apis,
            ninja_parents,
            restx,
            trusting: false,
            composed: RefCell::default(),
        };
        let mut prefixes = compose_all(&mounts, unrecognised);
        let conditional = conditional_prefixes(&mut mounts, &prefixes);

        let routes = receivers(&names, &mut prefixes);
        Self {
            places: places(&names, &mounts, &routes),
            levels: Levels::build(&names, &mounts),
            plain: plain_routers(&names),
            routes,
            prefixes,
            defaults: conditional,
            url_mounts,
        }
    }

    /// Whether the URL-conf entry `route` in `file` mounts a django-ninja API,
    /// `path("api/", api.urls)`, and so is no route itself (issue #262).
    #[must_use]
    pub fn is_ninja_mount(&self, file: &str, route: &RouteObservation) -> bool {
        self.url_mounts
            .get(file)
            .is_some_and(|mounts| mounts.contains(&route.span))
    }

    /// The composed prefix of the router bound to `name` at `file`'s module
    /// scope.
    #[must_use]
    pub fn prefix_for(&self, file: &str, name: &str) -> Option<&PrefixResolution> {
        self.prefixes.get(&RouterId::module(file, name))
    }

    /// The composed prefixes for a route declared in `file`, one for each
    /// path it is served at. None when its receiver is no router known here.
    ///
    /// Its receiver may be declared in `file`, at module scope or in a
    /// function around the route, imported into it, or a parameter. One
    /// decorator on a parameter serves a path for every router the function is
    /// called with.
    pub fn prefixes_for_route(
        &self,
        file: &str,
        route: &RouteObservation,
    ) -> impl Iterator<Item = &PrefixResolution> {
        self.routers_of(file, route)
            .iter()
            .filter_map(|id| self.prefixes.get(id))
    }

    /// Where a route declared in `file` stands among those of its application
    /// (#323), when that is known.
    #[must_use]
    pub fn place_of(&self, file: &str, route: &RouteObservation) -> Option<&Place> {
        self.places.get(file)?.get(&route.span)
    }

    /// Whether a route declared in `file` that is given no methods serves `GET`
    /// alone (#343): it is on an object of Flask's or `FastAPI`'s own classes. A
    /// class derived from them may have another default.
    #[must_use]
    pub fn defaults_to_get(&self, file: &str, route: &RouteObservation) -> bool {
        let on = self.routers_of(file, route);
        !on.is_empty() && on.iter().all(|id| self.plain.contains(id))
    }

    /// The prefix as a default gives it that may not hold, for refused
    /// candidates only.
    #[must_use]
    pub fn conditional_prefix_for_route(
        &self,
        file: &str,
        route: &RouteObservation,
    ) -> Option<&PrefixResolution> {
        match self.routers_of(file, route) {
            [only] => self.defaults.get(only),
            _ => None,
        }
    }

    fn routers_of(&self, file: &str, route: &RouteObservation) -> &[RouterId] {
        self.routes
            .get(file)
            .and_then(|routes| routes.get(&route.span))
            .map(Vec::as_slice)
            .unwrap_or_default()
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

/// Whether an inclusion mounts an application at the root of what is not itself
/// mounted under a path in the same file.
fn is_mount_at_the_root(file: &FileAnalysis, inclusion: &RouterInclusion, prefix: &Stated) -> bool {
    let parent_is_mounted = || {
        let mut others = file.router_inclusions.iter();
        others.any(|other| other.mounts_application && other.child == inclusion.parent)
    };
    inclusion.mounts_application && prefix.adds_nothing() && !parent_is_mounted()
}

/// The `include_router` and `register_blueprint` calls in `file`. The other
/// libraries' are read by [`Names::ninja_parents`] and [`Names::restx_mounts`].
fn inclusions(file: &FileAnalysis) -> impl Iterator<Item = &RouterInclusion> {
    let all = file.router_inclusions.iter();
    all.filter(|i| !i.adds_ninja_router && !i.adds_namespace)
}

/// `declared`, and the applications known only by the name another of the file
/// has.
fn with_applications(
    mut declared: HashMap<RouterId, Declared>,
    same_named: Vec<RouterId>,
) -> HashMap<RouterId, Declared> {
    for id in same_named {
        declared.entry(id).or_insert(Declared {
            application: true,
            ..Declared::default()
        });
    }
    declared
}

/// The prefix of every router declared, and none for those that are
/// `unrecognised`: included, but not built by a constructor of a router.
fn compose_all(
    mounts: &Mounts,
    unrecognised: HashSet<RouterId>,
) -> HashMap<RouterId, PrefixResolution> {
    let mut prefixes = HashMap::new();
    for id in mounts.declared.keys() {
        let resolution = compose(id, mounts, &mut HashSet::new(), 0);
        prefixes.insert(id.clone(), resolution);
    }
    // Mounted somewhere, so its routes are not served at their own paths, and
    // its prefix is unknown because nothing declares one.
    for id in unrecognised {
        let reason = format!("`{}` is included but not built as a router", id.name);
        prefixes.insert(id, PrefixResolution::unresolved(reason));
    }
    prefixes
}

/// The prefixes that defaults which may not hold would give the routers whose
/// own is not known: `settings.API` when a validator is on it.
///
/// Composed in a separate pass. They only provide review candidates, never an
/// eligible route or an accepted graph edge.
fn conditional_prefixes(
    mounts: &mut Mounts,
    prefixes: &HashMap<RouterId, PrefixResolution>,
) -> HashMap<RouterId, PrefixResolution> {
    mounts.trusting = true;
    mounts.composed.get_mut().clear();
    let unknown = prefixes
        .iter()
        .filter(|(id, known)| known.known().is_none() && mounts.declared.contains_key(id));
    let conditional = unknown
        .map(|(id, _)| (id.clone(), compose(id, mounts, &mut HashSet::new(), 0)))
        .filter(|(_, candidate)| candidate.known().is_some())
        .collect();
    mounts.trusting = false;
    mounts.composed.get_mut().clear();
    conditional
}

/// How many aliases, helper calls and attribute lookups one name is followed
/// through.
const MAX_VALUE_HOPS: usize = 8;

/// Reads the names at inclusion sites and on decorators.
struct Names<'a> {
    files: &'a [FileAnalysis],
    modules: &'a ModuleIndex<'a>,
    declared: HashMap<RouterId, Declared>,
    /// Whether the project imports flask-restx.
    uses_restx: bool,
    /// Each file's facts by scope, sorted out when first asked for.
    scopes: HashMap<&'a str, OnceCell<FileScopes<'a>>>,
    /// The name of every function and method outside test files.
    functions: OnceCell<HashSet<&'a str>>,
    /// Every use of a function, by the name it is declared under. Sorted out
    /// when a route is first found on a parameter.
    uses: OnceCell<Uses<'a>>,
    /// The routers each parameter is given, once worked out.
    given: RefCell<HashMap<RouterId, Given>>,
    /// What each use of a method is on, by its file and place.
    objects: RefCell<HashMap<(&'a str, Span), Object<'a>>>,
    /// What [`Self::rebinding`] answered.
    rebindings: RefCell<Rebindings<'a>>,
    /// What [`Self::reading`] answered.
    readings: RefCell<Readings<'a>>,
    /// What each module gives its names, for the prefixes that name them.
    module_values: RefCell<HashMap<&'a str, Rc<ModuleValues<'a>>>>,
    /// Every attribute that is set, sorted out when a prefix is first read.
    writes: OnceCell<Writes<'a>>,
    /// What the attributes of settings were found to be changed by.
    doubts: RefCell<Doubts<'a>>,
    /// How many names were looked up for the prefix that is being read.
    steps: Cell<usize>,
}

/// A package that binds a name an import takes from it, or none, by the
/// importing file, the package as it is written there, and the name.
type Rebindings<'a> = HashMap<(&'a str, &'a str, &'a str), Option<&'a FileAnalysis>>;

/// Every [`Use`], by what it may be of.
#[derive(Default)]
struct Uses<'a> {
    by_name: HashMap<&'a str, Vec<Use<'a>>>,
    /// Those in a function that defines the name itself, by file, function
    /// and name: `add` in each of many factories is another function.
    nested: HashMap<(&'a str, Span, &'a str), Vec<Use<'a>>>,
}

/// A use of something that may be a function.
#[derive(Clone, Copy)]
struct Use<'a> {
    file: &'a FileAnalysis,
    at: Span,
    how: UseOf<'a>,
}

#[derive(Clone, Copy)]
enum UseOf<'a> {
    /// `register(app)`, `crud.register(app)`.
    Call(&'a CallSite),
    /// `Users().register(app)`: the call at this span is called on.
    Chained(Span),
    /// `HOOKS = [register]`: this name.
    Value(&'a str),
}

/// What the calls of a function pass as one of its parameters.
#[derive(Debug, Clone, Default)]
struct Given {
    /// The routers and applications passed.
    routers: Vec<RouterId>,
    /// Whether something else may be: a call is not read, or none is seen.
    unread: bool,
}

/// What a method is called on, or taken from.
#[derive(Clone, Copy)]
enum Object<'a> {
    /// `self`, in this class of the file.
    Own(&'a str, Option<Span>),
    /// An instance of this class, declared in this file.
    Instance(&'a str, &'a Symbol),
    /// Something from outside the project, or no object at all.
    Foreign,
    /// Something this analysis cannot follow.
    Unknown,
}

/// Whether a use is of the function asked about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Same {
    Yes,
    No,
    /// It may be.
    Unsure,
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
    /// What each file an import's module name matches binds the name to.
    /// `Unknown` is among them when that is not all of them.
    OneOf(Vec<Bound<'a>>),
    /// A name imported from a module this project does not contain.
    External,
    /// Bound, but by something this analysis cannot follow: two imports that
    /// disagree, an attribute of an object.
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
    /// What the name refers to in each file its import may mean.
    OneOf(Vec<Located>),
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

    /// The declared router an inclusion of this mounts, and the binding it
    /// mounts that no declaration names.
    fn mounted(self) -> (Option<RouterId>, Option<RouterId>) {
        match self {
            Self::At(id) => (Some(id), None),
            Self::Returned { router, variable } => (Some(router), variable),
            Self::Opaque { id, .. } => (None, Some(id)),
            _ => (None, None),
        }
    }

    /// Whether this may be any router the project declares.
    fn is_unidentified(&self) -> bool {
        matches!(
            self,
            Self::Opaque { suspect: true, .. } | Self::Unknown | Self::Unbound
        )
    }

    /// The same, or one of several readings is.
    fn may_be_unidentified(&self) -> bool {
        match self {
            Self::OneOf(readings) => readings.iter().any(Self::is_unidentified),
            one => one.is_unidentified(),
        }
    }

    /// One reading, or every one of several, without nesting.
    fn one_of(all: impl IntoIterator<Item = Self>) -> Self {
        let mut flat = Vec::new();
        for located in all {
            match located {
                Self::OneOf(inner) => flat.extend(inner),
                located => flat.push(located),
            }
        }
        Self::OneOf(flat)
    }
}

/// Whether an object no declaration names is a router, as far as is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Its class or its annotation says so: a router, or a blueprint.
    Router,
    /// It is an instance of a library class not named as a router: aiohttp's
    /// `RouteTableDef`.
    Other,
    /// Nothing says.
    Unsaid,
}

/// The routers found so far, by their place in [`Readings::routers`], and the
/// names, assignments and `return`s looked into.
#[derive(Default)]
struct Mentions<'a> {
    found: HashSet<usize>,
    /// Those only reached through an import that matches several files.
    possible: HashSet<usize>,
    /// Whether the search has gone through such an import.
    doubtful: bool,
    /// Kept apart by `doubtful`: a statement reached both ways counts as both.
    seen: HashSet<(&'a str, Span, bool)>,
    /// The readings already added, kept apart in the same way.
    asked: HashSet<(usize, bool)>,
}

impl<'a> Mentions<'a> {
    /// Whether this is the first look at the statement at `span`.
    fn visit(&mut self, file: &'a FileAnalysis, span: Span) -> bool {
        self.seen.insert((&file.path, span, self.doubtful))
    }

    fn add(&mut self, router: usize) {
        if self.doubtful {
            self.possible.insert(router);
        } else {
            self.found.insert(router);
        }
    }
}

/// What each name handed to a call means, worked out once.
///
/// In `VersionedRouter(VersionedRouter(items.router))` each call is handed
/// what the calls in it are, so working a name out at every mention took time
/// growing with the square of the depth.
#[derive(Default)]
struct Readings<'a> {
    /// A name means the same everywhere directly in one function, and
    /// `self.router` in one class: each file, function and class, by its
    /// place in `names`.
    places: HashMap<(&'a str, Option<Span>, Option<Span>), usize>,
    /// The names read in each place, by their place in `all`.
    names: Vec<HashMap<&'a str, usize>>,
    all: Vec<Rc<[Handed<'a>]>>,
    /// Every router any of them hands on, and the place of each.
    routers: Vec<RouterId>,
    numbered: HashMap<RouterId, usize>,
}

impl Readings<'_> {
    fn number(&mut self, id: RouterId) -> usize {
        let next = self.routers.len();
        *self.numbered.entry(id).or_insert_with_key(|id| {
            self.routers.push(id.clone());
            next
        })
    }
}

/// One thing a name handed to a call hands on.
struct Handed<'a> {
    what: HandedOn<'a>,
    /// Whether an import that matches several files is what says so.
    doubtful: bool,
}

enum HandedOn<'a> {
    /// The router at this place in [`Readings::routers`].
    Router(usize),
    /// Whatever the value assigned here names.
    Assigned(&'a FileAnalysis, &'a RouterValue, Span),
}

/// What a call produces.
enum Called {
    /// A declared router.
    Router(RouterId),
    /// An object no declaration names.
    Fresh(Kind),
    /// What each function an ambiguous import may name produces.
    OneOf(Vec<Called>),
    /// Something this analysis cannot follow.
    Unknown,
}

impl From<Located> for Called {
    /// What a function whose `return` is `located` produces.
    fn from(located: Located) -> Self {
        match located {
            Located::At(id) | Located::Returned { router: id, .. } => Self::Router(id),
            Located::Opaque {
                suspect: false,
                kind,
                ..
            } => Self::Fresh(kind),
            Located::External => Self::Fresh(Kind::Unsaid),
            Located::OneOf(all) => Self::OneOf(all.into_iter().map(Self::from).collect()),
            Located::Opaque { .. } | Located::Unknown | Located::Unbound => Self::Unknown,
        }
    }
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
    /// Every function and method, by where it is.
    symbols: HashMap<Span, &'a Symbol>,
    /// Functions and classes defined in a function.
    defined: HashSet<(Span, &'a str)>,
    /// How many symbols of any kind a function declares under each name.
    declared: HashMap<(Span, &'a str), usize>,
    /// Names imported in a function.
    imported: HashSet<(Span, &'a str)>,
    returns: HashMap<Span, Vec<&'a RouterReturn>>,
    /// The place of each parameter, by the span of its name.
    parameters: HashMap<Span, Option<usize>>,
    calls: HashMap<Span, &'a CallSite>,
    /// What each call passes, by the call.
    passed: HashMap<Span, &'a RouterArguments>,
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
        let mut symbols = HashMap::new();
        let mut defined = HashSet::new();
        let mut declared = HashMap::new();
        let mut module: HashMap<&str, Option<&Symbol>> = HashMap::new();
        for symbol in &file.symbols {
            if is_function(symbol.kind) {
                symbols.entry(symbol.span).or_insert(symbol);
            }
            if symbol.enclosing.is_none() {
                module
                    .entry(&symbol.name)
                    .and_modify(|only| *only = None)
                    .or_insert(Some(symbol));
            } else if let Some(function) = function_of(symbol.span) {
                let here = (function, symbol.name.as_str());
                if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Class) {
                    defined.insert(here);
                }
                *declared.entry(here).or_default() += 1;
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
            symbols,
            defined,
            declared,
            imported,
            returns,
            parameters: file
                .router_facts
                .parameters
                .iter()
                .map(|p| (p.span, p.position))
                .collect(),
            calls: file.calls.iter().map(|c| (c.span, c)).collect(),
            passed: file
                .router_facts
                .passed
                .iter()
                .map(|p| (p.call, p))
                .collect(),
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

/// Whether a name is one blueprints are given: `bp`, `auth_bp`,
/// `auth_blueprint`.
fn is_blueprint_name(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    last == "bp" || last.ends_with("_bp") || last.ends_with("blueprint")
}

/// Whether what blueprints are registered on is named as an application: `app`,
/// `self.app`, `current_app`, `flask_app`, or a call of a function that is,
/// `create_app(config)`.
fn is_application_name(name: &str) -> bool {
    let name = name.split('(').next().unwrap_or(name).trim_end();
    let last = name.rsplit('.').next().unwrap_or(name);
    last.ends_with("app") || last.ends_with("application") || matches!(last, "flask" | "server")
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
            uses_restx: restx::is_used(files),
            scopes: files
                .iter()
                .map(|f| (f.path.as_str(), OnceCell::new()))
                .collect(),
            functions: OnceCell::new(),
            uses: OnceCell::new(),
            given: RefCell::default(),
            objects: RefCell::default(),
            rebindings: RefCell::default(),
            readings: RefCell::default(),
            module_values: RefCell::default(),
            writes: OnceCell::new(),
            doubts: RefCell::default(),
            steps: Cell::new(0),
        };
        let mut declared: HashMap<RouterId, Declared> = HashMap::new();
        for file in files {
            let mut routers = declarations(file)
                .filter(|r| names.uses_restx || !r.flask_restx)
                .peekable();
            if routers.peek().is_none() {
                continue;
            }
            let scopes = names.scopes(file);
            let built: HashSet<(u32, u32)> = declarations(file).map(|r| start(r.span)).collect();
            for router in routers {
                let restx = if router.flask_restx {
                    let kind = names.restx_kind(file, router);
                    if kind.is_none() {
                        continue; // flask-smorest's `Api`, or any other class
                    }
                    kind
                } else {
                    None
                };
                let id = names.id_of(file, router);
                let scope = id.scope;
                let application = router.is_application();
                let sets_its_own = if restx.is_some() {
                    names.defines(file, router, &restx::PATH_MEMBERS)
                } else {
                    router.is_blueprint() && names.defines(file, router, &["__init__"])
                };
                // `if router is None: router = APIRouter()`: which of the two
                // the function goes on to use is decided when it runs.
                let rebound = !application
                    && scope.is_some()
                    && scopes
                        .bindings(scope, &router.name)
                        .iter()
                        .any(|b| !built.contains(&start(b.span)));
                let mut this = Declared {
                    prefix: names.prefix_of_router(file, router, restx),
                    unreadable: if rebound {
                        Some("is bound more than once in the function that builds it")
                    } else if sets_its_own {
                        Some("is built by a class of this project, which may set its prefix")
                    } else {
                        None
                    },
                    only_prefix_unread: !rebound && sets_its_own,
                    blueprint: router.is_blueprint(),
                    application,
                    choice: choice_of(router),
                    plain: names.is_built_by_the_framework(file, router),
                    ninja: if router.is_ninja_api() {
                        Some(Ninja::Api)
                    } else {
                        is_ninjas(file, &router.constructor).then_some(Ninja::Router)
                    },
                    restx,
                };
                match declared.get(&id) {
                    Some(other) if *other == this => {}
                    Some(other) if this.differs_by_its_prefix_only(other) => {
                        this.prefix = Stated::that_differs();
                    }
                    Some(_) => {
                        this.unreadable = Some("is built more than once, differently");
                        this.only_prefix_unread = false;
                    }
                    None => {}
                }
                declared.insert(id, this);
            }
        }
        names.declared = declared;
        names
    }

    /// Where `router`, which `file` declares, is known by.
    fn id_of(&self, file: &FileAnalysis, router: &RouterDeclaration) -> RouterId {
        let function = self.function_of(file, router.span);
        let (name, scope) = if router.name.starts_with("self.") {
            (router.name.clone(), self.class_of(file, router.span))
        } else if let Some(class) = self
            .class_of(file, router.span)
            .filter(|_| router.flask_restx && function.is_none())
        {
            // `class UserDto: api = Namespace("user")`, of which a file may
            // have many under the one name.
            (format!("self.{}", router.name), Some(class))
        } else {
            let globals = &self.scopes(file).globals;
            let local = function.filter(|f| !globals.contains(&(*f, router.name.as_str())));
            (router.name.clone(), local)
        };
        RouterId {
            file: file.path.clone(),
            name,
            scope,
        }
    }

    /// Whether `router` is built by a class of the project that has, or
    /// inherits from another of the project's, one of `members`. With an
    /// `__init__`, `super().__init__(name, __name__, url_prefix="/api")` gives
    /// what it builds a prefix its caller does not state.
    fn defines(
        &self,
        file: &'a FileAnalysis,
        router: &RouterDeclaration,
        members: &[&str],
    ) -> bool {
        self.class_named(file, self.constructor_of(file, router), router.span)
            .is_some_and(|(module, class)| {
                self.ancestry(module, class).iter().any(|(module, class)| {
                    module.symbols.iter().any(|s| {
                        members.contains(&s.name.as_str())
                            && s.enclosing.as_deref() == Some(class.name.as_str())
                    })
                })
            })
    }

    /// The class of `router` as the file calls it: `kinds.ApiBlueprint`.
    fn constructor_of<'r>(&self, file: &'a FileAnalysis, router: &'r RouterDeclaration) -> &'r str
    where
        'a: 'r,
    {
        let assigned = self
            .scopes(file)
            .bindings(self.function_of(file, router.span), &router.name)
            .iter()
            .find(|b| start(b.span) == start(router.span))
            .and_then(|b| assigned(b));
        match assigned {
            Some((RouterValue::Call { callee, .. }, _)) => callee,
            _ => &router.constructor,
        }
    }

    /// Whether the class of `router` is seen to come from Flask, Quart or
    /// `FastAPI`. The name does not say so: a project has its own `Blueprint`,
    /// and Azure Functions has one whose routes take every method.
    fn is_built_by_the_framework(
        &self,
        file: &'a FileAnalysis,
        router: &RouterDeclaration,
    ) -> bool {
        let called = self.constructor_of(file, router);
        let (object, class) = called.rsplit_once('.').unwrap_or(("", called));
        let module = file.imports.iter().find_map(|import| {
            if object.is_empty() {
                let bound = |n: &&NamedImport| n.local.as_ref().unwrap_or(&n.imported) == class;
                import.named.iter().find(bound)?;
            } else if import.namespace_name.as_ref().unwrap_or(&import.specifier) != object {
                return None;
            }
            import.specifier.split('.').next()
        });
        matches!(module, Some("flask" | "quart" | "fastapi"))
            && matches!(
                router.constructor.as_str(),
                "FastAPI" | "APIRouter" | "Flask" | "Quart" | "Blueprint"
            )
    }

    /// `class` and every class of the project it inherits from.
    fn ancestry(
        &self,
        file: &'a FileAnalysis,
        class: &'a Symbol,
    ) -> Vec<(&'a FileAnalysis, &'a Symbol)> {
        let mut seen = HashSet::from([(file.path.as_str(), class.span)]);
        let mut found = vec![(file, class)];
        let mut next = 0;
        while let Some(&(file, class)) = found.get(next) {
            next += 1;
            for base in &class.bases {
                if let Some((module, base)) = self.class_named(file, base, class.span) {
                    if seen.insert((&module.path, base.span)) {
                        found.push((module, base));
                    }
                }
            }
        }
        found
    }

    /// Whether a class of the project inherits, through others of them or not,
    /// from one `is` says so of.
    fn inherits(
        &self,
        file: &'a FileAnalysis,
        class: &'a Symbol,
        is: fn(&FileAnalysis, &str) -> bool,
    ) -> bool {
        self.ancestry(file, class)
            .iter()
            .any(|(file, class)| class.bases.iter().any(|base| is(file, base)))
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

    /// The prefix the constructor of `router` is given.
    fn prefix_of_router(
        &self,
        file: &'a FileAnalysis,
        router: &RouterDeclaration,
        restx: Option<Restx>,
    ) -> Stated {
        let stated = self.stated(
            file,
            router.prefix.as_ref(),
            router.prefix_unresolved,
            router.prefix_expression.as_deref(),
            router.span,
        );
        if stated.written && restx == Some(Restx::Namespace) {
            // Without a path a namespace is served under its name.
            return stated.or_unknown_if_empty().trimmed();
        }
        stated
    }

    /// The prefix stated where a router is mounted.
    fn prefix_of(&self, file: &'a FileAnalysis, inclusion: &RouterInclusion) -> Stated {
        let stated = self.stated(
            file,
            inclusion.prefix.as_ref(),
            inclusion.prefix_unresolved,
            inclusion.prefix_expression.as_deref(),
            inclusion.span,
        );
        if stated.written && inclusion.mounts_application {
            return stated.trimmed();
        }
        stated
    }

    /// The statement `at` in `file`, among those that run with it.
    fn step(&self, file: &FileAnalysis, at: Span) -> Step {
        Step {
            file: file.path.clone(),
            scope: self.function_of(file, at),
            at,
            decorates: None,
        }
    }

    /// The class `at` is in, a method's body included.
    fn class_of(&self, file: &FileAnalysis, at: Span) -> Option<Span> {
        self.scopes(file).classes.around(at).next()
    }

    fn is_application(&self, id: &RouterId) -> bool {
        self.declared.get(id).is_some_and(|d| d.application)
    }

    /// Whether what `mount` is given is an application of this project (#343).
    fn is_mounted_application(&self, child: &Located) -> bool {
        match child {
            Located::At(id) | Located::Returned { router: id, .. } => self.is_application(id),
            _ => false,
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
            RouterValue::ImportPath(path) => {
                let found = path.rsplit_once('.').and_then(|(module, name)| {
                    match self.modules.python_module(module, &file.path) {
                        PythonModule::File(path) => Some((self.modules.file(&path)?, name)),
                        _ => None,
                    }
                });
                return found.map_or(Located::Unknown, |(module, name)| {
                    self.followed(module, self.bind_module(module, name), hops)
                });
            }
            RouterValue::Expression(_) => Called::Unknown,
        };
        self.produced(result, variable)
    }

    /// The router a call's result is, bound to `variable` if to anything.
    fn produced(&self, called: Called, variable: Option<RouterId>) -> Located {
        match (called, variable) {
            (Called::OneOf(all), variable) => Located::one_of(
                all.into_iter()
                    .map(|called| self.produced(called, variable.clone())),
            ),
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
        self.followed(file, self.bind(file, name, at), hops)
    }

    /// The router a name in `file` bound to `bound` refers to.
    fn followed(&self, file: &'a FileAnalysis, bound: Bound<'a>, hops: usize) -> Located {
        match bound {
            Bound::Router(id) => Located::At(id),
            Bound::OneOf(all) => {
                Located::one_of(all.into_iter().map(|b| self.followed(file, b, hops)))
            }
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
        if let Some(id) = self.restx_of_a_class(file, of, attribute, at) {
            return Some(Located::At(id));
        }
        if attribute == "router" {
            match self.locate(file, of, at, hops + 1) {
                Located::At(id) => return self.is_application(&id).then_some(Located::At(id)),
                Located::OneOf(all)
                    if all
                        .iter()
                        .all(|l| matches!(l, Located::At(id) if self.is_application(id))) =>
                {
                    return Some(Located::OneOf(all));
                }
                _ => {}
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
        self.assignment(file, self.bind(file, name, at))
    }

    fn assignment(
        &self,
        file: &'a FileAnalysis,
        bound: Bound<'a>,
    ) -> Option<(&'a FileAnalysis, &'a RouterValue, Span)> {
        match bound {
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
        let (module, class) = self.class_named(file, callee, at)?;
        Some((module, class.span))
    }

    fn class_named(
        &self,
        file: &'a FileAnalysis,
        callee: &str,
        at: Span,
    ) -> Option<(&'a FileAnalysis, &'a Symbol)> {
        let Bound::Module(module, name) = self.bind(file, callee, at) else {
            return None;
        };
        let symbol = self.scopes(module).module.get(name.as_str()).copied()??;
        (symbol.kind == SymbolKind::Class && symbol.decorators.is_empty())
            .then_some((module, symbol))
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
        if last.ends_with("Router")
            || is_blueprint_class(file, callee)
            || is_restx_class(file, callee)
        {
            return Called::Fresh(Kind::Router);
        }
        match self.bind(file, callee, at) {
            Bound::External if last.starts_with(char::is_uppercase) => Called::Fresh(Kind::Other),
            Bound::External => Called::Fresh(Kind::Unsaid),
            Bound::Module(module, name) => self.call_declared(module, &name, hops),
            Bound::OneOf(all) => Called::OneOf(
                all.into_iter()
                    .map(|bound| match bound {
                        Bound::Module(module, name) => self.call_declared(module, &name, hops),
                        _ => Called::Unknown,
                    })
                    .collect(),
            ),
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

    /// What calling the function or class `module` declares as `name`
    /// produces.
    fn call_declared(&self, module: &'a FileAnalysis, name: &str, hops: usize) -> Called {
        match self.scopes(module).module.get(name).copied() {
            Some(Some(symbol)) if symbol.kind == SymbolKind::Function => {
                self.returned(module, symbol, hops)
            }
            Some(Some(symbol)) if symbol.kind == SymbolKind::Class => {
                let router = symbol.bases.iter().any(|b| b.ends_with("Router"))
                    || self.inherits(module, symbol, is_blueprint_class)
                    || self.inherits(module, symbol, is_restx_class);
                Called::Fresh(if router { Kind::Router } else { Kind::Unsaid })
            }
            _ => Called::Unknown,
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
        // `return Api(app)`, which is declared where it is returned.
        let built_here = RouterId {
            file: file.path.clone(),
            name: "return".to_owned(),
            scope: Some(function.span),
        };
        if self.declared.contains_key(&built_here) {
            return Called::Router(built_here);
        }
        if let RouterValue::Call { callee, .. } = &first.value {
            return self.call(file, callee, first.span, hops + 1);
        }
        self.value(file, &first.value, first.span, None, hops + 1)
            .into()
    }

    /// How often each router is handed to code that mounts it under a path only
    /// that code knows: a router built from it, `VersionedRouter(items.router)`,
    /// or a call whose result is included. Those an ambiguous import may hand
    /// over are returned apart.
    fn wrapped(&self) -> (HashMap<RouterId, usize>, PossibleMounts) {
        let mut wrapped: HashMap<usize, usize> = HashMap::new();
        let mut possible: HashMap<usize, Vec<_>> = HashMap::new();
        for file in self.files {
            let in_test = is_test_path(&file.path);
            let counts = |router: &usize| {
                !in_test || is_test_path(&self.readings.borrow().routers[*router].file)
            };
            let built = file
                .routers
                .iter()
                .filter(|r| !r.is_application() && !r.is_blueprint())
                .map(|r| self.mentioned(file, &r.arguments, r.span));
            let included = file
                .router_inclusions
                .iter()
                // `WSGIMiddleware(flask_app)` is mounted at a known path, but
                // what it does with that application is not read.
                .filter(|i| !i.mounts_application && !i.adds_namespace)
                .map(|i| self.handed(file, &i.child_value, i.span));
            for search in built.chain(included) {
                for router in search.found.into_iter().filter(counts) {
                    *wrapped.entry(router).or_default() += 1;
                }
                for router in search.possible.into_iter().filter(|_| !in_test) {
                    possible.entry(router).or_default().push((None, true));
                }
            }
        }
        let routers = &self.readings.borrow().routers;
        let named = |router: usize| routers[router].clone();
        (
            wrapped.into_iter().map(|(r, n)| (named(r), n)).collect(),
            possible.into_iter().map(|(r, m)| (named(r), m)).collect(),
        )
    }

    /// The routers handed to the calls an included value comes from:
    /// `versioned(items.router)`. What the call makes of them, and under what
    /// path, is not read, so each is mounted by an unknown parent.
    fn handed(&self, file: &'a FileAnalysis, value: &'a RouterValue, at: Span) -> Mentions<'a> {
        let mut search = Mentions::default();
        self.handed_in(file, value, at, &mut search);
        search
    }

    /// Runs `look` on each thing `name` may be bound to, noting in `search`
    /// when there are several.
    fn each_reading(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        at: Span,
        search: &mut Mentions<'a>,
        mut look: impl FnMut(Bound<'a>, &mut Mentions<'a>),
    ) {
        match self.bind(file, name, at) {
            Bound::OneOf(all) => {
                let before = std::mem::replace(&mut search.doubtful, true);
                for bound in all {
                    look(bound, search);
                }
                search.doubtful = before;
            }
            bound => look(bound, search),
        }
    }

    fn handed_in(
        &self,
        file: &'a FileAnalysis,
        value: &'a RouterValue,
        at: Span,
        search: &mut Mentions<'a>,
    ) {
        match value {
            RouterValue::Name(name) => self.handed_by(file, name, at, search),
            RouterValue::Call { callee, arguments }
            | RouterValue::CallAttribute {
                callee, arguments, ..
            } => {
                self.mentioned_in(file, arguments, at, search);
                // `versions = Versions(items.router)`, then `versions.build()`.
                if let Some((object, _)) = callee.rsplit_once('.') {
                    self.handed_by(file, object, at, search);
                }
                self.each_reading(file, callee, at, search, |bound, search| {
                    for (module, returned) in self.returns_of(&bound) {
                        if search.visit(module, returned.span) {
                            self.handed_in(module, &returned.value, returned.span, search);
                        }
                    }
                });
            }
            // Not followed at all: the child is unidentified. An import path is
            // only ever given to `add_router`.
            RouterValue::Expression(_) | RouterValue::ImportPath(_) => {}
        }
    }

    /// [`handed_in`](Self::handed_in), for the value `name` was assigned.
    fn handed_by(&self, file: &'a FileAnalysis, name: &str, at: Span, search: &mut Mentions<'a>) {
        self.each_reading(file, name, at, search, |bound, search| {
            if let Some((module, value, span)) = self.assignment(file, bound) {
                if search.visit(module, span) {
                    self.handed_in(module, value, span, search);
                }
            }
        });
    }

    /// The routers `names` name, directly or through the assignments of the
    /// variables among them.
    fn mentioned(&self, file: &'a FileAnalysis, names: &'a [String], at: Span) -> Mentions<'a> {
        let mut search = Mentions::default();
        self.mentioned_in(file, names, at, &mut search);
        search
    }

    fn mentioned_in(
        &self,
        file: &'a FileAnalysis,
        names: &'a [String],
        at: Span,
        search: &mut Mentions<'a>,
    ) {
        if names.is_empty() {
            return;
        }
        let place = self.place(file, at);
        for name in names {
            let reading = self.reading(place, file, name, at);
            // The first time added all it hands on.
            if !search.asked.insert((reading, search.doubtful)) {
                continue;
            }
            let all = Rc::clone(&self.readings.borrow().all[reading]);
            for handed in all.iter() {
                let before = search.doubtful;
                search.doubtful |= handed.doubtful;
                match handed.what {
                    HandedOn::Router(router) => search.add(router),
                    HandedOn::Assigned(module, value, span) => {
                        if search.visit(module, span) {
                            let inner = match value {
                                RouterValue::Name(name) => std::slice::from_ref(name),
                                RouterValue::Call { arguments, .. }
                                | RouterValue::CallAttribute { arguments, .. } => arguments,
                                RouterValue::Expression(names) => names,
                                RouterValue::ImportPath(_) => &[],
                            };
                            self.mentioned_in(module, inner, span, search);
                        }
                    }
                }
                search.doubtful = before;
            }
        }
    }

    /// Where `at` is, of the places [`Readings`] tells apart. What
    /// [`bind`](Self::bind) answers depends on nothing else about `at`.
    fn place(&self, file: &'a FileAnalysis, at: Span) -> usize {
        let place = (
            file.path.as_str(),
            self.function_of(file, at),
            self.class_of(file, at),
        );
        let readings = &mut *self.readings.borrow_mut();
        *readings.places.entry(place).or_insert_with(|| {
            readings.names.push(HashMap::new());
            readings.names.len() - 1
        })
    }

    /// The place in [`Readings::all`] of what `name` hands on when a call at
    /// `at`, in `place`, is handed it.
    fn reading(&self, place: usize, file: &'a FileAnalysis, name: &'a str, at: Span) -> usize {
        if let Some(known) = self.readings.borrow().names[place].get(name) {
            return *known;
        }
        let handed = self.read(file, name, at).into();
        let readings = &mut *self.readings.borrow_mut();
        readings.all.push(handed);
        readings.names[place].insert(name, readings.all.len() - 1);
        readings.all.len() - 1
    }

    fn read(&self, file: &'a FileAnalysis, whole: &str, at: Span) -> Vec<Handed<'a>> {
        let mut handed = Vec::new();
        // `items.router.routes` hands on what `items.router` serves;
        // `items.router.prefix` only reads it.
        let prefixes = std::iter::successors(Some(whole), |n| n.rsplit_once('.').map(|(of, _)| of));
        for name in prefixes {
            let served = matches!(&whole[name.len()..], "" | ".routes");
            // An application is no child of anything.
            let mut hand_on = |located: Located, doubtful: bool| match located {
                Located::At(id) | Located::Returned { router: id, .. } => {
                    if served && !self.is_application(&id) {
                        let router = self.readings.borrow_mut().number(id);
                        handed.push(Handed {
                            what: HandedOn::Router(router),
                            doubtful,
                        });
                    }
                    true
                }
                _ => false,
            };
            match self.locate(file, name, at, 0) {
                Located::OneOf(all) => {
                    for located in all {
                        hand_on(located, true);
                    }
                }
                located => {
                    if hand_on(located, false) {
                        break;
                    }
                }
            }
            let mut assigned = false;
            let mut follow = |bound: Bound<'a>, doubtful: bool| {
                let Some((module, value, span)) = self.assignment(file, bound) else {
                    return;
                };
                assigned = true;
                handed.push(Handed {
                    what: HandedOn::Assigned(module, value, span),
                    doubtful,
                });
            };
            match self.bind(file, name, at) {
                Bound::OneOf(all) => all.into_iter().for_each(|bound| follow(bound, true)),
                bound => follow(bound, false),
            }
            if assigned {
                break;
            }
        }
        handed
    }

    /// The `return`s of the project function a callee is bound to.
    fn returns_of(&self, callee: &Bound<'a>) -> Vec<(&'a FileAnalysis, &'a RouterReturn)> {
        let Bound::Module(module, name) = callee else {
            return Vec::new();
        };
        let scopes = self.scopes(module);
        let symbol = scopes.module.get(name.as_str()).copied().flatten();
        symbol
            .and_then(|s| scopes.returns.get(&s.span))
            .into_iter()
            .flatten()
            .map(|r| (*module, *r))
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
            Located::Returned { .. } | Located::OneOf(_) | Located::External | Located::Unknown => {
                return None;
            }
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

    /// The router an inclusion mounts.
    fn child(&self, file: &'a FileAnalysis, inclusion: &RouterInclusion) -> Located {
        let at = inclusion.span;
        let child = self.value(file, &inclusion.child_value, at, None, 0);
        match child {
            Located::At(id)
                if (inclusion.registers_blueprint || inclusion.adds_namespace)
                    && self.rebound(file, &id, at) =>
            {
                Located::Unknown
            }
            child => child,
        }
    }

    /// Where each router is given to django-ninja's `add_router`. What is given
    /// but not built as a router goes to `unrecognised`.
    ///
    /// Other objects have a method of that name, so one of the two must be
    /// django-ninja's.
    fn ninja_parents(
        &self,
        unrecognised: &mut HashSet<RouterId>,
    ) -> HashMap<RouterId, Vec<NinjaMount>> {
        let mut parents: HashMap<RouterId, Vec<NinjaMount>> = HashMap::new();
        let is_ninja = |id: &RouterId| self.declared.get(id).is_some_and(|d| d.ninja.is_some());
        if !self.files.iter().any(|f| f.imports.iter().any(from_ninja)) {
            return parents;
        }
        for file in self.files {
            for inclusion in file
                .router_inclusions
                .iter()
                .filter(|i| i.adds_ninja_router)
            {
                let at = inclusion.span;
                let child = self.value(file, &inclusion.child_value, at, None, 0);
                if is_test_path(&file.path) && !child.id().is_some_and(|id| is_test_path(&id.file))
                {
                    continue;
                }
                let parent = match self.locate(file, &inclusion.parent, at, 0) {
                    Located::At(id) | Located::Returned { router: id, .. } => Some(id),
                    _ => None,
                };
                let (certain, children) = match child {
                    Located::OneOf(all) => (false, all),
                    child => (true, vec![child]),
                };
                let on_ninja = parent.as_ref().is_some_and(is_ninja);
                for child in children {
                    let (router, not_built) = child.mounted();
                    unrecognised.extend(not_built.filter(|_| on_ninja));
                    if let Some(router) = router.filter(|r| on_ninja || is_ninja(r)) {
                        let parent = parent.clone().filter(|_| certain);
                        let prefix = self.prefix_of(file, inclusion);
                        parents.entry(router).or_default().push((parent, prefix));
                    }
                }
            }
        }
        parents
    }

    /// Whether a module-level blueprint's name may be bound to something else
    /// when it is used in `file` at `at`: `for bp in blueprints:`, after `bp =
    /// Blueprint(...)`.
    fn rebound(&self, file: &FileAnalysis, id: &RouterId, at: Span) -> bool {
        let Some(module) = self.modules.file(&id.file).filter(|_| id.scope.is_none()) else {
            return false;
        };
        let built: Vec<_> = declarations(module)
            .filter(|r| r.name == id.name)
            .map(|r| start(r.span))
            .collect();
        let first = built.iter().min();
        // Statements at module level run in order; a function runs later.
        let in_order = module.path == file.path && self.function_of(file, at).is_none();
        self.scopes(module)
            .bindings(None, &id.name)
            .iter()
            .map(|b| start(b.span))
            .any(|b| {
                !built.contains(&b) && first.is_some_and(|f| *f < b) && (!in_order || b < start(at))
            })
    }

    /// What an inclusion mounts its child on, and whether that may change the
    /// path of a child that is not identified.
    fn mounted_on(
        &self,
        file: &'a FileAnalysis,
        inclusion: &RouterInclusion,
        prefix: &Stated,
    ) -> (Option<RouterId>, bool) {
        if !inclusion.registers_blueprint {
            let parent = self.parent(file, &inclusion.parent, inclusion.span);
            return (parent, true);
        }
        let parent = self.registrar(file, &inclusion.parent, inclusion.span);
        let on_application = parent
            .as_ref()
            .is_some_and(|p| self.is_application(p) || !self.declared.contains_key(p));
        let moves = !on_application || possible_mount(None, inclusion, prefix).1;
        (parent, moves)
    }

    /// What a `register_blueprint` is called on, or a flask-restx `Api` made on:
    /// a blueprint, when it is found to be one, or an application, which has no
    /// prefix whichever it is.
    ///
    /// `None` when it may be a blueprint this analysis cannot identify.
    fn registrar(&self, file: &'a FileAnalysis, name: &str, at: Span) -> Option<RouterId> {
        let located = if name == "self" {
            None
        } else {
            match self.locate(file, name, at, 0) {
                Located::At(id) => return Some(id),
                located => Some(located),
            }
        };
        let application = match &located {
            None => self.is_on_an_application(file, at),
            Some(located) => self.may_register(file, name, at, located),
        };
        // A parameter is what the function's calls pass.
        if let Some(given) = located.and_then(|_| self.given(file, name, at)) {
            if let Some((first, others)) = given.routers.split_first() {
                let known = if self.is_application(first) {
                    others.iter().all(|id| self.is_application(id))
                        && (!given.unread || application)
                } else {
                    others.iter().all(|id| id == first) && !given.unread
                };
                return known.then(|| first.clone());
            }
        }
        application.then(|| application_at(file, name, at))
    }

    /// Whether `located`, which `name` refers to and is no router declared
    /// here, is an application or an extension's object that registers on one:
    /// by its class, or because nothing says otherwise and it is named so.
    fn may_register(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        at: Span,
        located: &Located,
    ) -> bool {
        match located {
            Located::OneOf(all) => all
                .iter()
                .all(|l| matches!(l, Located::At(id) if self.is_application(id))),
            Located::At(_)
            | Located::Returned { .. }
            | Located::Opaque {
                kind: Kind::Router, ..
            } => false,
            // Flask-smorest's `Api`. Among a library's classes only blueprints
            // have a prefix, and those are told by their name.
            Located::Opaque {
                kind: Kind::Other, ..
            } => true,
            Located::Opaque { .. } | Located::External | Located::Unknown | Located::Unbound => {
                is_application_name(name)
                    || self
                        .assigned_to(file, name, at)
                        .and_then(|(module, value, span)| match value {
                            RouterValue::Call { callee, .. } => {
                                self.class_named(module, callee, span)
                            }
                            _ => None,
                        })
                        .is_some_and(|(module, class)| {
                            self.inherits(module, class, is_application_class)
                        })
            }
        }
    }

    /// Whether `self` at `at` is an application.
    fn is_on_an_application(&self, file: &'a FileAnalysis, at: Span) -> bool {
        let class = self.class_of(file, at);
        file.symbols
            .iter()
            .find(|s| is_class(s.kind) && Some(s.span) == class)
            .is_some_and(|class| {
                !self.inherits(file, class, is_blueprint_class)
                    && (self.inherits(file, class, is_application_class)
                        || is_application_name(&class.name.to_ascii_lowercase()))
            })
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
            Some((qualifier, attribute)) => self.bind_attribute(file, qualifier, attribute, 0),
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
            .map(|i| self.modules.python_module(&i.specifier, &file.path));
        let imported = imports.next();
        if imports.next().is_none() && imported == Some(PythonModule::Outside) {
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
            } => self.bind_declared(&at, declared_as),
            Resolution::NotBound => Bound::Unbound,
            _ => self.bind_ambiguous(file, name),
        }
    }

    /// What the module at `path` declares as `name`.
    fn bind_declared(&self, path: &str, name: String) -> Bound<'a> {
        let id = RouterId::module(path, &name);
        if self.declared.contains_key(&id) {
            return Bound::Router(id);
        }
        self.modules
            .file(path)
            .map_or(Bound::Unknown, |module| Bound::Module(module, name))
    }

    /// Every declaration `name` may have, when an import on the way to it
    /// matches more than one project file.
    fn bind_ambiguous(&self, file: &FileAnalysis, name: &str) -> Bound<'a> {
        let Some(found) = self.modules.ambiguous_python(file, name) else {
            return Bound::Unknown;
        };
        let mut all: Vec<_> = found
            .declarations
            .into_iter()
            .map(|(path, name)| self.bind_declared(&path, name))
            .collect();
        if !found.complete || all.is_empty() {
            all.push(Bound::Unknown);
        }
        Bound::OneOf(all)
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
    ///
    /// `from package import module` takes what `package/__init__.py` binds
    /// `module` to, and the submodule only when it binds none. After `from .
    /// import admin as users` there, `users` is `admin.py` whether or not there
    /// is a `users.py` (issue #286). `hops` counts the packages gone through.
    fn bind_attribute(
        &self,
        file: &'a FileAnalysis,
        qualifier: &str,
        attribute: &str,
        hops: usize,
    ) -> Bound<'a> {
        match self.module_with(file, qualifier, attribute, hops) {
            Ok(module) => match self.bind_module(module, attribute) {
                Bound::Unbound => Bound::Unknown,
                bound => bound,
            },
            Err(bound) => bound,
        }
    }

    /// The module that `qualifier` is, whose `attribute` is asked for: see
    /// [`Self::bind_attribute`]. When it is not one module of the project, what
    /// is known of the attribute without it.
    fn module_with(
        &self,
        file: &'a FileAnalysis,
        qualifier: &str,
        attribute: &str,
        hops: usize,
    ) -> Result<&'a FileAnalysis, Bound<'a>> {
        let binding = qualifier.split('.').next().unwrap_or(qualifier);
        // An attribute of an object, not of a module.
        let is_object = |s: &Symbol| s.name == binding && !is_literal(file, s);
        if file.symbols.iter().any(is_object) || hops > MAX_VALUE_HOPS {
            return Err(Bound::Unknown);
        }
        let mut rebound = None;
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
                    rebound = self
                        .rebinding(file, &import.specifier, &named.imported)
                        .map(|package| (package, named.imported.as_str()));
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
        if modules_named.is_empty() {
            modules_named.extend(self.imported_submodule(file, qualifier).map(|m| (m, None)));
        }
        let [(module, package)] = modules_named.as_slice() else {
            // Bound by nothing, or by two imports: which one is meant is not
            // known.
            return Err(Bound::Unknown);
        };
        if let Some((package, name)) = rebound {
            // Its own import is followed when nothing else there binds it.
            let only_imported = package.module_facts.bindings.iter().all(|b| b.name != name);
            return if only_imported && package.path != file.path {
                self.module_with(package, name, attribute, hops + 1)
            } else {
                Err(Bound::Unknown)
            };
        }
        match self.modules.python_module(module, &file.path) {
            PythonModule::File(path) => {
                return self.modules.file(&path).ok_or(Bound::Unknown);
            }
            PythonModule::Ambiguous(_) => {
                return Err(self.bind_ambiguous(file, &format!("{qualifier}.{attribute}")));
            }
            PythonModule::Outside => {}
        }
        // `from package import name` where `name` is not a module: an object
        // inside a project module, whose attribute this analysis does not
        // follow.
        let package = package.unwrap_or_else(|| module.split('.').next().unwrap_or(module));
        if self.modules.python_module(package, &file.path) == PythonModule::Outside {
            Err(Bound::External)
        } else {
            Err(Bound::Unknown)
        }
    }

    /// [`package_rebinding`], asked once for each import.
    fn rebinding(
        &self,
        file: &'a FileAnalysis,
        specifier: &'a str,
        name: &'a str,
    ) -> Option<&'a FileAnalysis> {
        let asked = (file.path.as_str(), specifier, name);
        if let Some(known) = self.rebindings.borrow().get(&asked) {
            return *known;
        }
        let package = package_rebinding(self.modules, file, specifier, name);
        self.rebindings.borrow_mut().insert(asked, package);
        package
    }

    /// The module `auth.views` is after `from app import auth`, when that
    /// package's `__init__.py` says `from . import views` and binds the name
    /// to nothing else. Without that import the attribute may not be there, or
    /// be another thing.
    fn imported_submodule(&self, file: &'a FileAnalysis, qualifier: &str) -> Option<String> {
        let (package, submodule) = qualifier.split_once('.')?;
        let mut packages = file.imports.iter().flat_map(|import| {
            import
                .named
                .iter()
                .filter(|n| n.local.as_deref().unwrap_or(&n.imported) == package)
                .filter(|n| {
                    self.rebinding(file, &import.specifier, &n.imported)
                        .is_none()
                })
                .map(|n| {
                    let dot = if import.specifier.ends_with('.') {
                        ""
                    } else {
                        "."
                    };
                    format!("{}{dot}{}", import.specifier, n.imported)
                })
        });
        let package = packages.next().filter(|_| packages.next().is_none())?;
        let PythonModule::File(path) = self.modules.python_module(&package, &file.path) else {
            return None;
        };
        let init = self.modules.file(&path)?;
        let mut binding = init.imports.iter().filter(|i| imports_name(i, submodule));
        let import = binding.next().filter(|_| binding.next().is_none())?;
        let own = import.named.iter().any(|n| n.imported == submodule)
            && self.modules.python_module(&import.specifier, &path) == PythonModule::File(path);
        (own && init.symbols.iter().all(|s| s.name != submodule))
            .then(|| format!("{package}.{submodule}"))
    }
}

/// The routers a parameter is given (issue #251 follow-up): `register(api)`
/// after `def register(router): @router.get(...)`.
impl<'a> Names<'a> {
    /// What the calls pass as `name`, used in `file` at `at`. `None` when it
    /// is not a parameter, or the function also binds it to something else.
    fn given(&self, file: &'a FileAnalysis, name: &str, at: Span) -> Option<Given> {
        let Bound::Local(id, Some(binding)) = self.bind(file, name, at) else {
            return None;
        };
        let position = *self.scopes(file).parameters.get(&binding.span)?;
        let unread = Given {
            routers: Vec::new(),
            unread: true,
        };
        if let Some(known) = self.given.borrow().get(&id) {
            return Some(known.clone());
        }
        // Until it is known: a function that hands the parameter back to
        // itself says nothing of what it is.
        self.given.borrow_mut().insert(id.clone(), unread.clone());
        let function = id
            .scope
            .and_then(|span| self.scopes(file).symbols.get(&span).copied());
        let given = function.map_or(unread, |function| {
            self.passed_to(file, function, &binding.name, position)
        });
        self.given.borrow_mut().insert(id, given.clone());
        Some(given)
    }

    /// What every use of `function` passes as its parameter `name`.
    fn passed_to(
        &self,
        file: &'a FileAnalysis,
        function: &'a Symbol,
        name: &str,
        position: Option<usize>,
    ) -> Given {
        let mut given = Given::default();
        let mut called = false;
        // What a decorator makes of it, or an `async def` called and not
        // awaited, is not known.
        given.unread = !function.decorators.is_empty() || function.is_async;
        let position = match function.kind {
            // `self` is not passed.
            SymbolKind::Method => position.and_then(|p| p.checked_sub(1)),
            _ => position,
        };
        let name_of = function.name.as_str();
        let uses = match self.function_of(file, function.span) {
            // One declared in a function is only seen there.
            Some(around) if function.kind != SymbolKind::Method => {
                let place = (file.path.as_str(), around, name_of);
                self.uses().nested.get(&place)
            }
            _ => self.uses().by_name.get(name_of),
        };
        for used in uses.into_iter().flatten() {
            // A test's own application says nothing about the deployed one.
            if is_test_path(&used.file.path) && !is_test_path(&file.path) {
                continue;
            }
            match self.is_use_of(used, file, function) {
                Same::No => continue,
                Same::Unsure => {
                    given.unread = true;
                    continue;
                }
                Same::Yes => called = true,
            }
            let argument = match used.how {
                UseOf::Value(_) => None,
                UseOf::Call(call) if call.deferred => None,
                UseOf::Call(_) | UseOf::Chained(_) => self
                    .scopes(used.file)
                    .passed
                    .get(&used.at)
                    .and_then(|p| argument(p, name, position)),
            };
            match argument.map(|value| self.value(used.file, value, used.at, None, 0)) {
                Some(Located::At(id)) => given.routers.push(id),
                // The caller's own parameter.
                Some(Located::Opaque { .. }) => {
                    let passed_on = match argument {
                        Some(RouterValue::Name(name)) => self.given(used.file, name, used.at),
                        _ => None,
                    };
                    match passed_on {
                        Some(more) => {
                            given.routers.extend(more.routers);
                            given.unread |= more.unread;
                        }
                        None => given.unread = true,
                    }
                }
                _ => given.unread = true,
            }
        }
        given.unread |= !called;
        given
    }

    /// Whether `used`, which has the name of `function`, is of it.
    fn is_use_of(&self, used: &Use<'a>, file: &FileAnalysis, function: &Symbol) -> Same {
        if function.kind == SymbolKind::Method {
            let class = self.class_of(file, function.span);
            return match self.object_of(used) {
                Object::Own(path, own) if path == file.path && own == class => Same::Yes,
                Object::Instance(path, made) if path == file.path && Some(made.span) == class => {
                    Same::Yes
                }
                Object::Instance(_, made) if made.bases.is_empty() => Same::No,
                Object::Foreign => Same::No,
                // An instance of another class may inherit the method.
                Object::Own(..) | Object::Instance(..) | Object::Unknown => Same::Unsure,
            };
        }
        let name = match used.how {
            UseOf::Value(name) => name.to_owned(),
            UseOf::Call(call) if !call.bound_in_expression => dotted(&call.callee),
            UseOf::Call(_) | UseOf::Chained(_) => return Same::No,
        };
        let name = name.as_str();
        let around = self.function_of(file, function.span);
        // One declared in a function is only seen there.
        if around.is_some_and(|f| used.file.path != file.path || !contains(f, used.at)) {
            return Same::No;
        }
        match self.bind(used.file, name, used.at) {
            Bound::Module(module, declared_as) => {
                let same =
                    around.is_none() && module.path == file.path && declared_as == function.name;
                // Declared twice, which of the two is called is not known.
                match self.scopes(file).module.get(function.name.as_str()) {
                    _ if !same => Same::No,
                    Some(Some(_)) => Same::Yes,
                    _ => Same::Unsure,
                }
            }
            Bound::OneOf(all) => {
                let may_be =
                    |b: &Bound<'_>| matches!(b, Bound::Module(m, _) if m.path == file.path);
                if around.is_none() && all.iter().any(may_be) {
                    Same::Unsure
                } else {
                    Same::No
                }
            }
            Bound::Local(id, None) if used.file.path == file.path => {
                let here = id.scope.is_some() && id.scope == around && id.name == function.name;
                let place = around.map(|f| (f, function.name.as_str()));
                let declared = place.and_then(|p| self.scopes(file).declared.get(&p));
                match declared {
                    _ if !here => Same::No,
                    Some(1) if self.scopes(file).bindings(around, name).is_empty() => Same::Yes,
                    _ => Same::Unsure,
                }
            }
            Bound::Unknown if !name.contains('.') => Same::Unsure,
            _ => Same::No,
        }
    }

    /// What `used`, a use of something called as a method is, is on.
    fn object_of(&self, used: &Use<'a>) -> Object<'a> {
        let place = (used.file.path.as_str(), used.at);
        if let Some(known) = self.objects.borrow().get(&place) {
            return *known;
        }
        let object = self.find_object(used);
        self.objects.borrow_mut().insert(place, object);
        object
    }

    fn find_object(&self, used: &Use<'a>) -> Object<'a> {
        let name = match used.how {
            UseOf::Value(name) => name.to_owned(),
            UseOf::Call(call) if call.bound_in_expression => return Object::Foreign,
            UseOf::Call(call) => dotted(&call.callee),
            UseOf::Chained(receiver) => {
                let made = self.scopes(used.file).calls.get(&receiver);
                return made.map_or(Object::Unknown, |made| {
                    self.made_by(used.file, &dotted(&made.callee), used.at)
                });
            }
        };
        let Some((object, _)) = name.rsplit_once('.') else {
            return Object::Foreign;
        };
        if object == "self" {
            return Object::Own(&used.file.path, self.class_of(used.file, used.at));
        }
        if let Some((module, RouterValue::Call { callee, .. }, span)) =
            self.assigned_to(used.file, object, used.at)
        {
            return self.made_by(module, callee, span);
        }
        if self.is_library_object(used.file, object, used.at, 0) {
            Object::Foreign
        } else {
            Object::Unknown
        }
    }

    /// What calling `callee` makes, for the methods it has.
    fn made_by(&self, file: &'a FileAnalysis, callee: &str, at: Span) -> Object<'a> {
        if let Some((module, class)) = self.class_named(file, callee, at) {
            return Object::Instance(&module.path, class);
        }
        match self.bind(file, callee, at) {
            Bound::External => Object::Foreign,
            _ => Object::Unknown,
        }
    }

    /// Every call and every other mention of a function, by the name the
    /// function is declared under.
    fn uses(&self) -> &Uses<'a> {
        self.uses.get_or_init(|| {
            let mut uses = Uses::default();
            for file in self.files.iter().filter(|f| crate::imports::is_python(f)) {
                // `from crud import add as attach`: `attach` is `add`.
                let renamed: HashMap<&str, &str> = file
                    .imports
                    .iter()
                    .flat_map(|i| &i.named)
                    .filter_map(|n| Some((n.local.as_deref()?, n.imported.as_str())))
                    .collect();
                let declared_as = |name: &'a str| renamed.get(name).copied().unwrap_or(name);
                // Only a parameter that is kept is ever asked about.
                let asked = !file.router_facts.parameters.is_empty();
                let scopes = asked.then(|| self.scopes(file));
                let mut add = |name: &'a str, at: Span, how: UseOf<'a>| {
                    let this = Use { file, at, how };
                    uses.by_name.entry(name).or_default().push(this);
                    let Some(scopes) = scopes else {
                        return;
                    };
                    for function in scopes.functions.around(at) {
                        if scopes.defined.contains(&(function, name)) {
                            let place = (file.path.as_str(), function, name);
                            uses.nested.entry(place).or_default().push(this);
                        }
                    }
                };
                for call in &file.calls {
                    let name = match &call.callee {
                        Callee::Identifier { name } => declared_as(name),
                        Callee::Member { property, .. } => property,
                    };
                    add(name, call.span, UseOf::Call(call));
                }
                for call in &file.chained_calls {
                    add(&call.property, call.span, UseOf::Chained(call.receiver));
                }
                for value in &file.router_facts.referenced {
                    let name = match value.name.rsplit_once('.') {
                        Some((_, last)) => last,
                        None => declared_as(&value.name),
                    };
                    add(name, value.span, UseOf::Value(&value.name));
                }
            }
            uses
        })
    }
}

/// The argument a call passes as the parameter `name` at `position`. `None`
/// when it passes none, or may pass it unpacked.
fn argument<'p>(
    passed: &'p RouterArguments,
    name: &str,
    position: Option<usize>,
) -> Option<&'p RouterValue> {
    if passed.unpacked {
        return None;
    }
    let by_name = passed.keywords.iter().find(|(keyword, _)| keyword == name);
    by_name
        .map(|(_, value)| value)
        .or_else(|| passed.positional.get(position?))
}

fn dotted(callee: &Callee) -> String {
    match callee {
        Callee::Identifier { name } => name.clone(),
        Callee::Member { object, property } => format!("{}.{property}", object.join(".")),
    }
}

/// An application known by its name only, apart from any router of the project:
/// its place is that of the call it is used in.
fn application_at(file: &FileAnalysis, name: &str, at: Span) -> RouterId {
    RouterId {
        file: file.path.clone(),
        name: name.to_owned(),
        scope: Some(at),
    }
}

/// Whether `class`, as `file` writes it, is a blueprint's by its own name:
/// `BP` is after `from flask import Blueprint as BP`.
fn is_blueprint_class(file: &FileAnalysis, class: &str) -> bool {
    own_name(file, class).ends_with("Blueprint") && !is_sanics(file, class)
}

/// Whether `class` is an application's: `Flask`, or one a library derives from
/// it, `APIFlask`.
fn is_application_class(file: &FileAnalysis, class: &str) -> bool {
    let name = own_name(file, class);
    name.ends_with("Flask") || name == "Quart"
}

/// What the module that declares `class` calls it.
fn own_name<'n>(file: &'n FileAnalysis, class: &'n str) -> &'n str {
    let imported = file.imports.iter().flat_map(|i| &i.named);
    imported
        .into_iter()
        .find(|n| n.local.as_deref() == Some(class))
        .map_or(class, |n| &n.imported)
        .rsplit('.')
        .next()
        .unwrap_or(class)
}

/// Whether `name` is imported from Sanic, whose blueprints do not follow
/// Flask's rules and are not read.
fn is_sanics(file: &FileAnalysis, name: &str) -> bool {
    is_from(file, name, &["sanic"])
}

/// Whether `name` is imported from one of `libraries`, or an attribute of a
/// module of theirs.
fn is_from(file: &FileAnalysis, name: &str, libraries: &[&str]) -> bool {
    let root = name.split('.').next().unwrap_or(name);
    file.imports.iter().any(|i| {
        let library = i.specifier.split('.').next().unwrap_or_default();
        libraries.contains(&library)
            && (imports_name(i, root)
                || i.namespace_name.as_deref().unwrap_or(library) == root && i.named.is_empty())
    })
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
) -> HashMap<String, HashMap<Span, Vec<RouterId>>> {
    let mut routes: HashMap<String, HashMap<Span, Vec<RouterId>>> = HashMap::new();
    // Elsewhere `bp` may be anything.
    let blueprints = names.declared.values().any(|d| d.blueprint);
    let namespaces = names
        .declared
        .values()
        .any(|d| d.restx == Some(Restx::Namespace));
    for file in names.files.iter().filter(|f| crate::imports::is_python(f)) {
        let mut found = HashMap::new();
        let mut placed: HashMap<_, Vec<RouterId>> = HashMap::new();
        for route in &file.routes {
            let Some(receiver) = &route.receiver else {
                continue;
            };
            // A namespace has a path of its own wherever it is built.
            let namespace_name = namespaces && restx::is_namespace_name(receiver);
            let router_name = is_router_name(receiver) && !is_applications_router(file, receiver)
                || blueprints && is_blueprint_name(receiver)
                || namespace_name;
            let place = (
                names.function_of(file, route.span),
                names.class_of(file, route.span),
                receiver.as_str(),
            );
            // One name means one thing throughout a function.
            if let Some(same) = placed.get(&place) {
                if !same.is_empty() {
                    found.insert(route.span, same.clone());
                }
                continue;
            }
            placed.insert(place, Vec::new());
            let (id, refused) = match names.locate(file, receiver, route.span, 0) {
                Located::At(id) => (id, false),
                // Unlike a router, an `Api` is served without being mounted by
                // the caller, `def make(app): api = Api(app); return api`, and
                // is made on the same thing each time or is refused.
                Located::Returned { router, .. } if names.is_restx(&router, Restx::Api) => {
                    (router, false)
                }
                Located::Returned { router, variable } => (variable.unwrap_or(router), true),
                Located::Opaque { id, kind, .. } => {
                    let local = id.scope.is_some();
                    let given = names.given(file, receiver, route.span).unwrap_or_default();
                    if let Some(ids) = served_on(&given, prefixes) {
                        placed.insert(place, ids.clone());
                        found.insert(route.span, ids);
                        continue;
                    }
                    let moved = given
                        .routers
                        .iter()
                        .any(|id| !prefixes.get(id).is_some_and(PrefixResolution::is_none));
                    let refused = match kind {
                        Kind::Router => true,
                        Kind::Other => false,
                        Kind::Unsaid => moved || (local && router_name) || namespace_name,
                    };
                    (id, refused)
                }
                Located::Unknown => (RouterId::module(&file.path, receiver), router_name),
                Located::OneOf(all) => {
                    if !all.iter().any(|l| may_be_moved(l, prefixes, router_name)) {
                        continue;
                    }
                    (RouterId::module(&file.path, receiver), true)
                }
                Located::External | Located::Unbound => continue,
            };
            if refused && !prefixes.contains_key(&id) {
                let reason = format!(
                    "`{}` is a router whose declaration this analysis cannot identify",
                    id.name
                );
                prefixes.insert(id.clone(), PrefixResolution::unresolved(reason));
            }
            if prefixes.contains_key(&id) {
                placed.insert(place, vec![id.clone()]);
                found.insert(route.span, vec![id]);
            }
        }
        if !found.is_empty() {
            routes.insert(file.path.clone(), found);
        }
    }
    routes
}

/// How the framework of `router` chooses between its routes.
fn choice_of(router: &RouterDeclaration) -> Option<Choice> {
    match router.constructor.as_str() {
        "FastAPI" => Some(Choice::FirstDeclared),
        "Flask" | "Quart" => Some(Choice::MostSpecific),
        name if name.ends_with("APIRouter") => Some(Choice::FirstDeclared),
        _ if router.is_blueprint() => Some(Choice::MostSpecific),
        _ => None,
    }
}

/// The routers built by a class of Flask, Quart or `FastAPI` itself.
fn plain_routers(names: &Names<'_>) -> HashSet<RouterId> {
    let plain = names.declared.iter().filter(|(_, declared)| declared.plain);
    plain.map(|(id, _)| id.clone()).collect()
}

/// Where each route on a router stands among those of its application.
fn places(
    names: &Names<'_>,
    graph: &Mounts,
    receivers: &HashMap<String, HashMap<Span, Vec<RouterId>>>,
) -> HashMap<String, HashMap<Span, Place>> {
    let mut known: HashMap<&RouterId, Option<Place>> = HashMap::new();
    let mut places = HashMap::new();
    for file in names.files {
        let Some(on) = receivers.get(&file.path) else {
            continue;
        };
        let mut found = HashMap::new();
        let decorated = decorated_by(file);
        for (span, ids) in on {
            // A class may be given to a function that registers its routes
            // again, so theirs are in no known order.
            let ([id], None) = (ids.as_slice(), names.class_of(file, *span)) else {
                continue;
            };
            let router = known.entry(id).or_insert_with(|| place_of(id, graph));
            if let Some(mut place) = router.clone() {
                place.steps.push(Step {
                    decorates: decorated.get(span).copied(),
                    ..names.step(file, *span)
                });
                found.insert(*span, place);
            }
        }
        places.insert(file.path.clone(), found);
    }
    places
}

/// Where the function begins that each route decorator of `file` is put on: the
/// first declared after it.
fn decorated_by(file: &FileAnalysis) -> HashMap<Span, (u32, u32)> {
    let mut begins: Vec<_> = file
        .symbols
        .iter()
        .filter(|symbol| is_function(symbol.kind) || is_class(symbol.kind))
        .map(|symbol| start(symbol.span))
        .collect();
    begins.sort_unstable();
    file.routes
        .iter()
        .filter(|route| route.style != RouteDeclarationStyle::Registration)
        .filter_map(|route| {
            let next = begins.partition_point(|begin| *begin < start(route.span));
            Some((route.span, *begins.get(next)?))
        })
        .collect()
}

/// Where the routes of `id` stand: the inclusions that lead to it from the
/// outermost router it is known to be in.
fn place_of(id: &RouterId, graph: &Mounts) -> Option<Place> {
    let mut steps = Vec::new();
    let mut root = id;
    while let Some([mount]) = graph.parents.get(root).map(Vec::as_slice) {
        if graph.unknown_parents.contains_key(root) || graph.possible.contains_key(root) {
            break;
        }
        if steps.len() > MAX_INCLUSION_DEPTH {
            return None;
        }
        steps.push(mount.step.clone());
        root = &mount.parent;
    }
    steps.reverse();
    let declared = graph.declared.get(root).filter(|d| d.ninja.is_none())?;
    Some(Place {
        choice: declared.choice?,
        root: format!("{root:?}"),
        is_application: declared.application
            && !graph.parents.contains_key(root)
            && !graph.unknown_parents.contains_key(root),
        steps,
    })
}

/// The routers a route on a parameter is served on, one for each prefix among
/// those the function's calls pass. `None` unless every call is read and the
/// prefix of every router passed is known.
fn served_on(
    given: &Given,
    prefixes: &HashMap<RouterId, PrefixResolution>,
) -> Option<Vec<RouterId>> {
    if given.unread || given.routers.is_empty() {
        return None;
    }
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut served: Vec<RouterId> = Vec::new();
    for id in &given.routers {
        let resolution = prefixes.get(id)?;
        let known = resolution.known()?;
        if let Some(&same) = at.get(known) {
            // Served there by a router of which the code proves it.
            if resolution.rests_on().is_empty() {
                served[same] = id.clone();
            }
            continue;
        }
        at.insert(known, served.len());
        served.push(id.clone());
    }
    Some(served)
}

/// Whether a route on `located`, one of the things its receiver may be, may be
/// served elsewhere than at the path in its decorator.
fn may_be_moved(
    located: &Located,
    prefixes: &HashMap<RouterId, PrefixResolution>,
    router_name: bool,
) -> bool {
    match located {
        Located::Returned { .. }
        | Located::Opaque {
            kind: Kind::Router, ..
        } => true,
        Located::At(id) | Located::Opaque { id, .. } => {
            prefixes.get(id).is_some_and(|p| !p.is_none())
        }
        Located::Unknown => router_name,
        Located::OneOf(_) | Located::External | Located::Unbound => false,
    }
}

/// Whether a router with no certain mount may have one, through an ambiguous
/// import, that would change its path.
fn possibly_moved(id: &RouterId, graph: &Mounts, seen: &HashSet<RouterId>, depth: usize) -> bool {
    graph.possible.get(id).is_some_and(|mounts| {
        mounts.iter().any(|(parent, prefixed)| {
            // Under a parent served at the root, an inclusion that adds
            // nothing leaves the path as it is.
            let at_root =
                |parent: &RouterId| compose(parent, graph, &mut seen.clone(), depth + 1).is_none();
            *prefixed || !parent.as_ref().is_some_and(at_root)
        })
    })
}

fn too_deep() -> PrefixResolution {
    PrefixResolution::unresolved(
        "inclusion chain cycles or is deeper than this analysis follows".to_owned(),
    )
}

/// The prefix of `id` is not known, and `why`.
fn refused(id: &RouterId, why: &str) -> PrefixResolution {
    PrefixResolution::unresolved(format!("`{}` {why}", id.name))
}

/// `inner` right after `outer`, as `FastAPI` puts them.
fn run_together(outer: &str, inner: &str) -> String {
    format!("{outer}{inner}")
}

/// `inner` after `outer` with one slash between them, as Flask and django-ninja
/// put them.
fn with_a_slash(outer: &str, inner: &str) -> String {
    if outer.is_empty() || inner.is_empty() {
        return format!("{outer}{inner}");
    }
    let (outer, inner) = (outer.trim_end_matches('/'), inner.trim_start_matches('/'));
    format!("{outer}/{inner}")
}

/// Walks a router's inclusion chain outward, accumulating prefixes.
fn compose(
    id: &RouterId,
    graph: &Mounts,
    seen: &mut HashSet<RouterId>,
    depth: usize,
) -> PrefixResolution {
    let declared = graph.declared.get(id);
    let ninja = graph.ninja_parents.contains_key(id) || declared.is_some_and(|d| d.ninja.is_some());
    let restx = declared.and_then(|d| d.restx);
    if let Some(declared) = declared.filter(|d| d.blueprint || ninja || restx.is_some()) {
        let asked = (id.clone(), depth);
        if let Some(known) = graph.composed.borrow().get(&asked) {
            return known.clone();
        }
        let prefix = if let Some(kind) = restx {
            compose_restx(id, declared, kind, graph, depth)
        } else if ninja {
            compose_ninja(id, declared, graph, depth)
        } else {
            compose_blueprint(id, declared, graph, depth)
        };
        graph.composed.borrow_mut().insert(asked, prefix.clone());
        return prefix;
    }
    if depth > MAX_INCLUSION_DEPTH || !seen.insert(id.clone()) {
        return too_deep();
    }

    let Some(declared) = declared else {
        return PrefixResolution::unresolved("not a router this project declares".to_owned());
    };
    let own = match declared.own_prefix(graph.trusting) {
        Ok(own) => own,
        Err(reason) => return refused(id, &reason),
    };
    let mounts = graph.parents.get(id).map(Vec::as_slice).unwrap_or_default();
    let unknown_parents = graph.unknown_parents.get(id).copied().unwrap_or(0);

    let composed = match mounts.len() + unknown_parents {
        0 if possibly_moved(id, graph, seen, depth) => PrefixResolution::unresolved(format!(
            "`{}` may be mounted by an import that matches more than one file in this project, \
                 or only one in another directory tree",
            id.name
        )),
        // Mounted by whoever the function hands it to, or not served at all.
        0 if id.scope.is_some() && !declared.application => PrefixResolution::unresolved(format!(
            "`{}` is built in a function and mounted nowhere this analysis can see",
            id.name
        )),
        // Possibly the router an unidentified `include_router` mounts.
        0 if !graph.unidentified_children.is_empty() && !declared.application => {
            PrefixResolution::unresolved(format!(
                "`{}` is mounted nowhere this analysis can see, and the project \
                     includes a router it cannot identify",
                id.name
            ))
        }
        // A root router: its own prefix is the whole prefix.
        0 => PrefixResolution::Known {
            prefix: own.text().to_owned(),
            chain: vec![id.name.clone()],
            rests_on: own.rests_on.to_vec(),
        },
        1 if unknown_parents == 1 => PrefixResolution::unresolved(format!(
            "`{}` is included by a parent this analysis cannot identify",
            id.name
        )),
        1 => {
            let mount = &mounts[0];
            let stated = match mount.prefix.read(graph.trusting) {
                Ok(stated) => stated,
                Err(why) => {
                    return refused(id, &format!("is included with a prefix {why}"))
                        .followed_by(Some(own), run_together);
                }
            };
            match compose(&mount.parent, graph, seen, depth + 1) {
                PrefixResolution::Known {
                    prefix: outer,
                    mut chain,
                    mut rests_on,
                } => {
                    chain.push(id.name.clone());
                    let mut composed = outer;
                    composed.push_str(stated.text());
                    composed.push_str(own.text());
                    add_defaults(&mut rests_on, stated.rests_on);
                    add_defaults(&mut rests_on, own.rests_on);
                    PrefixResolution::Known {
                        prefix: composed,
                        chain,
                        rests_on,
                    }
                }
                other => other.followed_by(Some(stated), run_together),
            }
        }
        // Mounted twice under different parents: the same decorator serves two
        // paths, and choosing one would invent an endpoint.
        n => PrefixResolution::Ambiguous { parents: n },
    };
    // However it is mounted, its own prefix is what its routes come after.
    composed.followed_by(Some(own), run_together)
}

/// The prefix a Flask blueprint is registered under.
///
/// Flask's rules, which are not `FastAPI`'s: a registration's `url_prefix`
/// replaces the blueprint's own, and one registered on another blueprint has
/// that one's before it, joined with a single slash. Registered several times
/// at the same prefix, by two factories say, it is served at that one. A cycle
/// ends at the depth a chain is followed to.
fn compose_blueprint(
    id: &RouterId,
    declared: &Declared,
    graph: &Mounts,
    depth: usize,
) -> PrefixResolution {
    if depth > MAX_INCLUSION_DEPTH {
        return too_deep();
    }
    let refuse = |why: &str| refused(id, why);
    if let Some(reason) = declared.unreadable.filter(|_| !declared.only_prefix_unread) {
        return refuse(reason);
    }
    let served = |outer: &str,
                  mut chain: Vec<String>,
                  mut rests_on: Vec<PrefixDefault>,
                  stated: GivenPrefix<'_>| {
        let inner = match (stated.text, declared.own_prefix(graph.trusting)) {
            (Some(_), _) => stated,
            (None, Err(reason)) => return refuse(&reason),
            (None, Ok(own)) => own,
        };
        chain.push(id.name.clone());
        add_defaults(&mut rests_on, inner.rests_on);
        PrefixResolution::Known {
            prefix: match inner.text {
                None => outer.to_owned(),
                Some(inner) if outer.is_empty() => inner.to_owned(),
                Some(inner) => format!(
                    "{}/{}",
                    outer.trim_end_matches('/'),
                    inner.trim_start_matches('/')
                ),
            },
            chain,
            rests_on,
        }
    };

    let mounts = graph.parents.get(id).map(Vec::as_slice).unwrap_or_default();
    let unknown_parents = graph.unknown_parents.get(id).copied().unwrap_or(0);
    if mounts.is_empty() && unknown_parents == 0 {
        return if possibly_moved(id, graph, &HashSet::new(), depth) {
            refuse(
                "may be registered by an import that matches more than one file in this project, \
                 or only one in another directory tree",
            )
        } else if graph.unidentified_blueprint {
            refuse(
                "is registered nowhere this analysis can see, and the project registers a \
                 blueprint it cannot identify",
            )
        } else {
            served("", Vec::new(), Vec::new(), GivenPrefix::default())
        };
    }
    let places = mounts.iter().map(|mount| {
        let stated = match mount.prefix.read(graph.trusting) {
            Ok(stated) => stated,
            Err(why) => return refuse(&format!("is registered with a prefix {why}")),
        };
        match compose(&mount.parent, graph, &mut HashSet::new(), depth + 1) {
            PrefixResolution::Known {
                prefix,
                chain,
                rests_on,
            } => served(&prefix, chain, rests_on, stated),
            other => {
                let own = || declared.own_prefix(graph.trusting).ok();
                let inner = stated.text.map(|_| stated).or_else(own);
                other.followed_by(inner, with_a_slash)
            }
        }
    });
    match mounts.len() + unknown_parents {
        1 if unknown_parents == 1 => {
            refuse("is registered on a parent this analysis cannot identify")
        }
        parents if unknown_parents > 0 => PrefixResolution::Ambiguous { parents },
        parents => agreed(places).unwrap_or(PrefixResolution::Ambiguous { parents }),
    }
}

/// The prefix a django-ninja API or router is served under (issue #262).
///
/// An API is served where a URL conf mounts it. A router is served where it is
/// added, its own path and those of the routers around it joined with single
/// slashes. Neither is served at all until then, so one added nowhere this
/// analysis can see is refused, not taken for a root.
fn compose_ninja(
    id: &RouterId,
    declared: &Declared,
    graph: &Mounts,
    depth: usize,
) -> PrefixResolution {
    if depth > MAX_INCLUSION_DEPTH {
        return too_deep();
    }
    let refuse = |why: &str| refused(id, why);
    if let Err(reason) = declared.own_prefix(graph.trusting) {
        return refuse(&reason);
    }
    if declared.ninja == Some(Ninja::Api) {
        return graph
            .ninja_apis
            .get(id)
            .cloned()
            .unwrap_or_else(|| refuse("is mounted by no URL conf this analysis can see"));
    }
    let added = graph
        .ninja_parents
        .get(id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    agreed(added.iter().map(|(parent, prefix)| {
        let prefix = prefix.read(graph.trusting);
        let Some(parent) = parent else {
            return refuse("is added to an API this analysis cannot identify")
                .followed_by(prefix.ok(), with_a_slash);
        };
        let prefix = match prefix {
            Ok(prefix) => prefix,
            Err(why) => return refuse(&format!("is added with a prefix {why}")),
        };
        match compose(parent, graph, &mut HashSet::new(), depth + 1) {
            PrefixResolution::Known {
                prefix: outer,
                mut chain,
                mut rests_on,
            } => {
                chain.push(id.name.clone());
                add_defaults(&mut rests_on, prefix.rests_on);
                let prefix = prefix.text();
                PrefixResolution::Known {
                    prefix: if prefix.is_empty() {
                        outer
                    } else {
                        format!(
                            "{}/{}",
                            outer.trim_end_matches('/'),
                            prefix.trim_start_matches('/')
                        )
                    },
                    chain,
                    rests_on,
                }
            }
            other => other.followed_by(Some(prefix), with_a_slash),
        }
    }))
    .unwrap_or_else(|| refuse("is added to no API this analysis can see"))
}

/// What several mounts of one thing come to: the prefix they agree on, or that
/// they do not. `None` for no mount. Where one of them proves the prefix, it
/// holds whatever becomes of a default that says the same.
fn agreed(mut places: impl Iterator<Item = PrefixResolution>) -> Option<PrefixResolution> {
    let mut kept = places.next()?;
    let (mut parents, mut same) = (1, true);
    for place in places {
        parents += 1;
        same &= place.agrees_with(&kept);
        if same && place.rests_on().is_empty() {
            kept = place;
        }
    }
    Some(if same {
        kept
    } else {
        PrefixResolution::Ambiguous { parents }
    })
}

/// Where the project's URL confs mount each django-ninja API, and the entries
/// that do, by file.
fn ninja_apis(
    names: &Names<'_>,
    files: &[FileAnalysis],
    modules: &ModuleIndex<'_>,
) -> (
    HashMap<RouterId, PrefixResolution>,
    HashMap<String, HashSet<Span>>,
) {
    let is_api = |id: &RouterId| {
        names
            .declared
            .get(id)
            .is_some_and(|d| d.ninja == Some(Ninja::Api))
    };
    let mut entries: HashMap<String, HashSet<Span>> = HashMap::new();
    if !names.declared.keys().any(is_api) {
        return (HashMap::new(), entries);
    }
    let urlconfs = UrlConfIndex::build(files, modules);
    let mut places: HashMap<RouterId, Vec<PrefixResolution>> = HashMap::new();
    for file in names.files {
        for route in &file.routes {
            let Some(object) = route
                .handler
                .as_deref()
                .filter(|_| route.style == RouteDeclarationStyle::UrlConfEntry)
                .and_then(|handler| handler.strip_suffix(".urls"))
            else {
                continue;
            };
            let id = match names.locate(file, object, route.span, 0) {
                Located::At(id) | Located::Returned { router: id, .. } if is_api(&id) => id,
                _ => continue,
            };
            entries
                .entry(file.path.clone())
                .or_default()
                .insert(route.span);
            // A test's URL conf says nothing of where production serves it.
            if is_test_path(&file.path) && !is_test_path(&id.file) {
                continue;
            }
            let place = match urlconfs.mount_prefix(&file.path, route) {
                Some(prefix) => PrefixResolution::Known {
                    prefix,
                    chain: vec![id.name.clone()],
                    rests_on: Vec::new(),
                },
                None => PrefixResolution::unresolved(format!(
                    "`{}` is mounted at a path that is not known",
                    id.name
                )),
            };
            places.entry(id).or_default().push(place);
        }
    }
    let apis = places
        .into_iter()
        .filter_map(|(id, places)| Some((id, agreed(places.into_iter())?)))
        .collect();
    (apis, entries)
}

/// Whether an import is from django-ninja, or django-ninja-extra built on it.
fn from_ninja(import: &cartograph_parser::model::Import) -> bool {
    matches!(
        import.specifier.split('.').next(),
        Some("ninja" | "ninja_extra")
    )
}

/// Whether a router's constructor is django-ninja's: `Router()`, or
/// `ninja.Router()`, of which only the class is kept.
fn is_ninjas(file: &FileAnalysis, constructor: &str) -> bool {
    let mut by_name = file
        .imports
        .iter()
        .filter(|i| imports_name(i, constructor))
        .peekable();
    if by_name.peek().is_some() {
        return by_name.any(from_ninja);
    }
    constructor == "Router"
        && file
            .imports
            .iter()
            .any(|i| from_ninja(i) && i.named.is_empty())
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
    behind(route, resolution.known()?)
}

/// Restates a route whose prefix is not known with what is known of its end.
/// `None` when that is nothing, and for a prefix that is known.
#[must_use]
pub fn with_known_end(
    route: &RouteObservation,
    resolution: &PrefixResolution,
) -> Option<RouteObservation> {
    match resolution {
        PrefixResolution::Unresolved { ends_with, .. } => behind(route, ends_with),
        _ => None,
    }
}

/// `route` with `prefix` before its path. `None` for an empty prefix and for a
/// path this analysis cannot rebuild.
fn behind(route: &RouteObservation, prefix: &str) -> Option<RouteObservation> {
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
            // Flask serves an empty rule at the prefix as it is written.
            prefix.to_owned()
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
                .prefixes_for_route("app/main.py", route)
                .next()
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

    /// Spans compared indexing `n` factories that each define `add`, hand it
    /// the application and serve a route on its parameter.
    fn work_of_nested(n: usize) -> usize {
        let mut source = String::from("from fastapi import FastAPI\napp = FastAPI()\n");
        for i in 0..n {
            source.push_str("def make_");
            source.push_str(&i.to_string());
            source.push_str(
                "():\n    def add(router):\n        @router.get('/a')\n        def a(): ...\n    add(app)\n",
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
        for route in &files[0].routes {
            let mut prefixes = index.prefixes_for_route("app/main.py", route);
            assert_eq!(prefixes.next().and_then(PrefixResolution::known), Some(""));
        }
        SPANS_COMPARED.with(std::cell::Cell::get)
    }

    #[test]
    fn a_name_many_factories_define_is_not_compared_across_them() {
        let (small, large) = (work_of_nested(100), work_of_nested(400));
        assert!(small > 0);
        assert!(
            large <= small * 5,
            "{small} spans compared for 100 factories, {large} for 400"
        );
    }

    fn analysed(path: &str, source: &str) -> FileAnalysis {
        cartograph_parser::Analyzer::new()
            .expect("grammars load")
            .analyze_source(path, source)
            .expect("the source parses")
    }

    /// How many names were worked out, and how often each router is handed on,
    /// for `opening(0) opening(1) … r0 ) … )`, `depth` calls deep, in a function.
    fn wrapping(depth: usize, opening: impl Fn(usize) -> String) -> (usize, Vec<usize>) {
        let mut source = String::from("from fastapi import APIRouter, FastAPI\n");
        for i in 0..depth {
            source.push('r');
            source.push_str(&i.to_string());
            source.push_str(" = APIRouter()\n");
        }
        source.push_str("def create():\n    app = FastAPI()\n    app.include_router(");
        for i in 0..depth {
            source.push_str(&opening(i));
        }
        source.push_str("r0");
        source.push_str(&")".repeat(source.matches('(').count() - source.matches(')').count()));
        source.push('\n');
        let files = [analysed("app/main.py", &source)];
        let modules = ModuleIndex::build(&files);
        let names = Names::new(&files, &modules);
        let (wrapped, possible) = names.wrapped();
        assert!(possible.is_empty());
        let worked_out = names.readings.borrow().all.len();
        let mut counts: Vec<usize> = wrapped.into_values().collect();
        counts.sort_unstable();
        (worked_out, counts)
    }

    /// Each call is handed every name in the calls inside it, so the mentions
    /// grow with the square of the depth. Names must not be worked out that
    /// often, whether they are few or all different.
    #[test]
    fn a_name_handed_through_nested_calls_is_worked_out_once() {
        for depth in [50, 200] {
            // `app` is the one name but `r0`.
            let (few, counts) = wrapping(depth, |_| "app.include_router(".to_owned());
            assert!(few <= 4, "{few} for {depth} calls of one name");
            // To every inclusion but the innermost, whose child it is itself.
            assert_eq!(counts, [depth]);

            let (all, counts) = wrapping(depth, |i| format!("app.include_router(wrap(r{i}, "));
            assert!(all <= depth + 4, "{all} for {depth} different names");
            // `r0` is in all of the inclusions, the outermost of which adds
            // one; `r1` is in three of them, `r2` in four, and so on.
            let expected: Vec<usize> = (3..=depth + 1).chain([depth + 1]).collect();
            assert_eq!(counts, expected);
        }
    }

    /// One name means another router in another function, class or file.
    #[test]
    fn a_name_worked_out_in_one_place_is_not_reused_in_another() {
        let files = [
            analysed(
                "app/a.py",
                "from fastapi import APIRouter, FastAPI\nfrom lib import wrap\n\
                 r = APIRouter()\napp = FastAPI()\napp.include_router(wrap(r))\n\
                 def one():\n    r = APIRouter()\n    app.include_router(wrap(r))\n\
                 def two():\n    r = APIRouter()\n    app.include_router(wrap(r))\n    app.include_router(wrap(r))\n\
                 class A:\n    def __init__(self):\n        self.r = APIRouter()\n        app.include_router(wrap(self.r))\n\
                 class B:\n    def __init__(self):\n        self.r = APIRouter()\n        app.include_router(wrap(self.r))\n",
            ),
            analysed(
                "app/b.py",
                "from fastapi import APIRouter, FastAPI\nfrom lib import wrap\n\
                 r = APIRouter()\napp = FastAPI()\napp.include_router(wrap(r))\n",
            ),
        ];
        let modules = ModuleIndex::build(&files);
        let (wrapped, possible) = Names::new(&files, &modules).wrapped();
        assert!(possible.is_empty());
        let mut counts: Vec<(&str, &str, bool, usize)> = wrapped
            .iter()
            .map(|(r, n)| (&*r.file, &*r.name, r.scope.is_some(), *n))
            .collect();
        counts.sort_unstable();
        assert_eq!(
            counts,
            [
                ("app/a.py", "r", false, 1),
                ("app/a.py", "r", true, 1),
                ("app/a.py", "r", true, 2),
                ("app/a.py", "self.r", true, 1),
                ("app/a.py", "self.r", true, 1),
                ("app/b.py", "r", false, 1),
            ]
        );
    }

    /// `self.r` in a class body, which no function tells apart.
    #[test]
    fn a_name_worked_out_in_one_class_is_not_reused_in_another() {
        let class = |name: &str, include: &str| {
            format!(
                "class {name}:\n    def __init__(self):\n        self.r = APIRouter()\n{include}"
            )
        };
        let include = "    app.include_router(wrap(self.r))\n";
        let source = format!(
            "from fastapi import APIRouter, FastAPI\nfrom lib import wrap\napp = FastAPI()\n{}{}",
            class("A", include),
            class("B", &include.repeat(2)),
        );
        let files = [analysed("app/main.py", &source)];
        let modules = ModuleIndex::build(&files);
        let (wrapped, _) = Names::new(&files, &modules).wrapped();
        let mut counts: Vec<usize> = wrapped.into_values().collect();
        counts.sort_unstable();
        assert_eq!(counts, [1, 2]);
    }

    /// `shared` may be either of two files, so a router reached through it is
    /// only possibly handed on, and one also reached through `svc.shared` is
    /// handed on as well, whichever is looked at first.
    #[test]
    fn a_name_worked_out_in_doubt_is_looked_at_again_without_it() {
        let shared = "from fastapi import APIRouter\nfrom lib import wrap\nr = APIRouter()\n\
                      held = wrap(r)\nother = wrap(r)\n";
        for handed in ["held", "held, other", "other, held"] {
            let files = [
                analysed("svc/shared.py", shared),
                analysed("lib2/shared.py", shared),
                analysed(
                    "app/main.py",
                    &format!(
                        "from fastapi import FastAPI\nfrom lib import wrap\nfrom shared import held\n\
                         from svc.shared import other\napp = FastAPI()\napp.include_router(wrap({handed}))\n"
                    ),
                ),
            ];
            let modules = ModuleIndex::build(&files);
            let (wrapped, possible) = Names::new(&files, &modules).wrapped();
            let mut maybe: Vec<&str> = possible.keys().map(|r| &*r.file).collect();
            maybe.sort_unstable();
            assert_eq!(maybe, ["lib2/shared.py", "svc/shared.py"], "{handed}");
            let certain: Vec<(&str, usize)> = wrapped.iter().map(|(r, n)| (&*r.file, *n)).collect();
            if handed == "held" {
                assert!(certain.is_empty(), "{certain:?}");
            } else {
                assert_eq!(certain, [("svc/shared.py", 1)], "{handed}");
            }
        }
    }
}
