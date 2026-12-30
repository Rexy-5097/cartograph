//! A file's syntax tree, read once into arrays (#246).
//!
//! What a file says about its axios instances takes several questions of the
//! whole tree, and of each declaration in it. Each used to walk the tree
//! again, and to ask tree-sitter for parents, which it finds by searching down
//! from the root. Here a node is an index in source order: its descendants are
//! the range after it, and its parent is a lookup.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::{collect_identifiers, has_keyword_child};

/// The named nodes under a root, in source order, the root first.
pub(super) struct Outline<'t, 's> {
    pub(super) nodes: Vec<Node<'t>>,
    /// Each node's kind.
    pub(super) kinds: Vec<&'static str>,
    /// Each node's nearest named ancestor; the root's own is itself.
    parents: Vec<usize>,
    /// The index after each node's last descendant.
    ends: Vec<usize>,
    /// The nodes that read a name, with it.
    reads: Vec<(usize, &'s str)>,
    /// The nodes that bind names for the code within them, with each.
    binds: Vec<(usize, String)>,
    /// The JSX elements.
    elements: Vec<usize>,
    /// The names an assignment gives another value.
    reassigned: HashSet<String>,
    /// The functions and variables the module declares, by name, `None` for a
    /// name declared twice. Read when first asked for.
    declared: OnceCell<HashMap<String, Option<usize>>>,
}

/// The entries of a list sorted by node that are in `range`.
fn within<T>(
    list: &[T],
    range: &std::ops::Range<usize>,
    at: impl Fn(&T) -> usize,
) -> std::ops::Range<usize> {
    let from = list.partition_point(|entry| at(entry) < range.start);
    let length = list[from..].partition_point(|entry| at(entry) < range.end);
    from..from + length
}

impl<'t, 's> Outline<'t, 's> {
    pub(super) fn new(root: Node<'t>, source: &'s str) -> Self {
        let mut outline = Self {
            nodes: Vec::new(),
            kinds: Vec::new(),
            parents: Vec::new(),
            ends: Vec::new(),
            reads: Vec::new(),
            binds: Vec::new(),
            elements: Vec::new(),
            reassigned: HashSet::new(),
            declared: OnceCell::new(),
        };
        let mut cursor = root.walk();
        let mut open: Vec<usize> = Vec::new();
        loop {
            let node = cursor.node();
            if node.is_named() {
                let at = outline.nodes.len();
                outline.push(node, open.last().copied().unwrap_or(0), source);
                if cursor.goto_first_child() {
                    open.push(at);
                    continue;
                }
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return outline;
                }
                if let Some(at) = open.pop() {
                    outline.ends[at] = outline.nodes.len();
                }
            }
        }
    }

    fn push(&mut self, node: Node<'t>, parent: usize, source: &'s str) {
        let at = self.nodes.len();
        let kind = node.kind();
        self.nodes.push(node);
        self.kinds.push(kind);
        self.parents.push(parent);
        self.ends.push(at + 1);
        if kind == "assignment_expression" {
            let target = node.child_by_field_name("left");
            if let Some(target) = target.filter(|target| {
                matches!(
                    target.kind(),
                    "identifier" | "object_pattern" | "array_pattern"
                )
            }) {
                let mut names = Vec::new();
                collect_identifiers(target, source, &mut names);
                self.reassigned.extend(names);
            }
        }
        let pattern = match kind {
            "identifier" | "shorthand_property_identifier" => {
                let name = node.utf8_text(source.as_bytes()).unwrap_or_default();
                self.reads.push((at, name));
                return;
            }
            "jsx_element" | "jsx_self_closing_element" => {
                self.elements.push(at);
                return;
            }
            "formal_parameters" => Some(node),
            "arrow_function" | "catch_clause" => node.child_by_field_name("parameter"),
            "for_in_statement" => node.child_by_field_name("left"),
            "for_statement" => node.child_by_field_name("initializer"),
            // `using x = …`, which the grammar reads as an assignment.
            "assignment_expression" if has_keyword_child(node, "using") => {
                node.child_by_field_name("left")
            }
            "variable_declarator"
            | "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "class_declaration" => node.child_by_field_name("name"),
            _ => None,
        };
        if let Some(pattern) = pattern {
            let mut names = Vec::new();
            collect_identifiers(pattern, source, &mut names);
            self.binds.extend(names.into_iter().map(|name| (at, name)));
        }
    }

    /// Whether an assignment gives `name` another value, anywhere in the file.
    pub(super) fn is_reassigned(&self, name: &str) -> bool {
        self.reassigned.contains(name)
    }

    /// The function or variable the module itself declares as `name`, unless it
    /// declares two.
    pub(super) fn declared_once(&self, name: &str, source: &str) -> Option<usize> {
        let declared = self.declared.get_or_init(|| {
            let mut declared = HashMap::new();
            let mut pending = vec![0];
            while let Some(at) = pending.pop() {
                match self.kinds[at] {
                    "program"
                    | "export_statement"
                    | "lexical_declaration"
                    | "variable_declaration" => pending.extend(self.children(at)),
                    "function_declaration" | "variable_declarator" => {
                        let name = self.nodes[at].child_by_field_name("name");
                        let name = name.and_then(|name| name.utf8_text(source.as_bytes()).ok());
                        if let Some(name) = name {
                            declared
                                .entry(name.to_owned())
                                .and_modify(|only| *only = None)
                                .or_insert(Some(at));
                        }
                    }
                    _ => {}
                }
            }
            declared
        });
        declared.get(name).copied().flatten()
    }

    pub(super) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(super) fn parent(&self, at: usize) -> usize {
        self.parents[at]
    }

    pub(super) fn parent_node(&self, at: usize) -> Option<Node<'t>> {
        (at > 0).then(|| self.nodes[self.parents[at]])
    }

    /// A node and its descendants.
    pub(super) fn range(&self, at: usize) -> std::ops::Range<usize> {
        at..self.ends[at]
    }

    /// Where `node` is.
    pub(super) fn find(&self, node: Node<'_>) -> Option<usize> {
        let start = node.start_byte();
        let from = self.nodes.partition_point(|n| n.start_byte() < start);
        (from..self.len())
            .take_while(|at| self.nodes[*at].start_byte() == start)
            .find(|at| self.nodes[*at].id() == node.id())
    }

    pub(super) fn children(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        let mut next = at + 1;
        std::iter::from_fn(move || {
            let child = (next < self.ends[at]).then_some(next)?;
            next = self.ends[child];
            Some(child)
        })
    }

    pub(super) fn field(&self, at: usize, name: &str) -> Option<usize> {
        let id = self.nodes[at].child_by_field_name(name)?.id();
        self.children(at)
            .find(|child| self.nodes[*child].id() == id)
    }

    pub(super) fn reads(&self, range: &std::ops::Range<usize>) -> &[(usize, &'s str)] {
        &self.reads[within(&self.reads, range, |(at, _)| *at)]
    }

    pub(super) fn binds(&self, range: &std::ops::Range<usize>) -> &[(usize, String)] {
        &self.binds[within(&self.binds, range, |(at, _)| *at)]
    }

    /// Every name bound anywhere in the file, imports aside. A name that is not
    /// here is not shadowed anywhere.
    pub(super) fn bound_names(&self) -> std::collections::HashSet<&str> {
        self.binds.iter().map(|(_, name)| name.as_str()).collect()
    }

    /// Whether the code in `range` renders an element.
    pub(super) fn renders(&self, range: &std::ops::Range<usize>) -> bool {
        !within(&self.elements, range, |at| *at).is_empty()
    }
}
