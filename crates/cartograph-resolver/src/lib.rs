//! Cross-language resolution.
//!
//! The subsystem the product exists for. It turns the parser's per-file
//! observations into evidenced edges across the stack: a client call to the
//! handler that serves it (`HttpCall`), a component to the client function that
//! issues its request (`Call`), a handler to the model it uses (`OrmAccess`),
//! a Python function to the helper through which it reaches one (`Call`), and
//! a model to its table (`Queries`).
//!
//! # The pipeline
//!
//! ```text
//! TypeScript ─► HTTP call observations ─► symbolic URL values ─┐
//!                                                              ├─► canonical route ─► match ─► HttpCall
//! Python ────► route declarations ─► served path ──────────────┘
//! Python ────► model classes ─► table names ─► model uses ─► OrmAccess, Queries
//! TypeScript ─► component ─► hook ─► client function ─► Call
//! Python ────► view ─► helper ─► function using a model ─► Call
//! ```
//!
//! - [`canonical`] and [`normalize`] — one observation in, one canonical form
//!   out. A per-observation transformation that relates nothing to anything.
//! - [`symbolic`], [`evaluator`] and [`dynamic`] — a client URL evaluated into
//!   a [`SymbolicValue`], with constants propagated through module scope and
//!   across files. Whatever cannot be determined stays unknown.
//! - [`routers`] — the path a route is actually served on, composed from router
//!   prefixes and `include_router` mountings.
//! - [`matching`] and [`edge`] — the first semantic join. A client observation
//!   is compared against indexed backend routes, classified, and only then,
//!   only if accepted, turned into an `HttpCall` edge carrying confidence,
//!   provenance and evidence.
//! - [`dispatch`] — what decides between routes that all fit a request, beside
//!   their paths: what only tests declare.
//! - [`front_end`] — a request that a Next.js route file answers, taken back
//!   from the Python route it was matched to.
//! - [`imports`] — a name at a use site resolved through its own import
//!   statement to the declaration it refers to, following re-exports for a
//!   bounded number of hops.
//! - [`client_trace`] — the client wrapper kept on the path. An `HttpCall` edge
//!   is sourced at the function that issues the request, and the components and
//!   hooks above it reach that function through `Call` edges resolved by import,
//!   for a bounded number of hops.
//! - [`orm`] — `SQLAlchemy` and Django model classes to their tables, and
//!   handlers to the models they use.
//! - [`python_calls`] — a Python function's call to a module-level helper,
//!   resolved through the file's bindings, kept where the helper reaches an
//!   ORM access within a bounded number of hops. The functions that `FastAPI`
//!   calls before an endpoint, `Depends(…)`, are followed there too.
//! - [`access_cache`] and [`dependencies`] — the per-file cache for ORM access
//!   resolution, keyed on what each resolution actually read.
//!
//! Every edge this crate creates carries one of three provenances: route
//! matching for `HttpCall`, static import resolution for `Call`, and ORM
//! resolution for `OrmAccess` and `Queries`.
//!
//! # What keeps the join honest
//!
//! Static segments compare exactly. A server's declared parameter accepts a
//! client's concrete value, but a client's *unknown* value against a server
//! literal is possible-not-verified and can never be exact. An undeclared
//! method is never read as GET. **Ambiguity produces no edge** — several
//! plausible routes is an unanswered question, and answering it arbitrarily
//! would poison every confidence number downstream. A client whose leading
//! prefix is still unknown after evaluation is refused outright rather than
//! aligned by guesswork.
//!
//! Confidence values are the specification's **uncalibrated priors**, chosen
//! by evidence class ([`priors`]). M08 measured them against independently
//! labelled edges and did not replace them: where they could be measured they
//! understate accuracy, and none may be read as a probability. See
//! `docs/writeup/technical-writeup.md`.
//!
//! # What normalisation will not do
//!
//! - **Infer parameters from values.** `/orders/123` keeps `123` as a static
//!   segment. Only route syntax declares a parameter.
//! - **Evaluate templates.** Evaluation happens before normalisation, in
//!   [`dynamic`]. A segment evaluation could not determine stays unknown — so
//!   `` `${BASE}/orders` `` with an undetermined `BASE` keeps an unknown leading
//!   segment rather than a resolved prefix.
//! - **Interpret regular expressions.** A Django `re_path` pattern is
//!   [`NormalizationStatus::Unsupported`] with its raw form retained. "Cannot
//!   safely normalise" is a usable fact; "probably this route" is not.
//! - **Default a missing method.** [`Methods::Unknown`] is a state, not a gap
//!   to fill with `GET`.
//! - **Collapse trailing slashes.** `/orders` and `/orders/` stay distinct.
//!
//! # What this crate does not do
//!
//! - **Resolve JavaScript backend routes.** Routes come from Python
//!   declarations. The parser recognises an Express- or Hono-style registration
//!   only so that it is not mistaken for a client request; it is never a route.
//!   Of a Next.js route file only its place is known, and what it requests in
//!   turn is not followed.
//! - **Confirm a match against an `OpenAPI` specification.** The domain model
//!   reserves a provenance and a prior for that; nothing here produces either.
//! - **Follow an ORM access through methods.** Only an access that names the
//!   model is resolved: `Model(...)`, `Model.objects.…`, `Model.query.…`, and
//!   the calls of `SQLAlchemy` and Django that are given it, `select(Model)`,
//!   `session.query(Model)`, `get_object_or_404(Model)`. A handler reaches one
//!   in a helper only through a call to a module-level function, or through a
//!   dependency of `FastAPI` ([`python_calls`]): a call of a method on a service
//!   or repository object is not followed, and raw SQL is not linked to models.
//! - **Compose every prefix.** An `include_router` or `register_blueprint`
//!   whose child is not followed to its declaration, or a prefix applied by a
//!   project-local helper, does not compose.
//! - **Resolve symbols through a language server.** Resolution is syntactic and
//!   import-based. Route matching joins observations rather than symbols, so no
//!   milestone has yet needed LSP-backed resolution.
//!
//! No language model participates in any of it, ever: see RULE 007 and
//! `docs/adr/ADR-0007-no-llm-graph-construction.md`.

pub mod access_cache;
pub mod axios;
pub mod canonical;
pub mod client_trace;
pub mod clients;
mod declared_at;
mod declared_first;
pub mod dependencies;
pub mod dispatch;
pub mod dynamic;
pub mod edge;
pub mod evaluator;
mod flask_tables;
pub mod front_end;
mod generic_views;
pub mod handlers;
pub mod imports;
pub mod matching;
mod model_base;
mod model_queries;
mod next_config;
pub mod normalize;
pub mod orm;
pub mod packages;
mod pattern;
mod plain_names;
pub mod python_calls;
pub mod routers;
pub mod symbolic;
mod unread;
pub mod url_values;
pub mod urlconf;

mod receivers;
pub mod senders;
mod shared_table;
mod sqlmodel;
mod view_methods;
mod wrappers;

pub use access_cache::{
    AccessCache, AccessCacheError, AccessCacheStats, GlobalFingerprints, RecomputeHook,
};
pub use axios::AxiosBases;
pub use canonical::{
    CanonicalPath, CanonicalRoute, Methods, NormalizationNote, NormalizationStatus,
    ObservationKind, RouteProvenance, Segment,
};
pub use client_trace::{ClientFunction, add_client_call_edges, client_functions};
pub use clients::ClientBases;
pub use declared_at::show_declarations;
pub use dependencies::{
    AliasSetFingerprint, PathSetFingerprint, PerFileDependencyIdentity, ResolutionContext,
};
pub use dispatch::{
    Allowed, Choice, Dispatch, Place, Step, Unread, UnreadPrefix, Written, test_only_files,
};
pub use dynamic::{
    ExportedConstants, ResolvedUrl, collect_exported_constants, read_route_path, resolve_url,
    scope_for_file, scope_for_file_in, with_resolved_url,
};
pub use edge::{add_edge_for_match, add_edge_for_match_with};
pub use evaluator::{Scope, evaluate_expression, evaluate_string_fact};
pub use front_end::FrontEndRoutes;
pub use handlers::{HandlerDeclaration, HandlerIndex};
pub use imports::{AmbiguousName, ModuleIndex, PythonModule, Resolution};
pub use matching::{
    Candidate, MatchReason, MatchResult, MatchStatus, MethodCompatibility, PathCompatibility,
    RouteIndex, UnsupportedReason, match_client, priors,
};
pub use normalize::{normalize_client_call, normalize_method, normalize_route_declaration};
pub use orm::{
    AccessKind, AccessOwner, InheritedQueryset, ModelSetFingerprint, OrmAccessSite, OrmAnalysis,
    OrmFlavor, OrmModel, PerFileAccessAnalysis, TableName, add_orm_edges, canonical_model_set,
    discover_accesses, discover_accesses_tracked, discover_models,
};
pub use packages::{Followed, ProjectConfig};
pub use python_calls::{Dependencies, add_python_call_edges};
pub use routers::{PrefixResolution, RouterIndex, with_composed_prefix, with_known_end};
pub use senders::Senders;
pub use symbolic::SymbolicValue;
pub use url_values::UrlValueIndex;
pub use urlconf::UrlConfIndex;
pub use wrappers::Wrappers;
