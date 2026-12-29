//! Why a relationship an earlier tree proved is missing from a later one
//! (#322).
//!
//! `diff` compares what two analyses assert, and an analysis asserts only what
//! it proves. A request whose base URL moved to the environment is still sent,
//! and a handler in a file with a missing bracket still queries its table; both
//! leave the graph. Reported as removed, they read as behaviour that was taken
//! away.
//!
//! This tells them from a relationship the code no longer has, and it asks for
//! a sign that the code does have it. A refused request counts only when the
//! earlier tree did not have it too, a model with a rival only while the
//! function still names it, and a file with a new syntax error only while the
//! rest of the relationship is there. Everything else was removed.

use std::collections::HashSet;

use cartograph_core::{NodeIdentity, NodeKind, identity::identity_parts};
use cartograph_graph::diff::EdgeAppearance;
use cartograph_parser::model::{
    Callee, FileAnalysis, ParseStatus, SourceLanguage, Span, Symbol, SymbolKind,
};
use cartograph_resolver::OrmAnalysis;
use serde::Serialize;

use crate::pipeline::Analysis;
use crate::refused::Refused;

/// Why a relationship is no longer proved, although the code may have it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unproved {
    /// `syntax-errors`, `refused-request` or `refused-model`.
    pub reason: &'static str,
    /// The same in words. Paths and names only, never source.
    pub detail: String,
}

/// Which functions name a class in a call, for the classes no access resolves
/// to: a refused model's, and every one once a file could not be read whole.
#[derive(Debug, Clone, Default)]
pub struct ClassUses(HashSet<(Box<str>, Box<str>, Box<str>)>);

impl ClassUses {
    pub(crate) fn of(analyses: &[FileAnalysis], orm: &OrmAnalysis) -> Self {
        let python = || {
            let files = analyses.iter();
            files.filter(|file| file.language == SourceLanguage::Python)
        };
        let every = python().any(|file| file.status != ParseStatus::Complete);
        let refused: HashSet<&str> = orm
            .rivals
            .iter()
            .chain(&orm.unresolved_candidates)
            .map(|model| model.name.as_str())
            .collect();
        if !every && refused.is_empty() {
            return Self::default();
        }
        let mut uses = HashSet::new();
        for file in python() {
            // `from models import Order as OrderModel`.
            let original = |name: &str| {
                let named = file.imports.iter().flat_map(|import| &import.named);
                let mut aliased = named.filter(|named| named.local.as_deref() == Some(name));
                aliased.next().map(|named| named.imported.clone())
            };
            let mut add = |path: &[String], owner: &str| {
                for name in path {
                    let name = original(name).unwrap_or_else(|| name.clone());
                    let is_a_class = name.starts_with(char::is_uppercase);
                    if refused.contains(name.as_str()) || (every && is_a_class) {
                        uses.insert((file.path.as_str().into(), owner.into(), name.into()));
                    }
                }
            };
            for call in &file.calls {
                let Some(owner) = &call.enclosing else {
                    continue;
                };
                match &call.callee {
                    Callee::Identifier { name } => add(std::slice::from_ref(name), owner),
                    Callee::Member { object, .. } => add(object, owner),
                }
            }
            for call in &file.query_facts.calls {
                let Some(owner) = innermost(file, call.span) else {
                    continue;
                };
                for path in &call.given {
                    add(path, &owner.name);
                }
            }
        }
        Self(uses)
    }

    fn has(&self, file: &str, owner: &str, class: &str) -> bool {
        self.0.contains(&(file.into(), owner.into(), class.into()))
    }
}

/// The innermost function or class a call is written in.
fn innermost(file: &FileAnalysis, at: Span) -> Option<&Symbol> {
    file.symbols
        .iter()
        .filter(|symbol| symbol.kind != SymbolKind::Variable)
        .filter(|s| s.span.start_line <= at.start_line && s.span.end_line >= at.end_line)
        .min_by_key(|s| s.span.end_line - s.span.start_line)
}

/// One end of a relationship, read back from its identity.
struct End {
    kind: String,
    name: String,
    file: Option<String>,
}

impl End {
    fn of(identity: &NodeIdentity) -> Option<Self> {
        let plain = |field: &str| field.replace("%7C", "|").replace("%25", "%");
        let mut fields = identity.as_str().split('|');
        let (kind, name) = (fields.next()?, fields.next()?);
        let file = match (fields.next()?, fields.next()) {
            ("1", Some(file)) => Some(plain(file)),
            _ => None,
        };
        Some(Self {
            kind: kind.to_owned(),
            name: plain(name),
            file,
        })
    }
}

impl Analysis {
    /// Why this analysis may lack `edge`, which the earlier one `before` had,
    /// although the code still says it. `None` when nothing here shows that it
    /// does.
    #[must_use]
    pub fn why_unproved(&self, before: &Self, edge: &EdgeAppearance) -> Option<Unproved> {
        let source = End::of(&edge.identity.source)?;
        let target = End::of(&edge.identity.target)?;
        self.not_read_whole(before, edge, &source, &target)
            .or_else(|| match edge.identity.kind {
                "http-call" => self.refused_since(before, edge),
                "orm-access" | "queries" => self.model_refused(edge, &source, &target),
                _ => None,
            })
    }

    /// A file of the relationship has a syntax error it had not, and what is
    /// in the others is still there.
    fn not_read_whole(
        &self,
        before: &Self,
        edge: &EdgeAppearance,
        source: &End,
        target: &End,
    ) -> Option<Unproved> {
        let broken = |file: &str| self.is_newly_broken(before, file);
        let places = [&source.file, &target.file];
        let named = places.into_iter().flatten().map(String::as_str);
        let mut files = std::iter::once(edge.facts.file.as_str()).chain(named);
        let at = files.find(|file| broken(file))?;
        let there = |end: &End| end.file.as_deref().is_some_and(&broken) || self.has(end);
        // What asks is read whole, so it has to ask still.
        let asks = broken(&edge.facts.file) || self.still_asks(edge, source, target);
        (there(source) && there(target) && asks).then(|| Unproved {
            reason: "syntax-errors",
            detail: format!("{at} has a new syntax error, so part of it was not read"),
        })
    }

    /// Whether `file` could be read less than in the earlier tree.
    fn is_newly_broken(&self, before: &Self, file: &str) -> bool {
        let status = |analysis: &Self| {
            let mut files = analysis.read_files.iter();
            files.find(|read| read.path == file).map(|read| read.status)
        };
        let errors = |analysis: &Self| {
            let found = analysis.diagnostics.iter();
            found
                .filter(|found| found.file == file && found.severity == "error")
                .count()
        };
        status(self).is_some_and(|now| now != ParseStatus::Complete)
            && status(before)
                .is_some_and(|then| then == ParseStatus::Complete || errors(self) > errors(before))
    }

    /// Whether the source still has what an identity names.
    fn has(&self, end: &End) -> bool {
        let Some(file) = end.file.as_deref() else {
            return true; // a table is declared by the class that maps it
        };
        match end.kind.as_str() {
            "file" => self.files.iter().any(|read| read == file),
            "route" => self
                .endpoints
                .iter()
                .any(|route| route.kind == NodeKind::Route && route.name == end.name),
            _ => self.declarations.has(&end.name, file),
        }
    }

    /// Whether the code at the source of a relationship still says it, in a
    /// file that was read whole.
    fn still_asks(&self, edge: &EdgeAppearance, source: &End, target: &End) -> bool {
        match edge.identity.kind {
            "http-call" => edge
                .facts
                .http_contract
                .as_ref()
                .is_some_and(|(request, _)| {
                    self.results.iter().any(|result| {
                        is_sent_by(result, source) && &result.client.to_string() == request
                    })
                }),
            "orm-access" => {
                let file = &edge.facts.file;
                self.class_uses.has(file, &source.name, &target.name)
            }
            _ => true,
        }
    }

    /// A request from the same function to the same endpoint that is refused,
    /// and that the earlier tree did not have.
    fn refused_since(&self, before: &Self, edge: &EdgeAppearance) -> Option<Unproved> {
        let source = End::of(&edge.identity.source)?;
        let refused = |analysis: &Self| {
            analysis.refused_among(
                |result| is_sent_by(result, &source),
                |endpoint| {
                    let (name, file) = (&endpoint.name, Some(endpoint.file.as_str()));
                    identity_parts(endpoint.kind, name, file) == edge.identity.target
                },
            )
        };
        let mut then: Vec<Refused> = refused(before);
        let same = |one: &Refused, other: &Refused| {
            (&one.observation, one.status, &one.reason)
                == (&other.observation, other.status, &other.reason)
        };
        // One for one: a second request of the kind is a new one.
        let new = refused(self).into_iter().find(|now| {
            let known = then.iter().position(|then| same(then, now));
            known.map(|known| then.remove(known)).is_none()
        });
        new.map(|refused| Unproved {
            reason: "refused-request",
            detail: format!("the request was refused: {}", refused.describe()),
        })
    }

    /// The class is refused as a model now, and the function still names it.
    fn model_refused(&self, edge: &EdgeAppearance, source: &End, target: &End) -> Option<Unproved> {
        let class = if edge.identity.kind == "queries" {
            source
        } else {
            let file = &edge.facts.file;
            if !self.class_uses.has(file, &source.name, &target.name) {
                return None;
            }
            target
        };
        let is_it =
            |name: &str, file: &str| name == class.name && Some(file) == class.file.as_deref();
        let rivals = &self.orm.rivals;
        if rivals.iter().any(|m| is_it(&m.name, &m.file)) {
            let count = rivals.iter().filter(|m| m.name == class.name).count();
            return Some(Unproved {
                reason: "refused-model",
                detail: format!(
                    "{count} model classes are called `{}`, so none of them is used",
                    class.name
                ),
            });
        }
        let mut candidates = self.orm.unresolved_candidates.iter();
        candidates
            .find(|m| is_it(&m.name, &m.file))
            .map(|model| Unproved {
                reason: "refused-model",
                detail: format!("`{}` was refused: {}", model.name, model.table.explain()),
            })
    }
}

/// Whether a request is written in the function, or at the top of the file,
/// that a relationship starts from.
fn is_sent_by(result: &cartograph_resolver::MatchResult, source: &End) -> bool {
    let sent = &result.client.provenance;
    if Some(sent.file.as_str()) != source.file.as_deref() {
        return false;
    }
    match &sent.enclosing {
        Some(function) => source.kind != "file" && *function == source.name,
        None => source.kind == "file",
    }
}
