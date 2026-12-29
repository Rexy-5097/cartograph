//! Axios request bases that one module cannot settle alone (#175).
//!
//! The extractor composes a base only for an instance its own file creates
//! once, with a literal `baseURL`, and never writes to or lets go of. An
//! instance is one object shared by every module that imports it, so its
//! base is decided across modules, and is read here:
//!
//! - A request through an imported instance is sent on the base the creating
//!   module gives it — when no module anywhere unsettles it: writes its
//!   `defaults` base (in a function or a branch, whether or not it has run),
//!   gives it an interceptor that may change where a request goes, or passes,
//!   stores, returns or destructures it, handing it to code that may do either
//!   through a name not followed here. One unsettled use anywhere unsettles
//!   every request on it, but one in a test only those made in tests (#310).
//! - `axios.defaults` is shared by the whole program: unsettling the library
//!   in any module unsettles every request on the library itself and on any
//!   instance created without a `baseURL`.
//! - A receiver imported from a project module that cannot be followed — a
//!   specifier that resolves to no analysed file, a chain too long, a name
//!   the module does not visibly declare — may be an instance, so its base
//!   is unknown too. Only a binding followed to a value that is not an
//!   instance, or one from a package, is read as before. What is a package is
//!   the project's own configuration's to say, not the specifier's spelling
//!   (#249; [`ModuleIndex::follow_import`]).
//! - An instance is a function too, so all of this holds for `api({ url })`
//!   as it does for `api.get(url)` (#246). And a value that is not an instance
//!   but whose code passes the URL to one with a base — a wrapper around the
//!   instance — may send on that base, so it is unknown as well. What else the
//!   wrapper does with an instance, such as signing out on a 401, is not about
//!   the request. Where the code does not say what is called, as for a
//!   factory's result, any instance it uses counts.
//!
//! An unknown base is refused, never guessed: nothing here joins a request
//! the extractor would not have joined on a base it can prove.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cartograph_parser::model::{
    AxiosBinding, AxiosConfig, AxiosConfigPart, AxiosPass, AxiosRequest, AxiosValue, ExportStatus,
    FileAnalysis, HttpCallObservation, HttpMethodHint, Import, RequestContext, Span,
};

use crate::ModuleIndex;
use crate::packages::{Followed, is_under};

/// How many aliases, imports and re-exports are followed to an instance.
const MAX_HOPS: usize = 8;

/// The module whose binding is the library itself, not a project value.
pub(crate) const LIBRARY: &str = "axios";

/// Where an instance was created: its module's path and binding name.
type Instance = (String, String);

/// What a binding was followed to.
#[derive(Debug, Clone)]
enum Bound<'a> {
    /// An instance, with its creation base (`None` when not provable), and
    /// whether the way to it passed through an alias.
    Instance {
        at: Instance,
        base: Option<String>,
        aliased: bool,
    },
    /// A declaration that is not itself an instance, but uses names that may
    /// lead to one.
    Value {
        /// The file declaring it.
        file: &'a FileAnalysis,
        /// The name it is declared under.
        name: String,
        /// Whether another module imports it from one that imports the
        /// library; see [`Self::Unread`].
        unread: bool,
    },
    /// A value exported by a module that imports the library, in a form that
    /// is not read, so it may be an instance.
    Unread,
    /// A module itself, `import * as api` or `export * as api`: its members
    /// are what is called.
    Module(&'a FileAnalysis),
    /// All that the package in this directory may export.
    Source(&'a str),
    /// What a package may export under one name, when which of its files is
    /// imported is not known: a request is decided if all of them agree.
    Several(Vec<Bound<'a>>),
    /// A value that is not an axios instance.
    NotAxios,
    /// It could not be followed, so it may be one.
    Unknown,
}

/// What of a declaration is followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum How {
    /// A call, with the arguments that may hold the URL, as bits.
    Given(u32),
    /// All its code: what of it runs is not known.
    Whole,
}

/// A declaration, the members it is called through, and how.
type Called = (Instance, Vec<String>, How);

/// A name to follow, and the members it is called through.
struct Step<'a> {
    file: &'a FileAnalysis,
    name: &'a str,
    path: &'a [String],
    how: How,
}

/// What every module says about axios bases, for deciding one request's.
pub struct AxiosBases<'a> {
    modules: &'a ModuleIndex<'a>,
    /// Some module may change the library's default base.
    library_unsettled: bool,
    /// Instances some module may change, or lose track of.
    unsettled: HashSet<Instance>,
    /// The base of each instance created from a constant another file exports,
    /// `None` when that cannot be read or may be written to.
    configured: HashMap<Instance, Option<String>>,
    /// The bindings each call goes through, by file and call.
    requests: HashMap<(&'a str, Span), Vec<&'a AxiosRequest>>,
    /// The files of each package read as a whole, with where each one's
    /// `export *` leads out of the package.
    packages: RefCell<HashMap<&'a str, Rc<Vec<PackageFile<'a>>>>>,
    /// What each package exports under a name; empty while it is being read.
    exported_by: RefCell<HashMap<(&'a str, String), Vec<Bound<'a>>>>,
    /// Whether each call asked about reaches an instance with a base.
    reached: RefCell<HashMap<Called, bool>>,
    /// What each import that is not relative names, by the directory of the
    /// importing file and the specifier: every file of a directory shares the
    /// configuration that decides it.
    followed: RefCell<HashMap<(String, String), Followed<'a>>>,
}

impl<'a> AxiosBases<'a> {
    /// Reads every module's axios facts.
    #[must_use]
    pub fn build(analyses: &'a [FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        Self::build_without(analyses, modules, &|_| false)
    }

    /// [`build`](Self::build), but for what the files `left_out` accepts do to
    /// an instance or a config. A test that wraps an instance in a mock, or
    /// gives it another base, does so when the tests run: the application's
    /// requests are sent as its own modules say (#310).
    #[must_use]
    pub fn build_without(
        analyses: &'a [FileAnalysis],
        modules: &'a ModuleIndex<'a>,
        left_out: &dyn Fn(&str) -> bool,
    ) -> Self {
        let changing: Vec<&'a FileAnalysis> =
            analyses.iter().filter(|a| !left_out(&a.path)).collect();
        let mut bases = Self {
            modules,
            library_unsettled: changing.iter().any(|a| a.axios.library_unsettled),
            unsettled: HashSet::new(),
            configured: HashMap::new(),
            requests: HashMap::new(),
            packages: RefCell::new(HashMap::new()),
            exported_by: RefCell::new(HashMap::new()),
            reached: RefCell::new(HashMap::new()),
            followed: RefCell::new(HashMap::new()),
        };
        for file in analyses {
            for request in &file.axios.requests {
                let key = (file.path.as_str(), request.span);
                bases.requests.entry(key).or_default().push(request);
            }
        }
        bases.configured = bases.configured_bases(analyses, &changing);
        for file in changing {
            for name in &file.axios.unsettled {
                let bound = bases.bound(file, name, 0);
                instances(bound, &mut bases.unsettled);
            }
        }
        bases
    }

    /// Reads the base of every instance whose config another file states.
    fn configured_bases(
        &self,
        analyses: &'a [FileAnalysis],
        changing: &[&'a FileAnalysis],
    ) -> HashMap<Instance, Option<String>> {
        let mut waiting = analyses.iter().flat_map(|file| {
            let created = file.axios.instances.iter();
            created.filter_map(move |instance| match &instance.binding {
                AxiosBinding::Created { config, .. } if !config.is_empty() => {
                    Some((file, &instance.name, config))
                }
                _ => None,
            })
        });
        let Some(first) = waiting.next() else {
            return HashMap::new();
        };
        let written = self.written_configs(changing);
        std::iter::once(first)
            .chain(waiting)
            .map(|(file, name, config)| {
                let stated = self.stated_base(file, config, &written, String::new(), 0);
                ((file.path.clone(), name.clone()), stated)
            })
            .collect()
    }

    /// The constants that a file importing them may write to. What the file
    /// declaring one does with it, the extractor has read.
    fn written_configs(&self, changing: &[&'a FileAnalysis]) -> HashSet<Instance> {
        let mut written = HashSet::new();
        for &file in changing {
            let passed = file.axios.unsettled.iter();
            let passed = passed.filter(|name| !file.axios.only_spread.contains(name));
            let assigned = file.receivers.writes.iter().map(|write| &write.path[0]);
            let copied = file
                .axios
                .instances
                .iter()
                .filter_map(|i| match &i.binding {
                    AxiosBinding::Alias { of } => Some(of),
                    _ => None,
                });
            for name in passed.chain(assigned).chain(copied) {
                if let Some((module, config)) = self.imported_config(file, name) {
                    written.insert((module.path.clone(), config.name.clone()));
                }
            }
            // Through the module itself, any of its constants.
            let modules = file.imports.iter().filter(|import| {
                !import.type_only && import.namespace_name.as_deref().is_some_and(|n| n != "*")
            });
            let loaded = file
                .axios
                .instances
                .iter()
                .filter_map(|i| match &i.binding {
                    AxiosBinding::Loaded { specifier, .. } => Some(specifier),
                    _ => None,
                });
            let specifiers = modules.map(|import| &import.specifier).chain(loaded);
            let mut pending: Vec<_> = specifiers.map(|specifier| (file, specifier)).collect();
            let mut seen = HashSet::new();
            while let Some((from, specifier)) = pending.pop() {
                let Followed::Module(module) = self.module(from, specifier) else {
                    continue;
                };
                if seen.insert(&module.path) {
                    let configs = module.axios.configs.iter();
                    written.extend(configs.map(|c| (module.path.clone(), c.name.clone())));
                    pending.extend(star_exports(module).map(|import| (module, &import.specifier)));
                }
            }
        }
        written
    }

    /// The base left after a config's entries are applied, in order, over
    /// `base`: `None` when a constant it is made from cannot be read, or may be
    /// written to.
    fn stated_base(
        &self,
        file: &'a FileAnalysis,
        config: &'a [AxiosConfigPart],
        written: &HashSet<Instance>,
        base: String,
        hops: usize,
    ) -> Option<String> {
        if hops > MAX_HOPS {
            return None;
        }
        config.iter().try_fold(base, |base, part| match part {
            AxiosConfigPart::Base(stated) => Some(stated.clone()),
            AxiosConfigPart::Of(name) => {
                let (module, constant) = self.imported_config(file, name)?;
                if written.contains(&(module.path.clone(), constant.name.clone())) {
                    return None;
                }
                self.stated_base(module, &constant.parts, written, base, hops + 1)
            }
        })
    }

    /// The constant `name` is in `file`, followed through imports, re-exports
    /// and the names it is exported under.
    fn imported_config(
        &self,
        file: &'a FileAnalysis,
        name: &'a str,
    ) -> Option<(&'a FileAnalysis, &'a AxiosConfig)> {
        let mut seen = HashSet::new();
        let mut pending = vec![(file, name)];
        while let Some((file, name)) = pending.pop() {
            if !seen.insert((&file.path, name)) {
                continue;
            }
            if let Some(config) = file.axios.configs.iter().find(|c| c.name == name) {
                match config.parts.as_slice() {
                    // `export default common`.
                    [AxiosConfigPart::Of(of)]
                        if file.axios.configs.iter().any(|c| &c.name == of) =>
                    {
                        pending.push((file, of));
                    }
                    _ => return Some((file, config)),
                }
            } else if let Some(of) = file.axios.instances.iter().find_map(|i| match &i.binding {
                AxiosBinding::Exported { of } if i.name == name => Some(of),
                _ => None,
            }) {
                pending.push((file, of));
            } else if let Some((import, exported)) = binding_import(&file.imports, name) {
                if let (Some(exported), Followed::Module(module)) =
                    (exported, self.module(file, &import.specifier))
                {
                    pending.push((module, exported));
                }
            } else {
                pending.extend(star_exports(file).filter_map(|import| {
                    match self.module(file, &import.specifier) {
                        Followed::Module(module) => Some((module, name)),
                        _ => None,
                    }
                }));
            }
        }
        None
    }

    /// The base an instance is created with, as far as the project says.
    fn creation_base(
        &self,
        at: &Instance,
        base: Option<&String>,
        config: &[AxiosConfigPart],
    ) -> Option<String> {
        if config.is_empty() {
            return base.cloned();
        }
        self.configured.get(at).cloned().flatten()
    }

    /// The request context `call`, in `file`, is sent on when another module
    /// decides it; `None` to keep the extractor's.
    #[must_use]
    pub fn context(
        &self,
        file: &'a FileAnalysis,
        call: &HttpCallObservation,
    ) -> Option<Option<RequestContext>> {
        let mut decided = None;
        let requests = self.requests.get(&(file.path.as_str(), call.span));
        for &request in requests.into_iter().flatten() {
            match self.request_context(file, request) {
                Some(Some(RequestContext::AxiosBaseUnresolved)) => {
                    return Some(Some(RequestContext::AxiosBaseUnresolved));
                }
                context => decided = decided.or(context),
            }
        }
        decided
    }

    /// Whether `call`, in `file`, is made on an instance (#300).
    pub(crate) fn sends(&self, file: &'a FileAnalysis, call: &HttpCallObservation) -> bool {
        let requests = self.requests.get(&(file.path.as_str(), call.span));
        requests.into_iter().flatten().any(|request| {
            if request.receiver == "this" {
                return request.library_base;
            }
            let (bound, path) = self.called(file, &request.receiver, &request.path);
            !request.made && self.is_a_request_on(bound, path)
        })
    }

    /// Whether `callee`, a property chain in `file`, is an instance, or the
    /// method of one that sends what it is given first.
    pub(crate) fn is_request(&self, file: &'a FileAnalysis, callee: &[String]) -> bool {
        callee.split_first().is_some_and(|(name, path)| {
            let (bound, path) = self.called(file, name, path);
            self.is_a_request_on(bound, path)
        })
    }

    fn is_a_request_on(&self, bound: Bound<'a>, path: &[String]) -> bool {
        match bound {
            Bound::Instance { .. } => {
                path.len() <= 1
                    && path.first().is_none_or(|method| {
                        method == "request" || HttpMethodHint::from_name(method).is_some()
                    })
            }
            // Whichever file it is in.
            Bound::Several(all) => {
                !all.is_empty()
                    && all.into_iter().all(|bound| {
                        let (bound, path) = self.member(bound, path);
                        self.is_a_request_on(bound, path)
                    })
            }
            _ => false,
        }
    }

    /// The same for one binding the call goes through.
    #[allow(clippy::option_option)] // As in `context`.
    fn request_context(
        &self,
        file: &'a FileAnalysis,
        request: &'a AxiosRequest,
    ) -> Option<Option<RequestContext>> {
        if request.library_base && self.library_unsettled {
            return Some(Some(RequestContext::AxiosBaseUnresolved));
        }
        let (bound, path) = self.called(file, &request.receiver, &request.path);
        self.decide(file, request, bound, path)
    }

    /// The context of a request made on `bound`, through the members `path`.
    #[allow(clippy::option_option)] // As in `context`.
    fn decide(
        &self,
        file: &'a FileAnalysis,
        request: &'a AxiosRequest,
        bound: Bound<'a>,
        path: &'a [String],
    ) -> Option<Option<RequestContext>> {
        let unresolved = Some(Some(RequestContext::AxiosBaseUnresolved));
        // What an instance is called as; `api.orders.get(…)` is no method of
        // one, and what an expression leads to was never taken for one.
        let method = path.len() == 1 && !request.through;
        let (at, base, aliased) = match bound {
            Bound::Several(all) => {
                let mut contexts = all.into_iter().map(|bound| {
                    let (bound, path) = self.member(bound, path);
                    self.decide(file, request, bound, path)
                });
                let first = contexts.next().flatten();
                return if contexts.all(|context| context == first) {
                    first
                } else {
                    unresolved
                };
            }
            Bound::NotAxios | Bound::Module(_) | Bound::Source(_) => return None,
            Bound::Instance { .. } if path.len() > 1 => return None,
            Bound::Instance { at, base, aliased } => (at, base, aliased),
            _ if request.indirect => return None,
            Bound::Unknown => return unresolved,
            // Calling a function is not calling an instance: what it sends on
            // is what its code reaches, and that was read.
            Bound::Unread => return if method { unresolved } else { None },
            Bound::Value { file, name, unread } => {
                // Made by a function that cannot be followed, as well as by
                // one that leads to a base.
                let maker = value(file, &name).and_then(|value| value.made_by.as_deref());
                let how = if request.made {
                    How::Whole
                } else {
                    // A config, or a URL, is the first argument.
                    How::Given(1)
                };
                let unknown = (unread && method)
                    || self.reaches_base(file, &name, path, how)
                    || maker.is_some_and(|by| matches!(self.bound(file, by, 0), Bound::Unknown));
                return if unknown { unresolved } else { None };
            }
        };
        let through = request.through;
        let settled = match base {
            // One of several things the call may be made on.
            Some(base) if through && !base.is_empty() => return unresolved,
            Some(base)
                if !aliased
                    && !request.config_base
                    && !self.unsettled.contains(&at)
                    && (!base.is_empty() || !self.library_unsettled) =>
            {
                base
            }
            _ => return unresolved,
        };
        // In its own module the extractor has composed it already, unless the
        // base is another's to say.
        let composed = (!settled.is_empty()).then_some(RequestContext::AxiosBase(settled));
        if at.0 == file.path {
            return self.configured.contains_key(&at).then_some(composed);
        }
        composed.map(Some)
    }

    /// What `name`, a binding in `file`, is followed to.
    fn bound(&self, file: &'a FileAnalysis, name: &str, hops: usize) -> Bound<'a> {
        if hops > MAX_HOPS {
            return Bound::Unknown;
        }
        if let Some(instance) = file.axios.instances.iter().find(|i| i.name == name) {
            return match &instance.binding {
                AxiosBinding::Created { base, config } => {
                    let at = (file.path.clone(), name.to_owned());
                    Bound::Instance {
                        base: self.creation_base(&at, base.as_ref(), config),
                        at,
                        aliased: false,
                    }
                }
                AxiosBinding::Exported { of } => self.bound(file, of, hops + 1),
                AxiosBinding::Alias { of } => match self.bound(file, of, hops + 1) {
                    Bound::Instance { at, base, .. } => Bound::Instance {
                        at,
                        base,
                        aliased: true,
                    },
                    other => other,
                },
                AxiosBinding::Loaded { specifier, path } => {
                    self.loaded(file, specifier, path.first().map(String::as_str), hops)
                }
            };
        }
        if let Some((import, exported)) = binding_import(&file.imports, name) {
            let Some(exported) = exported else {
                return match self.module(file, &import.specifier) {
                    Followed::Module(module) => Bound::Module(module),
                    Followed::Source(dir) => Bound::Source(dir),
                    Followed::Package => Bound::NotAxios,
                    Followed::Unknown => Bound::Unknown,
                };
            };
            return match self.module(file, &import.specifier) {
                Followed::Module(module) => self.bound(module, exported, hops + 1),
                Followed::Source(dir) => self.package_export(dir, exported),
                Followed::Package => Bound::NotAxios,
                Followed::Unknown => Bound::Unknown,
            };
        }
        if value(file, name).is_some() {
            return Bound::Value {
                file,
                name: name.to_owned(),
                unread: hops > 0 && imports_library(file),
            };
        }
        if hops == 0 {
            // Declared here, and not an instance: the extractor decided it.
            return Bound::NotAxios;
        }
        self.exported(file, name, hops)
    }

    /// What a module exports as `name` when no instance or import of its own
    /// binds it: what an `export *` forwards, or a value of its own.
    ///
    /// A module that imports the library may build an instance in a way not
    /// read here (`export const api = withRetry(axios.create())`), so a value
    /// it exports is not known to be something else. One that does not, and
    /// forwards nothing unknown, exports no instance under that name.
    fn exported(&self, file: &'a FileAnalysis, name: &str, hops: usize) -> Bound<'a> {
        let mut unknown = false;
        let mut unread = imports_library(file);
        for import in star_exports(file) {
            let forwarded = match self.module(file, &import.specifier) {
                Followed::Module(module) => self.bound(module, name, hops + 1),
                Followed::Source(dir) => self.package_export(dir, name),
                Followed::Package => Bound::NotAxios,
                Followed::Unknown => Bound::Unknown,
            };
            match forwarded {
                Bound::NotAxios => {}
                Bound::Unknown => unknown = true,
                Bound::Unread => unread = true,
                found => return found,
            }
        }
        if unknown {
            Bound::Unknown
        } else if unread {
            Bound::Unread
        } else {
            Bound::NotAxios
        }
    }

    /// What the package in `dir` may export as `name`, when all of its source
    /// is read and which file of it is imported is not known: what each file
    /// that exports the name has under it. Unknown when none visibly does.
    fn package_export(&self, dir: &'a str, name: &str) -> Bound<'a> {
        let key = (dir, name.to_owned());
        let known = self.exported_by.borrow().get(&key).cloned();
        let found = known.unwrap_or_else(|| {
            // Packages may import each other.
            self.exported_by
                .borrow_mut()
                .insert(key.clone(), Vec::new());
            let files = self.package(dir);
            let found: Vec<_> = files
                .iter()
                .filter_map(|(file, outside)| self.file_export(file, outside, name))
                .collect();
            self.exported_by.borrow_mut().insert(key, found.clone());
            found
        });
        if found.is_empty() {
            Bound::Unknown
        } else {
            Bound::Several(found)
        }
    }

    /// The files of the package in `dir`. What one forwards from another of
    /// them is found there, so only what leads elsewhere is kept.
    fn package(&self, dir: &'a str) -> Rc<Vec<PackageFile<'a>>> {
        if let Some(known) = self.packages.borrow().get(dir) {
            return Rc::clone(known);
        }
        let files = self.modules.package_files(dir).map(|file| {
            let outside = star_exports(file)
                .map(|import| self.module(file, &import.specifier))
                .filter(|to| match to {
                    Followed::Module(module) => !is_under(&module.path, dir),
                    Followed::Source(other) => *other != dir,
                    Followed::Package => false,
                    Followed::Unknown => true,
                });
            (file, outside.collect())
        });
        let files = Rc::new(files.collect::<Vec<_>>());
        self.packages.borrow_mut().insert(dir, Rc::clone(&files));
        files
    }

    /// What a file of a package itself exports as `name`, or forwards from
    /// `outside`; `None` when it visibly exports nothing under it.
    fn file_export(
        &self,
        file: &'a FileAnalysis,
        outside: &[Followed<'a>],
        name: &str,
    ) -> Option<Bound<'a>> {
        let instance = file.axios.instances.iter().find(|i| i.name == name);
        let renamed = instance.is_some_and(|i| matches!(i.binding, AxiosBinding::Exported { .. }));
        let other = file.axios.other_exports.iter().any(|other| other == name);
        let exported = name == "default"
            || value(file, name).is_some_and(|value| value.of.is_some())
            || file.symbols.iter().any(|symbol| {
                symbol.name == name
                    && symbol.enclosing.is_none()
                    && symbol.export != ExportStatus::NotExported
            });
        if renamed || binding_import(&file.imports, name).is_some() {
            return Some(self.bound(file, name, 1));
        }
        if instance.is_some() || value(file, name).is_some() {
            return (exported || other).then(|| self.bound(file, name, 1));
        }
        if other && imports_library(file) {
            return Some(Bound::Unread);
        }
        if other || (exported && name != "default") {
            // Its code uses no name that may lead to an instance.
            return Some(Bound::NotAxios);
        }
        outside.first().map(|to| match to {
            Followed::Module(module) => self.bound(module, name, 2),
            Followed::Source(other) => self.package_export(other, name),
            Followed::Package => Bound::NotAxios,
            Followed::Unknown => Bound::Unknown,
        })
    }

    /// What `require('./m').member` or `import('./m')` gives. An instance is
    /// one as through an alias: refused, never composed.
    fn loaded(
        &self,
        file: &'a FileAnalysis,
        specifier: &str,
        member: Option<&str>,
        hops: usize,
    ) -> Bound<'a> {
        match (self.module(file, specifier), member) {
            (Followed::Package, _) => Bound::NotAxios,
            (Followed::Unknown | Followed::Source(_), _) => Bound::Unknown,
            (Followed::Module(module), Some(member)) => {
                match self.bound(module, member, hops + 1) {
                    Bound::Instance { at, base, .. } => Bound::Instance {
                        at,
                        base,
                        aliased: true,
                    },
                    other => other,
                }
            }
            // The module itself, which `export =` may make an instance.
            (Followed::Module(module), None) => {
                if module.axios.instances.is_empty() && !imports_library(module) {
                    Bound::NotAxios
                } else {
                    Bound::Unknown
                }
            }
        }
    }

    /// Whether the URL of a request made by calling `name`, declared in
    /// `file`, may be sent on an instance whose base is not provably empty
    /// (#246): whether the code passes it to one, here or in other modules.
    ///
    /// What is found is only that the base *may* apply: the request is then
    /// refused, never composed. An import that cannot be followed adds
    /// nothing, as before.
    fn reaches_base(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        path: &'a [String],
        how: How,
    ) -> bool {
        let Some(value) = value(file, name) else {
            return false;
        };
        let start = ((file.path.clone(), name.to_owned()), path.to_vec(), how);
        if let Some(known) = self.reached.borrow().get(&start) {
            return *known;
        }
        let step = |how| Step {
            file,
            name: &value.name,
            path,
            how,
        };
        // Once the URL is kept somewhere, anything the code uses may send it.
        let reaches = self
            .walk(step(how))
            .unwrap_or_else(|| self.walk(step(How::Whole)).unwrap_or(true));
        self.reached.borrow_mut().insert(start, reaches);
        reaches
    }

    /// Follows a call through the code it runs, to an instance with a base.
    /// `None` when the URL is stored where the calls do not lead.
    fn walk(&self, start: Step<'a>) -> Option<bool> {
        let mut seen: HashSet<(&str, &str, &[String], How)> = HashSet::new();
        let mut pending = vec![start];
        let mut kept = false;
        while let Some(step) = pending.pop() {
            let Step {
                file,
                name,
                path,
                how,
            } = step;
            if !seen.insert((file.path.as_str(), name, path, how)) {
                continue;
            }
            if let Some(instance) = file.axios.instances.iter().find(|i| i.name == name) {
                match &instance.binding {
                    AxiosBinding::Created { base, config } => {
                        let at = (file.path.clone(), name.to_owned());
                        let base = self.creation_base(&at, base.as_ref(), config);
                        let based = base.as_deref() != Some("")
                            || self.library_unsettled
                            || self.unsettled.contains(&at);
                        if based && takes_url(path, how) {
                            return Some(true);
                        }
                    }
                    AxiosBinding::Exported { of } | AxiosBinding::Alias { of } => {
                        pending.push(Step { name: of, ..step });
                    }
                    AxiosBinding::Loaded {
                        specifier,
                        path: read,
                    } => {
                        if let Followed::Module(module) = self.module(file, specifier) {
                            match read.split_first() {
                                Some((exported, [])) => pending.push(Step {
                                    file: module,
                                    name: exported,
                                    ..step
                                }),
                                Some((exported, _)) => pending.push(Step {
                                    file: module,
                                    name: exported,
                                    path: &[],
                                    how: How::Whole,
                                }),
                                None => pending.extend(exports(module, path, how)),
                            }
                        }
                    }
                }
            } else if let Some((import, exported)) = binding_import(&file.imports, name) {
                for module in self.sources(file, &import.specifier) {
                    match exported {
                        Some(exported) => pending.push(Step {
                            file: module,
                            name: exported,
                            ..step
                        }),
                        None => pending.extend(exports(module, path, how)),
                    }
                }
            } else if let Some(value) = value(file, name) {
                if self.follow_value(value, &step, &mut pending, &mut kept) {
                    return Some(true);
                }
            } else {
                for import in star_exports(file) {
                    for module in self.sources(file, &import.specifier) {
                        pending.push(Step {
                            file: module,
                            ..step
                        });
                    }
                }
            }
        }
        (!kept).then_some(false)
    }

    /// Follows one declaration: into what its function passes the URL to when
    /// the function called is known, else into everything its code uses.
    /// Returns whether it gives the library a base itself.
    fn follow_value(
        &self,
        value: &'a AxiosValue,
        step: &Step<'a>,
        pending: &mut Vec<Step<'a>>,
        kept: &mut bool,
    ) -> bool {
        let file = step.file;
        let based = |based: bool, library: bool| based || (library && self.library_unsettled);
        if let How::Given(given) = step.how {
            let called = step.path.first().map_or("", String::as_str);
            let member = value.members.iter().find(|member| member.name == called);
            if let Some(member) = member {
                if step.path.len() <= 1 {
                    *kept |= member.keeps & given != 0;
                    pending.extend(member.passes.iter().filter_map(|pass| {
                        Some(Step {
                            file,
                            name: &pass.to,
                            path: &pass.path,
                            how: passed(pass, given)?,
                        })
                    }));
                    return based(member.based, member.library);
                }
                // `http.api.get(url)`, where `api` is an instance created in
                // place, or is itself a declaration.
                match member.passes.as_slice() {
                    [] if member.library => return based(member.based, member.library),
                    [pass] if pass.path.is_empty() && !pass.whole => {
                        pending.push(Step {
                            file,
                            name: &pass.to,
                            path: &step.path[1..],
                            how: step.how,
                        });
                        return false;
                    }
                    _ => {}
                }
            }
            if let Some(of) = &value.of {
                pending.push(Step {
                    file,
                    name: of,
                    path: step.path,
                    how: step.how,
                });
                return false;
            }
            *kept |= value.data;
        }
        pending.extend(value.uses.iter().map(|used| Step {
            file,
            name: &used.name,
            path: &used.path,
            how: How::Whole,
        }));
        based(value.based, value.library)
    }

    /// What a call on `name` through `path` is made on, and the members of it
    /// that are left: `api` and `["get"]` for `ns.api.get(…)`.
    fn called<'p>(
        &self,
        file: &'a FileAnalysis,
        name: &str,
        path: &'p [String],
    ) -> (Bound<'a>, &'p [String]) {
        let loaded = file.axios.instances.iter().any(|i| {
            i.name == name
                && matches!(&i.binding, AxiosBinding::Loaded { path, .. } if path.is_empty())
        });
        let (bound, path) = match path.split_first() {
            Some((member, rest)) if loaded => (self.namespace_member(file, name, member), rest),
            _ => (self.bound(file, name, 0), path),
        };
        self.member(bound, path)
    }

    /// Reads members of a module out of `path`.
    fn member<'p>(
        &self,
        mut bound: Bound<'a>,
        mut path: &'p [String],
    ) -> (Bound<'a>, &'p [String]) {
        while let Some((member, rest)) = path.split_first() {
            bound = match bound {
                Bound::Module(module) => self.bound(module, member, 1),
                Bound::Source(dir) => self.package_export(dir, member),
                _ => break,
            };
            path = rest;
        }
        (bound, path)
    }

    /// What `ns.member` is, for a `ns` that holds what `require` or `import()`
    /// gives in `file`.
    fn namespace_member(&self, file: &'a FileAnalysis, namespace: &str, member: &str) -> Bound<'a> {
        let loaded = file.axios.instances.iter().find_map(|i| match &i.binding {
            AxiosBinding::Loaded { specifier, .. } if i.name == namespace => Some(specifier),
            _ => None,
        });
        loaded.map_or(Bound::NotAxios, |specifier| {
            self.loaded(file, specifier, Some(member), 0)
        })
    }

    /// The files an import may reach: one, all of a package's source, or none.
    pub(crate) fn sources(&self, file: &FileAnalysis, specifier: &str) -> Vec<&'a FileAnalysis> {
        match self.module(file, specifier) {
            Followed::Module(module) => vec![module],
            Followed::Source(dir) => self.modules.package_files(dir).collect(),
            Followed::Package | Followed::Unknown => Vec::new(),
        }
    }

    /// The module an import names. The library's own is the package whatever
    /// the project declares: which binding is the library was read from it.
    fn module(&self, file: &FileAnalysis, specifier: &str) -> Followed<'a> {
        if specifier == LIBRARY {
            return Followed::Package;
        }
        if specifier.starts_with('.') {
            return self.modules.follow_import(file, specifier);
        }
        let dir = file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let key = (dir.to_owned(), specifier.to_owned());
        if let Some(known) = self.followed.borrow().get(&key) {
            return *known;
        }
        let followed = self.modules.follow_import(file, specifier);
        self.followed.borrow_mut().insert(key, followed);
        followed
    }
}

/// A file of a package, and what its `export *` reaches outside of it.
type PackageFile<'a> = (&'a FileAnalysis, Vec<Followed<'a>>);

/// Adds every instance `bound` may be to `out`.
fn instances(bound: Bound<'_>, out: &mut HashSet<Instance>) {
    match bound {
        Bound::Instance { at, .. } => {
            out.insert(at);
        }
        Bound::Several(all) => all.into_iter().for_each(|bound| instances(bound, out)),
        _ => {}
    }
}

/// Whether a call on an instance sends the URL it is given: as the first
/// argument of a request, `service.post(url, body)`, rather than in the body.
fn takes_url(path: &[String], how: How) -> bool {
    let How::Given(given) = how else {
        return true;
    };
    let sends = matches!(
        path,
        [] | [_]
            if path.first().is_none_or(|method| matches!(
                method.as_str(),
                "request" | "get" | "delete" | "head" | "options" | "post" | "put" | "patch"
            ))
    );
    !sends || given & 1 != 0
}

/// How a call is followed when its function is given the URL in `given`:
/// `None` when it is not given the URL.
fn passed(pass: &AxiosPass, given: u32) -> Option<How> {
    let mut positions = 0;
    for (at, holds) in pass.positions.iter().enumerate() {
        if holds & given != 0 {
            positions |= 1 << at.min(31);
        }
    }
    if pass.whole {
        return (positions != 0).then_some(How::Whole);
    }
    // The URL may be in what is called: `request(url).then(check)`.
    (positions != 0).then_some(How::Given(positions))
}

/// What a use of a whole module, `import * as ns`, leads to: the member read
/// from it, or, when the module is passed on as a value, anything in it.
fn exports<'a>(module: &'a FileAnalysis, path: &'a [String], how: How) -> Vec<Step<'a>> {
    if let Some((member, path)) = path.split_first() {
        return vec![Step {
            file: module,
            name: member,
            path,
            how,
        }];
    }
    let instances = module.axios.instances.iter().map(|i| i.name.as_str());
    let values = module.axios.values.iter().map(|v| v.name.as_str());
    instances
        .chain(values)
        .map(|name| Step {
            file: module,
            name,
            path: &[],
            how: How::Whole,
        })
        .collect()
}

/// The value import of `imports` that binds `name`, with the name it has in the
/// module imported; `None` for the module object itself.
pub(crate) fn binding_import<'f>(
    imports: &'f [Import],
    name: &str,
) -> Option<(&'f Import, Option<&'f str>)> {
    imports
        .iter()
        .filter(|import| !import.type_only)
        .find_map(|import| {
            if import.default_name.as_deref() == Some(name) {
                return Some((import, Some("default")));
            }
            if import.namespace_name.as_deref() == Some(name) {
                return Some((import, None));
            }
            import
                .named
                .iter()
                .find(|n| n.local.as_deref().unwrap_or(&n.imported) == name)
                .map(|n| (import, Some(n.imported.as_str())))
        })
}

/// What `file` records the declaration `name` to use.
fn value<'f>(file: &'f FileAnalysis, name: &str) -> Option<&'f AxiosValue> {
    let values = &file.axios.values;
    let at = values.partition_point(|value| value.name.as_str() < name);
    values.get(at).filter(|value| value.name == name)
}

/// The modules `file` forwards whole, `export * from './http'`.
pub(crate) fn star_exports(file: &FileAnalysis) -> impl Iterator<Item = &Import> {
    file.imports
        .iter()
        .filter(|import| !import.type_only && import.namespace_name.as_deref() == Some("*"))
}

fn imports_library(file: &FileAnalysis) -> bool {
    file.imports
        .iter()
        .any(|import| !import.type_only && import.specifier == LIBRARY)
}
