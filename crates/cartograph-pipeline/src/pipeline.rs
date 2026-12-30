//! The one analysis pipeline every command runs.
//!
//! # Why this module exists
//!
//! Before M09 the pipeline lived inside `match_cmd`. M09 adds two more
//! commands that need the same graph — the default summary and `trace` — and
//! three copies of "extract, compose prefixes, resolve URLs, match, build
//! edges" is three chances for them to disagree. A `trace` that walked a graph
//! built slightly differently from the one `match` reported would be worse
//! than no `trace` at all: the two would contradict each other and neither
//! would be wrong on its face.
//!
//! So the pipeline is here, once, and the commands differ only in how they
//! *render* what it produced. Nothing in this module decides a relationship;
//! every decision is made by `cartograph-resolver` and every edge by
//! `cartograph-graph`. The CLI composes library calls and holds no analysis
//! logic of its own.

use std::collections::HashSet;
use std::io::IsTerminal;
use std::path::Path;

use cartograph_core::EdgeId;

use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::{FileAnalysis, ParseStatus, SourceLanguage};
use cartograph_resolver::{
    AxiosBases, HandlerIndex, MatchResult, MatchStatus, ModuleIndex, OrmAnalysis, ProjectConfig,
    RouteIndex, RouterIndex, UrlConfIndex, UrlValueIndex, add_client_call_edges,
    add_edge_for_match_with, add_orm_edges, add_python_call_edges, collect_exported_constants,
    match_client, normalize_client_call, normalize_route_declaration, resolve_url,
    scope_for_file_in, with_composed_prefix, with_resolved_url,
};
use serde::Serialize;

use crate::absence::{Declarations, UnreadRouters};
use crate::discovery;
use crate::error::{CliError, ErrorCode};
use crate::exclude_tests::is_test;
use crate::exclude_tests::{self, TestExclusion};
use crate::incremental::IncrementalState;
use crate::refused::Endpoint;
use crate::test_path::{self, TestClass};
use crate::unproved::ClassUses;
use crate::unread::Unread;
use crate::unsupported::UnsupportedFiles;

/// Progress is reported once every this many files.
///
/// A fixed count rather than a time interval: a wall-clock trigger would make
/// the stderr stream differ between two runs over the same repository, and
/// "deterministic behaviour" includes the parts a human reads.
const PROGRESS_EVERY: usize = 250;

/// Below this many files an analysis finishes before a progress line would
/// help, so none is printed.
const PROGRESS_THRESHOLD: usize = 500;

/// What was analysed, named without leaking where it lives on this machine.
///
/// The absolute path is deliberately absent from every serialised form. A
/// graph is a set of facts about a repository, and `/Volumes/<name>/...`
/// is a fact about the laptop that ran the analysis (PART 12, RULE 015).
#[derive(Debug, Clone, Serialize)]
pub struct Repository {
    /// The final component of the analysed path — the repository's own name.
    pub name: String,
    /// The path exactly as the user typed it, when that is already relative.
    ///
    /// `.` and `../sibling` are safe to echo back and are what the user
    /// recognises. A rooted path — absolute, or Windows drive-less such as
    /// `\rooted\secret` — is replaced by `<absolute>` rather than reproduced.
    pub requested: String,
    /// Directories named `build`, `dist`, `coverage` or `target` that were
    /// not analysed, repository-relative and sorted. Such a directory is read
    /// only when `__init__.py`, or a TypeScript file that is not a declaration
    /// and has no compiled JavaScript of the same name beside it, sits directly
    /// inside it, and no pip `*.dist-info` directory does
    /// ([`discovery::SKIP_RULE`]). Always present, and empty when nothing was
    /// skipped, so a consumer reads one field unconditionally.
    pub skipped_directories: Vec<String>,
    /// Directories named `build`, `dist`, `coverage` or `target` that were
    /// analysed because they hold source under the same rule,
    /// repository-relative and sorted. Reported as well, because the rule
    /// reads what a directory holds, not how it was made: a stale copy of the
    /// project's source in `build/` is read, and its routes and models give
    /// edges into the copy. Always present, and empty when none was read.
    pub read_build_named_directories: Vec<String>,
}

/// The analysed repository's own name.
///
/// Deliberately not the path: an absolute path names this machine, and a
/// serialised graph is a set of facts about a repository (PART 12, RULE 015).
/// Shared by every command so they cannot name the same repository
/// differently.
pub fn repository_name(requested: &Path, root: &Path) -> String {
    root.canonicalize()
        .ok()
        .as_deref()
        .and_then(Path::file_name)
        .or_else(|| root.file_name())
        .or_else(|| requested.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("repository")
        .to_owned()
}

impl Repository {
    /// Derives the repository identity from the requested path and what
    /// discovery found under it.
    ///
    /// Public so every command names a repository the same way. The schema
    /// conformance tests caught `parse` emitting a bare string here while the
    /// summary emitted an object — two shapes for one field is how a contract
    /// quietly breaks.
    #[must_use]
    pub fn describe(requested: &Path, sources: &discovery::Sources) -> Self {
        let name = repository_name(requested, &sources.root);

        let requested = if discovery::is_rooted(requested) {
            // Never reproduced: a rooted path names this machine. Rooted
            // rather than absolute because a Windows `\rooted\secret` is not
            // `is_absolute()` — see `discovery::is_rooted`.
            "<absolute>".to_owned()
        } else {
            requested.to_string_lossy().replace('\\', "/")
        };

        Self {
            name,
            requested,
            skipped_directories: sources.skipped.clone(),
            read_build_named_directories: sources.read_build_named.clone(),
        }
    }
}

/// Counts describing what a run found.
///
/// Field names use the vocabulary the summary prints, and that vocabulary is
/// chosen carefully: `observed` for what the source says, `resolved` for what
/// the resolver determined, `refused` for what it declined to claim. Nothing
/// here is called "verified".
#[derive(Debug, Default, Clone, Serialize)]
pub struct Totals {
    /// Files opened and parsed.
    pub files: usize,
    /// Files parsed with no diagnostics at all.
    pub files_clean: usize,
    /// Files that produced at least one diagnostic, whether or not parsing
    /// then failed. Counted independently of the status buckets: a file can
    /// both fail and explain why, and reporting "4 diagnostics across 2 files"
    /// when four files each produced one is simply false.
    pub files_with_diagnostics: usize,
    /// Files that could not be parsed. Analysis continued without them.
    pub files_failed: usize,
    /// Declared symbols across every parsed file.
    pub symbols: usize,
    /// Route declarations observed in source.
    pub routes: usize,
    /// Routes whose served path was composed from enclosing router prefixes.
    pub routes_composed: usize,
    /// Routes excluded from matching because their mount is unresolved.
    pub unresolved_mounts: usize,
    /// Syntactically HTTP-looking call sites observed in source.
    pub http_observations: usize,
    /// Client observations matched exactly.
    pub exact: usize,
    /// Client observations matched strongly.
    pub strong: usize,
    /// Client observations with rival candidates and therefore no edge.
    pub ambiguous: usize,
    /// Client observations with no candidate route at all.
    pub no_match: usize,
    /// Client observations that could not be linked safely: not comparable,
    /// or the route they fit not known to be served there.
    pub unsupported: usize,
    /// Dynamic URLs the evaluator fully determined.
    pub dynamic_resolved: usize,
    /// Dynamic URLs partly determined, with the gaps kept explicit.
    pub dynamic_partial: usize,
    /// ORM models discovered.
    pub orm_models: usize,
    /// ORM models that resolved to a table.
    pub orm_tables: usize,
    /// Model names claimed by more than one class, which resolve to nothing.
    pub orm_ambiguous: usize,
    /// Nodes in the produced graph.
    pub nodes: usize,
    /// Edges in the produced graph.
    pub edges: usize,
    /// `HttpCall` edges, the HTTP boundary crossings.
    pub http_call_edges: usize,
    /// Subset originating in conventionally named test files or directories.
    pub test_path_http_edges: usize,
    /// `Call` edges into a function that issues a request.
    pub client_call_edges: usize,
    /// `OrmAccess` and `Queries` edges.
    pub orm_edges: usize,
    /// Edges whose source and target are in different languages.
    pub cross_language_edges: usize,
    /// Parse diagnostics across every file.
    pub diagnostics: usize,
}

impl Totals {
    /// Observations the resolver declined to turn into an edge.
    ///
    /// Named "refused" rather than "failed" because declining is the designed
    /// behaviour: an ambiguous or unsupported observation produces no edge on
    /// purpose, and counting it as a failure would invert the product's
    /// priorities.
    #[must_use]
    pub fn refused(&self) -> usize {
        self.ambiguous + self.no_match + self.unsupported
    }
}

/// One parse problem, with the file it belongs to.
#[derive(Debug, Clone, Serialize)]
pub struct FileDiagnostic {
    /// Repository-relative path.
    pub file: String,
    /// `error` or `warning`.
    pub severity: String,
    /// Structural classification.
    pub kind: String,
    /// Structural description. Never source text (RULE 015).
    pub message: String,
    /// Line, when the problem has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// Languages seen, and how many files of each.
#[derive(Debug, Default, Clone, Serialize)]
pub struct Languages {
    /// `.ts`, `.mts`, `.cts`.
    pub typescript: usize,
    /// `.tsx`.
    pub tsx: usize,
    /// `.py`, `.pyi`.
    pub python: usize,
}

impl Languages {
    /// The languages actually present, for display.
    #[must_use]
    pub fn present(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.typescript > 0 {
            names.push(format!("TypeScript ({})", self.typescript));
        }
        if self.tsx > 0 {
            names.push(format!("TSX ({})", self.tsx));
        }
        if self.python > 0 {
            names.push(format!("Python ({})", self.python));
        }
        names
    }
}

/// One file the analysis read: discovered, then opened by the parser.
///
/// Every field is the parser's own classification, copied rather than
/// re-derived, so the inventory cannot disagree with what was analysed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFile {
    /// Repository-relative path, forward slashes — the parser's own path,
    /// the same string node locations and diagnostics carry.
    pub path: String,
    /// The language the parser read the file as. Its family, for anything
    /// that groups TypeScript with TSX, is [`ReadFile::family`] — the one
    /// definition, [`crate::map::language_family`].
    pub language: SourceLanguage,
    /// How far parsing got, exactly as the parser reported it. `Failed`
    /// covers an unreadable file, a file that is not UTF-8, and a grammar that
    /// returned no tree; the reason is the file's diagnostic.
    pub status: ParseStatus,
    /// The file's class under [`crate::test_path::TEST_PATH_RULE`], computed
    /// once from `path` so nothing downstream classifies it again. Never
    /// `Unknown`: every read file has a path.
    pub test: TestClass,
}

impl ReadFile {
    /// `"ts"`, `"py"` or `"other"`, by [`crate::map::language_family`].
    #[must_use]
    pub fn family(&self) -> &'static str {
        crate::map::language_family(self.language)
    }
}

/// Everything one run produced.
pub struct Analysis {
    /// What was analysed.
    pub repository: Repository,
    /// Counts.
    pub totals: Totals,
    /// Files per language.
    pub languages: Languages,
    /// Every match decision, including the refusals.
    pub results: Vec<MatchResult>,
    /// Every backend route a request can be compared with, and the node one to
    /// it ends at. Read through [`Analysis::refused_where`].
    pub endpoints: Vec<Endpoint>,
    /// The ORM layer.
    pub orm: OrmAnalysis,
    /// The graph itself. The deliverable; the decisions above are the
    /// reasoning that produced it.
    pub graph: ArchitectureGraph,
    /// Parse problems, in file order.
    pub diagnostics: Vec<FileDiagnostic>,
    /// Every file discovery found and the analysis read: repository-relative,
    /// sorted, with forward slashes. `diff` asks it whether a directory one
    /// tree skipped was read in the other.
    pub files: Vec<String>,
    /// Every file discovery returned and the parser opened, failed files
    /// included, in discovery's (sorted) order, with its language, parse
    /// status and test class. One entry per file counted in `totals.files`,
    /// so the two always agree. `files` holds the same paths alone.
    ///
    /// Internal analysis fact for the Architecture Overview (ADR-0025, R-1).
    /// Not serialised: no client payload changes because it exists.
    pub read_files: Vec<ReadFile>,
    /// Project-boundary manifests (`manifest-path/1`) found by the same walk
    /// that found the files. Paths only; no manifest is ever opened.
    pub manifests: discovery::ManifestInventory,
    /// Wall-clock time for extraction, resolution and graph construction.
    pub elapsed: std::time::Duration,
    /// What `--exclude-tests` left out, when it was asked for: `None` from
    /// [`run`], `Some` from [`run_excluding_tests`], even when nothing matched.
    /// Everything above already describes the filtered analysis.
    pub test_exclusion: Option<TestExclusion>,
    /// Repository-relative directories below the root that could not be
    /// listed, sorted (#198). Nothing in them was read, so a route, model or
    /// caller there is missing from everything above; each is also a
    /// [`UNLISTABLE_DIRECTORY`] diagnostic, and `--strict` fails on them as
    /// it does on a file that could not be read.
    pub unlistable_directories: Vec<String>,
    /// Repository-relative paths of the source files, and of the directories
    /// that hold or may hold one, whose own name is not valid UTF-8, sorted
    /// (#271); see [`discovery::Sources::non_utf8`]. Nothing in them was read,
    /// each is also a [`NON_UTF8_NAME`] diagnostic, and `--strict` fails on
    /// them.
    pub non_utf8_names: Vec<String>,
    /// How many files in a language Cartograph does not read were found, by
    /// extension (#303). Not a partial analysis: `--strict` passes them.
    pub unsupported: UnsupportedFiles,
    /// The names the source declares, in the graph or not. Read through
    /// [`Analysis::why_absent`].
    pub declarations: Declarations,
    /// Where a Django REST Framework router is given views (#320). Its routes
    /// are not read, so a request to one is a `no-match`.
    pub unread_routers: UnreadRouters,
    /// Which functions name a class no access resolves to. Read through
    /// [`Analysis::why_unproved`].
    pub class_uses: ClassUses,
}

impl Analysis {
    /// Whether something found under the path was not read: a file that could
    /// not be parsed at all, a directory that could not be listed, or source
    /// under a name that is not valid UTF-8.
    ///
    /// The graph is then missing whatever that held, so a result that finds
    /// nothing is not a finding, and `--strict` exits non-zero.
    #[must_use]
    pub fn is_partial(&self) -> bool {
        !self.unread().is_empty()
    }

    /// What was found under the path and not read, by path.
    #[must_use]
    pub fn unread(&self) -> Unread {
        Unread {
            files: self
                .read_files
                .iter()
                .filter(|file| file.status == ParseStatus::Failed)
                .map(|file| file.path.clone())
                .collect(),
            unlistable: self.unlistable_directories.clone(),
            non_utf8: self.non_utf8_names.clone(),
        }
    }
}

/// How a run should behave while it works.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Suppress progress output. Set for `--json`, where stderr noise is
    /// unwanted and stdout must stay pure.
    pub quiet: bool,
}

/// Runs the full pipeline over `path`.
///
/// # Errors
///
/// [`ErrorCode::InvalidPath`] when the path cannot be used,
/// [`ErrorCode::NoSupportedSources`] when it holds nothing to analyse, and
/// [`ErrorCode::AnalysisFailed`] when extraction itself breaks.
pub fn run(path: &Path, options: Options) -> Result<Analysis, CliError> {
    // A clean run is an incremental run against an empty cache. Deliberately
    // the same code path: two implementations of "analyse a repository" is how
    // `incremental == clean` would quietly stop being true (M10).
    run_with_cache(path, options, &mut IncrementalState::new())
}

/// Runs the full pipeline over `path`, then leaves out what test code
/// asserts: every edge whose source is in a test path under `path-test/1`,
/// and what goes with it (#164). See [`crate::exclude_tests`] for exactly
/// what that is.
///
/// The same analysis as [`run`] until the graph is built, so the two cannot
/// disagree about anything but the filter. Every count, the graph and the
/// decision list describe the filtered result, and
/// [`Analysis::test_exclusion`] says what was left out.
///
/// # Errors
///
/// The same conditions as [`run`].
pub fn run_excluding_tests(path: &Path, options: Options) -> Result<Analysis, CliError> {
    analyse(path, options, &mut IncrementalState::new(), true)
}

/// Runs the pipeline, reusing per-file facts that are still valid.
///
/// Identical to [`run`] except that unchanged files are not reparsed. Every
/// derived fact — imports, routes, matches, ORM relationships, edges — is
/// still recomputed from the full analyses set, so the result cannot differ
/// from a clean run; see `docs/development/incremental-engine.md`.
///
/// # Errors
///
/// The same conditions as [`run`].
pub fn run_with_cache(
    path: &Path,
    options: Options,
    state: &mut IncrementalState,
) -> Result<Analysis, CliError> {
    analyse(path, options, state, false)
}

fn load_grammars() -> Result<Analyzer, CliError> {
    Analyzer::new().map_err(|error| {
        CliError::new(
            ErrorCode::AnalysisFailed,
            "the TypeScript, TSX and Python grammars could not be loaded",
        )
        .with_hint(format!("underlying cause: {error}"))
    })
}

/// How much of the last run the cache saved.
fn log_cache_use(state: &IncrementalState) {
    // M10 instrumentation. Counts only — never a file's contents, and never a
    // path beyond the repository-relative ones already in the fact model. Not
    // a CLI contract: this is behind `-v` for correctness and performance work
    // on the cache, and nothing parses it.
    let parse_stats = state.facts.stats();
    tracing::debug!(
        files_seen = parse_stats.seen,
        files_reused = parse_stats.reused,
        files_parsed = parse_stats.parsed,
        entries_evicted = parse_stats.evicted,
        cached_entries = state.facts.len(),
        "parse cache"
    );
}

fn analyse(
    path: &Path,
    options: Options,
    state: &mut IncrementalState,
    exclude_tests: bool,
) -> Result<Analysis, CliError> {
    let sources = discovery::discover(path)?;
    let repository = Repository::describe(path, &sources);
    let discovery::Sources {
        root,
        files,
        manifests,
        unlistable,
        non_utf8,
        javascript,
        module_config,
        unsupported,
        ..
    } = sources;
    let unsupported = UnsupportedFiles::count(&unsupported, &files);

    // The files that fail to parse are known only once they are read.
    let passed_over = Unread {
        files: Vec::new(),
        unlistable,
        non_utf8,
    };
    if files.is_empty() {
        return Err(no_sources(&repository, &passed_over, &unsupported));
    }

    let mut analyzer = load_grammars()?;

    let started = std::time::Instant::now();
    let progress =
        !options.quiet && files.len() >= PROGRESS_THRESHOLD && std::io::stderr().is_terminal();

    // Every file is analysed before any URL is resolved: dynamic resolution
    // needs the whole project's exported constants to follow an import.
    //
    // A per-file problem is a diagnostic on the FileAnalysis, not a reason to
    // abandon the repository; only an unexpected analyser fault errors here.
    let total = files.len();
    let analyses = state
        .facts
        .analyze(&mut analyzer, &root, &files, |index| {
            if progress && index > 0 && index % PROGRESS_EVERY == 0 {
                eprintln!("  analysing… {index}/{total} files");
            }
        })
        .map_err(|error| {
            CliError::new(
                ErrorCode::AnalysisFailed,
                "analysis failed while reading a file",
            )
            .with_hint(format!("underlying cause: {error}"))
        })?;
    if progress {
        eprintln!("  analysing… {total}/{total} files");
    }

    log_cache_use(state);

    let Resolved {
        mut graph,
        mut results,
        endpoints,
        mut orm,
        mut totals,
        url_evaluations,
        client_call_edges,
    } = resolve(
        &analyses,
        &javascript,
        read_project_config(root.clone(), module_config),
        Some(state),
    )?;
    let (languages, mut diagnostics) = tally_files(&analyses, &mut totals);
    unread_diagnostics(&passed_over, &mut diagnostics, &mut totals);
    // After the tally, which counts every observation read, so the filter can
    // take back the ones it leaves out; before `finish_totals`, which then
    // counts the filtered graph exactly as it counts a full one.
    let test_exclusion = exclude_tests.then(|| {
        exclude_tests_from(
            &mut graph,
            &mut results,
            &url_evaluations,
            &client_call_edges,
            &mut orm,
            &mut totals,
        )
    });
    finish_totals(&mut totals, &graph, &analyses);
    let read = read_files(&analyses);
    let declarations = Declarations::of(&analyses);
    let unread_routers = UnreadRouters::of(&analyses, exclude_tests);
    let class_uses = ClassUses::of(&analyses, &orm);

    Ok(Analysis {
        repository,
        totals,
        languages,
        results,
        endpoints,
        orm,
        graph,
        diagnostics,
        files,
        read_files: read,
        manifests,
        elapsed: started.elapsed(),
        test_exclusion,
        unlistable_directories: passed_over.unlistable,
        non_utf8_names: passed_over.non_utf8,
        unsupported,
        declarations,
        unread_routers,
        class_uses,
    })
}

/// The error for a path that holds nothing to analyse.
fn no_sources(
    repository: &Repository,
    passed_over: &Unread,
    unsupported: &UnsupportedFiles,
) -> CliError {
    CliError::new(
        ErrorCode::NoSupportedSources,
        format!(
            "no TypeScript, TSX or Python source files were found under `{}`",
            repository.requested
        ),
    )
    .with_hint(discovery::no_sources_hint(
        &repository.skipped_directories,
        passed_over,
        unsupported,
    ))
}

/// Applies `--exclude-tests` to a resolved analysis.
///
/// The graph's part is [`exclude_tests::exclude_test_sources`]. What is here
/// is the pipeline's own bookkeeping: the decisions and ORM accesses observed
/// in a test path, and every count that described them, so no total reports
/// something the filtered analysis does not contain.
fn exclude_tests_from(
    graph: &mut ArchitectureGraph,
    results: &mut Vec<MatchResult>,
    url_evaluations: &[UrlEvaluation],
    client_call_edges: &HashSet<EdgeId>,
    orm: &mut OrmAnalysis,
    totals: &mut Totals,
) -> TestExclusion {
    let mut exclusion = TestExclusion::none();
    exclude_tests::exclude_test_sources(graph, client_call_edges, &mut exclusion);
    totals.http_call_edges -= exclusion.http_call_edges;
    totals.client_call_edges -= exclusion.client_call_edges;
    totals.orm_edges -= exclusion.orm_edges;

    // One evaluation per client observation, in the order the decisions were
    // made, so the two are read together.
    debug_assert_eq!(results.len(), url_evaluations.len());
    let mut evaluations = url_evaluations.iter();
    results.retain(|result| {
        let evaluation = evaluations.next().copied().unwrap_or(UrlEvaluation::None);
        let file = &result.client.provenance.file;
        if !exclude_tests::is_test(file) {
            return true;
        }
        exclusion.client_calls += 1;
        totals.http_observations -= 1;
        match result.status {
            MatchStatus::Exact => totals.exact -= 1,
            MatchStatus::Strong => totals.strong -= 1,
            MatchStatus::Ambiguous => totals.ambiguous -= 1,
            MatchStatus::NoMatch => totals.no_match -= 1,
            MatchStatus::Unsupported => totals.unsupported -= 1,
            _ => {}
        }
        match evaluation {
            UrlEvaluation::Full => totals.dynamic_resolved -= 1,
            UrlEvaluation::Partial => totals.dynamic_partial -= 1,
            UrlEvaluation::None => {}
        }
        // Counted only for a decision that produced an edge, as `resolve`
        // counted it.
        if result.accepted().is_some() && is_test_path(file) {
            totals.test_path_http_edges -= 1;
        }
        false
    });

    orm.accesses
        .retain(|access| !exclude_tests::is_test(&access.file));
    exclusion
}

fn collect_routes(
    analysis: &FileAnalysis,
    routers: &RouterIndex,
    urlconfs: &UrlConfIndex,
    backend: &mut Vec<cartograph_resolver::CanonicalRoute>,
    totals: &mut Totals,
) {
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
    for (route, mount) in served {
        if mount.is_some_and(|m| m.known().is_none()) {
            totals.unresolved_mounts += 1;
            let conditional = routers
                .conditional_prefix_for_route(&analysis.path, route)
                .and_then(|m| with_composed_prefix(route, m));
            let mut candidate = normalize_route_declaration(
                conditional.as_ref().unwrap_or(route),
                &analysis.path,
                analysis.language,
            );
            candidate
                .notes
                .push(cartograph_resolver::NormalizationNote::MountPrefixUnknown);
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
        backend.push(urlconfs.mark_unknown_prefix(
            &analysis.path,
            route,
            normalize_route_declaration(
                composed.as_ref().unwrap_or(route),
                &analysis.path,
                analysis.language,
            ),
        ));
    }
}

fn collect_clients<'a>(
    analysis: &'a FileAnalysis,
    modules: &ModuleIndex<'_>,
    (axios, urls, bases, senders, wrappers): (
        &AxiosOf<'a>,
        &UrlValueIndex<'a>,
        &cartograph_resolver::ClientBases<'_>,
        &cartograph_resolver::Senders,
        &cartograph_resolver::Wrappers,
    ),
    scope: &cartograph_resolver::Scope,
    clients: &mut Vec<cartograph_resolver::CanonicalRoute>,
    url_evaluations: &mut Vec<UrlEvaluation>,
    totals: &mut Totals,
) {
    let in_tests = axios.in_tests.contains(analysis.path.as_str());
    let axios = axios.of(&analysis.path);
    for call in &analysis.http_calls {
        if bases.is_no_request(analysis, call) {
            continue;
        }
        let from_enum = cartograph_resolver::dynamic::resolve_enum_url(call, analysis, modules);
        let enum_path = from_enum.is_some();
        let resolved = from_enum
            .or_else(|| urls.resolve(call, analysis, scope, in_tests))
            .or_else(|| resolve_url(call, analysis, scope));
        let evaluation = match &resolved {
            Some(r) if r.is_fully_known() => UrlEvaluation::Full,
            Some(_) => UrlEvaluation::Partial,
            None => UrlEvaluation::None,
        };
        match evaluation {
            UrlEvaluation::Full => totals.dynamic_resolved += 1,
            UrlEvaluation::Partial => totals.dynamic_partial += 1,
            UrlEvaluation::None => {}
        }
        url_evaluations.push(evaluation);
        let mut effective = resolved
            .as_ref()
            .map_or_else(|| call.clone(), |r| with_resolved_url(call, r));
        // The global `fetch` sends a GET unless it is told otherwise, and a URL
        // read as text is a string, however the call writes it (#343).
        if effective.request_context.is_none()
            && analysis.url_values.sends_get(call.span)
            && cartograph_resolver::url_values::is_text(&effective.url)
        {
            effective.request_context =
                Some(cartograph_parser::model::RequestContext::FetchWithoutMethod);
        }
        // An axios base another module decides: an imported instance's, or
        // one some module may change (#175). What that says of a request, that
        // it has no base included, is final. What nothing axios says may be
        // on any other client's base (#247, #248).
        if effective.request_context
            == Some(cartograph_parser::model::RequestContext::SenderUnknown)
            && !senders.is_unknown(&analysis.path, call)
        {
            effective.request_context = None;
        }
        if let Some(context) = axios.context(analysis, call) {
            effective.request_context = context;
        } else if effective.request_context.is_none() {
            effective.request_context = bases
                .context(analysis, call, &effective.url)
                // The project's own client says nothing of a base, and may
                // still put one before the path (#316).
                .or_else(|| {
                    wrappers
                        .rebase(&analysis.path, call)
                        .then_some(cartograph_parser::model::RequestContext::WrapperRebases)
                });
        }
        let mut normalized = normalize_client_call(&effective, &analysis.path, analysis.language);
        if enum_path {
            normalized
                .notes
                .push(cartograph_resolver::NormalizationNote::EnumUrlBuilder);
        }
        clients.push(normalized);
    }
}

/// The axios bases of the application's requests, and of those tests make.
///
/// What a test does to an instance, such as wrapping it in a mock, holds when
/// the tests run, and changes no request of the application's (#310). A file
/// the application imports is not one of them, whatever its folder is called.
struct AxiosOf<'a> {
    in_tests: HashSet<&'a str>,
    application: AxiosBases<'a>,
    /// `None` when no test changes anything.
    tests: Option<AxiosBases<'a>>,
}

impl<'a> AxiosOf<'a> {
    fn build(analyses: &'a [FileAnalysis], modules: &'a ModuleIndex<'a>) -> Self {
        let changes_one = |file: &FileAnalysis| {
            !file.axios.unsettled.is_empty()
                || file.axios.library_unsettled
                || !file.receivers.writes.is_empty()
        };
        let in_tests = in_tests_only(analyses, modules);
        let mut files = analyses.iter();
        Self {
            application: AxiosBases::build_without(analyses, modules, &|path| {
                in_tests.contains(path)
            }),
            tests: files
                .any(|file| changes_one(file) && in_tests.contains(file.path.as_str()))
                .then(|| AxiosBases::build(analyses, modules)),
            in_tests,
        }
    }

    /// The bases that hold for requests in the file at `path`.
    fn of(&self, path: &str) -> &AxiosBases<'a> {
        match &self.tests {
            Some(tests) if self.in_tests.contains(path) => tests,
            _ => &self.application,
        }
    }
}

/// The TypeScript test files no other file leads to by its imports.
fn in_tests_only<'a>(analyses: &'a [FileAnalysis], modules: &ModuleIndex<'a>) -> HashSet<&'a str> {
    let is_script = |file: &&FileAnalysis| !cartograph_resolver::imports::is_python(file);
    let (tests, mut leading): (Vec<_>, Vec<_>) = analyses
        .iter()
        .filter(is_script)
        .partition(|file| is_test(&file.path));
    let mut in_tests: HashSet<&str> = tests.iter().map(|file| file.path.as_str()).collect();
    while let Some(file) = leading.pop() {
        if in_tests.is_empty() {
            break;
        }
        for import in &file.imports {
            let Some(imported) = modules.imported_module(file, &import.specifier) else {
                continue;
            };
            if in_tests.remove(imported.path.as_str()) {
                leading.push(imported);
            }
        }
    }
    in_tests
}

/// The read-file inventory: one entry per analysed file.
///
/// Built from the same slice `tally_files` counts into `Totals.files`, so the
/// inventory and the total cannot drift apart. The analyser returns one
/// analysis per discovered file or fails the whole run, so a file discovery
/// returned is either here or the run produced nothing.
fn read_files(analyses: &[FileAnalysis]) -> Vec<ReadFile> {
    analyses
        .iter()
        .map(|analysis| ReadFile {
            path: analysis.path.clone(),
            language: analysis.language,
            status: analysis.status,
            test: test_path::classify(Some(&analysis.path)),
        })
        .collect()
}

/// How far the URL evaluator got with one client call (M05), kept per call
/// so a filter that leaves a call out can take its count back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UrlEvaluation {
    /// Not evaluated: the URL was read as written.
    None,
    /// Fully determined.
    Full,
    /// Partly determined, with the gaps kept explicit.
    Partial,
}

/// What [`resolve`] produced.
struct Resolved {
    graph: ArchitectureGraph,
    results: Vec<MatchResult>,
    endpoints: Vec<Endpoint>,
    orm: OrmAnalysis,
    totals: Totals,
    /// One per client observation, in the order of `results`.
    url_evaluations: Vec<UrlEvaluation>,
    /// The `Call` edges counted as `client_call_edges`. Nothing on an edge
    /// tells them from the other `Call` edges, so they are named here.
    client_call_edges: HashSet<EdgeId>,
}

/// Reads the files that say what the project's imports name (#249) and what its
/// Next.js applications serve (#325), when called.
///
/// Read again on every run that needs them, like the list of files itself: they decide only
/// resolution, which no cache holds. One that cannot be read is passed on as
/// such, so what it would have said is unknown rather than absent.
fn read_project_config(
    root: std::path::PathBuf,
    files: Vec<String>,
) -> impl FnOnce() -> ProjectConfig + 'static {
    move || {
        ProjectConfig::build(files.into_iter().map(|path| {
            let contents = std::fs::read_to_string(root.join(&path)).ok();
            if contents.is_none() {
                tracing::warn!(file = %path, "module configuration cannot be read");
            }
            (path, contents)
        }))
    }
}

fn count_decision(totals: &mut Totals, result: &MatchResult) {
    match result.status {
        MatchStatus::Exact => totals.exact += 1,
        MatchStatus::Strong => totals.strong += 1,
        MatchStatus::Ambiguous => totals.ambiguous += 1,
        MatchStatus::NoMatch => totals.no_match += 1,
        MatchStatus::Unsupported => totals.unsupported += 1,
        _ => {}
    }
}

/// Resolution and graph construction — the part that decides nothing itself.
///
/// `javascript` is the JavaScript files discovery passed, which are never
/// analysed but decide whether an import naming one reaches its `TypeScript`
/// source (#221) and may be route files of a Next.js application (#325).
/// `config` is what the project's module configuration says of an import that is
/// not relative (#249) and of such an application, read only when one of the two
/// has to be decided.
fn resolve(
    analyses: &[FileAnalysis],
    javascript: &[String],
    config: impl FnOnce() -> ProjectConfig + 'static,
    state: Option<&mut IncrementalState>,
) -> Result<Resolved, CliError> {
    let mut totals = Totals::default();
    let exported = collect_exported_constants(analyses);
    // A route's served path is not the path its decorator states: the router
    // it is registered on may carry a prefix, and that router may itself be
    // included in another.
    let modules = ModuleIndex::build(analyses)
        .with_javascript_files(javascript.iter().cloned())
        .with_project_config(config);
    let routers = RouterIndex::build(analyses, &modules);
    // A Django URL-conf entry has no receiver; what mounts it is an
    // `include(...)` or a spread elsewhere.
    let urlconfs = UrlConfIndex::build(analyses, &modules);
    // A URL-conf entry names its view by reference; the view is declared
    // elsewhere, and the edge must end at the declaration (T-002).
    let handlers = HandlerIndex::build(analyses, &modules);
    // An axios base may be decided by another module: an imported instance,
    // or a write to one's defaults elsewhere (#175).
    let axios = AxiosOf::build(analyses, &modules);
    // A URL may be a constant or a member of an object another module declares,
    // and may change (#343).
    let urls = UrlValueIndex::build(analyses, &modules, &|path| axios.in_tests.contains(path));
    // And so may any other client's: `httpx.Client(base_url=…)` in a factory
    // or a fixture, `createClient({ baseUrl })` in a shared module.
    let bases = cartograph_resolver::ClientBases::build(analyses, &modules, &exported);
    // A request described to a function that is not known to send it, until
    // the function's own code shows that it does (#300).
    let senders = cartograph_resolver::Senders::build(analyses, &axios.application, &bases);
    // And one on the project's own client may be sent to another path than it
    // states (#316).
    let wrappers = cartograph_resolver::Wrappers::build(analyses, &modules);

    let mut backend = Vec::new();
    let mut clients = Vec::new();
    let mut url_evaluations = Vec::new();

    for analysis in analyses {
        let scope = scope_for_file_in(analysis, &exported, &modules);

        collect_routes(analysis, &routers, &urlconfs, &mut backend, &mut totals);
        collect_clients(
            analysis,
            &modules,
            (&axios, &urls, &bases, &senders, &wrappers),
            &scope,
            &mut clients,
            &mut url_evaluations,
            &mut totals,
        );
    }

    totals.http_observations = clients.len();

    let index = RouteIndex::build(backend);
    let endpoints = index
        .routes()
        .map(|route| Endpoint::of(route, &handlers))
        .collect();
    let results = decide(&clients, &index, &modules);

    // Edges are built only from accepted matches; the graph is the product of
    // the decisions, never an input to them.
    let mut graph = ArchitectureGraph::new();
    for result in &results {
        count_decision(&mut totals, result);
        if add_edge_for_match_with(&mut graph, result, None, &handlers)
            .map_err(|e| graph_failure(&e))?
            .is_some()
        {
            totals.http_call_edges += 1;
            totals.test_path_http_edges +=
                usize::from(is_test_path(&result.client.provenance.file));
        }
    }

    // The client wrapper stays on the path: a component calls a generated
    // client function, and that function issues the request (ADR-0012).
    let before: HashSet<EdgeId> = graph.edges().map(cartograph_core::Edge::id).collect();
    totals.client_call_edges =
        add_client_call_edges(&mut graph, analyses, &modules, &senders, None)
            .map_err(|e| graph_failure(&e))?;
    let client_call_edges: HashSet<EdgeId> = graph
        .edges()
        .map(cartograph_core::Edge::id)
        .filter(|id| !before.contains(id))
        .collect();

    // Stage C is the only resolution stage with a proven dependency identity,
    // so it is the only one that reads a cache. Everything else in this
    // function is still recomputed in full.
    let orm = match state {
        Some(state) => {
            let identities = state.facts.identities();
            // A failed Stage C update publishes nothing, and the whole run
            // fails with it. Returning the previous generation here would
            // present an analysis of the *old* repository state as the answer
            // for the new one — the precise failure this path exists to
            // prevent.
            OrmAnalysis::build_cached(analyses, &mut state.accesses, &identities).map_err(
                |error| {
                    CliError::new(
                        ErrorCode::AnalysisFailed,
                        "the incremental update failed and was abandoned",
                    )
                    .with_hint(format!(
                        "underlying cause: {error}; the previous analysis was left \
                         untouched and no result is reported for the current state"
                    ))
                },
            )?
        }
        None => OrmAnalysis::build(analyses),
    };
    totals.orm_models = orm.models.len();
    totals.orm_tables = orm
        .models
        .values()
        .filter(|m| m.table.name().is_some())
        .count();
    totals.orm_ambiguous = orm.ambiguous.len();
    totals.orm_edges = add_orm_edges(&mut graph, &orm, None).map_err(|e| graph_failure(&e))?;

    // A view that queries a model through a helper reaches it through a
    // `Call` edge into the helper (issue #163). Not a separate total: the
    // published counts are frozen, and the graph's own edge count holds it.
    add_python_call_edges(&mut graph, analyses, &modules, &orm, None)
        .map_err(|e| graph_failure(&e))?;
    Ok(Resolved {
        graph,
        results,
        endpoints,
        orm,
        totals,
        url_evaluations,
        client_call_edges,
    })
}

/// What becomes of each request, in order.
fn decide(
    clients: &[cartograph_resolver::CanonicalRoute],
    routes: &RouteIndex,
    modules: &ModuleIndex<'_>,
) -> Vec<MatchResult> {
    // What a Next.js application answers itself does not reach a Python route
    // with the same path (#325).
    let front_end = cartograph_resolver::FrontEndRoutes::build(modules);
    clients
        .iter()
        .map(|client| front_end.refuse(match_client(client, routes)))
        .collect()
}

pub use cartograph_resolver::routers::is_test_path;

fn graph_failure(error: &cartograph_graph::GraphError) -> CliError {
    CliError::new(
        ErrorCode::AnalysisFailed,
        "an edge could not be added to the graph",
    )
    .with_hint(format!("underlying cause: {error}"))
}

/// Per-file counts, languages and diagnostics.
fn tally_files(analyses: &[FileAnalysis], totals: &mut Totals) -> (Languages, Vec<FileDiagnostic>) {
    let mut languages = Languages::default();
    let mut diagnostics = Vec::new();

    for analysis in analyses {
        totals.files += 1;
        totals.symbols += analysis.symbols.len();
        totals.routes += analysis.routes.len();

        match analysis.language {
            SourceLanguage::TypeScript => languages.typescript += 1,
            SourceLanguage::Tsx => languages.tsx += 1,
            SourceLanguage::Python => languages.python += 1,
            // SourceLanguage is non-exhaustive: a language added later is
            // still counted as a file, it simply has no column of its own yet.
            _ => {}
        }

        match analysis.status {
            ParseStatus::Failed => totals.files_failed += 1,
            _ if analysis.diagnostics.is_empty() => totals.files_clean += 1,
            _ => {}
        }
        if !analysis.diagnostics.is_empty() {
            totals.files_with_diagnostics += 1;
        }

        for diagnostic in &analysis.diagnostics {
            totals.diagnostics += 1;
            diagnostics.push(FileDiagnostic {
                file: analysis.path.clone(),
                severity: format!("{:?}", diagnostic.severity).to_lowercase(),
                kind: format!("{:?}", diagnostic.kind),
                message: diagnostic.message.clone(),
                line: diagnostic.span.map(|s| s.start_line),
            });
        }
    }

    (languages, diagnostics)
}

/// The diagnostic `kind` of a directory below the root that could not be
/// listed (#198). Not a parser kind: the directory was never opened, so no
/// file in it reached the parser.
pub const UNLISTABLE_DIRECTORY: &str = "UnlistableDirectory";

/// The diagnostic `kind` of a source file, or a directory that holds or may
/// hold one, whose name is not valid UTF-8 (#271). Not the parser's `NotUtf8`,
/// which is about what a file holds. The diagnostic's `file` has U+FFFD in
/// place of what is not UTF-8.
pub const NON_UTF8_NAME: &str = "NonUtf8Name";

/// One warning diagnostic per path discovery found and did not read, after the
/// parse diagnostics, and counted with them.
///
/// The stderr warning `discover` logs is not enough: a `--json` consumer, or
/// a script that discards stderr, would read `no-match` for a call whose
/// route sits in such a directory as a finding, when it is only what the
/// readable part of the tree shows. The diagnostic travels in the document
/// itself, in the array every success document already has, so no field is
/// added. Counted in `totals.diagnostics`, which then stays the length of
/// that array; not in `files_with_diagnostics` or `files_failed`, which count
/// among the files that were opened.
fn unread_diagnostics(
    passed_over: &Unread,
    diagnostics: &mut Vec<FileDiagnostic>,
    totals: &mut Totals,
) {
    let unlistable = passed_over.unlistable.iter().map(|path| {
        (
            path,
            UNLISTABLE_DIRECTORY,
            "directory could not be listed, so nothing in it was analysed",
        )
    });
    let non_utf8 = passed_over.non_utf8.iter().map(|path| {
        (
            path,
            NON_UTF8_NAME,
            "name is not valid UTF-8, so what it holds was not analysed",
        )
    });
    for (path, kind, message) in unlistable.chain(non_utf8) {
        totals.diagnostics += 1;
        diagnostics.push(FileDiagnostic {
            file: path.clone(),
            severity: "warning".to_owned(),
            kind: kind.to_owned(),
            message: message.to_owned(),
            line: None,
        });
    }
}

/// Graph-shaped totals, computed from the graph rather than from the
/// bookkeeping that built it — so a discrepancy between the two would show.
fn finish_totals(totals: &mut Totals, graph: &ArchitectureGraph, analyses: &[FileAnalysis]) {
    totals.nodes = graph.node_count();
    totals.edges = graph.edge_count();

    let language_of: std::collections::HashMap<&str, SourceLanguage> = analyses
        .iter()
        .map(|a| (a.path.as_str(), a.language))
        .collect();

    // One definition of "cross-language", shared with MCP `map`.
    let family = crate::map::language_family;

    totals.cross_language_edges = graph
        .edges()
        .filter(|edge| {
            let source = graph
                .node(edge.source())
                .and_then(cartograph_core::Node::location);
            let target = graph
                .node(edge.target())
                .and_then(cartograph_core::Node::location);
            match (source, target) {
                (Some(s), Some(t)) => {
                    let s = language_of.get(s.file()).copied().map(family);
                    let t = language_of.get(t.file()).copied().map(family);
                    matches!((s, t), (Some(a), Some(b)) if a != b)
                }
                _ => false,
            }
        })
        .count();
}

/// Layout over graphs the real analyser produced, not over fixtures.
///
/// A fixture graph is built by the test that then checks it, so it can only
/// contain shapes the author thought of. A graph the analyser produced from a
/// real tree contains what is actually there: files at the repository root,
/// artefacts with no source location, directories holding one node and
/// directories holding many, and names nobody would have invented.
///
/// The default subject is **this repository**, which is always present, so
/// these run everywhere rather than being skipped when a corpus is missing.
/// `CARTOGRAPH_LAYOUT_REPO` points the second case at another tree; the pinned
/// benchmark corpora are the interesting subject and are opt-in because this
/// repository does not vendor them.
///
/// Nothing here mutates the tree it analyses — the analyser only reads.
#[cfg(test)]
mod layout_real_repository {
    use std::path::{Path, PathBuf};

    use cartograph_graph::layout::{LayoutParams, layout};

    use crate::pipeline::{self, Options};

    /// The repository this crate lives in.
    fn own_repository() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("the crate sits two levels below the repository root")
            .to_path_buf()
    }

    /// Analyses `root`, lays the graph out, and asserts what must hold for
    /// every real graph.
    fn check(root: &Path, label: &str) {
        let analysis = pipeline::run(root, Options { quiet: true }).expect("the tree analyses");
        let graph = &analysis.graph;

        assert!(
            graph.node_count() > 0,
            "precondition: {label} must produce a non-empty graph, or this proves nothing"
        );

        let params = LayoutParams::default();
        let result = layout(graph, &params);

        // Totality: one record per node, no duplicates, no strangers.
        assert_eq!(
            result.node_count(),
            graph.node_count(),
            "{label}: every node must receive exactly one layout record"
        );
        let mut seen = std::collections::BTreeSet::new();
        for node in &result.nodes {
            assert!(seen.insert(node.id), "{label}: {} laid out twice", node.id);
            assert!(
                graph.node(node.id).is_some(),
                "{label}: {} is not in the source graph",
                node.id
            );
        }
        for node in graph.nodes() {
            assert!(
                seen.contains(&node.id()),
                "{label}: {} received no layout record",
                node.id()
            );
        }

        // Well-formedness: finite, bounded, every cluster resolvable.
        for node in &result.nodes {
            assert!(
                node.x.is_finite() && node.y.is_finite(),
                "{label}: {} is at ({}, {})",
                node.id,
                node.x,
                node.y
            );
            assert!(
                node.x.abs() <= params.extent + 1e-9 && node.y.abs() <= params.extent + 1e-9,
                "{label}: {} escaped the extent at ({}, {})",
                node.id,
                node.x,
                node.y
            );
            assert!(
                result.clusters.iter().any(|c| c.id == node.cluster),
                "{label}: {} names a cluster outside the table",
                node.id
            );
        }

        // Every cluster is named, and every cluster is used.
        for cluster in &result.clusters {
            assert!(
                !cluster.label.is_empty(),
                "{label}: cluster {} has no name",
                cluster.id
            );
            assert!(
                result.nodes.iter().any(|n| n.cluster == cluster.id),
                "{label}: cluster {} ({}) has no members",
                cluster.id,
                cluster.label
            );
        }

        // Determinism over one graph.
        assert_eq!(
            result,
            layout(graph, &params),
            "{label}: two layouts of one graph must be identical"
        );

        // Determinism across a *second independent analysis* of the same tree.
        // The two graphs allocate their handles independently, so this is what
        // shows the geometry follows the content rather than the numbering.
        let reanalysed = pipeline::run(root, Options { quiet: true }).expect("analyses twice");
        let second = layout(&reanalysed.graph, &params);
        let first_points: Vec<(f64, f64)> = result.nodes.iter().map(|n| (n.x, n.y)).collect();
        let second_points: Vec<(f64, f64)> = second.nodes.iter().map(|n| (n.x, n.y)).collect();
        assert_eq!(
            result.clusters, second.clusters,
            "{label}: an independent analysis must produce the same clusters"
        );
        assert_eq!(
            first_points, second_points,
            "{label}: an independent analysis must produce the same positions"
        );

        println!(
            "{label}: {} nodes, {} edges -> {} positioned in {} clusters",
            graph.node_count(),
            graph.edge_count(),
            result.node_count(),
            result.cluster_count()
        );
    }

    #[test]
    fn the_cartograph_repository_lays_out() {
        check(&own_repository(), "cartograph");
    }

    #[test]
    #[ignore = "needs CARTOGRAPH_LAYOUT_REPO; the pinned corpora are not vendored here"]
    fn a_pinned_corpus_lays_out() {
        let path = cartograph_testkit::required_env("CARTOGRAPH_LAYOUT_REPO");
        check(Path::new(&path), "corpus");
    }
}
