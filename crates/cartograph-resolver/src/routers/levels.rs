//! Which `dependencies=` hold for a `FastAPI` endpoint beside its own (#318).
//!
//! ```text
//! app = FastAPI(dependencies=[Depends(verify_key)])
//! router = APIRouter(dependencies=[Depends(load_tenant)])
//! app.include_router(router, dependencies=[Depends(write_audit)])
//! @router.get("/orders")
//!        ─► load_tenant, write_audit and verify_key run for it
//! ```
//!
//! A router keeps its own list wherever it is mounted. What its mounts add holds
//! only where every one of them is known, and only what they all add: a list on
//! one of two mounts runs for one path of the endpoint and not for the other. An
//! inclusion whose router is not identified (`for r in ROUTERS:
//! app.include_router(r)`) may be one more mount of any router. It is not taken for
//! one, which would leave most projects that have a loop without these links, but
//! what holds only if it is none says so ([`Holds::unless`]).
//!
//! The way up ends at an application. One that is mounted in another answers for
//! itself, and the other's dependencies do not run.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_parser::model::{FileAnalysis, RouterDeclaration, Span};

use super::{Located, MAX_INCLUSION_DEPTH, Mounts, Names, RouterId, RouterIndex, imports_name};

/// A `dependencies=` that holds for an endpoint, by where it is stated.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Level {
    pub(crate) file: String,
    /// The declaration or the inclusion, as in
    /// [`DependsList::on`](cartograph_parser::depends::DependsList::on).
    pub(crate) on: Span,
    pub(crate) of: LevelOf,
}

/// What a [`Level`] is given to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LevelOf {
    Application,
    Router,
    Inclusion,
}

/// A [`Level`] of one endpoint.
#[derive(Debug)]
pub(crate) struct Holds {
    pub(crate) level: Level,
    /// The place of an inclusion that may put the endpoint on a path without it.
    pub(crate) unless: Option<String>,
}

/// The [`Level`]s of every endpoint that has any, by its file and place.
#[derive(Default)]
pub(super) struct Levels {
    by_endpoint: HashMap<String, HashMap<Span, Rc<[Holds]>>>,
}

impl RouterIndex {
    /// The lists of dependencies that hold for the endpoint at `at` in `file`,
    /// its own left aside: the nearest first.
    pub(crate) fn levels_of(&self, file: &str, at: Span) -> &[Holds] {
        let of_the_file = self.levels.by_endpoint.get(file);
        of_the_file
            .and_then(|levels| levels.get(&at))
            .map(|levels| &**levels)
            .unwrap_or_default()
    }
}

impl Levels {
    pub(super) fn build(names: &Names<'_>, mounts: &Mounts) -> Self {
        let mut levels = Self::default();
        if names.files.iter().all(|f| f.depends.lists.is_empty()) {
            return levels;
        }
        let mut walk = Walk {
            mounts,
            own: own_lists(names, mounts),
            stated: names
                .files
                .iter()
                .flat_map(|f| f.depends.lists.iter().map(|l| (f.path.as_str(), l.on)))
                .collect(),
            known: HashMap::new(),
        };
        for file in names.files {
            let mut of_the_file = HashMap::new();
            // One name means one thing throughout a function.
            let mut placed: HashMap<_, Rc<[Holds]>> = HashMap::new();
            for endpoint in &file.depends.endpoints {
                let place = (
                    names.function_of(file, endpoint.at),
                    names.class_of(file, endpoint.at),
                    endpoint.receiver.as_str(),
                );
                let found = placed.entry(place).or_insert_with(|| {
                    let on = routers_of(names, file, &endpoint.receiver, endpoint.at);
                    walk.common(&on)
                });
                if !found.is_empty() {
                    of_the_file.insert(endpoint.at, Rc::clone(found));
                }
            }
            if !of_the_file.is_empty() {
                levels.by_endpoint.insert(file.path.clone(), of_the_file);
            }
        }
        levels
    }
}

/// Every router an endpoint is put on: several where a function that is given
/// one adds it. None when any of them is not known.
///
/// Not [`RouterIndex::routes`], which keeps one router for each path.
fn routers_of<'a>(
    names: &Names<'a>,
    file: &'a FileAnalysis,
    receiver: &str,
    at: Span,
) -> Vec<RouterId> {
    match names.locate(file, receiver, at, 0) {
        Located::At(id) => vec![id],
        Located::Opaque { .. } => names
            .given(file, receiver, at)
            .filter(|given| !given.unread)
            .map(|given| given.routers)
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The list each router and application is made with.
fn own_lists(names: &Names<'_>, mounts: &Mounts) -> HashMap<RouterId, Level> {
    let mut own = HashMap::new();
    for file in names.files.iter().filter(|f| !f.depends.lists.is_empty()) {
        let mut made: HashMap<RouterId, usize> = HashMap::new();
        for router in &file.routers {
            *made.entry(names.id_of(file, router)).or_default() += 1;
        }
        let stated: HashSet<Span> = file.depends.lists.iter().map(|list| list.on).collect();
        for router in file.routers.iter().filter(|r| stated.contains(&r.span)) {
            let id = names.id_of(file, router);
            let Some(declared) = mounts.declared.get(&id) else {
                continue;
            };
            // With two of the name, or with another value given to it, which
            // one the endpoints are on is not known.
            let is_the_only_one = made.get(&id) == Some(&1)
                && (declared.unreadable.is_none() || declared.only_prefix_unread)
                && (id.scope.is_some()
                    || matches!(names.scopes(file).module.get(&*id.name), Some(Some(_))));
            if is_the_only_one && (declared.plain || takes_a_list(names, file, router)) {
                let level = Level {
                    file: file.path.clone(),
                    on: router.span,
                    of: if declared.application {
                        LevelOf::Application
                    } else {
                        LevelOf::Router
                    },
                };
                own.insert(id, level);
            }
        }
    }
    own
}

/// Whether `router` is built by a class of the project that hands
/// `dependencies=` on to `FastAPI`'s `APIRouter`: it derives from that, and none
/// of its classes has an `__init__` or a base that is not read.
fn takes_a_list<'a>(
    names: &Names<'a>,
    file: &'a FileAnalysis,
    router: &'a RouterDeclaration,
) -> bool {
    let called = names.constructor_of(file, router);
    let Some((module, class)) = names.class_named(file, called, router.span) else {
        return false;
    };
    let ancestry = names.ancestry(module, class);
    let mut from_fastapi = false;
    let readable = ancestry.iter().all(|(module, class)| {
        class.other_bases.is_empty()
            && class.bases.iter().all(|base| {
                let is_routers = is_fastapis_router(module, base);
                from_fastapi |= is_routers;
                is_routers || names.class_named(module, base, class.span).is_some()
            })
    });
    readable && from_fastapi && !names.defines(file, router, &["__init__"])
}

fn is_fastapis_router(file: &FileAnalysis, base: &str) -> bool {
    match base.rsplit_once('.') {
        // `fastapi.APIRouter`
        Some((module, class)) => {
            class == "APIRouter"
                && file.imports.iter().any(|i| {
                    i.specifier.split('.').next() == Some("fastapi")
                        && i.namespace_name.as_deref().unwrap_or(&i.specifier) == module
                })
        }
        None => file.imports.iter().any(|i| {
            i.specifier.split('.').next() == Some("fastapi")
                && imports_name(i, base)
                && i.named.iter().any(|n| {
                    n.imported == "APIRouter" && n.local.as_deref().unwrap_or("APIRouter") == base
                })
        }),
    }
}

/// Goes from a router up to its application.
struct Walk<'g> {
    mounts: &'g Mounts,
    own: HashMap<RouterId, Level>,
    /// The inclusions and declarations that state a list, by file.
    stated: HashSet<(&'g str, Span)>,
    known: HashMap<RouterId, Rc<[Level]>>,
}

impl Walk<'_> {
    /// What holds on every one of `routers`.
    fn common(&mut self, routers: &[RouterId]) -> Rc<[Holds]> {
        let all = routers.iter().map(|id| self.levels(id, 0)).collect();
        let common = shared(all);
        let holds = common.iter().map(|level| Holds {
            level: level.clone(),
            unless: self.unless(routers, level),
        });
        holds.collect()
    }

    /// The first inclusion that may be of one of `routers` and lacks `level`. A
    /// router has its own list wherever it is, and another inclusion in the same
    /// application has what the application adds.
    fn unless(&mut self, routers: &[RouterId], level: &Level) -> Option<String> {
        if routers.iter().all(|id| self.own.get(id) == Some(level)) {
            return None;
        }
        let mounts = self.mounts;
        let without = mounts.unidentified_children.iter().find(|mount| {
            let parent = mount.parent.as_ref();
            !parent.is_some_and(|parent| self.levels(parent, 0).contains(level))
        });
        without.map(|mount| format!("{}:{}", mount.file, mount.line))
    }

    /// The lists that run for whatever is on `id`.
    fn levels(&mut self, id: &RouterId, depth: usize) -> Rc<[Level]> {
        if let Some(known) = self.known.get(id) {
            return Rc::clone(known);
        }
        let mut found: Vec<Level> = self.own.get(id).cloned().into_iter().collect();
        let is_application = self.mounts.declared.get(id).is_some_and(|d| d.application);
        let is_unsure =
            self.mounts.unknown_parents.contains_key(id) || self.mounts.possible.contains_key(id);
        let ends_here = is_application || is_unsure || depth > MAX_INCLUSION_DEPTH;
        // Until it is known: one that is included in itself has its own only.
        self.known.insert(id.clone(), found.clone().into());
        let mounts = self.mounts;
        if let Some(parents) = mounts.parents.get(id).filter(|_| !ends_here) {
            let each: Vec<Rc<[Level]>> = parents
                .iter()
                .map(|mount| {
                    let step = &mount.step;
                    let stated = self.stated.contains(&(step.file.as_str(), step.at));
                    let on_it = stated.then(|| Level {
                        file: step.file.clone(),
                        on: step.at,
                        of: LevelOf::Inclusion,
                    });
                    let above = self.levels(&mount.parent, depth + 1);
                    on_it.into_iter().chain(above.iter().cloned()).collect()
                })
                .collect();
            found.extend(shared(each).iter().cloned());
        }
        let found: Rc<[Level]> = found.into();
        self.known.insert(id.clone(), Rc::clone(&found));
        found
    }
}

/// What is in all of `lists`, in the order of the first.
fn shared(lists: Vec<Rc<[Level]>>) -> Rc<[Level]> {
    let mut lists = lists.into_iter();
    let first = lists.next().unwrap_or_default();
    lists.fold(first, |common, list| {
        common
            .iter()
            .filter(|l| list.contains(l))
            .cloned()
            .collect()
    })
}
