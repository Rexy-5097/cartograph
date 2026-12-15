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
//!   instance, or one from a package, is read as before.
//!
//! An unknown base is refused, never guessed: nothing here joins a request
//! the extractor would not have joined on a base it can prove.

use std::collections::HashSet;

use cartograph_parser::model::{
    AxiosBinding, FileAnalysis, HttpCallObservation, Import, RequestContext,
};

use crate::ModuleIndex;

/// How many aliases, imports and re-exports are followed to an instance.
const MAX_HOPS: usize = 8;

/// The module whose binding is the library itself, not a project value.
const LIBRARY: &str = "axios";

/// Where an instance was created: its module's path and binding name.
type Instance = (String, String);

/// What a binding was followed to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Bound {
    /// An instance, with its creation base (`None` when not provable), and
    /// whether the way to it passed through an alias.
    Instance {
        at: Instance,
        base: Option<String>,
        aliased: bool,
    },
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
}

impl<'a> AxiosBases<'a> {
    /// Reads every module's axios facts.
    #[must_use]
    pub fn build(analyses: &[FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        let mut bases = Self {
            modules,
            library_unsettled: analyses.iter().any(|a| a.axios.library_unsettled),
            unsettled: HashSet::new(),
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
        file: &FileAnalysis,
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
    fn bound(&self, file: &FileAnalysis, name: &str, hops: usize) -> Bound {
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
        for import in file.imports.iter().filter(|import| !import.type_only) {
            let exported = if import.default_name.as_deref() == Some(name) {
                "default"
            } else if let Some(named) = import
                .named
                .iter()
                .find(|n| n.local.as_deref().unwrap_or(&n.imported) == name)
            {
                named.imported.as_str()
            } else if import.namespace_name.as_deref() == Some(name) {
                // The module object: its members are what is called.
                return Bound::NotAxios;
            } else {
                continue;
            };
            return match self.module(file, import) {
                Some(module) => self.bound(module, exported, hops + 1),
                None if is_package(&import.specifier) => Bound::NotAxios,
                None => Bound::Unknown,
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
    fn exported(&self, file: &FileAnalysis, name: &str, hops: usize) -> Bound {
        let mut unknown = file
            .imports
            .iter()
            .any(|i| !i.type_only && i.specifier == LIBRARY);
        for import in file
            .imports
            .iter()
            .filter(|import| !import.type_only && import.namespace_name.as_deref() == Some("*"))
        {
            match self.module(file, import) {
                Some(module) => match self.bound(module, name, hops + 1) {
                    found @ Bound::Instance { .. } => return found,
                    Bound::Unknown => unknown = true,
                    Bound::NotAxios => {}
                },
                None => unknown |= !is_package(&import.specifier),
            }
        }
        if unknown {
            Bound::Unknown
        } else {
            Bound::NotAxios
        }
    }

    /// What `ns.member` is, for a namespace import `ns` in `file`.
    fn namespace_member(&self, file: &FileAnalysis, namespace: &str, member: &str) -> Bound {
        let Some(import) = file
            .imports
            .iter()
            .find(|i| !i.type_only && i.namespace_name.as_deref() == Some(namespace))
        else {
            return Bound::NotAxios;
        };
        match self.module(file, import) {
            Some(module) => self.bound(module, member, 1),
            None if is_package(&import.specifier) => Bound::NotAxios,
            None => Bound::Unknown,
        }
    }

    fn module(&self, file: &FileAnalysis, import: &Import) -> Option<&'a FileAnalysis> {
        self.modules.imported_module(file, &import.specifier)
    }
}

/// Whether a specifier that resolves to no analysed file names a package
/// rather than a project module this analysis could not find: a relative
/// path, or a conventional build-tool alias (`@/`, `~/`, `#`), is the
/// project's own.
fn is_package(specifier: &str) -> bool {
    !(specifier.starts_with(['.', '~', '#', '/']) || specifier.starts_with("@/"))
}
