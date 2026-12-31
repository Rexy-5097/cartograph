//! Composing the path a Django URL-conf entry is actually served on.
//!
//! ```text
//! path("api/instances/", include("project.license.urls"))   project/urls.py
//! path("admins/", InstanceAdminEndpoint.as_view())          project/license/urls.py
//!                                              ─► api/instances/admins/
//! ```
//!
//! # Why this is separate from [`crate::routers`]
//!
//! A `FastAPI` router is an object, and a route names its receiver. A Django
//! URL conf is a *module*, or a list inside one: an entry names no receiver,
//! and what mounts it is `include("dotted.path")`, `include(some_list)`,
//! `include(pkg.module.some_list)`, `include([...])`, or a list spliced into
//! `urlpatterns` (`*other`, `+ other`, `+= other`, `.extend(other)`). The unit
//! of composition is therefore a file, or a span of one, not a name.
//!
//! Django composes by string concatenation — `"api/"` + `"instances/"` — so no
//! separator is added or removed here. `"api"` + `"x/"` really is `"apix/"`.
//!
//! # What refuses
//!
//! The same cases [`crate::routers`] refuses, for the same reason (RULE 009):
//! a mount whose prefix is not a plain string (including every `re_path`
//! regex), a module or list mounted in more than one place under prefixes
//! that differ, and a cycle. Each leaves the entry's path exactly as written.
//! A target this analysis cannot find mounts nothing, so the module it names
//! is placed as a root. Either way the placement is checked against the
//! paths the entry can be served on, and an entry not known to be served
//! where it is placed is marked: an unknown prefix is never joined as an
//! empty one.
//!
//! # Test modules
//!
//! A mount written in a test module (`tests/`, `test*.py`, ...) never places
//! a production module or list that production also mounts: a test URL conf
//! serves it only under test settings. Production code only test modules
//! mount under a prefix is served where settings say, which this analysis
//! does not read, so its entries are marked.
//!
//! # Placing an entry, and marking it
//!
//! [`UrlConfIndex::served`] places an entry: it applies the prefix composed
//! from the mounts this analysis can see, and a module that no visible mount
//! names is placed as a root. That placement is a best reading, and it is not
//! always a path Django serves: a module mounted by something this analysis
//! could not resolve is not a root at all, and an entry under a regex mount is
//! not served at its written path.
//!
//! [`UrlConfIndex::serving_prefixes`] lists every prefix the entry can be
//! served under, one per chain of mounts that reaches it, with `None` for a
//! chain through a link that cannot be read. Only a module that could be
//! `ROOT_URLCONF` — one that binds `urlpatterns` — ends a chain as a root.
//! [`UrlConfIndex::mark_unknown_prefix`] marks an entry whose placed path is
//! not one of them. Matching still weighs a marked entry as a rival where it
//! is placed, but never joins a request to it (issue #122).

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    FileAnalysis, IncludedUrlConf, ListPart, RouteDeclarationStyle, RouteObservation, Span,
    SymbolKind, TemplatePart, UrlObservation,
};

use crate::canonical::{CanonicalRoute, NormalizationNote};
use crate::dispatch::{self, Choice, Step};
use crate::imports::{ModuleIndex, PythonModule, Resolution};
use crate::routers::PrefixResolution;

/// How deep a chain of mounts may go before it is treated as a cycle.
const MAX_MOUNT_DEPTH: usize = 12;

/// How many distinct serving prefixes one entry may have before the answer is
/// given up as unknown rather than enumerated further.
const MAX_SERVING_PREFIXES: usize = 64;

/// How many star imports deep the search for an imported `urlpatterns` goes.
const MAX_STAR_HOPS: usize = 4;

/// One mount: where it is written, and the prefix it adds.
#[derive(Debug, Clone)]
struct Mount {
    /// The file the `include(...)` or splice is written in.
    owner: String,
    /// The mount itself, so the prefixes around it can be found.
    at: Span,
    /// The prefix it adds, when it is a plain string.
    prefix: Option<String>,
    /// Whether a prefix was present and could not be read.
    unresolved: bool,
    /// Whether it only may mount this target: the import or dotted path that
    /// names the target matches more than one project file. The target is
    /// then served under the mount or not, so only a mount that adds nothing
    /// to the path leaves it known.
    possible: bool,
}

/// A list mounted by name or in place: entries inside `span` are served
/// under `mount`, not under the file's own prefix.
#[derive(Debug, Clone)]
struct Region {
    span: Span,
    mount: Mount,
}

/// What a mount's target turned out to be.
enum Target {
    /// A whole URL-conf module.
    File(String),
    /// A list inside a file.
    Region(String, Span),
    /// One of these, not known which: the name matches several files.
    OneOf(Vec<Target>),
    /// Something this analysis could not find. Mounts nothing.
    Unknown,
}

/// Every Django mount in a project, and the prefix each entry composes to.
pub struct UrlConfIndex {
    /// Where each URL-conf module is mounted, keyed by the module's file.
    mounts: HashMap<String, Vec<Mount>>,
    /// Lists mounted on their own, keyed by the file holding the list.
    regions: HashMap<String, Vec<Region>>,
    /// Files that bind a module-level `urlpatterns`: the only ones Django can
    /// serve as `ROOT_URLCONF`.
    roots: HashSet<String>,
    /// What the lists of each file are built from, in source order.
    lists: HashMap<String, Vec<ListPart>>,
}

/// A module, or a list inside one: what a chain of mounts passes through.
type Place = (String, Option<Span>);

/// One walk up the mounts from an entry: the places on the chain being
/// followed, so a cycle ends it, and what each place already visited
/// resolved to, so a module mounted many times over is walked once.
struct Walk<T> {
    path: Vec<Place>,
    done: HashMap<Place, T>,
}

impl<T> Walk<T> {
    fn new() -> Self {
        Self {
            path: Vec::new(),
            done: HashMap::new(),
        }
    }
}

impl UrlConfIndex {
    /// Builds the index from an analysed project.
    #[must_use]
    pub fn build(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Self {
        let mut mounts: HashMap<String, Vec<Mount>> = HashMap::new();
        let mut regions: HashMap<String, Vec<Region>> = HashMap::new();
        let mut roots = HashSet::new();
        let mut possible: Vec<(String, Option<Span>, Mount)> = Vec::new();
        for file in files {
            if binds_urlpatterns(modules, file, 0) {
                roots.insert(file.path.clone());
            }
            for inclusion in &file.url_inclusions {
                let mount = Mount {
                    owner: file.path.clone(),
                    at: inclusion.span,
                    prefix: inclusion.prefix.clone(),
                    unresolved: inclusion.prefix_unresolved,
                    possible: false,
                };
                for target in resolve_target(modules, file, &inclusion.target, inclusion.span) {
                    match target {
                        // A module that included itself, or a list holding its
                        // own mount, would recurse without end; Django never
                        // serves one, so such a target is a misreading (`import
                        // urls.helpers` read as this `urls`) and mounts nothing.
                        Target::File(path) if path == file.path => {}
                        Target::Region(path, span)
                            if path == file.path && contains(span, inclusion.span) => {}
                        Target::File(path) => mounts.entry(path).or_default().push(mount.clone()),
                        Target::Region(path, span) => {
                            regions.entry(path).or_default().push(Region {
                                span,
                                mount: mount.clone(),
                            });
                        }
                        Target::OneOf(targets) => {
                            for target in targets {
                                let (path, span) = match target {
                                    Target::File(path) => (path, None),
                                    Target::Region(path, span) => (path, Some(span)),
                                    Target::OneOf(_) | Target::Unknown => continue,
                                };
                                if path != file.path {
                                    let mut mount = mount.clone();
                                    mount.possible = true;
                                    possible.push((path, span, mount));
                                }
                            }
                        }
                        Target::Unknown => {}
                    }
                }
            }
        }
        // What an ambiguous include may mount. A target some other include
        // certainly mounts is served there whatever this one means, so it
        // keeps that place; a test module's mount is no such evidence.
        let certain: HashSet<(String, Option<Span>)> =
            mounts
                .iter()
                .flat_map(|(path, list)| list.iter().map(move |m| (path, None, m)))
                .chain(regions.iter().flat_map(|(path, list)| {
                    list.iter().map(move |r| (path, Some(r.span), &r.mount))
                }))
                .filter(|(path, _, mount)| is_test_module(path) || !is_test_module(&mount.owner))
                .map(|(path, span, _)| (path.clone(), span))
                .collect();
        for (path, span, mount) in possible {
            if certain.contains(&(path.clone(), span)) {
                continue;
            }
            match span {
                None => mounts.entry(path).or_default().push(mount),
                Some(span) => regions
                    .entry(path)
                    .or_default()
                    .push(Region { span, mount }),
            }
        }
        // A test URL conf that also mounts what production mounts
        // (`urlpatterns += backendpatterns` in `test_serializers.py`) serves
        // it only under test settings. When production mounts a module, or a
        // list or the module holding it, the test mounts do not count. A
        // module or list only test modules mount keeps them: they are the
        // only evidence there is (see `prefix_at` and `serving_at`).
        for list in mounts.values_mut() {
            if list.iter().any(|m| !is_test_module(&m.owner)) {
                list.retain(|m| !is_test_module(&m.owner));
            }
        }
        for (target, list) in &mut regions {
            let module_mounted = mounts
                .get(target)
                .is_some_and(|ms| ms.iter().any(|m| !is_test_module(&m.owner)));
            let production: HashSet<Span> = list
                .iter()
                .filter(|r| !is_test_module(&r.mount.owner))
                .map(|r| r.span)
                .collect();
            list.retain(|r| {
                !is_test_module(&r.mount.owner) || !(module_mounted || production.contains(&r.span))
            });
        }
        let lists = files
            .iter()
            .filter(|file| !file.module_facts.url_list_parts.is_empty())
            .map(|file| (file.path.clone(), file.module_facts.url_list_parts.clone()))
            .collect();
        Self {
            mounts,
            regions,
            roots,
            lists,
        }
    }

    /// Where the entry at `span` in `file` stands among those of its URL conf
    /// (#323). Django tries them in the order of the list.
    ///
    /// `None` when it is in no list that is read, `return [path(…)]` in a
    /// function say, or when what mounts it is mounted at several places.
    #[must_use]
    pub fn place_of(&self, file: &str, span: Span) -> Option<dispatch::Place> {
        let (mut file, mut at) = (file, span);
        let mut steps = Vec::new();
        while steps.len() <= MAX_MOUNT_DEPTH {
            steps.push(Step {
                file: file.to_owned(),
                scope: Some(self.list_around(file, at)?),
                at,
                decorates: None,
            });
            match self.place(file, at).1.as_slice() {
                [] => {
                    steps.reverse();
                    return Some(dispatch::Place {
                        choice: Choice::FirstPath,
                        root: file.to_owned(),
                        is_application: self.roots.contains(file),
                        steps,
                    });
                }
                [mount] if !mount.possible => (file, at) = (&mount.owner, mount.at),
                _ => return None,
            }
        }
        None
    }

    /// The part that starts the list `at` is in: between two entries with the
    /// same one, the order in the source is that of the list.
    fn list_around(&self, file: &str, at: Span) -> Option<Span> {
        let parts = self.lists.get(file)?;
        let own = parts.iter().rposition(|part| contains(part.span, at))?;
        let list = &parts[own].list;
        let mut written = parts[..=own].iter().filter(|part| part.list == *list);
        let first = written.clone().next()?;
        let start = written.rfind(|part| part.starts).unwrap_or(first);
        Some(start.span)
    }

    /// Marks a URL-conf entry that is not known to be served where it is
    /// placed.
    ///
    /// [`Self::served`] places the entry under the prefix it composes from
    /// the visible mounts, or as written. When that placement is not one of
    /// the [`Self::serving_prefixes`], joining a request to the placed path
    /// would read an unknown prefix as the one assumed. The route then gets
    /// [`NormalizationNote::MountPrefixUnknown`]: the matcher still weighs it
    /// as a rival where it is placed, but never makes it the route a request
    /// is joined to. Any other route is returned unchanged.
    #[must_use]
    pub fn mark_unknown_prefix(
        &self,
        file: &str,
        observation: &RouteObservation,
        mut route: CanonicalRoute,
    ) -> CanonicalRoute {
        if observation.style == RouteDeclarationStyle::UrlConfEntry
            && !route.notes.contains(&NormalizationNote::MountPrefixUnknown)
        {
            let placed = self
                .prefix_for(file, observation.span)
                .known()
                .unwrap_or_default()
                .to_owned();
            if !self
                .serving_prefixes(file, observation.span)
                .contains(&Some(placed))
            {
                route.notes.push(NormalizationNote::MountPrefixUnknown);
            }
        }
        route
    }

    /// The prefix an entry at `span` in `file` is placed under: the prefix
    /// every chain of visible mounts above it composes to, ending at a module
    /// nothing visibly mounts. Chains that disagree, or one that cannot be
    /// read, leave it ambiguous or unresolved.
    #[must_use]
    pub fn prefix_for(&self, file: &str, span: Span) -> PrefixResolution {
        self.prefix_at(file, span, &mut Walk::new())
    }

    /// Every prefix an entry at `span` in `file` can be served under.
    ///
    /// One element per chain of mounts that reaches the entry, deduplicated
    /// and sorted. `None` stands for a chain this analysis cannot read: a
    /// mount whose prefix is not a plain string, a cycle, a chain deeper than
    /// it follows, or a module that no visible mount names and that binds no
    /// `urlpatterns`, so it cannot be `ROOT_URLCONF` and is mounted by
    /// something unresolved. More than [`MAX_SERVING_PREFIXES`] distinct
    /// prefixes are given up as `[None]`. `Some("")` means the entry is
    /// served exactly as written.
    #[must_use]
    pub fn serving_prefixes(&self, file: &str, span: Span) -> Vec<Option<String>> {
        self.serving_at(file, span, &mut Walk::new())
    }

    /// Restates a URL-conf entry with its composed prefix applied.
    ///
    /// `None` when there is nothing to apply: not a URL-conf entry, an empty,
    /// unresolved or ambiguous prefix, a regex pattern (never interpreted), or
    /// a path this analysis cannot rebuild. The caller then keeps the entry as
    /// written, so composition can only ever make a path more complete.
    #[must_use]
    pub fn served(&self, file: &str, route: &RouteObservation) -> Option<RouteObservation> {
        if route.style != RouteDeclarationStyle::UrlConfEntry {
            return None;
        }
        let resolution = self.prefix_for(file, route.span);
        let prefix = resolution.known()?;
        if prefix.is_empty() {
            return None;
        }
        let path = match &route.path {
            UrlObservation::Literal { value } if looks_like_regex(value) => return None,
            UrlObservation::Literal { value } => UrlObservation::Literal {
                value: format!("{prefix}{value}"),
            },
            UrlObservation::Template { parts } => {
                let mut parts = parts.clone();
                match parts.first_mut() {
                    Some(TemplatePart::Text { value }) => value.insert_str(0, prefix),
                    _ => parts.insert(
                        0,
                        TemplatePart::Text {
                            value: prefix.to_owned(),
                        },
                    ),
                }
                UrlObservation::Template { parts }
            }
            UrlObservation::Dynamic { .. } => return None,
        };
        Some(RouteObservation {
            path,
            ..route.clone()
        })
    }

    /// The path something this entry mounts is served under, from the root:
    /// `/api/v1/` for `path("v1/", api.urls)` in a module included at `api/`.
    ///
    /// `None` when that is not known, or when it does not end in a slash:
    /// Django then runs it into what follows, `api` and `users` into
    /// `apiusers`.
    pub(crate) fn mount_prefix(&self, file: &str, entry: &RouteObservation) -> Option<String> {
        let UrlObservation::Literal { value: pattern } = &entry.path else {
            return None;
        };
        let pattern = pattern.strip_prefix('^').unwrap_or(pattern);
        let around = self.prefix_for(file, entry.span).known()?.to_owned();
        let prefix = format!("/{around}{pattern}");
        let known = !looks_like_regex(pattern)
            && prefix.ends_with('/')
            && self
                .serving_prefixes(file, entry.span)
                .contains(&Some(around));
        known.then_some(prefix)
    }

    /// The place a position belongs to — the innermost mounted list around
    /// it, or else the whole file — and the mounts of that place.
    fn place(&self, file: &str, span: Span) -> (Place, Vec<&Mount>) {
        let around: Vec<&Region> = self
            .regions
            .get(file)
            .map(|rs| rs.iter().filter(|r| contains(r.span, span)).collect())
            .unwrap_or_default();
        // Every region around the position nests, so the innermost is the
        // one that starts last (and, from the same start, ends first).
        if let Some(innermost) = around.iter().max_by_key(|r| {
            (
                (r.span.start_line, r.span.start_column),
                std::cmp::Reverse((r.span.end_line, r.span.end_column)),
            )
        }) {
            let mounts = around
                .iter()
                .filter(|r| r.span == innermost.span)
                .map(|r| &r.mount)
                .collect();
            return ((file.to_owned(), Some(innermost.span)), mounts);
        }
        let mounts = self
            .mounts
            .get(file)
            .map(|ms| ms.iter().collect())
            .unwrap_or_default();
        ((file.to_owned(), None), mounts)
    }

    /// The prefix at a position.
    fn prefix_at(
        &self,
        file: &str,
        span: Span,
        walk: &mut Walk<PrefixResolution>,
    ) -> PrefixResolution {
        let (here, mounts) = self.place(file, span);
        if let Some(done) = walk.done.get(&here) {
            return done.clone();
        }
        if walk.path.len() > MAX_MOUNT_DEPTH || walk.path.contains(&here) {
            return cycle();
        }
        walk.path.push(here.clone());
        let resolution = match mounts.as_slice() {
            // Mounted nowhere this analysis can see: placed as a root. Whether
            // it can really be one is for `serving_prefixes` to say.
            [] => PrefixResolution::Known {
                prefix: String::new(),
                chain: Vec::new(),
                rests_on: Vec::new(),
            },
            [mount] => self.through(mount, walk),
            // Mounted more than once: placed where every mount agrees, which
            // is where Django serves it whichever chain applies.
            many => {
                let mut agreed: Option<PrefixResolution> = None;
                for mount in many {
                    match (self.through(mount, walk), &agreed) {
                        (resolution @ PrefixResolution::Known { .. }, None) => {
                            agreed = Some(resolution);
                        }
                        (
                            PrefixResolution::Known { prefix, .. },
                            Some(PrefixResolution::Known { prefix: first, .. }),
                        ) if prefix == *first => {}
                        _ => {
                            agreed = Some(PrefixResolution::Ambiguous {
                                parents: many.len(),
                            });
                            break;
                        }
                    }
                }
                agreed.unwrap_or_else(cycle)
            }
        };
        walk.path.pop();
        walk.done.insert(here, resolution.clone());
        resolution
    }

    /// The prefix a mount composes to: everything around it, then its own.
    fn through(&self, mount: &Mount, walk: &mut Walk<PrefixResolution>) -> PrefixResolution {
        let Some(own) = mount.prefix.as_deref().filter(|_| !mount.unresolved) else {
            return PrefixResolution::Unresolved {
                reason: format!(
                    "mounted at {}:{} under a pattern that is not a plain string",
                    mount.owner, mount.at.start_line
                ),
            };
        };
        match self.prefix_at(&mount.owner, mount.at, walk) {
            PrefixResolution::Known { prefix, .. }
                if mount.possible && !(prefix.is_empty() && own.is_empty()) =>
            {
                PrefixResolution::Unresolved {
                    reason: format!(
                        "may be mounted at {}:{}, whose target matches more than one file, or only \
                         one in another directory tree",
                        mount.owner, mount.at.start_line
                    ),
                }
            }
            PrefixResolution::Known {
                prefix, mut chain, ..
            } => {
                chain.push(format!("{}:{}", mount.owner, mount.at.start_line));
                PrefixResolution::Known {
                    prefix: prefix + own,
                    chain,
                    rests_on: Vec::new(),
                }
            }
            other => other,
        }
    }

    /// Every prefix a position can be served under. Two chains that meet
    /// again higher up are both followed; what a place resolved to is kept,
    /// so it is walked once however many chains pass through it.
    fn serving_at(
        &self,
        file: &str,
        span: Span,
        walk: &mut Walk<Vec<Option<String>>>,
    ) -> Vec<Option<String>> {
        let (here, mounts) = self.place(file, span);
        if let Some(done) = walk.done.get(&here) {
            return done.clone();
        }
        if walk.path.len() > MAX_MOUNT_DEPTH || walk.path.contains(&here) {
            return vec![None];
        }
        walk.path.push(here.clone());
        // Production code only test modules mount under a prefix: whether
        // production serves it there, at the root, or somewhere this analysis
        // cannot see depends on settings it does not read.
        let test_only = !is_test_module(file)
            && !mounts.is_empty()
            && mounts.iter().all(|m| is_test_module(&m.owner))
            && mounts.iter().any(|m| m.prefix.as_deref() != Some(""));
        let mut prefixes = if test_only {
            vec![None]
        } else if mounts.is_empty() {
            if self.roots.contains(file) {
                vec![Some(String::new())]
            } else {
                // Django serves a module on its own only as `ROOT_URLCONF`,
                // which binds `urlpatterns`; this one is mounted by something
                // this analysis did not resolve.
                vec![None]
            }
        } else {
            let mut prefixes = Vec::new();
            for mount in mounts {
                let Some(own) = mount.prefix.as_deref().filter(|_| !mount.unresolved) else {
                    prefixes.push(None);
                    continue;
                };
                for above in self.serving_at(&mount.owner, mount.at, walk) {
                    let served = above.map(|above| above + own);
                    prefixes.push(served.filter(|p| !mount.possible || p.is_empty()));
                }
            }
            prefixes
        };
        walk.path.pop();
        prefixes.sort();
        prefixes.dedup();
        if prefixes.len() > MAX_SERVING_PREFIXES {
            prefixes = vec![None];
        }
        walk.done.insert(here, prefixes.clone());
        prefixes
    }
}

/// Finds what an inclusion in `file` at `at` mounts: usually one target, two
/// when a name is bound both by an import and by an assignment.
fn resolve_target(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    target: &IncludedUrlConf,
    at: Span,
) -> Vec<Target> {
    match target {
        IncludedUrlConf::Module { specifier } => {
            vec![match modules.python_module(specifier, &file.path) {
                PythonModule::File(path) => Target::File(path),
                PythonModule::Ambiguous(paths) => {
                    Target::OneOf(paths.into_iter().map(Target::File).collect())
                }
                PythonModule::Outside => Target::Unknown,
            }]
        }
        IncludedUrlConf::Inline { span } => vec![Target::Region(file.path.clone(), *span)],
        // `include(part.api.part_api_urls)` after `import part.api`: Python
        // reads the dotted name through what the file binds its first part
        // to. When an import binds it to a module, the name spells a module or
        // a list in one, and it composes like any other mount. When the first
        // part is an object (`router.urls`, a local `api = Api()`, a name an
        // import binds to one) or is not bound at all, the target is unknown.
        // A mount inside a function reads the module's bindings when it is
        // called, so every module-level binding counts, wherever it is.
        IncludedUrlConf::Name { name } => match name.split_once('.') {
            None => resolve_name(modules, file, name, at),
            Some((head, _)) if declares(file, head) => vec![Target::Unknown],
            Some((head, rest)) => known_or_unknown(
                import_bindings(file, head, at_module_scope(file, at).then_some(at))
                    .iter()
                    .map(|module| dotted_target(modules, file, &join_module(module, rest))),
            ),
        },
        IncludedUrlConf::Other { .. } => vec![Target::Unknown],
    }
}

/// The project module, or the list inside one, that a dotted module path
/// spells: `pkg.urls`, `pkg.api.api_urls`, or `pkg.urls.urlpatterns`, which
/// is the whole module, every entry appended later included.
///
/// A part that the package before it declares is an object, not a submodule:
/// with `c = Router()` in `pkg/__init__.py`, `pkg.c.urls` is the router's
/// attribute, and the path spells nothing. So is a part the package binds by
/// an import to anything but that submodule: with `from .v2 import api` in
/// `pkg/__init__.py`, `pkg.api` is `pkg.v2.api`, which this analysis does not
/// follow.
fn dotted_target(modules: &ModuleIndex<'_>, file: &FileAnalysis, dotted: &str) -> Target {
    let dots = dotted.len() - dotted.trim_start_matches('.').len();
    let parts: Vec<&str> = dotted[dots..].split('.').collect();
    for k in 1..parts.len().saturating_sub(1) {
        let package = format!("{}{}", &dotted[..dots], parts[..k].join("."));
        let Some(package_path) = modules.resolve_python_module(&package, &file.path) else {
            continue;
        };
        let Some(package_file) = modules.file(&package_path) else {
            continue;
        };
        let submodule = join_module(&package, parts[k]);
        let submodule_path = modules.resolve_python_module(&submodule, &file.path);
        let rebound = import_bindings(package_file, parts[k], None)
            .iter()
            .any(|bound| {
                let same = match (
                    modules.resolve_python_module(bound, &package_path),
                    &submodule_path,
                ) {
                    (Some(a), Some(b)) => a == *b,
                    // A namespace package resolves to no file; compare the
                    // names (`from . import api` in `pkg`).
                    _ => *bound == format!(".{}", parts[k]) || *bound == submodule,
                };
                !same
            });
        if declares(package_file, parts[k]) || rebound {
            return Target::Unknown;
        }
    }
    match modules.python_module(dotted, &file.path) {
        PythonModule::File(path) => return Target::File(path),
        PythonModule::Ambiguous(paths) => {
            return Target::OneOf(paths.into_iter().map(Target::File).collect());
        }
        PythonModule::Outside => {}
    }
    let Some((module, list)) = dotted.rsplit_once('.') else {
        return Target::Unknown;
    };
    match modules.python_module(module, &file.path) {
        PythonModule::File(path) => list_target(modules, path, list),
        PythonModule::Ambiguous(paths) => Target::OneOf(
            paths
                .into_iter()
                .map(|path| list_target(modules, path, list))
                .collect(),
        ),
        PythonModule::Outside => Target::Unknown,
    }
}

/// The list `name` in the module at `path`: the whole module for its
/// `urlpatterns`.
fn list_target(modules: &ModuleIndex<'_>, path: String, name: &str) -> Target {
    if name == "urlpatterns" {
        return Target::File(path);
    }
    modules
        .file(&path)
        .and_then(|f| module_list(f, name))
        .map_or(Target::Unknown, |span| Target::Region(path, span))
}

/// A bare name in a mount: a list in this file, an imported list, or an
/// imported module.
///
/// Every binding in force where the name is used is mounted: every list the
/// file assigns to it before the mount, and every module-level import before
/// the mount that binds it (for a mount inside a function, every module-level
/// binding). Python takes one of them, but an import
/// and an assignment, or two imports, are usually alternatives this analysis
/// cannot choose between (`try: from extras.urls import extra_urls` /
/// `except ImportError: extra_urls = []`), so both are mounted.
fn resolve_name(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    name: &str,
    at: Span,
) -> Vec<Target> {
    let before = at_module_scope(file, at).then_some(at);
    let mut targets: Vec<Target> = local_lists(file, name, at, before)
        .into_iter()
        .map(|span| Target::Region(file.path.clone(), span))
        .collect();
    for module in import_bindings(file, name, before) {
        // `from .analytic import urlpatterns as analytic_urls` is the whole
        // module; `from .api import extra_patterns` only that list;
        // `from project.license import urls` and `import shop.urls as
        // shop_urls` a module.
        match dotted_target(modules, file, &module) {
            Target::Unknown => {}
            found => targets.push(found),
        }
    }
    if !targets.is_empty() {
        return targets;
    }
    // Nothing the imports spell directly: a list re-exported through a
    // package, which the symbol lookup follows.
    if let Some(found) = modules.ambiguous_python(file, name) {
        return vec![Target::OneOf(
            found
                .declarations
                .into_iter()
                .map(|(path, name)| list_target(modules, path, &name))
                .collect(),
        )];
    }
    vec![match modules.resolve_python(file, name) {
        Resolution::Declared {
            file: declared_in, ..
        } if declared_in == file.path => Target::Unknown,
        Resolution::Declared {
            file: declared_in,
            name: declared,
            ..
        } if declared == "urlpatterns" => Target::File(declared_in),
        Resolution::Declared {
            file: declared_in,
            name: declared,
            ..
        } => modules
            .file(&declared_in)
            .and_then(|f| module_list(f, &declared))
            .map_or(Target::Unknown, |span| Target::Region(declared_in, span)),
        _ => Target::Unknown,
    }]
}

/// The targets found, or one unknown target when there are none.
fn known_or_unknown(targets: impl Iterator<Item = Target>) -> Vec<Target> {
    let found: Vec<Target> = targets
        .filter(|target| !matches!(target, Target::Unknown))
        .collect();
    if found.is_empty() {
        vec![Target::Unknown]
    } else {
        found
    }
}

/// The dotted paths the module-level imports in `file` bind `name` to, in
/// source order: every one before `at`, or every one in the file when `at` is
/// `None` (what another module sees as the attribute).
///
/// `import a.b` binds `a` to `a`; `import a.b as c` binds `c` to `a.b`;
/// `from p import c` and `from p import x as c` bind `c` to `p.c` or `p.x`,
/// a submodule or a name inside `p`. An import inside a function or class
/// binds nothing at module level. Two imports of one name are usually
/// alternatives (`try`/`except ImportError`, `if`/`else`), which this
/// analysis does not tell apart from a rebinding, so all are returned.
fn import_bindings(file: &FileAnalysis, name: &str, at: Option<Span>) -> Vec<String> {
    let mut bound: Vec<String> = Vec::new();
    for import in &file.imports {
        let before = at.is_none_or(|at| {
            (import.span.start_line, import.span.start_column) <= (at.start_line, at.start_column)
        });
        if !before || !at_module_scope(file, import.span) {
            continue;
        }
        let module = if let Some(named) = import
            .named
            .iter()
            .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
        {
            join_module(&import.specifier, &named.imported)
        } else if !import.named.is_empty() {
            continue;
        } else {
            match import.namespace_name.as_deref() {
                Some(alias) if alias == name => import.specifier.clone(),
                None if import.specifier.split('.').next() == Some(name) => name.to_owned(),
                _ => continue,
            }
        };
        if !bound.contains(&module) {
            bound.push(module);
        }
    }
    bound
}

/// Whether a module binds `urlpatterns` at module level, and so could be
/// `ROOT_URLCONF`: it assigns it, imports it by that name, or star-imports a
/// module that binds it (then usually extends it with `+=`), at most
/// [`MAX_STAR_HOPS`] star imports away.
fn binds_urlpatterns(modules: &ModuleIndex<'_>, file: &FileAnalysis, hops: usize) -> bool {
    if module_list(file, "urlpatterns").is_some() {
        return true;
    }
    file.imports
        .iter()
        .filter(|import| at_module_scope(file, import.span))
        .any(|import| {
            if import
                .named
                .iter()
                .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == "urlpatterns")
            {
                return true;
            }
            import.named.is_empty()
                && import.namespace_name.as_deref() == Some("*")
                && hops < MAX_STAR_HOPS
                && match modules.python_module(&import.specifier, &file.path) {
                    PythonModule::File(path) => vec![path],
                    // Bound whichever file it is, when each of them does.
                    PythonModule::Ambiguous(paths) => paths,
                    PythonModule::Outside => return false,
                }
                .iter()
                .all(|path| {
                    modules
                        .file(path)
                        .is_some_and(|star| binds_urlpatterns(modules, star, hops + 1))
                })
        })
}

/// Whether `span` sits outside every function and class in `file`.
fn at_module_scope(file: &FileAnalysis, span: Span) -> bool {
    !file.symbols.iter().any(|s| {
        matches!(
            s.kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
        ) && contains(s.span, span)
    })
}

/// A test module, recognised by name: under a `tests` or `test` directory,
/// matching Django's default test pattern `test*.py` (`tests.py`,
/// `test_views.py`, `testcases.py`), pytest's `*_test.py`, or named
/// `*_tests.py` or `conftest.py`.
fn is_test_module(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts.pop().unwrap_or_default();
    let stem = file.strip_suffix(".py").unwrap_or(file);
    parts.iter().any(|dir| *dir == "tests" || *dir == "test")
        || stem == "conftest"
        || stem.starts_with("test")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
}

/// `module` followed by `rest`, keeping a relative import's dots as Python
/// reads them: `.` + `api` is `.api`, `pkg` + `api` is `pkg.api`.
fn join_module(module: &str, rest: &str) -> String {
    if module.ends_with('.') {
        format!("{module}{rest}")
    } else {
        format!("{module}.{rest}")
    }
}

/// The lists a bare name may refer to where `at` uses it: every module-level
/// assignment of `name` that starts before `before` (anywhere when `None`)
/// and does not hold `at`. Assignments are usually alternatives
/// (`if`/`else`, `try`/`except`, `x = format_suffix_patterns(x)`), which
/// this analysis does not tell apart. The right-hand side of
/// `urlpatterns = [path("api/", include(urlpatterns))]` reads the binding
/// before the assignment, never the list being built.
fn local_lists(file: &FileAnalysis, name: &str, at: Span, before: Option<Span>) -> Vec<Span> {
    file.symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none() && s.kind == SymbolKind::Variable)
        .filter(|s| {
            before.is_none_or(|b| {
                (s.span.start_line, s.span.start_column) <= (b.start_line, b.start_column)
            }) && !contains(s.span, at)
        })
        .map(|s| s.span)
        .collect()
}

/// Whether `file` declares `name` at module level as a variable, class or
/// function: an object, not a module.
fn declares(file: &FileAnalysis, name: &str) -> bool {
    file.symbols.iter().any(|s| {
        s.name == name
            && s.enclosing.is_none()
            && matches!(
                s.kind,
                SymbolKind::Variable | SymbolKind::Class | SymbolKind::Function
            )
    })
}

/// A module-level variable named `name` in `file`, by the span of its first
/// assignment: what another module's `include(pkg.mod.name)` mounts.
fn module_list(file: &FileAnalysis, name: &str) -> Option<Span> {
    file.symbols
        .iter()
        .find(|s| s.name == name && s.enclosing.is_none() && s.kind == SymbolKind::Variable)
        .map(|s| s.span)
}

/// Whether `outer` encloses `inner` (or is it).
pub(crate) fn contains(outer: Span, inner: Span) -> bool {
    (outer.start_line, outer.start_column) <= (inner.start_line, inner.start_column)
        && (inner.end_line, inner.end_column) <= (outer.end_line, outer.end_column)
}

/// The pattern characters `normalize` treats as a regex: such a path is
/// never composed, because it is never interpreted.
fn looks_like_regex(text: &str) -> bool {
    text.contains(['^', '$', '\\', '[', ']', '+', '?', '(', ')'])
}

fn cycle() -> PrefixResolution {
    PrefixResolution::Unresolved {
        reason: "mounts cycle or nest deeper than this analysis follows".to_owned(),
    }
}
