//! Finding the source files a command should analyse.
//!
//! Shared by every command so they cannot disagree about which files belong to
//! a project — a divergence there would make two commands silently report on
//! different corpora.
//!
//! # Path handling
//!
//! A path may be `.`, relative, or absolute; all three resolve to the same
//! analysis. What comes *out* is always repository-relative with forward
//! slashes, because a graph is a set of facts about a repository and the
//! absolute location of that repository is a fact about this machine
//! (PART 12).
//!
//! Symbolic links are not followed, for either files or directories. A
//! repository that links to a tree elsewhere on the disk would otherwise pull
//! source from outside the path the user named, and paths outside the analysis
//! root cannot be expressed repository-relative anyway.
//!
//! # What is skipped
//!
//! Hidden directories, dependency and interpreter trees and AWS CDK's cloud
//! assembly are never the project's own source, and are skipped silently. A
//! directory named `migrations` is skipped too, whatever it holds, and is
//! named in the summary when it may hold source: in Django and Alembic it is
//! generated, but a front end can have a page of that name (#343). A directory
//! named like build output
//! (`build`, `dist`, `coverage`, `target`) is read only when [`SKIP_RULE`]
//! says so. Every one skipped is reported, because the name alone is not
//! proof (issue #123), and so is every one read, because what a directory
//! holds is not proof either: a stale copy of the project's source in
//! `build/` meets the rule.
//!
//! A directory below the analysis root that cannot be listed — a database
//! volume a container created as another user, mode `0700` — is skipped
//! with a warning, and the walk goes on (#198): one directory nobody asked
//! about must not stop the analysis of everything else. Only the path the
//! user named fails when it cannot be listed, because then there is nothing
//! to analyse.
//!
//! A file or directory whose name is not valid UTF-8 has no
//! repository-relative path to report facts under, so it is not analysed.
//! When it is, or may hold, source the walk would have read, it is reported
//! as an unlistable directory is (#271).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use cartograph_parser::model::SourceLanguage;
use cartograph_resolver::ProjectConfig;

use crate::error::{CliError, ErrorCode};
use crate::unread::Unread;
use crate::unsupported::{self, UnsupportedFiles};

/// Directories never worth descending into, whatever they hold.
const ALWAYS_SKIPPED: [&str; 8] = [
    "node_modules",
    ".git",
    // Python equivalents: vendored or generated trees whose contents are not
    // the project's own source.
    "__pycache__",
    "site-packages",
    "venv",
    ".venv",
    "migrations",
    // AWS CDK's cloud assembly. `cdk synth` copies each Lambda function's
    // code into `cdk.out/asset.<hash>/`; read, the copy makes every route and
    // model it duplicates ambiguous.
    "cdk.out",
];

/// The one name in [`ALWAYS_SKIPPED`] that a project also gives to source of
/// its own.
const MIGRATIONS: &str = "migrations";

/// The names build tools give their output.
///
/// A name is not proof. `InvenTree`'s manufacturing app is a Django package
/// called `build`, and its frontend has `pages/build/`; Sentry has a
/// `sentry.build` package. Skipping these by name alone dropped them without a
/// word (issue #123). So a directory with one of these names is skipped only
/// when [`holds_source`] says it does not hold the project's own source.
const OUTPUT_NAMES: [&str; 4] = ["build", "dist", "coverage", "target"];

/// The name of the project-boundary rule [`PROJECT_MANIFESTS`] implements.
///
/// Carried with every manifest inventory so a later change to the marker set
/// is a new rule (`manifest-path/2`), never a silent edit to this one.
pub const MANIFEST_RULE: &str = "manifest-path/1";

/// The file names that mark a project folder under [`MANIFEST_RULE`].
///
/// Matched exactly and case-sensitively against a file's name, which is how
/// npm and PEP 518 name them. `setup.py`, `setup.cfg` and `manage.py` are
/// deliberately absent: on the measured corpora they marked modules that were
/// not projects (Task 13.1 §1.1).
///
/// A manifest is a *fact about the tree*, not a claim about what the folder
/// is. Nothing here says the folder is built, run or deployed on its own, and
/// a manifest's contents never decide it — so a template `package.json` still
/// counts. That is an accepted limitation of v1, not an oversight.
pub const PROJECT_MANIFESTS: [&str; 2] = ["package.json", "pyproject.toml"];

/// The project-boundary manifests discovery found, by path only.
///
/// Both lists are repository-relative with forward slashes, sorted, and
/// subject to exactly the same exclusions as source files: nothing inside a
/// skipped or `.`-prefixed directory, and no symbolic link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestInventory {
    /// Manifests in the analysed folder itself.
    ///
    /// Kept apart because the analysed folder is the repository, never a
    /// project inside it: a workspace-root `package.json` describes the whole
    /// tree, not one part of it.
    pub root_manifests: Vec<String>,
    /// Manifests below the analysed folder. Two manifests in one folder are
    /// two entries, and a manifest beneath another manifest's folder is kept
    /// on its own: nesting is left for the reader of this list to work out.
    pub project_manifests: Vec<String>,
}

impl ManifestInventory {
    /// The rule these manifests were found under.
    #[must_use]
    pub const fn rule(&self) -> &'static str {
        MANIFEST_RULE
    }
}

/// What a path holds for analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    /// The analysis root.
    pub root: PathBuf,
    /// Repository-relative candidate files, sorted, with forward slashes.
    pub files: Vec<String>,
    /// Repository-relative directories named like build output that
    /// [`SKIP_RULE`] skipped, sorted. Reported so a summary never implies the
    /// whole tree was read.
    pub skipped: Vec<String>,
    /// Repository-relative directories named `migrations` that hold or may
    /// hold a source file, sorted. Never read, and named in text so that
    /// nobody looks for what is in them (#343).
    pub migrations: Vec<String>,
    /// Repository-relative directories named like build output that
    /// [`SKIP_RULE`] read because they hold source, sorted. Reported too: the
    /// rule reads what a directory holds, not how it was made, so a stale
    /// copy of the project's source in `build/` is read, and this list is
    /// where it shows.
    pub read_build_named: Vec<String>,
    /// Project-boundary manifests ([`MANIFEST_RULE`]), by path, found by the
    /// same walk that found the files. Empty when a single file was named,
    /// because a file has no project structure beneath it.
    pub manifests: ManifestInventory,
    /// Repository-relative directories below the root that could not be
    /// listed, sorted. Nothing in them was analysed. [`discover`] logs a
    /// warning naming each, so a run never reads as covering the whole tree
    /// without saying otherwise (#198). A build-named directory that cannot
    /// be listed is not here: [`SKIP_RULE`] skips it, and it is in `skipped`.
    pub unlistable: Vec<String>,
    /// Repository-relative paths of the source files, and of the directories
    /// that hold or may hold one, whose own name is not valid UTF-8, sorted,
    /// with U+FFFD in place of what is not. Nothing in them was analysed, and
    /// [`discover`] warns of each. One the walk would have passed over
    /// anyway, such as an image or a hidden directory, is not here. Two names
    /// can read the same once written this way; each has its own entry.
    pub non_utf8: Vec<String>,
    /// Repository-relative JavaScript files (`.js`, `.jsx`, `.mjs`, `.cjs`)
    /// the walk passed, sorted. Never analysed. Kept so that an import of
    /// `./config.js` is followed to `config.ts` only when no `config.js`
    /// exists to be the file it runs (#221), and because a `route.js` serves
    /// a path of a Next.js application (#325).
    pub javascript: Vec<String>,
    /// Repository-relative files that configure how the project's imports
    /// resolve, or a Next.js application ([`ProjectConfig::reads`]), sorted.
    /// The walk records them by path; the pipeline reads them to tell a project
    /// import from a package (#249) and which paths the application serves
    /// (#325). A `next.config.ts` is in `files` too.
    pub module_config: Vec<String>,
    /// Repository-relative files in a language Cartograph does not read
    /// ([`unsupported::is_candidate`]), sorted. Never opened.
    /// [`UnsupportedFiles::count`] counts them, so that a result over a
    /// front end in JavaScript or Vue says it was passed over (#303).
    pub unsupported: Vec<String>,
}

impl Sources {
    /// Puts every list in byte order, whatever order the file system listed
    /// them in, so the same tree gives the same output on every machine.
    fn sort(&mut self) {
        self.files.sort();
        self.skipped.sort();
        self.migrations.sort();
        self.read_build_named.sort();
        self.unlistable.sort();
        self.non_utf8.sort();
        self.javascript.sort();
        self.module_config.sort();
        self.unsupported.sort();
        // The walk collects every manifest in one list; the analysed folder's
        // own are the repository's, never a project inside it.
        let (mut root, mut nested): (Vec<String>, Vec<String>) =
            std::mem::take(&mut self.manifests.project_manifests)
                .into_iter()
                .chain(std::mem::take(&mut self.manifests.root_manifests))
                .partition(|manifest| !manifest.contains('/'));
        root.sort();
        nested.sort();
        self.manifests = ManifestInventory {
            root_manifests: root,
            project_manifests: nested,
        };
    }
}

/// Why discovery does not descend into a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Hidden, a dependency or interpreter tree, or AWS CDK's cloud assembly:
    /// never the project's own source, so not reported.
    Always,
    /// Named [`MIGRATIONS`]. Reported when it may hold source.
    Migrations,
    /// Named like build output and not read under [`SKIP_RULE`]. Reported,
    /// because the name alone is not proof.
    BuildOutput,
}

/// Whether discovery skips the directory `dir`, whose name is `name`.
///
/// Public because it is a rule: a walker that mirrors discovery, such as the
/// incremental engine's tests copying a repository's sources, must skip
/// exactly what discovery skips.
#[must_use]
pub fn skip(dir: &Path, name: &str) -> Option<Skip> {
    if name == MIGRATIONS {
        Some(Skip::Migrations)
    } else if name.starts_with('.') || ALWAYS_SKIPPED.contains(&name) {
        Some(Skip::Always)
    } else if OUTPUT_NAMES.contains(&name) && !holds_source(dir) {
        Some(Skip::BuildOutput)
    } else {
        None
    }
}

/// The rule for a directory named like build output, in the words every
/// report uses: the summary, `diff`, the no-sources hint, the JSON schema and
/// the terminal interface. It states the test, not a conclusion about what
/// the directory holds, so it stays true for a directory whose source sits
/// only in subdirectories and for one that could not be listed at all.
pub const SKIP_RULE: &str = "such a directory is read only when __init__.py, or a TypeScript \
     file that is not a declaration and has no compiled JavaScript of the same name beside \
     it, sits directly inside it, and no pip *.dist-info directory does";

/// The file names [`SKIP_RULE`] states, which a writer of Markdown must keep
/// out of the prose: `__init__.py` would render as bold "init.py".
const RULE_NAMES: [&str; 2] = ["__init__.py", "*.dist-info"];

/// Whether `dir` holds the project's own source directly, by [`SKIP_RULE`].
///
/// Only `dir` itself is read, not what is below it: setuptools copies a whole
/// package, `__init__.py` included, into `build/lib/`, and tsc mirrors `src/`
/// into `dist/`.
///
/// - **Python**: `__init__.py`, which makes `dir` a regular package, as
///   `InvenTree`'s `build` app and `sentry.build` are. A loose `.py` file is
///   not enough: mypyc's `build/setup.py`, protoc's `*_pb2.py` and a staged
///   handler are loose files in output.
/// - **TypeScript**: a `.ts`, `.tsx`, `.mts` or `.cts` file that is not a
///   declaration and has no compiled JavaScript twin of the same name beside
///   it (`index.ts` with `index.js`).
/// - **Not when pip installed into it**: a `*.dist-info` directory directly in
///   `dir` is the record `pip install -t` leaves beside each package it
///   installs, and a project's own package never holds one. A function staged
///   for deployment (`cp -r src/* build/`, then `pip install -r
///   requirements.txt -t build/`) carries `src`'s `__init__.py` into `build/`;
///   reading it would read a duplicate of every module and model, which makes
///   each of them ambiguous and erases the edges into the real ones. An
///   `.egg-info` does not count: setuptools writes one beside a project's own
///   `setup.py`.
fn holds_source(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if kind.is_dir() && is_install_record(&name) {
            return false;
        }
        if kind.is_file() {
            files.push(name);
        }
    }
    files.iter().any(|name| name == "__init__.py")
        || files
            .iter()
            .any(|name| is_typescript_source(name) && !has_javascript_twin(name, &files))
}

/// The record pip leaves beside each package it installs,
/// `fastapi-0.110.0.dist-info`. Case-insensitive, for a case-insensitive file
/// system.
fn is_install_record(name: &str) -> bool {
    name.len() > ".dist-info".len() && name.to_ascii_lowercase().ends_with(".dist-info")
}

/// A TypeScript file discovery reads that is not a declaration.
fn is_typescript_source(name: &str) -> bool {
    matches!(
        SourceLanguage::from_path(name),
        Some(SourceLanguage::TypeScript | SourceLanguage::Tsx)
    ) && !is_declaration(name)
}

/// Whether compiled JavaScript of the same name sits beside `name` in
/// `files`: `index.ts` beside `index.js`, `app.mts` beside `app.mjs`.
fn has_javascript_twin(name: &str, files: &[String]) -> bool {
    let Some((stem, _)) = name.rsplit_once('.') else {
        return false;
    };
    files.iter().any(|other| {
        other
            .rsplit_once('.')
            .is_some_and(|(other_stem, extension)| {
                other_stem.eq_ignore_ascii_case(stem)
                    && ["js", "mjs", "cjs", "jsx"]
                        .iter()
                        .any(|js| extension.eq_ignore_ascii_case(js))
            })
    })
}

/// A JavaScript file, by the extensions a `TypeScript` import can name in
/// place of its source: `.js`, `.jsx`, `.mjs`, `.cjs`. Case-sensitive, as
/// that mapping is.
fn is_javascript(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && matches!(extension, "js" | "jsx" | "mjs" | "cjs")
    })
}

/// A TypeScript declaration file: the types of code that lives elsewhere.
/// `.d.ts`, `.d.mts`, `.d.cts`, and TypeScript 5's declarations for other
/// file types, `styles.d.css.ts`. Case-insensitive, as
/// [`SourceLanguage::from_path`] is: a file it reads as TypeScript must not
/// count as source here only because of its case.
fn is_declaration(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return true;
    }
    // `<base>.d.<ext>.ts`: strip `.ts` and the other extension, then the
    // last part left must be `d`. Already lower-cased above.
    name.strip_suffix(".ts")
        .and_then(|rest| rest.rsplit_once('.'))
        .and_then(|(rest, extension)| (!extension.is_empty()).then_some(rest))
        .and_then(|rest| rest.rsplit_once('.'))
        .is_some_and(|(_, marker)| marker == "d")
}

/// The build-output directories discovery skipped, in one line: how many,
/// the first five by name, and [`SKIP_RULE`]. `None` when none was.
///
/// One wording for every place that names them, so the rule is stated, not a
/// conclusion. The paths come before the rule, so a narrow screen that cuts
/// the line still shows a name.
#[must_use]
pub fn describe_skipped(skipped: &[String]) -> Option<String> {
    describe_skipped_with(skipped, str::to_owned)
}

/// [`describe_skipped`], with each path, and each file name the rule states,
/// written by `path`: Markdown puts them in code spans, so `__init__.py`
/// is not read as emphasis.
#[must_use]
pub fn describe_skipped_with(skipped: &[String], path: impl Fn(&str) -> String) -> Option<String> {
    describe(skipped, "not analysed", path)
}

/// The build-named directories discovery read because they hold source, in
/// one line of the same form as [`describe_skipped`]: how many, the first
/// five by name, and the rule that read them. `None` when none was.
///
/// The rule reads what a directory holds, not how it was made, so a stale
/// copy of the project's source in `build/` is read, and its routes and
/// models give edges into the copy. This line is where such a copy shows.
#[must_use]
pub fn describe_read(read: &[String]) -> Option<String> {
    describe(read, "analysed", str::to_owned)
}

/// The directories named `migrations` that hold or may hold source, in one
/// line of the same form as [`describe_skipped`]. `None` when none does.
#[must_use]
pub fn describe_migrations(migrations: &[String]) -> Option<String> {
    let line = name_directories(migrations, "migrations not analysed", str::to_owned)?;
    Some(format!(
        "{line}; nothing in a directory of that name is read"
    ))
}

/// One line for [`describe_skipped_with`] and [`describe_read`]: `verb` says
/// what happened to the directories, and `path` writes each path and each of
/// [`RULE_NAMES`].
fn describe(dirs: &[String], verb: &str, path: impl Fn(&str) -> String) -> Option<String> {
    let named = format!("build, dist, coverage or target {verb}");
    let line = name_directories(dirs, &named, &path)?;
    let rule = RULE_NAMES.iter().fold(SKIP_RULE.to_owned(), |rule, name| {
        rule.replace(name, &path(name))
    });
    Some(format!("{line}; {rule}"))
}

/// How many directories, what `named` says of them, and the first five.
fn name_directories(dirs: &[String], named: &str, path: impl Fn(&str) -> String) -> Option<String> {
    const SHOWN: usize = 5;
    if dirs.is_empty() {
        return None;
    }
    let noun = if dirs.len() == 1 {
        "directory"
    } else {
        "directories"
    };
    let mut line = format!(
        "{} {noun} named {named}: {}",
        dirs.len(),
        dirs.iter()
            .take(SHOWN)
            .map(|p| path(p))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if dirs.len() > SHOWN {
        let _ = write!(line, ", and {} more", dirs.len() - SHOWN);
    }
    Some(line)
}

/// The hint for an analysis that found nothing to read: what Cartograph
/// reads, what it skips by design, and — when discovery skipped any — the
/// build-output directories and those named `migrations` by name, since they
/// may be where the source was.
/// So may what discovery could not read, which is named too, and source in a
/// language Cartograph does not read, which is counted.
#[must_use]
pub fn no_sources_hint(
    skipped: &[String],
    migrations: &[String],
    unread: &Unread,
    unsupported: &UnsupportedFiles,
) -> String {
    let mut hint = format!(
        "Cartograph analyses {SUPPORTED} files. Vendored and generated trees \
         (node_modules, __pycache__, .venv, migrations) are skipped by design."
    );
    if let Some(line) = unsupported.describe() {
        let _ = write!(hint, " Found and not read: {line}.");
    }
    if let Some(line) = describe_skipped(skipped) {
        let _ = write!(hint, " Also skipped: {line}.");
    }
    if let Some(line) = describe_migrations(migrations) {
        let _ = write!(hint, " Also skipped: {line}.");
    }
    if let Some(line) = unread.describe() {
        let _ = write!(hint, " Not read: {line}.");
    }
    hint
}

/// The file extensions Cartograph reads, for error messages.
const SUPPORTED: &str = ".ts, .tsx, .mts, .cts, .py, .pyi";

/// Finds the analysis root, the repository-relative candidate files, and the
/// build-output directories skipped on the way.
///
/// A directory below `path` that cannot be listed is skipped, recorded in
/// [`Sources::unlistable`], and named in a warning, one per directory, in
/// sorted order. The operating system's reason is logged only at debug level
/// (`-vv`): it is internal detail.
///
/// # Errors
///
/// [`ErrorCode::InvalidPath`] when the path does not exist, cannot be read
/// or listed, or is a file in a language Cartograph does not parse.
pub fn discover(path: &Path) -> Result<Sources, CliError> {
    let shown = display(path);

    let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            CliError::new(ErrorCode::InvalidPath, format!("`{shown}` does not exist"))
                .with_hint("give a path to a repository directory, or `.` for the current one")
        }
        std::io::ErrorKind::PermissionDenied => CliError::new(
            ErrorCode::InvalidPath,
            format!("`{shown}` cannot be read: permission denied"),
        ),
        _ => CliError::new(ErrorCode::InvalidPath, format!("`{shown}` cannot be read"))
            .with_hint(format!("underlying cause: {error}")),
    })?;

    if metadata.is_file() {
        let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                CliError::new(
                    ErrorCode::InvalidPath,
                    "that file's name is not valid UTF-8, so it has no repository-relative form",
                )
            })?
            .to_owned();

        if SourceLanguage::from_path(&name).is_none() {
            return Err(CliError::new(
                ErrorCode::InvalidPath,
                format!("`{name}` is not a file Cartograph can parse"),
            )
            .with_hint(format!("supported extensions are {SUPPORTED}")));
        }
        return Ok(Sources {
            root,
            files: vec![name],
            skipped: Vec::new(),
            migrations: Vec::new(),
            read_build_named: Vec::new(),
            manifests: ManifestInventory::default(),
            unlistable: Vec::new(),
            non_utf8: Vec::new(),
            javascript: Vec::new(),
            module_config: Vec::new(),
            unsupported: Vec::new(),
        });
    }

    if !metadata.is_dir() {
        return Err(CliError::new(
            ErrorCode::InvalidPath,
            format!("`{shown}` is neither a file nor a directory"),
        ));
    }

    let mut sources = Sources {
        root: path.to_path_buf(),
        files: Vec::new(),
        skipped: Vec::new(),
        migrations: Vec::new(),
        read_build_named: Vec::new(),
        manifests: ManifestInventory::default(),
        unlistable: Vec::new(),
        non_utf8: Vec::new(),
        javascript: Vec::new(),
        module_config: Vec::new(),
        unsupported: Vec::new(),
    };
    walk(path, &mut sources)?;
    sources.sort();
    for directory in &sources.unlistable {
        tracing::warn!(
            directory = %directory,
            "directory cannot be listed, so nothing in it was analysed; skipped"
        );
    }
    for path in &sources.non_utf8 {
        tracing::warn!(
            path = %path,
            "name is not valid UTF-8, so what it holds was not analysed; skipped"
        );
    }
    Ok(sources)
}

/// Whether a path names a location outside the repository, and so must never
/// be reproduced in output.
///
/// `is_absolute()` alone is not this question on Windows. There it requires a
/// drive or UNC prefix, so `\rooted\secret` and `/rooted/secret` — both legal,
/// both resolved against the current drive — report `false` and would be
/// echoed back in full. `has_root()` is `true` for them, and the pair together
/// is the invariant the domain model already enforces by string in
/// `cartograph_core::SourceLocation::new`.
///
/// On Unix the two are equivalent (each means a leading `/`), so this is a
/// no-op there rather than a platform branch. Every relative form stays
/// relative: `..\secret`, `.\secret` and the drive-relative `C:secret` are all
/// `false`, so repository-relative paths are still echoed as typed.
///
/// Public because it is a *rule*, not a helper. Every client that shows a path
/// back to the user owes the same redaction, and a second client answering the
/// question its own way is how the M09 defect would return — that one came
/// from two call sites disagreeing about what "absolute" meant. There is one
/// predicate, and it lives here.
#[must_use]
pub fn is_rooted(path: &Path) -> bool {
    path.is_absolute() || path.has_root()
}

/// How a path is named back to the user.
///
/// A relative path is echoed as typed. A rooted path is reduced to its
/// final component: the user knows which repository they asked about, and the
/// directories above it are not Cartograph's to repeat (PART 12, PART 21).
fn display(path: &Path) -> String {
    if is_rooted(path) {
        path.file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| "<absolute>".to_owned(), ToOwned::to_owned)
    } else {
        path.to_string_lossy().replace('\\', "/")
    }
}

/// Records what is under `root`, one directory at a time.
///
/// The directories still to list are kept in a list, not on the call stack: a
/// call per level overflowed Windows' 1 MiB main-thread stack at about 350
/// levels, which ends the process. A directory is also closed before any below
/// it is opened, so depth does not use up open files either.
///
/// Directories are listed in the order a recursive walk enters them.
fn walk(root: &Path, out: &mut Sources) -> Result<(), CliError> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let mut below = list(root, &dir, out)?;
        // The last is listed first.
        below.reverse();
        pending.append(&mut below);
    }
    Ok(())
}

/// Records what is directly in `dir`, and returns the directories in it to
/// walk, in the order they are listed.
fn list(root: &Path, dir: &Path, out: &mut Sources) -> Result<Vec<PathBuf>, CliError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // The path the user named: nothing can be analysed, so it fails.
        Err(error) if dir == root => {
            return Err(CliError::new(
                ErrorCode::InvalidPath,
                format!("`{}` cannot be listed", display(dir)),
            )
            .with_hint(format!("underlying cause: {error}")));
        }
        // Any directory below it is skipped and recorded, and the walk goes
        // on (#198). `discover` names it in a warning once the lists are
        // sorted; the reason is detail for `-vv`.
        Err(error) => {
            if let Ok(rel) = dir.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                tracing::debug!(directory = %rel, cause = %error, "directory cannot be listed");
                out.unlistable.push(rel);
            }
            return Ok(Vec::new());
        }
    };

    let mut below = Vec::new();
    for entry in entries {
        // An entry that cannot be read, or whose type cannot be, is passed
        // over and the walk goes on. A directory that cannot be listed is
        // skipped when its turn comes, above, and recorded. Two kinds are
        // never listed by the walk at all: an always-skipped directory, which
        // is not entered, and a build-named one, which `holds_source` cannot
        // list and so counts as holding no source: it is skipped and reported
        // with the build-named ones.
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            // Such a name cannot become a repository-relative path, so the
            // entry is not analysed, and is recorded when that loses source.
            if loses_source(&path, file_type) {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.non_utf8.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
            continue;
        };

        // `file_type` describes the entry itself, so a symlink is never
        // mistaken for the directory or file it points at.
        if file_type.is_symlink() {
            continue;
        }

        if file_type.is_dir() {
            match skip(&path, name) {
                Some(Skip::Always) => {}
                Some(Skip::Migrations) => {
                    if may_hold_source(&path, PROBE_LIMIT) {
                        if let Ok(rel) = path.strip_prefix(root) {
                            out.migrations
                                .push(rel.to_string_lossy().replace('\\', "/"));
                        }
                    }
                }
                Some(Skip::BuildOutput) => {
                    if let Ok(rel) = path.strip_prefix(root) {
                        out.skipped.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
                None => {
                    if OUTPUT_NAMES.contains(&name) {
                        if let Ok(rel) = path.strip_prefix(root) {
                            out.read_build_named
                                .push(rel.to_string_lossy().replace('\\', "/"));
                        }
                    }
                    below.push(path.clone());
                }
            }
        } else if SourceLanguage::from_path(name).is_some() {
            if let Ok(rel) = path.strip_prefix(root) {
                // Forward slashes: these are repository-relative fact paths.
                let rel = rel.to_string_lossy().replace('\\', "/");
                if ProjectConfig::reads(name) {
                    out.module_config.push(rel.clone());
                }
                out.files.push(rel);
            }
            continue;
        } else if let Ok(rel) = path.strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if unsupported::is_candidate(&rel) {
                out.unsupported.push(rel);
            }
        }
        if ProjectConfig::reads(name) {
            if let Ok(rel) = path.strip_prefix(root) {
                out.module_config
                    .push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        if PROJECT_MANIFESTS.contains(&name) {
            // As a project boundary, a path only (manifest-path/1).
            if let Ok(rel) = path.strip_prefix(root) {
                out.manifests
                    .project_manifests
                    .push(rel.to_string_lossy().replace('\\', "/"));
            }
        } else if is_javascript(name) {
            // Recorded by path, and not opened as source (#221).
            if let Ok(rel) = path.strip_prefix(root) {
                out.javascript
                    .push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(below)
}

/// Whether passing over the entry at `path`, whose name is not valid UTF-8,
/// leaves out source the walk would have read under a valid name.
///
/// The name is judged as it reads with U+FFFD for what is not valid: the
/// extension of a file, or the leading `.` of a hidden directory, is there to
/// see. No name on the skip lists holds U+FFFD, so none is matched by one.
fn loses_source(path: &Path, file_type: std::fs::FileType) -> bool {
    let name = path
        .file_name()
        .map(std::ffi::OsStr::to_string_lossy)
        .unwrap_or_default();
    if file_type.is_symlink() {
        false
    } else if file_type.is_dir() {
        skip(path, &name).is_none() && may_hold_source(path, PROBE_LIMIT)
    } else {
        SourceLanguage::from_path(&name).is_some()
    }
}

/// How many entries [`may_hold_source`] looks at before it gives up.
const PROBE_LIMIT: usize = 100_000;

/// Whether the walk would find a source file somewhere below `dir`, by the
/// walk's own rules: no symbolic link, and nothing under a skipped directory.
///
/// Stops at the first one. `true` as well when that cannot be ruled out: a
/// directory below cannot be listed, or `limit` entries held none and there
/// are more.
fn may_hold_source(dir: &Path, limit: usize) -> bool {
    let mut looked_at = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return true;
        };
        for entry in entries.flatten() {
            if looked_at == limit {
                return true;
            }
            looked_at += 1;
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if skip(&entry.path(), &name).is_none() {
                    pending.push(entry.path());
                }
            } else if SourceLanguage::from_path(&name).is_some() {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_path_is_an_input_error_naming_the_path() {
        let error = discover(Path::new("definitely/not/here")).expect_err("must fail");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        assert!(error.message.contains("definitely/not/here"), "{error}");
        assert!(error.hint.is_some(), "an actionable hint is expected");
    }

    #[test]
    fn an_absolute_missing_path_is_not_echoed_in_full() {
        let error = discover(Path::new("/nonexistent-root-xyz/secret-project")).expect_err("fails");
        assert!(
            !error.message.contains("/nonexistent-root-xyz"),
            "the absolute path leaked into the message: {error}"
        );
        assert!(error.message.contains("secret-project"), "{error}");
    }

    /// The classification `display` depends on, pinned per form.
    ///
    /// A leading `/` is rooted on both platforms. The backslash and drive
    /// forms are Windows-only *by definition*: on Unix a backslash is an
    /// ordinary filename character, so `C:\workspace\secret` is one relative
    /// filename there and asserting otherwise would encode Windows semantics
    /// into a Unix run. The relative rows guard the other direction — a fix
    /// that redacted everything would be no fix at all.
    #[test]
    fn every_rooted_form_is_rooted_and_no_relative_form_is() {
        for rooted in ["/rooted/secret-project", "/"] {
            assert!(
                is_rooted(Path::new(rooted)),
                "{rooted} must be treated as rooted on every platform"
            );
        }

        #[cfg(windows)]
        for rooted in [
            r"C:\workspace\secret-project",
            "C:/secret-project",
            r"\rooted\secret-project",
            concat!(r"\", r"\", r"server\share\secret-project"),
        ] {
            assert!(
                is_rooted(Path::new(rooted)),
                "{rooted} must be treated as rooted on Windows"
            );
        }

        // Relative on every platform: on Unix the backslash forms are single
        // filenames, on Windows they are relative paths. Either way, echoed.
        for relative in [
            "relative/path",
            r"relative\path",
            "./relative/path",
            r".\secret-project",
            r"..\secret-project",
            "../sibling",
            "C:secret-project", // drive-relative, not rooted
            ".",
        ] {
            assert!(
                !is_rooted(Path::new(relative)),
                "{relative} must stay relative and be echoed as typed"
            );
        }
    }

    /// A path rooted on the current drive, with no drive letter. On Windows
    /// `is_absolute()` is false for it, which is exactly how it leaked; the
    /// forward-slash form is rooted on Unix too, so it runs everywhere.
    #[test]
    fn a_rooted_drive_less_missing_path_is_not_echoed_in_full() {
        #[cfg(windows)]
        const ROOTED: &[&str] = &[
            "/nonexistent-root-xyz/secret-project",
            r"\nonexistent-root-xyz\secret-project",
        ];
        #[cfg(not(windows))]
        const ROOTED: &[&str] = &["/nonexistent-root-xyz/secret-project"];

        for &rooted in ROOTED {
            let error = discover(Path::new(rooted)).expect_err("fails");
            assert!(
                !error.message.contains("nonexistent-root-xyz"),
                "the rooted path leaked into the message for {rooted}: {error}"
            );
            assert!(
                error.message.contains("secret-project"),
                "the repository name is still owed to the user: {error}"
            );
        }
    }

    /// A relative path is the user's own words and is echoed unchanged, so the
    /// redaction cannot be implemented by redacting everything.
    #[test]
    fn a_relative_path_is_echoed_as_typed() {
        assert_eq!(display(Path::new("crates/x")), "crates/x");
        assert_eq!(display(Path::new(r"crates\x")), "crates/x");
        assert_eq!(display(Path::new("../sibling")), "../sibling");
    }

    #[test]
    fn an_unsupported_file_names_the_supported_extensions() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let error = discover(&manifest).expect_err("Cargo.toml is not parseable source");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        assert!(error.hint.unwrap_or_default().contains(".tsx"));
    }

    #[test]
    fn a_supported_file_analyses_just_that_file() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("cartograph-parser/tests/fixtures/http.ts");
        let sources = discover(&fixture).expect("a .ts file is analysable");
        assert_eq!(sources.files, vec!["http.ts".to_owned()]);
        assert!(sources.skipped.is_empty());
    }

    #[test]
    fn discovered_paths_are_relative_and_use_forward_slashes() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("cartograph-parser/tests/fixtures");
        let files = discover(&fixtures).expect("fixtures exist").files;
        assert!(!files.is_empty());
        for file in &files {
            assert!(!file.contains('\\'), "backslash in {file}");
            assert!(!Path::new(file).is_absolute(), "absolute path {file}");
            assert!(!file.contains(".."), "traversal in {file}");
        }
        assert!(files.iter().any(|f| f.starts_with("python/")));
    }

    /// `next.config.ts` is source as well, and is read for its rewrites (#325).
    #[test]
    fn a_configuration_in_typescript_is_in_both_lists() {
        let files = ["web/next.config.ts", "web/a.ts", "app/next.config.mjs"];
        let tree = Tree::new("next-config", &files);
        let sources = discover(&tree.0).expect("the tree is analysable");
        assert_eq!(sources.files, ["web/a.ts", "web/next.config.ts"]);
        assert_eq!(
            sources.module_config,
            ["app/next.config.mjs", "web/next.config.ts"]
        );
    }

    #[test]
    fn python_files_are_discovered_alongside_typescript() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("cartograph-parser/tests/fixtures");
        let files = discover(&fixtures).expect("fixtures exist").files;
        let language = |name: &str| SourceLanguage::from_path(name);
        assert!(
            files
                .iter()
                .any(|f| language(f) == Some(SourceLanguage::Python)),
            "no Python found"
        );
        assert!(
            files
                .iter()
                .any(|f| language(f) == Some(SourceLanguage::TypeScript)),
            "no TypeScript found"
        );
    }

    /// A tree of empty files under the system temporary directory, removed
    /// when dropped.
    struct Tree(PathBuf);

    impl Tree {
        fn new(label: &str, files: &[&str]) -> Self {
            // A counter, not a timestamp: two trees made in the same
            // millisecond must not collide.
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let unique = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join("cartograph-discovery")
                .join(format!("{label}-{}-{unique}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("fixture root");
            for file in files {
                let path = root.join(file);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).expect("fixture directory");
                }
                std::fs::write(&path, "").expect("fixture file");
            }
            Self(root)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Issue #123. `InvenTree`'s manufacturing app is a Django package named
    /// `build`, its frontend has `pages/build/`, and Sentry has a
    /// `sentry.build` package. Each was dropped whole, without a word.
    #[test]
    fn a_directory_named_like_build_output_that_holds_source_is_analysed() {
        let tree = Tree::new(
            "source",
            &[
                "backend/build/__init__.py",
                "backend/build/models.py",
                "backend/build/api/views.py",
                "frontend/src/pages/build/BuildDetail.tsx",
                "frontend/src/tables/dist/Table.ts",
                "frontend/src/tables/dist/Table.d.ts",
                "src/sentry/target/__init__.py",
                // Case-insensitive, as `SourceLanguage::from_path` is.
                "web/coverage/Report.MTS",
                "web/coverage/legacy.CTS",
                // A `.tsx` file alone, with no twin.
                "web/dist/App.tsx",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(
            sources.files,
            [
                "backend/build/__init__.py",
                "backend/build/api/views.py",
                "backend/build/models.py",
                "frontend/src/pages/build/BuildDetail.tsx",
                "frontend/src/tables/dist/Table.d.ts",
                "frontend/src/tables/dist/Table.ts",
                "src/sentry/target/__init__.py",
                "web/coverage/Report.MTS",
                "web/coverage/legacy.CTS",
                "web/dist/App.tsx",
            ]
        );
        assert!(sources.skipped.is_empty(), "{:?}", sources.skipped);
        // Each one read is reported too, so a copy read by mistake shows.
        assert_eq!(
            sources.read_build_named,
            [
                "backend/build",
                "frontend/src/pages/build",
                "frontend/src/tables/dist",
                "src/sentry/target",
                "web/coverage",
                "web/dist",
            ]
        );
    }

    /// What build tools write holds no package and no TypeScript source of
    /// its own, and is skipped. It is reported, because the name alone is not
    /// proof.
    #[test]
    fn build_output_holding_no_source_is_skipped_and_reported() {
        let tree = Tree::new(
            "output",
            &[
                "app/main.py",
                // tsc and tsup: JavaScript beside declaration files, in every
                // declaration form.
                "web/dist/index.js",
                "web/dist/index.d.ts",
                "web/dist/index.d.mts",
                "web/dist/index.d.cts",
                "web/dist/LEGACY.D.TS",
                "web/dist/styles.d.css.ts",
                "web/dist/types/api.d.ts",
                // setuptools copies the package a level down, `__init__.py`
                // and all.
                "build/lib/app/__init__.py",
                "build/lib/app/main.py",
                "coverage/lcov.info",
                "target/release/cartograph.d",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(sources.files, ["app/main.py"]);
        assert_eq!(sources.skipped, ["build", "coverage", "target", "web/dist"]);
        assert!(
            sources.read_build_named.is_empty(),
            "{:?}",
            sources.read_build_named
        );
    }

    /// Loose Python files are not a package. Packaging a function with
    /// `pip install -t build/`, staging a service for `docker build build/`,
    /// and mypyc's `build/setup.py` all put `.py` files directly in an output
    /// directory; reading such a copy beside the real source would make every
    /// module it duplicates ambiguous.
    #[test]
    fn loose_python_files_in_build_output_are_not_a_package() {
        let tree = Tree::new(
            "loose",
            &[
                "functions/handler.py",
                // pip -t: the handler beside third-party packages.
                "functions/build/handler.py",
                "functions/build/requests/__init__.py",
                "functions/build/requests-2.32.3.dist-info/METADATA",
                // A staged copy of the service.
                "service/manage.py",
                "service/shop/__init__.py",
                "service/build/manage.py",
                "service/build/shop/__init__.py",
                // mypyc.
                "tools/build/setup.py",
                // A stub alone is not a package either, nor is a package's
                // stub: only `__init__.py` counts.
                "typed/dist/api.pyi",
                "stubs/build/__init__.pyi",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(
            sources.files,
            [
                "functions/handler.py",
                "service/manage.py",
                "service/shop/__init__.py",
            ]
        );
        assert_eq!(
            sources.skipped,
            [
                "functions/build",
                "service/build",
                "stubs/build",
                "tools/build",
                "typed/dist"
            ]
        );
        assert!(
            sources.read_build_named.is_empty(),
            "{:?}",
            sources.read_build_named
        );
    }

    /// A build that copies its TypeScript sources next to the JavaScript it
    /// emits, so source maps can point at them, still wrote output: each
    /// source file has a compiled twin. `tsc` compiling in place makes the
    /// same pair in source, which is skipped too: a known limit.
    #[test]
    fn typescript_beside_its_compiled_twin_is_output() {
        let tree = Tree::new(
            "twins",
            &[
                "src/index.ts",
                "web/dist/index.ts",
                "web/dist/index.js",
                "web/dist/App.tsx",
                "web/dist/App.jsx",
                "web/dist/esm/index.mts",
                "web/dist/esm/index.mjs",
                // Name and extension are both compared in ASCII case.
                "lib/target/worker.CTS",
                "lib/target/WORKER.cjs",
                "lib/coverage/report.ts",
                "lib/coverage/report.JS",
                // One file without a twin is source, whatever sits beside it.
                "app/build/index.ts",
                "app/build/index.js",
                "app/build/extra.ts",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(
            sources.files,
            ["app/build/extra.ts", "app/build/index.ts", "src/index.ts"]
        );
        assert_eq!(sources.skipped, ["lib/coverage", "lib/target", "web/dist"]);
        assert_eq!(sources.read_build_named, ["app/build"]);
    }

    /// Discovery's reports are sorted, whatever order the file system lists
    /// directories in.
    #[test]
    fn the_directory_lists_are_sorted() {
        let tree = Tree::new(
            "sorted",
            &[
                "zeta/dist/index.js",
                "alpha/build/out.js",
                "Mid/coverage/lcov.info",
                "alpha/target/x.d",
                "zeta/build/__init__.py",
                "beta/dist/main.ts",
                "Mid/target/__init__.py",
                "app.py",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        for list in [&sources.skipped, &sources.read_build_named] {
            let mut sorted = list.clone();
            sorted.sort();
            assert_eq!(*list, sorted);
        }
        assert_eq!(sources.skipped.len(), 4);
        assert_eq!(sources.read_build_named.len(), 3);
    }

    /// The output names are matched exactly, as the always-skipped names are:
    /// `Build` and `DIST` are ordinary directories, read whatever they hold
    /// and not reported.
    #[test]
    fn an_output_name_is_matched_exactly() {
        let tree = Tree::new(
            "exact",
            &[
                "app/Build/handler.py",
                "lib/DIST/index.ts",
                "lib/DIST/index.js",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(sources.files, ["app/Build/handler.py", "lib/DIST/index.ts"]);
        assert!(sources.skipped.is_empty(), "{:?}", sources.skipped);
        assert!(
            sources.read_build_named.is_empty(),
            "{:?}",
            sources.read_build_named
        );
    }

    /// A build-named directory that cannot be listed counts as holding no
    /// source, so it is skipped and reported, and the walk goes on. Any other
    /// directory that cannot be listed is skipped too, and recorded apart
    /// (#198). Unix only: it needs a mode that denies listing, and the check
    /// is skipped when the mode does not, as for root.
    #[cfg(unix)]
    #[test]
    fn an_unlistable_build_named_directory_is_skipped_and_reported() {
        use std::os::unix::fs::PermissionsExt;

        /// Gives the directory its mode back, so the tree can be removed even
        /// when an assertion fails. Dropped before the tree.
        struct Listable(PathBuf);
        impl Drop for Listable {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }

        let tree = Tree::new(
            "unlistable",
            &[
                "app/main.py",
                "shop/build/__init__.py",
                "shop/build/models.py",
            ],
        );
        let build = Listable(tree.0.join("shop/build"));
        std::fs::set_permissions(&build.0, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        if std::fs::read_dir(&build.0).is_ok() {
            return; // root lists it anyway: nothing to check
        }
        let sources = discover(&tree.0).expect("an unlistable build-named directory is skipped");
        assert_eq!(sources.files, ["app/main.py"]);
        assert_eq!(sources.skipped, ["shop/build"]);
        drop(build);

        let other = Listable(tree.0.join("shop/other"));
        std::fs::create_dir_all(&other.0).expect("directory");
        std::fs::set_permissions(&other.0, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let sources = discover(&tree.0).expect("any other unlistable directory is skipped");
        assert_eq!(sources.unlistable, ["shop/other"]);
    }

    /// Dependency and interpreter trees and hidden directories are skipped
    /// whatever they hold, and are not reported: none is ever the project's
    /// own source to lose.
    #[test]
    fn dependency_and_generated_trees_are_skipped_without_a_report() {
        let tree = Tree::new(
            "always",
            &[
                "app/main.py",
                "node_modules/lib/index.ts",
                "venv/lib/site.py",
                ".venv/lib/site.py",
                "lib/site-packages/pkg/__init__.py",
                "app/__pycache__/main.py",
                ".github/scripts/release.py",
                // `cdk synth`'s copy of a Lambda function.
                "cdk.out/asset.3f2a1b/__init__.py",
                "cdk.out/asset.3f2a1b/main.py",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(sources.files, ["app/main.py"]);
        assert!(sources.skipped.is_empty(), "{:?}", sources.skipped);
        assert!(
            sources.read_build_named.is_empty(),
            "{:?}",
            sources.read_build_named
        );
    }

    /// A directory named `migrations` is never read, and is named when it may
    /// hold a source file (#343).
    #[test]
    fn a_directory_named_migrations_is_named_when_it_may_hold_source() {
        let tree = Tree::new(
            "migrations",
            &[
                "app/main.py",
                "web/migrations/list.ts",
                "shop/migrations/0001_initial.py",
                "alembic/migrations/versions/x.py",
                // A directory of another name.
                "site/Migrations/page.ts",
                // Nothing here is read under any name.
                "prisma/migrations/2024/migration.sql",
                "notes/migrations/README.md",
                "old/migrations/node_modules/x/index.ts",
                "node_modules/x/migrations/a.ts",
            ],
        );
        std::fs::create_dir_all(tree.0.join("empty/migrations")).expect("directory");
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(sources.files, ["app/main.py", "site/Migrations/page.ts"]);
        assert_eq!(
            sources.migrations,
            ["alembic/migrations", "shop/migrations", "web/migrations"]
        );
        assert!(sources.skipped.is_empty(), "{:?}", sources.skipped);
    }

    #[test]
    fn the_migrations_line_counts_and_names_five() {
        let dirs = |n: usize| {
            (1..=n)
                .map(|i| format!("a{i}/migrations"))
                .collect::<Vec<_>>()
        };
        assert_eq!(describe_migrations(&[]), None);
        assert_eq!(
            describe_migrations(&dirs(1)).unwrap(),
            "1 directory named migrations not analysed: a1/migrations; nothing in a directory \
             of that name is read"
        );
        assert_eq!(
            describe_migrations(&dirs(7)).unwrap(),
            "7 directories named migrations not analysed: a1/migrations, a2/migrations, \
             a3/migrations, a4/migrations, a5/migrations, and 2 more; nothing in a directory \
             of that name is read"
        );
    }

    /// The rule is public so a walker that mirrors discovery cannot drift from
    /// it. Each answer is checked against what `discover` did with the same
    /// directory.
    #[test]
    fn skip_names_each_reason() {
        let tree = Tree::new(
            "rule",
            &[
                "pkg/build/__init__.py",
                "web/dist/index.js",
                "node_modules/x/index.ts",
                ".git/hooks/x.py",
                "pkg/main.py",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(skip(&tree.0.join("pkg/build"), "build"), None);
        assert!(sources.files.contains(&"pkg/build/__init__.py".to_owned()));
        assert_eq!(
            skip(&tree.0.join("web/dist"), "dist"),
            Some(Skip::BuildOutput)
        );
        assert_eq!(sources.skipped, ["web/dist"]);
        assert_eq!(
            skip(&tree.0.join("node_modules"), "node_modules"),
            Some(Skip::Always)
        );
        assert_eq!(skip(&tree.0.join(".git"), ".git"), Some(Skip::Always));
        assert_eq!(skip(&tree.0.join("cdk.out"), "cdk.out"), Some(Skip::Always));
        assert_eq!(sources.read_build_named, ["pkg/build"]);
        assert!(
            !sources
                .files
                .iter()
                .any(|f| f.starts_with("node_modules/") || f.starts_with(".git/"))
        );
        assert_eq!(skip(&tree.0.join("pkg"), "pkg"), None);
    }

    #[test]
    fn declarations_are_recognised_in_every_form() {
        for declaration in [
            "index.d.ts",
            "index.d.mts",
            "index.d.cts",
            "LEGACY.D.TS",
            "styles.d.css.ts",
            "Icon.D.SVG.TS",
        ] {
            assert!(is_declaration(declaration), "{declaration}");
        }
        for source in ["index.ts", "d.ts", "a.b.ts", "card.dts", "x.d.tsx"] {
            assert!(!is_declaration(source), "{source}");
        }
    }

    /// One line names every skipped directory up to five, then counts the
    /// rest, then states the rule; the noun agrees with the count.
    #[test]
    fn the_skipped_line_names_five_and_counts_the_rest() {
        let dirs = |n: usize| (1..=n).map(|i| format!("d{i}/dist")).collect::<Vec<_>>();
        let named = "named build, dist, coverage or target not analysed";
        assert_eq!(describe_skipped(&[]), None);
        assert_eq!(
            describe_skipped(&dirs(1)).unwrap(),
            format!("1 directory {named}: d1/dist; {SKIP_RULE}")
        );
        assert_eq!(
            describe_skipped(&dirs(2)).unwrap(),
            format!("2 directories {named}: d1/dist, d2/dist; {SKIP_RULE}")
        );
        assert_eq!(
            describe_skipped(&dirs(5)).unwrap(),
            format!(
                "5 directories {named}: d1/dist, d2/dist, d3/dist, d4/dist, d5/dist; {SKIP_RULE}"
            )
        );
        assert_eq!(
            describe_skipped(&dirs(6)).unwrap(),
            format!(
                "6 directories {named}: d1/dist, d2/dist, d3/dist, d4/dist, d5/dist, \
                 and 1 more; {SKIP_RULE}"
            )
        );
        // Markdown: the paths and the rule's file names in code spans, so
        // `__init__.py` is not rendered as bold "init.py".
        assert_eq!(
            describe_skipped_with(&dirs(1), |p| format!("`{p}`")).unwrap(),
            format!(
                "1 directory {named}: `d1/dist`; such a directory is read only when \
                 `__init__.py`, or a TypeScript file that is not a declaration and has no \
                 compiled JavaScript of the same name beside it, sits directly inside it, \
                 and no pip `*.dist-info` directory does"
            )
        );
    }

    /// The directories read because they hold source get the same line:
    /// five named, the rest counted, and the rule that read them.
    #[test]
    fn the_read_line_names_five_and_counts_the_rest() {
        let dirs = |n: usize| (1..=n).map(|i| format!("d{i}/build")).collect::<Vec<_>>();
        let named = "named build, dist, coverage or target analysed";
        assert_eq!(describe_read(&[]), None);
        assert_eq!(
            describe_read(&dirs(1)).unwrap(),
            format!("1 directory {named}: d1/build; {SKIP_RULE}")
        );
        assert_eq!(
            describe_read(&dirs(6)).unwrap(),
            format!(
                "6 directories {named}: d1/build, d2/build, d3/build, d4/build, d5/build, \
                 and 1 more; {SKIP_RULE}"
            )
        );
    }

    /// The rule is written once, and it is the rule the code applies.
    #[test]
    fn the_stated_rule_names_every_clause() {
        for clause in [
            "__init__.py",
            "TypeScript",
            "not a declaration",
            "compiled JavaScript of the same name",
            "directly inside",
            "*.dist-info",
        ] {
            assert!(SKIP_RULE.contains(clause), "{clause}");
        }
        // Each name Markdown must put in a code span is in the rule to find.
        for name in RULE_NAMES {
            assert_eq!(SKIP_RULE.matches(name).count(), 1, "{name}");
        }
    }

    #[test]
    fn the_no_sources_hint_names_skipped_directories_only_when_there_are_some() {
        let plain = no_sources_hint(&[], &[], &Unread::default(), &UnsupportedFiles::default());
        assert!(plain.contains(".pyi"), "{plain}");
        assert!(!plain.contains("Also skipped"), "{plain}");
        let named = no_sources_hint(
            &["web/dist".to_owned()],
            &[],
            &Unread::default(),
            &UnsupportedFiles::default(),
        );
        assert!(named.starts_with(&plain), "{named}");
        assert!(
            named.ends_with(&format!(
                " Also skipped: 1 directory named build, dist, coverage or target not \
                 analysed: web/dist; {SKIP_RULE}."
            )),
            "{named}"
        );
    }

    /// A function staged for deployment: `cp -r src/* build/` carries the
    /// package's `__init__.py` into `build/`, and `pip install -t build/`
    /// vendors its dependencies there, each with a `*.dist-info` record. The
    /// record marks the directory as output, `__init__.py` or not.
    #[test]
    fn a_directory_pip_installed_into_is_output_even_with_init() {
        let tree = Tree::new(
            "pip-target",
            &[
                "src/__init__.py",
                "src/app.py",
                "build/__init__.py",
                "build/app.py",
                "build/fastapi/__init__.py",
                "build/fastapi-0.110.0.dist-info/METADATA",
                // Case-insensitive, for a case-insensitive file system.
                "lambda/dist/__init__.py",
                "lambda/dist/Requests-2.32.3.DIST-INFO/METADATA",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(sources.files, ["src/__init__.py", "src/app.py"]);
        assert_eq!(sources.skipped, ["build", "lambda/dist"]);
        assert!(
            sources.read_build_named.is_empty(),
            "{:?}",
            sources.read_build_named
        );
    }

    /// Only a pip record counts. setuptools writes `<name>.egg-info` beside a
    /// project's own `setup.py`, and a file named like a record is not one.
    #[test]
    fn an_egg_info_or_a_file_named_like_a_record_does_not_make_output() {
        let tree = Tree::new(
            "not-a-record",
            &[
                "tools/build/__init__.py",
                "tools/build/setup.py",
                "tools/build/buildtools.egg-info/PKG-INFO",
                "web/dist/__init__.py",
                "web/dist/notes.dist-info",
                // pip names a record `<name>-<version>.dist-info`: the
                // suffix alone is not one.
                "app/target/__init__.py",
                "app/target/.dist-info/METADATA",
            ],
        );
        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(
            sources.files,
            [
                "app/target/__init__.py",
                "tools/build/__init__.py",
                "tools/build/setup.py",
                "web/dist/__init__.py",
            ]
        );
        assert!(sources.skipped.is_empty(), "{:?}", sources.skipped);
        assert_eq!(
            sources.read_build_named,
            ["app/target", "tools/build", "web/dist"]
        );
    }

    /// The sort itself, given lists in an order no file system guarantees:
    /// `the_directory_lists_are_sorted` only sees the order the platform's
    /// file system lists in.
    #[test]
    fn sources_sort_into_byte_order() {
        let mut sources = Sources {
            root: PathBuf::new(),
            files: vec!["b.py".to_owned(), "B.py".to_owned(), "a.py".to_owned()],
            skipped: vec![
                "zeta/dist".to_owned(),
                "alpha/build".to_owned(),
                "Mid/coverage".to_owned(),
            ],
            migrations: vec!["web/migrations".to_owned(), "api/migrations".to_owned()],
            read_build_named: vec![
                "zeta/build".to_owned(),
                "beta/dist".to_owned(),
                "Mid/target".to_owned(),
            ],
            manifests: ManifestInventory {
                root_manifests: Vec::new(),
                project_manifests: vec![
                    "web/package.json".to_owned(),
                    "package.json".to_owned(),
                    "api/pyproject.toml".to_owned(),
                ],
            },
            unlistable: vec!["web/pgdata".to_owned(), "data/postgres".to_owned()],
            non_utf8: vec!["web/\u{FFFD}.ts".to_owned(), "api/\u{FFFD}".to_owned()],
            javascript: vec!["web/b.js".to_owned(), "web/a.mjs".to_owned()],
            module_config: vec!["web/tsconfig.json".to_owned(), "package.json".to_owned()],
            unsupported: vec!["web/b.vue".to_owned(), "a.js".to_owned()],
        };
        sources.sort();
        assert_eq!(sources.unlistable, ["data/postgres", "web/pgdata"]);
        assert_eq!(sources.non_utf8, ["api/\u{FFFD}", "web/\u{FFFD}.ts"]);
        assert_eq!(sources.javascript, ["web/a.mjs", "web/b.js"]);
        assert_eq!(sources.module_config, ["package.json", "web/tsconfig.json"]);
        assert_eq!(sources.unsupported, ["a.js", "web/b.vue"]);
        assert_eq!(sources.migrations, ["api/migrations", "web/migrations"]);
        // The walk collects every manifest in one list; sorting separates the
        // analysed folder's own from those of projects inside it.
        assert_eq!(sources.manifests.root_manifests, ["package.json"]);
        assert_eq!(
            sources.manifests.project_manifests,
            ["api/pyproject.toml", "web/package.json"]
        );
        assert_eq!(sources.files, ["B.py", "a.py", "b.py"]);
        assert_eq!(
            sources.skipped,
            ["Mid/coverage", "alpha/build", "zeta/dist"]
        );
        assert_eq!(
            sources.read_build_named,
            ["Mid/target", "beta/dist", "zeta/build"]
        );
    }

    /// Denies listing a directory for as long as it lives, and gives it back
    /// when dropped, so the tree can be removed even when an assertion fails.
    /// `None` when the platform lists it anyway (root on Unix, or no
    /// `USERNAME` or `icacls` on Windows), and there is nothing to check;
    /// that is said on stderr, so a run that checked nothing (`--nocapture`)
    /// cannot pass for one that did.
    struct Unlistable(PathBuf);

    impl Unlistable {
        fn deny(dir: &Path) -> Option<Self> {
            let guard = Self(dir.to_path_buf());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000));
            }
            #[cfg(windows)]
            if let Ok(user) = std::env::var("USERNAME") {
                let _ = std::process::Command::new("icacls")
                    .arg(dir)
                    .args(["/deny", &format!("{user}:(RX)")])
                    .output();
            }
            if std::fs::read_dir(dir).is_ok() {
                eprintln!(
                    "skipped: `{}` is still listable here (root, or no icacls), so nothing was checked",
                    dir.display()
                );
                return None;
            }
            Some(guard)
        }
    }

    impl Drop for Unlistable {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
            #[cfg(windows)]
            if let Ok(user) = std::env::var("USERNAME") {
                let _ = std::process::Command::new("icacls")
                    .arg(&self.0)
                    .args(["/remove:d", &user])
                    .output();
            }
        }
    }

    /// Issue #198. A directory below the root that cannot be listed — a
    /// database volume a container created as another user — is skipped and
    /// recorded, and everything else is still discovered. It is not a
    /// build-output directory, so it is not in that list.
    #[test]
    fn an_unlistable_subdirectory_is_skipped_and_the_walk_goes_on() {
        let tree = Tree::new(
            "unlistable-sub",
            &[
                "app/views.py",
                "pgdata/PG_VERSION",
                "web/deep/locked/a.ts",
                "web/b.ts",
            ],
        );
        let Some(pgdata) = Unlistable::deny(&tree.0.join("pgdata")) else {
            return;
        };
        let Some(locked) = Unlistable::deny(&tree.0.join("web/deep/locked")) else {
            return;
        };

        let sources = discover(&tree.0).expect("an unlistable subdirectory does not fail the walk");
        assert_eq!(sources.files, ["app/views.py", "web/b.ts"]);
        assert_eq!(sources.unlistable, ["pgdata", "web/deep/locked"]);
        assert!(sources.skipped.is_empty(), "{:?}", sources.skipped);
        drop((locked, pgdata));

        let sources = discover(&tree.0).expect("discoverable");
        assert!(sources.unlistable.is_empty(), "{:?}", sources.unlistable);
        assert_eq!(sources.files.len(), 3, "{:?}", sources.files);
    }

    /// The refusal that stays: the directory the user named cannot be
    /// analysed at all when it cannot be listed, so that is still an input
    /// error rather than an empty analysis.
    #[test]
    fn an_unlistable_root_still_fails() {
        let tree = Tree::new("unlistable-root", &["inner/app.py"]);
        let root = tree.0.join("inner");
        let Some(_locked) = Unlistable::deny(&root) else {
            return;
        };
        let error = discover(&root).expect_err("the named directory cannot be listed");
        assert_eq!(error.code, ErrorCode::InvalidPath);
    }

    /// `stem` followed by what no UTF-8 name holds: a lone `0xE9` byte, or on
    /// Windows, where names are UTF-16, an unpaired surrogate.
    fn non_utf8_name(stem: &str, end: &str) -> std::ffi::OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let mut bytes = stem.as_bytes().to_vec();
            bytes.push(0xE9);
            bytes.extend_from_slice(end.as_bytes());
            std::ffi::OsString::from_vec(bytes)
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let mut units: Vec<u16> = stem.encode_utf16().collect();
            units.push(0xDCE9);
            units.extend(end.encode_utf16());
            std::ffi::OsString::from_wide(&units)
        }
    }

    /// Writes an empty file at `path`, making its directories. `false`, said
    /// on stderr, when the file system takes no such name (APFS): nothing to
    /// check there.
    fn write_non_utf8(path: &Path) -> bool {
        let made = std::fs::create_dir_all(path.parent().expect("a parent"))
            .and_then(|()| std::fs::write(path, ""));
        if let Err(error) = &made {
            eprintln!("skipped: this file system takes only UTF-8 names ({error})");
        }
        made.is_ok()
    }

    /// Issue #271. A source file, or a directory holding one, whose name is
    /// not valid UTF-8 was passed over without a word.
    #[test]
    fn source_under_a_name_that_is_not_utf_8_is_recorded() {
        let tree = Tree::new("non-utf8", &["app/main.py"]);
        let dir = tree.0.join("app").join(non_utf8_name("caf", ""));
        if !write_non_utf8(&dir.join("deep/views.py")) {
            return;
        }
        assert!(write_non_utf8(
            &tree.0.join(non_utf8_name("caf", "_views.PY"))
        ));
        // Nested: the directory that holds it is what is recorded, once.
        assert!(write_non_utf8(
            &tree
                .0
                .join(non_utf8_name("outer", ""))
                .join(non_utf8_name("inner", ""))
                .join(non_utf8_name("f", ".tsx"))
        ));

        let sources = discover(&tree.0).expect("discoverable");
        assert_eq!(sources.files, ["app/main.py"]);
        assert_eq!(
            sources.non_utf8,
            ["app/caf\u{FFFD}", "caf\u{FFFD}_views.PY", "outer\u{FFFD}"]
        );
        assert!(sources.unlistable.is_empty(), "{:?}", sources.unlistable);
    }

    /// What the walk passes over under any name is not a gap in the analysis.
    #[test]
    fn a_name_that_is_not_utf_8_on_what_is_never_analysed_is_not_recorded() {
        let tree = Tree::new("non-utf8-ignored", &["app/main.py"]);
        let root = &tree.0;
        if !write_non_utf8(&root.join(non_utf8_name("logo", ".png"))) {
            return;
        }
        let named = |stem: &str| root.join(non_utf8_name(stem, ""));
        for path in [
            // The extension itself is what is not UTF-8, or is not read.
            root.join(non_utf8_name("script.p", "")),
            root.join(non_utf8_name("legacy", ".js")),
            named("images").join("a.png"),
            named("images").join("deep/b.jpg"),
            // Hidden, whatever it holds.
            named(".cache").join("main.py"),
            // Only skipped trees hold source.
            named("vendor").join("node_modules/lib/index.ts"),
            named("vendor").join(".venv/site.py"),
            named("vendor").join("build/lib/app.py"),
            // The name is below a skipped tree.
            root.join("node_modules").join(non_utf8_name("lib", ".ts")),
        ] {
            assert!(write_non_utf8(&path), "{}", path.display());
        }
        std::fs::create_dir_all(named("empty")).expect("directory");

        let sources = discover(root).expect("discoverable");
        assert_eq!(sources.files, ["app/main.py"]);
        assert!(sources.non_utf8.is_empty(), "{:?}", sources.non_utf8);
    }

    /// The look below such a directory ends, and an answer it did not reach
    /// is not "nothing there".
    #[test]
    fn the_look_for_source_is_bounded_and_unknown_is_not_none() {
        let tree = Tree::new("probe", &["a/1.png", "a/2.png", "a/3.png"]);
        assert!(!may_hold_source(&tree.0, 4), "one directory, three images");
        assert!(may_hold_source(&tree.0, 3), "an entry was not looked at");

        let Some(_locked) = Unlistable::deny(&tree.0.join("a")) else {
            return;
        };
        assert!(may_hold_source(&tree.0, 4), "a directory was not listed");
    }

    /// The error for a tree with nothing to read does not hide that some of
    /// it was found and not read.
    #[test]
    fn the_no_sources_hint_names_what_was_not_read() {
        let unread = Unread {
            non_utf8: vec!["caf\u{FFFD}.py".to_owned()],
            ..Unread::default()
        };
        let hint = no_sources_hint(&[], &[], &unread, &UnsupportedFiles::default());
        assert!(
            hint.contains("Not read: 1 file or directory name"),
            "{hint}"
        );
        assert!(hint.contains("caf\u{FFFD}.py"), "{hint}");
        assert!(
            !no_sources_hint(&[], &[], &Unread::default(), &UnsupportedFiles::default())
                .contains("Not read")
        );
    }

    /// A folder in a folder, `depth` times, with a source file at the bottom.
    struct Deep {
        root: PathBuf,
        /// Every folder, from the outermost.
        levels: Vec<PathBuf>,
    }

    impl Deep {
        /// As deep as asked, or as the system lets a path be.
        fn new(depth: usize) -> Self {
            let root = std::env::temp_dir()
                .join("cartograph-discovery")
                .join(format!("deep-{}", std::process::id()));
            std::fs::create_dir_all(&root).expect("fixture root");
            let mut deep = Self {
                levels: Vec::new(),
                root,
            };
            let mut dir = deep.root.clone();
            for _ in 0..depth {
                dir.push("d");
                if std::fs::create_dir(&dir).is_err() {
                    break;
                }
                deep.levels.push(dir.clone());
            }
            // The file's own path is longer than its folder's.
            while let Some(bottom) = deep.levels.last() {
                if std::fs::write(bottom.join("a.py"), "").is_ok() {
                    break;
                }
                std::fs::remove_dir(bottom).expect("fixture directory");
                deep.levels.pop();
            }
            deep
        }
    }

    impl Drop for Deep {
        /// From the bottom up: `remove_dir_all` may recurse.
        fn drop(&mut self) {
            if let Some(bottom) = self.levels.last() {
                let _ = std::fs::remove_file(bottom.join("a.py"));
            }
            for dir in self.levels.iter().rev().chain([&self.root]) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    /// One call per level overflowed the stack at about 350 levels on a thread
    /// sized like Windows' main thread, which aborts the process. The binary's
    /// `deep_directories` test goes on to 4,000.
    #[test]
    fn folder_depth_costs_no_stack() {
        const WINDOWS_MAIN_THREAD_STACK: usize = 1024 * 1024;
        let tree = Deep::new(1_500);
        let made = tree.levels.len();
        assert!(made >= 350, "only {made} levels could be made");
        for depth in [350, 700, 1_500] {
            if depth > made {
                // The system's limit on a path's length, not the walk's.
                eprintln!("{depth} levels: not checked, the system allows {made}");
                continue;
            }
            // The folder with `depth` levels at and below it.
            let from = tree.levels[made - depth].clone();
            let sources = std::thread::Builder::new()
                .stack_size(WINDOWS_MAIN_THREAD_STACK)
                .spawn(move || discover(&from))
                .expect("thread spawns")
                .join()
                .expect("the walk finishes")
                .expect("discoverable");
            assert_eq!(sources.files, [format!("{}a.py", "d/".repeat(depth - 1))]);
            assert!(sources.unlistable.is_empty(), "{depth} levels");
        }
    }

    /// The order a recursive walk enters them in, which the log shows.
    #[test]
    fn a_folder_is_listed_with_all_below_it_before_the_next() {
        let tree = Tree::new(
            "order",
            &["a/b/c/x.py", "a/d/x.py", "e/f/x.py", "g/x.py", "y.py"],
        );
        let mut out = discover(&tree.0).expect("discoverable");
        out.files.clear();
        walk(&tree.0, &mut out).expect("walks");
        let folders: Vec<&str> = out
            .files
            .iter()
            .filter_map(|f| f.rsplit_once('/').map(|(folder, _)| folder))
            .collect();
        // Which of two siblings is first is the file system's to say.
        let place = |folder: &str| folders.iter().position(|f| *f == folder).expect(folder);
        assert_eq!(folders.len(), 4);
        assert_eq!(place("a/b/c").abs_diff(place("a/d")), 1, "{folders:?}");
    }
}
