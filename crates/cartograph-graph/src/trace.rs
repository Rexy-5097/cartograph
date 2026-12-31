//! Following one symbol's relationships outward through the graph.
//!
//! # Why this lives here rather than in a client
//!
//! It did not, until M15. The walk was written for `cartograph trace` and lived
//! inside `cartograph-cli`, which is a **binary** crate: nothing can depend on
//! it. That was invisible while the CLI was the only caller, and it stopped
//! being invisible when the MCP server became the third client — the same
//! situation ADR-0016 recorded at M11, when the analysis *sequence* had to
//! leave the CLI before the desktop could call it.
//!
//! A second client had the two options that ADR named, and both are wrong:
//! duplicate the traversal, or reach into the first client. RULE 002 forbids a
//! client holding analysis logic, and a traversal that decides which
//! relationships exist and in what order is analysis. So it moves here, beside
//! [`crate::blast`] and [`crate::diff`], and every client renders what it
//! returns. See ADR-0019.
//!
//! # The path comes out of the graph
//!
//! This module walks edges with [`ArchitectureGraph::edges_from`]. It does not
//! re-derive a chain from match results, from the source, or from anything
//! else. If a rendered path and the graph disagree, the rendering is wrong —
//! there is no second opinion to consult.
//!
//! # What it returns, and what it deliberately does not
//!
//! [`Trace`] carries [`NodeId`] and [`EdgeId`] and nothing else. It does not
//! carry names, confidences, evidence or formatted text: a caller that wants
//! those reads them from the graph it already has, which keeps one copy of
//! every fact. Refusals — observations the *resolver* declined to turn into an
//! edge — are not here either, because they live in `Analysis::results` and
//! reaching them would make this crate depend on `cartograph-resolver`,
//! inverting the dependency direction QG-006 checks.
//!
//! # Ambiguity is not resolved by choosing
//!
//! Two symbols named `User` in different files are two different things.
//! [`resolve_symbol`] returns [`SymbolError::Ambiguous`] with every candidate
//! rather than the one the graph happened to number first. Picking one would
//! make the answer depend on iteration order, which is the class of quiet
//! wrongness the project's refusal rules exist to prevent (RULE 009).

use std::collections::{HashMap, HashSet};

use cartograph_core::{
    EdgeId, NODE_KINDS, Node, NodeId, SourceLocation, kind_from_token, kind_token,
};
use serde::Serialize;

use crate::ArchitectureGraph;
use crate::names::{
    asks_for_a_first, has_a_number, is_declaration, is_whole, may_mean, name_around, own_name,
    with_first_numbers,
};

/// How deep a trace walks before stopping.
///
/// A frontend → client → route → handler → model → table chain is five hops.
/// Ten leaves room for longer real chains while bounding output on a graph
/// with a long import spine.
pub const DEFAULT_MAX_DEPTH: usize = 10;

/// The deepest walk any client may ask for.
///
/// The walk itself keeps its own stack and could go deeper, but every client
/// renders the tree it returns by recursing once per hop — the text renderer,
/// the JSON serialiser, the MCP and desktop shapes, and the tree's own drop —
/// so an unbounded depth would move the stack overflow of #197 from the walk
/// into whichever renderer ran next. A client refuses a larger request before
/// walking (`--max-depth` exits `2`); [`trace_with`] clamps to this as a
/// backstop and reports the depth it actually used. Fifty times the default,
/// and far past the five hops of a frontend-to-table chain; the CLI's tests
/// render a trace this deep, as text and as JSON, from an unoptimised build
/// on the main thread's stack, where each hop costs the most.
pub const MAX_DEPTH_LIMIT: usize = 500;

/// How many paths a trace reports before it stops looking.
///
/// A path is one route from the start to a stop: one leaf of the tree. The
/// walk reports a node reached by two branches on both (two routes to one
/// artefact are two facts), so on a densely connected call graph the number
/// of paths grows as out-degree to the power of depth — 60 functions calling
/// 8 siblings each gave over a million lines at depth 6 and no answer at the
/// default depth (#197). A thousand is far above what a real repository
/// needs — no symbol in the `InvenTree` evaluation has more than 17 paths
/// within the default depth — and a walk cut by it says so through
/// [`Trace::truncated`].
pub const DEFAULT_MAX_PATHS: usize = 1000;

/// Why a walk stopped.
///
/// Serialised as a stable kebab-case slug because it reaches the CLI's JSON
/// document, the same way [`cartograph_core::NodeKind`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stop {
    /// The node has no outgoing edge. The chain genuinely ends here.
    ChainEnd,
    /// The depth limit was reached; more of the chain may exist.
    MaxDepth,
    /// The walk returned to a node already on this path.
    Cycle,
}

/// One hop, and everything reachable through it.
///
/// Identifiers only. The edge's confidence, provenance, evidence and location
/// are on the [`cartograph_core::Edge`] the caller can fetch with
/// [`ArchitectureGraph::edge`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    /// The relationship traversed.
    pub edge: EdgeId,
    /// Where it led.
    pub to: NodeId,
    /// Further hops from there.
    pub next: Vec<TraceStep>,
    /// Why the walk stopped, when it stopped here.
    pub stop: Option<Stop>,
}

/// A completed walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    /// The node the walk started from.
    pub from: NodeId,
    /// The hops.
    pub steps: Vec<TraceStep>,
    /// Why the walk stopped, when it stopped immediately.
    pub stop: Option<Stop>,
    /// The depth limit that was in force.
    pub max_depth: usize,
    /// The path limit that was in force.
    pub max_paths: usize,
    /// Whether the path limit cut the walk: more of the tree exists than
    /// `steps` holds. A branch may then show fewer hops below a node than the
    /// node has, so nothing in the tree may be read as complete.
    pub truncated: bool,
}

/// Why a symbol query did not name exactly one node.
///
/// Both variants carry [`NodeId`]s rather than rendered strings: how a
/// candidate is described to a person is the client's decision, and two
/// clients describe it differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolError {
    /// No node carries the name.
    NotFound {
        /// Nodes whose names are near the query, in graph order. Empty when
        /// nothing is close. Never a guess at what was meant — see
        /// [`near_misses`].
        near: Vec<NodeId>,
    },
    /// More than one node carries the name.
    Ambiguous {
        /// Every match, ordered by `(file, line, id)`.
        matches: Vec<NodeId>,
    },
}

/// Finds the single node a query names.
///
/// A bare name matches on the node's name, and for a function, method or class
/// on the end of it: `create` finds `AuditRepo.create`, and is ambiguous where
/// there is another (#301; see [`may_mean`]). A query containing `:` is read as
/// `qualifier:name`, which is how a user disambiguates without needing to know
/// node ids. The qualifier is either a file — `orders.py:create_order`, see
/// [`path_matches`] — or a node kind's stable token, [`kind_token`] —
/// `table:Customer`.
///
/// # Why a kind qualifier exists
///
/// Some nodes have no file: a table found through an ORM model is named by the
/// model, not by a position in a `.sql` file. When such a table has exactly
/// its class's name (`db_table = "Customer"` on `class Customer`), the bare
/// name names both and a file qualifier can only ever reach the class, so
/// nothing selected the table (#205). The kind reaches it.
///
/// # Why a qualifier is read both ways
///
/// A file can be named like a kind token — an extensionless `scripts/table`.
/// Rather than decide which reading the user meant, a node satisfies the
/// qualifier if *either* reading fits it; if that names two nodes the query is
/// [`SymbolError::Ambiguous`] and both are offered, exactly as for a bare name.
///
/// # A complete path selects its own file
///
/// `models.py` is the whole path of one file and the end of another's,
/// `shop/models.py`. If both hold the name, `models.py:Order` is the first:
/// it is all that file can be called, so otherwise nothing selected it (#305).
///
/// # A file and a whole name select the declaration of that name
///
/// In the same way `main.py:create` is the function `create` of a file that
/// also has a method `AuditRepo.create`. Without the file the query stays
/// ambiguous: the function may not be the one that was meant (#301).
///
/// # Errors
///
/// [`SymbolError::NotFound`] when no node carries the name, and
/// [`SymbolError::Ambiguous`] when more than one does.
pub fn resolve_symbol(graph: &ArchitectureGraph, query: &str) -> Result<NodeId, SymbolError> {
    let (file_hint, name) = split_query(query);

    let named = graph.nodes().filter(|node| may_mean(name, node));
    let mut matches = selected(named, name, file_hint);

    // Deterministic ordering: the candidate list a user sees must not depend
    // on graph iteration order.
    matches.sort_by(|a, b| {
        let key = |n: &Node| {
            (
                n.location()
                    .map(|l| l.file().to_owned())
                    .unwrap_or_default(),
                n.location().map_or(0, SourceLocation::line),
                n.id().as_u64(),
            )
        };
        key(a).cmp(&key(b))
    });

    match matches.as_slice() {
        [] => Err(SymbolError::NotFound {
            near: near_misses(graph, name),
        }),
        [only] => Ok(only.id()),
        many => Err(SymbolError::Ambiguous {
            matches: many.iter().map(|n| n.id()).collect(),
        }),
    }
}

/// Those of `named`, the nodes a query's `name` may mean, its qualifier selects.
fn selected<'g>(
    named: impl Iterator<Item = &'g Node>,
    name: &str,
    qualifier: Option<&str>,
) -> Vec<&'g Node> {
    let mut matches: Vec<&Node> = named.filter(|node| fits(node, qualifier)).collect();
    if let Some(hint) = qualifier
        && matches.len() > 1
        && kind_from_token(hint).is_none()
    {
        let path = normalised(hint);
        let is_complete = |node: &&Node| node.location().is_some_and(|l| l.file() == path);
        if matches.iter().any(is_complete) {
            matches.retain(is_complete);
        }
        // Of one file only: which of two is meant is still to be asked.
        let mut files = matches
            .iter()
            .map(|n| n.location().map(SourceLocation::file));
        let first = files.next();
        if files.all(|file| Some(file) == first) && matches.iter().any(|n| is_whole(name, n)) {
            matches.retain(|node| is_whole(name, node));
        }
    }
    matches
}

/// Whether `node` satisfies a query's qualifier, read as a file and as a kind.
fn fits(node: &Node, qualifier: Option<&str>) -> bool {
    qualifier.is_none_or(|hint| {
        kind_token(node.kind()) == hint
            || node
                .location()
                .is_some_and(|location| path_matches(location.file(), hint))
    })
}

/// Splits `qualifier:name` into its parts, or reports the whole query as a
/// name.
///
/// A kind qualifier ends at the *first* colon and a file qualifier at the
/// *last*. A name may itself contain colons — a route written
/// `GET /users/:id` or `GET /users/<int:uid>` — and a kind token never does,
/// so `route:GET /users/:id` can only mean the route. A repository-relative
/// path may contain a colon where a name usually does not, so a file
/// qualifier keeps the last-colon reading; the cost is that a name with a
/// colon cannot be qualified by file, only by kind.
///
/// Public because a client rendering a not-found message needs the same
/// reading of the query that produced the failure, and re-splitting it by hand
/// is how the two drift apart.
#[must_use]
pub fn split_query(query: &str) -> (Option<&str>, &str) {
    if let Some((kind, name)) = query.split_once(':')
        && !name.is_empty()
        && kind_from_token(kind).is_some()
    {
        return (Some(kind), name);
    }
    match query.rsplit_once(':') {
        Some((file, name)) if !file.is_empty() && !name.is_empty() => (Some(file), name),
        _ => (None, query),
    }
}

/// Whether a node's repository-relative path satisfies a user's file hint.
///
/// Suffix matching on path segments: `orders.py` matches `app/api/orders.py`,
/// and `api/orders.py` matches it too, but `ders.py` does not.
///
/// Separators are normalised *before* a leading `./` is stripped. In the
/// other order a `.\` prefix — what `PowerShell` and `cmd` tab-completion
/// write — survives the strip as `./`, and the hint matches nothing (#207).
#[must_use]
pub fn path_matches(file: &str, hint: &str) -> bool {
    file.strip_suffix(normalised(hint).as_str())
        .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('/'))
}

/// A file hint with forward slashes and no leading `./`.
fn normalised(hint: &str) -> String {
    hint.replace('\\', "/").trim_start_matches("./").to_owned()
}

/// Which qualified forms can select one of several symbols that share a name.
///
/// Advice a client gives after [`SymbolError::Ambiguous`]. Lookup logic rather
/// than wording — each client phrases it its own way — and here so that every
/// client offers only a form this module would accept: each is a query that was
/// checked against [`resolve_symbol`] to select one candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qualifiers {
    /// The full name of a candidate, `AuditRepo.create` (#301), or that of the
    /// first of several with its number, `handler#1`.
    pub by_name: Option<String>,
    /// A candidate's file and its own name, `main.py:create`. Where no full
    /// name can select one, also its file and its full name. `None` for a name
    /// with a colon of its own, which the file qualifier would end at.
    pub by_file: Option<String>,
    /// A `kind:name` query that selects a candidate. When `by_name` or
    /// `by_file` is offered, only candidates without a file are considered —
    /// those forms already reach the others — so this is `None` when none
    /// needs it.
    pub by_kind: Option<String>,
}

impl Qualifiers {
    /// What `#1` is, to say after an example that has it, or nothing: in a list
    /// of the candidates the first of several has no number.
    #[must_use]
    pub fn note_on_numbers(&self) -> &'static str {
        let mut offered = [&self.by_name, &self.by_file].into_iter().flatten();
        if offered.any(|query| asks_for_a_first(query)) {
            "; `#1` asks for the first of several with one name, listed without a number"
        } else {
            ""
        }
    }
}

/// The qualified forms that can select one of `matches` — see [`Qualifiers`].
#[must_use]
pub fn qualifiers(graph: &ArchitectureGraph, matches: &[NodeId]) -> Qualifiers {
    let nodes: Vec<&Node> = matches.iter().filter_map(|id| graph.node(*id)).collect();
    let selects = |query: &str, node: &Node| resolve_symbol(graph, query) == Ok(node.id());
    // `create#1` is only for where a `create#2` is listed.
    let numbered = nodes
        .iter()
        .any(|node| is_declaration(node.kind()) && has_a_number(node.name()));
    // Each try reads the whole graph, and one that fails for a candidate mostly
    // fails for the next: of eight thousand, the last is no better an example.
    let by_name = nodes
        .iter()
        .filter(|node| is_declaration(node.kind()))
        .take(MAX_TRIED)
        .find_map(|node| full_names(node, numbered).find(|name| selects(name, node)));
    let by_file = nodes
        .iter()
        .filter(|node| node.location().is_some() && !node.name().contains(':'))
        .take(MAX_TRIED)
        .find_map(|node| {
            let file = node.location()?.file();
            // With a full name offered, only what is shorter than that.
            let longer = full_names(node, numbered).filter(|_| by_name.is_none());
            std::iter::once(called(node).to_owned())
                .chain(longer)
                .map(|name| format!("{file}:{name}"))
                .find(|query| selects(query, node))
        });
    let by_kind = nodes
        .iter()
        .filter(|node| (by_file.is_none() && by_name.is_none()) || node.location().is_none())
        .find_map(|node| {
            let query = format!("{}:{}", kind_token(node.kind()), node.name());
            selects(&query, node).then_some(query)
        });
    Qualifiers {
        by_name,
        by_file,
        by_kind,
    }
}

/// How many candidates [`qualifiers`] looks for a full name and a file in.
const MAX_TRIED: usize = 20;

/// The full name of `node`, and if `numbered`, for a declaration, what asks for
/// the first of several that have it.
fn full_names(node: &Node, numbered: bool) -> impl Iterator<Item = String> + '_ {
    let numbers = numbered && is_declaration(node.kind());
    let numbers = numbers.then(|| with_first_numbers(node.name()));
    std::iter::once(node.name().to_owned()).chain(numbers.into_iter().flatten())
}

/// The query that selects each node of a graph, for a client that lists them.
///
/// Holds the nodes by what they are called, so asking about every node of a graph does not
/// search the whole graph for each; and a declaration also by that and the name
/// around it, since thousands of classes may each have a `get`.
#[derive(Debug)]
pub struct Selectors<'g> {
    by_name: HashMap<(Option<&'g str>, &'g str), Vec<&'g Node>>,
}

impl<'g> Selectors<'g> {
    /// Indexes `graph`.
    #[must_use]
    pub fn of(graph: &'g ArchitectureGraph) -> Self {
        let mut by_name: HashMap<_, Vec<&Node>> = HashMap::new();
        for node in graph.nodes() {
            by_name.entry((None, called(node))).or_default().push(node);
            let around = name_around(node.name()).filter(|_| is_declaration(node.kind()));
            if around.is_some() {
                let key = (around, called(node));
                by_name.entry(key).or_default().push(node);
            }
        }
        Self { by_name }
    }

    /// The first of these for which [`resolve_symbol`] returns `node`: its
    /// name, `file:name`, `kind:name`, and then the same with the number of
    /// the first of several declarations, `name#1`.
    ///
    /// `None` when no form does: the name has a colon, so no file can qualify
    /// it, and another node of its kind has it too.
    #[must_use]
    pub fn query(&self, node: &Node) -> Option<String> {
        let forms = |name: String| {
            let file = node.location().map(SourceLocation::file);
            let by_file = file.map(|file| format!("{file}:{name}"));
            let by_kind = format!("{}:{name}", kind_token(node.kind()));
            [Some(name), by_file, Some(by_kind)].into_iter().flatten()
        };
        full_names(node, true)
            .flat_map(forms)
            .find(|query| self.selects(query, node))
    }

    /// Whether `query` names `node` and nothing else.
    fn selects(&self, query: &str, node: &Node) -> bool {
        let (qualifier, name) = split_query(query);
        // Asked for by the end of its name, or by all of it.
        let own = Some((name_around(name), own_name(name))).filter(|(_, own)| *own != name);
        let named = [Some((None, name)), own].into_iter().flatten();
        let named = named
            .filter_map(|name| self.by_name.get(&name))
            .flatten()
            .copied()
            .filter(|node| may_mean(name, node));
        matches!(selected(named, name, qualifier).as_slice(), [only] if only.id() == node.id())
    }
}

/// What every query for `node` ends with, its number aside.
fn called(node: &Node) -> &str {
    if is_declaration(node.kind()) {
        own_name(node.name())
    } else {
        node.name()
    }
}

/// The kind token a query's qualifier spells in the wrong case, if it does.
///
/// `Table:Customer` is read as a file qualifier, because kind tokens are
/// exact, and finds nothing. A client says why rather than leaving the user to
/// guess.
#[must_use]
pub fn miscased_kind(query: &str) -> Option<&'static str> {
    let (qualifier, _) = query.split_once(':')?;
    NODE_KINDS
        .into_iter()
        .map(kind_token)
        .find(|token| *token != qualifier && token.eq_ignore_ascii_case(qualifier))
}

/// Nodes whose names are near `name`, in graph order.
///
/// Case-insensitive equality first, with the whole name or the end of it, then
/// substring: the two mistakes a person actually makes. Not a general edit-distance search — suggesting `Order` for
/// `Odrer` is guessing, and this does not guess (RULE 010).
///
/// Ordering, de-duplication and truncation are the caller's, because they
/// happen on the *rendered* description and two clients render differently.
#[must_use]
pub fn near_misses(graph: &ArchitectureGraph, name: &str) -> Vec<NodeId> {
    graph
        .nodes()
        .filter(|node| {
            node.name().eq_ignore_ascii_case(name)
                || called(node).eq_ignore_ascii_case(name)
                || (name.len() >= 3 && node.name().contains(name))
        })
        .map(Node::id)
        .collect()
}

/// Walks outward from `from`, depth-first, following graph edges only, with
/// the default path limit, [`DEFAULT_MAX_PATHS`].
///
/// `max_depth` bounds the number of hops. A node is not revisited while it is
/// on the current path, so a cycle terminates as [`Stop::Cycle`] rather than
/// recursing forever; the same node reached by two different branches is
/// reported on both, because two routes to one artefact are two facts.
#[must_use]
pub fn trace(graph: &ArchitectureGraph, from: NodeId, max_depth: usize) -> Trace {
    trace_with(graph, from, max_depth, DEFAULT_MAX_PATHS)
}

/// [`trace`], reporting at most `max_paths` paths.
///
/// # Why the walk keeps its own stack
///
/// It recursed once per hop until #197, so a long call chain with a large
/// depth overflowed the thread's stack and the process died with no
/// documented exit code. The frames now live on the heap: depth costs memory
/// in proportion to the path, never the call stack.
///
/// # Why the paths are counted
///
/// Reporting every route is what makes a diamond honest, and it is also what
/// makes the output exponential in depth on a dense graph. The walk stops at
/// the first path past the limit and sets [`Trace::truncated`], so the
/// result is a prefix of the full walk, in the same order, and never claims
/// to be the whole of it. A walk with exactly `max_paths` paths is complete
/// and is not marked.
///
/// `max_depth` is clamped to [`MAX_DEPTH_LIMIT`]; [`Trace::max_depth`] is the
/// depth actually used.
#[must_use]
pub fn trace_with(
    graph: &ArchitectureGraph,
    from: NodeId,
    max_depth: usize,
    max_paths: usize,
) -> Trace {
    let max_depth = max_depth.min(MAX_DEPTH_LIMIT);
    let finished = |steps, stop, truncated| Trace {
        from,
        steps,
        stop,
        max_depth,
        max_paths,
        truncated,
    };

    let edges = match outgoing(graph, from, max_depth) {
        Ok(edges) => edges,
        Err(stop) => return finished(Vec::new(), Some(stop), false),
    };

    // The nodes on the current path, for the cycle check: a node is on it
    // from the moment its frame is pushed until the frame is popped.
    let mut on_path = HashSet::from([from]);
    let mut stack = vec![Frame {
        node: from,
        via: None,
        remaining: max_depth,
        edges: edges.into_iter(),
        steps: Vec::new(),
    }];
    let mut paths = 0usize;
    let mut truncated = false;

    while let Some(top) = stack.last_mut() {
        let edge = if truncated { None } else { top.edges.next() };

        let Some(edge) = edge else {
            // Every hop below this node has been reported (or the limit was
            // reached): hand its subtree to its parent.
            let Some(done) = stack.pop() else { break };
            match (done.via, stack.last_mut()) {
                (Some(via), Some(parent)) => {
                    on_path.remove(&done.node);
                    parent.steps.push(TraceStep {
                        edge: via,
                        to: done.node,
                        next: done.steps,
                        stop: None,
                    });
                }
                _ => return finished(done.steps, None, truncated),
            }
            continue;
        };

        // Every step reported leads to at least one more path, so one taken
        // past the limit would exceed it.
        if paths == max_paths {
            truncated = true;
            continue;
        }

        let target = edge.target();
        let leaf = |stop| TraceStep {
            edge: edge.id(),
            to: target,
            next: Vec::new(),
            stop: Some(stop),
        };
        if on_path.contains(&target) {
            top.steps.push(leaf(Stop::Cycle));
            paths += 1;
            continue;
        }
        // A frame is only pushed for a node with somewhere to go and depth
        // left to go there, so `remaining` is at least one here.
        let remaining = top.remaining - 1;
        match outgoing(graph, target, remaining) {
            Err(stop) => {
                top.steps.push(leaf(stop));
                paths += 1;
            }
            Ok(edges) => {
                on_path.insert(target);
                stack.push(Frame {
                    node: target,
                    via: Some(edge.id()),
                    remaining,
                    edges: edges.into_iter(),
                    steps: Vec::new(),
                });
            }
        }
    }

    // Unreachable: the root frame returns above when it is popped.
    finished(Vec::new(), None, truncated)
}

/// A node being expanded, with the hops below it reported so far.
struct Frame<'g> {
    node: NodeId,
    /// The edge that led here; `None` for the start.
    via: Option<EdgeId>,
    /// Hops still allowed below this node.
    remaining: usize,
    /// Outgoing edges not yet followed, in branch order.
    edges: std::vec::IntoIter<&'g cartograph_core::Edge>,
    steps: Vec<TraceStep>,
}

/// The edges to follow from `node`, in branch order, or why the walk stops
/// there.
fn outgoing(
    graph: &ArchitectureGraph,
    node: NodeId,
    remaining: usize,
) -> Result<Vec<&cartograph_core::Edge>, Stop> {
    let mut outgoing: Vec<&cartograph_core::Edge> = graph.edges_from(node).collect();

    // Order matters: a leaf at the depth limit has ended, not been cut short.
    if outgoing.is_empty() {
        return Err(Stop::ChainEnd);
    }
    if remaining == 0 {
        return Err(Stop::MaxDepth);
    }

    // Deterministic branch order, independent of insertion order.
    outgoing.sort_by_key(|edge| {
        (
            edge.kind() as u8,
            edge.target().as_u64(),
            edge.id().as_u64(),
        )
    });
    Ok(outgoing)
}

#[cfg(test)]
mod tests {
    use super::*;

    use cartograph_core::{Confidence, EdgeKind, Evidence, NodeKind, Provenance, SourceLocation};

    use crate::EdgeSpec;

    /// Builds a graph from `(from, to)` name pairs, adding each node once.
    fn node(graph: &mut ArchitectureGraph, name: &str) -> NodeId {
        graph
            .node_for(
                NodeKind::Function,
                name,
                Some(SourceLocation::new("app.py", 1).expect("location")),
            )
            .expect("node")
    }

    fn graph_of(edges: &[(&str, &str)]) -> ArchitectureGraph {
        let mut graph = ArchitectureGraph::new();

        for (from, to) in edges {
            let source = node(&mut graph, from);
            let target = node(&mut graph, to);
            graph
                .add_edge(EdgeSpec {
                    source,
                    target,
                    kind: EdgeKind::Call,
                    confidence: Confidence::new(0.9).expect("confidence"),
                    provenance: Provenance::StaticImportResolution,
                    evidence: Evidence::new(format!("{from} calls {to}")).expect("evidence"),
                    location: SourceLocation::new("app.py", 1).expect("location"),
                    commit: None,
                })
                .expect("edge");
        }

        graph
    }

    fn named(graph: &ArchitectureGraph, name: &str) -> NodeId {
        resolve_symbol(graph, name).expect("one match")
    }

    // ── traversal ───────────────────────────────────────────────────

    #[test]
    fn a_single_chain_walks_to_its_end() {
        let graph = graph_of(&[("a", "b"), ("b", "c")]);
        let result = trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH);

        assert_eq!(result.steps.len(), 1);
        let b = &result.steps[0];
        assert_eq!(b.to, named(&graph, "b"));
        assert_eq!(b.stop, None, "b has an outgoing edge");
        assert_eq!(b.next.len(), 1);

        let c = &b.next[0];
        assert_eq!(c.to, named(&graph, "c"));
        assert_eq!(
            c.stop,
            Some(Stop::ChainEnd),
            "c has no outgoing edge, so the chain genuinely ends"
        );
        assert!(c.next.is_empty());
    }

    #[test]
    fn a_node_with_no_outgoing_edge_stops_immediately() {
        let graph = graph_of(&[("a", "b")]);
        let result = trace(&graph, named(&graph, "b"), DEFAULT_MAX_DEPTH);

        assert!(result.steps.is_empty());
        assert_eq!(result.stop, Some(Stop::ChainEnd));
    }

    #[test]
    fn the_depth_limit_stops_the_walk_and_says_so() {
        let graph = graph_of(&[("a", "b"), ("b", "c"), ("c", "d")]);
        let result = trace(&graph, named(&graph, "a"), 2);

        let b = &result.steps[0];
        let c = &b.next[0];
        assert_eq!(
            c.stop,
            Some(Stop::MaxDepth),
            "the chain continues past the limit, and the reader must be told"
        );
        assert!(c.next.is_empty(), "nothing beyond the limit is reported");
    }

    #[test]
    fn a_depth_of_zero_reports_the_limit_not_an_ending() {
        let graph = graph_of(&[("a", "b")]);
        let result = trace(&graph, named(&graph, "a"), 0);

        assert!(result.steps.is_empty());
        assert_eq!(result.stop, Some(Stop::MaxDepth));
    }

    /// A leaf at the limit has arrived, not been cut short. The order of the
    /// two checks in `walk` is what makes this true.
    #[test]
    fn a_leaf_reached_at_the_limit_is_a_chain_end_not_a_depth_stop() {
        let graph = graph_of(&[("a", "b")]);
        let result = trace(&graph, named(&graph, "b"), 0);

        assert_eq!(result.stop, Some(Stop::ChainEnd));
    }

    #[test]
    fn a_cycle_terminates_rather_than_recursing() {
        let graph = graph_of(&[("a", "b"), ("b", "c"), ("c", "a")]);
        let result = trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH);

        let back = &result.steps[0].next[0].next[0];
        assert_eq!(back.to, named(&graph, "a"));
        assert_eq!(back.stop, Some(Stop::Cycle));
        assert!(back.next.is_empty());
    }

    #[test]
    fn a_self_loop_is_a_cycle() {
        let graph = graph_of(&[("a", "a")]);
        let result = trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH);

        assert_eq!(result.steps.len(), 1);
        assert_eq!(result.steps[0].stop, Some(Stop::Cycle));
    }

    /// Two routes to one artefact are two facts. The visited set is scoped to
    /// the current path, so a diamond reports the shared node on both branches
    /// rather than suppressing the second.
    #[test]
    fn a_node_reachable_by_two_branches_is_reported_on_both() {
        let graph = graph_of(&[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")]);
        let result = trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH);

        assert_eq!(result.steps.len(), 2);
        for branch in &result.steps {
            assert_eq!(branch.next.len(), 1, "each branch reaches d");
            assert_eq!(branch.next[0].to, named(&graph, "d"));
            assert_eq!(branch.next[0].stop, Some(Stop::ChainEnd));
        }
    }

    #[test]
    fn branch_order_is_deterministic_and_independent_of_insertion_order() {
        let forward = graph_of(&[("a", "b"), ("a", "c"), ("a", "d")]);
        let reverse = graph_of(&[("a", "d"), ("a", "c"), ("a", "b")]);

        let key = |graph: &ArchitectureGraph| {
            trace(graph, named(graph, "a"), DEFAULT_MAX_DEPTH)
                .steps
                .iter()
                .map(|step| {
                    let edge = graph.edge(step.edge).expect("edge");
                    (edge.kind() as u8, step.to.as_u64(), step.edge.as_u64())
                })
                .collect::<Vec<_>>()
        };

        for graph in [&forward, &reverse] {
            let ordered = key(graph);
            let mut sorted = ordered.clone();
            sorted.sort_unstable();
            assert_eq!(ordered, sorted, "branches are not in sorted order");
        }
    }

    #[test]
    fn repeated_walks_of_one_graph_are_identical() {
        let graph = graph_of(&[("a", "b"), ("a", "c"), ("b", "d"), ("c", "a")]);
        let first = trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH);
        for _ in 0..3 {
            assert_eq!(first, trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH));
        }
    }

    // ── symbol resolution ───────────────────────────────────────────

    #[test]
    fn an_unknown_symbol_is_not_found() {
        let graph = graph_of(&[("a", "b")]);
        match resolve_symbol(&graph, "zzz") {
            Err(SymbolError::NotFound { near }) => assert!(near.is_empty()),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn a_near_miss_is_offered_but_never_guessed_at() {
        let graph = graph_of(&[("create_order", "b")]);

        match resolve_symbol(&graph, "CREATE_ORDER") {
            Err(SymbolError::NotFound { near }) => {
                assert_eq!(near.len(), 1, "case-insensitive equality is a near miss");
            }
            other => panic!("expected NotFound, got {other:?}"),
        }

        match resolve_symbol(&graph, "Odrer") {
            Err(SymbolError::NotFound { near }) => {
                assert!(near.is_empty(), "a transposition is not a near miss");
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn two_symbols_of_one_name_are_refused_with_both_candidates() {
        let mut graph = ArchitectureGraph::new();
        let mut ids = Vec::new();
        for file in ["a.py", "b.py"] {
            ids.push(
                graph
                    .node_for(
                        NodeKind::Class,
                        "User",
                        Some(SourceLocation::new(file, 1).expect("location")),
                    )
                    .expect("node"),
            );
        }

        match resolve_symbol(&graph, "User") {
            Err(SymbolError::Ambiguous { matches }) => {
                assert_eq!(matches.len(), 2);
                // Ordered by (file, line, id): a.py before b.py.
                let files: Vec<&str> = matches
                    .iter()
                    .map(|id| {
                        graph
                            .node(*id)
                            .and_then(Node::location)
                            .expect("location")
                            .file()
                    })
                    .collect();
                assert_eq!(files, ["a.py", "b.py"]);
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn a_file_hint_disambiguates() {
        let mut graph = ArchitectureGraph::new();
        for file in ["app/a.py", "app/b.py"] {
            graph
                .node_for(
                    NodeKind::Class,
                    "User",
                    Some(SourceLocation::new(file, 1).expect("location")),
                )
                .expect("node");
        }

        let id = resolve_symbol(&graph, "app/b.py:User").expect("one match");
        assert_eq!(
            graph
                .node(id)
                .and_then(Node::location)
                .expect("location")
                .file(),
            "app/b.py"
        );
    }

    #[test]
    fn a_file_hint_matches_on_whole_path_segments() {
        assert!(path_matches("app/api/orders.py", "orders.py"));
        assert!(path_matches("app/api/orders.py", "api/orders.py"));
        assert!(path_matches("app/api/orders.py", "app/api/orders.py"));
        assert!(path_matches("orders.py", "orders.py"));
        assert!(path_matches("app/api/orders.py", "./orders.py"));
    }

    #[test]
    fn a_file_hint_does_not_match_a_partial_segment() {
        // `ders.py` must not match `orders.py`: a hint that matched half a
        // filename would silently pick the wrong symbol.
        assert!(!path_matches("app/api/orders.py", "ders.py"));
        assert!(!path_matches("app/api/orders.py", "reorders.py"));
        assert!(!path_matches("app/api/orders.py", "other.py"));
    }

    #[test]
    fn a_query_without_a_usable_colon_is_read_as_a_bare_name() {
        assert_eq!(split_query("create_order"), (None, "create_order"));
        assert_eq!(
            split_query("orders.py:create_order"),
            (Some("orders.py"), "create_order")
        );
        assert_eq!(split_query(":name"), (None, ":name"));
        assert_eq!(split_query("file:"), (None, "file:"));
    }

    // ── the serialised contract ─────────────────────────────────────

    #[test]
    fn stop_reasons_serialise_as_stable_slugs() {
        assert_eq!(
            serde_json::to_string(&Stop::ChainEnd).expect("json"),
            "\"chain-end\""
        );
        assert_eq!(
            serde_json::to_string(&Stop::MaxDepth).expect("json"),
            "\"max-depth\""
        );
        assert_eq!(
            serde_json::to_string(&Stop::Cycle).expect("json"),
            "\"cycle\""
        );
    }

    /// The walk reports identifiers, and every one of them resolves against
    /// the graph that produced it. Carrying anything richer would be a second
    /// copy of a fact the graph already holds.
    /// Every identifier resolves, and an edge's target agrees with the step's.
    fn assert_resolvable(graph: &ArchitectureGraph, steps: &[TraceStep]) {
        for step in steps {
            let edge = graph.edge(step.edge).expect("the edge resolves");
            assert_eq!(
                edge.target(),
                step.to,
                "the step's target must be the edge's target, not a second opinion"
            );
            assert!(graph.node(step.to).is_some(), "the node resolves");
            assert_resolvable(graph, &step.next);
        }
    }

    #[test]
    fn every_identifier_a_step_reports_resolves_in_the_graph() {
        let graph = graph_of(&[("a", "b"), ("b", "c"), ("a", "c")]);
        let result = trace(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH);
        assert_resolvable(&graph, &result.steps);
    }

    // ── bounds (#197) ────────────────────────────────────────────────

    /// The issue's dense module: `n` functions, each calling `k` siblings.
    fn dense(n: usize, k: usize) -> ArchitectureGraph {
        let pairs: Vec<(String, String)> = (0..n)
            .flat_map(|i| (1..=k).map(move |j| (format!("f{i}"), format!("f{}", (i + j * j) % n))))
            .collect();
        let borrowed: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .collect();
        graph_of(&borrowed)
    }

    fn chain(n: usize) -> ArchitectureGraph {
        let pairs: Vec<(String, String)> = (0..n)
            .map(|i| (format!("f{i}"), format!("f{}", i + 1)))
            .collect();
        let borrowed: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .collect();
        graph_of(&borrowed)
    }

    /// Every path, as the edges along it, in walk order. Iterative, so the
    /// check itself cannot overflow on a deep tree.
    fn paths_of(steps: &[TraceStep]) -> Vec<Vec<EdgeId>> {
        let mut paths = Vec::new();
        let mut pending: Vec<(&TraceStep, Vec<EdgeId>)> =
            steps.iter().rev().map(|step| (step, Vec::new())).collect();
        while let Some((step, mut prefix)) = pending.pop() {
            prefix.push(step.edge);
            if step.next.is_empty() {
                assert!(
                    step.stop.is_some(),
                    "a step with nothing below it must say why the walk stopped"
                );
                paths.push(prefix);
            } else {
                for child in step.next.iter().rev() {
                    pending.push((child, prefix.clone()));
                }
            }
        }
        paths
    }

    /// The walk as it was before #197, recursive and unbounded, kept as the
    /// specification the bounded walk must agree with wherever the bound
    /// does not bite.
    fn reference(
        graph: &ArchitectureGraph,
        from: NodeId,
        remaining: usize,
        visited: &mut HashSet<NodeId>,
    ) -> (Vec<TraceStep>, Option<Stop>) {
        let mut outgoing: Vec<&cartograph_core::Edge> = graph.edges_from(from).collect();
        if outgoing.is_empty() {
            return (Vec::new(), Some(Stop::ChainEnd));
        }
        if remaining == 0 {
            return (Vec::new(), Some(Stop::MaxDepth));
        }
        outgoing.sort_by_key(|edge| {
            (
                edge.kind() as u8,
                edge.target().as_u64(),
                edge.id().as_u64(),
            )
        });
        let mut steps = Vec::new();
        for edge in outgoing {
            let target = edge.target();
            if visited.contains(&target) {
                steps.push(TraceStep {
                    edge: edge.id(),
                    to: target,
                    next: Vec::new(),
                    stop: Some(Stop::Cycle),
                });
            } else {
                visited.insert(target);
                let (next, stop) = reference(graph, target, remaining - 1, visited);
                visited.remove(&target);
                steps.push(TraceStep {
                    edge: edge.id(),
                    to: target,
                    next,
                    stop,
                });
            }
        }
        (steps, None)
    }

    #[test]
    fn the_bounded_walk_is_the_old_walk_wherever_the_bound_does_not_bite() {
        let graphs = [
            graph_of(&[("a", "b"), ("b", "c"), ("c", "d")]),
            graph_of(&[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")]),
            graph_of(&[("a", "b"), ("b", "c"), ("c", "a"), ("b", "a")]),
            graph_of(&[("a", "a"), ("a", "b")]),
            dense(7, 3),
        ];
        for graph in &graphs {
            let start = graph.nodes().next().expect("a node").id();
            for depth in [0, 1, 2, 3, 5, DEFAULT_MAX_DEPTH] {
                let mut visited = HashSet::from([start]);
                let (steps, stop) = reference(graph, start, depth, &mut visited);
                let bounded = trace_with(graph, start, depth, usize::MAX);
                assert_eq!(bounded.steps, steps, "depth {depth}");
                assert_eq!(bounded.stop, stop, "depth {depth}");
                assert!(!bounded.truncated);
            }
        }
    }

    /// The issue's reproduction: 60 functions calling 8 siblings each. The
    /// unbounded walk produced no answer within a minute at the default depth.
    #[test]
    fn a_dense_call_graph_stops_at_the_path_limit_and_says_so() {
        let graph = dense(60, 8);
        let result = trace(&graph, named(&graph, "f0"), DEFAULT_MAX_DEPTH);

        assert!(result.truncated, "the walk was cut, and must say so");
        assert_eq!(result.max_paths, DEFAULT_MAX_PATHS);
        assert_eq!(paths_of(&result.steps).len(), DEFAULT_MAX_PATHS);
        assert_eq!(result.stop, None);
    }

    #[test]
    fn a_walk_with_exactly_the_limit_of_paths_is_complete() {
        let graph = graph_of(&[("a", "b"), ("a", "c"), ("a", "d")]);
        let a = named(&graph, "a");

        let exact = trace_with(&graph, a, DEFAULT_MAX_DEPTH, 3);
        assert!(!exact.truncated, "nothing was left out");
        assert_eq!(exact.steps.len(), 3);

        let cut = trace_with(&graph, a, DEFAULT_MAX_DEPTH, 2);
        assert!(cut.truncated);
        assert_eq!(
            cut.steps,
            exact.steps[..2],
            "the first two, in branch order"
        );
    }

    /// A cut walk is the start of the full one, path for path: the limit
    /// decides how much is shown, never which paths.
    #[test]
    fn a_cut_walk_is_a_prefix_of_the_full_walk() {
        let graph = dense(9, 3);
        let start = named(&graph, "f0");
        let full = paths_of(&trace_with(&graph, start, 6, usize::MAX).steps);
        assert!(full.len() > 50, "the graph must be dense enough to cut");

        for limit in [1, 2, 17, 50] {
            let cut = trace_with(&graph, start, 6, limit);
            assert!(cut.truncated);
            assert_eq!(paths_of(&cut.steps), full[..limit], "limit {limit}");
        }
    }

    #[test]
    fn a_limit_of_zero_reports_nothing_and_says_it_was_cut() {
        let graph = graph_of(&[("a", "b")]);
        let cut = trace_with(&graph, named(&graph, "a"), DEFAULT_MAX_DEPTH, 0);
        assert!(cut.steps.is_empty());
        assert!(cut.truncated);
        assert_eq!(cut.stop, None, "the chain did not end; the walk was cut");

        // A start with nowhere to go has ended, whatever the limit.
        let ended = trace_with(&graph, named(&graph, "b"), DEFAULT_MAX_DEPTH, 0);
        assert_eq!(ended.stop, Some(Stop::ChainEnd));
        assert!(!ended.truncated);
    }

    /// The issue's second reproduction: a long chain with a large depth
    /// overflowed the stack. The walk now keeps its own, and the depth is
    /// clamped to the limit every renderer is tested at.
    #[test]
    fn a_long_chain_is_walked_to_the_depth_limit_without_overflowing() {
        let graph = chain(3 * MAX_DEPTH_LIMIT);
        let result = trace(&graph, named(&graph, "f0"), 1_000_000);

        assert_eq!(
            result.max_depth, MAX_DEPTH_LIMIT,
            "the depth used is reported"
        );
        let paths = paths_of(&result.steps);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].len(), MAX_DEPTH_LIMIT);

        let mut last = &result.steps[0];
        while let Some(next) = last.next.first() {
            last = next;
        }
        assert_eq!(last.stop, Some(Stop::MaxDepth));
        assert!(!result.truncated);
    }

    // ── selecting a node with no file (#205) and Windows hints (#207) ───

    /// A table named exactly like its model class, as `db_table = "Customer"`
    /// on `class Customer` gives.
    fn table_and_class_of_one_name() -> (ArchitectureGraph, NodeId, NodeId) {
        let mut graph = ArchitectureGraph::new();
        let class = graph
            .node_for(
                NodeKind::Class,
                "Customer",
                Some(SourceLocation::new("app/models.py", 4).expect("location")),
            )
            .expect("node");
        let table = graph
            .node_for(NodeKind::Table, "Customer", None)
            .expect("node");
        (graph, class, table)
    }

    #[test]
    fn a_bare_name_shared_by_a_table_and_its_class_stays_ambiguous() {
        let (graph, class, table) = table_and_class_of_one_name();
        match resolve_symbol(&graph, "Customer") {
            Err(SymbolError::Ambiguous { matches }) => {
                assert_eq!(matches.len(), 2);
                assert!(matches.contains(&class) && matches.contains(&table));
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn a_kind_qualifier_selects_a_node_that_has_no_file() {
        let (graph, class, table) = table_and_class_of_one_name();
        assert_eq!(resolve_symbol(&graph, "table:Customer"), Ok(table));
        assert_eq!(resolve_symbol(&graph, "class:Customer"), Ok(class));
        // The file form still selects the class, and only the class.
        assert_eq!(resolve_symbol(&graph, "models.py:Customer"), Ok(class));
    }

    #[test]
    fn a_kind_qualifier_uses_the_stable_kind_token() {
        let mut graph = ArchitectureGraph::new();
        let var = graph
            .node_for(NodeKind::EnvVar, "DATABASE_URL", None)
            .expect("node");
        graph
            .node_for(
                NodeKind::Variable,
                "DATABASE_URL",
                Some(SourceLocation::new("settings.py", 1).expect("location")),
            )
            .expect("node");
        assert_eq!(resolve_symbol(&graph, "env-var:DATABASE_URL"), Ok(var));
        // Not the human label, and not another casing: a qualifier that is
        // not a kind token is a file hint, and no file matches it.
        for query in [
            "env var:DATABASE_URL",
            "Env-Var:DATABASE_URL",
            "envvar:DATABASE_URL",
        ] {
            assert!(
                matches!(
                    resolve_symbol(&graph, query),
                    Err(SymbolError::NotFound { .. })
                ),
                "{query}"
            );
        }
    }

    #[test]
    fn a_kind_qualifier_that_names_two_nodes_is_still_refused() {
        let mut graph = ArchitectureGraph::new();
        for file in ["a.py", "b.py"] {
            graph
                .node_for(
                    NodeKind::Class,
                    "User",
                    Some(SourceLocation::new(file, 1).expect("location")),
                )
                .expect("node");
        }
        assert!(matches!(
            resolve_symbol(&graph, "class:User"),
            Err(SymbolError::Ambiguous { matches }) if matches.len() == 2
        ));
    }

    #[test]
    fn a_qualifier_that_is_both_a_kind_and_a_file_is_refused_not_chosen() {
        // A file literally named `table` makes `table:Customer` name two
        // nodes. Neither reading wins: both are offered.
        let (mut graph, _, table) = table_and_class_of_one_name();
        let in_file = graph
            .node_for(
                NodeKind::Function,
                "Customer",
                Some(SourceLocation::new("scripts/table", 1).expect("location")),
            )
            .expect("node");
        match resolve_symbol(&graph, "table:Customer") {
            Err(SymbolError::Ambiguous { matches }) => {
                assert_eq!(matches.len(), 2);
                assert!(matches.contains(&table) && matches.contains(&in_file));
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn a_file_hint_written_the_windows_way_matches() {
        for hint in [
            ".\\api\\models.py",
            "./api/models.py",
            "api\\models.py",
            ".\\api/models.py",
            "./api\\models.py",
            ".\\.\\api\\models.py",
            ".\\models.py",
        ] {
            assert!(path_matches("api/models.py", hint), "{hint}");
        }
        // Normalising the separators must not loosen segment matching.
        assert!(!path_matches("api/models.py", ".\\els.py"));
        assert!(!path_matches("api/models.py", ".\\i\\models.py"));
    }

    #[test]
    fn a_dot_backslash_qualified_symbol_resolves() {
        let mut graph = ArchitectureGraph::new();
        let order = graph
            .node_for(
                NodeKind::Class,
                "Order",
                Some(SourceLocation::new("api/models.py", 4).expect("location")),
            )
            .expect("node");
        assert_eq!(resolve_symbol(&graph, ".\\api\\models.py:Order"), Ok(order));
    }

    // ── names that contain `:`, and what a hint may offer ─────────────

    fn routes_with_colons() -> (ArchitectureGraph, NodeId, NodeId) {
        let mut graph = ArchitectureGraph::new();
        let express = graph
            .node_for(
                NodeKind::Route,
                "GET /users/:id",
                Some(SourceLocation::new("server/routes.ts", 3).expect("location")),
            )
            .expect("node");
        let flask = graph
            .node_for(NodeKind::Route, "GET /users/<int:uid>", None)
            .expect("node");
        (graph, express, flask)
    }

    #[test]
    fn a_kind_qualifier_splits_at_the_first_colon() {
        assert_eq!(
            split_query("route:GET /users/:id"),
            (Some("route"), "GET /users/:id")
        );
        assert_eq!(
            split_query("route:GET /users/<int:uid>"),
            (Some("route"), "GET /users/<int:uid>")
        );
        // A file qualifier still ends at the last colon.
        assert_eq!(
            split_query("app/orders.py:create_order"),
            (Some("app/orders.py"), "create_order")
        );
        assert_eq!(split_query("table:Customer"), (Some("table"), "Customer"));
        // Not a kind token, so not a kind qualifier.
        assert_eq!(split_query("Route:a:b"), (Some("Route:a"), "b"));
        assert_eq!(split_query("route:"), (None, "route:"));
    }

    #[test]
    fn a_route_whose_name_contains_a_colon_is_selected_by_its_kind() {
        let (graph, express, flask) = routes_with_colons();
        assert_eq!(resolve_symbol(&graph, "route:GET /users/:id"), Ok(express));
        assert_eq!(
            resolve_symbol(&graph, "route:GET /users/<int:uid>"),
            Ok(flask)
        );
    }

    #[test]
    fn qualifiers_offer_the_file_form_only_when_it_can_reach_a_candidate() {
        let (graph, class, table) = table_and_class_of_one_name();
        assert_eq!(
            qualifiers(&graph, &[class, table]),
            Qualifiers {
                by_name: None,
                by_file: Some("app/models.py:Customer".to_owned()),
                by_kind: Some("table:Customer".to_owned()),
            }
        );

        let mut two_classes = ArchitectureGraph::new();
        let ids: Vec<NodeId> = ["a.py", "b.py"]
            .into_iter()
            .map(|file| {
                two_classes
                    .node_for(
                        NodeKind::Class,
                        "User",
                        Some(SourceLocation::new(file, 1).expect("location")),
                    )
                    .expect("node")
            })
            .collect();
        // `class:User` names both, so no kind example is offered.
        assert_eq!(
            qualifiers(&two_classes, &ids),
            Qualifiers {
                by_name: None,
                by_file: Some("a.py:User".to_owned()),
                by_kind: None,
            }
        );
    }

    #[test]
    fn a_name_with_a_colon_is_never_offered_the_file_form() {
        // Both routes are named alike here, and one has a file, but the file
        // form ends at the name's own colon and cannot select it.
        let mut graph = ArchitectureGraph::new();
        let route = graph
            .node_for(
                NodeKind::Route,
                "GET /a:b",
                Some(SourceLocation::new("r.ts", 1).expect("location")),
            )
            .expect("node");
        let function = graph
            .node_for(
                NodeKind::Function,
                "GET /a:b",
                Some(SourceLocation::new("r.ts", 2).expect("location")),
            )
            .expect("node");
        let offered = qualifiers(&graph, &[route, function]);
        assert_eq!(offered.by_file, None);
        let example = offered.by_kind.expect("a kind example");
        assert_eq!(resolve_symbol(&graph, &example), Ok(route));
    }

    /// `main.py` with a function `create`, a method `create`, two handlers of
    /// one name and a table, and another file with a method (#301).
    fn declarations_of_one_name() -> (ArchitectureGraph, impl Fn(&str) -> NodeId) {
        let mut graph = ArchitectureGraph::new();
        let mut ids = HashMap::new();
        for (kind, name, file) in [
            (NodeKind::Function, "create", "main.py"),
            (NodeKind::Function, "AuditRepo.create", "main.py"),
            (NodeKind::Function, "AuditRepo.delete", "main.py"),
            (NodeKind::Function, "OrderRepo.list", "main.py"),
            (NodeKind::Function, "AuditRepo.list", "main.py"),
            (NodeKind::Function, "handler", "main.py"),
            (NodeKind::Function, "handler#2", "main.py"),
            (NodeKind::Class, "AuditRepo", "main.py"),
            (NodeKind::Function, "Feed.publish", "feed.py"),
            (NodeKind::Function, "publish", "feed/feed.py"),
            (NodeKind::File, "web/orders.ts", "web/orders.ts"),
        ] {
            let at = SourceLocation::new(file, 1).expect("location");
            let id = graph.node_for(kind, name, Some(at)).expect("node");
            ids.insert(name.to_owned(), id);
        }
        let table = graph.node_for(NodeKind::Table, "public.orders", None);
        ids.insert("public.orders".to_owned(), table.expect("node"));
        (graph, move |name: &str| ids[name])
    }

    #[test]
    fn a_method_is_found_by_its_own_name_and_with_its_class() {
        let (graph, id) = declarations_of_one_name();
        for (query, found) in [
            ("delete", "AuditRepo.delete"),
            ("AuditRepo.delete", "AuditRepo.delete"),
            ("AuditRepo.create", "AuditRepo.create"),
            ("AuditRepo", "AuditRepo"),
            // With its file, a name that is whole is that declaration's.
            ("main.py:create", "create"),
            ("main.py:AuditRepo.create", "AuditRepo.create"),
            ("handler#2", "handler#2"),
            ("handler#1", "handler"),
            ("main.py:handler#1", "handler"),
            ("public.orders", "public.orders"),
        ] {
            assert_eq!(resolve_symbol(&graph, query), Ok(id(found)), "{query}");
        }
        for query in [
            "create",
            "list",
            "main.py:list",
            "handler",
            "main.py:handler",
            "function:create",
            // The method and the function are in two files called so.
            "feed.py:publish",
        ] {
            let found = resolve_symbol(&graph, query);
            let two =
                matches!(&found, Err(SymbolError::Ambiguous { matches }) if matches.len() == 2);
            // `feed.py` is the whole path of one of the files (#305).
            let complete = query == "feed.py:publish" && found == Ok(id("Feed.publish"));
            assert!(two || complete, "{query}: {found:?}");
        }
        // The end of any other name is not a name.
        for query in ["orders", "ts", "Repo.create", "OrderRepo.create"] {
            assert!(
                matches!(
                    resolve_symbol(&graph, query),
                    Err(SymbolError::NotFound { .. })
                ),
                "{query}"
            );
        }
    }

    #[test]
    fn a_file_two_paths_end_with_does_not_choose_between_a_method_and_a_function() {
        let mut graph = ArchitectureGraph::new();
        for (name, file) in [("create", "a/main.py"), ("Repo.create", "b/main.py")] {
            let at = SourceLocation::new(file, 1).expect("location");
            graph
                .node_for(NodeKind::Function, name, Some(at))
                .expect("node");
        }
        assert!(matches!(
            resolve_symbol(&graph, "main.py:create"),
            Err(SymbolError::Ambiguous { matches }) if matches.len() == 2
        ));
    }

    #[test]
    fn what_is_offered_for_an_ambiguous_name_works() {
        let (graph, id) = declarations_of_one_name();
        let offered = |names: [&str; 2]| qualifiers(&graph, &names.map(&id));
        assert_eq!(
            offered(["create", "AuditRepo.create"]),
            Qualifiers {
                by_name: Some("AuditRepo.create".to_owned()),
                by_file: Some("main.py:create".to_owned()),
                by_kind: None,
            }
        );
        // The file is that of both, and neither name is whole without a class.
        assert_eq!(
            offered(["OrderRepo.list", "AuditRepo.list"]),
            Qualifiers {
                by_name: Some("OrderRepo.list".to_owned()),
                by_file: None,
                by_kind: None,
            }
        );
        // The second is seen to have a number; that the first has one is not.
        assert_eq!(
            offered(["handler", "handler#2"]).by_name.as_deref(),
            Some("handler#1")
        );
    }

    /// Two files that declare the same names: the advice for what it advised
    /// before must not be that again.
    #[test]
    fn what_is_offered_leads_to_a_symbol_when_files_repeat_the_full_names() {
        let graph_of = |names: &[&str]| {
            let mut graph = ArchitectureGraph::new();
            for file in ["v1/api.py", "v2/api.py"] {
                for name in names {
                    let at = SourceLocation::new(file, 1).expect("location");
                    let node = graph.node_for(NodeKind::Function, *name, Some(at));
                    node.expect("node");
                }
            }
            graph
        };
        let two_classes = graph_of(&["UserRepo.create", "ItemRepo.create"]);
        let if_and_else = graph_of(&["load", "load#2"]);
        let one_class_twice = graph_of(&["A.get", "A#2.get"]);
        for (graph, query, offered) in [
            (&two_classes, "create", "v1/api.py:UserRepo.create"),
            (
                &two_classes,
                "v2/api.py:create",
                "v2/api.py:UserRepo.create",
            ),
            (&two_classes, "UserRepo.create", "v1/api.py:create"),
            (&if_and_else, "load", "v1/api.py:load#1"),
            (&if_and_else, "v2/api.py:load", "v2/api.py:load#1"),
            (&one_class_twice, "get", "v1/api.py:A#1.get"),
        ] {
            let Err(SymbolError::Ambiguous { matches }) = resolve_symbol(graph, query) else {
                panic!("{query} is ambiguous");
            };
            let by_file = qualifiers(graph, &matches).by_file.expect("a query");
            if query != "UserRepo.create" {
                assert_eq!(by_file, offered, "{query}");
            }
            let found = resolve_symbol(graph, &by_file).expect("one symbol");
            assert!(matches.contains(&found), "{query}: {by_file}");
        }
    }

    #[test]
    fn every_declaration_of_a_shared_name_has_a_query_of_its_own() {
        let (graph, id) = declarations_of_one_name();
        let selectors = Selectors::of(&graph);
        for node in graph.nodes() {
            let query = selectors.query(node).expect("a query");
            assert_eq!(resolve_symbol(&graph, &query), Ok(node.id()), "{query}");
        }
        let query = |name: &str| selectors.query(graph.node(id(name)).expect("node"));
        assert_eq!(
            query("AuditRepo.delete").as_deref(),
            Some("AuditRepo.delete")
        );
        assert_eq!(query("create").as_deref(), Some("main.py:create"));
        assert_eq!(query("handler").as_deref(), Some("handler#1"));
        assert_eq!(query("handler#2").as_deref(), Some("handler#2"));
    }

    #[test]
    fn a_method_whose_case_is_wrong_is_a_near_miss() {
        let (graph, id) = declarations_of_one_name();
        assert_eq!(near_misses(&graph, "Delete"), [id("AuditRepo.delete")]);
    }

    /// Every query a list offers must select the node it stands beside, or
    /// the list sends its reader to an error.
    #[test]
    fn a_selector_is_the_shortest_query_that_resolves_to_its_node() {
        let mut graph = ArchitectureGraph::new();
        let mut add = |kind, name: &str, file: Option<&str>| {
            let location = file.map(|file| SourceLocation::new(file, 1).expect("location"));
            graph.node_for(kind, name, location).expect("node")
        };
        let expected = [
            (
                add(NodeKind::Function, "load", Some("web.ts")),
                Some("load"),
            ),
            (
                add(NodeKind::Class, "User", Some("a/models.py")),
                Some("a/models.py:User"),
            ),
            (
                add(NodeKind::Class, "User", Some("b/models.py")),
                Some("b/models.py:User"),
            ),
            (
                add(NodeKind::Class, "Customer", Some("a/models.py")),
                Some("a/models.py:Customer"),
            ),
            (
                add(NodeKind::Table, "Customer", None),
                Some("table:Customer"),
            ),
            // A colon in the name: alone it reads as a file qualifier.
            (
                add(NodeKind::Route, "GET /users/:id", Some("r.ts")),
                Some("route:GET /users/:id"),
            ),
            // `models.py` is also the end of `shop/models.py`.
            (
                add(NodeKind::Class, "Order", Some("models.py")),
                Some("models.py:Order"),
            ),
            (
                add(NodeKind::Class, "Order", Some("shop/models.py")),
                Some("shop/models.py:Order"),
            ),
            // Two routes no file can qualify, alike in kind and name.
            (add(NodeKind::Route, "GET /a:b", Some("a.ts")), None),
            (add(NodeKind::Route, "GET /a:b", Some("b.ts")), None),
        ];

        let selectors = Selectors::of(&graph);
        for (id, query) in expected {
            let node = graph.node(id).expect("node");
            assert_eq!(selectors.query(node).as_deref(), query, "{}", node.name());
            if let Some(query) = query {
                assert_eq!(resolve_symbol(&graph, query), Ok(id), "{query}");
            }
        }
    }

    #[test]
    fn a_complete_path_selects_its_file_over_one_it_is_the_end_of() {
        let mut graph = ArchitectureGraph::new();
        let mut add = |file: &str| {
            graph
                .node_for(
                    NodeKind::Class,
                    "Order",
                    Some(SourceLocation::new(file, 1).expect("location")),
                )
                .expect("node")
        };
        let (root, shop, _) = (
            add("models.py"),
            add("shop/models.py"),
            add("crm/shop/x.py"),
        );
        for query in ["models.py:Order", "./models.py:Order", ".\\models.py:Order"] {
            assert_eq!(resolve_symbol(&graph, query), Ok(root), "{query}");
        }
        assert_eq!(resolve_symbol(&graph, "shop/models.py:Order"), Ok(shop));
        // With no file of that path, an ending two files share stays refused.
        let mut nested = ArchitectureGraph::new();
        for file in ["a/models.py", "b/models.py"] {
            nested
                .node_for(
                    NodeKind::Class,
                    "Order",
                    Some(SourceLocation::new(file, 1).expect("location")),
                )
                .expect("node");
        }
        assert!(matches!(
            resolve_symbol(&nested, "models.py:Order"),
            Err(SymbolError::Ambiguous { matches }) if matches.len() == 2
        ));
    }

    #[test]
    fn a_file_named_like_a_kind_does_not_win_over_the_kind() {
        let (mut graph, _, _) = table_and_class_of_one_name();
        graph
            .node_for(
                NodeKind::Function,
                "Customer",
                Some(SourceLocation::new("table", 1).expect("location")),
            )
            .expect("node");
        assert!(matches!(
            resolve_symbol(&graph, "table:Customer"),
            Err(SymbolError::Ambiguous { matches }) if matches.len() == 2
        ));
    }

    #[test]
    fn a_kind_written_in_another_case_is_recognised_as_a_mistake() {
        assert_eq!(miscased_kind("Table:Customer"), Some("table"));
        assert_eq!(miscased_kind("ENV-VAR:HOME"), Some("env-var"));
        assert_eq!(miscased_kind("table:Customer"), None);
        assert_eq!(miscased_kind("models.py:Customer"), None);
        assert_eq!(miscased_kind("Customer"), None);
    }
}
