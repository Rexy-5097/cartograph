//! Python calls on the path from a function to the model it reaches.
//!
//! ```text
//! orders_view  ──Call──►  load_orders  ──OrmAccess──►  Order  ──Queries──►  orders
//!  (views.py)             (helpers.py)                (models.py)
//! ```
//!
//! # Why
//!
//! A Django view rarely queries a model itself: it calls a helper, a service
//! or a selector that does. Without the call, `blast` on a table missed every
//! view behind a helper and `trace` from the view found nothing (issue #163).
//! The helper stays on the path as a node, as a client wrapper does
//! ([`crate::client_trace`], ADR-0012), so a reader can check each hop.
//!
//! # What resolves
//!
//! A call `f(…)` or `module.f(…)` made in a function or method, to a
//! module-level `def f`:
//!
//! - declared in the same file, or
//! - imported: `from app.helpers import f`, `from .helpers import f`, a
//!   re-export followed through [`ModuleIndex::resolve_python`], or a module
//!   bound by `import app.helpers as h`, `from app import helpers` or
//!   `import app.helpers`, followed as a URL conf's `views.f` is
//!   ([`crate::handlers`]).
//!
//! Only calls that reach an ORM access within four hops become edges. This is
//! not a general call graph, for the reason the client trace is not one.
//!
//! What `FastAPI` calls before an endpoint is no call that is written, and has
//! edges of the same kind: see [`depends`].
//!
//! # What refuses
//!
//! Resolution is by binding, never by name, and refuses whatever it cannot
//! prove:
//!
//! - **A shadowed name.** A parameter, an assignment, a loop or `with` target,
//!   a nested `def` or `class` in a function around the call, a `lambda`
//!   parameter or comprehension target around it, a module-scope rebinding, a
//!   `global`, or an import of the name inside another function: the call may
//!   reach that binding instead. The function-local model is the ORM's own
//!   ([`crate::orm`], issue #167). Another function's import is beside the
//!   point when the call sees an import of its own and every import of the
//!   name binds the same target (issue #204).
//! - **A name declared twice.** Which of two a call reaches depends on what
//!   ran, so a callee is refused when its module binds the name more than once:
//!   by a second `def`, a class, a variable or an import. A method or a nested
//!   function of the name does not bind it there, and is a node of its own
//!   (#301).
//! - **A decorated callee.** What the name is bound to is the decorator's
//!   return value, which is not read here.
//! - **A class.** `Order()` constructs; the ORM resolver already handles a
//!   model's construction as an access.
//! - **Methods.** `self.helper()` and `obj.method()` need the receiver's
//!   type. The `TypeScript` trace does not resolve `this.x()` either.
//! - **A star import** in the calling or the declaring file, which may rebind
//!   any name.
//! - **A deferred call.** One in a `lambda` body or a generator expression
//!   runs only if the function's caller invokes or iterates it, so the
//!   function does not make it. A list, set or dict comprehension runs at
//!   once, and its calls count.
//! - **Anything else**: builtins, third-party modules, `getattr`, a module
//!   path matching several files, and a call at module scope or directly in a
//!   class body, which no function makes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cartograph_core::{CommitId, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};
use cartograph_parser::model::{
    CallSite, Callee, FileAnalysis, Import, NameBinding, SourceLanguage, Span, Symbol, SymbolKind,
};

use crate::client_trace::MAX_CALL_HOPS;
use crate::imports::{ModuleIndex, Resolution};
use crate::orm::{AccessOwner, OrmAnalysis};
use crate::urlconf::contains;

mod callables;
mod depends;

pub use depends::Dependencies;

/// A function, identified by its file and full name: the graph's identity for
/// it. A callee is a function of its module, whose full name is its own.
type FunctionId = (String, String);

/// The declaration a call reaches, and how it was reached.
#[derive(Clone)]
struct Target {
    id: FunctionId,
    line: u32,
    how: String,
}

/// One call resolved to the function it runs.
struct ResolvedCall {
    from: FunctionId,
    from_line: u32,
    to: Target,
    at_file: String,
    at: Span,
    said: Said,
}

/// Who makes a call, for the evidence.
enum Said {
    /// The function `from`, where it is written.
    Calls,
    /// `FastAPI`, before it calls `from` (#318).
    Fastapi {
        /// `FastAPI calls get_user for `user` of read_order`.
        sentence: String,
        /// What is taken for granted, each a clause.
        assumes: Vec<String>,
    },
}

/// Where a name is read.
#[derive(Clone, Copy)]
struct Site {
    at: Span,
    /// The function whose signature that is in. A default and an annotation are
    /// evaluated when the `def` runs, and see neither its parameters nor its
    /// locals: `current_user=Depends(current_user)` names the module's.
    outside: Option<Span>,
}

impl Site {
    fn of(at: Span) -> Self {
        Self { at, outside: None }
    }

    /// Whether what `function`, which is around it, binds is seen here.
    fn sees(&self, function: &Symbol) -> bool {
        self.outside != Some(function.span)
    }
}

/// Adds `Call` edges along every Python call path that reaches an ORM access,
/// those of `dependencies` included.
///
/// Runs after the ORM edges, so a caller that also queries a model and a
/// helper that does are the nodes those edges already start from.
///
/// Returns how many were added.
///
/// # Errors
///
/// Propagates [`GraphError`] if the graph rejects an endpoint, which cannot
/// happen for nodes created here.
pub fn add_python_call_edges(
    graph: &mut ArchitectureGraph,
    files: &[FileAnalysis],
    modules: &ModuleIndex<'_>,
    orm: &OrmAnalysis,
    dependencies: &Dependencies,
    commit: Option<&CommitId>,
) -> Result<usize, GraphError> {
    // A class's `queryset` is an access by the class, and a class is never a
    // callee here.
    let accessing: HashSet<FunctionId> = orm
        .accesses
        .iter()
        .filter(|a| a.owner == AccessOwner::Function)
        .filter_map(|a| Some((a.file.clone(), a.handler.clone()?)))
        .collect();
    if accessing.is_empty() {
        return Ok(0);
    }

    let calls = resolve_calls(files, modules);
    let by_calls = reaching_functions(&calls, &accessing);
    let by_dependencies = dependencies.reaching(&by_calls);

    let mut seen: HashSet<(&FunctionId, &FunctionId)> = HashSet::new();
    let mut added = 0;
    // A call that is written comes first: it is the better evidence.
    for call in calls.iter().chain(&dependencies.calls) {
        let reaches = match call.said {
            Said::Calls => by_calls.contains_key(&call.to.id),
            Said::Fastapi { .. } => by_dependencies.contains_key(&call.to.id),
        };
        if !reaches || !seen.insert((&call.from, &call.to.id)) {
            continue;
        }
        let source = graph
            .node_for(
                NodeKind::Function,
                call.from.1.clone(),
                SourceLocation::new(call.from.0.clone(), call.from_line).ok(),
            )
            .map_err(|_| bad_node())?;
        let target = graph
            .node_for(
                NodeKind::Function,
                call.to.id.1.clone(),
                SourceLocation::new(call.to.id.0.clone(), call.to.line).ok(),
            )
            .map_err(|_| bad_node())?;
        let ending = match by_calls.get(&call.to.id) {
            Some(0) => "uses a model through the ORM",
            Some(_) => "reaches one through a call it makes",
            None => "reaches one through a dependency of its own",
        };
        graph.add_edge(EdgeSpec {
            source,
            target,
            kind: EdgeKind::Call,
            confidence: Provenance::StaticImportResolution.prior_confidence(),
            provenance: Provenance::StaticImportResolution,
            evidence: Evidence::new(call.evidence(ending)).map_err(|_| bad_node())?,
            location: SourceLocation::new(call.at_file.clone(), call.at.start_line)
                .map_err(|_| bad_node())?,
            commit: commit.cloned(),
        })?;
        added += 1;
    }
    Ok(added)
}

impl ResolvedCall {
    fn evidence(&self, ending: &str) -> String {
        let how = &self.to.how;
        match &self.said {
            Said::Calls => format!(
                "{} calls {}, {how}, which {ending}",
                self.from.1, self.to.id.1
            ),
            Said::Fastapi { sentence, assumes } if assumes.is_empty() => {
                format!("{sentence}, {how}, which {ending}")
            }
            Said::Fastapi { sentence, assumes } => format!(
                "{sentence}, {how}, which {ending} [assumes {}]",
                assumes.join("; ")
            ),
        }
    }
}

/// The functions a call may end at, and how many calls each is from an ORM
/// access: fewer than [`MAX_CALL_HOPS`], following calls backwards.
///
/// Grown one layer per round, from the layer before it only, so a caller
/// is never more than [`MAX_CALL_HOPS`] edges from the access however the
/// calls happen to be ordered.
fn reaching_functions(
    calls: &[ResolvedCall],
    accessing: &HashSet<FunctionId>,
) -> HashMap<FunctionId, usize> {
    let mut reaching: HashMap<FunctionId, usize> =
        accessing.iter().map(|id| (id.clone(), 0)).collect();
    let mut layer = accessing.clone();
    for hops in 1..MAX_CALL_HOPS {
        let next: HashSet<FunctionId> = calls
            .iter()
            .filter(|call| layer.contains(&call.to.id) && !reaching.contains_key(&call.from))
            .map(|call| call.from.clone())
            .collect();
        if next.is_empty() {
            break;
        }
        reaching.extend(next.iter().map(|id| (id.clone(), hops)));
        layer = next;
    }
    reaching
}

/// Every Python call that resolves to one module-level function.
///
/// What a reference resolves to is memoised per (file, reference); whether
/// the call can see that binding is decided per call.
///
/// The callee is resolved before anything else is asked of the call, and only
/// a call whose name some declaration or import in the file binds is resolved
/// at all: most calls in a large module reach a builtin, a method or another
/// module's name, and those need neither a caller nor a binding check. What
/// remains is answered through each file's [`FileIndex`], so the cost grows
/// with the size of the file, not with its calls times its symbols, which
/// made one 40,000-function module take 45 seconds (issue #222).
fn resolve_calls<'a>(files: &'a [FileAnalysis], modules: &ModuleIndex<'a>) -> Vec<ResolvedCall> {
    let mut memo: HashMap<(String, String), Option<Target>> = HashMap::new();
    let mut indexes = Indexes::default();
    let mut resolved = Vec::new();
    for file in files {
        if file.language != SourceLanguage::Python || has_star_import(file) {
            continue;
        }
        for call in &file.calls {
            if call.bound_in_expression || call.deferred {
                continue;
            }
            let (root, reference) = match &call.callee {
                Callee::Identifier { name } => (name.as_str(), name.clone()),
                Callee::Member { object, property } => {
                    let Some(first) = object.first() else {
                        continue;
                    };
                    (first.as_str(), format!("{}.{property}", object.join(".")))
                }
            };
            if !indexes.of(file).may_bind(root, &call.callee) {
                continue; // nothing in the file binds it, so it resolves to nothing
            }
            let Some(target) = memo
                .entry((file.path.clone(), reference.clone()))
                .or_insert_with(|| {
                    resolve_reference(modules, &mut indexes, file, &call.callee, &reference)
                })
                .clone()
            else {
                continue;
            };
            let index = indexes.of(file);
            let Some((caller, caller_line)) = index.caller_of(call) else {
                continue;
            };
            if index.shadows(root, call.span)
                || index.import_unseen_or_disputed(modules, root, &call.callee, Site::of(call.span))
            {
                continue;
            }
            let from = (file.path.clone(), caller);
            if from == target.id {
                continue; // recursion is not a relationship worth an edge
            }
            resolved.push(ResolvedCall {
                from,
                from_line: caller_line,
                to: target,
                at_file: file.path.clone(),
                at: call.span,
                said: Said::Calls,
            });
        }
    }
    resolved
}

/// The module-level function a call's reference names, if exactly one.
fn resolve_reference<'a>(
    modules: &ModuleIndex<'a>,
    indexes: &mut Indexes<'a>,
    file: &'a FileAnalysis,
    callee: &Callee,
    reference: &str,
) -> Option<Target> {
    let (declared_in, name, line, how) = declared_by(modules, indexes, file, callee, reference)?;
    let declaring = modules.file(&declared_in)?;
    indexes
        .of(declaring)
        .callable_function(&name)
        .then_some(Target {
            id: (declared_in, name),
            line,
            how,
        })
}

/// The module-level declaration a reference names: its file, its name, its line
/// and how it was reached. What kind it is, and whether the name is bound to
/// anything else there, is not asked.
fn declared_by<'a>(
    modules: &ModuleIndex<'a>,
    indexes: &mut Indexes<'a>,
    file: &'a FileAnalysis,
    callee: &Callee,
    reference: &str,
) -> Option<(String, String, u32, String)> {
    Some(match callee {
        Callee::Identifier { name } => {
            // What `ModuleIndex::resolve_python` answers first, without its
            // scan of the file's symbols.
            if let Some(line) = indexes.of(file).declaration_line(name) {
                (
                    file.path.clone(),
                    name.clone(),
                    line,
                    format!("declared in the same file at line {line}"),
                )
            } else {
                visit(file.symbols.len() + file.imports.len());
                match modules.resolve_python(file, name) {
                    Resolution::Local { line } => (
                        file.path.clone(),
                        name.clone(),
                        line,
                        format!("declared in the same file at line {line}"),
                    ),
                    resolution @ Resolution::Declared { .. } => {
                        let how = resolution.explain();
                        let Resolution::Declared {
                            file: at,
                            name,
                            line,
                            ..
                        } = resolution
                        else {
                            return None;
                        };
                        (at, name, line, how)
                    }
                    // A builtin, a package, or a name bound twice: none of
                    // those is a declaration this analysis can point at.
                    _ => return None,
                }
            }
        }
        Callee::Member { .. } => {
            visit(file.symbols.len() + file.imports.len());
            let (at, name, line, route) =
                crate::handlers::resolve_reference(modules, file, reference)?;
            let how = format!("declared at {at}:{line} via {route}");
            (at, name, line, how)
        }
    })
}

/// Whether `from m import *` appears anywhere in the file.
fn has_star_import(file: &FileAnalysis) -> bool {
    file.imports
        .iter()
        .any(|import| import.namespace_name.as_deref() == Some("*"))
}

/// The [`FileIndex`] of each file a call is resolved in or to, built the
/// first time it is needed.
#[derive(Default)]
struct Indexes<'a> {
    by_path: HashMap<&'a str, FileIndex<'a>>,
}

impl<'a> Indexes<'a> {
    fn of(&mut self, file: &'a FileAnalysis) -> &FileIndex<'a> {
        self.by_path
            .entry(file.path.as_str())
            .or_insert_with(|| FileIndex::new(file))
    }
}

/// One file's symbols, name bindings and imports, arranged so each question a
/// call asks of them reads only the entries that can answer it (issue #222).
///
/// Every answer is the one a scan of the whole file gives: [`Self::shadows`]
/// is [`crate::orm::shadows_model`], and [`Self::caller_of`] and
/// [`Self::callable_function`] are the scans this module made before. Only how
/// the entries are found differs. A definition or binding that answers a
/// question about a position lies on that position's line or in a scope that
/// covers it, so [`Self::covering`] lists, for each line, the functions,
/// methods and classes whose spans cover it.
struct FileIndex<'a> {
    file: &'a FileAnalysis,
    has_star_import: bool,
    /// For each line, the indexes in `file.symbols` of the functions, methods
    /// and classes whose spans cover it, in source order.
    covering: Vec<Vec<usize>>,
    /// Indexes in `file.symbols`, by name, in source order.
    symbols: HashMap<&'a str, Vec<usize>>,
    /// Indexes in `file.name_bindings`, by name.
    bindings: HashMap<&'a str, Vec<usize>>,
    /// Indexes in `file.depends.bindings`, by name.
    dependency_bindings: HashMap<&'a str, Vec<usize>>,
    /// Indexes in `file.imports` of the imports that bind each name: by a
    /// named import, as a module alias, or as the package of `import a.b`.
    imports: HashMap<&'a str, Vec<usize>>,
    /// Where each name's imports are, worked out once per name.
    import_scopes: RefCell<HashMap<&'a str, ImportScopes>>,
}

/// Where the imports binding one name are, relative to functions.
struct ImportScopes {
    /// Imports inside at least one function or method.
    local: usize,
    /// How many of those each function holds as the innermost function
    /// around them, by its index in `file.symbols`.
    innermost_function: HashMap<usize, usize>,
    /// An import directly at module scope, which every function sees.
    at_module_scope: bool,
    /// Functions an import is directly in, so that the function and the
    /// functions nested in it see it.
    directly_in: HashSet<usize>,
    /// Whether every import binds the name to the same target.
    one_target: bool,
    /// The target is a package, bound by `import name.sub` forms only. Those
    /// all bind the package, but each makes only its own submodule an
    /// attribute of it, so which one the call sees matters.
    package: bool,
    /// Each `import name.sub` by its specifier: whether one is at module
    /// scope, and the functions one is directly in.
    package_imports: HashMap<String, (bool, HashSet<usize>)>,
}

impl<'a> FileIndex<'a> {
    fn new(file: &'a FileAnalysis) -> Self {
        visit(file.symbols.len() + file.name_bindings.len() + file.imports.len());
        let lines = file
            .symbols
            .iter()
            .filter(|s| is_scope(s))
            .map(|s| s.span.end_line as usize + 1)
            .max()
            .unwrap_or(0);
        let mut covering: Vec<Vec<usize>> = vec![Vec::new(); lines];
        let mut symbols: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (i, s) in file.symbols.iter().enumerate() {
            symbols.entry(s.name.as_str()).or_default().push(i);
            if is_scope(s) {
                let lines = s.span.start_line as usize..=s.span.end_line as usize;
                visit(lines.clone().count());
                for line in lines {
                    covering[line].push(i);
                }
            }
        }
        let by_name = |all: &'a [NameBinding]| {
            let mut bindings: HashMap<&'a str, Vec<usize>> = HashMap::new();
            for (i, b) in all.iter().enumerate() {
                bindings.entry(b.name.as_str()).or_default().push(i);
            }
            bindings
        };
        let mut imports: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (i, import) in file.imports.iter().enumerate() {
            let named = import
                .named
                .iter()
                .map(|n| n.local.as_deref().unwrap_or(n.imported.as_str()));
            let package = (import.named.is_empty() && import.namespace_name.is_none())
                .then(|| import.specifier.split('.').next())
                .flatten();
            for name in named.chain(import.namespace_name.as_deref()).chain(package) {
                let at = imports.entry(name).or_default();
                if at.last() != Some(&i) {
                    at.push(i);
                }
            }
        }
        Self {
            file,
            has_star_import: has_star_import(file),
            covering,
            symbols,
            bindings: by_name(&file.name_bindings),
            dependency_bindings: by_name(&file.depends.bindings),
            imports,
            import_scopes: RefCell::new(HashMap::new()),
        }
    }

    /// The functions, methods and classes whose spans cover a line.
    fn covering(&self, line: u32) -> impl Iterator<Item = (usize, &'a Symbol)> + '_ {
        let file = self.file;
        self.covering
            .get(line as usize)
            .into_iter()
            .flatten()
            .inspect(|_| visit(1))
            .map(move |&i| (i, &file.symbols[i]))
    }

    fn symbols_named(&self, name: &str) -> impl Iterator<Item = &'a Symbol> + '_ {
        let file = self.file;
        self.symbols
            .get(name)
            .into_iter()
            .flatten()
            .inspect(|_| visit(1))
            .map(move |&i| &file.symbols[i])
    }

    fn bindings_named(&self, name: &str) -> impl Iterator<Item = &'a NameBinding> + '_ {
        let file = self.file;
        self.bindings
            .get(name)
            .into_iter()
            .flatten()
            .inspect(|_| visit(1))
            .map(move |&i| &file.name_bindings[i])
    }

    fn imports_of(&self, name: &str) -> impl Iterator<Item = &'a Import> + '_ {
        let file = self.file;
        self.imports
            .get(name)
            .into_iter()
            .flatten()
            .inspect(|_| visit(1))
            .map(move |&i| &file.imports[i])
    }

    /// Whether anything in the file may bind the name a call starts with: a
    /// module-level declaration, for a bare name, or an import. Without one,
    /// [`resolve_reference`] answers nothing, so asking it is skipped.
    fn may_bind(&self, root: &str, callee: &Callee) -> bool {
        self.imports.contains_key(root)
            || (matches!(callee, Callee::Identifier { .. })
                && self.declaration_line(root).is_some())
    }

    /// The line of the module-level declaration `ModuleIndex::resolve_python`
    /// answers [`Resolution::Local`] with: the first class, function,
    /// variable or enum of that name outside any other declaration.
    fn declaration_line(&self, name: &str) -> Option<u32> {
        self.symbols_named(name)
            .find(|s| {
                s.enclosing.is_none()
                    && matches!(
                        s.kind,
                        SymbolKind::Class
                            | SymbolKind::Function
                            | SymbolKind::Variable
                            | SymbolKind::Enum
                    )
            })
            .map(|s| s.span.start_line)
    }

    /// The full name of the function or method that makes a call, and the line
    /// it is declared on.
    ///
    /// The parser's scope, confirmed by a declaration that holds the call, as
    /// the `TypeScript` trace confirms it: a call in a class body is scoped to
    /// the class, and no function makes it.
    fn caller_of(&self, call: &CallSite) -> Option<(String, u32)> {
        let origin = call.enclosing.as_deref()?;
        self.covering(call.span.start_line)
            .map(|(_, s)| s)
            .filter(|s| {
                s.name == origin
                    && matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                    && contains(s.span, call.span)
            })
            // Of nested declarations that both hold it, the innermost starts
            // last.
            .max_by_key(|s| (s.span.start_line, s.span.start_column))
            .map(|s| (s.qualified.clone(), s.span.start_line))
    }

    /// Whether `name` in this file is one undecorated module-level function,
    /// and nothing else in the file is bound to it.
    fn callable_function(&self, name: &str) -> bool {
        self.only_declaration(name)
            .is_some_and(|only| only.kind == SymbolKind::Function && only.decorators.is_empty())
    }

    /// The module-level declaration of `name`, when nothing else in the file is
    /// bound to it.
    fn only_declaration(&self, name: &str) -> Option<&'a Symbol> {
        if self.file.language != SourceLanguage::Python
            || self.has_star_import
            // `crate::handlers::binds_by_import`: a named import or a module
            // alias, not the package of `import a.b`.
            || self.imports_of(name).any(|import| {
                import.namespace_name.as_deref() == Some(name)
                    || import
                        .named
                        .iter()
                        .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
            })
            || self
                .bindings_named(name)
                .any(|b| b.function.is_none() && b.class.is_none())
            // `crate::handlers::defined_as_global`.
            || (self.symbols_named(name).any(|s| s.enclosing.is_some())
                && self.file.module_facts.bindings.iter().any(|b| b.name == name))
        {
            return None;
        }
        // A method or a nested function does not bind the module's name.
        let mut named = self.symbols_named(name).filter(|s| s.enclosing.is_none());
        let only = named.next()?;
        named.next().is_none().then_some(only)
    }

    /// [`crate::orm::shadows_model`], answered from the index: whether `name`
    /// is rebound where `at` can see it.
    fn shadows(&self, name: &str, at: Span) -> bool {
        self.symbols_named(name)
            .any(|s| s.kind == SymbolKind::Variable)
            || self
                .bindings_named(name)
                .any(|b| b.function.is_none() && b.class.is_none())
            || self.bound_in_an_enclosing_function(name, Site::of(at))
            || self.bound_in_the_class_body(name, at)
    }

    /// `crate::orm::bound_in_an_enclosing_function`: every function whose
    /// lines hold `at` covers its first line.
    fn bound_in_an_enclosing_function(&self, name: &str, site: Site) -> bool {
        self.covering(site.at.start_line)
            .map(|(_, f)| f)
            .filter(|f| matches!(f.kind, SymbolKind::Function | SymbolKind::Method))
            .filter(|f| lines_contain(f.span, site.at) && site.sees(f))
            .any(|f| {
                let declared = self.symbols_named(name).any(|s| {
                    matches!(s.kind, SymbolKind::Class | SymbolKind::Function)
                        && s.enclosing.as_deref() == Some(f.name.as_str())
                        && lines_contain(f.span, s.span)
                });
                declared
                    || self.bindings_named(name).any(|b| {
                        b.function.as_deref() == Some(f.name.as_str())
                            && lines_contain(f.span, b.span)
                    })
            })
    }

    /// `crate::orm::bound_in_the_class_body`, likewise: the class, and any
    /// definition nested in it that holds `at`, cover `at`'s first line.
    fn bound_in_the_class_body(&self, name: &str, at: Span) -> bool {
        self.covering(at.start_line)
            .filter(|(_, c)| c.kind == SymbolKind::Class && lines_contain(c.span, at))
            .filter(|(_, c)| {
                self.bindings_named(name).any(|b| {
                    b.class.as_deref() == Some(c.name.as_str()) && lines_contain(c.span, b.span)
                })
            })
            .any(|(ci, c)| {
                !self.covering(at.start_line).any(|(si, s)| {
                    si != ci
                        && matches!(
                            s.kind,
                            SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
                        )
                        && lines_contain(c.span, s.span)
                        && lines_contain(s.span, at)
                })
            })
    }

    /// Whether an import of `name` inside a function that does not hold the
    /// call leaves the call's binding of the name unproven.
    ///
    /// Imports are recorded per file, but `import` in a function binds a
    /// local of that function: elsewhere the name means something else, or
    /// nothing. Such an import is beside the point when the call sees a
    /// binding of its own, at module scope or in a function around it, and
    /// every import of the name binds the same target: the same helper
    /// imported in several views, often to avoid a circular import, is the
    /// same helper in each (issue #204). Otherwise the call is refused.
    ///
    /// `import a.x` and `import a.y` both bind the package `a`, but
    /// `a.y.g()` reaches `a.y` only through an import of `a.y` itself, so for
    /// those the call must see one whose specifier is the module it calls
    /// into.
    fn import_unseen_or_disputed(
        &self,
        modules: &ModuleIndex<'_>,
        name: &'a str,
        callee: &Callee,
        site: Site,
    ) -> bool {
        let mut scopes = self.import_scopes.borrow_mut();
        let scopes = scopes
            .entry(name)
            .or_insert_with(|| self.import_scopes_of(modules, name));
        if scopes.local == 0 {
            return false;
        }
        let around: Vec<usize> = self
            .covering(site.at.start_line)
            .filter(|(_, f)| {
                matches!(f.kind, SymbolKind::Function | SymbolKind::Method)
                    && contains(f.span, site.at)
                    && site.sees(f)
            })
            .map(|(i, _)| i)
            .collect();
        let held: usize = around
            .iter()
            .filter_map(|f| scopes.innermost_function.get(f))
            .sum();
        if held == scopes.local {
            return false; // every function-local import is in a function around the call
        }
        let sees = |module_scope: bool, directly_in: &HashSet<usize>| {
            module_scope || around.iter().any(|f| directly_in.contains(f))
        };
        if !scopes.one_target || !sees(scopes.at_module_scope, &scopes.directly_in) {
            return true;
        }
        if !scopes.package {
            return false;
        }
        let Callee::Member { object, .. } = callee else {
            return true;
        };
        !scopes
            .package_imports
            .get(&object.join("."))
            .is_some_and(|(module_scope, directly_in)| sees(*module_scope, directly_in))
    }

    fn import_scopes_of(&self, modules: &ModuleIndex<'_>, name: &str) -> ImportScopes {
        let mut scopes = ImportScopes {
            local: 0,
            innermost_function: HashMap::new(),
            at_module_scope: false,
            directly_in: HashSet::new(),
            one_target: true,
            package: false,
            package_imports: HashMap::new(),
        };
        let mut target: Option<String> = None;
        for import in self.imports_of(name) {
            let around: Vec<(usize, &Symbol)> = self
                .covering(import.span.start_line)
                .filter(|(_, s)| contains(s.span, import.span))
                .collect();
            let innermost = |functions_only: bool| {
                around
                    .iter()
                    .filter(|(_, s)| {
                        !functions_only
                            || matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                    })
                    .max_by_key(|(_, s)| (s.span.start_line, s.span.start_column))
            };
            if let Some((f, _)) = innermost(true) {
                scopes.local += 1;
                *scopes.innermost_function.entry(*f).or_default() += 1;
            }
            // A class body's import is an attribute of the class, which
            // neither its methods nor the code around it see.
            let (module_scope, directly_in) = match innermost(false) {
                None => (true, None),
                Some((i, s)) if s.kind != SymbolKind::Class => (false, Some(*i)),
                Some(_) => (false, None),
            };
            scopes.at_module_scope |= module_scope;
            scopes.directly_in.extend(directly_in);
            let this = import_target(modules, self.file, import, name);
            if this.starts_with("package ") {
                let seen = scopes
                    .package_imports
                    .entry(import.specifier.clone())
                    .or_default();
                seen.0 |= module_scope;
                seen.1.extend(directly_in);
            }
            match &target {
                None => target = Some(this),
                Some(first) if *first != this => scopes.one_target = false,
                Some(_) => {}
            }
        }
        scopes.package = target.is_some_and(|t| t.starts_with("package "));
        scopes
    }
}

/// What one import binds `name` to, as a string two imports of the same
/// target share: `module:name` for `from module import name`, `module:*` for
/// `import module as name`, and the package for `import name.sub`, whose
/// submodule the caller checks apart. The module
/// is the file it resolves to, so `from .helpers` and `from app.helpers` agree;
/// one outside the project stays as written. Two forms that may reach the same
/// object, such as `from app import helpers` and `import app.helpers as
/// helpers`, are not proven the same and disagree.
fn import_target(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    import: &Import,
    name: &str,
) -> String {
    let module = || {
        modules
            .resolve_python_module(&import.specifier, &file.path)
            .unwrap_or_else(|| import.specifier.clone())
    };
    if let Some(named) = import
        .named
        .iter()
        .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
    {
        format!("{}:{}", module(), named.imported)
    } else if import.namespace_name.as_deref() == Some(name) {
        format!("{}:*", module())
    } else {
        format!("package {name}")
    }
}

/// A function, method or class: a scope a binding or a call may be in.
fn is_scope(symbol: &Symbol) -> bool {
    matches!(
        symbol.kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
    )
}

/// Containment by lines alone, as [`crate::orm`]'s binding checks decide it.
fn lines_contain(outer: Span, inner: Span) -> bool {
    outer.start_line <= inner.start_line && outer.end_line >= inner.end_line
}

// Counts the index entries and file scans a resolution reads, so a test can
// check that the work grows with the file rather than with its square
// (issue #222). Nothing outside tests.
#[cfg(test)]
thread_local! {
    static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn visit(entries: usize) {
    #[cfg(test)]
    VISITED.with(|v| v.set(v.get() + entries));
    #[cfg(not(test))]
    let _ = entries;
}

fn bad_node() -> GraphError {
    GraphError::UnknownNode {
        id: NodeId::from_raw(u64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use cartograph_parser::Analyzer;

    use super::*;

    fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
        let mut a = Analyzer::new().expect("grammars load");
        files
            .iter()
            .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
            .collect()
    }

    /// The scan [`FileIndex::caller_of`] replaced.
    fn caller_by_scan(file: &FileAnalysis, call: &CallSite) -> Option<(String, u32)> {
        let origin = call.enclosing.as_deref()?;
        file.symbols
            .iter()
            .filter(|s| {
                s.name == origin
                    && matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                    && contains(s.span, call.span)
            })
            .max_by_key(|s| (s.span.start_line, s.span.start_column))
            .map(|s| (s.qualified.clone(), s.span.start_line))
    }

    /// The scan [`FileIndex::callable_function`] replaced.
    fn callable_by_scan(file: &FileAnalysis, name: &str) -> bool {
        if file.language != SourceLanguage::Python
            || has_star_import(file)
            || crate::handlers::binds_by_import(file, name)
            || file
                .name_bindings
                .iter()
                .any(|b| b.name == name && b.function.is_none() && b.class.is_none())
            || crate::handlers::defined_as_global(file, name)
        {
            return false;
        }
        let symbols = file.symbols.iter();
        let mut named = symbols.filter(|s| s.name == name && s.enclosing.is_none());
        let (Some(only), None) = (named.next(), named.next()) else {
            return false;
        };
        only.kind == SymbolKind::Function && only.decorators.is_empty()
    }

    const SHAPES: &str = r"
from app.helpers import load_orders, Part
import app.helpers as h
import app.other

Part = 1
load = load_orders
for row in []:
    pass

def load_orders():
    return []

@cached
def cached_one():
    return 1

def one_line(x): return load_orders(x)

def outer(Part):
    def inner(load):
        class Local:
            Part, z = 1, 2
            q = Part()
            def m(self):
                return Part()
        return load()
    k = lambda row: row()
    return [row() for row in Part]

class K:
    Part, w = 1, 2
    rows = load_orders()
    def get(self, request):
        global load
        load = None
        return Part.objects.all()
    def post(self, request):
        from app.helpers import load_orders
        def inner():
            return load_orders()
        return h.load_orders()

class L:
    def get(self, request):
        with open(request) as load:
            return load()
";

    #[test]
    fn the_index_answers_as_a_scan_of_the_file_does() {
        let files = analyze(&[("app/views.py", SHAPES)]);
        let modules = ModuleIndex::build(&files);
        let file = &files[0];
        let index = FileIndex::new(file);

        let mut names: Vec<&str> = vec!["absent", "row", "z", "w", "q", "self", "request"];
        names.extend(file.symbols.iter().map(|s| s.name.as_str()));
        names.extend(file.name_bindings.iter().map(|b| b.name.as_str()));
        let mut spans: Vec<Span> = file.calls.iter().map(|c| c.span).collect();
        spans.extend(file.symbols.iter().map(|s| s.span));
        spans.extend(file.name_bindings.iter().map(|b| b.span));
        assert!(names.len() > 20 && spans.len() > 20, "the fixture parses");

        for name in &names {
            assert_eq!(
                index.callable_function(name),
                callable_by_scan(file, name),
                "callable {name}"
            );
            let local = match modules.resolve_python(file, name) {
                Resolution::Local { line } => Some(line),
                _ => None,
            };
            assert_eq!(index.declaration_line(name), local, "declared {name}");
            for at in &spans {
                assert_eq!(
                    index.shadows(name, *at),
                    crate::orm::shadows_model(file, name, *at),
                    "shadows {name} at {at}"
                );
            }
        }
        for call in &file.calls {
            assert_eq!(
                index.caller_of(call),
                caller_by_scan(file, call),
                "{call:?}"
            );
        }
    }

    /// Index entries and file scans read resolving the calls of a module with
    /// `n` functions of each shape, and how many calls resolved.
    fn work(n: usize) -> (usize, usize) {
        let mut big = String::from("from app.helpers import load_orders\n\n");
        for i in 0..n {
            // The shape of issue #222: a call nothing in the file binds.
            let _ = write!(big, "def f{i}(x):\n    y = g{i}(x)\n    return y\n\n");
            // The module's import of the helper.
            let _ = write!(big, "def a{i}(x):\n    return load_orders()\n\n");
            // The helper imported again in each function (#204).
            let _ = write!(
                big,
                "def b{i}(x):\n    from app.helpers import load_orders\n    return load_orders()\n\n"
            );
            // A chain of functions in the same file, each a distinct name.
            let _ = write!(big, "def c{i}(x):\n    return c{}(x)\n\n", i + 1);
            // Methods, whose receiver is bound in every one of them.
            let _ = write!(
                big,
                "class K{i}:\n    def get(self):\n        return self.load{i}()\n\n"
            );
        }
        let files = analyze(&[
            (
                "app/models.py",
                "from django.db import models\n\nclass Order(models.Model):\n    total = models.IntegerField()\n",
            ),
            (
                "app/helpers.py",
                "from app.models import Order\n\ndef load_orders():\n    return Order.objects.all()\n",
            ),
            ("app/big.py", &big),
        ]);
        let modules = ModuleIndex::build(&files);
        VISITED.with(|v| v.set(0));
        let calls = resolve_calls(&files, &modules).len();
        (VISITED.with(std::cell::Cell::get), calls)
    }

    #[test]
    fn the_work_grows_with_the_file_not_with_its_square() {
        let (small, small_calls) = work(300);
        let (large, large_calls) = work(600);
        // `a`, `b` and all but the last `c` in each round resolve.
        assert_eq!(small_calls, 3 * 300 - 1);
        assert_eq!(large_calls, 3 * 600 - 1);
        // Doubling a file doubles the work; a scan per call quadruples it.
        assert!(
            large * 10 <= small * 25,
            "{small} entries read for 300 rounds, {large} for 600"
        );
    }

    /// Entries read and dependencies found for `n` routes that all have the
    /// application's, one each of their own parameter, and a session by name.
    fn work_of_dependencies(n: usize) -> (usize, usize) {
        let mut big = String::from(
            "from fastapi import APIRouter, Depends, FastAPI\n\
             from app.deps import Db, get_user, verify\n\
             app = FastAPI(dependencies=[Depends(verify)])\n\
             router = APIRouter()\napp.include_router(router)\n",
        );
        for i in 0..n {
            let _ = write!(
                big,
                "@router.get('/r{i}')\ndef r{i}(db: Db, get_user=Depends(get_user)): ...\n"
            );
        }
        let files = analyze(&[
            (
                "app/deps.py",
                "from typing import Annotated\nfrom fastapi import Depends\n\
                 def get_db(): ...\nDb = Annotated[int, Depends(get_db)]\n\
                 def verify(db: Db): ...\ndef get_user(db: Db): ...\n",
            ),
            ("app/main.py", &big),
        ]);
        let modules = ModuleIndex::build(&files);
        let handlers = crate::handlers::HandlerIndex::build(&files, &modules);
        let routers = crate::routers::RouterIndex::build(&files, &modules);
        VISITED.with(|v| v.set(0));
        let found = Dependencies::find(&files, &modules, &handlers, &routers);
        (VISITED.with(std::cell::Cell::get), found.calls.len())
    }

    #[test]
    fn a_dependency_of_an_application_is_worked_out_once() {
        let (small, few) = work_of_dependencies(1_000);
        let (large, many) = work_of_dependencies(2_000);
        // Three for each route, and what the two dependencies need themselves.
        assert_eq!((few, many), (3_002, 6_002));
        assert!(
            large * 10 <= small * 25,
            "{small} for 1,000, {large} for 2,000"
        );
    }

    /// The same for `n` routes that name one list, made of `n` others.
    fn work_of_a_long_list(n: usize) -> usize {
        let mut big = String::from(
            "from fastapi import Depends, FastAPI\napp = FastAPI()\n\
             def get_user(): ...\nL0 = [Depends(get_user)]\n",
        );
        for i in 1..=n {
            let _ = writeln!(big, "L{i} = [*L{}]", i - 1);
        }
        for i in 0..n {
            let _ = write!(
                big,
                "@app.get('/r{i}', dependencies=L{n})\ndef r{i}(): ...\n"
            );
        }
        let files = analyze(&[("app/main.py", &big)]);
        let modules = ModuleIndex::build(&files);
        let handlers = crate::handlers::HandlerIndex::build(&files, &modules);
        let routers = crate::routers::RouterIndex::build(&files, &modules);
        VISITED.with(|v| v.set(0));
        let found = Dependencies::find(&files, &modules, &handlers, &routers);
        assert_eq!(found.calls.len(), n);
        VISITED.with(std::cell::Cell::get)
    }

    #[test]
    fn a_list_with_a_name_is_read_once() {
        let (small, large) = (work_of_a_long_list(100), work_of_a_long_list(200));
        assert!(large * 10 <= small * 25, "{small} for 100, {large} for 200");
    }
}
