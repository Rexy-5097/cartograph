//! Where each route the project declares is served.

use std::collections::{HashMap, HashSet};

use cartograph_core::NodeKind;
use cartograph_graph::names::own_name;
use cartograph_parser::model::{FileAnalysis, RouteDeclarationStyle, RouteObservation, Span};
use cartograph_resolver::{
    Allowed, CanonicalRoute, Dispatch, HandlerIndex, ModuleIndex, NormalizationNote, Place,
    PrefixResolution, RouterIndex, Scope, Unread, UnreadPrefix, UrlConfIndex,
    normalize_route_declaration, read_route_path, test_only_files, with_composed_prefix,
    with_known_end,
};

use crate::pipeline::Totals;

/// What says where the project's routes are served.
///
/// A route's served path is not the path its declaration states: the router it
/// is registered on may carry a prefix, and that router may itself be included
/// in another.
pub(crate) struct Serving<'a> {
    routers: RouterIndex,
    /// A Django URL-conf entry has no receiver; what mounts it is an
    /// `include(...)` or a spread elsewhere.
    urlconfs: UrlConfIndex,
    /// The files whose routes only tests declare (#343).
    in_tests: HashSet<&'a str>,
    /// The `if` and `match` statements of each file that has any.
    choices: HashMap<&'a str, &'a [Span]>,
    /// The functions that have an attribute `methods`.
    with_methods: HashSet<&'a str>,
    /// The views that the entries of a URL conf name.
    handlers: &'a HandlerIndex,
}

impl<'a> Serving<'a> {
    pub(crate) fn build(
        analyses: &'a [FileAnalysis],
        modules: &ModuleIndex<'a>,
        handlers: &'a HandlerIndex,
    ) -> Self {
        Self {
            routers: RouterIndex::build(analyses, modules),
            urlconfs: UrlConfIndex::build(analyses, modules),
            in_tests: test_only_files(analyses, modules),
            choices: analyses
                .iter()
                .filter(|file| !file.module_facts.choices.is_empty())
                .map(|file| (file.path.as_str(), file.module_facts.choices.as_slice()))
                .collect(),
            with_methods: analyses
                .iter()
                .flat_map(|file| file.module_facts.methods_set_on.iter())
                .map(String::as_str)
                .collect(),
            handlers,
        }
    }

    pub(crate) fn routers(&self) -> &RouterIndex {
        &self.routers
    }

    fn place_of(&self, file: &FileAnalysis, route: &RouteObservation) -> Option<Place> {
        if route.style == RouteDeclarationStyle::UrlConfEntry {
            self.urlconfs.place_of(&file.path, route.span)
        } else {
            self.routers.place_of(&file.path, route).cloned()
        }
    }

    /// Whether a statement on the way to a route is in an `if`.
    fn is_conditional(&self, place: &Place) -> bool {
        place.steps.iter().any(|step| {
            let choices = self.choices.get(step.file.as_str());
            choices.is_some_and(|choices| choices.iter().any(|choice| step.is_in(*choice)))
        })
    }

    /// The methods of a route that does not state them (#343).
    fn allowed(&self, file: &FileAnalysis, route: &RouteObservation) -> Option<Allowed> {
        if route.style == RouteDeclarationStyle::UrlConfEntry {
            let handler = route.handler.as_deref()?;
            let methods = self.handlers.methods_of(&file.path, handler)?;
            return Some(Allowed {
                methods: methods.to_vec(),
                passes_on: false,
            });
        }
        let unstated = &file.module_facts.routes_without_methods;
        if !unstated.contains(&route.span) || !self.routers.defaults_to_get(&file.path, route) {
            return None;
        }
        if route.style != RouteDeclarationStyle::Registration {
            return Some(Allowed::by_default());
        }
        // `view = Orders.as_view("orders")`, then `view_func=view`: the methods
        // are those of the class, and which that is was not followed.
        let view = self.handlers.registered(&file.path, route.span)?;
        if view.kind == NodeKind::Class {
            let methods = self.handlers.served_by(view)?;
            return Some(Allowed {
                methods: methods.to_vec(),
                passes_on: true,
            });
        }
        let is_plain = !self.with_methods.contains(own_name(&view.name));
        (view.kind == NodeKind::Function && is_plain).then(Allowed::by_default)
    }

    /// What is known of the path of a route that is not read (#323). `None` also
    /// when where it is served is not known either.
    fn unread(
        &self,
        file: &str,
        route: &RouteObservation,
        mount: Option<&PrefixResolution>,
        placed: &CanonicalRoute,
    ) -> Option<Unread> {
        let noted = |note| placed.notes.contains(&note);
        if noted(NormalizationNote::MountPrefixUnknown) {
            return None;
        }
        let is_regex = noted(NormalizationNote::RegexNotInterpreted);
        if route.style == RouteDeclarationStyle::UrlConfEntry {
            let around = self.urlconfs.prefix_for(file, route.span);
            return Unread::of(route, around.known()?, is_regex);
        }
        let around = mount.and_then(PrefixResolution::known);
        Unread::of(route, around.unwrap_or_default(), is_regex)
    }

    /// Adds the routes `analysis` declares, at the paths they are served on.
    pub(crate) fn collect_routes(
        &self,
        analysis: &FileAnalysis,
        scope: &Scope,
        backend: &mut Vec<CanonicalRoute>,
        totals: &mut Totals,
    ) {
        let (routers, urlconfs) = (&self.routers, &self.urlconfs);
        // A decorator on a parameter serves one path for each router its function
        // is called with.
        let endpoints = analysis
            .routes
            .iter()
            // `path("api/", api.urls)` mounts a django-ninja API (#262).
            .filter(|route| !routers.is_ninja_mount(&analysis.path, route));
        let served = endpoints.flat_map(|route| {
            let mut mounts = routers.prefixes_for_route(&analysis.path, route);
            let first = mounts.next();
            std::iter::once((route, first)).chain(mounts.map(move |mount| (route, Some(mount))))
        });
        for (written, mount) in served {
            let read = read_route_path(written, scope);
            let route = read.as_ref().unwrap_or(written);
            let place = self.place_of(analysis, route);
            let placed = |composed: Option<&_>| {
                let mut placed = normalize_route_declaration(
                    composed.unwrap_or(route),
                    &analysis.path,
                    analysis.language,
                );
                placed.dispatch = Dispatch {
                    in_tests: self.in_tests.contains(analysis.path.as_str()),
                    names_no_view: analysis
                        .module_facts
                        .routes_without_view
                        .contains(&route.span),
                    is_conditional: place.as_ref().is_some_and(|p| self.is_conditional(p)),
                    place: place.clone(),
                    unread: None,
                    allowed: self.allowed(analysis, route),
                    prefix_defaults: mount.map_or_else(Vec::new, |m| m.rests_on().to_vec()),
                    prefix_unread: None,
                };
                placed
            };
            if mount.is_some_and(|m| m.known().is_none()) {
                totals.unresolved_mounts += 1;
                let conditional = routers
                    .conditional_prefix_for_route(&analysis.path, route)
                    .and_then(|m| with_composed_prefix(route, m));
                let mut candidate = placed(conditional.as_ref());
                candidate.notes.push(NormalizationNote::MountPrefixUnknown);
                if let Some(mount @ PrefixResolution::Unresolved { reason, .. }) = mount {
                    let ending = with_known_end(route, mount).filter(|_| conditional.is_none());
                    let ending = ending.map(|route| placed(Some(&route)).path);
                    candidate.dispatch.prefix_unread = Some(UnreadPrefix {
                        reason: reason.clone(),
                        path: ending.unwrap_or_else(|| candidate.path.clone()),
                    });
                }
                backend.push(candidate);
                continue;
            }
            let composed = mount
                .and_then(|m| with_composed_prefix(route, m))
                .or_else(|| urlconfs.served(&analysis.path, route));
            if composed.is_some() {
                totals.routes_composed += 1;
            }
            // Every URL-conf entry whose placement is not a path it is known to
            // be served on is marked, so no request is joined to it (issue
            // #122).
            let mut placed =
                urlconfs.mark_unknown_prefix(&analysis.path, route, placed(composed.as_ref()));
            placed.dispatch.unread = self.unread(&analysis.path, route, mount, &placed);
            backend.push(placed);
        }
    }
}
