//! Turning a validated folder into something the window can draw.
//!
//! # What this is, and what it deliberately is not
//!
//! This is orchestration. It calls `cartograph_pipeline::pipeline::run` and
//! `cartograph_graph::layout::layout`, in that order, and shapes the result.
//! **It contains no analysis**: no parsing, no resolution, no clustering, no
//! positioning. If a question about the architecture of a repository is being
//! answered here, it is in the wrong place (RULE 002, ADR-0001).
//!
//! The same rule runs one step further out: the Tauri layer above calls into
//! this module and does nothing else, and the React layer above that draws
//! what it is given.
//!
//! # Cancellation
//!
//! There is none, and saying so plainly is better than implying otherwise.
//! `pipeline::run` is a synchronous call with no interruption point, so
//! "cancel" means the frontend stops waiting and discards the result the
//! moment it arrives. The analysis itself runs to completion.
//!
//! That is safe, because a session holds no state that a discarded result
//! could corrupt — [`analyze`] is a pure function of the path, and each call
//! builds its own caches. It is *not* free: a cancelled analysis of a large
//! repository keeps a core busy until it finishes. Interrupting the analyser
//! would mean threading a cancellation token through the pipeline, which is a
//! change to M10's accepted code and does not belong in a shell slice.

use std::collections::BTreeMap;

use cartograph_core::{NodeId, NodeKind};
use serde::{Deserialize, Serialize};

use cartograph_graph::layout::{self, LayoutParams};

use crate::evidence::{AnalysisId, AnalysisSession};
use crate::report::{self, AnalysisReport};
use crate::scene::{self, Scene};
use cartograph_pipeline::overview::OverviewIndex;
use cartograph_pipeline::pipeline::{self, Analysis, Options};
use cartograph_pipeline::table_names;

use crate::error::DesktopError;
use crate::repository::ValidatedRepository;

/// What was found, in the quantities a window puts on screen.
///
/// Counts only. No file names, no source text, no paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisSummary {
    /// Files the analyser read.
    pub files: usize,
    /// Files that could not be parsed. Not a failure: real repositories
    /// contain files no parser handles, and M09 made that a reported outcome
    /// rather than an abort.
    pub failed: usize,
    /// Nodes in the resulting graph.
    pub nodes: usize,
    /// Edges in the resulting graph.
    pub edges: usize,
    /// Clusters the layout grouped those nodes into.
    pub clusters: usize,
}

/// A completed analysis, ready to hand to the window.
///
/// The layout is carried whole because it is already exactly the drawing
/// contract ADR-0015 defines — `{id, x, y, cluster}` per node and
/// `{id, label}` per cluster. Nothing is added to it here; a renderer slice
/// that needs more must widen that contract deliberately rather than have this
/// module quietly attach fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisPayload {
    /// Identifies this analysis.
    ///
    /// Carried so a later evidence lookup can prove it is asking about the
    /// graph currently on screen. `EdgeId` restarts at zero per analysis, so
    /// without this a stale selection would resolve against the new graph and
    /// return confident, wrong evidence. See [`crate::evidence`].
    pub analysis: AnalysisId,
    /// The safe-to-show repository name. Never an absolute path.
    pub repository: String,
    /// Quantities for the summary line.
    pub summary: AnalysisSummary,
    /// Everything the renderer draws: positioned nodes, edges and clusters.
    ///
    /// Composed from the graph and the layout by [`crate::scene::compose`];
    /// coordinates are copied out of the layout without arithmetic.
    pub scene: Scene,
}

/// Analyses a validated repository and lays the result out.
///
/// Taking [`ValidatedRepository`] rather than a path is the point: an
/// unchecked path cannot reach the analyser, because there is no way to
/// construct one without passing [`crate::repository::validate`].
///
/// # Errors
///
/// Returns whatever the pipeline reported, mapped onto
/// [`crate::error::DesktopErrorKind`]. A repository holding no supported
/// source is an error rather than an empty drawing, because a blank window
/// with no explanation is the worst of both.
pub fn analyze(repository: &ValidatedRepository) -> Result<AnalysisPayload, DesktopError> {
    analyze_as(repository, AnalysisId::first()).map(|(payload, _)| payload)
}

/// Analyses under a caller-supplied id, returning the retained session too.
///
/// The shell uses this so it can keep the graph for evidence lookups while
/// handing the payload to the window. Split from [`analyze`] rather than
/// folded into it so the simple path stays simple and tests can pin an id.
///
/// # Errors
///
/// As [`analyze`].
pub fn analyze_as(
    repository: &ValidatedRepository,
    id: AnalysisId,
) -> Result<(AnalysisPayload, AnalysisSession), DesktopError> {
    run(repository, id, AnalysisOptions::default()).map(|(payload, _, session)| (payload, session))
}

/// As [`analyze_as`], also returning the pipeline's counts, match decisions
/// and diagnostics (**experimental**, M18 browser explorer; proposed
/// ADR-0024).
///
/// One code path: [`analyze_as`] and this function share [`run`], so the
/// desktop's payload cannot drift from the browser's; only this one also
/// composes the report.
///
/// # Errors
///
/// As [`analyze`].
pub fn analyze_report_as(
    repository: &ValidatedRepository,
    id: AnalysisId,
) -> Result<(AnalysisPayload, AnalysisReport, AnalysisSession), DesktopError> {
    let options = AnalysisOptions {
        report: true,
        ..AnalysisOptions::default()
    };
    let (payload, report, session) = run(repository, id, options)?;
    let report = report.ok_or_else(|| DesktopError::internal("the report was not composed"))?;
    Ok((payload, report, session))
}

/// What is said of each table that more than one model names, or a refused one
/// (#327).
fn table_notes(analysis: &Analysis) -> BTreeMap<NodeId, String> {
    let nodes = analysis.graph.nodes();
    nodes
        .filter(|node| node.kind() == NodeKind::Table)
        .filter_map(|table| {
            let named_by = analysis.named_by(table.id());
            (!named_by.is_empty())
                .then(|| (table.id(), table_names::describe(table.name(), &named_by)))
        })
        .collect()
}

/// What an analysis builds beyond the payload and the graph. Everything is
/// off by default, so a caller pays only for what it asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisOptions {
    /// Compose the [`AnalysisReport`] (**experimental**, M18 browser
    /// explorer; proposed ADR-0024).
    pub report: bool,
    /// Build the Architecture Overview's index and keep it in the session
    /// (**experimental**, ADR-0025 proposed, R-3). Read it with
    /// [`AnalysisSession::overview`].
    pub overview: bool,
}

/// Analyses under a caller-supplied id, building only what `options` asks
/// for (**experimental**).
///
/// The same path as [`analyze_as`] and [`analyze_report_as`]: the payload is
/// identical whatever the options, and the report is returned only when
/// `options.report` is set.
///
/// # Errors
///
/// As [`analyze`].
pub fn analyze_with(
    repository: &ValidatedRepository,
    id: AnalysisId,
    options: AnalysisOptions,
) -> Result<(AnalysisPayload, Option<AnalysisReport>, AnalysisSession), DesktopError> {
    run(repository, id, options)
}

/// The one analysis path behind [`analyze_as`], [`analyze_report_as`] and
/// [`analyze_with`]. The report and the overview are built only when asked
/// for, so the desktop's path does no extra work for the browser experiment.
/// Both need the whole [`pipeline::Analysis`], so both are built here, before
/// the graph moves into the session and the rest is dropped.
fn run(
    repository: &ValidatedRepository,
    id: AnalysisId,
    options: AnalysisOptions,
) -> Result<(AnalysisPayload, Option<AnalysisReport>, AnalysisSession), DesktopError> {
    let analysis = pipeline::run(repository.path(), Options { quiet: true })?;
    let report = options.report.then(|| report::compose(id, &analysis));
    let overview = options.overview.then(|| OverviewIndex::build(&analysis));

    let layout = layout::layout(&analysis.graph, &LayoutParams::default());
    let scene = scene::compose(&analysis.graph, &layout);

    let payload = AnalysisPayload {
        analysis: id,
        repository: repository.display_name().to_owned(),
        summary: AnalysisSummary {
            files: analysis.totals.files,
            failed: analysis.totals.files_failed,
            nodes: analysis.graph.node_count(),
            edges: analysis.graph.edge_count(),
            clusters: layout.cluster_count(),
        },
        scene,
    };
    let table_notes = table_notes(&analysis);
    let session = AnalysisSession::new(id, analysis.graph).with_table_notes(table_notes);
    let session = match overview {
        Some(overview) => session.with_overview(overview),
        None => session,
    };
    Ok((payload, report, session))
}
