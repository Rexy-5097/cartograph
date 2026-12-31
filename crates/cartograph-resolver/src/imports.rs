//! Resolving a name to the declaration it refers to.
//!
//! ```text
//! name at a use site ─► import statement ─► module ─► exported symbol ─► declaration
//! ```
//!
//! # Why this exists
//!
//! M07 measured 286 `OrmAccess` edges whose model name was imported from
//! somewhere other than the model's own module. Matching a name against a
//! project-wide map cannot tell `User` the Flask-AppBuilder model from `User`
//! the diagram node, and a wrong edge is worse than a missing one.
//!
//! # What it will not do
//!
//! - **Guess.** An unresolvable module is [`Resolution::Unresolved`], and two
//!   equally good declarations are [`Resolution::Ambiguous`]. Neither becomes
//!   a relationship.
//! - **Reimplement the language's resolver.** Namespace packages, `sys.path`
//!   manipulation, editable installs and conditional imports are all out of
//!   scope. The supported subset is written down in
//!   `docs/resolver/imports.md` and every entry in it has a fixture.
//! - **Rank candidates.** There is no "best" match. There is a match, or a
//!   refusal.

use std::cell::{LazyCell, OnceCell};
use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    Callee, ExportStatus, FileAnalysis, SourceLanguage, Span, Symbol, SymbolKind,
};

use crate::dependencies::{AliasSetFingerprint, PathSetFingerprint, ResolutionContext};
use crate::packages::ProjectConfig;

/// Where a name's declaration is, or why that is not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// The declaration was found, exactly once.
    Declared {
        /// Repository-relative file holding the declaration.
        file: String,
        /// The name the declaration has in that file, which an import alias
        /// changes: asking about `users` after `from m import router as users`
        /// finds `router`. A caller that looks the declaration up again by
        /// name must use this one, not the name it asked about. For a
        /// `TypeScript` default import it is `default`.
        name: String,
        /// Line the declaration starts on.
        line: u32,
        /// How it was reached, for the edge's evidence.
        route: String,
    },
    /// The name is declared in the file that uses it.
    Local {
        /// Line the declaration starts on.
        line: u32,
    },
    /// A `TypeScript` namespace: the name is the module object of
    /// `import * as m from "./m"` or `export * as m from "./m"`, not a
    /// declaration. What `m.x` is, [`ModuleIndex::typescript_export`] says.
    Module {
        /// Repository-relative file of the module.
        file: String,
    },
    /// More than one declaration is equally plausible.
    ///
    /// Never resolved by picking one: which declaration was meant is an
    /// unanswered question, and an edge is an answer.
    Ambiguous {
        /// The files that each declare the name.
        candidates: Vec<String>,
    },
    /// An import binds the name but its module is not in the project.
    Unresolved {
        /// The specifier as written.
        module: String,
        /// Why, for the record.
        reason: String,
    },
    /// Nothing in this file binds the name.
    ///
    /// Distinct from [`Resolution::Unresolved`]: a star import, a conditional
    /// import or a builtin all land here, and callers decide what that means
    /// for them rather than being forced into a refusal.
    NotBound,
}

impl Resolution {
    /// The declaration's file, when there is exactly one.
    #[must_use]
    pub fn declared_in(&self) -> Option<&str> {
        match self {
            Self::Declared { file, .. } => Some(file),
            _ => None,
        }
    }

    /// Whether this resolution names a single declaration.
    #[must_use]
    pub fn is_definite(&self) -> bool {
        matches!(self, Self::Declared { .. } | Self::Local { .. })
    }

    /// A phrase for an edge's evidence. Never contains source text.
    #[must_use]
    pub fn explain(&self) -> String {
        match self {
            Self::Declared {
                file, line, route, ..
            } => {
                format!("declared at {file}:{line} via {route}")
            }
            Self::Local { line } => format!("declared in the same file at line {line}"),
            Self::Module { file } => format!("the module {file}"),
            Self::Ambiguous { candidates } => {
                format!("ambiguous: declared in {}", candidates.join(", "))
            }
            Self::Unresolved { module, reason } => format!("`{module}` {reason}"),
            Self::NotBound => "not bound in this file".to_owned(),
        }
    }
}

/// Reads the project's configuration, when it is needed.
type ReadConfig = Box<dyn FnOnce() -> ProjectConfig>;

/// Every analysed file, addressable by path.
///
/// Built once per analysis. Holds borrows rather than copies: an analysis of a
/// large repository is already the dominant allocation.
pub struct ModuleIndex<'a> {
    by_path: HashMap<&'a str, &'a FileAnalysis>,
    /// Every path under each of its `/`-anchored suffixes, the path itself
    /// included: `a/b/c.py` under `a/b/c.py`, `b/c.py` and `c.py`. Answers
    /// "which paths equal this candidate or end with `/candidate`" without
    /// scanning every path, which made Python module resolution linear in the
    /// size of the repository on each lookup (issue #126 resolves every class
    /// base, and Sentry ran 1.8 times slower).
    by_suffix: HashMap<&'a str, Vec<&'a str>>,
    /// Module aliases the project's build configuration declares, each with
    /// the directory its target is relative to.
    aliases: Vec<(String, String, String)>,
    /// Repository-relative JavaScript files (`.js`, `.jsx`, `.mjs`, `.cjs`)
    /// that exist but are not analysed. Only consulted for a specifier that
    /// names one: `./config.js` is `config.ts` only when no `config.js` sits
    /// beside it (#221). Empty unless the caller supplies it.
    javascript: HashSet<String>,
    /// What the project's configuration files say its import specifiers mean.
    /// Only [`follow_import`](Self::follow_import) consults it, and it is read
    /// on the first question. Empty unless the caller supplies it.
    config: LazyCell<ProjectConfig, ReadConfig>,
    /// The names of the directories that hold TypeScript or JavaScript,
    /// collected on the first question.
    code_directories: OnceCell<HashSet<String>>,
}

/// How far a re-export chain is followed.
///
/// One package re-exporting another's symbol is ordinary; a chain longer than
/// this is either generated indirection or a cycle, and stopping is safer than
/// continuing. Each hop is recorded in the resolution's route.
const MAX_REEXPORT_HOPS: usize = 4;

/// How far a chain of star imports is followed.
///
/// Wider than [`MAX_REEXPORT_HOPS`] because a package that re-exports its
/// modules by star (`models/__init__.py: from .order import *`), each of which
/// star-imports a shared base module, is ordinary Django layout; the ORM's own
/// star-import walk went this deep before it moved here. Cycles end earlier:
/// a module already searched adds nothing.
///
/// The count is of every hop from the name's use, named or star, so a named
/// import met inside a star chain is still followed only within the first
/// [`MAX_REEXPORT_HOPS`]: eight is the limit for a chain of star imports
/// alone.
const MAX_STAR_HOPS: usize = 8;

impl<'a> ModuleIndex<'a> {
    /// Indexes an analysed project.
    #[must_use]
    pub fn build(files: &'a [FileAnalysis]) -> Self {
        let mut aliases: Vec<(String, String, String)> = Vec::new();
        for file in files {
            let dir = file
                .path
                .rsplit_once('/')
                .map_or(String::new(), |(d, _)| d.to_owned());
            for alias in &file.module_aliases {
                aliases.push((alias.alias.clone(), alias.target.clone(), dir.clone()));
            }
        }
        // Nearest configuration first, then longest alias. A monorepo has one
        // build configuration per frontend — Airflow has five — and an alias
        // named `src` or `openapi` means something different in each. Scoping
        // by the configuration's own directory is what makes the right one
        // win; a global list picks whichever happened to sort first and
        // resolves imports into a different project entirely.
        aliases.sort_by(|a, b| {
            b.2.len()
                .cmp(&a.2.len())
                .then_with(|| b.0.len().cmp(&a.0.len()))
                .then_with(|| a.0.cmp(&b.0))
        });

        let by_path: HashMap<&'a str, &'a FileAnalysis> =
            files.iter().map(|f| (f.path.as_str(), f)).collect();
        let mut by_suffix: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        for path in by_path.keys() {
            by_suffix.entry(path).or_default().push(path);
            for (at, _) in path.match_indices('/') {
                by_suffix.entry(&path[at + 1..]).or_default().push(path);
            }
        }
        Self {
            by_path,
            by_suffix,
            aliases,
            javascript: HashSet::new(),
            config: LazyCell::new(Box::new(ProjectConfig::default)),
            code_directories: OnceCell::new(),
        }
    }

    /// The same index, told what the project's `tsconfig.json`,
    /// `package.json` and `pnpm-workspace.yaml` files say (#249). `read` runs
    /// when an import first needs them, if one does.
    #[must_use]
    pub fn with_project_config(mut self, read: impl FnOnce() -> ProjectConfig + 'static) -> Self {
        self.config = LazyCell::new(Box::new(read));
        self
    }

    pub(crate) fn config(&self) -> &ProjectConfig {
        &self.config
    }

    /// Every analysed file, in no particular order.
    pub(crate) fn files(&self) -> impl Iterator<Item = &'a FileAnalysis> + '_ {
        self.by_path.values().copied()
    }

    pub(crate) fn javascript_files(&self) -> impl Iterator<Item = &str> {
        self.javascript.iter().map(String::as_str)
    }

    /// Whether a directory called `name` holds TypeScript or JavaScript, at any
    /// depth, anywhere in the project.
    pub(crate) fn has_code_directory(&self, name: &str) -> bool {
        self.code_directories
            .get_or_init(|| {
                self.files()
                    .filter(|file| file.language != SourceLanguage::Python)
                    .map(|file| file.path.as_str())
                    .chain(self.javascript_files())
                    .filter_map(|path| path.rsplit_once('/'))
                    .flat_map(|(dir, _)| dir.split('/'))
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .contains(name)
    }

    pub(crate) fn has_javascript(&self, path: &str) -> bool {
        self.javascript.contains(path)
    }

    /// The same index, told which JavaScript files exist beside the analysed
    /// ones.
    ///
    /// Cartograph does not analyse JavaScript, so the index cannot see it.
    /// Without this, a `.js` specifier whose `.ts` source exists resolves to
    /// that source even when the named JavaScript file exists too, and which
    /// of the two runs is then a guess.
    #[must_use]
    pub fn with_javascript_files<I, S>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.javascript = paths.into_iter().map(Into::into).collect();
        self
    }

    /// The repository paths Python module resolution can match, sorted.
    ///
    /// Only paths ending in `.py`: candidates are `<base>.py` and
    /// `<base>/__init__.py`, matched by equality for a relative import and by
    /// a `/`-anchored suffix for an absolute one, so
    /// a `.pyi`, `.ts` or `.tsx` path can never satisfy one. Narrowing to
    /// what can actually match keeps a TypeScript file from invalidating
    /// Python results.
    #[must_use]
    pub fn canonical_python_path_set(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .by_path
            .keys()
            // Case-sensitive on purpose: `resolve_python_module` compares
            // paths exactly, so a case-insensitive filter here would claim a
            // dependency the resolver could never have.
            .filter(|p| {
                std::path::Path::new(p)
                    .extension()
                    .is_some_and(|e| e == "py")
            })
            .map(|p| (*p).to_owned())
            .collect();
        paths.sort();
        paths
    }

    /// Identity of that path set, and of which packages in it extend their
    /// `__path__`: what else decides where an absolute import may lead.
    #[must_use]
    pub fn python_path_set_fingerprint(&self) -> PathSetFingerprint {
        let mut paths = self.canonical_python_path_set();
        let extending: Vec<String> = paths
            .iter()
            .filter(|path| path.rsplit('/').next() == Some("__init__.py"))
            .filter(|path| self.file(path).is_some_and(init_extends_path))
            .map(|path| format!("{path} extends __path__"))
            .collect();
        paths.extend(extending);
        PathSetFingerprint::of(&paths)
    }

    /// The build-alias list in the order `apply_alias` walks it.
    ///
    /// Order is preserved, not sorted again: the first matching entry wins, so
    /// two lists with the same members in a different order can resolve the
    /// same specifier differently and must not share an identity. All three
    /// components are included because `apply_alias` reads all three.
    #[must_use]
    pub fn canonical_alias_set(&self) -> Vec<String> {
        self.aliases
            .iter()
            .map(|(alias, target, dir)| format!("{alias}|{target}|{dir}"))
            .collect()
    }

    /// Identity of the ordered alias list.
    #[must_use]
    pub fn alias_set_fingerprint(&self) -> AliasSetFingerprint {
        AliasSetFingerprint::of(&self.canonical_alias_set())
    }

    /// Rewrites a bare specifier through a declared build alias.
    ///
    /// Returns the repository-relative path the specifier stands for, before
    /// extension resolution. A target beginning `/` is relative to the
    /// configuration file's own directory, which is how Vite reads it.
    fn apply_alias(&self, specifier: &str, importing_file: &str) -> Option<String> {
        for (alias, target, dir) in &self.aliases {
            // The configuration only governs files beneath it.
            if !dir.is_empty() && !importing_file.starts_with(&format!("{dir}/")) {
                continue;
            }
            let rest = if specifier == alias {
                ""
            } else if let Some(rest) = specifier.strip_prefix(&format!("{alias}/")) {
                rest
            } else {
                continue;
            };
            let base = target.strip_prefix('/').map_or_else(
                || target.clone(),
                |relative| {
                    if dir.is_empty() {
                        relative.to_owned()
                    } else {
                        format!("{dir}/{relative}")
                    }
                },
            );
            return Some(if rest.is_empty() {
                base
            } else {
                format!("{base}/{rest}")
            });
        }
        None
    }

    /// The analysis for a repository-relative path.
    #[must_use]
    pub fn file(&self, path: &str) -> Option<&'a FileAnalysis> {
        self.by_path.get(path).copied()
    }

    /// The analysed module a `TypeScript` import specifier in `from` names:
    /// a relative specifier, or a bare one a build configuration aliases, as
    /// [`resolve_typescript`](Self::resolve_typescript) follows them. `None`
    /// for a package or a file that was not analysed.
    #[must_use]
    pub fn imported_module(
        &self,
        from: &FileAnalysis,
        specifier: &str,
    ) -> Option<&'a FileAnalysis> {
        let specifier = if specifier.starts_with('.') {
            specifier.to_owned()
        } else {
            self.apply_alias(specifier, &from.path)?
        };
        self.file(&self.resolve_relative_module(&specifier, &from.path)?)
    }

    /// Resolves a Python name used in `from` to its declaration.
    #[must_use]
    pub fn resolve_python(&self, from: &FileAnalysis, name: &str) -> Resolution {
        self.resolve_python_tracked(from, name, &mut ResolutionContext::new())
    }

    /// [`resolve_python`](Self::resolve_python), recording what it read.
    ///
    /// The untracked form delegates here, so there is exactly one
    /// implementation of Python resolution and the recorded dependencies
    /// cannot drift away from the behaviour they describe.
    pub fn resolve_python_tracked(
        &self,
        from: &FileAnalysis,
        name: &str,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        // The asking file's own symbols decide whether the name is local, so
        // its contents are a dependency of every answer.
        deps.record_file(&from.path);
        if let Some(symbol) = declaration_in(from, name) {
            return Resolution::Local {
                line: symbol.span.start_line,
            };
        }
        self.follow_python(from, name, 0, deps)
    }

    fn follow_python(
        &self,
        from: &FileAnalysis,
        name: &str,
        hop: usize,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        if hop >= MAX_REEXPORT_HOPS {
            return Resolution::Unresolved {
                module: from.path.clone(),
                reason: format!("re-export chain exceeded {MAX_REEXPORT_HOPS} hops"),
            };
        }

        // This hop reads `from`'s import statements.
        deps.record_file(&from.path);
        let Some(import) = python_import_binding(from, name) else {
            return Resolution::NotBound;
        };
        // Python allows an import inside a function, so one file may bind a
        // name twice, to different things:
        //
        //     def a(): from shop.models import Filter      # the model
        //     def b(): from shop.params import Filter      # something else
        //
        // Imports are recorded per file, not per scope, so which binding a
        // given use sees is not known here. Taking the first drew an edge
        // from `b` to the model (T-009). Two bindings that disagree are an
        // open question, and an edge is an answer.
        let rivals = self.conflicting_python_bindings(from, name);
        if rivals.len() > 1 {
            return Resolution::Ambiguous { candidates: rivals };
        }
        // The name the exporting module knows it by, which an alias changes.
        let exported = import
            .named
            .iter()
            .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
            .map_or(name, |n| n.imported.as_str());

        // Matching a dotted specifier scans the repository's file paths and
        // answers only when exactly one matches, so the answer depends on
        // which files exist — not on any file's contents.
        deps.record_path_set();
        let target = match self.python_module(&import.specifier, &from.path) {
            PythonModule::File(target) => target,
            // Worded apart: callers read "not a module this project contains"
            // as a base class or router from somebody else's package.
            PythonModule::Ambiguous(paths) => {
                return Resolution::Unresolved {
                    module: import.specifier.clone(),
                    reason: why_refused(&paths).to_owned(),
                };
            }
            PythonModule::Outside => {
                return Resolution::Unresolved {
                    module: import.specifier.clone(),
                    reason: "is not a module this project contains".to_owned(),
                };
            }
        };
        deps.record_file(&target);
        let Some(module) = self.file(&target) else {
            return Resolution::Unresolved {
                module: import.specifier.clone(),
                reason: "resolved to a file that was not analysed".to_owned(),
            };
        };

        if let Some(symbol) = declaration_in(module, exported) {
            return Resolution::Declared {
                file: module.path.clone(),
                name: exported.to_owned(),
                line: symbol.span.start_line,
                route: format!("`from {} import {exported}`", import.specifier),
            };
        }
        // The module re-exports it; follow one hop further. Each hop is kept
        // in the route so the evidence shows the whole path a reader would
        // have to walk by hand, not just its last step.
        let hop_taken = format!("`from {} import {exported}`", import.specifier);
        match self.follow_python(module, exported, hop + 1, deps) {
            Resolution::Local { line } => Resolution::Declared {
                file: module.path.clone(),
                name: exported.to_owned(),
                line,
                route: hop_taken,
            },
            Resolution::Declared {
                file,
                name,
                line,
                route,
            } => Resolution::Declared {
                file,
                name,
                line,
                route: format!("{hop_taken} then {route}"),
            },
            // Nothing in the module binds the name by declaration or by a
            // named import, so only its star imports can: the package
            // `__init__.py` that re-exports with `from .order import *` (#190).
            Resolution::NotBound if bound_undeclared(module, exported) => Resolution::Unresolved {
                module: import.specifier.clone(),
                reason: format!("binds `{exported}` in a form not read"),
            },
            Resolution::NotBound => {
                match self.star_bound_in(module, exported, hop + 1, &mut HashSet::new(), deps) {
                    Resolution::NotBound => Resolution::Unresolved {
                        module: import.specifier.clone(),
                        reason: format!("does not declare or re-export `{exported}`"),
                    },
                    Resolution::Declared {
                        file,
                        name,
                        line,
                        route,
                    } => Resolution::Declared {
                        file,
                        name,
                        line,
                        route: format!("{hop_taken} then {route}"),
                    },
                    other => other,
                }
            }
            other => other,
        }
    }

    /// What the star imports in `file` bind `name` to.
    ///
    /// [`Resolution::Declared`] when they bind it to exactly one declaration
    /// in the project, [`Resolution::NotBound`] when none of them binds it,
    /// and a refusal otherwise: [`Resolution::Ambiguous`] when two star
    /// modules declare it, [`Resolution::Unresolved`] when a star import
    /// leaves the project or what a star module exports cannot be read.
    ///
    /// A star import binds what the module's `__all__` lists, or, without
    /// one, every module-level name not starting with `_`. Only a literal
    /// `__all__`, assigned once, is read; a name it does not list is refused,
    /// never assumed exported.
    ///
    /// [`resolve_python`](Self::resolve_python) leaves a name that only a star
    /// import in the using file binds [`Resolution::NotBound`], because its
    /// callers treat that case each in their own way. This is the question
    /// they ask when they follow it.
    #[must_use]
    pub fn resolve_python_star(&self, file: &FileAnalysis, name: &str) -> Resolution {
        self.resolve_python_star_tracked(file, name, &mut ResolutionContext::new())
    }

    /// [`resolve_python_star`](Self::resolve_python_star), recording what it
    /// read.
    pub fn resolve_python_star_tracked(
        &self,
        file: &FileAnalysis,
        name: &str,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        self.star_bound_in(file, name, 0, &mut HashSet::new(), deps)
    }

    /// [`resolve_python_star`](Self::resolve_python_star) for the star imports
    /// of `file` written after `after_line`, `hop` star or re-export hops from
    /// the name's use.
    ///
    /// `visited` holds the modules already searched for this name: a cycle,
    /// or a module two star imports both reach, adds nothing new.
    fn star_bound_in(
        &self,
        file: &FileAnalysis,
        name: &str,
        hop: usize,
        visited: &mut HashSet<String>,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        self.star_bound_after(file, name, 0, hop, visited, deps)
    }

    /// Whether a star import of `file` below `line` may bind `name` again.
    pub(crate) fn may_be_star_bound_after(
        &self,
        file: &FileAnalysis,
        name: &str,
        line: u32,
    ) -> bool {
        let (mut visited, mut deps) = (HashSet::new(), ResolutionContext::new());
        self.star_bound_after(file, name, line, 0, &mut visited, &mut deps) != Resolution::NotBound
    }

    fn star_bound_after(
        &self,
        file: &FileAnalysis,
        name: &str,
        after_line: u32,
        hop: usize,
        visited: &mut HashSet<String>,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        deps.record_file(&file.path);
        visited.insert(file.path.clone());
        let mut answers: Vec<Resolution> = Vec::new();
        for import in file.imports.iter().filter(|import| {
            import.namespace_name.as_deref() == Some("*") && import.span.start_line > after_line
        }) {
            let refused = |reason: String| Resolution::Unresolved {
                module: import.specifier.clone(),
                reason,
            };
            if hop >= MAX_STAR_HOPS {
                return refused(format!(
                    "is star-imported more than {MAX_STAR_HOPS} hops from the use of `{name}`"
                ));
            }
            // As for a named import, the answer depends on which files exist.
            deps.record_path_set();
            let Some(target) = self.resolve_python_module(&import.specifier, &file.path) else {
                // Worded apart from a named import's refusal: the name is not
                // known to come from outside the project, only that this star
                // import may bind it.
                return refused(format!(
                    "is star-imported but is not one file in the project, so whether it binds `{name}` is unknown"
                ));
            };
            deps.record_file(&target);
            let Some(module) = self.file(&target) else {
                return refused("resolved to a file that was not analysed".to_owned());
            };
            if !visited.insert(target.clone()) {
                continue;
            }
            let star = format!("`from {} import *`", import.specifier);
            match self.star_export(module, name, hop + 1, visited, deps) {
                Resolution::NotBound => {}
                Resolution::Declared {
                    file,
                    name,
                    line,
                    route,
                } => answers.push(Resolution::Declared {
                    file,
                    name,
                    line,
                    route: if route.is_empty() {
                        star
                    } else {
                        format!("{star} then {route}")
                    },
                }),
                other => answers.push(other),
            }
        }
        // Two star imports reaching one declaration by different routes are
        // one binding.
        let mut distinct: Vec<Resolution> = Vec::new();
        for answer in answers {
            let same = distinct.iter().any(|known| match (known, &answer) {
                (
                    Resolution::Declared {
                        file: a, name: x, ..
                    },
                    Resolution::Declared {
                        file: b, name: y, ..
                    },
                ) => a == b && x == y,
                _ => *known == answer,
            });
            if !same {
                distinct.push(answer);
            }
        }
        match distinct.len() {
            0 => Resolution::NotBound,
            1 => distinct.remove(0),
            // Python takes the last star import's binding, but two modules
            // that both bind the name make that a matter of import order,
            // which is exactly the kind of answer not drawn as an edge.
            _ if distinct.iter().all(Resolution::is_definite) => Resolution::Ambiguous {
                candidates: distinct
                    .iter()
                    .filter_map(|r| r.declared_in().map(str::to_owned))
                    .collect(),
            },
            _ => Resolution::Unresolved {
                module: file.path.clone(),
                reason: format!("binds `{name}` through more than one star import"),
            },
        }
    }

    /// What `from <module> import *` binds `name` to, `hop` hops from its use.
    ///
    /// The route of a [`Resolution::Declared`] answer is empty when `module`
    /// declares the name itself; the caller prefixes its own star import.
    fn star_export(
        &self,
        module: &FileAnalysis,
        name: &str,
        hop: usize,
        visited: &mut HashSet<String>,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        deps.record_file(&module.path);
        let refused = |reason: String| Resolution::Unresolved {
            module: module.path.clone(),
            reason,
        };
        let all = dunder_all(module);
        if all == DunderAll::Absent && name.starts_with('_') {
            return Resolution::NotBound;
        }

        // What the module itself binds the name to, and the line of that
        // binding: a star import after it may rebind it.
        let declared: Vec<&Symbol> = module
            .symbols
            .iter()
            .filter(|s| s.name == name && s.enclosing.is_none())
            .collect();
        let imported: Vec<&cartograph_parser::model::Import> = module
            .imports
            .iter()
            .filter(|import| import_binds(import, name))
            .collect();
        let otherwise_bound = bound_undeclared(module, name);
        let (binding, bound_at) = match (declared.as_slice(), imported.as_slice(), otherwise_bound)
        {
            ([], [], false) => match self.star_bound_in(module, name, hop, visited, deps) {
                Resolution::NotBound => return Resolution::NotBound,
                through_stars => (through_stars, None),
            },
            // Written at module level: column 1. Anything further in is under
            // an `if`, `try` or `with` and may not run.
            ([only], [], false) if only.span.start_column == 1 => (
                Resolution::Declared {
                    file: module.path.clone(),
                    name: name.to_owned(),
                    line: only.span.start_line,
                    route: String::new(),
                },
                Some(only.span.start_line),
            ),
            ([], [import], false)
                if import.span.start_column == 1
                    && import.namespace_name.is_none()
                    && !import.named.is_empty() =>
            {
                (
                    self.follow_python(module, name, hop, deps),
                    Some(import.span.start_line),
                )
            }
            _ => {
                return refused(format!(
                    "binds `{name}` more than once, conditionally or in a form not read"
                ));
            }
        };
        if let Some(line) = bound_at
            && !matches!(
                self.star_bound_after(module, name, line, hop, visited, deps),
                Resolution::NotBound
            )
        {
            return refused(format!(
                "binds `{name}`, then star-imports a module that may bind it again"
            ));
        }
        match all {
            DunderAll::Absent => binding,
            DunderAll::Single if module.dunder_all.iter().any(|listed| listed == name) => binding,
            DunderAll::Single | DunderAll::Unreadable => refused(format!(
                "declares `__all__`, and whether it lists `{name}` is not read"
            )),
        }
    }

    /// Every distinct thing `name` is imported as in `file`.
    ///
    /// Two imports are the same binding when they name the same name in the
    /// same **file**: `from .models import X` and `from shop.models import X`
    /// in `shop/api.py` are one binding written two ways. A specifier that
    /// does not resolve to a project file is compared as written. One entry
    /// when the name is imported once or several times identically; more than
    /// one means the file binds the name to different targets.
    fn conflicting_python_bindings(&self, file: &FileAnalysis, name: &str) -> Vec<String> {
        let mut targets: Vec<String> = Vec::new();
        for import in &file.imports {
            // `import shop.legacy as Order` binds `Order` to a module, which
            // conflicts with `from shop.models import Order` (third review,
            // U-11).
            if import.namespace_name.as_deref() == Some(name) {
                let target = format!("{}:*", import.specifier);
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
            for named in &import.named {
                if named.local.as_deref().unwrap_or(named.imported.as_str()) != name {
                    continue;
                }
                let module = self
                    .resolve_python_module(&import.specifier, &file.path)
                    .unwrap_or_else(|| import.specifier.clone());
                let target = format!("{module}:{}", named.imported);
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        targets
    }

    /// Resolves a `TypeScript` name used in `from` to its declaration.
    ///
    /// Supports the forms the corpus uses: named, default and namespace
    /// imports, and `export { X } from "./m"` re-exports. Only **relative**
    /// specifiers are followed. A bare specifier is either a package or a
    /// build-tool alias, and resolving an alias means reading a bundler
    /// configuration — a different mechanism, declared out of scope, and
    /// reported as [`Resolution::Unresolved`] rather than guessed at.
    #[must_use]
    pub fn resolve_typescript(&self, from: &FileAnalysis, name: &str) -> Resolution {
        self.resolve_typescript_tracked(from, name, &mut ResolutionContext::new())
    }

    /// [`resolve_typescript`](Self::resolve_typescript), recording what it read.
    ///
    /// The untracked form delegates here, so one implementation serves both.
    pub fn resolve_typescript_tracked(
        &self,
        from: &FileAnalysis,
        name: &str,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        deps.record_file(&from.path);
        if let Some(symbol) = declaration_in(from, name) {
            return Resolution::Local {
                line: symbol.span.start_line,
            };
        }
        self.follow_typescript(from, name, 0, deps)
    }

    /// What a `TypeScript` module exports as `name`: what `m.name` is after
    /// `import * as m`.
    ///
    /// A declaration the module does not export is not an answer, and neither
    /// is one it re-exports under another name.
    #[must_use]
    pub fn typescript_export(&self, module: &FileAnalysis, name: &str) -> Resolution {
        match declaration_in(module, name) {
            Some(symbol) if symbol.export == ExportStatus::NotExported => Resolution::NotBound,
            Some(symbol) => Resolution::Declared {
                file: module.path.clone(),
                name: aliased_declaration(module, symbol).name.clone(),
                line: symbol.span.start_line,
                route: format!("the export `{name}`"),
            },
            None => self.follow_typescript(module, name, 1, &mut ResolutionContext::new()),
        }
    }

    fn follow_typescript(
        &self,
        from: &FileAnalysis,
        name: &str,
        hop: usize,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        if hop >= MAX_REEXPORT_HOPS {
            return Resolution::Unresolved {
                module: from.path.clone(),
                reason: format!("re-export chain exceeded {MAX_REEXPORT_HOPS} hops"),
            };
        }

        // This hop reads `from`'s import statements.
        deps.record_file(&from.path);
        for import in &from.imports {
            let exported = if import
                .named
                .iter()
                .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
            {
                import
                    .named
                    .iter()
                    .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
                    .map_or(name, |n| n.imported.as_str())
            } else if import.default_name.as_deref() == Some(name) {
                "default"
            } else if import.namespace_name.as_deref() == Some(name) {
                // `import * as m from "./m"` binds the module, not a symbol:
                // `m.get()` calls what `./m` exports as `get` (#252).
                "*"
            } else {
                continue;
            };

            // A bare specifier is a package unless the build configuration
            // says otherwise. `openapi/queries` is only followable because
            // vite.config.ts declares `resolve: { alias: { openapi: … } }`.
            let specifier = if import.specifier.starts_with('.') {
                import.specifier.clone()
            } else {
                // A bare specifier is matched against the project's globally
                // ordered alias list, so the answer depends on every file that
                // declares a build alias, and on their order.
                deps.record_alias_set();
                if let Some(aliased) = self.apply_alias(&import.specifier, &from.path) {
                    aliased
                } else {
                    return Resolution::Unresolved {
                        module: import.specifier.clone(),
                        reason: "is a package, and no build configuration aliases it".to_owned(),
                    };
                }
            };
            // Extension and index resolution probe which files exist.
            deps.record_path_set();
            let Some(target) = self.resolve_relative_module(&specifier, &from.path) else {
                return Resolution::Unresolved {
                    module: import.specifier.clone(),
                    reason: "does not resolve to a file this project contains".to_owned(),
                };
            };
            deps.record_file(&target);
            let Some(module) = self.file(&target) else {
                return Resolution::Unresolved {
                    module: import.specifier.clone(),
                    reason: "resolved to a file that was not analysed".to_owned(),
                };
            };
            if exported == "*" {
                return Resolution::Module {
                    file: module.path.clone(),
                };
            }
            if let Some(symbol) = declaration_in(module, exported) {
                return Resolution::Declared {
                    file: module.path.clone(),
                    name: aliased_declaration(module, symbol).name.clone(),
                    line: symbol.span.start_line,
                    route: format!("`import {{ {exported} }} from \"{}\"`", import.specifier),
                };
            }
            let hop_taken = format!("`from \"{}\"`", import.specifier);
            return match self.follow_typescript(module, exported, hop + 1, deps) {
                // Unreachable as written: `module` was just found not to
                // declare the name. Kept total.
                Resolution::Local { line } => Resolution::Declared {
                    file: module.path.clone(),
                    name: exported.to_owned(),
                    line,
                    route: hop_taken,
                },
                Resolution::Declared {
                    file,
                    name,
                    line,
                    route,
                } => Resolution::Declared {
                    file,
                    name,
                    line,
                    route: format!("{hop_taken} then {route}"),
                },
                other => other,
            };
        }

        // No named binding. A barrel file forwards everything it re-exports,
        // so each wildcard is tried and the answer must be unique: two barrels
        // exporting the same name says nothing about which was meant.
        self.follow_typescript_wildcards(from, name, hop, deps)
    }

    fn follow_typescript_wildcards(
        &self,
        from: &FileAnalysis,
        name: &str,
        hop: usize,
        deps: &mut ResolutionContext,
    ) -> Resolution {
        deps.record_file(&from.path);
        let mut found: Vec<Resolution> = Vec::new();
        for import in &from.imports {
            if import.namespace_name.as_deref() != Some("*") {
                continue;
            }
            let specifier = if import.specifier.starts_with('.') {
                import.specifier.clone()
            } else {
                deps.record_alias_set();
                if let Some(aliased) = self.apply_alias(&import.specifier, &from.path) {
                    aliased
                } else {
                    continue;
                }
            };
            deps.record_path_set();
            let Some(target) = self.resolve_relative_module(&specifier, &from.path) else {
                continue;
            };
            deps.record_file(&target);
            let Some(module) = self.file(&target) else {
                continue;
            };
            if let Some(symbol) = declaration_in(module, name) {
                found.push(Resolution::Declared {
                    file: module.path.clone(),
                    name: aliased_declaration(module, symbol).name.clone(),
                    line: symbol.span.start_line,
                    route: format!("`export * from \"{}\"`", import.specifier),
                });
                continue;
            }
            if hop + 1 < MAX_REEXPORT_HOPS {
                match self.follow_typescript(module, name, hop + 1, deps) {
                    r @ (Resolution::Declared { .. } | Resolution::Module { .. }) => found.push(r),
                    Resolution::Local { line } => found.push(Resolution::Declared {
                        file: module.path.clone(),
                        name: name.to_owned(),
                        line,
                        route: format!("`export * from \"{}\"`", import.specifier),
                    }),
                    _ => {}
                }
            }
        }
        match found.len() {
            0 => Resolution::NotBound,
            1 => found.remove(0),
            _ => {
                let mut candidates: Vec<String> = found
                    .iter()
                    .filter_map(|r| match r {
                        // Not the same answer as a declaration in that file.
                        Resolution::Module { file } => Some(format!("{file} (the module)")),
                        _ => r.declared_in().map(ToOwned::to_owned),
                    })
                    .collect();
                candidates.sort();
                candidates.dedup();
                if candidates.len() == 1 {
                    found.remove(0)
                } else {
                    Resolution::Ambiguous { candidates }
                }
            }
        }
    }

    /// Resolves a relative `TypeScript` specifier to an analysed file.
    ///
    /// Extension and index resolution only — no `node_modules` walk, no
    /// `tsconfig` path mapping, no conditional exports. A specifier naming the
    /// emitted JavaScript, as `node16`/`nodenext` resolution requires, reaches
    /// its `TypeScript` source by [`typescript_source_of`].
    #[must_use]
    pub fn resolve_relative_module(&self, specifier: &str, from: &str) -> Option<String> {
        // An aliased specifier is already repository-relative; only a `.`-led
        // one is relative to the importing file.
        let dir = if specifier.starts_with('.') {
            from.rsplit_once('/').map_or("", |(d, _)| d)
        } else {
            ""
        };
        let mut segments: Vec<&str> = if dir.is_empty() {
            Vec::new()
        } else {
            dir.split('/').collect()
        };
        for part in specifier.split('/') {
            match part {
                "." | "" => {}
                ".." => {
                    segments.pop()?;
                }
                other => segments.push(other),
            }
        }
        let base = segments.join("/");
        [
            format!("{base}.ts"),
            format!("{base}.tsx"),
            format!("{base}/index.ts"),
            format!("{base}/index.tsx"),
            base.clone(),
        ]
        .into_iter()
        .find(|candidate| self.by_path.contains_key(candidate.as_str()))
        .or_else(|| {
            typescript_source_of(
                &base,
                |path| self.by_path.contains_key(path),
                |path| self.javascript.contains(path),
            )
        })
    }

    /// Resolves a Python module specifier to an analysed file.
    ///
    /// Handles the three forms the corpus uses: an absolute dotted path, a
    /// relative path with leading dots, and a package resolved through its
    /// `__init__.py`. Anything else is unresolved rather than approximated,
    /// and so is a specifier that more than one file satisfies, whether each
    /// is a module or a package.
    ///
    /// `None` does not say which of the two it was. A caller that would read
    /// it as "a package from outside the project" must ask
    /// [`python_module`](Self::python_module) instead.
    #[must_use]
    pub fn resolve_python_module(&self, specifier: &str, from: &str) -> Option<String> {
        match self.python_module(specifier, from) {
            PythonModule::File(path) => Some(path),
            PythonModule::Ambiguous(_) | PythonModule::Outside => None,
        }
    }

    /// What a Python module specifier written in `from` names.
    #[must_use]
    pub fn python_module(&self, specifier: &str, from: &str) -> PythonModule {
        let rest = specifier.trim_start_matches('.');
        let dots = specifier.len() - rest.len();
        if dots > 0 {
            return self.relative_python_module(dots, rest, from);
        }

        // The project may be rooted under any number of source directories
        // (`backend/`, `src/`, `airflow-core/src/`), so the dotted path is
        // matched as a path *suffix* anchored at a separator — never as a
        // substring, which would let `ics.models` be satisfied by
        // `analytics/models.py`.
        //
        // Both forms are counted together: `svc_a/app/services.py` and
        // `svc_b/app/services/__init__.py` are both `app.services`, and which
        // one an import gets depends on the source root it runs under (#254).
        // The dotted path alone does not say which was imported; where the
        // importing file is usually does.
        let forms = python_module_files(&rest.replace('.', "/"));
        let [module, package] = &forms;
        let matching = |form: &str| self.by_suffix.get(form).map_or(&[][..], Vec::as_slice);
        let (modules, packages) = (matching(module), matching(package));
        let mut found: Vec<&str> = packages.to_vec();
        let matches: Vec<&str> = packages.iter().chain(modules).copied().collect();
        if matches.is_empty() {
            return PythonModule::Outside;
        }
        if let Some(placed) = self.placed_by_importer(rest, &forms, from, &matches) {
            return placed;
        }
        // `plugin/plugin.py` does not compete with the package `plugin/` it is
        // inside: its own name is `plugin.plugin`, and only a source root
        // inside that package would make it `plugin`.
        let inside = match packages {
            [init] => init.strip_suffix("__init__.py"),
            _ => None,
        };
        found.extend(
            modules
                .iter()
                .filter(|path| inside.is_none_or(|directory| !path.starts_with(directory))),
        );
        PythonModule::one_of(found)
    }

    /// The module an absolute import in `from` names, when where `from` is
    /// decides it. `matches` is every file that matches anywhere.
    ///
    /// In order:
    ///
    /// 1. The directory the importing file's topmost package is in is on the
    ///    path. For a file in no package, its own directory is when it is run
    ///    as a script and one further up when it is not, so its own decides
    ///    only when none further up holds the module.
    /// 2. Exactly one directory further up holds the module. Where two do,
    ///    nothing says which is the source root.
    /// 3. Only trees that do not hold the importing file have the module.
    ///    Where the directory of the first rule has the package it is to be
    ///    in, that package is the one loaded, and none of them is meant.
    ///
    /// A tree that does not hold the importing file is never preferred, and
    /// one that does is preferred to it.
    fn placed_by_importer(
        &self,
        rest: &str,
        forms: &[String; 2],
        from: &str,
        matches: &[&str],
    ) -> Option<PythonModule> {
        let holds_importer =
            |path: &str| root_of(path, forms).is_some_and(|root| from.starts_with(root));
        if matches!(matches, [only] if holds_importer(only)) {
            return None; // the only match, and nothing against it
        }
        let own = &from[..from.rfind('/').map_or(0, |at| at + 1)];
        let topmost = std::iter::successors(Some(own), |dir| Some(directory_above(dir)))
            .take_while(|dir| self.is_package(dir))
            .last();
        let root = topmost.map_or(own, directory_above);
        let held = |root: &str| -> Vec<&str> {
            forms
                .iter()
                .filter_map(|form| self.by_path.get_key_value(format!("{root}{form}").as_str()))
                .map(|(path, _)| *path)
                .collect()
        };
        // A file that imports relatively is in a package, with or without an
        // `__init__.py`, so its own directory is not on the path.
        let root_counts = topmost.is_some() || !self.imports_relatively(from);
        let here = if root_counts { held(root) } else { Vec::new() };
        if topmost.is_some() && !here.is_empty() {
            return Some(PythonModule::one_of(here));
        }
        let beside = !here.is_empty();
        let mut above = here;
        let mut dir = root;
        while !dir.is_empty() {
            dir = directory_above(dir);
            // A package's directory is not a source root: `pkg/models.py` is
            // `pkg.models`. It is no answer, but leaves one beside the file
            // unproven.
            if beside || !self.is_package(dir) {
                above.extend(held(dir));
            }
        }
        if !above.is_empty() {
            return Some(PythonModule::one_of(above));
        }
        let first = rest.split('.').next().unwrap_or(rest);
        let package = format!("{root}{first}/");
        let loaded = root_counts && self.is_package(&package) && !self.extends_path(&package);
        (loaded && !matches.iter().any(|path| holds_importer(path)))
            .then(|| PythonModule::refused(matches))
    }

    /// Whether `directory`, empty or ending in `/`, has an `__init__.py`. The
    /// repository's own directory is taken for none.
    fn is_package(&self, directory: &str) -> bool {
        !directory.is_empty()
            && self
                .by_path
                .contains_key(format!("{directory}__init__.py").as_str())
    }

    /// Whether the package at `directory` adds directories to its path, so
    /// that its modules may be in other trees.
    fn extends_path(&self, directory: &str) -> bool {
        self.file(&format!("{directory}__init__.py"))
            .is_some_and(init_extends_path)
    }

    /// Whether the file found for `submodule` is in a tree that does not hold
    /// the importing file `from`, while the one found for the package it is
    /// imported from is in one that does. That package is then the one loaded,
    /// and the submodule is not in it. Each is a dotted name and its file.
    pub(crate) fn in_another_tree(
        &self,
        (package, package_file): (&str, &str),
        (submodule, submodule_file): (&str, &str),
        from: &str,
    ) -> bool {
        let Some(directory) = package_file.strip_suffix("__init__.py") else {
            return false;
        };
        let holds_importer = |name: &str, path: &str| {
            root_of(path, &python_module_files(&name.replace('.', "/")))
                .map(|root| from.starts_with(root))
        };
        !submodule_file.starts_with(directory)
            && holds_importer(package, package_file) == Some(true)
            && holds_importer(submodule, submodule_file) == Some(false)
            && !self.extends_path(directory)
    }

    fn imports_relatively(&self, path: &str) -> bool {
        self.file(path)
            .is_some_and(|file| file.imports.iter().any(|i| i.specifier.starts_with('.')))
    }

    /// [`python_module`](Self::python_module) for a specifier with `dots`
    /// leading dots and `rest` after them.
    ///
    /// Counted from the importing file's own directory, which names one path
    /// exactly. It is compared whole: a file elsewhere in the repository whose
    /// path merely ends the same way is never what a relative import means
    /// (#253).
    fn relative_python_module(&self, dots: usize, rest: &str, from: &str) -> PythonModule {
        // One dot is the importing file's own package, each further dot the
        // one above. A package's `__init__.py` sits in the directory it names,
        // so it needs no case of its own.
        let mut segments: Vec<&str> = from.split('/').collect();
        for _ in 0..dots {
            if segments.pop().is_none() {
                return PythonModule::Outside;
            }
        }
        let files = if rest.is_empty() {
            // `from . import x` names the directory itself, so only its
            // `__init__.py`: never a module `shop.py` beside `shop/`.
            segments.push("__init__.py");
            vec![segments.join("/")]
        } else {
            segments.extend(rest.split('.'));
            python_module_files(&segments.join("/")).to_vec()
        };
        let found: Vec<&str> = files
            .iter()
            .map(String::as_str)
            .filter(|path| self.by_path.contains_key(path))
            .collect();
        // `cfg.py` beside a `cfg/` package: the two are one module name, and
        // which one an import gets is decided by the import system (CPython
        // takes the package). Taking `cfg.py` read the wrong file's values, so
        // it is refused (#221 review).
        PythonModule::one_of(found)
    }

    /// What `name`, used in `from`, may refer to when an import it is reached
    /// through matches more than one project file, or only one it cannot mean.
    ///
    /// `None` when no import on the way is ambiguous: the name is then either
    /// resolved by [`resolve_python`](Self::resolve_python) or not bound in
    /// the project. `name` may be an attribute of an imported module
    /// (`routes.router`).
    ///
    /// For a caller that must not mistake the refusal for a name from outside
    /// the project: whatever it would have said about the one declaration
    /// holds for one of these, and it is not known which.
    #[must_use]
    pub fn ambiguous_python(&self, from: &FileAnalysis, name: &str) -> Option<AmbiguousName> {
        let mut found = Reached::default();
        match name.rsplit_once('.') {
            None => self.reach(from, name, 0, &mut found),
            // An attribute of an object the file declares, not of a module.
            Some((qualifier, _))
                if from
                    .symbols
                    .iter()
                    .any(|s| qualifier.split('.').next() == Some(s.name.as_str())) => {}
            Some((qualifier, attribute)) => {
                for module in modules_bound_to(from, qualifier) {
                    self.reach_in(from, &module, attribute, 0, &mut found);
                }
            }
        }
        (!found.name.module.is_empty()).then_some(found.name)
    }

    /// Adds the declarations `name` may have, as seen in `file`.
    fn reach(&self, file: &FileAnalysis, name: &str, hop: usize, found: &mut Reached) {
        if declaration_in(file, name).is_some() {
            found.add((file.path.clone(), name.to_owned()));
            return;
        }
        if hop >= MAX_REEXPORT_HOPS {
            found.name.complete = false;
            return;
        }
        let mut bound = false;
        for import in &file.imports {
            for named in &import.named {
                if named.local.as_deref().unwrap_or(named.imported.as_str()) == name {
                    bound = true;
                    self.reach_in(file, &import.specifier, &named.imported, hop, found);
                }
            }
        }
        if bound {
            return;
        }
        match self.resolve_python_star(file, name) {
            Resolution::Declared { file, name, .. } => found.add((file, name)),
            Resolution::NotBound => {}
            _ => found.name.complete = false,
        }
    }

    /// Adds the declarations `name` may have in the module `specifier`,
    /// written in `from`, names.
    fn reach_in(
        &self,
        from: &FileAnalysis,
        specifier: &str,
        name: &str,
        hop: usize,
        found: &mut Reached,
    ) {
        let files = match self.python_module(specifier, &from.path) {
            PythonModule::Outside => return,
            PythonModule::File(path) => vec![path],
            PythonModule::Ambiguous(paths) => {
                if found.name.module.is_empty() {
                    specifier.clone_into(&mut found.name.module);
                    found.name.reason = why_refused(&paths);
                }
                paths
            }
        };
        for module in files.iter().filter_map(|path| self.file(path)) {
            self.reach(module, name, hop + 1, found);
        }
    }
}

/// What a Python module specifier names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PythonModule {
    /// Exactly one file in the project.
    File(String),
    /// More than one file in the project, sorted. The import means one of
    /// them, or, when none is on its path, something else. A single one is in
    /// a tree the importing file is not in, while the package it should be in
    /// is loaded from the file's own.
    Ambiguous(Vec<String>),
    /// No file in the project.
    Outside,
}

impl PythonModule {
    /// The files of an import that is not shown to mean any of them.
    fn refused(files: &[&str]) -> Self {
        let mut paths: Vec<String> = files.iter().map(|path| (*path).to_owned()).collect();
        paths.sort();
        Self::Ambiguous(paths)
    }

    fn one_of(found: Vec<&str>) -> Self {
        let mut paths: Vec<String> = found.into_iter().map(str::to_owned).collect();
        paths.sort();
        match paths.len() {
            0 => Self::Outside,
            1 => Self::File(paths.remove(0)),
            _ => Self::Ambiguous(paths),
        }
    }
}

/// Why an import of one of `paths` is refused, said of its module.
fn why_refused(paths: &[String]) -> &'static str {
    if paths.len() == 1 {
        "matches only a file in another directory tree of this project"
    } else {
        "matches more than one file in this project"
    }
}

/// The declarations a name may refer to, from
/// [`ModuleIndex::ambiguous_python`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmbiguousName {
    /// The first import on the way that is refused for what it matches, as it is
    /// written there.
    pub module: String,
    /// Why that import is refused, said of its module.
    pub reason: &'static str,
    /// The file and name of each. A matching file that does not bind the name
    /// contributes none: importing it from there would fail.
    pub declarations: Vec<(String, String)>,
    /// Whether that is all of them. `false` when a matching file may bind the
    /// name in a way that is not followed: a star import of something not
    /// readable, or a longer chain.
    pub complete: bool,
}

/// [`AmbiguousName`] while it is collected. Its `module` is empty until an
/// ambiguous import is met.
struct Reached {
    name: AmbiguousName,
}

impl Reached {
    fn add(&mut self, declaration: (String, String)) {
        if !self.name.declarations.contains(&declaration) {
            self.name.declarations.push(declaration);
        }
    }
}

impl Default for Reached {
    fn default() -> Self {
        Self {
            name: AmbiguousName {
                module: String::new(),
                reason: "",
                declarations: Vec::new(),
                complete: true,
            },
        }
    }
}

/// The specifiers of the modules the imports in `file` bind `qualifier` to.
fn modules_bound_to(file: &FileAnalysis, qualifier: &str) -> Vec<String> {
    let mut modules = Vec::new();
    for import in &file.imports {
        // `from package import module as alias`
        for named in &import.named {
            if named.local.as_deref().unwrap_or(named.imported.as_str()) == qualifier {
                let dot = if import.specifier.ends_with('.') {
                    ""
                } else {
                    "."
                };
                modules.push(format!("{}{dot}{}", import.specifier, named.imported));
            }
        }
        // `import a.b.c as alias`, or `import a.b.c` named in full
        if import.named.is_empty()
            && import.namespace_name.as_deref() != Some("*")
            && import
                .namespace_name
                .as_deref()
                .unwrap_or(&import.specifier)
                == qualifier
        {
            modules.push(import.specifier.clone());
        }
    }
    modules
}

/// The directory `directory` is in. Both are empty or end in `/`.
fn directory_above(directory: &str) -> &str {
    let name = directory.strip_suffix('/').unwrap_or(directory);
    &directory[..name.rfind('/').map_or(0, |at| at + 1)]
}

/// Whether a package's `__init__.py` assigns `__path__` or declares a
/// namespace the older way, `pkg_resources.declare_namespace(__name__)`.
fn init_extends_path(init: &FileAnalysis) -> bool {
    init.symbols.iter().any(|s| s.name == "__path__")
        || init.calls.iter().any(|call| match &call.callee {
            Callee::Identifier { name } => name == "declare_namespace",
            Callee::Member { property, .. } => property == "declare_namespace",
        })
        || init
            .chained_calls
            .iter()
            .any(|call| call.property == "declare_namespace")
}

/// The two files a Python module at the path `base` can be: a module, or a
/// package's `__init__.py`.
fn python_module_files(base: &str) -> [String; 2] {
    [format!("{base}.py"), format!("{base}/__init__.py")]
}

/// The directory a module file is found from, given the two forms of its name.
fn root_of<'p>(path: &'p str, forms: &[String; 2]) -> Option<&'p str> {
    forms
        .iter()
        .find_map(|form| path.strip_suffix(form.as_str()))
}

/// The `TypeScript` source a specifier naming emitted JavaScript stands for.
///
/// Under `moduleResolution: node16` or `nodenext` a relative import must name
/// the file that will run, `./config.js`, while the project holds
/// `config.ts`; `TypeScript` maps the one to the other. Only that mapping is
/// made here: `.js` to `.ts` or `.tsx`, `.jsx` to `.tsx`, `.mjs` to `.mts`,
/// `.cjs` to `.cts` (#221).
///
/// `None` unless exactly one source exists and the named JavaScript file does
/// not. With both, the import may run either, and with `config.ts` and
/// `config.tsx` both present there are two candidates; neither is chosen.
/// Called only when the specifier names no analysed file as written, so no
/// import that resolved before resolves differently now.
pub(crate) fn typescript_source_of(
    base: &str,
    analysed: impl Fn(&str) -> bool,
    javascript: impl Fn(&str) -> bool,
) -> Option<String> {
    let (stem, extension) = base.rsplit_once('.')?;
    if stem.is_empty() || stem.ends_with('/') {
        return None; // `./.js` names a dot-file, not a module
    }
    let sources: &[&str] = match extension {
        "js" => &["ts", "tsx"],
        "jsx" => &["tsx"],
        "mjs" => &["mts"],
        "cjs" => &["cts"],
        _ => return None,
    };
    if javascript(base) {
        return None;
    }
    let mut present = sources
        .iter()
        .map(|source| format!("{stem}.{source}"))
        .filter(|candidate| analysed(candidate));
    let only = present.next()?;
    present.next().is_none().then_some(only)
}

/// The declaration an export alias stands for, or `symbol` itself.
///
/// The parser records `export { a as b }` as a symbol `b` with `a`'s kind and
/// span: one declaration is otherwise never two symbols, so the first
/// module-scope symbol of that kind and span is the declaration, and its name
/// is the one its body, its requests and its graph node carry (#193).
fn aliased_declaration<'f>(file: &'f FileAnalysis, symbol: &'f Symbol) -> &'f Symbol {
    if file.language == SourceLanguage::Python {
        return symbol;
    }
    file.symbols
        .iter()
        .find(|s| s.enclosing.is_none() && s.kind == symbol.kind && s.span == symbol.span)
        .unwrap_or(symbol)
}

/// The import statement in `file` that binds `name`, if any.
fn python_import_binding<'f>(
    file: &'f FileAnalysis,
    name: &str,
) -> Option<&'f cartograph_parser::model::Import> {
    file.imports.iter().find(|import| {
        import
            .named
            .iter()
            .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
    })
}

/// Whether one import statement binds `name`: by a named import, as a module
/// alias, or as the top-level package of a plain `import a.b`.
pub(crate) fn import_binds(import: &cartograph_parser::model::Import, name: &str) -> bool {
    import
        .named
        .iter()
        .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
        || import.namespace_name.as_deref() == Some(name)
        || (import.named.is_empty()
            && import.namespace_name.is_none()
            && import.specifier.split('.').next() == Some(name))
}

/// How a module declares `__all__`, which decides what a star import of it
/// binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DunderAll {
    /// No `__all__`: every module-level name not starting with `_`.
    Absent,
    /// One unconditional module-level assignment. When it is a literal list
    /// or tuple, `FileAnalysis::dunder_all` holds its names.
    Single,
    /// Assigned more than once, conditionally, or bound some other way.
    Unreadable,
}

/// Whether a module binds `name` at module scope without declaring it, by a
/// tuple, `for` or `with` target.
///
/// A `global` in a function counts only where a call in the file goes through
/// the name: it may do no more than read it.
pub(crate) fn bound_undeclared(module: &FileAnalysis, name: &str) -> bool {
    let in_a_function = |span: Span| {
        module.symbols.iter().any(|holder| {
            matches!(holder.kind, SymbolKind::Function | SymbolKind::Method)
                && crate::orm::within(span, holder.span)
        })
    };
    let facts = module.module_facts.bindings.iter();
    facts
        .filter(|b| b.name == name && !in_a_function(b.span))
        .chain(&module.name_bindings)
        .any(|b| b.name == name && b.function.is_none() && b.class.is_none())
}

pub(crate) fn dunder_all(module: &FileAnalysis) -> DunderAll {
    let mut assigned = module
        .symbols
        .iter()
        .filter(|s| s.name == "__all__" && s.enclosing.is_none());
    let otherwise_bound = module
        .imports
        .iter()
        .any(|import| import_binds(import, "__all__"))
        || bound_undeclared(module, "__all__");
    match (assigned.next(), assigned.next(), otherwise_bound) {
        (None, None, false) => DunderAll::Absent,
        (Some(only), None, false) if only.span.start_column == 1 => DunderAll::Single,
        _ => DunderAll::Unreadable,
    }
}

/// A module-scope declaration of `name` in one file.
fn declaration_in<'f>(file: &'f FileAnalysis, name: &str) -> Option<&'f Symbol> {
    file.symbols.iter().find(|s| {
        s.name == name
            && s.enclosing.is_none()
            && matches!(
                s.kind,
                SymbolKind::Class | SymbolKind::Function | SymbolKind::Variable | SymbolKind::Enum
            )
    })
}

/// Whether a file is Python, for callers that must not cross languages.
#[must_use]
pub fn is_python(file: &FileAnalysis) -> bool {
    file.language == SourceLanguage::Python
}
