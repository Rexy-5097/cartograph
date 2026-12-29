//! Why a relationship an earlier tree proved is missing from a later one
//! (#322).
//!
//! `diff` compares what two analyses assert, and an analysis asserts only what
//! it proves. A request whose base URL moved to the environment is still sent,
//! and a handler in a file with a missing bracket still queries its table; both
//! leave the graph. Reported as removed, they read as behaviour that was taken
//! away. This tells them from a relationship the code no longer has, by what
//! the later analysis refused or could not read.

use cartograph_core::{NodeIdentity, NodeKind, identity::identity_parts};
use cartograph_graph::diff::EdgeAppearance;
use cartograph_parser::model::ParseStatus;
use serde::Serialize;

use crate::pipeline::Analysis;

/// Why a relationship is no longer proved, although the code may have it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unproved {
    /// `syntax-errors`, `refused-request` or `refused-model`.
    pub reason: &'static str,
    /// The same in words. Paths and names only, never source.
    pub detail: String,
}

impl Analysis {
    /// Why this analysis may lack `edge`, which the earlier one `before` had,
    /// although the code still says it. `None` when nothing here suggests that
    /// it does.
    #[must_use]
    pub fn why_unproved(&self, before: &Self, edge: &EdgeAppearance) -> Option<Unproved> {
        let (source, target) = (&edge.identity.source, &edge.identity.target);
        // One that had errors before gave the edge all the same.
        let was_whole = |path: &str| {
            let mut files = before.read_files.iter();
            files.any(|file| file.path == path && file.status == ParseStatus::Complete)
        };
        let broken = self.read_files.iter().find(|file| {
            file.status != ParseStatus::Complete
                && was_whole(&file.path)
                && (file.path == edge.facts.file
                    || is_in(source, &file.path)
                    || is_in(target, &file.path))
        });
        if let Some(broken) = broken {
            return Some(Unproved {
                reason: "syntax-errors",
                detail: format!(
                    "{} has syntax errors, so part of it was not read",
                    broken.path
                ),
            });
        }
        match edge.identity.kind {
            "http-call" => {
                let mut refused = self
                    .refused_where(|endpoint| {
                        let (name, file) = (&endpoint.name, Some(endpoint.file.as_str()));
                        identity_parts(endpoint.kind, name, file) == *target
                    })
                    .into_iter()
                    .filter(|refused| {
                        let sent_by = refused.sent_by.as_deref();
                        let (kind, name) = sent_by
                            .map_or((NodeKind::File, refused.file.as_str()), |name| {
                                (NodeKind::Function, name)
                            });
                        identity_parts(kind, name, Some(&refused.file)) == *source
                    });
                refused.next().map(|refused| Unproved {
                    reason: "refused-request",
                    detail: format!("the request was refused: {}", refused.describe()),
                })
            }
            "orm-access" | "queries" => {
                let class = if edge.identity.kind == "queries" {
                    source
                } else {
                    target
                };
                let is_it = |name: &str, file: &str| {
                    identity_parts(NodeKind::Class, name, Some(file)) == *class
                };
                if let Some(rival) = self.orm.rivals.iter().find(|m| is_it(&m.name, &m.file)) {
                    let rivals = self.orm.rivals.iter();
                    let count = rivals.filter(|other| other.name == rival.name).count();
                    return Some(Unproved {
                        reason: "refused-model",
                        detail: format!(
                            "{count} model classes are called `{}`, so none of them is used",
                            rival.name
                        ),
                    });
                }
                let candidates = &self.orm.unresolved_candidates;
                candidates
                    .iter()
                    .find(|m| is_it(&m.name, &m.file))
                    .map(|model| Unproved {
                        reason: "refused-model",
                        detail: format!("`{}` was refused: {}", model.name, model.table.explain()),
                    })
            }
            _ => None,
        }
    }
}

/// Whether an artefact is declared in `file`.
fn is_in(artefact: &NodeIdentity, file: &str) -> bool {
    let of_file = identity_parts(NodeKind::File, "", Some(file));
    let place = of_file.as_str().trim_start_matches("file|");
    artefact.as_str().ends_with(place)
}
