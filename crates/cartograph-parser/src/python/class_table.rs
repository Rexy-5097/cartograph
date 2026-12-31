//! What the keywords of a class statement say of a table (#321).
//!
//! `class Order(SQLModel, table=True)` is a table, and the same class without
//! the keyword is a schema that has none. Whether the base is `SQLModel` is for
//! the resolver to decide.

use tree_sitter::Node;

use super::{Walker, dotted_name, unwrap_python_value};
use crate::model::{ClassTable, TableKeyword};
use crate::syntax::span_of;

impl Walker<'_, '_> {
    /// Keeps `table=` and `registry=` of a class statement, when it has one.
    pub(super) fn keep_class_table(&mut self, class: Node<'_>) {
        let Some(given) = class.child_by_field_name("superclasses") else {
            return;
        };
        let mut table = TableKeyword::Absent;
        let mut has_registry = false;
        let mut options: Option<String> = None;
        let mut cursor = given.walk();
        for argument in given.named_children(&mut cursor) {
            match argument.kind() {
                "keyword_argument" => {
                    let part = |field| argument.child_by_field_name(field);
                    match part("name").map(|name| self.slice(name)) {
                        Some("table") => {
                            table = part("value")
                                .map_or(TableKeyword::Unread(None), |value| self.told(value));
                        }
                        Some("registry") => has_registry = true,
                        _ => {}
                    }
                }
                "dictionary_splat" => {
                    let written = argument.named_child(0);
                    let name = written.and_then(|written| dotted_name(written, self.source));
                    options = Some(name.map_or_else(|| "**".into(), |name| format!("**{name}")));
                }
                _ => {}
            }
        }
        // `**options` may hold `table`, unless it is stated beside it: Python
        // takes no keyword twice.
        if table == TableKeyword::Absent && options.is_some() {
            table = TableKeyword::Unread(options);
        }
        if table != TableKeyword::Absent || has_registry {
            self.analysis.module_facts.class_tables.push(ClassTable {
                class: span_of(class, self.source),
                table,
                has_registry,
            });
        }
    }

    fn told(&self, value: Node<'_>) -> TableKeyword {
        let value = unwrap_python_value(value);
        match value.kind() {
            "true" => TableKeyword::Is(true),
            "false" | "none" => TableKeyword::Is(false),
            _ => TableKeyword::Unread(dotted_name(value, self.source)),
        }
    }
}
