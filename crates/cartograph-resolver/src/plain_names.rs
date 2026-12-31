//! Which function of a TypeScript file a plain name means.

use std::collections::HashMap;

use cartograph_parser::model::{FileAnalysis, Span, Symbol, SymbolKind};

use crate::urlconf::contains;

/// What the graph calls a function, and where it is declared.
#[derive(Debug, Clone)]
pub(crate) struct Declared {
    /// Its file and its full name (#301).
    pub(crate) id: (String, String),
    pub(crate) line: u32,
}

impl Declared {
    pub(crate) fn of(file: &FileAnalysis, symbol: &Symbol) -> Self {
        Self {
            id: (file.path.clone(), symbol.qualified.clone()),
            line: symbol.span.start_line,
        }
    }
}

/// The functions and variables of a file, by name.
///
/// Members of an object and of a class are not among them: `load()` never
/// reaches `api.load`. One that a named function or class holds is here only
/// to hide those further out: a call that means it is not followed.
#[derive(Debug)]
pub(crate) struct PlainNames<'f> {
    file: &'f FileAnalysis,
    by_name: HashMap<&'f str, Vec<&'f Symbol>>,
}

impl<'f> PlainNames<'f> {
    pub(crate) fn of(file: &'f FileAnalysis) -> Self {
        let mut by_name: HashMap<&str, Vec<&Symbol>> = HashMap::new();
        for symbol in &file.symbols {
            if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Variable) {
                by_name.entry(&symbol.name).or_default().push(symbol);
            }
        }
        Self { file, by_name }
    }

    /// The function `name` means to whoever reaches the file from outside.
    pub(crate) fn seen_from_outside(&self, name: &str) -> Option<Declared> {
        self.innermost(name, |container| container.is_none())
    }

    /// The one it means at `call`, in the file: `load` in
    /// `const Panel = memo(() => { function load() {} … })` is the function
    /// there, and no call from elsewhere reaches it.
    pub(crate) fn seen_at(&self, name: &str, call: Span) -> Option<Declared> {
        self.innermost(name, |container| {
            container.is_none_or(|container| contains(container, call))
        })
    }

    /// The one whose declaration holds `binding`.
    pub(crate) fn bound_at(&self, name: &str, binding: Span) -> Option<Declared> {
        let named = self.by_name.get(name)?.iter();
        let bound = named
            .filter(|symbol| symbol.enclosing.is_none() && contains(symbol.span, binding))
            .max_by_key(|symbol| (symbol.span.start_line, symbol.span.start_column))?;
        self.innermost(name, |container| container == bound.container)
    }

    /// The function `name` that is declared furthest in, of those whose
    /// container `may_be`. `None` when two are declared there: which one a call
    /// reaches depends on what ran.
    fn innermost(&self, name: &str, may_be: impl Fn(Option<Span>) -> bool) -> Option<Declared> {
        let place = |symbol: &Symbol| symbol.container.map(|c| (c.start_line, c.start_column));
        let named = self.by_name.get(name)?.iter().copied();
        let seen: Vec<&Symbol> = named.filter(|symbol| may_be(symbol.container)).collect();
        let furthest_in = seen.iter().map(|symbol| place(symbol)).max()?;
        let mut there = seen.into_iter().filter(|s| place(s) == furthest_in);
        match (there.next(), there.next()) {
            // A variable that is no `const` of the module is not known to hold
            // a function, and is no node.
            (Some(only), None)
                if only.enclosing.is_none()
                    && (only.kind == SymbolKind::Function || only.value_span.is_some()) =>
            {
                Some(Declared::of(self.file, only))
            }
            _ => None,
        }
    }
}
