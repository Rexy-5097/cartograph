//! Which models name a table, when more than one does, or one that was refused
//! (#327).
//!
//! A table is one node per name. That a model maps to a table called `users` is
//! proved; that the `users` of another service is a different table is not,
//! since two services often share one database, and a worker often declares the
//! web application's table again. So nothing is split or left out, and the
//! clients say that several models name it. They take the words from here.

use cartograph_core::{EdgeKind, NodeId, NodeKind};
use cartograph_resolver::{OrmModel, TableName};
use serde::Serialize;

use crate::exclude_tests::is_test;
use crate::pipeline::Analysis;
use crate::unread::name_some;

/// A model that names a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamedBy {
    /// The class.
    pub model: String,
    /// The file that declares it, repository-relative.
    pub file: String,
    /// One-based line.
    pub line: u32,
    /// Whether it was refused because another model class has its name: what
    /// uses it is then not known to use the table.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

impl NamedBy {
    fn of(model: &OrmModel, refused: bool) -> Self {
        Self {
            model: model.name.clone(),
            file: model.file.clone(),
            line: model.span.start_line,
            refused,
        }
    }

    fn describe(&self) -> String {
        format!("{} ({}:{})", self.model, self.file, self.line)
    }
}

/// Whether a model names this table itself: one that has its parent's names
/// none.
fn names(model: &OrmModel, table: &str) -> bool {
    !matches!(model.table, TableName::Shared { .. }) && model.table.name() == Some(table)
}

impl Analysis {
    /// The models that name `table`, by file and line, when there is something
    /// to say of them: there are two or more, or the only one was refused, and
    /// the table is there by a subclass that shares it. Empty for a table one
    /// model in the graph names, and for a node that is no table.
    #[must_use]
    pub fn named_by(&self, table: NodeId) -> Vec<NamedBy> {
        let Some(node) = self.graph.node(table) else {
            return Vec::new();
        };
        if node.kind() != NodeKind::Table {
            return Vec::new();
        }
        // From the graph, which `--exclude-tests` has been applied to.
        let mut named: Vec<NamedBy> = self
            .graph
            .edges_to(table)
            .filter(|edge| edge.kind() == EdgeKind::Queries)
            .filter_map(|edge| self.graph.node(edge.source()))
            .filter_map(|model| self.orm.models.get(model.name()))
            .filter(|model| names(model, node.name()))
            .map(|model| NamedBy::of(model, false))
            .collect();
        named.extend(self.refused_models_of(node.name()));
        named.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        if named.len() < 2 && !named.iter().any(|model| model.refused) {
            named.clear();
        }
        named
    }

    /// The models that name the table called `table` and were refused because
    /// they share their class name.
    fn refused_models_of(&self, table: &str) -> Vec<NamedBy> {
        let without_tests = self.test_exclusion.is_some();
        let rivals = self.orm.rivals.iter();
        rivals
            .filter(|model| names(model, table) && !(without_tests && is_test(&model.file)))
            .map(|model| NamedBy::of(model, true))
            .collect()
    }

    /// Why no table called `table` is in the graph, when only refused models
    /// name it.
    pub(crate) fn why_no_table(&self, table: &str) -> Option<String> {
        let refused = self.refused_models_of(table);
        let places: Vec<String> = refused.iter().map(NamedBy::describe).collect();
        let one = places.len() == 1;
        (!places.is_empty()).then(|| {
            format!(
                "`{table}` is the table of {}, which {} refused because another model class has \
                 the same name: {}",
                if one {
                    "a model".to_owned()
                } else {
                    format!("{} models", places.len())
                },
                if one { "was" } else { "were each" },
                name_some(&places, str::to_owned)
            )
        })
    }
}

/// The model to ask about instead of the table: one that is in the graph.
#[must_use]
pub fn one_to_ask(named: &[NamedBy]) -> Option<&NamedBy> {
    named.iter().find(|model| !model.refused)
}

/// Which models name `table`, as [`Analysis::named_by`] gives them, and what it
/// means for a list of what depends on it.
#[must_use]
pub fn describe(table: &str, named: &[NamedBy]) -> String {
    if let [only] = named
        && only.refused
    {
        return format!(
            "`{table}` is named by the model {}, which was refused because another model class \
             has the same name, so what uses it is not listed.",
            only.describe()
        );
    }
    let places = |refused_only: bool| {
        let named = named.iter().filter(|one| one.refused || !refused_only);
        named.map(NamedBy::describe).collect::<Vec<_>>()
    };
    let refused = places(true);
    // What uses a refused model is not listed, so one other model mixes nothing.
    let mixed = if named.len() - refused.len() > 1 {
        format!(", and some of what is listed depends on another `{table}`")
    } else {
        String::new()
    };
    let held_back = match refused.len() {
        0 => String::new(),
        count => format!(
            " {} {} refused because another model class has the same name, so what uses {} is not \
             listed.",
            name_some(&refused, str::to_owned),
            if count == 1 { "was" } else { "were" },
            if count == 1 { "it" } else { "them" },
        ),
    };
    format!(
        "`{table}` is named by {} models: {}. Whether they share one Base, one database and one \
         schema is not read. If they do not, these are different tables{mixed}.{held_back}",
        named.len(),
        name_some(&places(false), str::to_owned)
    )
}
