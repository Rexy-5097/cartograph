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
//!   uses its `interceptors`, or passes, stores, returns or destructures it,
//!   handing it to code that may do either through a name not followed here.
//!   One unsettled use anywhere unsettles every request on it.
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
//!   but whose code reaches one with a base — a factory's result, a wrapper
//!   around the instance — may send on that base, so it is unknown as well.
//!
//! An unknown base is refused, never guessed: nothing here joins a request
//! the extractor would not have joined on a base it can prove.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    AxiosBinding, AxiosValue, FileAnalysis, HttpCallObservation, Import, RequestContext,
};

use crate::ModuleIndex;
use crate::packages::Followed;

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
    /// A value that is not an axios instance.
    NotAxios,
    /// It could not be followed, so it may be one.
    Unknown,
}

/// What every module says about axios bases, for deciding one request's.
pub struct AxiosBases<'a> {
    modules: &'a ModuleIndex<'a>,
    /// Some module may change the library's default base.
    library_unsettled: bool,
    /// Instances some module may change, or lose track of.
    unsettled: HashSet<Instance>,
    /// Whether each declaration asked about reaches an instance with a base.
    reached: RefCell<HashMap<Instance, bool>>,
    /// What each import that is not relative names, by the directory of the
    /// importing file and the specifier: every file of a directory shares the
    /// configuration that decides it.
    followed: RefCell<HashMap<(String, String), Followed<'a>>>,
}

impl<'a> AxiosBases<'a> {
    /// Reads every module's axios facts.
    #[must_use]
    pub fn build(analyses: &'a [FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        let mut bases = Self {
            modules,
            library_unsettled: analyses.iter().any(|a| a.axios.library_unsettled),
            unsettled: HashSet::new(),
            reached: RefCell::new(HashMap::new()),
            followed: RefCell::new(HashMap::new()),
        };
        for file in analyses {
            for name in &file.axios.unsettled {
                if let Bound::Instance { at, .. } = bases.bound(file, name, 0) {
                    bases.unsettled.insert(at);
                }
            }
        }
        bases
    }

    /// The request context `call`, in `file`, is sent on when another module
    /// decides it; `None` to keep the extractor's.
    #[must_use]
    pub fn context(
        &self,
        file: &'a FileAnalysis,
        call: &HttpCallObservation,
    ) -> Option<Option<RequestContext>> {
        let request = file.axios.requests.iter().find(|r| r.span == call.span)?;
        let unresolved = Some(Some(RequestContext::AxiosBaseUnresolved));
        if request.library_base && self.library_unsettled {
            return unresolved;
        }
        let bound = match &request.member {
            None => self.bound(file, &request.receiver, 0),
            Some(member) => self.namespace_member(file, &request.receiver, member),
        };
        let (at, base, aliased) = match bound {
            Bound::NotAxios => return None,
            Bound::Unknown => return unresolved,
            // Calling a function is not calling an instance: what it sends on
            // is what its code reaches, and that was read.
            Bound::Unread => return if request.called { None } else { unresolved },
            Bound::Value { file, name, unread } => {
                // Made by a function that cannot be followed, as well as by
                // one that leads to a base.
                let maker = value(file, &name).and_then(|value| value.made_by.as_deref());
                let unknown = (unread && !request.called)
                    || self.reaches_base(file, &name)
                    || maker.is_some_and(|by| matches!(self.bound(file, by, 0), Bound::Unknown));
                return if unknown { unresolved } else { None };
            }
            Bound::Instance { at, base, aliased } => (at, base, aliased),
        };
        let settled = match base {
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
        // In its own module the extractor has composed it already.
        if at.0 == file.path || settled.is_empty() {
            return None;
        }
        Some(Some(RequestContext::AxiosBase(settled)))
    }

    /// What `name`, a binding in `file`, is followed to.
    fn bound(&self, file: &'a FileAnalysis, name: &str, hops: usize) -> Bound<'a> {
        if hops > MAX_HOPS {
            return Bound::Unknown;
        }
        if let Some(instance) = file.axios.instances.iter().find(|i| i.name == name) {
            return match &instance.binding {
                AxiosBinding::Created { base } => Bound::Instance {
                    at: (file.path.clone(), name.to_owned()),
                    base: base.clone(),
                    aliased: false,
                },
                AxiosBinding::Exported { of } => self.bound(file, of, hops + 1),
                AxiosBinding::Alias { of } => match self.bound(file, of, hops + 1) {
                    Bound::Instance { at, base, .. } => Bound::Instance {
                        at,
                        base,
                        aliased: true,
                    },
                    other => other,
                },
            };
        }
        if let Some((import, exported)) = binding_import(file, name) {
            let Some(exported) = exported else {
                // The module object: its members are what is called.
                return Bound::NotAxios;
            };
            return match self.module(file, import) {
                Followed::Module(module) => self.bound(module, exported, hops + 1),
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
            match self.module(file, import) {
                Followed::Module(module) => match self.bound(module, name, hops + 1) {
                    Bound::NotAxios => {}
                    Bound::Unknown => unknown = true,
                    Bound::Unread => unread = true,
                    found => return found,
                },
                Followed::Package => {}
                Followed::Unknown => unknown = true,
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

    /// Whether the code of `name`, declared in `file`, reaches an instance
    /// whose base is not provably empty, through any names it uses, here or in
    /// other modules (#246).
    ///
    /// What is found is only that the base *may* apply: a request through the
    /// declaration is then refused, never composed. An import that cannot be
    /// followed adds nothing, as before.
    fn reaches_base(&self, file: &'a FileAnalysis, name: &str) -> bool {
        let start = (file.path.clone(), name.to_owned());
        if let Some(known) = self.reached.borrow().get(&start) {
            return *known;
        }
        let mut seen: HashSet<(&str, &str)> = HashSet::new();
        let mut pending: Vec<(&'a FileAnalysis, &str)> = vec![(file, name)];
        let mut reaches = false;
        while let Some((file, name)) = pending.pop() {
            if !seen.insert((file.path.as_str(), name)) {
                continue;
            }
            if let Some(instance) = file.axios.instances.iter().find(|i| i.name == name) {
                match &instance.binding {
                    AxiosBinding::Created { base } => {
                        let at = (file.path.clone(), name.to_owned());
                        reaches = base.as_deref() != Some("")
                            || self.library_unsettled
                            || self.unsettled.contains(&at);
                    }
                    AxiosBinding::Exported { of } | AxiosBinding::Alias { of } => {
                        pending.push((file, of));
                    }
                }
            } else if let Some((import, exported)) = binding_import(file, name) {
                if let Followed::Module(module) = self.module(file, import) {
                    match exported {
                        Some(exported) => pending.push((module, exported)),
                        // The module object: any instance in it may be used.
                        None => pending.extend(
                            module
                                .axios
                                .instances
                                .iter()
                                .map(|i| (module, i.name.as_str())),
                        ),
                    }
                }
            } else if let Some(value) = value(file, name) {
                reaches = value.based || (value.library && self.library_unsettled);
                pending.extend(value.uses.iter().map(|used| (file, used.as_str())));
            } else {
                for import in star_exports(file) {
                    if let Followed::Module(module) = self.module(file, import) {
                        pending.push((module, name));
                    }
                }
            }
            if reaches {
                break;
            }
        }
        self.reached.borrow_mut().insert(start, reaches);
        reaches
    }

    /// What `ns.member` is, for a namespace import `ns` in `file`.
    fn namespace_member(&self, file: &'a FileAnalysis, namespace: &str, member: &str) -> Bound<'a> {
        let Some(import) = file
            .imports
            .iter()
            .find(|i| !i.type_only && i.namespace_name.as_deref() == Some(namespace))
        else {
            return Bound::NotAxios;
        };
        match self.module(file, import) {
            Followed::Module(module) => self.bound(module, member, 1),
            Followed::Package => Bound::NotAxios,
            Followed::Unknown => Bound::Unknown,
        }
    }

    /// The module an import names. The library's own is the package whatever
    /// the project declares: which binding is the library was read from it.
    fn module(&self, file: &FileAnalysis, import: &Import) -> Followed<'a> {
        if import.specifier == LIBRARY {
            return Followed::Package;
        }
        if import.specifier.starts_with('.') {
            return self.modules.follow_import(file, &import.specifier);
        }
        let dir = file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let key = (dir.to_owned(), import.specifier.clone());
        if let Some(known) = self.followed.borrow().get(&key) {
            return *known;
        }
        let followed = self.modules.follow_import(file, &import.specifier);
        self.followed.borrow_mut().insert(key, followed);
        followed
    }
}

/// The value import that binds `name` in `file`, with the name it has in the
/// module imported; `None` for the module object itself.
fn binding_import<'f>(file: &'f FileAnalysis, name: &str) -> Option<(&'f Import, Option<&'f str>)> {
    file.imports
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
fn star_exports(file: &FileAnalysis) -> impl Iterator<Item = &Import> {
    file.imports
        .iter()
        .filter(|import| !import.type_only && import.namespace_name.as_deref() == Some("*"))
}

fn imports_library(file: &FileAnalysis) -> bool {
    file.imports
        .iter()
        .any(|import| !import.type_only && import.specifier == LIBRARY)
}
