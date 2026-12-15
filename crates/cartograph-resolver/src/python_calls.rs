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
//!   ([`crate::orm`], issue #167).
//! - **A name declared twice.** The graph names a function by kind, name and
//!   file (ADR-0011), so a callee whose name any other symbol in its file
//!   also bears — a second `def`, a method, a variable, a class — would be
//!   one node with them, and the edge could not say which it reaches. A name
//!   both declared and imported in a file is refused for the same reason.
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

use std::collections::{HashMap, HashSet};

use cartograph_core::{CommitId, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};
use cartograph_parser::model::{CallSite, Callee, FileAnalysis, SourceLanguage, Span, SymbolKind};

use crate::client_trace::MAX_CALL_HOPS;
use crate::imports::{ModuleIndex, Resolution};
use crate::orm::{AccessOwner, OrmAnalysis};
use crate::urlconf::contains;

/// A function, identified by its file and name: the graph's identity for it.
type FunctionId = (String, String);

/// The declaration a call reaches, and how it was reached.
#[derive(Clone)]
struct Target {
    id: FunctionId,
    line: u32,
    how: String,
}

/// One call resolved to a module-level function.
struct ResolvedCall {
    from: FunctionId,
    from_line: u32,
    to: Target,
    at_file: String,
    at: Span,
}

/// Adds `Call` edges along every Python call path that reaches an ORM access.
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
    let reaching = reaching_functions(&calls, &accessing);

    let mut seen: HashSet<(FunctionId, FunctionId)> = HashSet::new();
    let mut added = 0;
    for call in calls {
        if !reaching.contains(&call.to.id) || !seen.insert((call.from.clone(), call.to.id.clone()))
        {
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
        let directly = accessing.contains(&call.to.id);
        graph.add_edge(EdgeSpec {
            source,
            target,
            kind: EdgeKind::Call,
            confidence: Provenance::StaticImportResolution.prior_confidence(),
            provenance: Provenance::StaticImportResolution,
            evidence: Evidence::new(format!(
                "{} calls {}, {}, which {}",
                call.from.1,
                call.to.id.1,
                call.to.how,
                if directly {
                    "uses a model through the ORM"
                } else {
                    "reaches one through a call it makes"
                }
            ))
            .map_err(|_| bad_node())?,
            location: SourceLocation::new(call.at_file, call.at.start_line)
                .map_err(|_| bad_node())?,
            commit: commit.cloned(),
        })?;
        added += 1;
    }
    Ok(added)
}

/// The functions a call may end at: those an ORM access is fewer than
/// [`MAX_CALL_HOPS`] calls away from, following calls backwards.
///
/// Grown one layer per round, from the layer before it only, so a caller
/// is never more than [`MAX_CALL_HOPS`] edges from the access however the
/// calls happen to be ordered.
fn reaching_functions(
    calls: &[ResolvedCall],
    accessing: &HashSet<FunctionId>,
) -> HashSet<FunctionId> {
    let mut reaching = accessing.clone();
    let mut layer = accessing.clone();
    for _ in 1..MAX_CALL_HOPS {
        let next: HashSet<FunctionId> = calls
            .iter()
            .filter(|call| layer.contains(&call.to.id) && !reaching.contains(&call.from))
            .map(|call| call.from.clone())
            .collect();
        if next.is_empty() {
            break;
        }
        reaching.extend(next.iter().cloned());
        layer = next;
    }
    reaching
}

/// Every Python call that resolves to one module-level function.
///
/// What a reference resolves to is memoised per (file, reference); whether
/// the call can see that binding is decided per call.
fn resolve_calls(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Vec<ResolvedCall> {
    let mut memo: HashMap<(String, String), Option<Target>> = HashMap::new();
    let mut resolved = Vec::new();
    for file in files {
        if file.language != SourceLanguage::Python || has_star_import(file) {
            continue;
        }
        for call in &file.calls {
            let Some((caller, caller_line)) = caller_of(file, call) else {
                continue;
            };
            let (root, reference) = match &call.callee {
                Callee::Identifier { name } => (name.as_str(), name.clone()),
                Callee::Member { object, property } => {
                    let Some(first) = object.first() else {
                        continue;
                    };
                    (first.as_str(), format!("{}.{property}", object.join(".")))
                }
            };
            if call.bound_in_expression
                || call.deferred
                || crate::orm::shadows_model(file, root, call.span)
                || imported_in_another_function(file, root, call.span)
            {
                continue;
            }
            let Some(target) = memo
                .entry((file.path.clone(), reference.clone()))
                .or_insert_with(|| resolve_reference(modules, file, &call.callee, &reference))
                .clone()
            else {
                continue;
            };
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
            });
        }
    }
    resolved
}

/// The function or method that makes a call, and the line it is declared on.
///
/// The parser's scope, confirmed by a declaration that holds the call, as the
/// `TypeScript` trace confirms it: a call in a class body is scoped to the
/// class, and no function makes it.
fn caller_of(file: &FileAnalysis, call: &CallSite) -> Option<(String, u32)> {
    let origin = call.enclosing.as_deref()?;
    file.symbols
        .iter()
        .filter(|s| {
            s.name == origin
                && matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                && contains(s.span, call.span)
        })
        // Of nested declarations that both hold it, the innermost starts last.
        .max_by_key(|s| (s.span.start_line, s.span.start_column))
        .map(|s| (s.name.clone(), s.span.start_line))
}

/// The module-level function a call's reference names, if exactly one.
fn resolve_reference(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    callee: &Callee,
    reference: &str,
) -> Option<Target> {
    let (declared_in, name, line, how) = match callee {
        Callee::Identifier { name } => match modules.resolve_python(file, name) {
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
            // A builtin, a package, or a name bound twice: none of those is
            // a declaration this analysis can point at.
            _ => return None,
        },
        Callee::Member { .. } => {
            let (at, name, line, route) =
                crate::handlers::resolve_reference(modules, file, reference)?;
            let how = format!("declared at {at}:{line} via {route}");
            (at, name, line, how)
        }
    };
    let declaring = modules.file(&declared_in)?;
    callable_function(declaring, &name).then_some(Target {
        id: (declared_in, name),
        line,
        how,
    })
}

/// Whether `name` in `file` is one undecorated module-level function, and
/// nothing else in the file is bound to it.
fn callable_function(file: &FileAnalysis, name: &str) -> bool {
    if file.language != SourceLanguage::Python
        || has_star_import(file)
        || crate::handlers::binds_by_import(file, name)
        || file
            .name_bindings
            .iter()
            .any(|b| b.name == name && b.function.is_none() && b.class.is_none())
    {
        return false;
    }
    let mut named = file.symbols.iter().filter(|s| s.name == name);
    let (Some(only), None) = (named.next(), named.next()) else {
        return false;
    };
    only.kind == SymbolKind::Function && only.enclosing.is_none() && only.decorators.is_empty()
}

/// Whether `from m import *` appears anywhere in the file.
fn has_star_import(file: &FileAnalysis) -> bool {
    file.imports
        .iter()
        .any(|import| import.namespace_name.as_deref() == Some("*"))
}

/// Whether an import inside a function binds `name`, in a function that does
/// not hold the call.
///
/// Imports are recorded per file, but `import` in a function binds a local of
/// that function: elsewhere the name means something else, or nothing.
fn imported_in_another_function(file: &FileAnalysis, name: &str, at: Span) -> bool {
    file.imports
        .iter()
        .filter(|import| {
            import.namespace_name.as_deref() == Some(name)
                || import
                    .named
                    .iter()
                    .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
                || (import.named.is_empty()
                    && import.namespace_name.is_none()
                    && import.specifier.split('.').next() == Some(name))
        })
        .any(|import| {
            file.symbols.iter().any(|f| {
                matches!(f.kind, SymbolKind::Function | SymbolKind::Method)
                    && contains(f.span, import.span)
                    && !contains(f.span, at)
            })
        })
}

fn bad_node() -> GraphError {
    GraphError::UnknownNode {
        id: NodeId::from_raw(u64::MAX),
    }
}
