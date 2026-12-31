//! What the graph calls each declaration (#301, ADR-0025).
//!
//! ```text
//! def create(): …                      create
//! class AuditRepo:
//!     def create(self): …              AuditRepo.create
//! usersApi = { list() { … } }          usersApi.list
//! ```
//!
//! A graph node is identified by its kind, its name and its file. Named by its
//! own name only, the method and the function above were one node, and whatever
//! called the function reached what the method does. So a declaration is named
//! by the declarations around it as well, and of several that still have one
//! name the later ones are numbered: `create`, `create#2`. What is declared in a
//! function that nothing names, `run(() => { function load() {} })`, has no name
//! to go by there, and is numbered after the module's own.
//!
//! The names are made here, once for each file and from positions alone, and
//! every analysis uses them: two that describe one declaration then agree on
//! its node.

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::model::{
    FileAnalysis, Import, RouteDeclarationStyle, SourceLanguage, Span, Symbol, SymbolKind,
};

/// How deep declarations are named after what is around them. One below this is
/// named as if it were written directly in the last one counted: each name
/// holds all the names around it, so without a limit the names of a file
/// nested ten thousand deep would take gigabytes.
const MAX_DEPTH: usize = 32;

/// The declarations of a file that hold others, by where they are.
///
/// Those are the functions, methods and classes, and in TypeScript the
/// module's `const`s, which hold the members of an object and what is declared
/// in a callback: `const Panel = memo(() => { function load() {} })`.
#[derive(Debug)]
pub struct Scopes<'f> {
    /// In the order they start.
    holders: Vec<Holder<'f>>,
}

#[derive(Debug)]
struct Holder<'f> {
    symbol: &'f Symbol,
    /// The place in the list of the one directly around it.
    around: Option<usize>,
}

impl<'f> Scopes<'f> {
    /// Of `file`.
    #[must_use]
    pub fn of(file: &'f FileAnalysis) -> Self {
        let mut symbols: Vec<&Symbol> = file
            .symbols
            .iter()
            .filter(|symbol| holds_others(file.language, symbol))
            .collect();
        symbols.sort_by_key(|symbol| (start(symbol.span), Reverse(end(symbol.span))));
        // `export { a as b }` makes a second symbol of one declaration.
        symbols.dedup_by_key(|symbol| (symbol.kind, symbol.span));

        let mut holders: Vec<Holder<'f>> = Vec::with_capacity(symbols.len());
        let mut open: Vec<usize> = Vec::new();
        for symbol in symbols {
            while let Some(last) = open.last() {
                if within(symbol.span, holders[*last].symbol.span) {
                    break;
                }
                open.pop();
            }
            let around = open.last().copied();
            open.push(holders.len());
            holders.push(Holder { symbol, around });
        }
        Self { holders }
    }

    /// The declarations around `at`, the innermost first. One that is written
    /// exactly there is the first.
    pub fn around(&self, at: Span) -> impl Iterator<Item = &'f Symbol> + '_ {
        self.places_around(at)
            .map(|place| self.holders[place].symbol)
    }

    fn places_around(&self, at: Span) -> impl Iterator<Item = usize> + '_ {
        // Whatever holds `at` starts before it, and so is, or is around, the
        // last one that does.
        let started = self
            .holders
            .partition_point(|holder| start(holder.symbol.span) <= start(at));
        std::iter::successors(started.checked_sub(1), |place| self.holders[*place].around)
            .filter(move |place| within(at, self.holders[*place].symbol.span))
    }
}

fn holds_others(language: SourceLanguage, symbol: &Symbol) -> bool {
    match symbol.kind {
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Class => true,
        // Only a `const` at the top of a module has a value span.
        SymbolKind::Variable => language != SourceLanguage::Python && symbol.value_span.is_some(),
        _ => false,
    }
}

const fn start(span: Span) -> (u32, u32) {
    (span.start_line, span.start_column)
}

const fn end(span: Span) -> (u32, u32) {
    (span.end_line, span.end_column)
}

fn within(inner: Span, outer: Span) -> bool {
    start(outer) <= start(inner) && end(inner) <= end(outer)
}

/// Sets [`Symbol::qualified`] and [`Symbol::container`] of every symbol,
/// [`HttpCallObservation::caller`](crate::model::HttpCallObservation::caller)
/// of every request, and the handler of every route a decorator declares.
pub(crate) fn assign(analysis: &mut FileAnalysis) {
    let scopes = Scopes::of(analysis);
    let names = Names::of(analysis, &scopes);
    let symbols: Vec<(String, Option<Span>)> = analysis
        .symbols
        .iter()
        .map(|symbol| names.of_symbol(&scopes, symbol))
        .collect();
    let callers: Vec<Option<String>> = analysis
        .http_calls
        .iter()
        .map(|call| {
            let scope = call.enclosing.as_ref()?;
            let holder = scopes
                .places_around(call.span)
                .find(|place| scopes.holders[*place].symbol.name == *scope);
            Some(holder.map_or_else(|| scope.clone(), |place| names.holders[place].clone()))
        })
        .collect();
    let handlers: Vec<Option<String>> = analysis
        .routes
        .iter()
        .map(|route| {
            // What it decorates is the next thing that is declared.
            let next = scopes
                .holders
                .partition_point(|holder| start(holder.symbol.span) < end(route.span));
            let decorated = scopes.holders.get(next)?.symbol;
            let is_reference = matches!(
                route.style,
                RouteDeclarationStyle::UrlConfEntry | RouteDeclarationStyle::Registration
            );
            (!is_reference && route.handler.as_ref() == Some(&decorated.name))
                .then(|| names.holders[next].clone())
        })
        .collect();

    for (route, handler) in analysis.routes.iter_mut().zip(handlers) {
        route.handler = handler.or_else(|| route.handler.take());
    }
    for (symbol, (qualified, container)) in analysis.symbols.iter_mut().zip(symbols) {
        symbol.qualified = qualified;
        // What the walk has set stands where no declaration is around it.
        symbol.container = container.or(symbol.container);
    }
    for (call, caller) in analysis.http_calls.iter_mut().zip(callers) {
        call.caller = caller;
    }
}

/// The names of a file's [`Scopes`], by their places in them.
struct Names {
    holders: Vec<String>,
    /// How many of them each is written in, up to [`MAX_DEPTH`].
    depths: Vec<usize>,
}

impl Names {
    fn of(analysis: &FileAnalysis, scopes: &Scopes<'_>) -> Self {
        let mut names = Self {
            holders: Vec::with_capacity(scopes.holders.len()),
            depths: Vec::with_capacity(scopes.holders.len()),
        };
        // A class and a function of one name are nodes of two kinds.
        let mut met: HashMap<(bool, String), usize> = HashMap::new();
        // Those in a function that nothing names, by what comes before them.
        let mut unnamed: HashMap<(bool, &str), usize> = HashMap::new();
        let is_unnamed =
            |holder: &Holder<'_>| holder.around.is_none() && holder.symbol.container.is_some();
        let is_class = |symbol: &Symbol| symbol.kind == SymbolKind::Class;
        if scopes.holders.iter().any(is_unnamed) {
            for holder in &scopes.holders {
                if holder.around.is_none() && !is_unnamed(holder) {
                    let key = (is_class(holder.symbol), &*holder.symbol.name);
                    *unnamed.entry(key).or_default() += 1;
                }
            }
        }
        for holder in &scopes.holders {
            let around = names.naming(scopes, holder.around);
            let name = names.under(around, &holder.symbol.name);
            let count = if is_overload(analysis, holder.symbol) {
                1
            } else {
                let is_class = is_class(holder.symbol);
                let count = if is_unnamed(holder) {
                    unnamed.entry((is_class, &holder.symbol.name)).or_default()
                } else {
                    met.entry((is_class, name.clone())).or_default()
                };
                *count += 1;
                *count
            };
            names.holders.push(if count > 1 {
                format!("{name}#{count}")
            } else {
                name
            });
            names
                .depths
                .push(around.map_or(0, |place| names.depths[place] + 1));
        }
        names
    }

    /// The one, of `place` and those around it, whose name others are named
    /// after.
    fn naming(&self, scopes: &Scopes<'_>, place: Option<usize>) -> Option<usize> {
        let mut place = place;
        while let Some(at) = place.filter(|at| self.depths[*at] >= MAX_DEPTH) {
            place = scopes.holders[at].around;
        }
        place
    }

    fn under(&self, around: Option<usize>, name: &str) -> String {
        around.map_or_else(
            || name.to_owned(),
            |place| format!("{}.{name}", self.holders[place]),
        )
    }

    fn of_symbol(&self, scopes: &Scopes<'_>, symbol: &Symbol) -> (String, Option<Span>) {
        let mut around = scopes.places_around(symbol.span).peekable();
        let same = |place: &usize| {
            let holder = scopes.holders[*place].symbol;
            (holder.kind, holder.span) == (symbol.kind, symbol.span)
        };
        if let Some(own) = around.next_if(same) {
            let container = around.next().map(|place| scopes.holders[place].symbol.span);
            return (self.holders[own].clone(), container);
        }
        let holder = around.next();
        let naming = self.naming(scopes, holder);
        (
            self.under(naming, &symbol.name),
            holder.map(|place| scopes.holders[place].symbol.span),
        )
    }
}

/// Whether a symbol is a Python stub that `typing.overload` marks: it says how
/// the function below it may be called, and is no function of its own. What
/// another library calls `overload` has a body and is one.
fn is_overload(analysis: &FileAnalysis, symbol: &Symbol) -> bool {
    let typing = |import: &&Import| matches!(&*import.specifier, "typing" | "typing_extensions");
    symbol.decorators.iter().any(|decorator| {
        let mut imports = analysis.imports.iter().filter(typing);
        match decorator.rsplit_once('.') {
            Some((module, "overload")) => imports.any(|import| {
                let known_as = import.namespace_name.as_ref().unwrap_or(&import.specifier);
                import.named.is_empty() && known_as == module
            }),
            Some(_) => false,
            None => imports.any(|import| {
                import.named.iter().any(|named| {
                    named.imported == "overload"
                        && named.local.as_ref().unwrap_or(&named.imported) == decorator
                })
            }),
        }
    })
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use crate::Analyzer;
    use crate::model::{FileAnalysis, SourceLanguage, SymbolKind};

    fn analyse(path: &str, source: &str) -> FileAnalysis {
        let mut analyzer = Analyzer::new().expect("grammars load");
        analyzer.analyze_source(path, source).expect("parses")
    }

    /// The names of what is declared, except Python's variables, in order.
    fn names(path: &str, source: &str) -> Vec<String> {
        let file = analyse(path, source);
        let is_python = file.language == SourceLanguage::Python;
        let mut symbols = file.symbols;
        symbols.retain(|s| !is_python || s.kind != SymbolKind::Variable);
        symbols.into_iter().map(|s| s.qualified).collect()
    }

    #[test]
    fn a_python_declaration_is_named_by_what_is_around_it() {
        for (source, expected) in [
            ("def create(): pass\n", "create"),
            (
                "class A:\n    def create(self): pass\ndef create(): pass\n",
                "A A.create create",
            ),
            // Two on one line.
            ("class A:\n    def m(self): return 1\n", "A A.m"),
            (
                "class A:\n    class Inner:\n        def create(self): pass\n    def create(self):\n        class Local:\n            def go(self): pass\n",
                "A A.Inner A.Inner.create A.create A.create.Local A.create.Local.go",
            ),
            (
                "def deco(f):\n    def wrapper(): pass\n    return wrapper\ndef deco2(f):\n    def wrapper(): pass\n",
                "deco deco.wrapper deco2 deco2.wrapper",
            ),
            // The same name again, in one class and in one module.
            (
                "class Box:\n    @property\n    def item(self): pass\n    @item.setter\n    def item(self, v): pass\n",
                "Box Box.item Box.item#2",
            ),
            (
                "if X:\n    def save(): pass\nelse:\n    def save():\n        def inner(): pass\n",
                "save save#2 save#2.inner",
            ),
            // A class and a function are nodes of two kinds, and what is in
            // them is not.
            (
                "class x:\n    def f(self): pass\ndef x():\n    def f(): pass\n",
                "x x.f x x.f#2",
            ),
            // A variable is no function, and takes no number.
            ("create = None\ndef create(): pass\n", "create"),
        ] {
            assert_eq!(names("a.py", source).join(" "), expected, "{source}");
        }
    }

    #[test]
    fn a_stub_that_typing_marks_as_an_overload_takes_no_number() {
        let stubs = |import: &str, mark: &str| {
            let source = format!(
                "{import}\n@{mark}\ndef load(a: int): ...\n@{mark}\ndef load(a: str): ...\ndef load(a): pass\n"
            );
            names("a.py", &source).join(" ")
        };
        for (import, mark) in [
            ("from typing import overload", "overload"),
            ("from typing_extensions import overload as ov", "ov"),
            ("import typing", "typing.overload"),
            ("import typing as t", "t.overload"),
        ] {
            assert_eq!(stubs(import, mark), "load load load", "{import}");
        }
        // These have bodies, and each is a function.
        for (import, mark) in [
            ("from numba import overload", "overload"),
            ("import numba", "numba.overload"),
        ] {
            assert_eq!(stubs(import, mark), "load load#2 load#3", "{import}");
        }
    }

    #[test]
    fn a_typescript_declaration_is_named_by_what_is_around_it() {
        for (source, expected) in [
            (
                "const users = { list() {} }\nconst orders = { list() {} }\n",
                "users users.list orders orders.list",
            ),
            (
                "const store = create(() => ({ load: async () => 1 }))\n",
                "store store.load",
            ),
            (
                "const Panel = memo(() => { function load() {} })\nfunction load() {}\n",
                "Panel Panel.load load",
            ),
            (
                "class Users { static create() {} }\nclass Orders { static create() {} }\n",
                "Users Users.create Orders Orders.create",
            ),
            (
                "class Box { get item() { return 1 } set item(v) {} }\n",
                "Box Box.item Box.item#2",
            ),
            ("const Api = class { list() {} }\n", "Api Api.list"),
            (
                "export default class { list() {} }\n",
                "default default.list",
            ),
            // The signatures of an overload declare nothing.
            (
                "function f(a: string): void\nfunction f(a: number): void\nfunction f(a: any) {}\n",
                "f",
            ),
            // The exported name is another name of the one declaration.
            (
                "const load = () => { function go() {} }\nexport { load as fetchAll }\n",
                "load load.go load",
            ),
            // In a callback that nothing names: after the module's own, which
            // is what the file calls by the name, wherever it is written.
            ("run(() => { function go() {} })\n", "go"),
            (
                "run(() => { function go() { function on() {} } })\nrun(function () { function go() {} })\nexport function go() {}\n",
                "go#2 go#2.on go#3 go",
            ),
            (
                "run(() => { class A { go() {} } })\nclass A { go() {} }\n",
                "A#2 A#2.go A A.go",
            ),
        ] {
            assert_eq!(names("a.ts", source).join(" "), expected, "{source}");
        }
    }

    #[test]
    fn a_request_is_made_by_the_function_it_is_written_in() {
        for (path, source, expected) in [
            (
                "a.ts",
                "class A { load() { fetch('/a') } }\nfunction load() { fetch('/b') }\nfetch('/c')\n",
                vec![Some("A.load"), Some("load"), None],
            ),
            // A field of a class: the class, as before.
            (
                "a.ts",
                "class A { load = () => fetch('/a') }\n",
                vec![Some("A")],
            ),
            (
                "a.ts",
                "const Page = () => { const go = () => fetch('/a'); return go }\n",
                vec![Some("Page")],
            ),
            (
                "a.py",
                "import requests\nclass A:\n    def go(self): requests.get('/a')\ndef go(): requests.get('/b')\n",
                vec![Some("A.go"), Some("go")],
            ),
        ] {
            let file = analyse(path, source);
            let callers: Vec<Option<&str>> = file
                .http_calls
                .iter()
                .map(|c| c.caller.as_deref())
                .collect();
            assert_eq!(callers, expected, "{source}");
        }
    }

    #[test]
    fn a_decorated_handler_is_the_function_under_the_decorator() {
        let source = "\
from fastapi import FastAPI
app = FastAPI()
@app.get('/a')
@app.post('/a')
def handler(): ...
@app.get('/b')
async def handler(): ...
def create_app():
    @app.get('/c')
    @cached
    def handler(): ...
app.add_api_route('/d', handler)
";
        let file = analyse("a.py", source);
        let handlers = file.routes.iter().map(|r| r.handler.as_deref());
        assert_eq!(
            handlers.collect::<Vec<_>>(),
            [
                Some("handler"),
                Some("handler"),
                Some("handler#2"),
                Some("create_app.handler"),
                // A reference, as written.
                Some("handler"),
            ]
        );
    }

    /// Every name holds the names around it, so what is nested without end
    /// would take the square of its depth.
    #[test]
    fn names_do_not_grow_with_the_depth_without_end() {
        let mut source = String::new();
        for depth in 0..2_000 {
            let _ = write!(source, "function f{depth}() {{ ");
        }
        source.push_str(&"}".repeat(2_000));
        let names = names("a.ts", &source);
        assert_eq!(names.len(), 2_000);
        assert!(names.iter().all(|name| name.len() < 300));
        let apart: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(apart.len(), names.len());
    }
}
