//! Axios request bases that one module cannot settle alone (#175).
//!
//! The extractor composes a base only for an instance its own file creates
//! once, with a literal `baseURL`, and never writes to. Two things decide a
//! base across modules, and both are read here:
//!
//! - An instance is one object shared by every module that imports it, and
//!   any of them may write its `defaults` (`api.defaults.baseURL = …`), in a
//!   function or a branch. Which writes have run when a request is sent
//!   depends on evaluation and call order, which no static reading has. So a
//!   request through an instance created in another module is on an
//!   unresolved base, whatever its creation says, and so is every request on
//!   an instance some other module writes to.
//! - `axios.defaults` is shared by the whole program: a write to its base in
//!   any module unsettles every request on the library itself and on any
//!   instance created without a `baseURL` of its own.
//!
//! Nothing here composes a base or makes an edge. It can only withdraw a base
//! the extractor would otherwise have used — the stale `'/v1'` of an instance
//! rebased elsewhere, or the empty base of one imported from a module that
//! gives it a base — so the request is refused, never joined on a guess.

use std::collections::HashSet;

use cartograph_parser::model::{FileAnalysis, HttpCallObservation};

use crate::ModuleIndex;

/// How many aliases and imports are followed to reach an instance's creation.
const MAX_HOPS: usize = 8;

/// Where an instance was created: its module's path and binding name.
type Instance = (String, String);

/// What every module says about axios bases, for deciding one request's.
pub struct AxiosBases<'a> {
    modules: &'a ModuleIndex<'a>,
    /// Some module may write the library's default base.
    library_written: bool,
    /// Instances some module other than their own may write the base of.
    written_elsewhere: HashSet<Instance>,
}

impl<'a> AxiosBases<'a> {
    /// Reads every module's axios facts.
    #[must_use]
    pub fn build(analyses: &[FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        let mut bases = Self {
            modules,
            library_written: analyses.iter().any(|a| a.axios.writes_library_base),
            written_elsewhere: HashSet::new(),
        };
        for file in analyses {
            for name in &file.axios.base_writes {
                // A write in the creating module is the extractor's to see.
                if let Some(instance) = bases.instance_of(file, name, 0) {
                    if instance.0 != file.path {
                        bases.written_elsewhere.insert(instance);
                    }
                }
            }
        }
        bases
    }

    /// Whether `call`, in `file`, is sent on a base another module may
    /// decide: then its base is unresolved, whatever the extractor composed.
    #[must_use]
    pub fn unresolved(&self, file: &FileAnalysis, call: &HttpCallObservation) -> bool {
        let Some(request) = file.axios.requests.iter().find(|r| r.span == call.span) else {
            return false;
        };
        if request.library_base && self.library_written {
            return true;
        }
        self.instance_of(file, &request.receiver, 0)
            .is_some_and(|instance| {
                instance.0 != file.path || self.written_elsewhere.contains(&instance)
            })
    }

    /// The instance a name in `file` is bound to, through aliases, imports
    /// and re-exports; `None` when it is not one, or the chain cannot be
    /// followed.
    fn instance_of(&self, file: &FileAnalysis, name: &str, hops: usize) -> Option<Instance> {
        if hops > MAX_HOPS {
            return None;
        }
        if let Some(instance) = file.axios.instances.iter().find(|i| i.name == name) {
            return match &instance.alias_of {
                None => Some((file.path.clone(), name.to_owned())),
                Some(target) => self.instance_of(file, target, hops + 1),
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
            } else {
                continue;
            };
            let module = self.modules.imported_module(file, &import.specifier)?;
            return self.instance_of(module, exported, hops + 1);
        }
        // `export * from './instance'` forwards the name from a module that
        // is itself asked for it; in the requesting module it binds nothing.
        if hops == 0 {
            return None;
        }
        file.imports
            .iter()
            .filter(|import| !import.type_only && import.namespace_name.as_deref() == Some("*"))
            .filter_map(|import| self.modules.imported_module(file, &import.specifier))
            .find_map(|module| self.instance_of(module, name, hops + 1))
    }
}
