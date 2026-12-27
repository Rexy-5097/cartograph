//! The session authorization boundary: one repository, refused before analysis.
//!
//! # The invariant this exists to enforce
//!
//! > One MCP session has exactly one authorized repository identity. Every
//! > graph query is bound to that identity. A query naming any other
//! > repository is refused **before any analysis runs**.
//!
//! That sentence is [ADR-0005](../../../docs/adr/ADR-0005-local-first-privacy.md),
//! `ARCHITECTURE.md` and `SECURITY.md` speaking with one voice, and
//! [ADR-0020](../../../docs/adr/ADR-0020-mcp-boundary-and-authorization.md)
//! makes it M15's. The third clause is the load-bearing one: a refusal that
//! arrives after the analyser has walked a tree has already read the thing it
//! was meant to protect.
//!
//! # Where the identity comes from, and where it does not
//!
//! **The identity is supplied by whoever establishes the session. It is never
//! derived from the tree being analysed.** ADR-0020 Amendment 1 records that
//! decision (option R2) and the investigation that forced it: no derivation
//! from the tree can work.
//!
//! - A **filesystem path** identifies a location on this machine. Two clones of
//!   one repository are two paths; one repository moved is a new path.
//! - A **Git remote** is optional and mutable, and Cartograph's own review
//!   workflow compares a base checkout of `github.repository` against a
//!   *tarball of a fork* — two different remotes for one pull request's
//!   before-and-after. Remote identity would refuse the review M14 was accepted
//!   on.
//! - A **commit** identifies a revision. Two revisions of one repository differ,
//!   which is precisely the case a diff must accept.
//! - A **content hash** identifies content, and changes on every edit.
//!
//! The knowledge that two trees are one repository lives in the component that
//! fetched them — in M14's workflow, the workflow itself, which knows
//! `github.repository`, both SHAs and the head repository, and then hands the
//! analyser two paths and nothing else. So the identity is put where the
//! knowledge already is.
//!
//! # The trust boundary, stated rather than implied
//!
//! **The component that establishes the session is part of the trust
//! boundary.** It asserts the identity and which trees carry it. This module
//! does not verify that assertion and cannot: there is nothing in a directory
//! to verify it against.
//!
//! What that buys, and what it does not:
//!
//! - **Defends against** a client widening its own scope. A query presents a
//!   tree; the session decides whether that tree was granted, and refuses
//!   before any analysis.
//! - **Does not defend against** a mistaken or compromised grant producer. It
//!   can authorize anything — but it is the process that started the server and
//!   could have read those files directly. The guard stops the *client*, not
//!   its own launcher.
//!
//! This is not "a validated repository", not "a secure path" and not "a
//! canonical path". Those are different properties, and two of them are the
//! ones Amendment 1 rejected.
//!
//! # Deliberately not decided here
//!
//! The **identity value** and the **grant mechanism** are both still open in
//! ADR-0020, and nothing in this module may be read as settling either.
//! [`RepositoryIdentity`] is opaque on purpose: it carries whatever the granter
//! supplied and this crate never interprets it, so choosing a derivation later
//! changes the granter and not this boundary.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::CliError;
use crate::incremental::{CacheStats, IncrementalState};
use crate::pipeline::{self, Analysis, Options};

/// A repository identity, as supplied by the session grant.
///
/// Opaque by construction. There is no `Display`: the granter chooses what an
/// identity *is*, and a value this crate never interprets is a value it cannot
/// leak into a message or a log (RULE 015). `Debug` redacts for the same reason
/// — the same discipline `NodeKind::EnvVar` applies by having no value field at
/// all.
///
/// Equality is what the boundary needs, and equality is all the boundary uses.
/// There is exactly **one** accessor returning the inner value,
/// [`RepositoryIdentity::keychain_subject`], added by ADR-0021 Amendment 4
/// because an OS keychain entry is addressed by a string and nothing else here
/// could supply one. It is not a general accessor, nothing in authorization
/// calls it, and its contract is stated on the method.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RepositoryIdentity(String);

impl RepositoryIdentity {
    /// Takes an identity from the session grant.
    ///
    /// The value is not interpreted, canonicalised, hashed or checked against
    /// the filesystem. It is a token whose meaning belongs to the granter.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::EmptyIdentity`] if the value is empty or only
    /// whitespace. An empty identity would compare equal to another empty one,
    /// which would silently merge two sessions.
    pub fn from_grant(value: impl Into<String>) -> Result<Self, AuthorizationError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(AuthorizationError::EmptyIdentity);
        }
        Ok(Self(value))
    }

    /// The account name this repository's credential is stored under.
    ///
    /// **This is not a general identity accessor, and must not be used as one.**
    /// It exists because an OS keychain entry is addressed by two strings and
    /// this type is the only thing that can say which repository an entry
    /// belongs to (ADR-0021 Amendment 4). Authorization is still decided by
    /// equality on the typed value — never by comparing subjects.
    ///
    /// It computes nothing. It consults no filesystem, no Git, no source, no
    /// opt-in table and no environment; it hashes nothing and canonicalises
    /// nothing. It returns a borrow of the token the granter supplied, exactly
    /// as supplied.
    ///
    /// The returned string must never reach `Debug`, `Display`, tracing, an
    /// error, the frontend, IPC, MCP or a network request body. That is an
    /// invariant of the callers and their tests, not of this signature — a
    /// `&str` can be printed, and Amendment 4 records that limit rather than
    /// claiming the type system closes it.
    #[must_use]
    pub fn keychain_subject(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RepositoryIdentity {
    /// Redacted. An identity may contain anything the granter chose, including
    /// a path, so it is never printed — not in a panic, not in a test failure,
    /// not in a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RepositoryIdentity(<redacted>)")
    }
}

/// Why a request was refused.
///
/// Deliberately **not** an [`crate::error::ErrorCode`]: that enum is the CLI's
/// `--json` contract and its documented exit codes, and widening it would
/// change a published surface for a boundary no client speaks yet. Mapping a
/// refusal onto a wire error belongs to the transport slice (ADR-0020).
///
/// No variant carries a path, an identity or any part of either. A refusal
/// says *that* something was refused, never *what* was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationError {
    /// The grant supplied an empty identity.
    EmptyIdentity,
    /// The grant associated no trees with the identity, so no query could ever
    /// be authorized and the session is unusable rather than permissive.
    EmptyGrant,
    /// The tree named by the query was not granted for this session.
    NotAuthorized,
    /// Two trees of one query do not carry the same authorized identity.
    ///
    /// Structurally unreachable while a session holds exactly one identity, and
    /// checked anyway: the diff rule is the reason this boundary exists, and a
    /// rule enforced only by an invariant elsewhere is a rule that survives
    /// until someone changes the elsewhere.
    IdentityMismatch,
}

impl AuthorizationError {
    /// A message safe to show anywhere.
    ///
    /// Fixed strings. Nothing is interpolated, so no path, parent directory,
    /// identity or environment value can reach a caller through a refusal.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::EmptyIdentity => "the session grant supplied no repository identity",
            Self::EmptyGrant => "the session grant associated no repository tree with its identity",
            Self::NotAuthorized => {
                "that repository is not the one authorized for this session, so it was not analysed"
            }
            Self::IdentityMismatch => {
                "the two trees are not the same authorized repository, so no diff was run"
            }
        }
    }
}

impl std::fmt::Display for AuthorizationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for AuthorizationError {}

/// One session's authorization state: one identity, and the trees the grant
/// said represent it.
///
/// # Why the trees are a set the grant supplies
///
/// A query names a tree. Deciding whether that tree *is* the authorized
/// repository is exactly the derivation ADR-0020 leaves open, so this boundary
/// does not attempt it: the grant lists the trees, and a query is admitted only
/// if it names one of them.
///
/// # Why matching is exact
///
/// Paths are compared with [`Path`]'s own equality and **no filesystem
/// access**. That equality is component by component, not byte by byte, so it
/// is not quite "as granted": a trailing separator, a doubled separator and an
/// interior `.` do not change the components; on Windows `/` and `\` are both
/// separators, and a drive letter's case is not part of its component. Those
/// spellings name the same directory without resolving anything, and they are
/// admitted. Nothing else is normalised. Two consequences, both deliberate:
///
/// - a different spelling that only the filesystem could equate — `./x` for
///   `x` (a leading `.` is a component), `..`, a symlink into the tree, a
///   directory name in a different case on Windows, a `\\?\` verbatim form —
///   is **refused**, not accepted, and so is a
///   parent, a child or a sibling of a granted tree. Any smarter matching is a
///   claim about when two paths are the same repository, which is the deferred
///   derivation wearing a disguise. Failing closed is the safe direction while
///   it is undecided;
/// - because nothing is resolved against the filesystem, there is no
///   time-of-check-to-time-of-use window in the authorization decision itself.
///
/// # When a client cannot know the spelling
///
/// An MCP client is not told the granted path (ADR-0020, Amendment 2: it is
/// never an MCP response), so it cannot echo it back.
/// [`AuthorizedRepository::select`] is for such a client: it takes a short name
/// for a granted tree, or an absolute and a relative spelling of the same path,
/// and gives back **the tree as it was granted**. What a client wrote chooses
/// among the granted trees and is never itself opened, so a mistake there could
/// pick the wrong granted tree and could not reach another one.
/// [`AuthorizedRepository::authorize`] stays exact.
#[derive(Debug, Clone)]
pub struct AuthorizedRepository {
    identity: RepositoryIdentity,
    trees: Vec<PathBuf>,
}

impl AuthorizedRepository {
    /// Builds the session's authorization state from a grant.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::EmptyGrant`] when no tree is associated with the
    /// identity.
    pub fn from_grant(
        identity: RepositoryIdentity,
        trees: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, AuthorizationError> {
        let trees: Vec<PathBuf> = trees.into_iter().collect();
        if trees.is_empty() {
            return Err(AuthorizationError::EmptyGrant);
        }
        Ok(Self { identity, trees })
    }

    /// The identity this session is bound to.
    #[must_use]
    pub const fn identity(&self) -> &RepositoryIdentity {
        &self.identity
    }

    /// How many trees the grant associated with the identity.
    ///
    /// The count, not the paths: a caller that wants to know whether a
    /// particular tree is authorized should ask by presenting it.
    #[must_use]
    pub fn tree_count(&self) -> usize {
        self.trees.len()
    }

    /// The granted tree, when there is exactly one, so a question that names
    /// none can only be about it.
    ///
    /// The path is the grant's. It is for [`AuthorizedRepository::authorize`],
    /// and must not reach an answer, an error or a log (RULE 015).
    #[must_use]
    pub fn only_tree(&self) -> Option<&Path> {
        match self.trees.as_slice() {
            [tree] => Some(tree),
            _ => None,
        }
    }

    /// A name for each granted tree, in the order of the grant, that can be
    /// shown to a client and that [`AuthorizedRepository::select`] accepts.
    ///
    /// The name is the tree's own folder name, which says nothing of where the
    /// folder is. When two trees share one, or one has none that can be shown,
    /// every tree is `tree-1`, `tree-2` and so on instead: telling them apart
    /// by their parents would show part of the path. No name is ever the path
    /// of another granted tree, so a folder really called `tree-1` changes the
    /// numbered names to `granted-tree-1` and so on.
    #[must_use]
    pub fn tree_names(&self) -> Vec<String> {
        let names: Vec<String> = self.trees.iter().filter_map(|t| folder_name(t)).collect();
        let distinct = names.iter().collect::<HashSet<_>>().len();
        if distinct == self.trees.len() {
            names
        } else {
            let mut prefix = "tree-".to_owned();
            while self.trees.iter().any(|tree| {
                tree.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
            }) {
                prefix.insert_str(0, "granted-");
            }
            (1..=self.trees.len())
                .map(|n| format!("{prefix}{n}"))
                .collect()
        }
    }

    /// The name of `tree` in [`AuthorizedRepository::tree_names`], for a
    /// message about it.
    #[must_use]
    pub fn name_of(&self, tree: &Path) -> Option<String> {
        let index = self.trees.iter().position(|granted| granted == tree)?;
        self.tree_names().into_iter().nth(index)
    }

    /// The granted tree a client means by `named`, or a refusal.
    ///
    /// Three things select a tree: its name in
    /// [`AuthorizedRepository::tree_names`], the granted path under the
    /// equality of [`AuthorizedRepository::authorize`], and a path that is the
    /// same once both are made absolute (`.` for the working directory's
    /// absolute path, and the reverse). Making a path absolute reads the
    /// process's working directory and **not the filesystem**, so a refusal
    /// still touches nothing. A path with `..` in it is compared only as
    /// written, since what `..` leads to depends on symlinks. A symlink, a
    /// different case and a `\\\\?\\` form stay refused, as there.
    ///
    /// The path returned is the one granted, never the one asked for. As with
    /// [`AuthorizedRepository::only_tree`], it must not be shown.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::NotAuthorized`] when it selects no granted tree.
    pub fn select(&self, named: &str) -> Result<&Path, AuthorizationError> {
        let path = Path::new(named);
        let by_name = self.tree_names().iter().position(|name| name == named);
        by_name
            .or_else(|| self.trees.iter().position(|granted| granted == path))
            .or_else(|| {
                let asked = absolute(path)?;
                self.trees
                    .iter()
                    .position(|granted| absolute(granted).is_some_and(|g| g == asked))
            })
            .map(|index| self.trees[index].as_path())
            .ok_or(AuthorizationError::NotAuthorized)
    }

    /// Admits one tree, or refuses.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::NotAuthorized`] when the tree was not granted for
    /// this session. Nothing on disk is touched, so a refusal costs no I/O and
    /// reveals nothing about whether the path exists.
    pub fn authorize(&self, tree: &Path) -> Result<AuthorizedTree, AuthorizationError> {
        if self.trees.iter().any(|granted| granted == tree) {
            Ok(AuthorizedTree {
                path: tree.to_path_buf(),
                identity: self.identity.clone(),
            })
        } else {
            Err(AuthorizationError::NotAuthorized)
        }
    }

    /// Admits a pair of trees for a two-tree query, or refuses.
    ///
    /// **Both** are decided before either is returned, so a diff cannot analyse
    /// its `before` while its `after` is still unauthorized. `before` from
    /// repository A with `after` from repository B is refused because B was
    /// never granted to this session.
    ///
    /// # Errors
    ///
    /// [`AuthorizationError::NotAuthorized`] when either tree was not granted;
    /// [`AuthorizationError::IdentityMismatch`] if two admitted trees somehow
    /// carry different identities.
    pub fn authorize_pair(
        &self,
        before: &Path,
        after: &Path,
    ) -> Result<(AuthorizedTree, AuthorizedTree), AuthorizationError> {
        let before = self.authorize(before)?;
        let after = self.authorize(after)?;
        if before.identity != after.identity {
            return Err(AuthorizationError::IdentityMismatch);
        }
        Ok((before, after))
    }
}

/// `path` made absolute without looking at the disk, or nothing when it has a
/// `..`, whose meaning only the disk can settle.
fn absolute(path: &Path) -> Option<PathBuf> {
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    std::path::absolute(path).ok()
}

/// The last part of a tree's path, when it can be shown on one line inside
/// backticks. `.` is named after the working directory.
fn folder_name(tree: &Path) -> Option<String> {
    const LONGEST: usize = 80;

    let tree = tree
        .file_name()
        .map_or_else(|| absolute(tree), |_| Some(tree.to_path_buf()))?;
    let name = tree.file_name()?.to_str()?;
    let showable = name.chars().count() <= LONGEST
        && !name.trim().is_empty()
        && !name.chars().any(|c| c.is_control() || c == '`');
    showable.then(|| name.to_owned())
}

/// Proof that a tree was admitted for a session's authorized identity.
///
/// Constructing one is the **only** way to reach [`analyze`], so an
/// unauthorized path cannot reach the analyser by mistake — the same technique
/// `cartograph_desktop::repository::ValidatedRepository` uses to keep an
/// unvalidated path away from `session::analyze`, applied to a different
/// property. Its fields are private and it has no public constructor: it can
/// only come from [`AuthorizedRepository::authorize`] or
/// [`AuthorizedRepository::authorize_pair`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedTree {
    path: PathBuf,
    identity: RepositoryIdentity,
}

impl AuthorizedTree {
    /// The identity this tree was admitted under.
    #[must_use]
    pub const fn identity(&self) -> &RepositoryIdentity {
        &self.identity
    }
}

/// Analyses a tree that authorization has already admitted.
///
/// The signature is the boundary: there is no way to call this without an
/// [`AuthorizedTree`], and no way to obtain one except through a session's
/// grant. [`crate::pipeline::run`] itself is unchanged and still public — the
/// CLI and the desktop client call it directly, as they always have, and
/// neither is session-scoped. This is the entry point a session-scoped client
/// uses.
///
/// # Errors
///
/// Whatever the pipeline could not do; see [`crate::pipeline::run`].
pub fn analyze(tree: &AuthorizedTree, options: Options) -> Result<Analysis, CliError> {
    pipeline::run(&tree.path, options)
}

/// What a session remembers between analyses of the trees it was granted
/// (T-008).
///
/// A session-scoped client answers many questions about one repository.
/// [`analyze`] starts from nothing every time, so each question paid for a
/// full analysis. This holds one [`IncrementalState`] per authorized tree for
/// as long as the session lives, and [`SessionCache::analyze`] runs the same
/// pipeline through it.
///
/// # It cannot answer from a stale tree
///
/// Nothing here decides whether a file changed. Every analysis still lists the
/// tree and reads every file. Two things are reused, each under its own
/// check: a file's parsed facts, only when its bytes hash to what they hashed
/// to before; and a file's model accesses, only when that file, every file
/// its resolution read, the set of models, the set of paths and the set of
/// import aliases are all unchanged. A file that is gone is dropped. Routes,
/// matches, models, tables and edges are rebuilt on every call. That is
/// [`pipeline::run_with_cache`]'s contract — *an incremental result equals a
/// clean one* — and this type adds no second notion of freshness on top of it.
///
/// # What it holds, and for whom
///
/// - **Only authorized trees.** The key is an [`AuthorizedTree`]'s path, so a
///   tree that was refused never gets an entry, and the number of entries is
///   bounded by the grant.
/// - **In memory only**, and gone with the session. Nothing is written to
///   disk.
/// - **One analysis per tree at a time.** Two requests for the same tree run
///   one after the other, the second on the first's warm cache. Requests for
///   different trees do not wait for each other.
/// - **Nothing from a failure.** If an analysis fails or panics, that tree's
///   state is discarded and its next analysis starts cold.
#[derive(Debug, Default)]
pub struct SessionCache {
    trees: Mutex<HashMap<PathBuf, Arc<Mutex<IncrementalState>>>>,
}

impl SessionCache {
    /// A cache that remembers nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// [`analyze`], reusing what earlier analyses of the same tree parsed.
    ///
    /// # Errors
    ///
    /// Whatever the pipeline could not do; see [`crate::pipeline::run`].
    pub fn analyze(&self, tree: &AuthorizedTree, options: Options) -> Result<Analysis, CliError> {
        let slot = {
            let mut trees = self
                .trees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(trees.entry(tree.path.clone()).or_default())
        };
        // A poisoned lock means an analysis panicked part-way through this
        // state. Whatever it holds is not trusted: start cold.
        let mut state = slot.lock().unwrap_or_else(|poisoned| {
            let mut state = poisoned.into_inner();
            *state = IncrementalState::new();
            // The reset state is sound again, so the tree need not start
            // cold forever (review R-18).
            slot.clear_poison();
            state
        });
        let result = pipeline::run_with_cache(&tree.path, options, &mut state);
        if result.is_err() {
            *state = IncrementalState::new();
        }
        result
    }

    /// Analyses both trees of a two-tree query through the cache.
    ///
    /// # Errors
    ///
    /// Whatever the pipeline could not do, for whichever tree failed first.
    pub fn analyze_pair(
        &self,
        pair: &(AuthorizedTree, AuthorizedTree),
        options: Options,
    ) -> Result<(Analysis, Analysis), CliError> {
        let before = self.analyze(&pair.0, options)?;
        let after = self.analyze(&pair.1, options)?;
        Ok((before, after))
    }

    /// What the most recent analysis of `tree` reused and parsed, if it has
    /// been analysed through this cache. For diagnostics and tests.
    #[must_use]
    pub fn last_run(&self, tree: &AuthorizedTree) -> Option<CacheStats> {
        let slot = {
            let trees = self
                .trees
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(trees.get(&tree.path)?)
        };
        let state = slot.lock().ok()?;
        Some(state.facts.stats())
    }

    /// How many trees have been analysed through this cache.
    #[must_use]
    pub fn tree_count(&self) -> usize {
        self.trees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

/// Analyses both trees of a two-tree query.
///
/// Takes the pair by value from [`AuthorizedRepository::authorize_pair`], so
/// the ordering that matters — both authorized, *then* either analysed — is
/// expressed in the types rather than trusted to a caller.
///
/// # Errors
///
/// Whatever the pipeline could not do, for whichever tree failed first.
pub fn analyze_pair(
    pair: &(AuthorizedTree, AuthorizedTree),
    options: Options,
) -> Result<(Analysis, Analysis), CliError> {
    let before = analyze(&pair.0, options)?;
    let after = analyze(&pair.1, options)?;
    Ok((before, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(value: &str) -> RepositoryIdentity {
        RepositoryIdentity::from_grant(value).expect("a non-empty identity")
    }

    fn session(trees: &[&str]) -> AuthorizedRepository {
        AuthorizedRepository::from_grant(
            identity("granted-repository"),
            trees.iter().map(PathBuf::from),
        )
        .expect("a grant with at least one tree")
    }

    // ── the grant ───────────────────────────────────────────────────

    #[test]
    fn an_empty_identity_is_refused() {
        assert_eq!(
            RepositoryIdentity::from_grant("").unwrap_err(),
            AuthorizationError::EmptyIdentity
        );
        assert_eq!(
            RepositoryIdentity::from_grant("   ").unwrap_err(),
            AuthorizationError::EmptyIdentity
        );
    }

    /// A grant with no tree would authorize nothing. It is refused at
    /// construction rather than becoming a session that says no to everything
    /// for a reason nobody can see.
    #[test]
    fn a_grant_with_no_tree_is_refused() {
        assert_eq!(
            AuthorizedRepository::from_grant(identity("r"), Vec::new()).unwrap_err(),
            AuthorizationError::EmptyGrant
        );
    }

    /// The value is the granter's, not this crate's: it is stored and compared,
    /// never parsed.
    #[test]
    fn an_identity_is_opaque_and_compares_by_value() {
        assert_eq!(identity("abc"), identity("abc"));
        assert_ne!(identity("abc"), identity("abd"));
        // Anything non-empty is acceptable, because derivation is deferred.
        for value in ["a", "sha256:0000", "github.com/o/r", "{\"any\":\"shape\"}"] {
            assert!(RepositoryIdentity::from_grant(value).is_ok());
        }
    }

    // ── one session, one repository ─────────────────────────────────

    #[test]
    fn the_authorized_tree_is_accepted() {
        let session = session(&["repo"]);
        let admitted = session.authorize(Path::new("repo")).expect("authorized");
        assert_eq!(admitted.identity(), session.identity());
    }

    #[test]
    fn a_tree_the_grant_did_not_name_is_refused() {
        let session = session(&["repo"]);
        assert_eq!(
            session.authorize(Path::new("other-repo")).unwrap_err(),
            AuthorizationError::NotAuthorized
        );
    }

    /// What "exact" means, pinned. The 2026-10-30 assessment (F15) found a
    /// granted tree admitted with a trailing separator and with forward
    /// slashes, while this type's documentation said "no normalisation". The
    /// behaviour is `Path` equality, and it is safe. What was wrong was the
    /// sentence, so this test holds the behaviour to the corrected one.
    #[test]
    fn spellings_with_the_same_components_are_admitted_and_nothing_else_is() {
        let session = session(&["work/repos/app"]);
        for same in ["work/repos/app/", "work//repos/app", "work/repos/./app"] {
            assert!(
                session.authorize(Path::new(same)).is_ok(),
                "{same:?} has the granted tree's components"
            );
        }
        for other in [
            "./work/repos/app",
            "work/repos/app/..",
            "work/repos/other/../app",
            "work/repos",
            "work/repos/app/src",
            "work/repos/app2",
            "Work/repos/app",
        ] {
            assert_eq!(
                session.authorize(Path::new(other)).unwrap_err(),
                AuthorizationError::NotAuthorized,
                "{other:?} is not the granted tree's components"
            );
        }
    }

    /// On Windows both separators split components and a drive letter's case
    /// is not part of its component, so these spellings are the same path. A
    /// directory name's case is part of its component.
    #[cfg(windows)]
    #[test]
    fn windows_separators_and_drive_case_are_interchangeable_and_name_case_is_not() {
        let session = session(&[r"D:\work\repos\app"]);
        for same in [
            r"D:\work\repos\app\",
            "D:/work/repos/app",
            r"D:/work\repos/app/",
            r"d:\work\repos\app",
        ] {
            assert!(session.authorize(Path::new(same)).is_ok(), "{same:?}");
        }
        for other in [
            r"D:\work\repos\APP",
            r"D:\Work\repos\app",
            r"\\?\D:\work\repos\app",
            r"D:\work\repos",
            r"D:\work\repos\app\..",
        ] {
            assert_eq!(
                session.authorize(Path::new(other)).unwrap_err(),
                AuthorizationError::NotAuthorized,
                "{other:?}"
            );
        }
    }

    // ── a client that was not told the path (#306) ──────────────────

    /// An absolute path and `.` name one folder, whichever was granted, and
    /// what comes back is the grant's own spelling.
    #[test]
    fn a_tree_is_selected_by_another_spelling_of_the_same_path() {
        let here = std::env::current_dir().expect("a working directory");
        let absolute = here.to_str().expect("UTF-8");
        let slashes = absolute.replace('\\', "/");

        for (granted, others) in [
            (".", vec![absolute, slashes.as_str(), "./", "."]),
            (absolute, vec![".", "./", slashes.as_str()]),
            ("src", vec!["./src", "src/", "./src/."]),
        ] {
            let session = session(&[granted]);
            for other in others {
                assert_eq!(
                    session.select(other).expect("the same folder").as_os_str(),
                    granted,
                    "{other:?} for {granted:?}"
                );
            }
        }
    }

    /// Everything that is not the same path stays refused, and so does what
    /// only the disk could equate.
    #[test]
    fn a_path_that_is_not_granted_selects_nothing() {
        let here = std::env::current_dir().expect("a working directory");
        let parent = here.parent().expect("a parent").to_str().expect("UTF-8");
        let back = format!("src/../../{}", here.file_name().unwrap().to_str().unwrap());
        let session = session(&["."]);
        for other in [
            "",
            " ",
            "..",
            "src",
            "./src",
            "src/..",
            back.as_str(),
            parent,
            "granted-repository",
            "no/such/directory/anywhere",
            "tree-1",
            "/",
        ] {
            assert_eq!(
                session.select(other).unwrap_err(),
                AuthorizationError::NotAuthorized,
                "{other:?}"
            );
        }
        // A granted path that has `..` is selected as written, or by its name.
        let session = self::session(&["../some/app"]);
        assert!(session.select("../some/app/").is_ok());
        assert!(session.select("app").is_ok());
        assert!(session.select("../app").is_err());
    }

    #[test]
    fn a_tree_is_named_by_its_folder_and_never_by_where_that_is() {
        let names = |trees: &[&str]| session(trees).tree_names();
        assert_eq!(names(&["/srv/acme/base", "work/head/"]), ["base", "head"]);
        // Two with one name would need a parent to tell them apart.
        assert_eq!(names(&["a/repo", "b/repo"]), ["tree-1", "tree-2"]);
        assert_eq!(names(&["/"]), ["tree-1"]);
        assert_eq!(names(&["a/x`y", "b"]), ["tree-1", "tree-2"]);
        assert_eq!(names(&["a/x\ny"]), ["tree-1"]);
        let here = std::env::current_dir().expect("a working directory");
        assert_eq!(names(&["."]), [here.file_name().unwrap().to_str().unwrap()]);
    }

    /// The names a client was given always select the tree they stand for, also
    /// when a granted path is spelled like another tree's name.
    #[test]
    fn a_shown_name_always_selects_its_own_tree() {
        for trees in [
            vec!["work/base", "work/head"],
            vec!["a/repo", "b/repo"],
            vec!["x/tree-1", "tree-1"],
        ] {
            let session = session(&trees);
            for (name, tree) in session.tree_names().iter().zip(&trees) {
                assert_eq!(session.select(name).expect("granted"), Path::new(tree));
                assert_eq!(session.name_of(Path::new(tree)).as_ref(), Some(name));
                // The granted path itself still means what it always did.
                assert_eq!(session.select(tree).expect("granted"), Path::new(tree));
            }
        }
    }

    #[test]
    fn a_question_may_leave_the_tree_out_only_when_one_was_granted() {
        assert_eq!(session(&["a"]).only_tree(), Some(Path::new("a")));
        assert_eq!(session(&["a", "b"]).only_tree(), None);
    }

    /// The session holds one identity, and it is the one every admitted tree
    /// carries — there is no second identity for a query to be admitted under.
    #[test]
    fn a_session_holds_exactly_one_identity() {
        let session = session(&["before", "after"]);
        let before = session.authorize(Path::new("before")).expect("authorized");
        let after = session.authorize(Path::new("after")).expect("authorized");

        assert_eq!(before.identity(), after.identity());
        assert_eq!(before.identity(), session.identity());
        assert_eq!(session.tree_count(), 2);
    }

    /// A tree granted in one session is not thereby granted in another.
    #[test]
    fn a_tree_granted_to_one_session_is_refused_by_another() {
        let a = AuthorizedRepository::from_grant(identity("repo-a"), [PathBuf::from("tree-a")])
            .expect("grant");
        let b = AuthorizedRepository::from_grant(identity("repo-b"), [PathBuf::from("tree-b")])
            .expect("grant");

        assert_eq!(
            b.authorize(Path::new("tree-a")).unwrap_err(),
            AuthorizationError::NotAuthorized
        );
        assert_ne!(
            a.authorize(Path::new("tree-a"))
                .expect("authorized")
                .identity(),
            b.authorize(Path::new("tree-b"))
                .expect("authorized")
                .identity(),
        );
    }

    // ── the diff rule ───────────────────────────────────────────────

    #[test]
    fn a_pair_from_one_authorized_repository_is_accepted() {
        let session = session(&["before", "after"]);
        let (before, after) = session
            .authorize_pair(Path::new("before"), Path::new("after"))
            .expect("both authorized");
        assert_eq!(before.identity(), after.identity());
    }

    /// Repository A as `before` with repository B as `after`. B was never
    /// granted, so the pair is refused — and refused *whole*, not half-run.
    #[test]
    fn a_pair_naming_an_unauthorized_repository_is_refused() {
        let session = session(&["before"]);
        assert_eq!(
            session
                .authorize_pair(Path::new("before"), Path::new("someone-elses-repo"))
                .unwrap_err(),
            AuthorizationError::NotAuthorized
        );
        // ...in either position.
        assert_eq!(
            session
                .authorize_pair(Path::new("someone-elses-repo"), Path::new("before"))
                .unwrap_err(),
            AuthorizationError::NotAuthorized
        );
    }

    /// Both sides are decided before either is handed back, so a diff cannot
    /// analyse its `before` while its `after` is still unauthorized.
    #[test]
    fn a_refused_pair_yields_no_authorized_tree_at_all() {
        let session = session(&["before"]);
        assert!(
            session
                .authorize_pair(Path::new("before"), Path::new("elsewhere"))
                .is_err()
        );
    }

    // ── refusal precedes analysis ───────────────────────────────────

    /// The proof needs no instrumentation: the unauthorized path does not
    /// exist, so if the analyser ran at all the failure would be the
    /// pipeline's `InvalidPath`. It is `NotAuthorized`, so nothing was read.
    #[test]
    fn an_unauthorized_query_is_refused_before_the_analyser_touches_the_disk() {
        let session = session(&["repo"]);
        let missing = Path::new("no/such/directory/anywhere");

        assert_eq!(
            session.authorize(missing).unwrap_err(),
            AuthorizationError::NotAuthorized
        );
    }

    /// Same argument for the pair: the second tree is missing *and*
    /// unauthorized, and authorization is what answers.
    #[test]
    fn an_unauthorized_pair_is_refused_before_either_analysis() {
        let session = session(&["repo"]);
        assert_eq!(
            session
                .authorize_pair(Path::new("repo"), Path::new("no/such/directory"))
                .unwrap_err(),
            AuthorizationError::NotAuthorized
        );
    }

    // ── the boundary cannot be walked around ────────────────────────

    /// `analyze` takes an `AuthorizedTree`, whose fields are private and which
    /// has no public constructor. The only way to obtain one is through a
    /// grant, which is the whole point; this test records the property that
    /// the type system enforces, so removing it would be a visible change.
    #[test]
    fn an_authorized_tree_can_only_come_from_a_grant() {
        let session = session(&["repo"]);
        let admitted = session.authorize(Path::new("repo")).expect("authorized");
        // Reachable only because `session.authorize` returned it.
        assert_eq!(admitted.identity(), session.identity());
    }

    // ── determinism and privacy ─────────────────────────────────────

    #[test]
    fn the_same_question_gets_the_same_answer_every_time() {
        let session = session(&["repo"]);
        for _ in 0..5 {
            assert!(session.authorize(Path::new("repo")).is_ok());
            assert_eq!(
                session.authorize(Path::new("elsewhere")).unwrap_err(),
                AuthorizationError::NotAuthorized
            );
        }
    }

    /// A refusal must not name what was refused. Rooted paths, their parents,
    /// and the identity itself all stay out of the message (RULE 015).
    #[test]
    fn a_refusal_names_neither_the_path_nor_its_parents() {
        let secret = if cfg!(windows) {
            r"C:\workspace\clients\acme-secret\repo"
        } else {
            // `username` is the placeholder form QG-005 allows; a real
            // account name in a tracked file is the thing that gate exists
            // to catch, and this test must not become the exception.
            "/home/username/clients/acme-secret/repo"
        };
        let session = AuthorizedRepository::from_grant(
            identity("s3cr3t-identity-value"),
            [PathBuf::from("granted")],
        )
        .expect("grant");

        let refusal = session.authorize(Path::new(secret)).unwrap_err();
        let rendered = format!("{refusal}");
        let debugged = format!("{refusal:?}");

        for text in [&rendered, &debugged] {
            for leak in [
                secret,
                "acme-secret",
                "clients",
                "workspace",
                "username",
                "s3cr3t-identity-value",
                "C:\\",
                "/home/",
            ] {
                assert!(!text.contains(leak), "a refusal leaked {leak:?}: {text}");
            }
        }
    }

    /// An identity may hold anything the granter chose, including a path, so it
    /// is never printed.
    #[test]
    fn an_identity_never_prints_its_value() {
        let id = identity("/home/username/private-repo");
        let debugged = format!("{id:?}");

        assert_eq!(debugged, "RepositoryIdentity(<redacted>)");
        assert!(!debugged.contains("private-repo"));
        assert!(!debugged.contains("username"));
    }

    /// The session itself is `Debug` for diagnostics, and must not become a way
    /// to print the identity either.
    #[test]
    fn a_session_never_prints_its_identity() {
        let session = AuthorizedRepository::from_grant(
            identity("s3cr3t-identity-value"),
            [PathBuf::from("granted")],
        )
        .expect("grant");

        let debugged = format!("{session:?}");
        assert!(!debugged.contains("s3cr3t-identity-value"), "{debugged}");
    }

    /// The Amendment 4 accessor returns the granter's token unchanged.
    ///
    /// Not hashed, not canonicalised, not prefixed. A keychain entry is found
    /// again only if this is stable, and it is stable because it is the value
    /// itself.
    #[test]
    fn the_keychain_subject_is_the_token_verbatim() {
        for value in [
            "desktop-18f2a-0",
            "a",
            "an identity with spaces",
            "../not-a-path",
        ] {
            assert_eq!(identity(value).keychain_subject(), value);
        }
    }

    /// The accessor is a read, and reads change nothing.
    #[test]
    fn the_keychain_subject_does_not_disturb_equality_or_hashing() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let one = identity("desktop-1-0");
        let same = identity("desktop-1-0");
        let other = identity("desktop-2-0");

        let hash = |value: &RepositoryIdentity| {
            let mut hasher = DefaultHasher::new();
            value.hash(&mut hasher);
            hasher.finish()
        };

        let before = hash(&one);
        let _ = one.keychain_subject();

        assert_eq!(one, same);
        assert_ne!(one, other);
        assert_eq!(hash(&one), before, "reading the subject changed the hash");
        assert_eq!(hash(&one), hash(&same));
    }

    /// Reading the subject does not widen `Debug`.
    ///
    /// The subject is for a keychain account name and nothing else; ADR-0021
    /// Amendment 4 is explicit that it must not reach a log or a message.
    #[test]
    fn reading_the_subject_does_not_make_the_identity_printable() {
        let value = identity("desktop-deadbeef-0");

        let _ = value.keychain_subject();

        assert_eq!(format!("{value:?}"), "RepositoryIdentity(<redacted>)");
    }
}
