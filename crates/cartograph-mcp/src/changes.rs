//! The relationships a `diff` found, for the answer beside its counts (#343).
//!
//! "1 removed" does not say what went away, and the client that reads it has no
//! other tool to ask. Each entry says what a hop of a `trace` says: both ends,
//! the evidence and where it was seen. Every path is relative to its tree, and
//! evidence holds no source.

use cartograph_core::NodeIdentity;
use cartograph_graph::diff::{ChangedEdge, EdgeAppearance, EdgeFacts, GraphDiff};
use cartograph_pipeline::unproved::Unproved;

use crate::NodeRef;

/// How many entries of each list are given. An answer is read by an agent with
/// a context budget, and a merge can change thousands.
const LISTED: usize = 25;

/// What one tree's analysis saw of a relationship.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Observed {
    /// An uncalibrated prior, not a probability.
    pub confidence: f32,
    /// How the relationship was determined.
    pub provenance: String,
    /// The observation behind it.
    pub evidence: String,
    /// Repository-relative file it was seen in.
    pub file: String,
    /// One-based line.
    pub line: u32,
}

/// A relationship one of the trees has and the other does not.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Relationship {
    /// Where it starts. Without a line, which is no part of what the two trees
    /// are compared by.
    pub from: NodeRef,
    /// Where it leads.
    pub to: NodeRef,
    /// What kind of relationship.
    pub kind: &'static str,
    /// What was seen, in the tree that has it.
    #[serde(flatten)]
    pub observed: Observed,
    /// On a removed one: why the after tree may still have it (#322).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unproved: Option<Unproved>,
}

/// A relationship both trees have, with different evidence.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ChangedRelationship {
    /// Where it starts.
    pub from: NodeRef,
    /// Where it leads.
    pub to: NodeRef,
    /// What kind of relationship.
    pub kind: &'static str,
    /// Which of `confidence`, `provenance`, `file` and `http-contract` differ.
    pub fields: Vec<&'static str>,
    /// What was seen in the before tree.
    pub before: Observed,
    /// What was seen in the after tree.
    pub after: Observed,
}

/// The three lists of a [`crate::DiffAnswer`], and what is not in them.
pub(crate) struct Listed {
    pub added: Vec<Relationship>,
    pub removed: Vec<Relationship>,
    pub changed: Vec<ChangedRelationship>,
    /// One note for each list that was cut.
    pub notes: Vec<String>,
}

/// The first entries of each list. `why` holds, for each removed relationship
/// in order, why the after tree may still have it; those with no such reason
/// come first, being what the change took away as far as anyone can tell.
pub(crate) fn listed(result: &GraphDiff, why: &[Option<Unproved>]) -> Listed {
    let mut removed: Vec<_> = result.removed.iter().zip(why).collect();
    removed.sort_by_key(|(_, why)| why.is_some());
    let notes = [
        ("added", result.added.len()),
        ("removed", result.removed.len()),
        ("changed", result.changed.len()),
    ];
    Listed {
        added: result
            .added
            .iter()
            .take(LISTED)
            .map(|entry| relationship(entry, None))
            .collect(),
        removed: removed
            .into_iter()
            .take(LISTED)
            .map(|(entry, why)| relationship(entry, why.clone()))
            .collect(),
        changed: result.changed.iter().take(LISTED).map(changed).collect(),
        notes: notes
            .into_iter()
            .filter(|(_, count)| *count > LISTED)
            .map(|(which, count)| {
                format!(
                    "{LISTED} of {count} {which} relationships are listed; `cartograph diff` \
                     lists them all."
                )
            })
            .collect(),
    }
}

fn relationship(entry: &EdgeAppearance, unproved: Option<Unproved>) -> Relationship {
    Relationship {
        from: end(&entry.identity.source),
        to: end(&entry.identity.target),
        kind: entry.identity.kind,
        observed: observed(&entry.facts),
        unproved,
    }
}

fn changed(entry: &ChangedEdge) -> ChangedRelationship {
    ChangedRelationship {
        from: end(&entry.identity.source),
        to: end(&entry.identity.target),
        kind: entry.identity.kind,
        fields: entry.fields.iter().map(|field| field.token()).collect(),
        before: observed(&entry.before),
        after: observed(&entry.after),
    }
}

fn end(identity: &NodeIdentity) -> NodeRef {
    let parts = identity.parts();
    NodeRef {
        name: parts.name,
        kind: parts.kind,
        file: parts.file,
        line: None,
    }
}

fn observed(facts: &EdgeFacts) -> Observed {
    Observed {
        confidence: facts.confidence,
        provenance: format!("{:?}", facts.provenance),
        evidence: facts.evidence.clone(),
        file: facts.file.clone(),
        line: facts.line,
    }
}
