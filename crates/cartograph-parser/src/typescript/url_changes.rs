//! What may change an object of addresses (#343).
//!
//! `URLS.orders` is the text its object literal gives it only while nothing
//! writes another there. Every use of such an object is looked at, and of
//! every import, which may be one of another file: a member read leaves it as
//! it is, an assignment changes that member, and code the object is given to
//! may change any member of it.

use std::collections::HashSet;

use tree_sitter::Node;

use super::outline::Outline;
use super::{Walker, has_keyword_child, is_delete, unwrap_typescript_value};
use crate::syntax::text_of;
use crate::url_values::{NamedUrlValue, UrlChange, UrlChangeKind, UrlEntry, UrlValue};

/// The functions that write to the object they are given first.
const WRITERS: [(&str, &str); 8] = [
    ("Object", "assign"),
    ("Object", "defineProperty"),
    ("Object", "defineProperties"),
    ("Object", "setPrototypeOf"),
    ("Reflect", "set"),
    ("Reflect", "defineProperty"),
    ("Reflect", "deleteProperty"),
    ("Reflect", "setPrototypeOf"),
];

impl Walker<'_> {
    /// The changes the file may make to the objects `named` holds, and to
    /// what it imports.
    pub(super) fn url_changes(
        &self,
        root: Node<'_>,
        named: &[NamedUrlValue],
        outline: &Outline<'_, '_>,
    ) -> Vec<UrlChange> {
        let objects: std::collections::HashMap<&str, &UrlValue> = named
            .iter()
            .filter(|constant| !matches!(constant.value, UrlValue::Text(_) | UrlValue::Joined(_)))
            .map(|constant| (constant.name.as_str(), &constant.value))
            .collect();
        let mut imports: HashSet<&str> = HashSet::new();
        for import in &self.analysis.imports {
            let named = import.named.iter();
            imports.extend(named.map(|n| n.local.as_deref().unwrap_or(n.imported.as_str())));
            imports.extend(import.default_name.as_deref());
            imports.extend(import.namespace_name.as_deref());
        }
        if objects.is_empty() && imports.is_empty() {
            return Vec::new();
        }
        let mut seen: HashSet<UrlChange> = HashSet::new();
        let mut changes = Vec::new();
        for (at, name) in outline.reads(&outline.range(0)) {
            let own = objects.get(name).copied();
            if own.is_none() && !imports.contains(name) {
                continue;
            }
            for mut change in self.changes_at(*at, name, outline) {
                // What is handed on is text, unless it holds something. What
                // an import holds is not known here.
                let may_hold = own.is_none_or(|value| holds_more(value, &change.path[1..]));
                // `const group = URLS[key]` is not read, so nothing says what
                // is done to `group`.
                if matches!(&change.how, UrlChangeKind::Held(by) if !objects.contains_key(by.as_str()))
                {
                    change.how = UrlChangeKind::Handed;
                }
                if (change.how != UrlChangeKind::Written && !may_hold)
                    // `(urls) => urls.push(url)` uses a name of its own.
                    || (self.hidden_names.contains(*name)
                        && self.is_shadowed(name, outline.nodes[*at]))
                {
                    continue;
                }
                if seen.insert(change.clone()) {
                    changes.push(change);
                }
            }
        }
        changes.extend(self.changed_by_themselves(root, &objects, outline));
        changes
    }

    /// The objects a function of their own may write to, by `this`.
    fn changed_by_themselves(
        &self,
        root: Node<'_>,
        objects: &std::collections::HashMap<&str, &UrlValue>,
        outline: &Outline<'_, '_>,
    ) -> Vec<UrlChange> {
        let mut changes = Vec::new();
        let mut cursor = root.walk();
        for statement in root.named_children(&mut cursor) {
            let declaration = statement
                .child_by_field_name("declaration")
                .unwrap_or(statement);
            if declaration.kind() != "lexical_declaration" {
                continue;
            }
            let mut inner = declaration.walk();
            for declarator in declaration.named_children(&mut inner) {
                let Some(name) = declarator
                    .child_by_field_name("name")
                    .map(|name| self.text(name))
                    .filter(|name| matches!(objects.get(name.as_str()), Some(UrlValue::Object(_))))
                else {
                    continue;
                };
                let Some(at) = outline.find(declarator) else {
                    continue;
                };
                let writes = |change: &UrlChange| {
                    change.how == UrlChangeKind::Written || change.path.len() == 1
                };
                if outline.range(at).any(|at| {
                    outline.kinds[at] == "this"
                        && self.changes_at(at, "this", outline).iter().any(writes)
                }) {
                    changes.push(UrlChange {
                        path: vec![name],
                        how: UrlChangeKind::Written,
                    });
                }
            }
        }
        changes
    }

    /// What this use of a name may change of the object it holds.
    fn changes_at(&self, at: usize, name: &str, outline: &Outline<'_, '_>) -> Vec<UrlChange> {
        let Some((change, members)) = self.change_at(at, name, outline) else {
            return Vec::new();
        };
        let Some(members) = members else {
            return vec![change];
        };
        let of_the_member = |member| {
            let mut change = change.clone();
            change.path.push(member);
            change
        };
        members.into_iter().map(of_the_member).collect()
    }

    /// See [`Self::changes_at`]. With members, it is what those hold that is
    /// concerned, and not the object: `const { orders } = urls`.
    fn change_at(
        &self,
        at: usize,
        name: &str,
        outline: &Outline<'_, '_>,
    ) -> Option<(UrlChange, Option<Vec<String>>)> {
        let mut path = vec![name.to_owned()];
        let mut at = at;
        let mut members = None;
        let how = loop {
            let node = outline.nodes[at];
            let parent = outline.parent_node(at)?;
            if unwrap_typescript_value(parent) != parent {
                at = outline.parent(at);
                continue;
            }
            let field_is = |field: &str| parent.child_by_field_name(field) == Some(node);
            match parent.kind() {
                "member_expression" | "subscript_expression" => {
                    if !field_is("object") {
                        return None; // `other[name]`
                    }
                    path.push(self.member_key(parent).unwrap_or_else(|| "*".to_owned()));
                    at = outline.parent(at);
                }
                "assignment_expression" | "augmented_assignment_expression" => {
                    break if field_is("left") {
                        UrlChangeKind::Written
                    } else {
                        UrlChangeKind::Handed
                    };
                }
                "assignment_pattern" | "object_assignment_pattern" if field_is("right") => {
                    break UrlChangeKind::Handed;
                }
                // `[urls.orders] = …`, `({ orders: urls.orders } = …)`.
                "array_pattern"
                | "pair_pattern"
                | "rest_pattern"
                | "assignment_pattern"
                | "object_assignment_pattern"
                | "update_expression" => break UrlChangeKind::Written,
                "unary_expression" if is_delete(parent) => break UrlChangeKind::Written,
                "for_in_statement" if field_is("left") => break UrlChangeKind::Written,
                "arguments" => {
                    let (how, gives_members) = self.given(at, outline)?;
                    members = gives_members.then(|| vec!["*".to_owned()]);
                    break how;
                }
                "variable_declarator" => {
                    let target = parent.child_by_field_name("name")?;
                    if !field_is("value") {
                        return None; // its declaration
                    }
                    if target.kind() != "identifier" {
                        members = Some(self.taken_members(target));
                        break UrlChangeKind::Handed;
                    }
                    break held(outline.parent(at), outline, self.source)?;
                }
                "pair" if field_is("value") => {
                    break held(outline.parent(at), outline, self.source)?;
                }
                "object" => break held(outline.parent(at), outline, self.source)?,
                // `{ ...urls }` copies what the object has, and shares what
                // that holds.
                "spread_element" => {
                    let how = held(outline.parent(at), outline, self.source)?;
                    if how == UrlChangeKind::Handed {
                        members = Some(vec!["*".to_owned()]);
                    }
                    break how;
                }
                "binary_expression" => {
                    // `given ?? urls` is the object itself.
                    let operator = parent.child_by_field_name("operator")?;
                    if !matches!(operator.kind(), "||" | "&&" | "??") {
                        return None;
                    }
                    break UrlChangeKind::Handed;
                }
                kind if only_reads(kind) => return None,
                "call_expression" if !field_is("arguments") => return None,
                "new_expression" | "ternary_expression"
                    if field_is("constructor") || field_is("condition") =>
                {
                    return None;
                }
                _ => break UrlChangeKind::Handed,
            }
        };
        Some((UrlChange { path, how }, members))
    }

    /// The members a pattern takes out of an object, `*` for any.
    fn taken_members(&self, pattern: Node<'_>) -> Vec<String> {
        let any = || "*".to_owned();
        if pattern.kind() != "object_pattern" {
            return vec![any()];
        }
        let mut cursor = pattern.walk();
        let taken = pattern
            .named_children(&mut cursor)
            .map(|part| match part.kind() {
                "shorthand_property_identifier_pattern" => self.text(part),
                "object_assignment_pattern" => part
                    .child_by_field_name("left")
                    .filter(|left| left.kind() == "shorthand_property_identifier_pattern")
                    .map_or_else(any, |left| self.text(left)),
                "pair_pattern" => part
                    .child_by_field_name("key")
                    .and_then(|key| self.property_name(key))
                    .unwrap_or_else(any),
                _ => any(),
            });
        taken.collect()
    }

    /// What a call may do to the argument at `at`, and whether it is to what
    /// the argument's members hold only.
    fn given(&self, at: usize, outline: &Outline<'_, '_>) -> Option<(UrlChangeKind, bool)> {
        let arguments = outline.parent_node(at)?;
        let call = outline.parent_node(outline.parent(at))?;
        let mut cursor = arguments.walk();
        let is_first = arguments
            .named_children(&mut cursor)
            .find(|argument| argument.kind() != "comment")
            == Some(outline.nodes[at]);
        let method = (call.kind() == "call_expression")
            .then(|| self.global_method(call))
            .flatten();
        let Some((object, method)) = method else {
            return Some((UrlChangeKind::Handed, false));
        };
        if is_first && WRITERS.contains(&(object.as_str(), method.as_str())) {
            return Some((UrlChangeKind::Written, false));
        }
        match (object.as_str(), method.as_str()) {
            // They give what the object holds, `Object.values(urls)`, or the
            // object with its own members fixed.
            ("Object", "values" | "entries" | "assign" | "freeze") => {
                Some((UrlChangeKind::Handed, true))
            }
            // These give the object itself.
            ("Object", "seal" | "preventExtensions") => Some((UrlChangeKind::Handed, false)),
            // `Object.keys(urls)`, `JSON.stringify(urls)`.
            ("Object" | "Reflect" | "JSON" | "console", _) => None,
            _ => Some((UrlChangeKind::Handed, false)),
        }
    }
}

/// Where an object goes that is in another, or is given another name: into a
/// `const` of the module, which is followed, or somewhere else. `at` is what it
/// is in. `None` for one the module exports without a name, as nothing here
/// writes to it.
fn held(at: usize, outline: &Outline<'_, '_>, source: &str) -> Option<UrlChangeKind> {
    let mut at = at;
    loop {
        let node = outline.nodes[at];
        let holder = outline.parent(at);
        match node.kind() {
            "object" | "pair" | "spread_element" => {}
            "variable_declarator" => {
                let around = outline.parent(holder);
                let of_the_module = outline.kinds[around] == "program"
                    || (outline.kinds[around] == "export_statement"
                        && outline.kinds[outline.parent(around)] == "program");
                let name = node
                    .child_by_field_name("name")
                    .filter(|name| name.kind() == "identifier");
                let is_constant = has_keyword_child(outline.nodes[holder], "const");
                return Some(match name {
                    Some(name) if of_the_module && is_constant => {
                        UrlChangeKind::Held(text_of(name, source))
                    }
                    _ => UrlChangeKind::Handed,
                });
            }
            "export_statement" => return None,
            _ if unwrap_typescript_value(node) != node => {}
            _ => return Some(UrlChangeKind::Handed),
        }
        at = holder;
    }
}

/// Whether what is around an object only reads it, whichever child it is.
fn only_reads(kind: &str) -> bool {
    matches!(
        kind,
        "export_statement"
            | "export_specifier"
            | "import_specifier"
            | "import_clause"
            | "namespace_import"
            | "type_query"
            | "extends_clause"
            | "class_heritage"
            | "decorator"
            | "template_substitution"
            | "unary_expression"
            | "expression_statement"
            | "for_in_statement"
            | "if_statement"
            | "while_statement"
            | "jsx_opening_element"
            | "jsx_closing_element"
            | "jsx_self_closing_element"
            | "nested_identifier"
    )
}

/// Whether the member of a value at `path` may be an object, rather than text.
fn holds_more(value: &UrlValue, path: &[String]) -> bool {
    match value {
        UrlValue::Object(entries) => {
            let Some((key, rest)) = path.split_first() else {
                return true;
            };
            for entry in entries.iter().rev() {
                match entry {
                    UrlEntry::Property { value, .. } if key == "*" => {
                        if holds_more(value, rest) {
                            return true;
                        }
                    }
                    UrlEntry::Property { name, value } if name == key => {
                        return holds_more(value, rest);
                    }
                    UrlEntry::Property { .. } | UrlEntry::Open => {}
                    UrlEntry::Spread(_) => return true,
                }
            }
            false
        }
        UrlValue::Name(_) | UrlValue::Member { .. } => true,
        UrlValue::Text(_)
        | UrlValue::Joined(_)
        | UrlValue::QueryOrNothing(_)
        | UrlValue::Function(_)
        | UrlValue::Argument(_)
        | UrlValue::ArgumentOr { .. }
        | UrlValue::Call { .. }
        | UrlValue::Unread(_) => false,
    }
}
