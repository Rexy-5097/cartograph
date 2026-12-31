//! Keeping the client wrapper on the path from a component to a handler.
//!
//! ```text
//! usePoolServicePostPool  ──Call──►  postPool  ──HttpCall──►  post_pool
//!   (queries.ts)                     (services.gen.ts)        (pools.py)
//! ```
//!
//! # Why the wrapper must stay
//!
//! A generated client wraps every request in a function. Attaching a caller
//! straight to the backend handler would assert a relationship that no line of
//! source states, and would lose the only place a reader could go to check it.
//! The wrapper is a node, and the call to it is an edge.
//!
//! # What refuses
//!
//! A callee whose name resolves to nothing, to a module outside the project,
//! or to a build-tool alias. A callee whose name a parameter or a local hides
//! where the call is made. A member call `api.get()` whose receiver is not
//! known to have that member: which values are, `crate::receivers` says, and
//! a function that is merely called `get` is never the answer (#252). A call whose enclosing function is unknown, since
//! an edge needs both ends. A call made in a class body, which no function
//! makes. A call to a name declared twice in one place, since which of the two
//! it reaches depends on what ran. A function declared in a callback counts
//! only for a call made in that callback: nothing else can reach it. Nothing
//! here matches on names alone.
//!
//! Methods of one name in two classes are two nodes (#301), so a call to
//! `PrivateService.createUser()` reaches that one and not the other
//! `createUser` of a generated client.

use std::collections::HashMap;

use cartograph_core::{CommitId, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};
use cartograph_parser::model::{Callee, FileAnalysis, SourceLanguage, Span, Symbol, SymbolKind};
use cartograph_parser::names::Scopes;

use crate::imports::{ModuleIndex, Resolution};
use crate::plain_names::{Declared, PlainNames};
use crate::receivers::{Function, Receivers};
use crate::senders::Senders;

/// A function that issues an HTTP request, keyed by where it is declared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientFunction {
    /// Repository-relative file.
    pub file: String,
    /// The function's full name: `UsersService.createUser` (#301).
    pub name: String,
    /// Where the declaration starts.
    pub line: u32,
}

/// Every function in the project whose body issues an HTTP request.
///
/// These are the wrapper functions a component imports and calls. A call that
/// `senders` does not know to send its request makes none of its function.
#[must_use]
pub fn client_functions(
    files: &[FileAnalysis],
    senders: &Senders,
) -> HashMap<(String, String), ClientFunction> {
    let mut out = HashMap::new();
    for file in files {
        if file.language == SourceLanguage::Python {
            continue; // a Python request is not a frontend client wrapper
        }
        let scopes = Scopes::of(file);
        for call in &file.http_calls {
            if senders.is_unknown(&file.path, call) {
                continue;
            }
            let Some(name) = &call.enclosing else {
                continue; // a request at module scope wraps nothing
            };
            let Some(function) = function_around(&scopes, name, call.span) else {
                continue;
            };
            out.insert(
                (file.path.clone(), function.qualified.clone()),
                ClientFunction {
                    file: file.path.clone(),
                    name: function.qualified.clone(),
                    line: function.span.start_line,
                },
            );
        }
    }
    out
}

/// The function that makes a call: the innermost scope around it that has the
/// name the parser gave, `None` when that is a class. A class is the scope of
/// a call in its body, a field initialiser say, and no function makes that
/// call.
///
/// A `const f = () => …` is recorded as a variable, and in TypeScript that is
/// how most functions are written. Excluding it found no client wrapper in
/// Airflow's generated query layer, where every hook is a const arrow
/// function.
fn function_around<'f>(scopes: &Scopes<'f>, name: &str, at: Span) -> Option<&'f Symbol> {
    scopes
        .around(at)
        .find(|scope| scope.name == name)
        .filter(|scope| scope.kind != SymbolKind::Class)
}

/// How many call hops are followed from a component toward a request.
///
/// A component calls a hook, the hook calls a generated client, the client
/// issues the request. Three hops covers every layering in the corpus; beyond
/// that the path stops being something a reader could check.
pub(crate) const MAX_CALL_HOPS: usize = 4;

/// A callable, by its file and its full name (#301).
type FunctionId = (String, String);

/// One call this analysis resolved to a declaration, with both ends named.
struct ResolvedCall {
    from: Declared,
    to: Declared,
    at_file: String,
    at: Span,
    /// What resolving it took for granted, as a clause of the evidence.
    assumes: Option<String>,
}

/// Resolves every `TypeScript` call whose callee reaches a declaration.
///
/// Resolution is memoised per (file, name): a large frontend re-imports the
/// same handful of modules thousands of times. What a name means in its own
/// file depends on where the call is, and is asked for each.
fn resolve_calls(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Vec<ResolvedCall> {
    let mut imported: HashMap<(String, String), Resolution> = HashMap::new();
    let mut members: HashMap<(String, String), Option<Function>> = HashMap::new();
    let mut plain: HashMap<String, PlainNames<'_>> = HashMap::new();
    let mut receivers = Receivers::new(modules);
    let mut resolved = Vec::new();

    for file in files {
        if file.language == SourceLanguage::Python {
            continue;
        }
        let scopes = Scopes::of(file);
        let own_names = PlainNames::of(file);
        for call in &file.calls {
            // The parser's scope, the one a request written here would get.
            // Which recorded symbol spans the line is not the same question:
            // `const user = await createUser()` spans its call without making
            // it.
            let Some(scope) = &call.enclosing else {
                continue; // an edge needs both ends
            };
            let Some(origin) = function_around(&scopes, scope, call.span) else {
                continue;
            };
            let certain = |to: Declared| Function { to, assumes: None };
            let to = match (&call.callee, call.local_binding) {
                // A plain call reaches the declaration the name resolves to,
                // under that declaration's own name. `import { loadItems as
                // fetchItems }` and `export { loadItems as fetchItems }` both
                // call `loadItems` (#193).
                (Callee::Identifier { name }, None) => {
                    let resolution = imported
                        .entry((file.path.clone(), name.clone()))
                        .or_insert_with(|| modules.resolve_typescript(file, name));
                    match resolution {
                        Resolution::Declared { file: at, name, .. } => {
                            let names = plain.entry(at.clone());
                            let Some(at) = modules.file(at) else {
                                continue;
                            };
                            let names = names.or_insert_with(|| PlainNames::of(at));
                            names.seen_from_outside(name)
                        }
                        Resolution::Local { .. } => own_names.seen_at(name, call.span),
                        // Unresolved, ambiguous, unbound or a module: none of
                        // those names a declaration, and guessing which was
                        // meant is the defect this module exists to avoid.
                        _ => None,
                    }
                    .map(certain)
                }
                // A parameter or a local hides the module's binding of the
                // name. A function declared in a module-level callback is one
                // the file records; a parameter is nothing that can be named.
                (Callee::Identifier { name }, Some(binding)) => {
                    own_names.bound_at(name, binding).map(certain)
                }
                // `api.get()` reaches the member `get` of what `api` holds,
                // and not a function that happens to be called `get` (#252).
                (Callee::Member { object, property }, None) => {
                    let mut path = object.clone();
                    path.push(property.clone());
                    members
                        .entry((file.path.clone(), path.join(".")))
                        .or_insert_with(|| receivers.member_function(file, &path))
                        .clone()
                }
                (Callee::Member { .. }, Some(_)) => None,
            };
            let Some(Function { to, assumes }) = to else {
                continue;
            };

            let from = Declared::of(file, origin);
            if from.id == to.id {
                continue; // recursion is not a relationship worth an edge
            }
            resolved.push(ResolvedCall {
                from,
                to,
                at_file: file.path.clone(),
                at: call.span,
                assumes,
            });
        }
    }
    resolved
}

/// Which callables reach a request, following calls backwards.
///
/// A call is only worth an edge if what it calls eventually issues one.
fn reaching_functions(
    calls: &[ResolvedCall],
    clients: &HashMap<FunctionId, ClientFunction>,
) -> std::collections::HashSet<FunctionId> {
    let mut reaching: std::collections::HashSet<FunctionId> = clients.keys().cloned().collect();
    for _ in 0..MAX_CALL_HOPS {
        let mut grew = false;
        for call in calls {
            if reaching.contains(&call.to.id) && !reaching.contains(&call.from.id) {
                reaching.insert(call.from.id.clone());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    reaching
}

/// Adds `Call` edges along every path that reaches a function issuing a request.
///
/// Calls that lead nowhere near an HTTP request produce no edge: this is not a
/// general call graph, it is the path from a component to a wrapper.
///
/// Returns how many were added.
///
/// # Errors
///
/// Propagates [`GraphError`] if the graph rejects an endpoint, which cannot
/// happen for nodes created here.
pub fn add_client_call_edges(
    graph: &mut ArchitectureGraph,
    files: &[FileAnalysis],
    modules: &ModuleIndex<'_>,
    senders: &Senders,
    commit: Option<&CommitId>,
) -> Result<usize, GraphError> {
    let clients = client_functions(files, senders);
    if clients.is_empty() {
        return Ok(0);
    }
    let mut calls = resolve_calls(files, modules);
    // Of several calls between two functions the first gives the evidence: one
    // that assumes nothing, if there is one.
    calls.sort_by_key(|call| call.assumes.is_some());
    let reaching = reaching_functions(&calls, &clients);

    let mut seen: std::collections::HashSet<(FunctionId, FunctionId)> =
        std::collections::HashSet::new();
    let mut added = 0;

    for call in calls {
        if !reaching.contains(&call.to.id)
            || !seen.insert((call.from.id.clone(), call.to.id.clone()))
        {
            continue;
        }
        let mut node = |function: &Declared| {
            let (file, name) = &function.id;
            let location = SourceLocation::new(file.clone(), function.line).ok();
            graph
                .node_for(NodeKind::Function, name.clone(), location)
                .map_err(|_| bad_node())
        };
        let source = node(&call.from)?;
        let sink = node(&call.to)?;

        let directly = clients.contains_key(&call.to.id);
        graph.add_edge(EdgeSpec {
            source,
            target: sink,
            kind: EdgeKind::Call,
            confidence: Provenance::StaticImportResolution.prior_confidence(),
            provenance: Provenance::StaticImportResolution,
            evidence: Evidence::new(format!(
                "{} calls {} declared at {}:{}, which {}{}",
                call.from.id.1,
                call.to.id.1,
                call.to.id.0,
                call.to.line,
                if directly {
                    "issues an HTTP request"
                } else {
                    "reaches one through a call it makes"
                },
                call.assumes
                    .map_or_else(String::new, |assumes| format!("; {assumes}"))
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

fn bad_node() -> GraphError {
    GraphError::UnknownNode {
        id: NodeId::from_raw(u64::MAX),
    }
}
