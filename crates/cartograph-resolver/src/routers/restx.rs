//! Where flask-restx, and flask-restplus before it, serves a route (#326).
//!
//! ```text
//! api = Api(blueprint, prefix="/v1")
//! users = Namespace("users")                    its path is "/users"
//! api.add_namespace(users, path="/people")      or this one, instead
//! @users.route("/me")
//!        ─► the blueprint's prefix, then "/v1", then "/people", then "/me"
//! ```
//!
//! The parts are put one after the other, with nothing between them. An `Api`
//! is made on an application or a blueprint, or given one by `init_app`, and
//! one never seen given any is taken to be on an application, as `Api()` nearly
//! always is. A namespace is served nowhere until an `Api` has it, so one that
//! is added to none in sight is refused.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{Callee, FileAnalysis, RouterDeclaration, Span};

use super::prefix::add_defaults;
use super::{
    Declared, Located, MAX_INCLUSION_DEPTH, Mounts, Names, PrefixResolution, RouterId, Stated,
    agreed, application_at, argument, compose, is_application_class, is_from, is_test_path,
    own_name, refused, too_deep,
};

/// The modules of flask-restx, by the first part of their name.
const LIBRARIES: [&str; 2] = ["flask_restx", "flask_restplus"];

/// What a class of the project may define to change where it is served.
pub(super) const PATH_MEMBERS: [&str; 6] = [
    "__init__",
    "namespace",
    "add_namespace",
    "ns_urls",
    "path",
    "_complete_url",
];

/// What a flask-restx object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Restx {
    Api,
    Namespace,
}

/// Where an `Api` is made, or a namespace added.
#[derive(Debug)]
pub(super) struct RestxMount {
    /// The application or blueprint, or the `Api`. `None` when it is not
    /// identified.
    parent: Option<RouterId>,
    /// The path stated where a namespace is added.
    path: Stated,
}

/// Every mount of each flask-restx object.
pub(super) type RestxMounts = HashMap<RouterId, Vec<RestxMount>>;

/// Whether some file imports the library.
pub(super) fn is_used(files: &[FileAnalysis]) -> bool {
    files.iter().flat_map(|f| &f.imports).any(|i| {
        let library = i.specifier.split('.').next().unwrap_or_default();
        LIBRARIES.contains(&library)
    })
}

/// The routers `file` declares, and what may be flask-restx objects.
pub(super) fn declarations(file: &FileAnalysis) -> impl Iterator<Item = &RouterDeclaration> {
    file.routers.iter().chain(&file.router_facts.restx)
}

fn is_api_class(file: &FileAnalysis, class: &str) -> bool {
    own_name(file, class) == "Api" && is_from(file, class, &LIBRARIES)
}

fn is_namespace_class(file: &FileAnalysis, class: &str) -> bool {
    own_name(file, class) == "Namespace" && is_from(file, class, &LIBRARIES)
}

/// Whether `class`, as `file` writes it, is the library's `Api` or `Namespace`.
pub(super) fn is_restx_class(file: &FileAnalysis, class: &str) -> bool {
    is_api_class(file, class) || is_namespace_class(file, class)
}

/// Whether a name is one namespaces are given: `ns`, `users_ns`,
/// `users_namespace`.
pub(super) fn is_namespace_name(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    last == "ns" || last.ends_with("_ns") || last.ends_with("namespace")
}

impl<'a> Names<'a> {
    /// What the library makes of `router`, when its class is the library's or
    /// derives from one of its. flask-smorest and flask-restful have an `Api`
    /// too, which is none of these.
    pub(super) fn restx_kind(
        &self,
        file: &'a FileAnalysis,
        router: &RouterDeclaration,
    ) -> Option<Restx> {
        let class = router.constructor.as_str();
        // `api.namespace("users")`.
        if class == "namespace" || is_namespace_class(file, class) {
            return Some(Restx::Namespace);
        }
        if is_api_class(file, class) {
            return Some(Restx::Api);
        }
        let (module, class) = self.class_named(file, class, router.span)?;
        if self.inherits(module, class, is_api_class) {
            Some(Restx::Api)
        } else {
            self.inherits(module, class, is_namespace_class)
                .then_some(Restx::Namespace)
        }
    }

    pub(super) fn is_restx(&self, id: &RouterId, kind: Restx) -> bool {
        self.declared.get(id).is_some_and(|d| d.restx == Some(kind))
    }

    /// `UserDto.api`: the flask-restx object a class of the project holds,
    /// which is one object whoever names it.
    pub(super) fn restx_of_a_class(
        &self,
        file: &'a FileAnalysis,
        class: &str,
        attribute: &str,
        at: Span,
    ) -> Option<RouterId> {
        if !self.uses_restx {
            return None;
        }
        let (module, class) = self.class_named(file, class, at)?;
        let id = RouterId {
            file: module.path.clone(),
            name: format!("self.{attribute}"),
            scope: Some(class.span),
        };
        let in_its_body = |r: &RouterDeclaration| {
            r.name == attribute && self.class_of(module, r.span) == Some(class.span)
        };
        (self.declared.get(&id)?.restx.is_some() && declarations(module).any(in_its_body))
            .then_some(id)
    }

    /// Where each `Api` is made and each namespace is added. What is added but
    /// not built as a namespace goes to `unrecognised`, and an application
    /// known only by its name to `same_named`.
    pub(super) fn restx_mounts(
        &self,
        unrecognised: &mut HashSet<RouterId>,
        same_named: &mut Vec<RouterId>,
    ) -> RestxMounts {
        let mut mounts = RestxMounts::new();
        if !self.declared.values().any(|d| d.restx.is_some()) {
            return mounts;
        }
        for file in self.files {
            let in_test = is_test_path(&file.path);
            for (id, mount) in self
                .restx_made(file)
                .into_iter()
                .chain(self.restx_initialised(file))
                .chain(self.restx_added(file, unrecognised))
            {
                // A test's application says nothing about the deployed one.
                if in_test && !is_test_path(&id.file) {
                    continue;
                }
                if let Some(parent) = &mount.parent {
                    if !self.declared.contains_key(parent) {
                        same_named.push(parent.clone());
                    }
                }
                mounts.entry(id).or_default().push(mount);
            }
        }
        mounts
    }

    /// `api = Api(app)` and `ns = api.namespace("users")`.
    fn restx_made(&self, file: &'a FileAnalysis) -> Vec<(RouterId, RestxMount)> {
        let mut made = Vec::new();
        for router in declarations(file).filter(|r| r.flask_restx) {
            let id = self.id_of(file, router);
            let (Some(on), Some(kind)) = (
                &router.made_on,
                self.declared.get(&id).and_then(|d| d.restx),
            ) else {
                continue;
            };
            let parent = match kind {
                Restx::Api => self.restx_host(file, on, router.span),
                Restx::Namespace => self.restx_api(file, on, router.span),
            };
            made.push((id, RestxMount::plain(parent)));
        }
        made
    }

    /// `api.init_app(app)`.
    fn restx_initialised(&self, file: &'a FileAnalysis) -> Vec<(RouterId, RestxMount)> {
        let mut initialised = Vec::new();
        for call in &file.calls {
            let Callee::Member { object, property } = &call.callee else {
                continue;
            };
            // `[api.init_app(app) for api in apis]` is not the file's `api`.
            if property != "init_app" || call.bound_in_expression {
                continue;
            }
            let Some(api) = self.restx_api(file, &object.join("."), call.span) else {
                continue;
            };
            // `api.init_app()` gives it none, and nothing is kept of the call.
            let Some(passed) = self.scopes(file).passed.get(&call.span) else {
                continue;
            };
            let host = argument(passed, "app", Some(0))
                .and_then(|app| self.restx_host(file, &app.written(), call.span));
            initialised.push((api, RestxMount::plain(host)));
        }
        initialised
    }

    /// `api.add_namespace(users, path="/users")`.
    fn restx_added(
        &self,
        file: &'a FileAnalysis,
        unrecognised: &mut HashSet<RouterId>,
    ) -> Vec<(RouterId, RestxMount)> {
        let mut added = Vec::new();
        for inclusion in file.router_inclusions.iter().filter(|i| i.adds_namespace) {
            let (certain, children) = match self.child(file, inclusion) {
                Located::OneOf(all) => (false, all),
                child => (true, vec![child]),
            };
            let parent = self
                .restx_api(file, &inclusion.parent, inclusion.span)
                .filter(|_| certain);
            for child in children {
                let (namespace, not_built) = child.mounted();
                unrecognised.extend(not_built);
                if let Some(id) = namespace.filter(|id| self.is_restx(id, Restx::Namespace)) {
                    let mount = RestxMount {
                        parent: parent.clone(),
                        path: self.prefix_of(file, inclusion),
                    };
                    added.push((id, mount));
                }
            }
        }
        added
    }

    /// The application or blueprint an `Api` is made on, named as for a
    /// `register_blueprint`.
    fn restx_host(&self, file: &'a FileAnalysis, name: &str, at: Span) -> Option<RouterId> {
        // `Api(Flask(__name__))`.
        let built = name
            .strip_suffix("()")
            .is_some_and(|class| is_application_class(file, class));
        if built {
            return Some(application_at(file, name, at));
        }
        self.registrar(file, name, at)
    }

    /// The `Api` that `name` is, followed to what a parameter is passed.
    fn restx_api(&self, file: &'a FileAnalysis, name: &str, at: Span) -> Option<RouterId> {
        let is_api = |id: &RouterId| self.is_restx(id, Restx::Api);
        let located = match name.strip_suffix("()") {
            // `get_api().add_namespace(users)`.
            Some(callee) => self.produced(self.call(file, callee, at, 0), None),
            None => self.locate(file, name, at, 0),
        };
        if let Located::At(id) | Located::Returned { router: id, .. } = located {
            return Some(id).filter(is_api);
        }
        let given = self.given(file, name, at)?;
        let (first, others) = given.routers.split_first()?;
        (!given.unread && is_api(first) && others.iter().all(|id| id == first))
            .then(|| first.clone())
    }
}

impl RestxMount {
    fn plain(parent: Option<RouterId>) -> Self {
        Self {
            parent,
            path: Stated::default(),
        }
    }
}

/// The prefix the routes of an `Api` or a namespace are served under.
pub(super) fn compose_restx(
    id: &RouterId,
    declared: &Declared,
    kind: Restx,
    graph: &Mounts,
    depth: usize,
) -> PrefixResolution {
    if depth > MAX_INCLUSION_DEPTH {
        return too_deep();
    }
    let refuse = |why: &str| refused(id, why);
    // A path stated where a namespace is added takes the place of its own.
    let replaceable = kind == Restx::Namespace && declared.only_prefix_unread;
    if let Some(reason) = declared.unreadable.filter(|_| !replaceable) {
        return refuse(reason);
    }
    let own = declared.own_prefix(graph.trusting);
    if let Err(reason) = own.as_ref().map_err(String::as_str) {
        if kind == Restx::Api {
            return refuse(reason);
        }
    }
    let mounts = graph.restx.get(id).map(Vec::as_slice).unwrap_or_default();
    agreed(mounts.iter().map(|mount| {
        let path = mount.path.read(graph.trusting);
        let Some(parent) = &mount.parent else {
            // The path takes the place of its own, unless that is empty.
            let inner = path.ok().and_then(|path| match path.text() {
                "" if path.rests_on.is_empty() => own.as_ref().ok().copied(),
                _ => Some(path),
            });
            return refuse(match kind {
                Restx::Api => {
                    "is made on an application or a blueprint this analysis cannot identify"
                }
                Restx::Namespace => "is added to an `Api` this analysis cannot identify",
            })
            .followed_by(inner, concatenated);
        };
        let path = match path {
            Ok(path) => path,
            Err(why) => return refuse(&format!("is added with a path {why}")),
        };
        // An empty one counts as none.
        let inner = match &own {
            _ if !path.text().is_empty() => path,
            Ok(own) => *own,
            Err(reason) => return refuse(reason),
        };
        match compose(parent, graph, &mut HashSet::new(), depth + 1) {
            PrefixResolution::Known {
                prefix,
                mut chain,
                mut rests_on,
            } => {
                chain.push(id.name.clone());
                // One that is empty decides too: that its own path counts.
                add_defaults(&mut rests_on, path.rests_on);
                add_defaults(&mut rests_on, inner.rests_on);
                PrefixResolution::Known {
                    prefix: concatenated(&prefix, inner.text()),
                    chain,
                    rests_on,
                }
            }
            // An empty default decides too.
            other => {
                let is_known = path.rests_on.is_empty();
                other.followed_by(is_known.then_some(inner), concatenated)
            }
        }
    }))
    .unwrap_or_else(|| match kind {
        Restx::Api => PrefixResolution::Known {
            prefix: own.as_ref().map_or("", |own| own.text()).to_owned(),
            chain: vec![id.name.clone()],
            rests_on: own.map(|own| own.rests_on.to_vec()).unwrap_or_default(),
        },
        Restx::Namespace => refuse("is added to no `Api` this analysis can see"),
    })
}

/// `inner` after `outer`, with nothing between them. Werkzeug serves a rule
/// with several slashes together at the path with one.
fn concatenated(outer: &str, inner: &str) -> String {
    let mut joined = String::with_capacity(outer.len() + inner.len());
    for c in outer.chars().chain(inner.chars()) {
        if c != '/' || !joined.ends_with('/') {
            joined.push(c);
        }
    }
    joined
}
