//! The line a node is shown at.
//!
//! The first analysis to name a function creates its node, at the line where
//! that analysis saw it: a route at its decorator, a request or a query at the
//! call. So one function could be shown at a line that is not its own, and at
//! another line as soon as another analysis came first (#343). When the graph
//! is complete, this moves each function and class to the line that declares
//! it.
//!
//! An edge keeps its line, and so does what its evidence says: that is where
//! the claim was seen.

use std::collections::HashMap;

use cartograph_core::{Node, NodeKind};
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::model::{FileAnalysis, Symbol, SymbolKind};

/// Moves every function and class of `graph` to the line `files` declare it at.
///
/// A node is seen inside its declaration or at a decorator above it. One seen
/// anywhere else keeps the line it has: a declaration of that name further away
/// may be another function.
pub fn show_declarations(graph: &mut ArchitectureGraph, files: &[FileAnalysis]) {
    let mut declared: HashMap<String, Option<Declarations>> = graph
        .nodes()
        .filter(|node| has_a_declaration(node))
        .filter_map(|node| Some((node.location()?.file().to_owned(), None)))
        .collect();
    for file in files {
        if let Some(declarations) = declared.get_mut(&file.path) {
            *declarations = Some(Declarations::of(file));
        }
    }

    graph.set_lines(|node| {
        let at = node.location().filter(|_| has_a_declaration(node))?;
        let declarations = declared.get(at.file())?.as_ref()?;
        declarations.line_of(node.name(), at.line())
    });
}

fn has_a_declaration(node: &Node) -> bool {
    matches!(node.kind(), NodeKind::Function | NodeKind::Class)
}

/// What one file declares that a function or class node can stand for.
struct Declarations<'f> {
    by_name: HashMap<&'f str, Vec<&'f Symbol>>,
    /// All of them, by the line they start on.
    in_order: Vec<&'f Symbol>,
}

impl<'f> Declarations<'f> {
    fn of(file: &'f FileAnalysis) -> Self {
        let mut in_order: Vec<&Symbol> = file
            .symbols
            .iter()
            .filter(|symbol| {
                matches!(
                    symbol.kind,
                    SymbolKind::Function
                        | SymbolKind::Method
                        | SymbolKind::Class
                        | SymbolKind::Variable
                )
            })
            .collect();
        in_order.sort_by_key(|symbol| symbol.span.start_line);
        let mut by_name: HashMap<&str, Vec<&Symbol>> = HashMap::new();
        for symbol in &in_order {
            by_name.entry(&symbol.qualified).or_default().push(symbol);
        }
        Self { by_name, in_order }
    }

    /// The line of the declaration of `name` that was seen at line `at`.
    fn line_of(&self, name: &str, at: u32) -> Option<u32> {
        let named = self.by_name.get(name)?;
        // Seen inside it. The last to start is the innermost.
        named
            .iter()
            .rfind(|symbol| holds(symbol, at))
            .or_else(|| self.decorated_at(name, at))
            .map(|symbol| symbol.span.start_line)
    }

    /// The declaration under the decorator at `at`: a span starts at the `def`,
    /// and nothing else is declared between the two.
    fn decorated_at(&self, name: &str, at: u32) -> Option<&&'f Symbol> {
        let next = self
            .in_order
            .partition_point(|symbol| symbol.span.start_line <= at);
        self.in_order
            .get(next)
            .filter(|symbol| symbol.qualified == name && !symbol.decorators.is_empty())
    }
}

fn holds(symbol: &Symbol, line: u32) -> bool {
    (symbol.span.start_line..=symbol.span.end_line).contains(&line)
}
