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
//! or to a build-tool alias. A call whose enclosing function is unknown, since
//! an edge needs both ends, and a call made in a class body, which no function
//! makes. Nothing here matches on names alone.

use std::collections::HashMap;

use cartograph_core::{CommitId, EdgeKind, Evidence, NodeId, NodeKind, Provenance, SourceLocation};
use cartograph_graph::{ArchitectureGraph, EdgeSpec, GraphError};
use cartograph_parser::model::{Callee, FileAnalysis, SourceLanguage, Span, Symbol, SymbolKind};

use crate::imports::{ModuleIndex, Resolution};
use crate::urlconf::contains;

/// A function that issues an HTTP request, keyed by where it is declared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientFunction {
    /// Repository-relative file.
    pub file: String,
    /// The function's name.
    pub name: String,
    /// Where the declaration starts.
    pub line: u32,
}

/// Every function in the project whose body issues an HTTP request.
///
/// These are the wrapper functions a component imports and calls.
#[must_use]
pub fn client_functions(files: &[FileAnalysis]) -> HashMap<(String, String), ClientFunction> {
    let mut out = HashMap::new();
    for file in files {
        if file.language == SourceLanguage::Python {
            continue; // a Python request is not a frontend client wrapper
        }
        for call in &file.http_calls {
            let Some(name) = &call.enclosing else {
                continue; // a request at module scope wraps nothing
            };
            let Some(symbol) = enclosing_declaration(file, name) else {
                continue;
            };
            out.insert(
                (file.path.clone(), name.clone()),
                ClientFunction {
                    file: file.path.clone(),
                    name: name.clone(),
                    line: symbol.span.start_line,
                },
            );
        }
    }
    out
}

/// The declaration of a named callable in one file.
///
/// A `const f = () => …` is recorded as a variable, and in TypeScript that is
/// how most functions are written. Excluding it found no client wrapper in
/// Airflow's generated query layer, where every hook is a const arrow
/// function.
fn enclosing_declaration<'f>(file: &'f FileAnalysis, name: &str) -> Option<&'f Symbol> {
    file.symbols.iter().find(|s| {
        s.name == name
            && matches!(
                s.kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Variable
            )
    })
}

/// How many call hops are followed from a component toward a request.
///
/// A component calls a hook, the hook calls a generated client, the client
/// issues the request. Three hops covers every layering in the corpus; beyond
/// that the path stops being something a reader could check.
const MAX_CALL_HOPS: usize = 4;

/// A callable, identified by where it is declared.
type FunctionId = (String, String);

/// One call this analysis resolved to a declaration, with both ends named.
struct ResolvedCall {
    from: FunctionId,
    to: FunctionId,
    at_file: String,
    at_line: u32,
}

/// Resolves every `TypeScript` call whose callee reaches a declaration.
///
/// Resolution is memoised per (file, name): a large frontend re-imports the
/// same handful of modules thousands of times.
fn resolve_calls(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Vec<ResolvedCall> {
    let mut memo: HashMap<(String, String), Option<String>> = HashMap::new();
    let mut resolved = Vec::new();

    for file in files {
        if file.language == SourceLanguage::Python {
            continue;
        }
        let callables = callable_spans(file);
        for call in &file.calls {
            // The parser's scope, the one a request written here would get.
            // Which recorded symbol spans the line is not the same question:
            // `const user = await createUser()` spans its call without making
            // it.
            let Some(origin) = &call.enclosing else {
                continue; // an edge needs both ends
            };
            // A class is the scope of a call in its body, a field initialiser
            // say, and no function makes that call. Only a callable that holds
            // the call is its caller: a method elsewhere in the file sharing
            // the class's name is not.
            let made_by_origin = callables
                .get(origin.as_str())
                .is_some_and(|spans| spans.iter().any(|&span| contains(span, call.span)));
            if !made_by_origin {
                continue;
            }
            let (root, invoked) = match &call.callee {
                Callee::Identifier { name } => (name.clone(), name.clone()),
                Callee::Member { object, property } => {
                    let Some(first) = object.first() else {
                        continue;
                    };
                    (first.clone(), property.clone())
                }
            };
            let declared_in = memo
                .entry((file.path.clone(), root.clone()))
                .or_insert_with(|| match modules.resolve_typescript(file, &root) {
                    Resolution::Declared { file: at, .. } => Some(at),
                    Resolution::Local { .. } => Some(file.path.clone()),
                    // Unresolved, ambiguous or unbound: none of those names a
                    // declaration, and guessing which was meant is the defect
                    // this module exists to avoid.
                    _ => None,
                })
                .clone();
            let Some(declaring_file) = declared_in else {
                continue;
            };

            let from = (file.path.clone(), origin.clone());
            let to = (declaring_file, invoked);
            if from == to {
                continue; // recursion is not a relationship worth an edge
            }
            resolved.push(ResolvedCall {
                from,
                to,
                at_file: file.path.clone(),
                at_line: call.span.start_line,
            });
        }
    }
    resolved
}

/// Where each callable in a file is declared, by name.
///
/// Variables count for the reason given at [`enclosing_declaration`].
fn callable_spans(file: &FileAnalysis) -> HashMap<&str, Vec<Span>> {
    let mut out: HashMap<&str, Vec<Span>> = HashMap::new();
    for symbol in &file.symbols {
        if matches!(
            symbol.kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Variable
        ) {
            out.entry(symbol.name.as_str())
                .or_default()
                .push(symbol.span);
        }
    }
    out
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
            if reaching.contains(&call.to) && !reaching.contains(&call.from) {
                reaching.insert(call.from.clone());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    reaching
}

/// Where each named callable is declared.
fn declaration_lines(files: &[FileAnalysis]) -> HashMap<FunctionId, u32> {
    let mut out = HashMap::new();
    for file in files {
        for symbol in &file.symbols {
            if matches!(
                symbol.kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Variable
            ) {
                out.entry((file.path.clone(), symbol.name.clone()))
                    .or_insert(symbol.span.start_line);
            }
        }
    }
    out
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
    commit: Option<&CommitId>,
) -> Result<usize, GraphError> {
    let clients = client_functions(files);
    if clients.is_empty() {
        return Ok(0);
    }
    let calls = resolve_calls(files, modules);
    let reaching = reaching_functions(&calls, &clients);
    let declarations = declaration_lines(files);

    let mut seen: std::collections::HashSet<(FunctionId, FunctionId)> =
        std::collections::HashSet::new();
    let mut added = 0;

    for call in calls {
        if !reaching.contains(&call.to) || !seen.insert((call.from.clone(), call.to.clone())) {
            continue;
        }
        let (Some(&from_line), Some(&to_line)) =
            (declarations.get(&call.from), declarations.get(&call.to))
        else {
            continue;
        };

        let source = graph
            .node_for(
                NodeKind::Function,
                call.from.1.clone(),
                SourceLocation::new(call.from.0.clone(), from_line).ok(),
            )
            .map_err(|_| bad_node())?;
        let sink = graph
            .node_for(
                NodeKind::Function,
                call.to.1.clone(),
                SourceLocation::new(call.to.0.clone(), to_line).ok(),
            )
            .map_err(|_| bad_node())?;

        let directly = clients.contains_key(&call.to);
        graph.add_edge(EdgeSpec {
            source,
            target: sink,
            kind: EdgeKind::Call,
            confidence: Provenance::StaticImportResolution.prior_confidence(),
            provenance: Provenance::StaticImportResolution,
            evidence: Evidence::new(format!(
                "{} calls {} declared at {}:{}, which {}",
                call.from.1,
                call.to.1,
                call.to.0,
                to_line,
                if directly {
                    "issues an HTTP request"
                } else {
                    "reaches one through a call it makes"
                }
            ))
            .map_err(|_| bad_node())?,
            location: SourceLocation::new(call.at_file, call.at_line).map_err(|_| bad_node())?,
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

/// Keep direct, same-module Python return calls on paths to an ORM access.
/// A helper must be unique, callable and unshadowed. A route is never
/// connected straight to a model that only its helper touches.
///
/// # Errors
/// Propagates errors inserting the evidenced call into the graph.
pub fn add_python_return_edges(
    graph: &mut ArchitectureGraph,
    files: &[FileAnalysis],
    orm: &crate::OrmAnalysis,
) -> Result<usize, GraphError> {
    use std::collections::HashSet;
    let mut reaching: HashSet<_> = orm
        .accesses
        .iter()
        .filter_map(|a| Some((a.file.as_str(), a.handler.as_deref()?)))
        .collect();
    let mut candidates = Vec::new();
    for file in files
        .iter()
        .filter(|file| file.language == SourceLanguage::Python)
    {
        if !file.calls.iter().any(|c| c.direct_return_from.is_some()) {
            continue;
        }
        let mut functions = HashMap::new();
        for sym in &file.symbols {
            let line = (sym.enclosing.is_none() && sym.kind == SymbolKind::Function)
                .then_some(sym.span.start_line);
            functions
                .entry(sym.name.as_str())
                .and_modify(|slot| *slot = None)
                .or_insert(line);
        }
        for call in &file.calls {
            let (Some(from), Callee::Identifier { name: to }) =
                (&call.direct_return_from, &call.callee)
            else {
                continue;
            };
            let (Some(&Some(a)), Some(&Some(b))) =
                (functions.get(from.as_str()), functions.get(to.as_str()))
            else {
                continue;
            };
            candidates.push((
                file.path.as_str(),
                from.as_str(),
                to.as_str(),
                a,
                b,
                call.span.start_line,
            ));
        }
    }
    let mut seen = HashSet::new();
    for _ in 0..MAX_CALL_HOPS {
        let mut next = Vec::new();
        for &(file, from, to, a, b, line) in &candidates {
            if !reaching.contains(&(file, to)) || !seen.insert((file, from, to)) {
                continue;
            }
            let location = |n| SourceLocation::new(file.to_owned(), n).map_err(|_| bad_node());
            let source = graph
                .node_for(NodeKind::Function, from, Some(location(a)?))
                .map_err(|_| bad_node())?;
            let target = graph
                .node_for(NodeKind::Function, to, Some(location(b)?))
                .map_err(|_| bad_node())?;
            graph.add_edge(EdgeSpec{
                source,target,kind:EdgeKind::Call,
                confidence:Provenance::StaticImportResolution.prior_confidence(),
                provenance:Provenance::StaticImportResolution,
                evidence:Evidence::new(format!("{from} returns a call to {to} at {file}:{line}, defined in the same file at line {b}")).map_err(|_|bad_node())?,
                location:location(line)?,commit:None,
            })?;
            next.push((file, from));
        }
        if next.is_empty() {
            break;
        }
        reaching.extend(next);
    }
    Ok(seen.len())
}
