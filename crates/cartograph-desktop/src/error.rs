//! The failure contract the desktop frontend consumes.
//!
//! # Why this is not a string
//!
//! A frontend that decides what went wrong by matching on message text breaks
//! the first time someone improves the wording, and it breaks silently — the
//! branch simply stops being taken. So every failure crossing the boundary
//! carries a [`DesktopErrorKind`], and the frontend switches on that and never
//! on [`DesktopError::message`].
//!
//! The message exists to be *shown*, not parsed.
//!
//! # Why not reuse `ErrorCode` directly
//!
//! `cartograph_pipeline::error::ErrorCode` is the CLI's classification and
//! carries cases a desktop window has no use for — `SymbolNotFound` and
//! `AmbiguousSymbol` belong to `cartograph trace`. It also lacks the two the
//! desktop genuinely needs and the CLI never encounters: a path that is a file
//! rather than a directory, and a directory the process may not read.
//!
//! Rather than widen a stable contract for a second consumer, this maps into a
//! kind set the desktop actually has states for. The mapping is total, and the
//! test suite asserts that every `ErrorCode` has a destination — a new variant
//! upstream fails the build here rather than silently becoming `Internal`.

use serde::{Deserialize, Serialize};

use cartograph_pipeline::error::{CliError, ErrorCode};

/// What kind of failure occurred.
///
/// Serialised in `camelCase` so the TypeScript side reads naturally. These are
/// the only values the frontend may branch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopErrorKind {
    /// The path does not exist.
    NotFound,
    /// The path exists but is a file, not a directory.
    NotADirectory,
    /// The path exists and is a directory, but could not be read.
    PermissionDenied,
    /// The directory holds no file in a supported language.
    NoSupportedSources,
    /// Discovery, parsing or resolution failed.
    AnalysisFailed,
    /// The user abandoned the operation before it completed.
    ///
    /// See [`crate::session`] for what this does and does not mean: the
    /// frontend stops waiting, but analysis already in flight runs to
    /// completion.
    Cancelled,
    /// The selection belongs to an analysis that has been replaced.
    ///
    /// Not cosmetic. `EdgeId` is graph-local and restarts at zero per
    /// analysis, so a stale id usually *exists* in the new graph as a
    /// different relationship — answering it would show confident, wrong
    /// evidence. Refusing is the only safe response.
    StaleSelection,
    /// The edge is not part of the current analysis.
    UnknownEdge,
    /// The artefact is not part of the current analysis.
    ///
    /// Distinct from [`Self::UnknownEdge`] so a surface can say which kind of
    /// handle went stale, and distinct from an empty result: "nothing depends
    /// on this" is an answer, "this is not here" is a disagreement between the
    /// window and the graph.
    UnknownNode,
    /// Evidence was requested before anything had been analysed.
    NoAnalysis,
    /// The question cannot be sent as it is: empty, or longer than the ASK
    /// boundary accepts.
    ///
    /// The caller's mistake rather than a failure of the analysis, and kept
    /// distinct so a surface can put the message beside the box the text came
    /// from instead of beside the map.
    InvalidQuestion,
    /// The analysis was run without the Architecture Overview, so it has no
    /// group tree to cut (**experimental**, ADR-0025 proposed, R-4).
    NoOverview,
    /// A group named by an overview request is not in this analysis's tree
    /// (**experimental**, ADR-0025 proposed, R-4).
    UnknownGroup,
    /// An overview cut expands a group whose parent it does not expand
    /// (**experimental**, ADR-0025 proposed, R-4). The message names the
    /// first such group.
    InvalidCut,
    /// An overview members query cannot be answered as asked: its endpoints
    /// overlap, or its page is out of range (**experimental**, ADR-0025
    /// proposed, R-4). Never silently corrected.
    InvalidMembersQuery,
    /// An overview cut other than the start set would display more elements
    /// than one view may (**experimental**, ADR-0025 proposed, R-6). Carries
    /// [`DesktopError::cut_limit`]. Expanding less fixes it.
    CutTooLarge,
    /// The repository's top level alone is wider than the overview can show
    /// (**experimental**, R-6). Carries [`DesktopError::cut_limit`] with
    /// [`CutForm::StartSet`]. No request can fix it; a narrower folder can.
    RepositoryTooWide,
    /// The repository's top level carries more relationships than one view
    /// may (**experimental**, R-6). Carries
    /// [`DesktopError::relationship_limit`] with [`CutForm::StartSet`]. The
    /// tree is still served; no cut can fix it, a narrower folder can.
    RepositoryTooDense,
    /// An overview cut other than the start set carries more relationships
    /// than one view may (**experimental**, R-6). Carries
    /// [`DesktopError::relationship_limit`]. Expanding less fixes it.
    CutTooDense,
    /// The overview tree is larger than the overview sends (**experimental**,
    /// R-6). Carries [`DesktopError::tree_limit`]. A narrower folder fixes it.
    OverviewTooLarge,
    /// A defect. Reaching this means Cartograph is wrong, not the user.
    Internal,
}

impl DesktopErrorKind {
    /// Whether the user can plausibly fix this by choosing a different
    /// repository.
    ///
    /// Drives whether the frontend offers "choose another folder" or "report
    /// this", which is a decision about wording and should not be made by
    /// guessing from the kind at three different call sites.
    #[must_use]
    pub const fn is_user_correctable(self) -> bool {
        matches!(
            self,
            Self::NotFound
                | Self::NotADirectory
                | Self::PermissionDenied
                | Self::NoSupportedSources
        )
    }
}

/// Which form of overview cut a limit refused (**experimental**, R-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CutForm {
    /// A cut listing its expanded groups, other than the start set.
    Expanded,
    /// Every group expanded.
    ExpandAll,
    /// The start set: only the repository expanded, however it was written.
    StartSet,
}

/// An element limit that refused a cut (**experimental**, R-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutLimit {
    /// The elements the cut would display: exact, counted from the tree.
    pub requested_elements: usize,
    /// The most allowed: the element cap, or for the start set its ceiling.
    pub max_elements: usize,
    /// Which form of cut was refused.
    pub form: CutForm,
}

/// The relationship limit that refused a cut (**experimental**, R-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationshipLimit {
    /// Where counting stopped: always `max_relationships + 1`. A lower bound
    /// on the cut's relationship entries, never their total.
    pub relationships_at_least: usize,
    /// The most one view may carry.
    pub max_relationships: usize,
    /// Which form of cut was refused.
    pub form: CutForm,
}

/// The size limit that refused the overview tree (**experimental**, R-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeLimit {
    /// A lower bound on the tree's serialised size, never its exact size:
    /// the tree is never built in full to learn it.
    pub bytes_at_least: usize,
    /// The most the overview sends.
    pub max_bytes: usize,
    /// The tree's groups.
    pub groups: usize,
    /// The tree's nodes.
    pub nodes: usize,
}

/// A failure, ready to be shown and ready to be branched on.
///
/// At most one of the structured limit fields is present, and each is
/// serialised only when present, so every error without one keeps its
/// original bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopError {
    /// Stable classification. Branch on this.
    pub kind: DesktopErrorKind,
    /// One sentence addressed to the person using the application.
    ///
    /// Never contains file contents, and never contains an absolute path — see
    /// the module tests, which assert both.
    pub message: String,
    /// The next action, when there is an obvious one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The element limit behind [`DesktopErrorKind::CutTooLarge`] and
    /// [`DesktopErrorKind::RepositoryTooWide`].
    ///
    /// The three limits are boxed so an error stays small: every fallible
    /// call in the crate returns one. A box serialises as what it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_limit: Option<Box<CutLimit>>,
    /// The relationship limit behind [`DesktopErrorKind::CutTooDense`] and
    /// [`DesktopErrorKind::RepositoryTooDense`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_limit: Option<Box<RelationshipLimit>>,
    /// The size limit behind [`DesktopErrorKind::OverviewTooLarge`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_limit: Option<Box<TreeLimit>>,
}

impl DesktopError {
    /// A failure with no further advice.
    #[must_use]
    pub fn new(kind: DesktopErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint: None,
            cut_limit: None,
            relationship_limit: None,
            tree_limit: None,
        }
    }

    /// Attaches the element limit that refused a cut.
    #[must_use]
    pub fn with_cut_limit(mut self, limit: CutLimit) -> Self {
        self.cut_limit = Some(Box::new(limit));
        self
    }

    /// Attaches the relationship limit that refused a cut.
    #[must_use]
    pub fn with_relationship_limit(mut self, limit: RelationshipLimit) -> Self {
        self.relationship_limit = Some(Box::new(limit));
        self
    }

    /// Attaches the size limit that refused the tree.
    #[must_use]
    pub fn with_tree_limit(mut self, limit: TreeLimit) -> Self {
        self.tree_limit = Some(Box::new(limit));
        self
    }

    /// Adds the next action.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// The defect case, kept short so it is obvious at a call site that this is
    /// not a user error.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(DesktopErrorKind::Internal, message)
            .with_hint("This is a defect in Cartograph. Please report it.")
    }
}

impl std::fmt::Display for DesktopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DesktopError {}

impl From<CliError> for DesktopError {
    /// Total by construction: every [`ErrorCode`] has a destination, and the
    /// match is exhaustive so a new variant upstream is a compile error here
    /// rather than a silent `Internal`.
    fn from(error: CliError) -> Self {
        let kind = match error.code {
            ErrorCode::InvalidPath => DesktopErrorKind::NotFound,
            ErrorCode::NoSupportedSources => DesktopErrorKind::NoSupportedSources,
            ErrorCode::AnalysisFailed | ErrorCode::PartialAnalysis => {
                DesktopErrorKind::AnalysisFailed
            }
            // `trace`-only classifications. A desktop session never issues a
            // symbol query, so reaching these means the caller did something
            // this crate does not model.
            ErrorCode::SymbolNotFound | ErrorCode::AmbiguousSymbol => DesktopErrorKind::Internal,
        };
        Self {
            kind,
            message: error.message,
            hint: error.hint,
            cut_limit: None,
            relationship_limit: None,
            tree_limit: None,
        }
    }
}
