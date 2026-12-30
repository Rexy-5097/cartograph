//! What the project's own configuration says an import that is not relative
//! names: a project file, a published package, or something not known (#249).
//!
//! `import { api } from '@services/github'` looks like an npm package and is
//! one only when nothing in the project says otherwise. Three kinds of file
//! can say so, and are read here, contents included:
//!
//! - `tsconfig*.json` and `jsconfig*.json`: `paths` and `baseUrl`, through
//!   `extends` and `references`;
//! - `package.json`: the workspaces a repository has, the entry points of the
//!   packages in it, and the dependencies its code declares;
//! - `pnpm-workspace.yaml`: the same workspaces, as pnpm lists them.
//!
//! A fourth, `next.config.*`, says nothing of imports. With `package.json` it
//! tells which files are a Next.js application's and which requests its
//! rewrites take (#325), so it is found and read with these.
//!
//! This is not a module resolver. It exists so that a base URL is not lost
//! because an import was mistaken for a package: a specifier it follows leads
//! to exactly one analysed file; one the project gives a reason to think its
//! own, and that leads to no such file, is [`Followed::Unknown`]; and any other
//! is a [`Followed::Package`], declared or not. No `node_modules` directory is
//! read.

use std::collections::BTreeMap;

use cartograph_parser::model::{FileAnalysis, SourceLanguage};
use serde_json::Value;

use crate::imports::ModuleIndex;
use crate::next_config::{NextConfig, is_next_config};

/// How many `extends` a configuration is followed through.
const MAX_EXTENDS: usize = 64;

/// What an import specifier names.
#[derive(Debug, Clone, Copy)]
pub enum Followed<'a> {
    /// An analysed file of the project.
    Module(&'a FileAnalysis),
    /// A package from outside the project.
    Package,
    /// The package of the repository in this directory, whose fields do not
    /// say which of its files is imported. All of its source is analysed, so
    /// what every file of it that exports a name agrees on is known.
    Source(&'a str),
    /// Not known: the project may hold it in a file that was not found.
    Unknown,
}

/// The project's module configuration, read from its files.
#[derive(Debug, Clone, Default)]
pub struct ProjectConfig {
    /// TypeScript and JavaScript project files, by path.
    projects: BTreeMap<String, ProjectFile>,
    /// What each of them maps once its `extends` are applied.
    mappings: BTreeMap<String, Mapping>,
    /// `package.json` files, by the directory holding them.
    packages: BTreeMap<String, Manifest>,
    /// `pnpm-workspace.yaml` package globs, by the directory holding the file.
    pnpm: BTreeMap<String, Vec<String>>,
    /// `next.config.*` files, by the directory holding them.
    next: BTreeMap<String, NextConfig>,
}

/// `paths`: each pattern with the targets tried for it, in order.
type Paths = Vec<(String, Vec<String>)>;

/// One `tsconfig.json`, as written.
#[derive(Debug, Clone, Default)]
struct ProjectFile {
    extends: Vec<String>,
    references: Vec<String>,
    base_url: Option<String>,
    paths: Option<Paths>,
}

/// What a project file maps once `extends` is applied.
#[derive(Debug, Clone, Default)]
struct Mapping {
    /// The directory `baseUrl` names.
    base_url: Option<String>,
    /// The `paths`, with the directory of the file that declares them.
    paths: Option<(String, Paths)>,
}

/// Applies `extends`, each project file once however many extend it, or how
/// often: a list of `n` entries eight files deep would otherwise be merged
/// `n`⁸ times.
struct Inheritance<'c> {
    config: &'c ProjectConfig,
    /// `None` while its own `extends` are being applied, which a cycle meets.
    done: BTreeMap<String, Option<Mapping>>,
    /// How many files were merged, for the work-count test.
    #[cfg(test)]
    merged: usize,
}

/// One `package.json`, as far as module resolution needs it.
#[derive(Debug, Clone, Default)]
struct Manifest {
    name: Option<String>,
    version: Option<String>,
    workspaces: Vec<String>,
    dependencies: BTreeMap<String, String>,
    exports: Option<Value>,
    entries: Vec<String>,
    /// Whether one of `entries` is what runs, not only its types.
    names_runtime: bool,
}

impl ProjectConfig {
    /// Whether a file of this name is one [`build`](Self::build) reads.
    #[must_use]
    pub fn reads(name: &str) -> bool {
        name == "package.json"
            || name == "pnpm-workspace.yaml"
            || is_project_file(name)
            || is_next_config(name)
    }

    /// Reads the configuration out of `files`: repository-relative paths, each
    /// with its contents, or `None` when it could not be read.
    #[must_use]
    pub fn build<I>(files: I) -> Self
    where
        I: IntoIterator<Item = (String, Option<String>)>,
    {
        let mut config = Self::default();
        for (path, contents) in files {
            let (dir, name) = split(&path);
            let dir = dir.to_owned();
            if name == "pnpm-workspace.yaml" {
                let globs = pnpm_packages(contents.as_deref().unwrap_or_default());
                config.pnpm.insert(dir, globs);
            } else if name == "package.json" {
                let manifest = contents
                    .as_deref()
                    .and_then(parse_json)
                    .map(|json| Manifest::read(&json))
                    .unwrap_or_default();
                config.packages.insert(dir, manifest);
            } else if is_next_config(name) {
                let next = NextConfig::read(contents.as_deref());
                config.next.insert(dir, next);
            } else if is_project_file(name) {
                let project = contents
                    .as_deref()
                    .and_then(parse_json)
                    .map(|json| ProjectFile::read(&json))
                    .unwrap_or_default();
                config.projects.insert(path, project);
            }
        }
        config.mappings = Inheritance::new(&config).apply();
        config
    }

    /// The project file an `extends` in `dir` names.
    fn extended(&self, dir: &str, specifier: &str) -> Option<String> {
        let base = if specifier.starts_with('.') {
            join(dir, specifier)?
        } else {
            // `@acme/tsconfig/base.json`, a package of this repository.
            let (name, rest) = package_name(specifier)?;
            let package = self.named(name).next()?;
            join(
                package,
                if rest.is_empty() {
                    "tsconfig.json"
                } else {
                    rest
                },
            )?
        };
        [base.clone(), format!("{base}.json")]
            .into_iter()
            .find(|path| self.projects.contains_key(path))
    }

    /// The project files that may govern a file, by the directory holding each,
    /// nearest first: a directory's `tsconfig.json` or `jsconfig.json` and the
    /// projects it references, as a Vite template splits them.
    ///
    /// TypeScript reads the nearest and what it extends, and nothing further
    /// up, so only the first level maps anything.
    fn levels<'s>(
        &'s self,
        file: &'s str,
    ) -> impl Iterator<Item = Vec<(&'s str, &'s Mapping)>> + 's {
        ancestors(file).filter_map(move |dir| {
            let primary = ["tsconfig.json", "jsconfig.json"]
                .iter()
                .filter_map(|name| join(dir, name))
                .find(|path| self.projects.contains_key(path))?;
            let mut level = vec![(dir, &self.mappings[&primary])];
            for reference in &self.projects[&primary].references {
                let Some((path, mapping)) = join(dir, reference).and_then(|path| {
                    self.mappings.get_key_value(&path).or_else(|| {
                        self.mappings
                            .get_key_value(&format!("{path}/tsconfig.json"))
                    })
                }) else {
                    continue;
                };
                let referenced = split(path).0;
                if is_under(file, referenced) {
                    level.push((referenced, mapping));
                }
            }
            Some(level)
        })
    }

    /// The directories of the packages in the repository called `name`.
    fn named<'s>(&'s self, name: &'s str) -> impl Iterator<Item = &'s str> {
        self.packages
            .iter()
            .filter(move |(_, manifest)| manifest.name.as_deref() == Some(name))
            .map(|(dir, _)| dir.as_str())
    }

    /// The range the nearest `package.json` above `file` declares `name` with,
    /// and that file's directory.
    fn declared<'s>(&'s self, file: &'s str, name: &str) -> Option<(&'s str, &'s str)> {
        ancestors(file).find_map(|dir| {
            let range = self.packages.get(dir)?.dependencies.get(name)?;
            Some((dir, range.as_str()))
        })
    }

    /// The directory of the Next.js application `file` is in.
    ///
    /// The nearest `package.json` or `next.config.*` decides: a Vite
    /// application inside a repository whose root is a Next.js one is not part
    /// of it, and an Nx application has a `next.config.js` and no
    /// `package.json`.
    pub(crate) fn next_app<'s>(&self, file: &'s str) -> Option<&'s str> {
        let dir = ancestors(file)
            .find(|dir| self.packages.contains_key(*dir) || self.next.contains_key(*dir))?;
        let depends = self
            .packages
            .get(dir)
            .is_some_and(|manifest| manifest.dependencies.contains_key("next"));
        (depends || self.next.contains_key(dir)).then_some(dir)
    }

    /// The `next.config.*` in the directory of an application.
    pub(crate) fn next_config(&self, app: &str) -> Option<&NextConfig> {
        self.next.get(app)
    }

    /// Whether `package`, a directory, is in a workspace `file` is in too.
    fn is_workspace_member(&self, file: &str, package: &str) -> bool {
        ancestors(file).any(|root| {
            let Some(relative) = relative_to(package, root) else {
                return false;
            };
            let globs = self
                .packages
                .get(root)
                .map(|manifest| manifest.workspaces.as_slice())
                .into_iter()
                .chain(self.pnpm.get(root).map(Vec::as_slice))
                .flatten();
            let mut member = false;
            for glob in globs {
                match glob.strip_prefix('!') {
                    Some(excluded) => member &= !glob_matches(excluded, relative),
                    None => member |= glob_matches(glob, relative),
                }
            }
            member
        })
    }
}

impl<'c> Inheritance<'c> {
    fn new(config: &'c ProjectConfig) -> Self {
        Self {
            config,
            done: BTreeMap::new(),
            #[cfg(test)]
            merged: 0,
        }
    }

    fn apply(mut self) -> BTreeMap<String, Mapping> {
        for path in self.config.projects.keys() {
            self.mapping(path, 0);
        }
        self.done
            .into_iter()
            .map(|(path, mapping)| (path, mapping.unwrap_or_default()))
            .collect()
    }

    /// The mapping `path` ends with after its `extends`, as TypeScript merges
    /// them: the file's own `paths` replace an inherited one whole.
    fn mapping(&mut self, path: &str, depth: usize) -> Mapping {
        if let Some(known) = self.done.get(path) {
            // One that extends itself is an error TypeScript reports.
            return known.clone().unwrap_or_default();
        }
        let config = self.config;
        let Some(project) = config.projects.get(path) else {
            return Mapping::default();
        };
        self.done.insert(path.to_owned(), None);
        #[cfg(test)]
        {
            self.merged += 1;
        }
        let dir = split(path).0;
        let mut mapping = Mapping::default();
        for extended in &project.extends {
            // A published base (`@tsconfig/node20`), or a missing file, maps
            // nothing that is known here.
            let Some(target) = config
                .extended(dir, extended)
                .filter(|_| depth < MAX_EXTENDS)
            else {
                continue;
            };
            let inherited = self.mapping(&target, depth + 1);
            mapping.base_url = inherited.base_url.or(mapping.base_url);
            mapping.paths = inherited.paths.or(mapping.paths);
        }
        if let Some(base) = &project.base_url {
            // `${configDir}` is the inheriting file's directory; it is left
            // for the caller, which knows which file that is.
            mapping.base_url = if base.starts_with("${configDir}") {
                Some(base.clone())
            } else {
                join(dir, base)
            };
        }
        if let Some(paths) = &project.paths {
            mapping.paths = Some((dir.to_owned(), paths.clone()));
        }
        self.done.insert(path.to_owned(), Some(mapping.clone()));
        mapping
    }
}

impl ProjectFile {
    fn read(json: &Value) -> Self {
        let options = &json["compilerOptions"];
        Self {
            extends: strings(&json["extends"]),
            references: json["references"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|reference| reference["path"].as_str())
                .map(ToOwned::to_owned)
                .collect(),
            base_url: options["baseUrl"].as_str().map(ToOwned::to_owned),
            paths: options["paths"].as_object().map(|paths| {
                paths
                    .iter()
                    .map(|(pattern, targets)| (pattern.clone(), strings(targets)))
                    .collect()
            }),
        }
    }
}

impl Manifest {
    fn read(json: &Value) -> Self {
        let text = |value: &Value| value.as_str().map(ToOwned::to_owned);
        let mut dependencies = BTreeMap::new();
        for field in [
            "peerDependencies",
            "optionalDependencies",
            "devDependencies",
            "dependencies",
        ] {
            for (name, range) in json[field].as_object().into_iter().flatten() {
                dependencies.insert(name.clone(), text(range).unwrap_or_default());
            }
        }
        // Yarn also writes `{ "workspaces": { "packages": […] } }`.
        let workspaces = match &json["workspaces"] {
            Value::Object(object) => object.get("packages").map(strings).unwrap_or_default(),
            other => strings(other),
        };
        Self {
            name: text(&json["name"]),
            version: text(&json["version"]),
            workspaces,
            dependencies,
            exports: json.get("exports").filter(|v| !v.is_null()).cloned(),
            entries: ["main", "module", "browser", "types", "typings", "source"]
                .iter()
                .filter_map(|field| text(&json[*field]))
                .collect(),
            names_runtime: ["main", "module", "browser", "source"]
                .iter()
                .any(|field| json[*field].is_string()),
        }
    }

    /// The files importing `subpath` of the package may run, relative to its
    /// directory: every one its fields name for any condition. `subpath` is
    /// empty for the package itself.
    fn targets(&self, subpath: &str) -> Vec<String> {
        let mut targets = Vec::new();
        if let Some(exports) = &self.exports {
            let key = if subpath.is_empty() {
                ".".to_owned()
            } else {
                format!("./{subpath}")
            };
            let by_subpath = exports
                .as_object()
                .filter(|object| object.keys().any(|k| k.starts_with('.')));
            match by_subpath {
                Some(object) => {
                    if let Some((pattern, matched)) = best_pattern(object.keys(), &key) {
                        leaves(&object[pattern], &mut targets);
                        for target in &mut targets {
                            *target = target.replace('*', matched);
                        }
                    }
                }
                None if subpath.is_empty() => leaves(exports, &mut targets),
                None => {}
            }
        } else if !subpath.is_empty() {
            targets.push(subpath.to_owned());
        }
        if subpath.is_empty() {
            targets.extend(self.entries.iter().cloned());
            // What Node.js runs when no field says.
            if self.exports.is_none() && !self.names_runtime {
                targets.push("index".to_owned());
            }
        }
        targets
    }
}

/// Where a mapping sends a specifier.
enum Mapped<'a> {
    /// Nothing in it covers the specifier.
    No,
    /// To this file.
    To(&'a FileAnalysis),
    /// It covers the specifier, and no analysed file is there.
    Missing,
}

impl<'a> ModuleIndex<'a> {
    /// What `specifier`, imported by `from`, names.
    ///
    /// Tried in the order the import is resolved in: a relative path, a Vite
    /// alias, `paths` and `baseUrl`, a package of the repository, and last a
    /// published package. A package need not be declared to be one: what keeps
    /// a specifier from being read as one is evidence that it may name the
    /// project's own code, which a declaration outweighs.
    #[must_use]
    pub fn follow_import(&self, from: &FileAnalysis, specifier: &str) -> Followed<'a> {
        if let Some(module) = self.imported_module(from, specifier) {
            return Followed::Module(module);
        }
        // `node:http`, `npm:ky@1`, `https://esm.sh/ky`: named as external.
        if specifier.contains(':') {
            return Followed::Package;
        }
        if specifier.starts_with(['.', '/']) {
            return Followed::Unknown;
        }
        let aliased = match self.mapped(from, specifier) {
            Mapped::To(module) => return Followed::Module(module),
            Mapped::Missing => true,
            Mapped::No => false,
        };
        let Some((name, subpath)) = package_name(specifier) else {
            return Followed::Unknown;
        };
        if let Some(followed) = self.repository_package(from, name, subpath) {
            return followed;
        }
        if self.config().declared(&from.path, name).is_some() || is_node_module(name) {
            Followed::Package
        } else if aliased || self.names_project_code(name) {
            Followed::Unknown
        } else {
            Followed::Package
        }
    }

    /// Whether the first segment of a package name nothing declares is a
    /// directory of the project's TypeScript or JavaScript, or a package of
    /// it: `src/api` with a `src/` directory, `@services/api` with a
    /// `services/` one.
    fn names_project_code(&self, name: &str) -> bool {
        let first = name.split('/').next().unwrap_or(name);
        let first = first.strip_prefix('@').unwrap_or(first);
        self.has_code_directory(first) || self.config().named(first).next().is_some()
    }

    /// Where the `paths` and `baseUrl` governing `from` send `specifier`.
    ///
    /// Two projects of one directory that send it to different files leave open
    /// which governs the importing file. A configuration further up maps
    /// nothing for `from`, so what it says of the specifier is only that the
    /// name is one the project uses for itself.
    fn mapped(&self, from: &FileAnalysis, specifier: &str) -> Mapped<'a> {
        let mut levels = self.config().levels(&from.path);
        let mut missing = false;
        let mut found: Option<&'a FileAnalysis> = None;
        for (dir, mapping) in levels.next().unwrap_or_default() {
            match self.map_through(dir, mapping, specifier) {
                Mapped::To(module) => match found {
                    Some(other) if other.path != module.path => return Mapped::Missing,
                    _ => found = Some(module),
                },
                Mapped::Missing => missing = true,
                Mapped::No => {}
            }
        }
        if let Some(module) = found {
            return Mapped::To(module);
        }
        missing |= levels
            .flatten()
            .any(|(dir, mapping)| !matches!(self.map_through(dir, mapping, specifier), Mapped::No));
        if missing { Mapped::Missing } else { Mapped::No }
    }

    fn map_through(&self, config_dir: &str, mapping: &Mapping, specifier: &str) -> Mapped<'a> {
        // `${configDir}/src` is relative to the file that inherits it.
        let from_config = |path: &str| {
            path.strip_prefix("${configDir}")
                .map(|rest| join(config_dir, rest.trim_start_matches('/')))
        };
        let base_url = mapping
            .base_url
            .as_deref()
            .and_then(|base| from_config(base).unwrap_or_else(|| Some(base.to_owned())));
        let mut result = Mapped::No;
        if let Some((declared_in, paths)) = &mapping.paths {
            let relative_to = base_url.as_deref().unwrap_or(declared_in);
            let best = best_pattern(paths.iter().map(|(pattern, _)| pattern), specifier);
            if let Some((pattern, matched)) = best {
                let targets = paths
                    .iter()
                    .find(|(p, _)| p == pattern)
                    .map_or(&[][..], |(_, targets)| targets);
                for target in targets {
                    // A mapping into `node_modules`, or the catch-all
                    // `"*": ["types/*"]`, says nothing about this name.
                    if pattern == "*" || target.split('/').any(|part| part == "node_modules") {
                        continue;
                    }
                    result = Mapped::Missing;
                }
                for target in targets {
                    let target = target.replacen('*', matched, 1);
                    let path = from_config(&target).unwrap_or_else(|| join(relative_to, &target));
                    let Some(path) = path else { continue };
                    if let Some(module) = self.source_at(&path) {
                        return Mapped::To(module);
                    }
                    // The mapped file exists and is JavaScript, which is not
                    // analysed; a later target is not what runs.
                    if self.is_javascript_module(&path) {
                        return Mapped::Missing;
                    }
                }
            }
        }
        base_url
            .and_then(|base| join(&base, specifier))
            .and_then(|path| self.source_at(&path))
            .map_or(result, Mapped::To)
    }

    /// What importing `name`, a package whose `package.json` is in the
    /// repository, reaches. `None` when no package of the repository is meant.
    ///
    /// The package is the one in the repository when a workspace links it or
    /// the dependency is a path to it. A dependency of the same name on a
    /// version the repository does not hold is a published copy, whose source
    /// is not what is here.
    fn repository_package(
        &self,
        from: &FileAnalysis,
        name: &str,
        subpath: &str,
    ) -> Option<Followed<'a>> {
        let config = self.config();
        let declared = config.declared(&from.path, name);
        let by_path = declared.and_then(|(dir, range)| {
            ["file:", "link:", "portal:"]
                .iter()
                .find_map(|scheme| range.strip_prefix(scheme))
                .map(|path| join(dir, path))
        });
        if let Some(path) = by_path {
            let package = path.filter(|dir| config.packages.contains_key(dir));
            return Some(match package {
                Some(dir) => self.package_module(&dir, subpath),
                None => Followed::Unknown,
            });
        }
        let mut named = config.named(name);
        let (package, other) = (named.next(), named.next());
        let Some(package) = package else {
            return declared
                .filter(|(_, range)| range.starts_with("workspace:"))
                .map(|_| Followed::Unknown);
        };
        // Importing itself by name, or linked by a workspace.
        let linked = is_under(&from.path, package)
            || (config.is_workspace_member(&from.path, package)
                && declared.is_none_or(|(_, range)| {
                    links_version(range, config.packages[package].version.as_deref())
                }));
        if other.is_none() && linked {
            return Some(self.package_module(package, subpath));
        }
        let holds_none = std::iter::once(package)
            .chain(other)
            .chain(named)
            .all(|dir| !self.may_hold_axios(dir));
        if holds_none {
            return Some(Followed::Package);
        }
        // No workspace says that it is linked, and nothing says that another
        // version is meant.
        let may_link = other.is_none()
            && !config.packages[package].targets(subpath).is_empty()
            && declared.is_none_or(|(_, range)| {
                links_version(range, config.packages[package].version.as_deref())
            });
        Some(
            may_link
                .then_some(package)
                .and_then(|dir| self.analysed_source(dir, subpath))
                .unwrap_or(Followed::Unknown),
        )
    }

    /// The analysed file that importing `subpath` of the package in `dir`
    /// runs, when the package's own fields name exactly one.
    ///
    /// A built entry (`dist/index.js`) is not in the repository, so a package
    /// that names its source nowhere is not followed, and neither is one whose
    /// build is not of the file named: `types` may name a file of types alone.
    /// It is still known to hold no axios instance when none of its files
    /// imports axios.
    fn package_module(&self, dir: &str, subpath: &str) -> Followed<'a> {
        let mut found: Option<&'a FileAnalysis> = None;
        let mut settled = true;
        let mut absent = Vec::new();
        for target in self.config().packages[dir].targets(subpath) {
            // A declaration file, or a style sheet, is not what runs.
            if !may_run(&target) {
                continue;
            }
            let Some(path) = join(dir, &target) else {
                settled = false;
                continue;
            };
            match self.source_at(&path) {
                Some(module) if found.is_none_or(|f| f.path == module.path) => {
                    found = Some(module);
                }
                Some(_) => settled = false,
                None if self.is_javascript_module(&path) && !is_build(&target) => settled = false,
                None => absent.push(target),
            }
        }
        match found {
            Some(module)
                if settled
                    && absent
                        .iter()
                        .all(|built| self.is_built_from(dir, built, &module.path)) =>
            {
                Followed::Module(module)
            }
            _ if !self.may_hold_axios(dir) => Followed::Package,
            // Only a build is named, or nothing is.
            None if settled && !absent.is_empty() => self
                .analysed_source(dir, subpath)
                .unwrap_or(Followed::Unknown),
            _ => Followed::Unknown,
        }
    }

    /// The package in `dir` as its whole source, when all of that is analysed:
    /// it holds TypeScript, and no JavaScript but its build's and its tools'
    /// configuration. A `subpath` is one its `exports` name, or one of its
    /// build.
    fn analysed_source(&self, dir: &str, subpath: &str) -> Option<Followed<'a>> {
        let exports = &self.config().packages[dir].exports;
        if !subpath.is_empty() && exports.is_none() && !is_build(subpath) {
            return None;
        }
        let not_analysed = self.javascript_files().any(|path| {
            relative_to(path, dir).is_some_and(|path| !is_build(path) && !is_tool_config(path))
        });
        if not_analysed {
            return None;
        }
        let file = self.package_files(dir).next()?;
        Some(Followed::Source(&file.path[..dir.len()]))
    }

    /// The analysed TypeScript of the package in `dir`, declarations left out.
    pub(crate) fn package_files(&self, dir: &str) -> impl Iterator<Item = &'a FileAnalysis> {
        self.files().filter(move |file| {
            file.language != SourceLanguage::Python
                && is_under(&file.path, dir)
                && !is_declaration(&file.path)
        })
    }

    /// Whether `built`, an entry of the package in `dir` that is not in the
    /// repository, is the build of `source`: the same path below its first
    /// directory (`dist/index.js`, `src/index.ts`), which no other file of the
    /// package has.
    fn is_built_from(&self, dir: &str, built: &str, source: &str) -> bool {
        let built = below_first_directory(built);
        let mut sources = self
            .files()
            .map(|file| file.path.as_str())
            .chain(self.javascript_files())
            .filter(|path| {
                relative_to(path, dir)
                    .is_some_and(|path| !is_build(path) && below_first_directory(path) == built)
            });
        sources.next() == Some(source) && sources.next().is_none()
    }

    /// Whether the package in `dir` may export an axios instance: one of its
    /// files imports the library or another package of the repository, or it
    /// holds JavaScript, or nothing of it was analysed.
    fn may_hold_axios(&self, dir: &str) -> bool {
        let mut analysed = false;
        for file in self.files().filter(|file| is_under(&file.path, dir)) {
            if file.language == SourceLanguage::Python {
                continue;
            }
            analysed = true;
            let imports_one = file.imports.iter().filter(|i| !i.type_only).any(|import| {
                import.specifier == crate::axios::LIBRARY
                    || package_name(&import.specifier).is_some_and(|(name, _)| {
                        self.config().named(name).any(|other| other != dir)
                    })
            });
            if imports_one {
                return true;
            }
        }
        !analysed || self.javascript_files().any(|path| is_under(path, dir))
    }

    /// The analysed source at a repository-relative path, with extension and
    /// index resolution. A declaration file is not one: it says what a value's
    /// type is, not what made it.
    fn source_at(&self, path: &str) -> Option<&'a FileAnalysis> {
        if path.is_empty() || path.starts_with('.') {
            return None;
        }
        let found = self.resolve_relative_module(path, "")?;
        if is_declaration(&found) {
            None
        } else {
            self.file(&found)
        }
    }

    /// Whether `path` names a JavaScript file of the project, with extension
    /// and index resolution.
    fn is_javascript_module(&self, path: &str) -> bool {
        self.has_javascript(path)
            || ["js", "jsx", "mjs", "cjs"].iter().any(|extension| {
                self.has_javascript(&format!("{path}.{extension}"))
                    || self.has_javascript(&format!("{path}/index.{extension}"))
            })
    }
}

/// `tsconfig.json`, `tsconfig.app.json`, `jsconfig.json`.
fn is_project_file(name: &str) -> bool {
    ["tsconfig", "jsconfig"].iter().any(|stem| {
        name.strip_prefix(stem)
            .and_then(|rest| rest.strip_suffix(".json"))
            .is_some_and(|middle| middle.is_empty() || middle.starts_with(['.', '-']))
    })
}

/// Whether a path is of a file that only declares types.
fn is_declaration(path: &str) -> bool {
    [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| path.ends_with(suffix))
}

/// Whether a path within a package is in a directory builds are written to.
fn is_build(path: &str) -> bool {
    let first = path.trim_start_matches("./").split('/').next();
    matches!(first, Some("dist" | "build" | "out")) && path.contains('/')
}

/// Whether a path within a package is a tool's configuration, which no import
/// of the package reaches: `vite.config.js`, `.eslintrc.js`.
fn is_tool_config(path: &str) -> bool {
    !path.contains('/') && (path.starts_with('.') || path.contains(".config."))
}

/// Whether an entry of a package names code: not a declaration file, a style
/// sheet or data.
fn may_run(target: &str) -> bool {
    let name = split(target).1;
    let mut parts = name.rsplit('.');
    let extension = parts.next().unwrap_or_default();
    if parts.next().is_none() {
        // No extension: one is tried.
        return true;
    }
    !is_declaration(name)
        && !matches!(
            extension,
            "json" | "css" | "scss" | "less" | "node" | "wasm"
        )
}

/// A path within a package without its first directory, the module format a
/// build adds to it, and the extension: `index` for `src/index.ts`,
/// `dist/cjs/index.js` and `./dist/index.esm.js`.
fn below_first_directory(path: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "." | "cjs" | "esm" | "es" | "umd"))
        .collect();
    let Some(name) = parts.pop() else {
        return parts;
    };
    if !parts.is_empty() {
        parts.remove(0);
    }
    parts.push(name.split('.').next().unwrap_or(name));
    parts
}

/// The modules Node.js itself provides whose members read as HTTP verbs.
fn is_node_module(name: &str) -> bool {
    matches!(name, "http" | "https" | "http2")
}

/// Whether a workspace of a package at `version` satisfies `range`, so that
/// the package manager links it rather than fetching a published copy.
///
/// Reads the ranges written in practice: `workspace:…`, `*`, an exact
/// version, `^` and `~`. Any other is not decided.
fn links_version(range: &str, version: Option<&str>) -> bool {
    if let Some(range) = range.strip_prefix("workspace:") {
        // `workspace:other@*` names another package.
        return !range.contains('@');
    }
    if matches!(range, "" | "*") {
        return true;
    }
    let numbers = |text: &str| -> Option<[u64; 3]> {
        let mut parts = text.split('.').map(|part| part.parse::<u64>().ok());
        let version = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(version)
    };
    let Some(version) = version else {
        return false;
    };
    let (caret, tilde) = (range.strip_prefix('^'), range.strip_prefix('~'));
    if caret.is_none() && tilde.is_none() {
        return range == version;
    }
    let (Some(least), Some(held)) = (caret.or(tilde).and_then(numbers), numbers(version)) else {
        return false;
    };
    // `^` keeps the first number that is not zero, `~` the first two.
    let kept = if tilde.is_some() {
        2
    } else {
        least.iter().position(|n| *n != 0).map_or(3, |at| at + 1)
    };
    held >= least && held[..kept] == least[..kept]
}

/// The package a specifier names and the path within it: `@acme/api/http` is
/// `@acme/api` and `http`. `None` when it is not spelled like a package:
/// `@/api`, `~/api`, `#api` and `$lib/api` are aliases by convention.
fn package_name(specifier: &str) -> Option<(&str, &str)> {
    let starts = |part: &str| part.starts_with(|c: char| c.is_ascii_alphanumeric());
    let slashes: Vec<usize> = specifier.match_indices('/').map(|(at, _)| at).collect();
    let end = if let Some(scoped) = specifier.strip_prefix('@') {
        let slash = *slashes.first()?;
        if !starts(scoped) || !starts(&specifier[slash + 1..]) {
            return None;
        }
        slashes.get(1).copied()
    } else {
        if !starts(specifier) {
            return None;
        }
        slashes.first().copied()
    };
    Some(end.map_or((specifier, ""), |at| {
        (&specifier[..at], specifier[at + 1..].trim_end_matches('/'))
    }))
}

/// The pattern that covers `specifier` and what its `*` stands for, chosen as
/// TypeScript and Node.js do: an exact one, else the longest prefix.
fn best_pattern<'p, 's>(
    patterns: impl Iterator<Item = &'p String>,
    specifier: &'s str,
) -> Option<(&'p str, &'s str)> {
    let mut best: Option<(&'p str, &'s str, usize)> = None;
    for pattern in patterns {
        let Some((prefix, suffix)) = pattern.split_once('*') else {
            if pattern == specifier {
                return Some((pattern, ""));
            }
            continue;
        };
        let matched = specifier
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix));
        if let Some(matched) = matched {
            if best.is_none_or(|(_, _, length)| prefix.len() > length) {
                best = Some((pattern, matched, prefix.len()));
            }
        }
    }
    best.map(|(pattern, matched, _)| (pattern, matched))
}

/// Every file an `exports` value names, under whatever condition.
fn leaves(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(path) => out.push(path.clone()),
        Value::Array(options) => options.iter().for_each(|option| leaves(option, out)),
        Value::Object(conditions) => conditions.values().for_each(|c| leaves(c, out)),
        _ => {}
    }
}

/// A string, or the strings of an array.
fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// The `packages` list of a `pnpm-workspace.yaml`: block items, or one inline
/// list. Nothing else of the file is read.
fn pnpm_packages(text: &str) -> Vec<String> {
    let item = |text: &str| {
        let text = text.split(" #").next().unwrap_or_default().trim();
        text.trim_matches(['\'', '"']).to_owned()
    };
    let mut globs = Vec::new();
    let mut listing = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("packages:") {
            listing = true;
            let inline = rest.trim().strip_prefix('[');
            if let Some(inline) = inline.and_then(|list| list.split(']').next()) {
                globs.extend(inline.split(',').map(item));
            }
        } else if let Some(entry) = trimmed.strip_prefix('-').filter(|_| listing) {
            globs.push(item(entry));
        } else if !line.starts_with(char::is_whitespace) {
            listing = false;
        }
    }
    globs.retain(|glob| !glob.is_empty());
    globs
}

/// Whether a workspace glob covers a directory: `*` is one path segment or
/// part of one, `**` any number of them.
fn glob_matches(glob: &str, path: &str) -> bool {
    fn segment(glob: &str, name: &str) -> bool {
        let Some((prefix, rest)) = glob.split_once('*') else {
            return glob == name;
        };
        let Some(name) = name.strip_prefix(prefix) else {
            return false;
        };
        name.char_indices()
            .map(|(at, _)| at)
            .chain([name.len()])
            .any(|at| segment(rest, &name[at..]))
    }
    fn segments(glob: &[&str], path: &[&str]) -> bool {
        match (glob.split_first(), path.split_first()) {
            (None, None) => true,
            (Some((&"**", rest)), _) => {
                segments(rest, path) || path.split_first().is_some_and(|(_, p)| segments(glob, p))
            }
            (Some((g, glob)), Some((p, path))) => segment(g, p) && segments(glob, path),
            _ => false,
        }
    }
    let split = |text: &str| -> Vec<String> {
        text.split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(ToOwned::to_owned)
            .collect()
    };
    let (glob, path) = (split(glob), split(path));
    segments(
        &glob.iter().map(String::as_str).collect::<Vec<_>>(),
        &path.iter().map(String::as_str).collect::<Vec<_>>(),
    )
}

/// Parses JSON as TypeScript reads its configuration: comments and trailing
/// commas are allowed.
fn parse_json(text: &str) -> Option<Value> {
    let text = text.trim_start_matches('\u{feff}');
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                plain.push(c);
                while let Some(inner) = chars.next() {
                    plain.push(inner);
                    match inner {
                        '\\' => plain.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                while chars.next_if(|next| *next != '\n').is_some() {}
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            ']' | '}' => {
                let kept = plain.trim_end().len();
                if plain[..kept].ends_with(',') {
                    plain.truncate(kept - 1);
                }
                plain.push(c);
            }
            _ => plain.push(c),
        }
    }
    serde_json::from_str(&plain).ok()
}

/// A path's directory (`""` for the repository root) and file name.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Joins a relative path to a directory; `None` when it leaves the repository
/// or is absolute.
fn join(dir: &str, relative: &str) -> Option<String> {
    if relative.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// The directories above a file, nearest first, the root (`""`) last.
fn ancestors(file: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(split(file).0);
    std::iter::from_fn(move || {
        let dir = next?;
        next = (!dir.is_empty()).then(|| split(dir).0);
        Some(dir)
    })
}

/// `path` relative to `dir`, when it is below it.
pub(crate) fn relative_to<'p>(path: &'p str, dir: &str) -> Option<&'p str> {
    if dir.is_empty() {
        return Some(path);
    }
    path.strip_prefix(dir)?.strip_prefix('/')
}

pub(crate) fn is_under(path: &str, dir: &str) -> bool {
    relative_to(path, dir).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The work `extends` takes is the number of project files, not of the ways
    /// through them: eight levels of a file that lists itself eight times were
    /// 8⁸ merges, and took seconds.
    #[test]
    fn each_extended_configuration_is_merged_once() {
        let extends = |target: &str| {
            let entries = vec![format!("\"{target}\""); 50].join(",");
            Some(format!("{{ \"extends\": [{entries}] }}"))
        };
        let mut files = vec![("tsconfig.json".to_owned(), extends("./tsconfig.json"))];
        for level in 0..20 {
            files.push((
                format!("tsconfig.{level}.json"),
                extends(&format!("./tsconfig.{}.json", level + 1)),
            ));
        }
        files.push((
            "tsconfig.20.json".to_owned(),
            Some(r#"{ "compilerOptions": { "paths": { "@/*": ["./src/*"] } } }"#.to_owned()),
        ));
        let config = ProjectConfig::build(files);
        assert!(config.mappings["tsconfig.0.json"].paths.is_some());
        assert!(config.mappings["tsconfig.json"].paths.is_none());
        let mut inheritance = Inheritance::new(&config);
        for path in config.projects.keys() {
            inheritance.mapping(path, 0);
        }
        assert_eq!(inheritance.merged, 22);
    }

    #[test]
    fn a_build_is_matched_to_its_source_by_the_path_within_the_package() {
        let same = |a, b| below_first_directory(a) == below_first_directory(b);
        assert!(same("dist/index.js", "src/index.ts"));
        assert!(same("./dist/cjs/index.cjs", "src/index.ts"));
        assert!(same("./dist/index.esm.js", "index.ts"));
        assert!(same("lib/http/client.js", "src/http/client.ts"));
        assert!(!same("dist/index.js", "src/types.ts"));
        assert!(!same("dist/node/index.js", "src/index.ts"));
        for (target, runs) in [
            ("dist/index", true),
            ("dist/index.mjs", true),
            ("src/index.ts", true),
            ("dist/index.d.ts", false),
            ("dist/style.css", false),
        ] {
            assert_eq!(may_run(target), runs, "{target}");
        }
    }

    #[test]
    fn json_with_comments_and_trailing_commas_is_read() {
        let json = parse_json(
            "\u{feff}{ // line\n \"a\": \"x // not, a comment ,}\", /* block, */ \"b\": [1, 2, /* c */ ],\n}",
        )
        .expect("parses");
        assert_eq!(json["a"], "x // not, a comment ,}");
        assert_eq!(json["b"].as_array().map(Vec::len), Some(2));
        assert!(parse_json("{ \"a\": ").is_none());
    }

    #[test]
    fn only_a_name_npm_accepts_is_a_package() {
        assert_eq!(package_name("ky"), Some(("ky", "")));
        assert_eq!(package_name("ky/umd"), Some(("ky", "umd")));
        assert_eq!(package_name("@acme/api"), Some(("@acme/api", "")));
        assert_eq!(
            package_name("@acme/api/http/v2"),
            Some(("@acme/api", "http/v2"))
        );
        for alias in [
            "@/api", "~/api", "#api", "$lib/api", "/api", "./api", "@api", "@@/api",
        ] {
            assert_eq!(package_name(alias), None, "{alias}");
        }
    }

    #[test]
    fn a_range_links_the_workspace_only_when_its_version_satisfies_it() {
        for (range, version, links) in [
            ("workspace:*", None, true),
            ("workspace:^1.0.0", Some("2.0.0"), true),
            ("workspace:other@*", Some("1.0.0"), false),
            ("*", None, true),
            ("1.2.3", Some("1.2.3"), true),
            ("1.2.3", Some("1.2.4"), false),
            ("^1.2.3", Some("1.9.0"), true),
            ("^1.2.3", Some("2.0.0"), false),
            ("^0.2.3", Some("0.3.0"), false),
            ("^0.0.0", Some("0.0.0"), true),
            ("~1.2.3", Some("1.2.9"), true),
            ("~1.2.3", Some("1.3.0"), false),
            ("^1.0.0", None, false),
            ("catalog:", Some("1.0.0"), false),
        ] {
            assert_eq!(links_version(range, version), links, "{range} {version:?}");
        }
    }

    #[test]
    fn workspace_globs_match_whole_segments() {
        for (glob, path, matches) in [
            ("packages/*", "packages/api", true),
            ("./packages/*/", "packages/api", true),
            ("packages/*", "packages/api/nested", false),
            ("packages/**", "packages/api/nested", true),
            ("packages/api-*", "packages/api-client", true),
            ("packages/api-*", "packages/web", false),
            ("apps/web", "apps/web", true),
            ("*", "packages/api", false),
        ] {
            assert_eq!(glob_matches(glob, path), matches, "{glob} {path}");
        }
    }

    #[test]
    fn the_pnpm_packages_list_is_read_and_nothing_else() {
        let text = "# all\npackages:\n  - 'packages/*' # libs\n  - \"apps/*\"\n\n  - '!apps/old'\ncatalog:\n  - nope\n";
        assert_eq!(
            pnpm_packages(text),
            ["packages/*", "apps/*", "!apps/old"].map(str::to_owned)
        );
        assert_eq!(
            pnpm_packages("packages: ['a/*', b]\n"),
            ["a/*", "b"].map(str::to_owned)
        );
    }
}
