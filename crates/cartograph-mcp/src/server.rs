//! The MCP surface: four tools over one authorized repository.
//!
//! # Why the trait is implemented by hand
//!
//! `rmcp` offers a macro router. This implements [`ServerHandler`] directly
//! instead, because the tool list *is* the security surface: there is no
//! `authorize`, no `set_repository`, no `switch_repository`, and a reader
//! should be able to confirm that by reading one function rather than by
//! trusting what a macro expanded to.
//!
//! # Every tool goes through the same guard
//!
//! A tool takes a `tree` argument, and that argument is a *claim*, not an
//! authorization. It is handed to [`crate::Session`], which passes it to
//! `cartograph_pipeline::authorization` — below the transport — and a tree the
//! launcher did not grant is refused before the analyser opens anything.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use rmcp::ErrorData as McpError;
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerInfo, Tool,
};
use rmcp::service::{RequestContext, RoleServer};

use crate::{QueryError, Session, quoted};

/// The MCP server. Holds the session and nothing else.
#[derive(Debug)]
pub struct CartographServer {
    session: Arc<Session>,
}

impl CartographServer {
    /// Wraps an already-authorized session.
    ///
    /// There is no other constructor, and no method that mutates the session:
    /// the authorization this server serves was decided before it existed.
    #[must_use]
    pub fn new(session: Session) -> Self {
        Self {
            session: Arc::new(session),
        }
    }
}

/// Builds a JSON Schema object for a tool's parameters. It is also what
/// [`dispatch`] checks a request's arguments against.
fn schema(properties: &serde_json::Value, required: &[&str]) -> Arc<JsonObject> {
    let value = serde_json::json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    });
    Arc::new(
        value
            .as_object()
            .cloned()
            .unwrap_or_else(serde_json::Map::new),
    )
}

fn tool(name: &'static str, description: &'static str, input_schema: Arc<JsonObject>) -> Tool {
    // `Tool` is `#[non_exhaustive]`; its constructor is the supported way to
    // build one, and it keeps compiling when the SDK adds a field.
    Tool::new(
        Cow::Borrowed(name),
        Cow::Borrowed(description),
        input_schema,
    )
}

/// What a tree argument may be, for this session: the client was never told
/// the granted paths, so the schema has to say what it can pass (#306).
/// `alone` is what to say when one tree was granted.
fn tree_description(session: &Session, alone: &str) -> String {
    if session.tree_count() == 1 {
        return alone.to_owned();
    }
    format!(
        "One of the repository trees this session was granted at launch, by name: {}. Any other \
         is refused before any analysis runs.",
        quoted(&session.tree_names(), "or"),
    )
}

fn string_arg(description: &str) -> serde_json::Value {
    serde_json::json!({ "type": "string", "description": description })
}

/// Refuses an argument the tool does not have.
///
/// Read past, it would change nothing and say nothing: `exclude_tests` on
/// `blast` got an answer that still counted the tests (#343).
fn known_arguments(
    session: &Session,
    name: &str,
    request: &CallToolRequestParams,
) -> Result<(), QueryError> {
    const NAMED: usize = 5;
    let offered = tools(session);
    let Some(tool) = offered.iter().find(|tool| tool.name == name) else {
        return Ok(()); // `dispatch` refuses the tool itself
    };
    let taken = tool.input_schema.get("properties");
    let taken = taken.and_then(serde_json::Value::as_object);
    let is_taken = |argument: &str| taken.is_some_and(|taken| taken.contains_key(argument));
    let mut unknown: Vec<String> = request
        .arguments
        .iter()
        .flat_map(JsonObject::keys)
        .filter(|argument| !is_taken(argument))
        .cloned()
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let more = match unknown.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" (and {more} more)"),
    };
    unknown.truncate(NAMED);
    let mut taken: Vec<String> = taken
        .into_iter()
        .flat_map(|taken| taken.keys().cloned())
        .collect();
    taken.sort_unstable();
    Err(QueryError::Invalid(format!(
        "`{name}` takes no argument {}{more}; it takes {}. Nothing was analysed.",
        quoted(&unknown, "or"),
        quoted(&taken, "and"),
    )))
}

/// Reads a required string argument.
fn required_str(request: &CallToolRequestParams, name: &str) -> Result<String, QueryError> {
    request
        .arguments
        .as_ref()
        .and_then(|args| args.get(name))
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| QueryError::Invalid(format!("`{name}` is required and must be a string")))
}

/// Reads the tree a question is about. It may be left out when one tree was
/// granted. `null` or a number is a mistake, not a tree left out.
fn tree_arg(session: &Session, request: &CallToolRequestParams) -> Result<PathBuf, QueryError> {
    if request
        .arguments
        .as_ref()
        .is_some_and(|args| args.contains_key("tree"))
    {
        named_tree(session, request, "tree")
    } else {
        session.resolve(None)
    }
}

/// Reads an argument that has to name a tree: `diff` over a tree left out would
/// compare the granted tree with itself and report that nothing changed.
fn named_tree(
    session: &Session,
    request: &CallToolRequestParams,
    name: &str,
) -> Result<PathBuf, QueryError> {
    let named = required_str(request, name).map_err(|_| session.tree_required(name))?;
    session.resolve(Some(&named))
}

/// Reads an optional integer argument between 0 and `max`.
///
/// `None` only when the argument was not given. A value of any other kind, a
/// string, a float, a negative number or `null`, is refused rather than read as
/// absent: the default would answer a question the caller did not ask.
fn optional_integer(
    request: &CallToolRequestParams,
    name: &str,
    max: usize,
) -> Result<Option<usize>, QueryError> {
    request
        .arguments
        .as_ref()
        .and_then(|args| args.get(name))
        .map(|value| {
            value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .filter(|value| *value <= max)
                .ok_or_else(|| crate::not_an_integer_up_to(name, max))
        })
        .transpose()
}

/// Serialises an answer, or reports that it could not be.
fn json_result<T: serde::Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    match serde_json::to_string_pretty(value) {
        Ok(text) => Ok(CallToolResult::success(vec![ContentBlock::text(text)])),
        // Nothing here can name the repository: the message is about the
        // serialiser, not about what was asked for.
        Err(error) => Err(McpError::internal_error(
            format!("the answer could not be serialised: {error}"),
            None,
        )),
    }
}

/// Turns a query failure into a tool error.
///
/// A refusal is an ordinary tool error rather than a protocol error: the
/// request was well formed and the server declined it. The message carries no
/// path, no parent directory and no identity — [`crate::QueryError::message`]
/// is built from fixed strings and already-redacted pipeline messages, and
/// [`Session::explain`] adds the names of the granted trees to a refusal.
fn failed(session: &Session, error: &QueryError) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(session.explain(error))])
}

/// What the server tells a client about itself.
#[must_use]
pub fn instructions(session: &Session) -> String {
    format!(
        "Cartograph answers questions about the architecture of ONE repository, \
         authorized when this server was launched. {} Every relationship it reports was \
         derived by static analysis and carries evidence, provenance and a confidence \
         that is an uncalibrated prior rather than a probability. A tree this session \
         was not granted is refused. An answer with a `warning` comes from a tree that \
         could not be read in full: what it does not show may still exist. `parsing` \
         lists the files and directories concerned. A file it lists with a syntax \
         error was read only in part, so relationships in it may be missing even \
         without a `warning`. `notes` say what an answer cannot show although \
         everything was read: files in a language that is not supported, a tree \
         with no backend routes, an empty list that proves nothing, or a list that was cut \
         short.",
        session.tree_advice()
    )
}

impl ServerHandler for CartographServer {
    fn get_info(&self) -> ServerInfo {
        // Built through the SDK's constructors: `InitializeResult` and
        // `Implementation` are `#[non_exhaustive]`, so a struct literal would
        // stop compiling the first time the protocol gains a field.
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cartograph", env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions(&self.session))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools(&self.session)))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let session = Arc::clone(&self.session);
        let name = request.name.to_string();

        // The analyser is synchronous and can run for minutes on a large
        // repository, so it goes to a blocking thread rather than stalling the
        // runtime that is also reading the protocol stream.
        let answer = tokio::task::spawn_blocking(move || dispatch(&session, &name, &request))
            .await
            .map_err(|error| {
                McpError::internal_error(format!("the analysis task failed: {error}"), None)
            })?;

        match answer {
            Ok(result) => Ok(result.into()),
            Err(error) => Ok(failed(&self.session, &error).into()),
        }
    }
}

/// The whole tool surface, in one place.
///
/// Note what is absent: nothing here authorizes, sets, switches or adds a
/// repository. The session's authorization arrived in argv before this
/// server existed and cannot be changed by anything a client sends.
///
/// Each tool says which trees *this* session has, so it is built for it.
#[must_use]
pub fn tools(session: &Session) -> Vec<Tool> {
    // One granted tree needs no naming, so the argument is optional then.
    let tree = tree_description(
        session,
        "Leave this out: this session was granted one repository tree, and the question is about \
         it. Any other is refused before any analysis runs.",
    );
    let compared = tree_description(
        session,
        "This session was granted one repository tree, so there is nothing to compare: `diff` \
         needs a second, granted at launch.",
    );
    let require = |others: &[&'static str]| -> Vec<&'static str> {
        let tree = (session.tree_count() != 1).then_some("tree");
        tree.into_iter().chain(others.iter().copied()).collect()
    };
    vec![
        tool(
            "map",
            "What is this system? A compact, deterministic overview of the authorized \
                     repository: its languages, the kinds of artefact it contains, how they \
                     relate, its parts, where languages meet, and its best-connected artefacts. \
                     A `warning` says that part of the tree could not be read and is missing; \
                     `parsing` names what.",
            schema(
                &serde_json::json!({ "tree": string_arg(&tree) }),
                &require(&[]),
            ),
        ),
        tool(
            "trace",
            "Follow one symbol's relationships outward, hop by hop, reporting the \
                     evidence for each. Qualify an ambiguous name as `file:name`, or as \
                     `kind:name` (`table:Customer`) for an artefact with no file. A `warning` \
                     says that part of the tree could not be read, so relationships may be \
                     missing; `parsing` names what.",
            schema(
                &serde_json::json!({
                    "tree": string_arg(&tree),
                    "symbol": string_arg(
                        "The symbol to trace: a name, `Class.method`, `file:name` or `kind:name`.",
                    ),
                    "max_depth": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": cartograph_graph::trace::MAX_DEPTH_LIMIT,
                        "description": "How deep to walk, an integer. Defaults to 10 when \
                            absent, at most 500. At most 1000 paths are reported; `truncated` says when more exist.",
                    },
                }),
                &require(&["symbol"]),
            ),
        ),
        tool(
            "blast",
            "What breaks if this changes? Reverse reachability from one symbol, with \
                     each dependent's weakest-link confidence and distance. A `warning` says \
                     that part of the tree could not be read, so dependents may be missing \
                     and an empty list is not evidence that there are none; `parsing` names what. \
                     `refused` lists requests that were seen but not proved to reach it, and may.",
            schema(
                &serde_json::json!({
                    "tree": string_arg(&tree),
                    "symbol": string_arg(
                        "The symbol that would change: a name, `Class.method`, `file:name` or \
                         `kind:name`.",
                    ),
                }),
                &require(&["symbol"]),
            ),
        ),
        tool(
            "diff",
            "What did a change do to the architecture? Compares two trees of the SAME \
                     authorized repository. Both must have been granted at launch, which takes \
                     two; a pair naming an ungranted tree is refused before either is \
                     analysed. Counts every relationship that was added, removed or changed, \
                     and lists up to 25 of each with both ends and the evidence. A `warning` \
                     says that part of a tree could not be read, so the answer may not reflect \
                     the code; `parsing.before` and `parsing.after` name what.",
            schema(
                &serde_json::json!({
                    "before": string_arg(&compared),
                    "after": string_arg(&compared),
                }),
                &["before", "after"],
            ),
        ),
    ]
}

/// Routes one tool call. Separated from the trait so it can be tested without
/// a transport or a runtime.
///
/// # Errors
///
/// Whatever the query could not do, including a refusal.
pub fn dispatch(
    session: &Session,
    name: &str,
    request: &CallToolRequestParams,
) -> Result<CallToolResult, QueryError> {
    known_arguments(session, name, request)?;
    match name {
        "map" => {
            let tree = tree_arg(session, request)?;
            json_result(&session.map(&tree)?)
                .map_err(|error| QueryError::Invalid(error.to_string()))
        }
        "trace" => {
            let tree = tree_arg(session, request)?;
            let symbol = required_str(request, "symbol")?;
            let max_depth = optional_integer(
                request,
                "max_depth",
                cartograph_graph::trace::MAX_DEPTH_LIMIT,
            )?
            .unwrap_or(cartograph_graph::trace::DEFAULT_MAX_DEPTH);
            json_result(&session.trace(&tree, &symbol, max_depth)?)
                .map_err(|error| QueryError::Invalid(error.to_string()))
        }
        "blast" => {
            let tree = tree_arg(session, request)?;
            let symbol = required_str(request, "symbol")?;
            json_result(&session.blast(&tree, &symbol)?)
                .map_err(|error| QueryError::Invalid(error.to_string()))
        }
        "diff" => {
            let before = named_tree(session, request, "before")?;
            let after = named_tree(session, request, "after")?;
            json_result(&session.diff(&before, &after)?)
                .map_err(|error| QueryError::Invalid(error.to_string()))
        }
        // Named without echoing anything the caller supplied beyond the tool
        // name itself, which the protocol already carries.
        other => Err(QueryError::Invalid(format!(
            "`{other}` is not a tool this server offers; it offers map, trace, blast and diff"
        ))),
    }
}
