//! Cartograph's MCP server: the graph of one authorized repository, and
//! nothing else.
//!
//! # What this crate is, and what it is not
//!
//! A **client**, on equal footing with the CLI and the desktop shell
//! ([ADR-0001](../../../docs/adr/ADR-0001-rust-core-is-the-product.md),
//! [ADR-0016](../../../docs/adr/ADR-0016-desktop-boundary.md)). It holds no
//! analysis logic: `map` is `cartograph_pipeline::map`, `trace` is
//! `cartograph_graph::trace`, `blast` is `cartograph_graph::blast`, `diff` is
//! `cartograph_graph::diff`. If a question about a repository's architecture
//! were answered here it would be in the wrong place (RULE 002).
//!
//! It does **not** depend on `cartograph-cli`, which is a binary crate with no
//! library target — the fact that forced
//! [ADR-0019](../../../docs/adr/ADR-0019-trace-belongs-to-the-graph.md).
//!
//! # The security invariant
//!
//! > One MCP session has exactly one authorized repository identity. Every
//! > graph query is bound to that identity. A query naming any other
//! > repository is refused **before any analysis runs**.
//!
//! Enforcement is not here. It is in
//! `cartograph_pipeline::authorization`, *below* the transport, so that no
//! client can bypass it by talking to something else
//! ([ADR-0020](../../../docs/adr/ADR-0020-mcp-boundary-and-authorization.md)).
//! This crate holds the session and hands every request through that guard.
//!
//! # Where authorization comes from
//!
//! **argv, at process start** — ADR-0020 Amendment 2, option G1. The grant is
//! complete before the first byte of MCP protocol is read, so:
//!
//! - there is no tool to set, switch or add a repository, and adding one would
//!   make the guarded party its own authority;
//! - the session's [`AuthorizedRepository`] is built once and never replaced;
//! - a request naming an ungranted tree is refused without touching the disk.
//!
//! The identity value itself is **opaque**. This crate never interprets,
//! canonicalises or hashes it, and never prints it. Its derivation is still
//! an open question in ADR-0020, and nothing here may be read as settling it.
//!
//! # stdout and stderr
//!
//! stdout carries the MCP protocol and nothing else; diagnostics go to stderr.
//! That is the same split `cartograph-cli` has had since M09, and here it is
//! load-bearing rather than tidy: one stray `println!` corrupts the protocol
//! stream.

use std::path::{Path, PathBuf};

use cartograph_core::{NodeId, PrefixDefault};
use cartograph_pipeline::authorization::{
    AuthorizationError, AuthorizedRepository, AuthorizedTree, RepositoryIdentity, SessionCache,
};
use cartograph_pipeline::error::{CliError, ErrorCode};
use cartograph_pipeline::incremental::CacheStats;
use cartograph_pipeline::map;
use cartograph_pipeline::pipeline::{Analysis, Options};
use cartograph_pipeline::refused::Refused;

pub mod changes;
mod notes;
pub mod parsing;
pub mod server;

use changes::{ChangedRelationship, Relationship};
use parsing::{DiffParsing, Parsing};

/// What the launcher granted this process.
///
/// Built from argv and nothing else. There is no constructor that reads a
/// configuration file or an environment variable — not because those are
/// unimaginable, but because ADR-0020 Amendment 2 chose argv and a second
/// channel would be a second thing to secure.
#[derive(Debug, Clone)]
pub struct Grant {
    identity: String,
    trees: Vec<PathBuf>,
}

impl Grant {
    /// Builds a grant from an opaque identity and the trees it covers.
    #[must_use]
    pub fn new(identity: impl Into<String>, trees: Vec<PathBuf>) -> Self {
        Self {
            identity: identity.into(),
            trees,
        }
    }

    /// Turns the grant into the session's authorization state.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::EmptyIdentity`] or
    /// [`AuthorizationError::EmptyGrant`] when the launcher supplied neither an
    /// identity nor a tree. Refused at startup rather than becoming a session
    /// that answers nothing for a reason nobody can see.
    pub fn authorize(self) -> Result<AuthorizedRepository, AuthorizationError> {
        AuthorizedRepository::from_grant(RepositoryIdentity::from_grant(self.identity)?, self.trees)
    }
}

/// Why a query could not be answered.
///
/// Two shapes, kept apart deliberately: a refusal is *authorization* declining,
/// and it says nothing about the tree. An analysis failure is the pipeline's,
/// and its message is the one the CLI would print.
#[derive(Debug)]
pub enum QueryError {
    /// Authorization declined. Carries no path and no identity.
    Refused(AuthorizationError),
    /// The analyser could not do the work.
    Analysis(Box<CliError>),
    /// The request named something the graph does not contain.
    NotFound(String),
    /// The request was malformed.
    Invalid(String),
}

impl QueryError {
    /// A message safe to return to a client.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Refused(error) => error.message().to_owned(),
            // `CliError`'s own rendering is already path-redacted: M09's
            // Windows privacy fix made `discovery::is_rooted` the one predicate
            // every message goes through.
            Self::Analysis(error) => error.to_string(),
            Self::NotFound(what) | Self::Invalid(what) => what.clone(),
        }
    }
}

impl From<AuthorizationError> for QueryError {
    fn from(error: AuthorizationError) -> Self {
        Self::Refused(error)
    }
}

impl From<CliError> for QueryError {
    fn from(error: CliError) -> Self {
        Self::Analysis(Box::new(error))
    }
}

/// One MCP session: exactly one authorized repository, for the process's life.
///
/// There is no method that replaces or widens the authorization, and that is
/// the point — the type is the enforcement of *"the MCP client is not the
/// authority"*.
#[derive(Debug)]
pub struct Session {
    authorized: AuthorizedRepository,
    /// What earlier questions already parsed, per granted tree (T-008). It
    /// holds only trees this session authorized, and it never decides that a
    /// tree is unchanged: every answer is recomputed from the files as they
    /// are now. See [`SessionCache`].
    cache: SessionCache,
}

impl Session {
    /// Opens a session over an already-authorized repository.
    #[must_use]
    pub fn new(authorized: AuthorizedRepository) -> Self {
        Self {
            authorized,
            cache: SessionCache::new(),
        }
    }

    /// What the most recent analysis of `tree` reused and parsed.
    ///
    /// `None` when the tree was not granted or has not been analysed yet. The
    /// figures are counts of files; no path leaves the session.
    #[must_use]
    pub fn last_analysis(&self, tree: &Path) -> Option<CacheStats> {
        let admitted = self.authorized.authorize(tree).ok()?;
        self.cache.last_run(&admitted)
    }

    /// How many trees the grant covers. Never which.
    #[must_use]
    pub fn tree_count(&self) -> usize {
        self.authorized.tree_count()
    }

    /// The granted trees by a name that can be shown, in the order of the
    /// grant: a folder name, or `tree-1`. Never a path.
    #[must_use]
    pub fn tree_names(&self) -> Vec<String> {
        self.authorized.tree_names()
    }

    /// The granted tree a request means, or a refusal before anything is read.
    /// `None` is a request that names no tree, which is a question about the
    /// granted tree when there is only one.
    ///
    /// The path is the one granted at launch, for the queries below. It must
    /// not reach a client.
    ///
    /// # Errors
    ///
    /// Refused when `named` selects no granted tree; invalid when no tree was
    /// named and several were granted.
    pub fn resolve(&self, named: Option<&str>) -> Result<PathBuf, QueryError> {
        let tree = match named {
            Some(named) => self.authorized.select(named)?,
            None => self
                .authorized
                .only_tree()
                .ok_or_else(|| self.tree_required("tree"))?,
        };
        Ok(tree.to_path_buf())
    }

    /// The error for a tree argument that is missing or is not a string.
    pub(crate) fn tree_required(&self, argument: &str) -> QueryError {
        QueryError::Invalid(match (self.tree_count(), argument) {
            (1, "tree") => {
                format!(
                    "`tree` must be a string, or left out. {}",
                    self.tree_advice()
                )
            }
            (1, _) => format!(
                "`{argument}` is required: a diff compares two trees, and this session was \
                 granted one. A second is granted at launch."
            ),
            _ => format!(
                "`{argument}` is required and must be a string. {}",
                self.tree_advice()
            ),
        })
    }

    /// Which trees there are to ask about, and how to name them.
    ///
    /// One tree needs no name, so none is shown: a folder's name can say more
    /// than its owner means to, and the client has no use for it.
    #[must_use]
    pub fn tree_advice(&self) -> String {
        if self.tree_count() == 1 {
            "This session was granted one tree: leave `tree` out to ask about it. `diff` needs a \
             second tree, granted at launch."
                .to_owned()
        } else {
            format!(
                "This session was granted {} trees, in this order: {}. Name one of them.",
                self.tree_count(),
                quoted(&self.tree_names(), "and")
            )
        }
    }

    /// The text a client gets for `error`: its message, and after a refusal
    /// which trees it can ask about instead (#306).
    #[must_use]
    pub fn explain(&self, error: &QueryError) -> String {
        match error {
            QueryError::Refused(_) => format!("{}. {}", error.message(), self.tree_advice()),
            _ => error.message(),
        }
    }

    /// Admits a tree, or refuses before anything is read.
    fn admit(&self, tree: &Path) -> Result<AuthorizedTree, QueryError> {
        Ok(self.authorized.authorize(tree)?)
    }

    /// Analyses an admitted tree.
    fn analyse(&self, tree: &Path) -> Result<Analysis, QueryError> {
        let admitted = self.admit(tree)?;
        self.analyse_admitted(&admitted, tree)
    }

    fn analyse_admitted(
        &self,
        admitted: &AuthorizedTree,
        tree: &Path,
    ) -> Result<Analysis, QueryError> {
        self.cache
            .analyze(admitted, Options { quiet: true })
            .map_err(|error| self.without_path(error, tree).into())
    }

    /// The pipeline's error, without the granted path.
    ///
    /// The pipeline names the path it was given back to the person who typed
    /// it, a relative one in full. Here the launcher gave it and a client
    /// reads the error, and a granted path is never an MCP response
    /// (ADR-0020, Amendment 2).
    fn without_path(&self, error: CliError, tree: &Path) -> CliError {
        let which = if self.tree_count() == 1 {
            "the granted tree".to_owned()
        } else {
            self.authorized.name_of(tree).map_or_else(
                || "a granted tree".to_owned(),
                |name| format!("the granted tree `{name}`"),
            )
        };
        match error.code {
            ErrorCode::InvalidPath => CliError::new(
                error.code,
                format!(
                    "{which} cannot be analysed: it does not exist, cannot be read, or is \
                     neither a folder nor a source file"
                ),
            )
            .with_hint("the path is fixed when this server is launched, so it is put right there"),
            ErrorCode::NoSupportedSources => CliError {
                message: format!("no TypeScript, TSX or Python source files were found in {which}"),
                ..error
            },
            _ => error,
        }
    }

    /// **map** — what is this system?
    ///
    /// # Errors
    ///
    /// Refused when the tree was not granted; otherwise whatever the pipeline
    /// could not do.
    pub fn map(&self, tree: &Path) -> Result<MapAnswer, QueryError> {
        let analysis = self.analyse(tree)?;
        let mut notes = notes::notes(&analysis);
        notes.extend(notes::counted_on_a_default(analysis.default_prefix_edges()));
        Ok(MapAnswer {
            warning: parsing::warning(&analysis),
            parsing: parsing::parsing(&analysis),
            notes,
            map: map::system_map(&analysis.graph),
        })
    }

    /// **trace** — follow one symbol's relationships outward.
    ///
    /// The walk is the CLI's, with its default path limit: this is a
    /// long-lived process, and a dense call graph must not hang or kill it
    /// (#197). A cut walk says so in [`TraceAnswer::truncated`].
    ///
    /// # Errors
    ///
    /// Invalid when `max_depth` is above
    /// [`cartograph_graph::trace::MAX_DEPTH_LIMIT`]; otherwise refused, not
    /// found, ambiguous, or an analysis failure.
    pub fn trace(
        &self,
        tree: &Path,
        symbol: &str,
        max_depth: usize,
    ) -> Result<TraceAnswer, QueryError> {
        use cartograph_graph::trace;

        // Refused rather than clamped: an answer for a depth other than the
        // one asked for, without saying so, is the quiet kind of wrong.
        if max_depth > trace::MAX_DEPTH_LIMIT {
            return Err(not_an_integer_up_to("max_depth", trace::MAX_DEPTH_LIMIT));
        }

        let analysis = self.analyse(tree)?;
        let graph = &analysis.graph;

        let start = select(&analysis, symbol)?;

        let walk = trace::trace(graph, start, max_depth);
        let refused = refused_beside_ends(&analysis, &walk);
        let mut notes = notes::notes(&analysis);
        if !refused.is_empty() {
            notes.insert(0, notes::REFUSED_BESIDE.to_owned());
        }
        let steps = steps_of(graph, &walk.steps);
        if rests_on_a_default(&steps) {
            notes.push(notes::RESTS_ON_DEFAULT.to_owned());
        }
        Ok(TraceAnswer {
            warning: parsing::warning(&analysis),
            parsing: parsing::parsing(&analysis),
            notes,
            refused,
            from: describe_node(graph, walk.from),
            max_depth: walk.max_depth,
            reaches_table: reaches_table(graph, &walk.steps),
            steps,
            stop: walk.stop.map(stop_token),
            truncated: walk.truncated,
            max_paths: walk.truncated.then_some(walk.max_paths),
        })
    }

    /// **blast** — what breaks if this changes?
    ///
    /// # Errors
    ///
    /// Refused, not found, or an analysis failure.
    pub fn blast(&self, tree: &Path, symbol: &str) -> Result<BlastAnswer, QueryError> {
        use cartograph_graph::blast;

        let analysis = self.analyse(tree)?;
        let graph = &analysis.graph;

        let target = select(&analysis, symbol)?;

        let radius = blast::blast_radius(graph, target);
        let refused = analysis.refused_into(target, &radius);
        let mut notes = notes::notes(&analysis);
        if !refused.is_empty() {
            notes.insert(0, notes::may_be_reached(refused.len()));
        } else if radius.is_empty() {
            let refused = analysis.refused_elsewhere(target);
            notes.insert(0, notes::no_dependent(refused.as_deref()));
        }
        let named_by = analysis.named_by(target);
        if let Some(node) = graph.node(target).filter(|_| !named_by.is_empty()) {
            notes.insert(0, notes::named_by(node.name(), &named_by));
        }
        let defaults = radius.prefix_defaults(graph);
        if !defaults.is_empty() {
            notes.push(notes::RESTS_ON_DEFAULT.to_owned());
        }
        Ok(BlastAnswer {
            warning: parsing::warning(&analysis),
            parsing: parsing::parsing(&analysis),
            notes,
            target: describe_node(graph, target),
            refused,
            dependents: radius
                .reached
                .iter()
                .map(|entry| Dependent {
                    node: describe_node(graph, entry.node),
                    confidence: entry.confidence,
                    depth: entry.depth,
                    rests_on_default: defaults.contains_key(&entry.node),
                })
                .collect(),
        })
    }

    /// **diff** — what did this change do to the architecture?
    ///
    /// Both trees are authorized **before either analysis runs**: `before` from
    /// one repository and `after` from another is refused whole, in either
    /// position, because the second was never granted.
    ///
    /// A file one tree could not parse is missing from that side, so its
    /// relationships are counted as added or removed whatever the code did.
    /// [`DiffAnswer::warning`] says so.
    ///
    /// The counts are of everything. Each list holds at most 25, fewer when the
    /// entries are long, and a note says when there are more.
    ///
    /// # Errors
    ///
    /// Refused when either tree was not granted; otherwise an analysis failure.
    pub fn diff(&self, before: &Path, after: &Path) -> Result<DiffAnswer, QueryError> {
        use cartograph_graph::diff;

        // Both, first. This ordering is the diff rule.
        let pair = self.authorized.authorize_pair(before, after)?;
        let left = self.analyse_admitted(&pair.0, before)?;
        let right = self.analyse_admitted(&pair.1, after)?;

        let result = diff::diff(&left.graph, &right.graph);
        let why = |gone| right.why_unproved(&left, gone);
        let why: Vec<_> = result.removed.iter().map(why).collect();
        let unproved: Vec<_> = why.iter().flatten().cloned().collect();
        let listed = changes::listed(&result, &why);
        let mut notes = notes::unproved(&unproved);
        if listed.rests_on_a_default() {
            notes.push(notes::RESTS_ON_DEFAULT.to_owned());
        }
        notes.extend(listed.notes);
        Ok(DiffAnswer {
            warning: parsing::diff_warning(&left, &right),
            parsing: parsing::diff_parsing(&left, &right),
            added: result.added.len(),
            removed: result.removed.len(),
            unproved: unproved.len(),
            notes,
            changed: result.changed.len(),
            unchanged: result.unchanged,
            removed_relationships: listed.removed,
            added_relationships: listed.added,
            changed_relationships: listed.changed,
        })
    }
}

/// `` `a` ``, `` `a` and `b` ``, or `` `a`, `b` and `c` ``.
pub(crate) fn quoted(names: &[String], last: &str) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match quoted.as_slice() {
        [first @ .., end] if !first.is_empty() => {
            format!("{} {last} {end}", first.join(", "))
        }
        _ => quoted.concat(),
    }
}

/// The one node `symbol` names, or why there is none, for `trace` and `blast`.
fn select(analysis: &Analysis, symbol: &str) -> Result<NodeId, QueryError> {
    use cartograph_graph::trace::{self, SymbolError};

    let graph = &analysis.graph;
    trace::resolve_symbol(graph, symbol).map_err(|error| match error {
        SymbolError::NotFound { near } => QueryError::NotFound(format!(
            "no symbol named `{symbol}` is in the graph{}{}{}{}{}",
            describe_candidates(graph, &near, "; near matches: "),
            miscased_kind_note(symbol),
            analysis
                .why_absent(symbol)
                .map_or_else(String::new, |why| format!(". {why}")),
            parsing::error_note(analysis),
            notes::error_note(analysis),
        )),
        SymbolError::Ambiguous { matches } => QueryError::NotFound(format!(
            "`{symbol}` matches {} symbols{}{}{}",
            matches.len(),
            describe_candidates(graph, &matches, ": "),
            qualifier_advice(graph, &matches),
            parsing::error_note(analysis)
        )),
    })
}

// ── answer shapes ───────────────────────────────────────────────────
//
// Deliberately small. An MCP response is read by an agent with a context
// budget, so these carry what answers the question and stop.

/// One artefact, named the way a reader recognises it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NodeRef {
    /// The artefact's name.
    pub name: String,
    /// What kind of artefact.
    pub kind: String,
    /// Repository-relative file, when it has one. Never absolute:
    /// `SourceLocation` refuses those at construction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// One-based line, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// One hop of a trace.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Step {
    /// What kind of relationship was traversed.
    pub kind: String,
    /// An uncalibrated prior, not a probability.
    pub confidence: f32,
    /// How the relationship was determined.
    pub provenance: String,
    /// The observation behind it.
    pub evidence: String,
    /// The defaults the route's path rests on, which a deployment may change.
    /// Absent when the code proves the path (#328).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prefix_defaults: Vec<PrefixDefault>,
    /// Where it led.
    pub to: NodeRef,
    /// Further hops.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<Step>,
    /// Why the walk stopped here, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<&'static str>,
}

/// A system map, with what the analysis could not read.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MapAnswer {
    /// Says that part of the tree was not read, so the answer may be missing
    /// relationships. Absent when everything was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// The tree's parse problems. Absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsing: Option<Parsing>,
    /// What the answer cannot show although every file was read. Absent when
    /// there is nothing to say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The map itself. Its fields are the answer's own.
    #[serde(flatten)]
    pub map: map::SystemMap,
}

/// A completed trace.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TraceAnswer {
    /// Says that part of the tree was not read, so the answer may be missing
    /// relationships. Absent when everything was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// The tree's parse problems. Absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsing: Option<Parsing>,
    /// What the answer cannot show although every file was read. Absent when
    /// there is nothing to say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Where the walk began.
    pub from: NodeRef,
    /// The hops.
    pub steps: Vec<Step>,
    /// Requests that were refused, written in a file where the walk ended:
    /// where it might have gone on. Absent when there is none (#317).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refused>,
    /// Whether any branch reached a database table.
    pub reaches_table: bool,
    /// Why the walk stopped immediately, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<&'static str>,
    /// The depth limit in force.
    pub max_depth: usize,
    /// Whether the path limit cut the walk, so more paths exist than `steps`
    /// holds. Present, as `true`, only when it did (#197).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The path limit, present only when it cut the walk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_paths: Option<usize>,
}

/// One artefact that would be affected.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Dependent {
    /// The artefact.
    pub node: NodeRef,
    /// The weakest link along its best-supported route — an uncalibrated
    /// prior, not a probability ([ADR-0018](../../../docs/adr/ADR-0018-blast-radius-confidence.md)).
    pub confidence: f32,
    /// How many hops away.
    pub depth: u32,
    /// Whether that route goes over a relationship that rests on a default.
    /// Present, as `true`, only then (#328).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rests_on_default: bool,
}

/// A blast radius.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BlastAnswer {
    /// Says that part of the tree was not read, so the answer may be missing
    /// relationships. Absent when everything was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// The tree's parse problems. Absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsing: Option<Parsing>,
    /// What the answer cannot show although every file was read. Absent when
    /// there is nothing to say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The artefact asked about.
    pub target: NodeRef,
    /// Requests that were refused and may reach the artefact or one of
    /// `dependents`: each may add a dependent that is not listed. Absent when
    /// there is none (#317).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refused>,
    /// What depends on it, most-affected first.
    pub dependents: Vec<Dependent>,
}

/// A structural diff: the counts, and the relationships they count.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DiffAnswer {
    /// Says that part of either tree was not read, so the counts are not a
    /// clean comparison. Absent when everything was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Both trees' parse problems. Absent when neither has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsing: Option<DiffParsing>,
    /// Relationships only in the after tree.
    pub added: usize,
    /// Relationships only in the before tree.
    pub removed: usize,
    /// How many of `removed` the after tree may still have: what would show
    /// it was refused, or could not be read. Absent when zero (#322).
    #[serde(skip_serializing_if = "is_zero")]
    pub unproved: usize,
    /// Why, for each reason. Absent when there is nothing to say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Relationships in both, with different evidence.
    pub changed: usize,
    /// Relationships in both, unchanged. Counted, not listed.
    pub unchanged: usize,
    /// What is only in the before tree, up to 25: those the after tree may
    /// still have, each with its reason, come last. Absent when there is none,
    /// as the two lists below are (#343).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_relationships: Vec<Relationship>,
    /// What is only in the after tree, up to 25.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added_relationships: Vec<Relationship>,
    /// What is in both with different evidence, up to 25.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed_relationships: Vec<ChangedRelationship>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // The signature serde calls.
fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// The refusal of an integer argument that is out of range or not an integer.
///
/// One wording for both, so the range is stated whatever was sent.
fn not_an_integer_up_to(name: &str, max: usize) -> QueryError {
    QueryError::Invalid(format!("`{name}` must be an integer from 0 to {max}"))
}

// ── shaping helpers ─────────────────────────────────────────────────

fn describe_node(
    graph: &cartograph_graph::ArchitectureGraph,
    id: cartograph_core::NodeId,
) -> NodeRef {
    graph.node(id).map_or_else(
        || NodeRef {
            name: "<unknown>".to_owned(),
            kind: "node".to_owned(),
            file: None,
            line: None,
        },
        |node| NodeRef {
            name: node.name().to_owned(),
            kind: cartograph_core::identity::kind_token(node.kind()).to_owned(),
            file: node.location().map(|l| l.file().to_owned()),
            line: node.location().map(cartograph_core::SourceLocation::line),
        },
    )
}

/// Renders candidate artefacts for a not-found or ambiguous answer.
///
/// Repository-relative locations only, and bounded: a graph with a thousand
/// near matches must not turn a refusal into a listing.
fn describe_candidates(
    graph: &cartograph_graph::ArchitectureGraph,
    ids: &[cartograph_core::NodeId],
    prefix: &str,
) -> String {
    const MAX: usize = 10;
    if ids.is_empty() {
        return String::new();
    }
    let mut described: Vec<String> = ids
        .iter()
        .map(|id| {
            let node = describe_node(graph, *id);
            node.file.map_or_else(
                || format!("{} ({})", node.name, node.kind),
                |file| format!("{} ({}) {file}", node.name, node.kind),
            )
        })
        .collect();
    described.sort();
    described.dedup();
    let omitted = described.len().saturating_sub(MAX);
    described.truncate(MAX);
    let more = if omitted > 0 {
        format!(" and {omitted} more")
    } else {
        String::new()
    };
    format!("{prefix}{}{more}", described.join(", "))
}

/// How to select one of several symbols that share a name, as a sentence
/// appended to the ambiguity message.
///
/// Which forms can work is [`cartograph_graph::trace::qualifiers`]' decision,
/// the same the CLI's hint uses: each example is a query that selects one of
/// them (#205).
fn qualifier_advice(
    graph: &cartograph_graph::ArchitectureGraph,
    matches: &[cartograph_core::NodeId],
) -> String {
    let offered = cartograph_graph::trace::qualifiers(graph, matches);
    let first = offered.note_on_numbers();
    if let Some(name) = offered.by_name {
        let by_file = offered.by_file.map_or_else(String::new, |file| {
            format!(", or as `file:name`, for example `{file}`")
        });
        let by_kind = offered.by_kind.map_or_else(String::new, |kind| {
            format!(
                ", or, for a symbol listed without a file, as `kind:name`, for example `{kind}`"
            )
        });
        return format!(
            ". Select one by its full name, for example `{name}`{by_file}{by_kind}{first}"
        );
    }
    match (offered.by_file, offered.by_kind) {
        (Some(file), Some(kind)) => format!(
            ". Select one as `file:name`, for example `{file}`, or, for a symbol listed \
             without a file, as `kind:name`, for example `{kind}`{first}"
        ),
        (Some(file), None) => {
            format!(". Select one as `file:name`, for example `{file}`{first}")
        }
        (None, Some(kind)) => format!(". Select one as `kind:name`, for example `{kind}`"),
        (None, None) => {
            ". No `file:name` or `kind:name` qualifier selects just one of them".to_owned()
        }
    }
}

/// A note for a not-found query whose qualifier is a kind token in the wrong
/// case (`Table:Customer`), or nothing.
fn miscased_kind_note(symbol: &str) -> String {
    cartograph_graph::trace::miscased_kind(symbol).map_or_else(String::new, |token| {
        let (_, name) = cartograph_graph::trace::split_query(symbol);
        format!("; kind tokens are lowercase: `{token}:{name}` qualifies the name by its kind")
    })
}

const fn stop_token(stop: cartograph_graph::trace::Stop) -> &'static str {
    match stop {
        cartograph_graph::trace::Stop::ChainEnd => "chain-end",
        cartograph_graph::trace::Stop::MaxDepth => "max-depth",
        cartograph_graph::trace::Stop::Cycle => "cycle",
    }
}

fn steps_of(
    graph: &cartograph_graph::ArchitectureGraph,
    steps: &[cartograph_graph::trace::TraceStep],
) -> Vec<Step> {
    steps
        .iter()
        .filter_map(|step| {
            let edge = graph.edge(step.edge)?;
            Some(Step {
                kind: cartograph_graph::diff::edge_kind_token(edge.kind()).to_owned(),
                confidence: edge.confidence().get(),
                provenance: format!("{:?}", edge.provenance()),
                evidence: edge.evidence().as_str().to_owned(),
                prefix_defaults: edge.prefix_defaults().to_vec(),
                to: describe_node(graph, step.to),
                next: steps_of(graph, &step.next),
                stop: step.stop.map(stop_token),
            })
        })
        .collect()
}

/// Whether a hop of a trace rests on a default.
fn rests_on_a_default(steps: &[Step]) -> bool {
    let mut left: Vec<&Step> = steps.iter().collect();
    while let Some(step) = left.pop() {
        if !step.prefix_defaults.is_empty() {
            return true;
        }
        left.extend(&step.next);
    }
    false
}

/// The refused requests written in the files where the walk came to an end
/// that is no table.
fn refused_beside_ends(analysis: &Analysis, walk: &cartograph_graph::trace::Trace) -> Vec<Refused> {
    use cartograph_core::NodeKind;
    use cartograph_graph::trace::{Stop, TraceStep};

    const EACH: usize = 3;
    fn ends(steps: &[TraceStep], out: &mut Vec<NodeId>) {
        for step in steps {
            if step.stop == Some(Stop::ChainEnd) {
                out.push(step.to);
            }
            ends(&step.next, out);
        }
    }
    let mut at = Vec::new();
    if walk.steps.is_empty() {
        at.push(walk.from);
    }
    ends(&walk.steps, &mut at);
    let mut refused: Vec<Refused> = Vec::new();
    for node in at {
        let is_table = analysis
            .graph
            .node(node)
            .is_some_and(|node| node.kind() == NodeKind::Table);
        if is_table {
            continue;
        }
        for request in analysis.refused_beside(node, EACH) {
            if !refused.contains(&request) {
                refused.push(request);
            }
        }
    }
    refused
}

fn reaches_table(
    graph: &cartograph_graph::ArchitectureGraph,
    steps: &[cartograph_graph::trace::TraceStep],
) -> bool {
    steps.iter().any(|step| {
        graph
            .node(step.to)
            .is_some_and(|node| node.kind() == cartograph_core::NodeKind::Table)
            || reaches_table(graph, &step.next)
    })
}
