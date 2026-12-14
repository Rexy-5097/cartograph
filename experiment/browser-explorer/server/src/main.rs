//! `cartograph-serve`: Cartograph's analysis in a browser tab.
//!
//! **Experimental (M18; proposed ADR-0024, not accepted).** One repository,
//! chosen on the command line, is analysed by the same code the desktop uses
//! (`cartograph_desktop::session::analyze_report_as` →
//! `cartograph_pipeline::pipeline::run`). The result is served to a browser on
//! the loopback interface only.
//!
//! # What this server is allowed to do
//!
//! - **Loopback only.** It binds `127.0.0.1`; nothing on another machine can
//!   connect.
//! - **One repository.** The path is fixed at start. No request names a path
//!   to analyse, so the API cannot be pointed at another folder.
//! - **A per-launch token.** Every `/api` request must carry the token printed
//!   in the URL fragment (`#token=…`). A fragment is never sent to a server and
//!   never appears in a `Referer`, so the token reaches only the page.
//! - **No cross-origin use.** The token travels in a custom header, which a
//!   cross-origin page cannot send without a CORS preflight this server never
//!   approves. A `Host` header other than this listener's is refused, which
//!   defeats DNS rebinding, and an `Origin` other than this listener's is
//!   refused.
//! - **Only cited files.** Source previews go through
//!   `cartograph_desktop::source::excerpt`, which refuses any file the
//!   analysis does not cite.
//! - **No absolute paths out.** Payloads carry the repository's display name
//!   and repository-relative paths only.
//! - **No network egress.** ASK is not exposed; nothing here calls out.
//!
//! It adds no analysis: every graph, decision, trace, blast radius and piece
//! of evidence comes from `cartograph-desktop`, which takes it from the core.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use cartograph_core::{EdgeId, EdgeKind, NodeId};
use cartograph_desktop::error::{DesktopError, DesktopErrorKind};
use cartograph_desktop::evidence::{AnalysisId, AnalysisSession};
use cartograph_desktop::overview::{
    self, AggregateKey, CutRequest, Endpoint, InitialCutParams, OverviewLimits, TestFilter,
};
use cartograph_desktop::repository::{ValidatedRepository, validate};
use cartograph_desktop::{blast, inspect, session, source, trace};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1024;

/// The longest request target (path and query, raw bytes) the three overview
/// routes accept (**experimental**, R-6; R6-D10). It sits inside the
/// unchanged 16 KiB head and applies to no other route. The value is the
/// desktop crate's, which `limits.maxRequestTarget` advertises.
const MAX_REQUEST_TARGET: usize = overview::MAX_REQUEST_TARGET;

/// At most this many expensive overview operations run at once, process-wide
/// (**experimental**, R-6; R6-D11).
const MAX_ACTIVE_HEAVY: usize = 2;
/// At most this many requests wait for a slot, first in, first out
/// (**experimental**, R-6; R6-D13). Beyond it: `503 busy`, at once.
const MAX_QUEUED_HEAVY: usize = 8;
/// The longest a queued request waits, from entering the queue
/// (**experimental**, R-6; R6-D14). Then: `503 busy`.
const MAX_HEAVY_WAIT: Duration = Duration::from_secs(2);

fn main() {
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("cartograph-serve: {message}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    // Canonicalised so a relative path such as `.` is shown by its folder name.
    let path = args
        .repository
        .canonicalize()
        .unwrap_or(args.repository.clone());
    let repository = match validate(&path) {
        Ok(repository) => repository,
        Err(error) => {
            eprintln!("cartograph-serve: {}", error.message);
            std::process::exit(1);
        }
    };
    let listener = match TcpListener::bind(("127.0.0.1", args.port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!(
                "cartograph-serve: cannot listen on 127.0.0.1:{}: {error}",
                args.port
            );
            std::process::exit(1);
        }
    };
    let port = listener.local_addr().map_or(args.port, |a| a.port());
    let shared = Arc::new(Shared {
        name: repository.display_name().to_owned(),
        repository,
        token: token(),
        port,
        assets: args.assets,
        state: Mutex::new(State::default()),
        limits: OverviewLimits::DEFAULT,
        admission: Admission::new(MAX_ACTIVE_HEAVY, MAX_QUEUED_HEAVY, MAX_HEAVY_WAIT),
    });

    start_analysis(&shared);

    let url = format!("http://127.0.0.1:{port}/#token={}", shared.token);
    println!(
        "Cartograph browser explorer (experimental) for {}",
        shared.name
    );
    println!("Open: {url}");
    println!("Listening on 127.0.0.1:{port} only. Press Ctrl+C to stop.");
    if args.open {
        open_browser(&url);
    }

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || {
            let _ = handle(stream, &shared);
        });
    }
}

const USAGE: &str = "usage: cartograph-serve [--open] [--port N] [--assets DIR] [REPOSITORY]

  REPOSITORY  the folder to analyse (default: the current directory)
  --open      open the explorer in the default browser
  --port N    listen on 127.0.0.1:N (default: a free port)
  --assets    the built web interface (default: desktop/dist-browser)";

struct Args {
    repository: PathBuf,
    open: bool,
    port: u16,
    assets: PathBuf,
}

impl Args {
    fn parse(mut raw: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut args = Self {
            repository: PathBuf::from("."),
            open: false,
            port: 0,
            assets: PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../desktop/dist-browser"
            )),
        };
        while let Some(arg) = raw.next() {
            match arg.as_str() {
                "--open" => args.open = true,
                "--port" => {
                    let value = raw.next().ok_or("--port needs a number")?;
                    args.port = value.parse().map_err(|_| "--port needs a number")?;
                }
                "--assets" => {
                    args.assets = PathBuf::from(raw.next().ok_or("--assets needs a folder")?);
                }
                "-h" | "--help" => return Err("help".into()),
                other if other.starts_with('-') => return Err(format!("unknown option {other}")),
                other => args.repository = PathBuf::from(other),
            }
        }
        Ok(args)
    }
}

/// Everything a request handler may read.
struct Shared {
    repository: ValidatedRepository,
    name: String,
    token: String,
    port: u16,
    assets: PathBuf,
    state: Mutex<State>,
    /// The overview limits (**experimental**, R-6). Always
    /// [`OverviewLimits::DEFAULT`] when serving; tests pass small ones.
    limits: OverviewLimits,
    /// The one admission controller every expensive overview operation
    /// passes through (**experimental**, R-6; R6-D11, D13–D16).
    admission: Admission,
}

/// The analysis on screen, and the one being computed.
#[derive(Default)]
struct State {
    /// The last id handed out. Ids are issued under the lock, before the
    /// analysis runs, so two analyses can never share one.
    issued: Option<AnalysisId>,
    /// The analysis currently running, if any.
    running: Option<AnalysisId>,
    /// The newest completed analysis.
    current: Option<Arc<Current>>,
    /// Why the newest analysis failed, when it did. A failure never replaces a
    /// good graph.
    failure: Option<(AnalysisId, DesktopError)>,
}

/// A completed analysis, serialised once.
struct Current {
    id: AnalysisId,
    payload: String,
    report: String,
    session: AnalysisSession,
    /// The overview tree for the default N and K, once built, or its typed
    /// refusal (**experimental**, R-6). Never a `busy` answer, which is not a
    /// fact about the analysis.
    overview_tree: OnceLock<Result<String, DesktopError>>,
}

/// Analyses with the report and the overview index. The payload and report
/// are byte-identical to `analyze_report_as`'s: the index is built beside
/// them, from the same analysis.
fn analyse(repository: &ValidatedRepository, id: AnalysisId) -> Result<Current, DesktopError> {
    let options = session::AnalysisOptions {
        report: true,
        overview: true,
    };
    let (payload, report, session) = session::analyze_with(repository, id, options)?;
    let report = report.ok_or_else(|| DesktopError::internal("the report was not composed"))?;
    Ok(Current {
        id,
        payload: serde_json::to_string(&payload).unwrap_or_default(),
        report: serde_json::to_string(&report).unwrap_or_default(),
        session,
        overview_tree: OnceLock::new(),
    })
}

/// Starts an analysis unless one is already running; returns its id.
fn start_analysis(shared: &Arc<Shared>) -> AnalysisId {
    let id = {
        let Ok(mut state) = shared.state.lock() else {
            return AnalysisId::first();
        };
        if let Some(running) = state.running {
            return running;
        }
        let id = state.issued.map_or(AnalysisId::first(), AnalysisId::next);
        state.issued = Some(id);
        state.running = Some(id);
        id
    };
    let worker = Arc::clone(shared);
    std::thread::spawn(move || {
        // A panic inside the analysis must not leave the server reporting
        // "running" for ever: it becomes a failed analysis instead.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            analyse(&worker.repository, id)
        }))
        .unwrap_or_else(|_| {
            Err(DesktopError::internal(
                "the analysis stopped unexpectedly; see the server's console",
            ))
        });
        let mut state = match worker.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                worker.state.clear_poison();
                poisoned.into_inner()
            }
        };
        state.running = None;
        match result {
            Ok(current) => {
                state.current = Some(Arc::new(current));
                state.failure = None;
            }
            Err(error) => state.failure = Some((id, error)),
        }
    });
    id
}

struct Request {
    method: String,
    path: String,
    /// The raw query, before any decoding. The existing routes parse it with
    /// [`parse_query`], as they always have; the overview routes check the
    /// target's length first, then parse it strictly ([`strict_query`]).
    raw_query: String,
    /// The raw request target's length in bytes: path and query, undecoded.
    target_bytes: usize,
    headers: HashMap<String, String>,
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    /// `Retry-After`, in seconds: set only on `503 busy`.
    retry_after: Option<u32>,
}

impl Response {
    fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body: body.into(),
            retry_after: None,
        }
    }

    fn error(status: u16, kind: &str, message: &str) -> Self {
        let body = serde_json::json!({ "kind": kind, "message": message });
        Self::json(status, body.to_string())
    }

    fn desktop(error: &DesktopError) -> Self {
        Self::json(
            desktop_status(error.kind),
            serde_json::to_string(error).unwrap_or_default(),
        )
    }
}

/// The HTTP status of every desktop error kind, on every route.
///
/// R-6 adds the overview kinds (R6-D5) and maps `Internal` to 500 (R6-D6),
/// which changes the status of a defect on the existing routes too: it was
/// 400 by the default arm. Nothing else about an existing route changes.
const fn desktop_status(kind: DesktopErrorKind) -> u16 {
    match kind {
        DesktopErrorKind::StaleSelection
        | DesktopErrorKind::NoAnalysis
        | DesktopErrorKind::NoOverview
        | DesktopErrorKind::RepositoryTooWide
        | DesktopErrorKind::RepositoryTooDense
        | DesktopErrorKind::OverviewTooLarge => 409,
        DesktopErrorKind::UnknownEdge
        | DesktopErrorKind::UnknownNode
        | DesktopErrorKind::UnknownGroup
        | DesktopErrorKind::NotFound => 404,
        DesktopErrorKind::Internal => 500,
        _ => 400,
    }
}

fn handle(mut stream: TcpStream, shared: &Arc<Shared>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let response = match read_request(&mut stream) {
        Ok(request) => route(&request, shared),
        Err(message) => Response::error(400, "bad-request", message),
    };
    write_response(&mut stream, &response)
}

fn read_request(stream: &mut TcpStream) -> Result<Request, &'static str> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 1024];
    let head_end = loop {
        let read = stream.read(&mut chunk).map_err(|_| "unreadable request")?;
        if read == 0 {
            return Err("incomplete request");
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at;
        }
        if buffer.len() > MAX_HEAD {
            return Err("request head too large");
        }
    };
    let head = std::str::from_utf8(&buffer[..head_end]).map_err(|_| "request head is not UTF-8")?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or("empty request")?;
    let mut parts = request_line.split(' ');
    let method = parts.next().ok_or("no method")?.to_owned();
    let target = parts.next().ok_or("no target")?;
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            // Two Host (or length) headers leave the request ambiguous; a
            // browser never sends that, so it is refused rather than guessed.
            if headers.contains_key(&name) && matches!(name.as_str(), "host" | "content-length") {
                return Err("duplicate header");
            }
            headers.insert(name, value.trim().to_owned());
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err("transfer encodings are not accepted");
    }
    // A body is never used. It is read and discarded (up to a small limit),
    // because closing a socket with unread data resets the connection, which
    // can destroy the response before the client reads it.
    let length: usize = match headers.get("content-length") {
        None => 0,
        // Digits only: `usize::from_str` would also take a leading `+`.
        Some(value) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
            value.parse().map_err(|_| "invalid content length")?
        }
        Some(_) => return Err("invalid content length"),
    };
    if length > MAX_BODY {
        return Err("request body too large");
    }
    let mut have = buffer.len() - (head_end + 4);
    while have < length {
        let read = stream
            .read(&mut chunk)
            .map_err(|_| "unreadable request body")?;
        if read == 0 {
            return Err("incomplete request body");
        }
        have += read;
    }
    request(method, target, headers)
}

/// A request from its method, raw target and headers. Only the path is
/// decoded here; the query stays raw until its route reads it.
fn request(
    method: String,
    target: &str,
    headers: HashMap<String, String>,
) -> Result<Request, &'static str> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Ok(Request {
        method,
        path: percent_decode(path).ok_or("malformed path")?,
        raw_query: query.to_owned(),
        target_bytes: target.len(),
        headers,
    })
}

fn route(request: &Request, shared: &Arc<Shared>) -> Response {
    // DNS rebinding: a page on another name that resolves to 127.0.0.1 sends
    // its own Host. Only this listener's own names are served.
    let host = request.headers.get("host").map_or("", String::as_str);
    let own = [
        format!("127.0.0.1:{}", shared.port),
        format!("localhost:{}", shared.port),
    ];
    if !own.iter().any(|h| h == host) {
        return Response::error(
            421,
            "wrong-host",
            "This server answers only on its own address.",
        );
    }

    if let Some(api) = request.path.strip_prefix("/api/") {
        if let Some(origin) = request.headers.get("origin") {
            let allowed = [
                format!("http://127.0.0.1:{}", shared.port),
                format!("http://localhost:{}", shared.port),
            ];
            if !allowed.iter().any(|o| o == origin) {
                return Response::error(403, "cross-origin", "Cross-origin requests are refused.");
            }
        }
        let presented = request
            .headers
            .get("x-cartograph-session")
            .map_or("", String::as_str);
        if !same(presented.as_bytes(), shared.token.as_bytes()) {
            return Response::error(
                401,
                "no-session",
                "This request carries no valid session token.",
            );
        }
        return match (request.method.as_str(), api) {
            ("GET", "overview" | "overview/cut" | "overview/members") => {
                overview_route(api, request, shared)
            }
            _ => api_route(
                &request.method,
                api,
                &parse_query(&request.raw_query),
                shared,
            ),
        };
    }

    if request.method != "GET" {
        return Response::error(405, "method", "Only GET is served here.");
    }
    static_file(&shared.assets, &request.path)
}

fn api_route(
    method: &str,
    api: &str,
    query: &HashMap<String, String>,
    shared: &Arc<Shared>,
) -> Response {
    match (method, api) {
        ("GET", "status") => status(shared),
        ("POST", "analyze") => {
            let id = start_analysis(shared);
            Response::json(202, serde_json::json!({ "started": id }).to_string())
        }
        ("GET", "analysis") => with_current(shared, |c| Response::json(200, c.payload.clone())),
        ("GET", "report") => with_current(shared, |c| Response::json(200, c.report.clone())),
        ("GET", "evidence") => with_current(shared, |c| {
            match (analysis_param(query), number(query, "edge")) {
                (Some(analysis), Some(edge)) => {
                    match c.session.evidence(analysis, EdgeId::from_raw(edge)) {
                        Ok(record) => Response::json(200, to_json(&record)),
                        Err(error) => Response::desktop(&error),
                    }
                }
                _ => Response::error(400, "bad-request", "analysis and edge are required."),
            }
        }),
        ("GET", "blast") => with_current(shared, |c| {
            match (analysis_param(query), number(query, "node")) {
                (Some(analysis), Some(node)) => {
                    match blast::radius(&c.session, analysis, NodeId::from_raw(node)) {
                        Ok(found) => Response::json(200, to_json(&found)),
                        Err(error) => Response::desktop(&error),
                    }
                }
                _ => Response::error(400, "bad-request", "analysis and node are required."),
            }
        }),
        ("GET", "node") => with_current(shared, |c| {
            match (analysis_param(query), number(query, "node")) {
                (Some(analysis), Some(node)) => {
                    match inspect::node(&c.session, analysis, NodeId::from_raw(node)) {
                        Ok(found) => Response::json(200, to_json(&found)),
                        Err(error) => Response::desktop(&error),
                    }
                }
                _ => Response::error(400, "bad-request", "analysis and node are required."),
            }
        }),
        ("GET", "trace") => with_current(shared, |c| {
            match (analysis_param(query), number(query, "node")) {
                (Some(analysis), Some(node)) => {
                    match trace::walk(&c.session, analysis, NodeId::from_raw(node)) {
                        Ok(found) => Response::json(200, to_json(&found)),
                        Err(error) => Response::desktop(&error),
                    }
                }
                _ => Response::error(400, "bad-request", "analysis and node are required."),
            }
        }),
        ("GET", "source") => with_current(shared, |c| {
            let (Some(analysis), Some(file)) = (analysis_param(query), query.get("file")) else {
                return Response::error(400, "bad-request", "analysis and file are required.");
            };
            let line = number(query, "line").and_then(|l| u32::try_from(l).ok());
            match source::excerpt(&shared.repository, &c.session, analysis, file, line) {
                Ok(found) => Response::json(200, to_json(&found)),
                Err(error) => Response::desktop(&error),
            }
        }),
        (
            _,
            "status" | "analyze" | "analysis" | "report" | "evidence" | "blast" | "node" | "trace"
            | "source" | "overview" | "overview/cut" | "overview/members",
        ) => Response::error(405, "method", "That method is not allowed here."),
        _ => Response::error(404, "not-found", "No such endpoint."),
    }
}

// ---------------------------------------------------------------------------
// The Architecture Overview routes (**experimental**, ADR-0025 proposed, R-6).
//
// Each route is: the security checks (in `route`), the raw-target check, the
// strict parameter parser, the cheap checks (`prepare_*`, in
// `cartograph-desktop`), admission, the expensive work (`run`) and its
// serialisation, and only then, with the permit released, the socket write.
// Every overview rule lives in `cartograph-desktop`; this file only parses,
// schedules and maps statuses.

/// The three routes, after the security checks and the method.
fn overview_route(api: &str, request: &Request, shared: &Arc<Shared>) -> Response {
    // Check 0b: the raw target, before any parameter is parsed or decoded.
    if request.target_bytes > MAX_REQUEST_TARGET {
        let expanded = if api == "overview/cut" {
            raw_expanded(&request.raw_query)
        } else {
            None
        };
        return selection_too_long(request.target_bytes, expanded);
    }
    let names: &[&str] = match api {
        "overview" => &["analysis", "budget", "childThreshold"],
        "overview/cut" => &["analysis", "expanded", "expandAll", "tests"],
        _ => &["analysis", "kind", "from", "to", "tests", "offset", "limit"],
    };
    // Check 1: the shape. Nothing below runs on a malformed request.
    let query = match strict_query(&request.raw_query, names) {
        Ok(query) => query,
        Err(message) => return Response::error(400, "bad-request", &message),
    };
    let routed = match api {
        "overview" => tree_params(&query, &shared.limits)
            .map(|(analysis, params)| tree_route(analysis, params, shared)),
        "overview/cut" => cut_params(&query)
            .map(|(analysis, cut, tests)| cut_route(analysis, &cut, tests, shared)),
        _ => members_params(&query).map(|params| members_route(&params, shared)),
    };
    routed.unwrap_or_else(|message| Response::error(400, "bad-request", &message))
}

/// `GET /api/overview`: the tree. A default-N/K tree, or its typed refusal,
/// is built once per analysis and then served from `Current`, without
/// admission. Every other tree is built under admission each time.
fn tree_route(analysis: AnalysisId, params: InitialCutParams, shared: &Arc<Shared>) -> Response {
    with_current(shared, |c| {
        let default = params == InitialCutParams::default();
        if default
            && analysis == c.id
            && let Some(cached) = c.overview_tree.get()
        {
            return tree_response(cached);
        }
        // Stale, no overview, too wide, and the O(1) lower bound: no slot.
        let prepared = match c.session.prepare_tree(analysis, params, &shared.limits) {
            Ok(prepared) => prepared,
            Err(error) if default && final_tree_refusal(&error) => {
                return tree_response(c.overview_tree.get_or_init(|| Err(error)));
            }
            Err(error) => return Response::desktop(&error),
        };
        admitted(shared, || {
            // Another request may have built it while this one waited.
            if default && let Some(cached) = c.overview_tree.get() {
                return tree_response(cached);
            }
            // The layout, the limited count and the exact write.
            let result = prepared.run();
            let cacheable = match &result {
                Ok(_) => true,
                Err(error) => final_tree_refusal(error),
            };
            if default && cacheable {
                tree_response(c.overview_tree.get_or_init(|| result))
            } else {
                tree_response(&result)
            }
        })
    })
}

/// A tree refusal that is a fact about the analysis, so it may be cached.
const fn final_tree_refusal(error: &DesktopError) -> bool {
    matches!(
        error.kind,
        DesktopErrorKind::NoOverview
            | DesktopErrorKind::RepositoryTooWide
            | DesktopErrorKind::OverviewTooLarge
    )
}

fn tree_response(result: &Result<String, DesktopError>) -> Response {
    match result {
        Ok(tree) => Response::json(200, tree.clone()),
        Err(error) => Response::desktop(error),
    }
}

/// `GET /api/overview/cut`. Validation, the element limits and a recorded
/// start-set refusal cost no slot; the aggregation, the relationship guard,
/// R-4's mapping and the serialisation run under one.
fn cut_route(
    analysis: AnalysisId,
    cut: &CutRequest,
    tests: TestFilter,
    shared: &Arc<Shared>,
) -> Response {
    with_current(shared, |c| {
        let prepare = || c.session.prepare_cut(analysis, cut, tests, &shared.limits);
        match prepare() {
            Ok(prepared) => admitted(shared, || {
                // A start set that waited may have been recorded as too dense
                // by the request ahead of it: ask again (O(groups), nothing
                // aggregated), so a dense start set is aggregated once.
                let prepared = if prepared.is_start_set() {
                    match prepare() {
                        Ok(again) => again,
                        Err(error) => return Response::desktop(&error),
                    }
                } else {
                    prepared
                };
                match prepared.run() {
                    Ok(result) => Response::json(200, to_json(&result)),
                    Err(error) => Response::desktop(&error),
                }
            }),
            Err(error) => Response::desktop(&error),
        }
    })
}

/// A members request's parameters, shape-checked.
struct MembersParams {
    analysis: AnalysisId,
    kind: EdgeKind,
    from: RawEndpoint,
    to: RawEndpoint,
    tests: TestFilter,
    offset: usize,
    limit: usize,
}

/// `g<GroupIndex>` or `n<NodeId>`, before it is looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawEndpoint {
    Group(usize),
    Node(u64),
}

/// `GET /api/overview/members`. The endpoints are resolved without a slot;
/// the scan, sort, page checks and rows run under one (R6-D16), in R-4's
/// order, because a one-row page costs as much as a full one.
fn members_route(params: &MembersParams, shared: &Arc<Shared>) -> Response {
    with_current(shared, |c| {
        let key = AggregateKey {
            kind: params.kind,
            from: resolve(c, params.from),
            to: resolve(c, params.to),
        };
        match c.session.prepare_members(
            params.analysis,
            &key,
            params.tests,
            params.offset,
            params.limit,
        ) {
            Ok(prepared) => admitted(shared, || match prepared.run() {
                Ok(page) => Response::json(200, to_json(&page)),
                Err(error) => Response::desktop(&error),
            }),
            Err(error) => Response::desktop(&error),
        }
    })
}

/// A `g<i>` becomes the group's id, and an `n<id>` the node's. An index the
/// tree does not hold becomes the empty id, which no group has (ids start
/// with `/` or `<`), so `prepare_members` refuses it as `unknownGroup` in
/// R-4's own order: after a stale analysis and a missing overview, and the
/// `from` end before the `to` end.
fn resolve(current: &Current, raw: RawEndpoint) -> Endpoint {
    match raw {
        RawEndpoint::Group(index) => Endpoint::Group {
            id: current
                .session
                .overview()
                .and_then(|tree| tree.groups.get(index))
                .map_or_else(String::new, |group| group.id.clone()),
        },
        RawEndpoint::Node(id) => Endpoint::Symbol {
            id: NodeId::from_raw(id),
        },
    }
}

/// Runs an expensive operation under the shared admission controller, and
/// returns its finished response with the permit already released: the
/// socket write happens outside admission.
fn admitted(shared: &Shared, job: impl FnOnce() -> Response) -> Response {
    match shared.admission.enter() {
        Ok(permit) => {
            let response = job();
            drop(permit);
            response
        }
        Err(busy) => busy.response(),
    }
}

// ---------------------------------------------------------------------------
// Strict parameters for the overview routes. The existing routes keep
// `parse_query`, which takes the last of a repeated parameter and ignores
// unknown ones.

/// Parses a raw query strictly: every pair is `name=value`, each name is one
/// of `names` and appears once, and each part percent-decodes as the
/// existing decoder does.
fn strict_query(raw: &str, names: &[&str]) -> Result<HashMap<String, String>, String> {
    let mut query = HashMap::new();
    if raw.is_empty() {
        return Ok(query);
    }
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err("Every parameter must be written as name=value.".to_owned());
        };
        let (Some(key), Some(value)) = (percent_decode(key), percent_decode(value)) else {
            return Err("A parameter is not correctly percent-encoded.".to_owned());
        };
        if !names.contains(&key.as_str()) {
            return Err(format!(
                "An unknown parameter was sent. This route accepts: {}.",
                names.join(", ")
            ));
        }
        if query.contains_key(&key) {
            return Err(format!("The parameter {key} is repeated."));
        }
        query.insert(key, value);
    }
    Ok(query)
}

/// A non-negative whole number written in ASCII digits only: no sign, no
/// space, no empty value.
fn whole<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn required<'q>(query: &'q HashMap<String, String>, name: &str) -> Result<&'q str, String> {
    query
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("{name} is required."))
}

fn analysis_of(query: &HashMap<String, String>) -> Result<AnalysisId, String> {
    let message = || "analysis must be a whole number.".to_owned();
    let id: u64 = whole(required(query, "analysis")?).ok_or_else(message)?;
    serde_json::from_value(serde_json::Value::from(id)).map_err(|_| message())
}

fn tests_of(query: &HashMap<String, String>) -> Result<TestFilter, String> {
    match required(query, "tests")? {
        "include" => Ok(TestFilter::Include),
        "exclude" => Ok(TestFilter::Exclude),
        _ => Err("tests must be include or exclude.".to_owned()),
    }
}

/// `analysis`, then the optional `budget` (1 to the element cap, 13.1 §3.3)
/// and `childThreshold` (at least 1).
fn tree_params(
    query: &HashMap<String, String>,
    limits: &OverviewLimits,
) -> Result<(AnalysisId, InitialCutParams), String> {
    let analysis = analysis_of(query)?;
    let default = InitialCutParams::default();
    let budget = match query.get("budget") {
        None => default.budget,
        Some(value) => whole(value)
            .filter(|n| (1..=limits.max_cut_elements).contains(n))
            .ok_or_else(|| {
                format!(
                    "budget must be a whole number from 1 to {}.",
                    limits.max_cut_elements
                )
            })?,
    };
    let child_threshold = match query.get("childThreshold") {
        None => default.child_threshold,
        Some(value) => whole(value)
            .filter(|&k: &usize| k >= 1)
            .ok_or("childThreshold must be a whole number of at least 1.")?,
    };
    Ok((
        analysis,
        InitialCutParams {
            budget,
            child_threshold,
        },
    ))
}

/// `analysis`, exactly one of `expanded` and `expandAll=true`, and `tests`.
fn cut_params(
    query: &HashMap<String, String>,
) -> Result<(AnalysisId, CutRequest, TestFilter), String> {
    let analysis = analysis_of(query)?;
    let cut = match (query.get("expanded"), query.get("expandAll")) {
        (Some(_), Some(_)) => {
            return Err("Send exactly one of expanded and expandAll, not both.".to_owned());
        }
        (None, None) => return Err("Send exactly one of expanded and expandAll.".to_owned()),
        (None, Some(value)) if value == "true" => CutRequest::ExpandAll,
        (None, Some(_)) => return Err("expandAll accepts only the value true.".to_owned()),
        (Some(list), None) => CutRequest::Expanded(canonical_start_set(expanded_list(list)?)),
    };
    Ok((analysis, cut, tests_of(query)?))
}

/// `i,j,k`: group indices, each a whole number. Empty is the start set.
fn expanded_list(text: &str) -> Result<Vec<usize>, String> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    text.split(',')
        .map(|token| {
            whole(token).ok_or_else(|| {
                "expanded must list group indices as whole numbers, separated by commas.".to_owned()
            })
        })
        .collect()
}

/// The start set has one request form at this boundary. `expanded=`,
/// `expanded=0` and `expanded=0,0` all name it (13.1 §3.3: the repository is
/// implicit), so all three are sent to the session as `[]` and get
/// byte-identical responses. R-4's session API, which echoes the list it was
/// given, is unchanged; only this HTTP boundary normalises. A list with any
/// other index, a malformed list, and `expandAll` are never rewritten.
fn canonical_start_set(list: Vec<usize>) -> Vec<usize> {
    if list.iter().all(|&g| g == 0) {
        Vec::new()
    } else {
        list
    }
}

fn members_params(query: &HashMap<String, String>) -> Result<MembersParams, String> {
    let analysis = analysis_of(query)?;
    let kind = serde_json::from_value(serde_json::Value::String(
        required(query, "kind")?.to_owned(),
    ))
    .map_err(|_| "kind must be a relationship kind, such as http-call.".to_owned())?;
    let endpoint = |name: &str| -> Result<RawEndpoint, String> {
        let text = required(query, name)?;
        let message = || format!("{name} must be g<group index> or n<node id>.");
        if let Some(index) = text.strip_prefix('g') {
            whole(index).map(RawEndpoint::Group).ok_or_else(message)
        } else if let Some(id) = text.strip_prefix('n') {
            whole(id).map(RawEndpoint::Node).ok_or_else(message)
        } else {
            Err(message())
        }
    };
    let from = endpoint("from")?;
    let to = endpoint("to")?;
    let tests = tests_of(query)?;
    let offset = whole(required(query, "offset")?)
        .ok_or_else(|| "offset must be a whole number.".to_owned())?;
    let limit = whole(required(query, "limit")?)
        .ok_or_else(|| "limit must be a whole number.".to_owned())?;
    Ok(MembersParams {
        analysis,
        kind,
        from,
        to,
        tests,
        offset,
        limit,
    })
}

// ---------------------------------------------------------------------------
// The request-target limit (R6-D10).

/// `selection-too-long`'s structured field.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TargetLimit {
    target_bytes: usize,
    max_target_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    expanded_groups: Option<usize>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SelectionTooLong {
    kind: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'static str>,
    target_limit: TargetLimit,
}

/// The raw `expanded` value of a cut target, when it can be read safely
/// without decoding: present once, and only digits and commas, with no empty
/// token. Returns the group count and the value's length.
fn raw_expanded(raw_query: &str) -> Option<(usize, usize)> {
    let mut values = raw_query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("expanded="));
    let value = values.next()?;
    if values.next().is_some() || !value.bytes().all(|b| b.is_ascii_digit() || b == b',') {
        return None;
    }
    if value.is_empty() {
        return Some((0, 0));
    }
    let groups = value
        .split(',')
        .try_fold(0_usize, |n, token| (!token.is_empty()).then_some(n + 1))?;
    Some((groups, value.len()))
}

/// `400 selection-too-long`. Never trims or substitutes the selection; it
/// says how many groups fit, so the person can collapse some.
fn selection_too_long(target_bytes: usize, expanded: Option<(usize, usize)>) -> Response {
    let max = MAX_REQUEST_TARGET;
    let (message, hint, expanded_groups) = match expanded {
        Some((groups, value_bytes)) if groups > 0 => {
            // Everything but the list is fixed; each listed group costs its
            // digits and a comma, so this many groups of this size fit.
            let fixed = target_bytes - value_bytes;
            let fit = (max + 1).saturating_sub(fixed) * groups / (value_bytes + 1);
            (
                format!(
                    "This selection lists {} expanded groups ({} bytes). One request can carry \
                     {} bytes: about {} groups of this size.",
                    grouped(groups),
                    grouped(target_bytes),
                    grouped(max),
                    grouped(fit)
                ),
                Some("Collapse some groups and try again."),
                Some(groups),
            )
        }
        other => (
            format!(
                "This request is {} bytes long. One overview request can carry at most {} bytes.",
                grouped(target_bytes),
                grouped(max)
            ),
            None,
            other.map(|(groups, _)| groups),
        ),
    };
    let body = SelectionTooLong {
        kind: "selection-too-long",
        message,
        hint,
        target_limit: TargetLimit {
            target_bytes,
            max_target_bytes: max,
            expanded_groups,
        },
    };
    Response::json(400, to_json(&body))
}

/// `1234567` as `1,234,567`, for messages.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---------------------------------------------------------------------------
// Admission (R6-D11, D13, D14, D15, D16).

/// One process-wide, bounded admission controller for expensive overview
/// operations: at most `max_active` run, at most `max_queued` wait first in,
/// first out, and none waits longer than `max_wait`. Otherwise the request is
/// refused with `503 busy` at once.
///
/// It is a synchronous call made by the connection thread that already
/// exists: it creates no thread and no worker. Standard library only.
struct Admission {
    max_active: usize,
    max_queued: usize,
    max_wait: Duration,
    slots: Mutex<Slots>,
    /// Woken whenever a slot frees or the queue changes.
    wake: Condvar,
}

#[derive(Default)]
struct Slots {
    active: usize,
    /// Waiting tickets, first in, first out.
    queue: VecDeque<u64>,
    next: u64,
    /// The most that ever ran, and ever waited, at once: observability for
    /// the tests that pin the bounds.
    #[cfg(test)]
    most_active: usize,
    #[cfg(test)]
    most_queued: usize,
}

/// Why a request was not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    /// Every slot and every queue place was taken.
    QueueFull,
    /// The request waited `max_wait` without reaching a slot.
    WaitExpired,
}

/// A running slot. Released on drop, on every path: success, error and
/// panic (unwinding drops it).
#[must_use]
struct Permit<'a> {
    admission: &'a Admission,
}

impl Admission {
    const fn new(max_active: usize, max_queued: usize, max_wait: Duration) -> Self {
        Self {
            max_active,
            max_queued,
            max_wait,
            slots: Mutex::new(Slots {
                active: 0,
                queue: VecDeque::new(),
                next: 0,
                #[cfg(test)]
                most_active: 0,
                #[cfg(test)]
                most_queued: 0,
            }),
            wake: Condvar::new(),
        }
    }

    /// The state. Nothing panics while holding the lock, but a poisoned lock
    /// is still recovered rather than turning every later request into a
    /// failure.
    fn slots(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a slot, waiting in line if every slot is busy and the queue has
    /// room. The lock is never held while work runs.
    fn enter(&self) -> Result<Permit<'_>, Busy> {
        let mut slots = self.slots();
        if slots.active < self.max_active && slots.queue.is_empty() {
            slots.active += 1;
            #[cfg(test)]
            {
                slots.most_active = slots.most_active.max(slots.active);
            }
            return Ok(Permit { admission: self });
        }
        if slots.queue.len() >= self.max_queued {
            return Err(Busy::QueueFull);
        }
        let ticket = slots.next;
        slots.next = slots.next.wrapping_add(1);
        slots.queue.push_back(ticket);
        #[cfg(test)]
        {
            slots.most_queued = slots.most_queued.max(slots.queue.len());
        }
        // A monotonic deadline, measured from entering the queue.
        let deadline = Instant::now() + self.max_wait;
        loop {
            if slots.queue.front() == Some(&ticket) && slots.active < self.max_active {
                slots.queue.pop_front();
                slots.active += 1;
                #[cfg(test)]
                {
                    slots.most_active = slots.most_active.max(slots.active);
                }
                drop(slots);
                // If two slots freed at once, the next in line can run too.
                self.wake.notify_all();
                return Ok(Permit { admission: self });
            }
            let now = Instant::now();
            if now >= deadline {
                slots.queue.retain(|&t| t != ticket);
                drop(slots);
                // The request behind this one may now be first in line.
                self.wake.notify_all();
                return Err(Busy::WaitExpired);
            }
            slots = self
                .wake
                .wait_timeout(slots, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut slots = self.admission.slots();
        slots.active -= 1;
        drop(slots);
        self.admission.wake.notify_all();
    }
}

#[derive(serde::Serialize)]
struct BusyBody {
    kind: &'static str,
    message: &'static str,
    reason: &'static str,
}

impl Busy {
    /// `503 busy` with `Retry-After: 1`. Never cached: it says nothing about
    /// the request, which may succeed when sent again.
    fn response(self) -> Response {
        let body = BusyBody {
            kind: "busy",
            message: "Cartograph is busy with other overview requests. Try again in a moment.",
            reason: match self {
                Self::QueueFull => "queue-full",
                Self::WaitExpired => "wait-expired",
            },
        };
        Response {
            retry_after: Some(1),
            ..Response::json(503, to_json(&body))
        }
    }
}

fn status(shared: &Arc<Shared>) -> Response {
    let Ok(state) = shared.state.lock() else {
        return Response::error(500, "internal", "The server state is unavailable.");
    };
    let phase = match (&state.running, &state.current, &state.failure) {
        (Some(_), _, _) => "running",
        (None, _, Some((failed, _))) if Some(*failed) == state.issued => "failed",
        (None, Some(_), _) => "ready",
        _ => "idle",
    };
    let body = serde_json::json!({
        "repository": shared.name,
        "phase": phase,
        "analysis": state.current.as_ref().map(|c| c.id),
        "running": state.running,
        "error": state.failure.as_ref().map(|(_, e)| e),
        "experimental": true,
    });
    Response::json(200, body.to_string())
}

/// Runs `f` against the newest completed analysis, without holding the lock
/// while it runs.
fn with_current(shared: &Arc<Shared>, f: impl FnOnce(&Current) -> Response) -> Response {
    let current = match shared.state.lock() {
        Ok(state) => state.current.clone(),
        Err(_) => return Response::error(500, "internal", "The server state is unavailable."),
    };
    match current {
        Some(current) => f(&current),
        None => Response::desktop(&DesktopError::new(
            DesktopErrorKind::NoAnalysis,
            "No analysis has finished yet.",
        )),
    }
}

fn analysis_param(query: &HashMap<String, String>) -> Option<AnalysisId> {
    serde_json::from_str(&number(query, "analysis")?.to_string()).ok()
}

fn number(query: &HashMap<String, String>, name: &str) -> Option<u64> {
    query.get(name)?.parse().ok()
}

fn to_json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// Serves a file from the built interface, and only from there.
fn static_file(assets: &Path, path: &str) -> Response {
    // The browser build's entry is `browser.html` (the desktop's `index.html`
    // is a different build); `/` serves whichever the folder holds.
    let relative = if path == "/" {
        if assets.join("index.html").is_file() {
            "index.html"
        } else {
            "browser.html"
        }
    } else {
        path.trim_start_matches('/')
    };
    if relative
        .split('/')
        .any(|part| part == ".." || part.is_empty())
        || relative.contains('\\')
    {
        return Response::error(404, "not-found", "No such file.");
    }
    let Ok(root) = assets.canonicalize() else {
        return Response::error(
            500,
            "no-assets",
            "The web interface has not been built: run `npm run build:browser` in desktop/.",
        );
    };
    let Ok(full) = root.join(relative).canonicalize() else {
        return Response::error(404, "not-found", "No such file.");
    };
    if !full.starts_with(&root) || !full.is_file() {
        return Response::error(404, "not-found", "No such file.");
    }
    let content_type = match full.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };
    match std::fs::read(&full) {
        Ok(body) => Response {
            status: 200,
            content_type,
            body,
            retry_after: None,
        },
        Err(_) => Response::error(404, "not-found", "No such file."),
    }
}

fn write_response(stream: &mut impl Write, response: &Response) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        421 => "Misdirected Request",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    // Only `503 busy` carries it; every other response's head is unchanged.
    let retry_after = response
        .retry_after
        .map_or_else(String::new, |s| format!("Retry-After: {s}\r\n"));
    let head = format!(
        "HTTP/1.1 {} {reason}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         X-Frame-Options: DENY\r\n\
         Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
         {retry_after}\
         \r\n",
        response.status,
        response.content_type,
        response.body.len(),
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            Some((percent_decode(key)?, percent_decode(value)?))
        })
        .collect()
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = text.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Compares in time independent of where the inputs first differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A per-launch token: 64 hex digits, but **about 128 bits of entropy**.
///
/// From the standard library's `RandomState`: one per-thread key seeded from
/// the operating system's random source, whose first half is incremented for
/// each new `RandomState`, so four hashes stretch one 128-bit secret rather
/// than drawing four. No crate is added for it. Mixed with the clock and the
/// process id so two launches differ even if a platform seeded poorly.
/// Proposed ADR-0024 asks for a direct OS random source before acceptance.
fn token() -> String {
    use std::fmt::Write as _;
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out = String::with_capacity(64);
    for i in 0_u64..4 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(i);
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        let _ = write!(out, "{:016x}", hasher.finish());
    }
    out
}

fn open_browser(url: &str) {
    let result = if cfg!(target_os = "windows") {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if result.is_err() {
        eprintln!("cartograph-serve: could not open a browser; open the URL above yourself.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_percent_decoded() {
        let q = parse_query("file=web%2Fapi.ts&line=2&x");
        assert_eq!(q.get("file").map(String::as_str), Some("web/api.ts"));
        assert_eq!(q.get("line").map(String::as_str), Some("2"));
        assert!(!q.contains_key("x"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%2"), None);
    }

    #[test]
    fn tokens_compare_only_when_identical() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"ab"));
    }

    #[test]
    fn two_tokens_differ_and_are_64_hex_digits() {
        let (a, b) = (token(), token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn a_static_path_cannot_leave_the_assets_folder() {
        let dir =
            std::env::temp_dir().join(format!("cartograph-serve-assets-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).expect("dir");
        std::fs::write(dir.join("index.html"), "<p>ok</p>").expect("index");
        assert_eq!(static_file(&dir, "/").status, 200);
        for path in ["/../Cargo.toml", "/assets/../../x", "/a//b", "/..\\x"] {
            assert_eq!(static_file(&dir, path).status, 404, "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------------
    // R-6: the overview routes, the strict parser, the target limit, the
    // status mapping, the writer and admission.

    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use cartograph_desktop::overview::{
        CutResult, MAX_CUT_ELEMENTS, MAX_CUT_RELATIONSHIPS, MAX_TREE_BYTES, START_SET_CEILING,
    };

    /// A repository written to disk and analysed for real.
    struct Repo {
        root: PathBuf,
    }

    impl Repo {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join("cartograph-r6-serve")
                .join(format!("{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let repo = Self { root };
            repo.write("pyproject.toml", "[project]\nname = 'r6'\n");
            repo
        }

        fn write(&self, rel: &str, contents: &str) {
            let path = self.root.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, contents).expect("write");
        }

        /// `svc{s}/app.py`: `endpoints` routes, `/api/s{s}/e{j}/`.
        fn service(&self, s: usize, endpoints: usize) {
            let mut text = String::from("from fastapi import APIRouter\n\nrouter = APIRouter()\n");
            for j in 0..endpoints {
                write!(
                    text,
                    "\n\n@router.get('/api/s{s}/e{j}/')\ndef s{s}_e{j}():\n    return {j}\n"
                )
                .expect("writes");
            }
            self.write(&format!("svc{s:03}/app.py"), &text);
        }

        /// A TypeScript file whose functions each fetch the listed endpoints.
        fn client(&self, rel: &str, functions: &[&[(usize, usize)]]) {
            let mut text = String::new();
            for (k, calls) in functions.iter().enumerate() {
                writeln!(text, "export function call{k}() {{").expect("writes");
                for (s, e) in *calls {
                    writeln!(text, "  fetch('/api/s{s}/e{e}/');").expect("writes");
                }
                text.push_str("  return 1;\n}\n");
            }
            self.write(rel, &text);
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Four services and five client folders (one of them test code): a
    /// start set with aggregates, hidden relationships and internal entries.
    fn standard(name: &str) -> Repo {
        let repo = Repo::new(name);
        for s in 0..4 {
            repo.service(s, 3);
        }
        repo.client(
            "web000/src/c.ts",
            &[&[(0, 0)], &[(1, 1)], &[(2, 0), (0, 1)]],
        );
        repo.client("web001/src/c.ts", &[&[(0, 1)], &[(3, 2)], &[(3, 0)]]);
        repo.client("web002/c.test.ts", &[&[(0, 0)], &[(2, 2)]]);
        repo.client("web003/src/a.ts", &[&[(1, 0)]]);
        repo.client("web003/src/b.ts", &[&[(1, 2), (2, 1)]]);
        repo.client("svc001/ui/client.ts", &[&[(1, 0)], &[(1, 1)]]);
        repo
    }

    /// A running server on a loopback port, over a freshly analysed repo.
    struct Server {
        shared: Arc<Shared>,
        port: u16,
        /// The temporary repository, removed when the server is dropped;
        /// `None` for a real dataset, which is only read.
        _repo: Option<Repo>,
    }

    fn limits(cut: usize, relationships: usize, tree: usize) -> OverviewLimits {
        OverviewLimits {
            max_cut_elements: cut,
            start_set_ceiling: START_SET_CEILING,
            max_cut_relationships: relationships,
            max_tree_bytes: tree,
            max_request_target: MAX_REQUEST_TARGET,
        }
    }

    fn serve(repo: Repo, limits: OverviewLimits, admission: Admission) -> Server {
        let root = repo.root.clone();
        serve_at(&root, Some(repo), limits, admission)
    }

    fn serve_at(
        root: &Path,
        repo: Option<Repo>,
        limits: OverviewLimits,
        admission: Admission,
    ) -> Server {
        let repository = validate(root).expect("validates");
        let current = analyse(&repository, AnalysisId::first()).expect("analyses");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("binds");
        let port = listener.local_addr().expect("address").port();
        let shared = Arc::new(Shared {
            repository,
            name: "r6".to_owned(),
            token: token(),
            port,
            assets: root.to_path_buf(),
            state: Mutex::new(State {
                issued: Some(AnalysisId::first()),
                current: Some(Arc::new(current)),
                ..State::default()
            }),
            limits,
            admission,
        });
        let serving = Arc::clone(&shared);
        // The test's own listener, as `main` runs it: one thread per
        // connection. Admission itself creates none (test 58).
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&serving);
                std::thread::spawn(move || {
                    let _ = handle(stream, &shared);
                });
            }
        });
        Server {
            shared,
            port,
            _repo: repo,
        }
    }

    fn standard_server(name: &str) -> Server {
        serve(
            standard(name),
            OverviewLimits::DEFAULT,
            Admission::new(MAX_ACTIVE_HEAVY, MAX_QUEUED_HEAVY, MAX_HEAVY_WAIT),
        )
    }

    /// One response, as the socket carried it.
    struct Reply {
        status: u16,
        head: String,
        body: String,
    }

    impl Reply {
        fn json(&self) -> serde_json::Value {
            serde_json::from_str(&self.body).expect("JSON body")
        }

        fn kind(&self) -> String {
            self.json()["kind"].as_str().unwrap_or_default().to_owned()
        }
    }

    impl Server {
        fn send(&self, raw: &str) -> Reply {
            let mut stream = TcpStream::connect(("127.0.0.1", self.port)).expect("connects");
            stream.write_all(raw.as_bytes()).expect("sends");
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).expect("reads");
            let text = String::from_utf8(bytes).expect("UTF-8");
            let (head, body) = text.split_once("\r\n\r\n").expect("a head");
            let status = head[9..12].parse().expect("a status");
            Reply {
                status,
                head: head.to_owned(),
                body: body.to_owned(),
            }
        }

        fn request(&self, method: &str, target: &str) -> Reply {
            self.send(&format!(
                "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Cartograph-Session: {}\r\n\r\n",
                self.port, self.shared.token
            ))
        }

        fn get(&self, target: &str) -> Reply {
            self.request("GET", target)
        }

        fn current(&self) -> Arc<Current> {
            self.shared
                .state
                .lock()
                .expect("state")
                .current
                .clone()
                .expect("an analysis")
        }

        fn hold(&self) -> Vec<Permit<'_>> {
            (0..self.shared.admission.max_active)
                .map(|_| self.shared.admission.enter().expect("a free slot"))
                .collect()
        }
    }

    /// A strict-query parse for the cut route.
    fn cut_query(raw: &str) -> Result<(AnalysisId, CutRequest, TestFilter), String> {
        strict_query(raw, &["analysis", "expanded", "expandAll", "tests"])
            .and_then(|q| cut_params(&q))
    }

    // -- The strict parser (§9.3) ------------------------------------------

    #[test]
    fn the_strict_parser_refuses_every_malformed_shape() {
        let cases = [
            (
                "analysis=1&expanded=&tests=include&tests=include",
                "repeated",
            ),
            ("analysis=1&expanded=&expanded=&tests=include", "repeated"),
            (
                "analysis=1&expand%65d=&expanded=&tests=include",
                "repeated, once decoded",
            ),
            ("analysis=1&expanded=&tests=include&x=1", "unknown"),
            (
                "analysis=1&expanded=&tests=include&budget=3",
                "another route's parameter",
            ),
            ("analysis=1&expanded=&tests=include&flag", "no value"),
            ("analysis=1&expanded=&tests=include&", "an empty pair"),
            ("expanded=&tests=include", "analysis missing"),
            ("analysis=1&expanded=", "tests missing"),
            ("analysis=1&tests=include", "neither form"),
            (
                "analysis=1&expanded=&expandAll=true&tests=include",
                "both forms",
            ),
            (
                "analysis=1&expanded=1&expandAll=true&tests=include",
                "both forms",
            ),
            (
                "analysis=1&expandAll=TRUE&tests=include",
                "expandAll not exactly true",
            ),
            (
                "analysis=1&expandAll=1&tests=include",
                "expandAll not exactly true",
            ),
            ("analysis=1&expandAll=&tests=include", "expandAll empty"),
            ("analysis=1&expanded=a&tests=include", "a non-integer token"),
            ("analysis=1&expanded=-1&tests=include", "a sign"),
            ("analysis=1&expanded=%2B1&tests=include", "a plus sign"),
            ("analysis=1&expanded=1,&tests=include", "an empty token"),
            ("analysis=1&expanded=,1&tests=include", "an empty token"),
            ("analysis=1&expanded=1,,2&tests=include", "an empty token"),
            ("analysis=1&expanded=1.0&tests=include", "a decimal"),
            ("analysis=1&expanded=+1&tests=include", "a space"),
            (
                "analysis=1&expanded=99999999999999999999999&tests=include",
                "an overflow",
            ),
            ("analysis=1&expanded=&tests=all", "an unknown filter"),
            ("analysis=1&expanded=&tests=Include", "a filter's case"),
            ("analysis=x&expanded=&tests=include", "a malformed analysis"),
            ("analysis=-1&expanded=&tests=include", "a signed analysis"),
            ("analysis=&expanded=&tests=include", "an empty analysis"),
            (
                "analysis=1&expanded=%zz&tests=include",
                "malformed percent-encoding",
            ),
        ];
        for (raw, why) in cases {
            assert!(cut_query(raw).is_err(), "{why}: {raw}");
        }
        // The accepted forms.
        let (_, cut, tests) = cut_query("analysis=1&expandAll=true&tests=exclude").expect("ok");
        assert_eq!((cut, tests), (CutRequest::ExpandAll, TestFilter::Exclude));
        let (_, cut, _) = cut_query("tests=include&expanded=3%2C1,2&analysis=1").expect("ok");
        assert_eq!(cut, CutRequest::Expanded(vec![3, 1, 2]));
        // The other routes' names and values.
        let tree = |raw: &str| {
            strict_query(raw, &["analysis", "budget", "childThreshold"])
                .and_then(|q| tree_params(&q, &OverviewLimits::DEFAULT))
        };
        assert_eq!(
            tree("analysis=1").expect("ok").1,
            InitialCutParams::default()
        );
        let custom = tree("analysis=1&budget=7&childThreshold=2").expect("ok").1;
        assert_eq!((custom.budget, custom.child_threshold), (7, 2));
        let top = format!("analysis=1&budget={MAX_CUT_ELEMENTS}");
        assert_eq!(tree(&top).expect("the cap").1.budget, MAX_CUT_ELEMENTS);
        for raw in [
            "analysis=1&budget=0".to_owned(),
            format!("analysis=1&budget={}", MAX_CUT_ELEMENTS + 1),
            "analysis=1&childThreshold=0".to_owned(),
            "analysis=1&budget=".to_owned(),
            "analysis=1&budget=1&budget=1".to_owned(),
            "analysis=1&expanded=".to_owned(),
            "budget=3".to_owned(),
        ] {
            assert!(tree(&raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn endpoints_decode_as_group_index_or_node_id() {
        let members = |raw: &str| {
            strict_query(
                raw,
                &["analysis", "kind", "from", "to", "tests", "offset", "limit"],
            )
            .and_then(|q| members_params(&q))
        };
        let base = "analysis=1&kind=http-call&tests=include&offset=0&limit=10";
        let ok = members(&format!("{base}&from=g12&to=n345")).expect("ok");
        assert_eq!(ok.from, RawEndpoint::Group(12));
        assert_eq!(ok.to, RawEndpoint::Node(345));
        assert_eq!(ok.kind, EdgeKind::HttpCall);
        assert_eq!((ok.offset, ok.limit), (0, 10));
        for (from, to) in [
            ("g", "n1"),
            ("n", "g1"),
            ("x1", "g1"),
            ("G1", "g1"),
            ("g-1", "g1"),
            ("g1.5", "g1"),
            ("g 1", "g1"),
            ("1", "g1"),
            ("", "g1"),
        ] {
            assert!(
                members(&format!("{base}&from={from}&to={to}")).is_err(),
                "{from}"
            );
        }
        for raw in [
            "analysis=1&kind=calls-everything&from=g1&to=g2&tests=include&offset=0&limit=1",
            "analysis=1&kind=HttpCall&from=g1&to=g2&tests=include&offset=0&limit=1",
            "analysis=1&kind=http-call&from=g1&to=g2&tests=include&offset=-1&limit=1",
            "analysis=1&kind=http-call&from=g1&to=g2&tests=include&offset=0",
            "analysis=1&kind=http-call&from=g1&tests=include&offset=0&limit=1",
            "analysis=1&kind=http-call&from=g1&to=g2&tests=include&offset=0&limit=1&page=2",
        ] {
            assert!(members(raw).is_err(), "{raw}");
        }
    }

    // -- The status of every kind (§9.3; R6-D5, D6) ------------------------

    #[test]
    fn every_kind_has_its_agreed_status() {
        use DesktopErrorKind as K;
        let expected = [
            (K::RepositoryTooWide, 409),
            (K::RepositoryTooDense, 409),
            (K::NoOverview, 409),
            (K::OverviewTooLarge, 409),
            (K::StaleSelection, 409),
            (K::NoAnalysis, 409),
            (K::CutTooDense, 400),
            (K::CutTooLarge, 400),
            (K::InvalidCut, 400),
            (K::InvalidMembersQuery, 400),
            (K::UnknownGroup, 404),
            (K::UnknownNode, 404),
            (K::UnknownEdge, 404),
            (K::NotFound, 404),
            (K::Internal, 500),
        ];
        for (kind, status) in expected {
            assert_eq!(desktop_status(kind), status, "{kind:?}");
        }
        // R6-D6 on every route: they all answer a desktop error through
        // `Response::desktop`, and a defect is now a 500 there too.
        let defect = Response::desktop(&DesktopError::internal("a defect"));
        assert_eq!(defect.status, 500);
        assert_eq!(defect.retry_after, None);
        let mut bytes = Vec::new();
        write_response(&mut bytes, &defect).expect("writes");
        assert!(bytes.starts_with(b"HTTP/1.1 500 Internal Server Error\r\n"));
    }

    // -- The writer (test 48) ----------------------------------------------

    /// The head every response carried before R-6, for a status line.
    fn r4_head(line: &str, length: usize) -> String {
        format!(
            "HTTP/1.1 {line}\r\n\
             Content-Type: application/json; charset=utf-8\r\n\
             Content-Length: {length}\r\n\
             Connection: close\r\n\
             Cache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\n\
             Referrer-Policy: no-referrer\r\n\
             Cross-Origin-Resource-Policy: same-origin\r\n\
             X-Frame-Options: DENY\r\n\
             Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
             \r\n"
        )
    }

    /// Test 48.
    #[test]
    fn the_writer_knows_503_and_retry_after() {
        let busy = Busy::QueueFull.response();
        let mut bytes = Vec::new();
        write_response(&mut bytes, &busy).expect("writes");
        let text = String::from_utf8(bytes).expect("UTF-8");
        let (head, body) = text.split_once("\r\n\r\n").expect("a head");
        let expected = r4_head("503 Service Unavailable", body.len());
        let expected = expected.trim_end_matches("\r\n\r\n");
        assert_eq!(head, format!("{expected}\r\nRetry-After: 1"));
        assert_eq!(
            body,
            r#"{"kind":"busy","message":"Cartograph is busy with other overview requests. Try again in a moment.","reason":"queue-full"}"#
        );
        let expired = Busy::WaitExpired.response();
        assert_eq!((expired.status, expired.retry_after), (503, Some(1)));
        assert!(String::from_utf8_lossy(&expired.body).contains(r#""reason":"wait-expired""#));
        // Every other status line and head is byte-identical to R-4's.
        for (status, line) in [
            (200, "200 OK"),
            (202, "202 Accepted"),
            (400, "400 Bad Request"),
            (401, "401 Unauthorized"),
            (403, "403 Forbidden"),
            (404, "404 Not Found"),
            (405, "405 Method Not Allowed"),
            (409, "409 Conflict"),
            (421, "421 Misdirected Request"),
            (500, "500 Internal Server Error"),
        ] {
            let response = Response::json(status, "{}");
            let mut bytes = Vec::new();
            write_response(&mut bytes, &response).expect("writes");
            assert_eq!(
                String::from_utf8(bytes).expect("UTF-8"),
                format!("{}{{}}", r4_head(line, 2)),
                "{status}"
            );
        }
    }

    #[test]
    fn the_request_limits_are_unchanged() {
        assert_eq!((MAX_HEAD, MAX_BODY), (16_384, 1_024));
        assert_eq!(MAX_REQUEST_TARGET, 12_288);
        assert_eq!(
            (MAX_ACTIVE_HEAVY, MAX_QUEUED_HEAVY, MAX_HEAVY_WAIT),
            (2, 8, Duration::from_secs(2))
        );
    }

    // -- Admission (tests 41–47, 57–59) ------------------------------------

    /// Waits, briefly and boundedly, until `ready` holds.
    fn until(what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn queued(admission: &Admission) -> usize {
        admission.slots().queue.len()
    }

    fn active(admission: &Admission) -> usize {
        admission.slots().active
    }

    /// Test 41.
    #[test]
    fn admission_runs_at_most_max_active() {
        let admission = Admission::new(2, 8, Duration::from_secs(10));
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let served = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..10 {
                scope.spawn(|| {
                    let permit = admission.enter().expect("2 run and 8 wait");
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(15));
                    running.fetch_sub(1, Ordering::SeqCst);
                    drop(permit);
                    served.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(served.load(Ordering::SeqCst), 10);
        assert!(most.load(Ordering::SeqCst) <= 2);
        assert!(admission.slots().most_active <= 2);
        assert_eq!((active(&admission), queued(&admission)), (0, 0));
    }

    /// Test 42.
    #[test]
    fn a_full_queue_is_refused_at_once() {
        let admission = Admission::new(2, 8, Duration::from_secs(10));
        let held = [
            admission.enter().expect("slot"),
            admission.enter().expect("slot"),
        ];
        std::thread::scope(|scope| {
            let waiters: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| admission.enter().map(drop)))
                .collect();
            until("8 waiters", || queued(&admission) == 8);
            let start = Instant::now();
            assert_eq!(admission.enter().err(), Some(Busy::QueueFull));
            assert!(
                start.elapsed() < Duration::from_millis(500),
                "refused at once"
            );
            assert_eq!(queued(&admission), 8, "a refusal never joins the queue");
            drop(held);
            for waiter in waiters {
                assert_eq!(waiter.join().expect("joins"), Ok(()));
            }
        });
        assert_eq!((active(&admission), queued(&admission)), (0, 0));
    }

    /// Test 43.
    #[test]
    fn an_expired_wait_is_refused_and_leaves_the_queue() {
        let wait = Duration::from_millis(300);
        let admission = Admission::new(1, 8, wait);
        let held = admission.enter().expect("slot");
        let start = Instant::now();
        assert_eq!(admission.enter().err(), Some(Busy::WaitExpired));
        assert!(start.elapsed() >= wait);
        assert_eq!(queued(&admission), 0);
        // A waiter behind an expiring one is woken and is first in line: it
        // gets the slot as soon as the slot frees.
        std::thread::scope(|scope| {
            let first = scope.spawn(|| admission.enter().map(drop));
            until("the first waiter", || queued(&admission) == 1);
            std::thread::sleep(Duration::from_millis(150));
            let second = scope.spawn(|| {
                let permit = admission.enter();
                permit.map(drop)
            });
            until("the second waiter", || queued(&admission) == 2);
            assert_eq!(first.join().expect("joins"), Err(Busy::WaitExpired));
            assert_eq!(queued(&admission), 1, "the expired ticket left");
            drop(held);
            assert_eq!(second.join().expect("joins"), Ok(()));
        });
        assert_eq!((active(&admission), queued(&admission)), (0, 0));
    }

    /// Test 44.
    #[test]
    fn admission_is_first_in_first_out() {
        let admission = Admission::new(1, 8, Duration::from_secs(10));
        let order = Mutex::new(Vec::new());
        let held = admission.enter().expect("slot");
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (admission, order) = (&admission, &order);
                scope.spawn(move || {
                    let permit = admission.enter().expect("admitted");
                    order.lock().expect("order").push(i);
                    drop(permit);
                });
                until("the next waiter", || queued(admission) == i + 1);
            }
            drop(held);
        });
        assert_eq!(*order.lock().expect("order"), (0..8).collect::<Vec<_>>());
        // With two slots, a newcomer never overtakes a waiter: while anyone
        // waits, a free slot goes to the head of the queue.
        let admission = Admission::new(2, 8, Duration::from_secs(10));
        let a = admission.enter().expect("slot");
        let b = admission.enter().expect("slot");
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| admission.enter().map(drop));
            until("a waiter", || queued(&admission) == 1);
            drop(a);
            assert_eq!(waiter.join().expect("joins"), Ok(()));
        });
        drop(b);
    }

    /// Test 45.
    #[test]
    fn a_slot_is_released_on_error_and_panic() {
        let server = standard_server("t45");
        let admission = &server.shared.admission;
        // An error inside admission: the job returns a refusal.
        let refused = admitted(&server.shared, || Response::error(400, "x", "an error"));
        assert_eq!(refused.status, 400);
        assert_eq!(active(admission), 0);
        // A panic inside admission: the permit is dropped while unwinding.
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            admitted(&server.shared, || panic!("a defect inside a heavy job"))
        }));
        assert!(caught.is_err());
        assert_eq!(active(admission), 0);
        // Both slots are usable afterwards.
        let held = server.hold();
        assert_eq!(held.len(), 2);
        drop(held);
        assert_eq!(server.get(&cut_target(&server, "expanded=")).status, 200);
        assert_eq!(active(admission), 0);
    }

    fn id_of(server: &Server) -> u64 {
        serde_json::to_value(server.current().id)
            .expect("an id")
            .as_u64()
            .expect("a number")
    }

    fn cut_target(server: &Server, form: &str) -> String {
        format!(
            "/api/overview/cut?analysis={}&{form}&tests=include",
            id_of(server)
        )
    }

    /// A members target for the first aggregate of the start set.
    fn members_target(server: &Server, offset: usize, limit: usize) -> (String, AggregateKey) {
        let current = server.current();
        let cut: CutResult = current
            .session
            .overview_cut(
                current.id,
                &CutRequest::Expanded(Vec::new()),
                TestFilter::Include,
            )
            .expect("the start set");
        let edge = cut.aggregates.first().expect("an aggregate");
        let index = current.session.overview().expect("an overview");
        let encode = |endpoint: &Endpoint| match endpoint {
            Endpoint::Group { id } => format!(
                "g{}",
                index
                    .groups
                    .iter()
                    .position(|g| &g.id == id)
                    .expect("a group")
            ),
            Endpoint::Symbol { id } => format!("n{}", serde_json::to_string(id).expect("id")),
        };
        let kind = serde_json::to_value(edge.kind).expect("kind");
        let target = format!(
            "/api/overview/members?analysis={}&kind={}&from={}&to={}&tests=include&offset={offset}&limit={limit}",
            id_of(server),
            kind.as_str().expect("a token"),
            encode(&edge.from),
            encode(&edge.to),
        );
        let key = AggregateKey {
            kind: edge.kind,
            from: edge.from.clone(),
            to: edge.to.clone(),
        };
        (target, key)
    }

    /// Test 46: cheap requests are answered while admission is saturated,
    /// and none of them joins the queue.
    #[test]
    fn cheap_requests_bypass_admission() {
        // A queue of 0: anything that tried to wait would be refused at once
        // with `busy`, so every non-503 answer below bypassed admission.
        let server = serve(
            standard("t46"),
            limits(2, MAX_CUT_RELATIONSHIPS, MAX_TREE_BYTES),
            Admission::new(2, 0, Duration::from_secs(10)),
        );
        let id = id_of(&server);
        // Built once before saturation, so the default tree is cached.
        assert_eq!(
            server.get(&format!("/api/overview?analysis={id}")).status,
            200
        );
        let held = server.hold();
        let stale = id + 1;
        let huge = format!(
            "/api/overview/cut?analysis={id}&tests=include&expanded={}",
            "1,".repeat(7_000)
        );
        let cases: Vec<(String, u16, &str)> = vec![
            ("/api/status".to_owned(), 200, ""),
            ("/api/analysis".to_owned(), 200, ""),
            ("/api/report".to_owned(), 200, ""),
            (format!("/api/overview?analysis={id}"), 200, ""),
            (
                format!("/api/overview?analysis={stale}"),
                409,
                "staleSelection",
            ),
            (
                format!("/api/overview?analysis={id}&budget=0"),
                400,
                "bad-request",
            ),
            (
                format!("/api/overview/cut?analysis={id}&tests=include"),
                400,
                "bad-request",
            ),
            (
                format!("/api/overview/cut?analysis={stale}&expanded=&tests=include"),
                409,
                "staleSelection",
            ),
            (cut_target(&server, "expanded=99999"), 404, "unknownGroup"),
            (cut_target(&server, "expandAll=true"), 400, "cutTooLarge"),
            (huge, 400, "selection-too-long"),
            (
                format!(
                    "/api/overview/members?analysis={id}&kind=http-call&from=g99999&to=g0&tests=include&offset=0&limit=1"
                ),
                404,
                "unknownGroup",
            ),
            (
                format!(
                    "/api/overview/members?analysis={id}&kind=http-call&from=n999999&to=g0&tests=include&offset=0&limit=1"
                ),
                404,
                "unknownNode",
            ),
            (
                format!(
                    "/api/overview/members?analysis={stale}&kind=http-call&from=g0&to=g1&tests=include&offset=0&limit=1"
                ),
                409,
                "staleSelection",
            ),
        ];
        for (target, status, kind) in &cases {
            let reply = server.get(target);
            assert_eq!(reply.status, *status, "{target}: {}", reply.body);
            if !kind.is_empty() {
                assert_eq!(reply.kind(), *kind, "{target}");
            }
            assert!(!reply.head.contains("Retry-After"), "{target}");
        }
        // An unclosed cut, found from the tree: a child whose parent is not
        // expanded.
        let current = server.current();
        let index = current.session.overview().expect("an overview");
        let orphan = index
            .groups
            .iter()
            .position(|g| g.parent.is_some_and(|p| p != 0))
            .expect("a nested group");
        let reply = server.get(&cut_target(&server, &format!("expanded={orphan}")));
        assert_eq!((reply.status, reply.kind().as_str()), (400, "invalidCut"));
        // And the expensive ones are refused at once with `busy`.
        for target in [
            cut_target(&server, "expanded="),
            format!("/api/overview?analysis={id}&budget=2"),
            members_target(&server, 0, 1).0,
        ] {
            let reply = server.get(&target);
            assert_eq!(reply.status, 503, "{target}");
            assert_eq!(reply.json()["reason"], "queue-full");
            assert!(reply.head.contains("\r\nRetry-After: 1"));
        }
        drop(held);
        assert_eq!(server.get(&cut_target(&server, "expanded=")).status, 200);
    }

    /// Test 47.
    #[test]
    fn no_more_than_active_plus_queue_threads_wait() {
        let admission = Admission::new(2, 8, Duration::from_millis(300));
        let held = [
            admission.enter().expect("slot"),
            admission.enter().expect("slot"),
        ];
        let busy = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..30 {
                scope.spawn(|| {
                    if admission.enter().is_err() {
                        busy.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        // Nothing was released: 22 were refused at once and 8 waited out
        // their bound. No more than 8 ever waited.
        assert_eq!(busy.load(Ordering::SeqCst), 30);
        assert_eq!(admission.slots().most_queued, 8);
        assert_eq!((active(&admission), queued(&admission)), (2, 0));
        drop(held);
        assert_eq!(active(&admission), 0);
    }

    /// Test 57: members pages are admitted, like cuts and trees (R6-D16).
    #[test]
    fn members_use_admission() {
        let server = serve(
            standard("t57"),
            OverviewLimits::DEFAULT,
            Admission::new(2, 8, Duration::from_millis(150)),
        );
        let (target, key) = members_target(&server, 0, 2);
        let held = server.hold();
        // A members page waits while both slots are held, then expires.
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| server.get(&target));
            until("the members page to queue", || {
                queued(&server.shared.admission) == 1
            });
            let reply = waiting.join().expect("joins");
            assert_eq!(reply.status, 503);
            assert_eq!(reply.json()["reason"], "wait-expired");
        });
        assert_eq!(queued(&server.shared.admission), 0);
        // Admitted as soon as a slot frees.
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| server.get(&target));
            until("the members page to queue", || {
                queued(&server.shared.admission) == 1
            });
            drop(held);
            let reply = waiting.join().expect("joins");
            assert_eq!(reply.status, 200, "{}", reply.body);
            // R-4's bytes.
            let current = server.current();
            let page = current
                .session
                .overview_members(current.id, &key, TestFilter::Include, 0, 2)
                .expect("R-4");
            assert_eq!(reply.body, to_json(&page));
        });
    }

    /// Test 58: admission runs on the caller's thread and creates none: an
    /// admitted job runs on the connection's own thread, and a refused wait
    /// returns on it.
    #[test]
    fn admission_creates_no_threads() {
        let server = standard_server("t58");
        let caller = std::thread::current().id();
        let ran_on = Mutex::new(None);
        let response = admitted(&server.shared, || {
            *ran_on.lock().expect("lock") = Some(std::thread::current().id());
            Response::json(200, "{}")
        });
        assert_eq!(response.status, 200);
        assert_eq!(*ran_on.lock().expect("lock"), Some(caller));
        let admission = Admission::new(1, 1, Duration::from_millis(50));
        let held = admission.enter().expect("slot");
        // Synchronous: the wait happens here, and nothing remains queued.
        assert_eq!(admission.enter().err(), Some(Busy::WaitExpired));
        assert_eq!(queued(&admission), 0);
        drop(held);
        // `Admission` holds only a mutex and a condition variable: no
        // handle, worker or channel exists to run anything elsewhere.
        assert_eq!(
            std::mem::size_of::<Admission>(),
            std::mem::size_of::<(usize, usize, Duration, Mutex<Slots>, Condvar)>()
        );
    }

    /// Test 59.
    #[test]
    fn the_queue_bound_holds_under_any_burst() {
        for (slots, queue) in [(2, 8), (1, 0), (2, 1), (3, 5)] {
            let admission = Admission::new(slots, queue, Duration::from_millis(200));
            let served = AtomicUsize::new(0);
            let refused = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..64 {
                    scope.spawn(|| match admission.enter() {
                        Ok(permit) => {
                            std::thread::sleep(Duration::from_millis(5));
                            drop(permit);
                            served.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(_) => {
                            refused.fetch_add(1, Ordering::SeqCst);
                        }
                    });
                }
            });
            let state = admission.slots();
            assert!(state.most_active <= slots, "{slots}/{queue}");
            assert!(state.most_queued <= queue, "{slots}/{queue}");
            assert_eq!((state.active, state.queue.len()), (0, 0));
            drop(state);
            let (served, refused) = (served.into_inner(), refused.into_inner());
            assert_eq!(served + refused, 64);
            assert!(served >= slots, "{slots}/{queue}");
        }
    }

    // -- The routes ---------------------------------------------------------

    #[test]
    fn the_start_set_has_one_request_form() {
        let server = standard_server("start-forms");
        for tests in ["include", "exclude"] {
            let bodies: Vec<String> = ["expanded=", "expanded=0", "expanded=0,0", "expanded=0%2C0"]
                .iter()
                .map(|form| {
                    let target = format!(
                        "/api/overview/cut?analysis={}&{form}&tests={tests}",
                        id_of(&server)
                    );
                    let reply = server.get(&target);
                    assert_eq!(reply.status, 200, "{form}");
                    reply.body
                })
                .collect();
            assert!(bodies.iter().all(|b| b == &bodies[0]), "{tests}");
            assert!(bodies[0].contains(r#""expanded":[]"#));
        }
        // Lists that are not only the root, and `expandAll`, are untouched.
        assert_eq!(canonical_start_set(vec![0, 1]), vec![0, 1]);
        assert_eq!(canonical_start_set(vec![1]), vec![1]);
        assert_eq!(canonical_start_set(vec![0, 0]), Vec::<usize>::new());
        assert_eq!(
            cut_query("analysis=1&expandAll=true&tests=include")
                .expect("ok")
                .1,
            CutRequest::ExpandAll
        );
        // The session API keeps R-4's echo: only the HTTP boundary
        // normalises.
        let current = server.current();
        let echoed = current
            .session
            .overview_cut(
                current.id,
                &CutRequest::Expanded(vec![0, 0]),
                TestFilter::Include,
            )
            .expect("R-4");
        assert_eq!(echoed.expanded, vec![0]);
        let empty = current
            .session
            .overview_cut(
                current.id,
                &CutRequest::Expanded(Vec::new()),
                TestFilter::Include,
            )
            .expect("R-4");
        assert_eq!(empty.expanded, Vec::<usize>::new());
    }

    #[test]
    fn served_cuts_and_members_are_r4s_bytes() {
        let server = standard_server("r4-bytes");
        let current = server.current();
        let index = current.session.overview().expect("an overview");
        // Every top-level group expanded in turn.
        let tops: Vec<usize> = index
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.parent == Some(0))
            .map(|(i, _)| i)
            .collect();
        assert!(!tops.is_empty());
        for tests in [TestFilter::Include, TestFilter::Exclude] {
            let token = if tests == TestFilter::Include {
                "include"
            } else {
                "exclude"
            };
            for &top in &tops {
                let target = format!(
                    "/api/overview/cut?analysis={}&expanded=0,{top}&tests={token}",
                    id_of(&server)
                );
                let reply = server.get(&target);
                assert_eq!(reply.status, 200, "{target}: {}", reply.body);
                let r4 = current
                    .session
                    .overview_cut(current.id, &CutRequest::Expanded(vec![0, top]), tests)
                    .expect("R-4");
                assert_eq!(reply.body, to_json(&r4), "{target}");
            }
        }
        // Members: pages tile the total, byte for byte R-4's.
        let (target, key) = members_target(&server, 0, 500);
        let reply = server.get(&target);
        assert_eq!(reply.status, 200, "{}", reply.body);
        let all = current
            .session
            .overview_members(current.id, &key, TestFilter::Include, 0, 500)
            .expect("R-4");
        assert_eq!(reply.body, to_json(&all));
        for offset in 0..=all.total {
            let (target, _) = members_target(&server, offset, 1);
            let reply = server.get(&target);
            let r4 =
                current
                    .session
                    .overview_members(current.id, &key, TestFilter::Include, offset, 1);
            match r4 {
                Ok(page) => assert_eq!(reply.body, to_json(&page)),
                Err(error) => {
                    assert_eq!(reply.body, to_json(&error));
                    assert_eq!(reply.status, desktop_status(error.kind));
                }
            }
        }
        // R-4's page checks and their precedence: whatever R-4 answers, the
        // route answers, with the agreed status.
        for (offset, limit) in [(all.total + 5, 1), (0, 501), (0, 0), (all.total + 5, 501)] {
            let (target, _) = members_target(&server, offset, limit);
            let reply = server.get(&target);
            match current.session.overview_members(
                current.id,
                &key,
                TestFilter::Include,
                offset,
                limit,
            ) {
                Ok(page) => assert_eq!(reply.body, to_json(&page), "{offset}/{limit}"),
                Err(error) => {
                    assert_eq!(reply.body, to_json(&error), "{offset}/{limit}");
                    assert_eq!(reply.status, desktop_status(error.kind));
                }
            }
        }
        let over = server.get(&members_target(&server, 0, 501).0);
        assert_eq!(over.status, 400, "a limit above the cap is never clamped");
    }

    #[test]
    fn a_dense_start_set_is_409_and_recorded_and_the_tree_is_still_served() {
        // A relationship limit of 1: the standard start set is dense.
        let server = serve(
            standard("dense"),
            limits(MAX_CUT_ELEMENTS, 1, MAX_TREE_BYTES),
            Admission::new(2, 0, Duration::from_secs(10)),
        );
        let start = cut_target(&server, "expanded=");
        let reply = server.get(&start);
        assert_eq!(
            (reply.status, reply.kind().as_str()),
            (409, "repositoryTooDense")
        );
        assert_eq!(reply.json()["relationshipLimit"]["relationshipsAtLeast"], 2);
        let current = server.current();
        let aggregated = current.session.overview_aggregations();
        // Recorded: answered while saturated, with nothing aggregated.
        let held = server.hold();
        for form in ["expanded=", "expanded=0", "expanded=0,0"] {
            let again = server.get(&cut_target(&server, form));
            assert_eq!(again.status, 409, "{form}");
            assert_eq!(again.body, reply.body, "{form}");
        }
        assert_eq!(current.session.overview_aggregations(), aggregated);
        drop(held);
        // Any other dense cut is `cutTooDense`, a 400.
        let index = current.session.overview().expect("an overview");
        let top = index
            .groups
            .iter()
            .position(|g| g.parent == Some(0) && g.id.starts_with("/svc001"))
            .expect("svc001");
        let other = server.get(&cut_target(&server, &format!("expanded={top}")));
        assert_eq!((other.status, other.kind().as_str()), (400, "cutTooDense"));
        // The tree is still served.
        let tree = server.get(&format!("/api/overview?analysis={}", id_of(&server)));
        assert_eq!(tree.status, 200);
    }

    #[test]
    fn concurrent_start_sets_aggregate_a_dense_one_once() {
        let server = serve(
            standard("dense-once"),
            limits(MAX_CUT_ELEMENTS, 1, MAX_TREE_BYTES),
            Admission::new(1, 8, Duration::from_secs(10)),
        );
        let start = cut_target(&server, "expanded=");
        let held = server.hold();
        std::thread::scope(|scope| {
            let waiters: Vec<_> = (0..4)
                .map(|i| {
                    let start = &start;
                    let server = &server;
                    let waiter = scope.spawn(move || server.get(start).status);
                    until("a waiter", || queued(&server.shared.admission) == i + 1);
                    waiter
                })
                .collect();
            drop(held);
            for waiter in waiters {
                assert_eq!(waiter.join().expect("joins"), 409);
            }
        });
        assert_eq!(server.current().session.overview_aggregations(), 1);
    }

    #[test]
    fn the_default_tree_is_built_once_and_other_trees_each_time() {
        let server = serve(
            standard("tree"),
            OverviewLimits::DEFAULT,
            Admission::new(2, 0, Duration::from_secs(10)),
        );
        let id = id_of(&server);
        let target = format!("/api/overview?analysis={id}");
        // The first default build is admitted: refused while saturated, and
        // the refusal is not cached.
        let held = server.hold();
        let busy = server.get(&target);
        assert_eq!(busy.status, 503);
        assert!(server.current().overview_tree.get().is_none());
        drop(held);
        let first = server.get(&target);
        assert_eq!(first.status, 200);
        let current = server.current();
        let expected = current
            .session
            .prepare_tree(
                id_of_typed(&server),
                InitialCutParams::default(),
                &OverviewLimits::DEFAULT,
            )
            .expect("prepared")
            .run()
            .expect("built");
        assert_eq!(first.body, expected);
        // Cached: served while saturated, byte-identical.
        let held = server.hold();
        assert_eq!(server.get(&target).body, first.body);
        // Explicit defaults are the default tree.
        let explicit = format!(
            "/api/overview?analysis={id}&budget={}&childThreshold={}",
            InitialCutParams::default().budget,
            InitialCutParams::default().child_threshold
        );
        assert_eq!(server.get(&explicit).body, first.body);
        // Any other N or K is built each time, under admission.
        let custom = format!("/api/overview?analysis={id}&budget=3&childThreshold=1");
        assert_eq!(server.get(&custom).status, 503);
        drop(held);
        let reply = server.get(&custom);
        assert_eq!(reply.status, 200);
        assert_ne!(reply.body, first.body);
    }

    fn id_of_typed(server: &Server) -> AnalysisId {
        server.current().id
    }

    #[test]
    fn tree_refusals_are_typed_and_cached() {
        // The O(1) lower bound refuses before admission, and is cached.
        let server = serve(
            standard("tree-small"),
            limits(MAX_CUT_ELEMENTS, MAX_CUT_RELATIONSHIPS, 16),
            Admission::new(2, 0, Duration::from_secs(10)),
        );
        let target = format!("/api/overview?analysis={}", id_of(&server));
        let held = server.hold();
        let reply = server.get(&target);
        assert_eq!(
            (reply.status, reply.kind().as_str()),
            (409, "overviewTooLarge")
        );
        assert!(server.current().overview_tree.get().is_some());
        assert_eq!(server.get(&target).body, reply.body);
        drop(held);
        // An exact count over the limit is found under admission, and cached.
        // The tree carries its own limit, so the limit is chosen with as many
        // digits as the tree's length: then one byte less refuses it.
        let current = server.current();
        let length = |max: usize| {
            current
                .session
                .prepare_tree(
                    current.id,
                    InitialCutParams::default(),
                    &limits(MAX_CUT_ELEMENTS, MAX_CUT_RELATIONSHIPS, max),
                )
                .expect("prepared")
                .run()
                .expect("built")
                .len()
        };
        let mut exact = length(MAX_TREE_BYTES);
        let mut max = MAX_TREE_BYTES;
        while exact.to_string().len() != max.to_string().len() {
            let digits = u32::try_from(exact.to_string().len()).expect("small");
            max = 10_usize.pow(digits) - 1;
            exact = length(max);
        }
        assert_eq!(length(exact), exact);
        let server = serve(
            standard("tree-exact"),
            limits(MAX_CUT_ELEMENTS, MAX_CUT_RELATIONSHIPS, exact - 1),
            Admission::new(2, 0, Duration::from_secs(10)),
        );
        let target = format!("/api/overview?analysis={}", id_of(&server));
        let reply = server.get(&target);
        assert_eq!(
            (reply.status, reply.kind().as_str()),
            (409, "overviewTooLarge")
        );
        let held = server.hold();
        assert_eq!(server.get(&target).body, reply.body, "cached");
        drop(held);
    }

    // -- The request target (R6-D10) ---------------------------------------

    /// A cut target of exactly `bytes` bytes, padded in its `expanded` list
    /// with group 0 (the start set, so a request that is parsed succeeds).
    fn cut_of_length(server: &Server, bytes: usize) -> String {
        let mut target = format!(
            "/api/overview/cut?analysis={}&tests=include&expanded=0",
            id_of(server)
        );
        while target.len() + 2 <= bytes {
            target.push_str(",0");
        }
        if target.len() < bytes {
            // One byte short: a leading zero keeps the token whole.
            target = target.replacen("expanded=0", "expanded=00", 1);
        }
        assert_eq!(target.len(), bytes);
        target
    }

    #[test]
    fn the_target_limit_is_exact_and_precedes_parsing() {
        let server = standard_server("target");
        let at = cut_of_length(&server, MAX_REQUEST_TARGET);
        let reply = server.get(&at);
        assert_eq!(reply.status, 200, "{}", reply.body);
        let over = cut_of_length(&server, MAX_REQUEST_TARGET + 1);
        let reply = server.get(&over);
        assert_eq!(
            (reply.status, reply.kind().as_str()),
            (400, "selection-too-long")
        );
        let limit = &reply.json()["targetLimit"];
        assert_eq!(limit["targetBytes"], MAX_REQUEST_TARGET + 1);
        assert_eq!(limit["maxTargetBytes"], MAX_REQUEST_TARGET);
        let groups = over
            .rsplit("expanded=")
            .next()
            .expect("a list")
            .split(',')
            .count();
        assert_eq!(limit["expandedGroups"], groups);
        assert!(reply.json()["hint"].is_string());
        // Before parsing: a malformed request that is too long is refused for
        // its length, not its shape.
        let malformed = format!(
            "/api/overview/cut?analysis=x&analysis=y&bogus={}",
            "z".repeat(MAX_REQUEST_TARGET)
        );
        let reply = server.get(&malformed);
        assert_eq!(reply.kind(), "selection-too-long");
        assert!(reply.json()["targetLimit"].get("expandedGroups").is_none());
        // The tree and members routes are checked the same way, without a
        // group count.
        let id = id_of(&server);
        for target in [
            format!(
                "/api/overview?analysis={id}&budget={}",
                "0".repeat(MAX_REQUEST_TARGET)
            ),
            format!(
                "/api/overview/members?analysis={id}&kind=http-call&from=g{}&to=g1&tests=include&offset=0&limit=1",
                "0".repeat(MAX_REQUEST_TARGET)
            ),
        ] {
            let reply = server.get(&target);
            assert_eq!(reply.status, 400);
            assert_eq!(reply.kind(), "selection-too-long");
            assert!(reply.json()["targetLimit"].get("expandedGroups").is_none());
        }
        // An existing route is unaffected by the target limit.
        let long = format!("/api/status?pad={}", "a".repeat(MAX_REQUEST_TARGET));
        assert_eq!(server.get(&long).status, 200);
        // A head over 16 KiB still gets the reader's own refusal, and the
        // next valid cut is served. Exactly `MAX_HEAD + 1` bytes are sent,
        // so the reader consumes them all and the reply is never reset.
        let mut huge = format!("GET /api/overview/cut?analysis={id}&tests=include&expanded=0");
        while huge.len() <= MAX_HEAD {
            huge.push_str(",0");
        }
        huge.truncate(MAX_HEAD + 1);
        let reply = server.send(&huge);
        assert_eq!(reply.status, 400);
        assert_eq!(
            reply.body,
            r#"{"kind":"bad-request","message":"request head too large"}"#
        );
        assert_eq!(server.get(&cut_target(&server, "expanded=")).status, 200);
    }

    #[test]
    fn the_selection_message_counts_what_fits() {
        // 13.1 / R-6 §6's worked example: 2,998 groups, 21,037 bytes.
        let value = 21_037 - 9_000;
        let response = selection_too_long(21_037, Some((2_998, value)));
        let body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
        assert_eq!(body["kind"], "selection-too-long");
        assert_eq!(body["targetLimit"]["expandedGroups"], 2_998);
        let message = body["message"].as_str().expect("a message");
        assert!(message.starts_with(
            "This selection lists 2,998 expanded groups (21,037 bytes). One request can carry 12,288 bytes: about "
        ));
        assert_eq!(body["hint"], "Collapse some groups and try again.");
        assert_eq!(raw_expanded("a=1&expanded=1,22,333&b=2"), Some((3, 8)));
        assert_eq!(raw_expanded("expanded="), Some((0, 0)));
        for unsafe_ in [
            "expanded=1,,2",
            "expanded=1%2C2",
            "expanded=1&expanded=2",
            "x=1",
        ] {
            assert_eq!(raw_expanded(unsafe_), None, "{unsafe_}");
        }
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    // -- Methods, security and the existing routes -------------------------

    #[test]
    fn the_overview_routes_are_get_only_and_secured_first() {
        let server = standard_server("methods");
        let id = id_of(&server);
        for path in ["overview", "overview/cut", "overview/members"] {
            let target = format!("/api/{path}?analysis={id}");
            for method in ["POST", "PUT", "DELETE", "HEAD", "PATCH"] {
                let reply = server.request(method, &target);
                assert_eq!(reply.status, 405, "{method} {path}");
                assert_eq!(reply.kind(), "method");
            }
            // 421, 403 and 401 come first, as on every API route.
            let wrong_host = server.send(&format!(
                "GET {target} HTTP/1.1\r\nHost: evil.example:{}\r\nX-Cartograph-Session: {}\r\n\r\n",
                server.port, server.shared.token
            ));
            assert_eq!(wrong_host.status, 421);
            let cross = server.send(&format!(
                "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{0}\r\nOrigin: http://evil.example\r\nX-Cartograph-Session: {1}\r\n\r\n",
                server.port, server.shared.token
            ));
            assert_eq!(cross.status, 403);
            let anonymous = server.send(&format!(
                "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                server.port
            ));
            assert_eq!(anonymous.status, 401);
            // Even an oversized target is refused by the security checks
            // first.
            let long = format!("/api/{path}?x={}", "a".repeat(MAX_REQUEST_TARGET));
            let anonymous = server.send(&format!(
                "GET {long} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                server.port
            ));
            assert_eq!(anonymous.status, 401);
        }
        // The overview's sub-paths that do not exist are still 404.
        assert_eq!(server.get("/api/overview/other").status, 404);
    }

    #[test]
    fn the_payload_and_report_are_unchanged_by_the_overview() {
        let repo = standard("payload");
        let repository = validate(&repo.root).expect("validates");
        let (payload, report, _) =
            session::analyze_report_as(&repository, AnalysisId::first()).expect("analyses");
        let current = analyse(&repository, AnalysisId::first()).expect("analyses");
        assert_eq!(current.payload, to_json(&payload));
        // The report is the same but for its wall-clock `elapsedMs`, which
        // differs between any two runs.
        let timeless = |text: &str| {
            let mut value: serde_json::Value = serde_json::from_str(text).expect("JSON");
            value
                .as_object_mut()
                .expect("an object")
                .remove("elapsedMs")
                .expect("elapsedMs");
            value
        };
        assert_eq!(timeless(&current.report), timeless(&to_json(&report)));
        assert!(current.session.overview().is_some());
        assert!(
            current.overview_tree.get().is_none(),
            "built on first request"
        );
    }

    #[test]
    fn existing_routes_keep_their_behaviour() {
        let server = standard_server("existing");
        let id = id_of(&server);
        // The existing parser still takes the last of a repeated parameter
        // and ignores unknown ones.
        let current = server.current();
        let status = server.get("/api/analysis?x=1&x=2&unknown");
        assert_eq!(status.status, 200);
        assert_eq!(status.body, current.payload);
        let report = server.get(&format!("/api/report?analysis=0&analysis={id}"));
        assert_eq!(
            (report.status, report.body.as_str()),
            (200, current.report.as_str())
        );
        assert!(!report.head.contains("Retry-After"));
        // Their errors are unchanged: a stale selection is still 409, an
        // unknown node 404, a malformed parameter 400, a wrong method 405.
        let stale = server.get(&format!("/api/node?analysis={}&node=1", id + 1));
        assert_eq!(stale.status, 409);
        let unknown = server.get(&format!("/api/node?analysis={id}&node=999999"));
        assert_eq!(unknown.status, 404);
        let wrong = server.request("POST", "/api/report");
        assert_eq!((wrong.status, wrong.kind().as_str()), (405, "method"));
        assert_eq!(server.get("/api/nothing").status, 404);
        // The head of an existing route is byte-identical to R-4's.
        let head = format!("{}\r\n\r\n", report.head);
        assert_eq!(head, r4_head("200 OK", report.body.len()));
    }

    /// Realistic use is never refused (R-6 §9.4 criterion 19, in-process):
    /// over each real repository named in `CARTOGRAPH_OVERVIEW_DATASETS`
    /// (separated by `;`), 3 concurrent clients send 40 valid cuts each, and
    /// 3 more read 20 members pages each, with the approved limits and
    /// admission values. Ignored by default; run it in release.
    #[test]
    #[ignore = "needs real repositories; set CARTOGRAPH_OVERVIEW_DATASETS"]
    fn realistic_use_is_never_refused() {
        let Ok(list) = std::env::var("CARTOGRAPH_OVERVIEW_DATASETS") else {
            println!("CARTOGRAPH_OVERVIEW_DATASETS is not set");
            return;
        };
        for path in list.split(';').filter(|p| !p.is_empty()) {
            let server = serve_at(
                Path::new(path),
                None,
                OverviewLimits::DEFAULT,
                Admission::new(MAX_ACTIVE_HEAVY, MAX_QUEUED_HEAVY, MAX_HEAVY_WAIT),
            );
            let id = id_of(&server);
            let started = Instant::now();
            let tree = server.get(&format!("/api/overview?analysis={id}"));
            let first_tree = started.elapsed();
            assert_eq!(tree.status, 200, "{path}: {}", tree.body);
            let started = Instant::now();
            assert_eq!(
                server.get(&format!("/api/overview?analysis={id}")).body,
                tree.body
            );
            let cached_tree = started.elapsed();
            let current = server.current();
            let index = current.session.overview().expect("an overview");
            // The start set, then each top-level group expanded, then each
            // of its children too: the cuts a person makes first.
            let mut cuts = vec![cut_target(&server, "expanded=")];
            for (top, group) in index.groups.iter().enumerate() {
                if group.parent == Some(0) {
                    cuts.push(cut_target(&server, &format!("expanded={top}")));
                    for (child, inner) in index.groups.iter().enumerate() {
                        if inner.parent == Some(top) {
                            cuts.push(cut_target(&server, &format!("expanded={top},{child}")));
                        }
                    }
                }
            }
            let start: CutResult = current
                .session
                .overview_cut(
                    current.id,
                    &CutRequest::Expanded(Vec::new()),
                    TestFilter::Include,
                )
                .expect("the start set");
            let index_of = |endpoint: &Endpoint| match endpoint {
                Endpoint::Group { id } => format!(
                    "g{}",
                    index
                        .groups
                        .iter()
                        .position(|g| &g.id == id)
                        .expect("a group")
                ),
                Endpoint::Symbol { id } => format!("n{}", serde_json::to_string(id).expect("id")),
            };
            let pages: Vec<String> = start
                .aggregates
                .iter()
                .map(|edge| {
                    format!(
                        "/api/overview/members?analysis={id}&kind={}&from={}&to={}&tests=include&offset=0&limit=100",
                        serde_json::to_value(edge.kind).expect("kind").as_str().expect("token"),
                        index_of(&edge.from),
                        index_of(&edge.to),
                    )
                })
                .collect();
            let statuses = Mutex::new(HashMap::<u16, usize>::new());
            let slowest = Mutex::new(Duration::ZERO);
            let started = Instant::now();
            std::thread::scope(|scope| {
                for client in 0..3 {
                    let (cuts, statuses, slowest, server) = (&cuts, &statuses, &slowest, &server);
                    scope.spawn(move || {
                        for i in 0..40 {
                            let target = &cuts[(client * 13 + i) % cuts.len()];
                            let sent = Instant::now();
                            let reply = server.get(target);
                            let took = sent.elapsed();
                            let mut most = slowest.lock().expect("lock");
                            *most = (*most).max(took);
                            drop(most);
                            assert_ne!(reply.status, 503, "{target}: refused as busy");
                            *statuses
                                .lock()
                                .expect("lock")
                                .entry(reply.status)
                                .or_default() += 1;
                        }
                    });
                }
                if !pages.is_empty() {
                    for client in 0..3 {
                        let (pages, statuses, server) = (&pages, &statuses, &server);
                        scope.spawn(move || {
                            for i in 0..20 {
                                let target = &pages[(client * 7 + i) % pages.len()];
                                let reply = server.get(target);
                                assert_ne!(reply.status, 503, "{target}: refused as busy");
                                *statuses
                                    .lock()
                                    .expect("lock")
                                    .entry(reply.status)
                                    .or_default() += 1;
                            }
                        });
                    }
                }
            });
            let elapsed = started.elapsed();
            let state = server.shared.admission.slots();
            println!(
                "{path}: tree {} bytes, first {first_tree:?}, cached {cached_tree:?}; {} distinct cuts, {} distinct members pages; \
                 statuses {:?}; slowest cut {:?}; all in {elapsed:?}; most active {}, most queued {}",
                tree.body.len(),
                cuts.len(),
                pages.len(),
                statuses.lock().expect("lock"),
                slowest.lock().expect("lock"),
                state.most_active,
                state.most_queued,
            );
        }
    }

    /// Test 60, in-process, where the admission controller's own counters
    /// can be read: one key of 100,000 members (200 functions x 500 fetches
    /// of one route, as desktop test 55 builds it), and a burst of 32
    /// members requests at once over TCP, with the approved 2 / 8 / 2 s.
    /// Every reply is a complete 200 page or `503 busy`; no more than 2 run
    /// and 8 wait. Ignored by default (the analysis is slow in debug); run
    /// it in release with `--ignored --nocapture` to see the record.
    #[test]
    #[ignore = "slow in debug; run in release"]
    fn a_members_burst_on_a_100k_key_is_bounded() {
        let repo = Repo::new("t60");
        repo.service(0, 1);
        let fetches = [(0, 0); 500];
        let functions = vec![&fetches[..]; 200];
        repo.client("web000/c.ts", &functions);
        let server = serve(
            repo,
            OverviewLimits::DEFAULT,
            Admission::new(MAX_ACTIVE_HEAVY, MAX_QUEUED_HEAVY, MAX_HEAVY_WAIT),
        );
        let (_, key) = members_target(&server, 0, 1);
        let current = server.current();
        let total = current
            .session
            .overview_members(current.id, &key, TestFilter::Include, 0, 1)
            .expect("R-4")
            .total;
        assert_eq!(total, 100_000);
        // Fixed seed: the same 32 (offset, limit) pairs on every run.
        let mut seed: u64 = 60;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed >> 33
        };
        let plans: Vec<(usize, usize)> = (0..32)
            .map(|_| {
                let offset = usize::try_from(next()).expect("fits") % total;
                let limit = [1, 100, 500][usize::try_from(next()).expect("fits") % 3];
                (offset, limit)
            })
            .collect();
        let barrier = std::sync::Barrier::new(plans.len());
        let replies = Mutex::new(Vec::new());
        let started = Instant::now();
        std::thread::scope(|scope| {
            for &(offset, limit) in &plans {
                let (server, barrier, replies) = (&server, &barrier, &replies);
                scope.spawn(move || {
                    let (target, _) = members_target(server, offset, limit);
                    barrier.wait();
                    let sent = Instant::now();
                    let reply = server.get(&target);
                    replies
                        .lock()
                        .expect("lock")
                        .push((reply, offset, limit, sent.elapsed()));
                });
            }
        });
        let elapsed = started.elapsed();
        let replies = replies.into_inner().expect("lock");
        let mut outcomes = HashMap::<String, usize>::new();
        let mut slowest_served = Duration::ZERO;
        for (reply, offset, limit, took) in &replies {
            match reply.status {
                200 => {
                    let page = reply.json();
                    let rows = page["rows"].as_array().expect("rows").len();
                    assert_eq!(rows, (*limit).min(total - offset), "a complete page");
                    assert_eq!(page["total"], total);
                    slowest_served = slowest_served.max(*took);
                    *outcomes.entry("200".to_owned()).or_default() += 1;
                }
                503 => {
                    assert_eq!(reply.kind(), "busy");
                    assert!(reply.head.contains("\r\nRetry-After: 1"), "{}", reply.head);
                    let reason = reply.json()["reason"]
                        .as_str()
                        .expect("a reason")
                        .to_owned();
                    assert!(
                        reason == "queue-full" || reason == "wait-expired",
                        "{reason}"
                    );
                    *outcomes.entry(format!("503 {reason}")).or_default() += 1;
                }
                other => panic!("status {other}: {}", reply.body),
            }
        }
        assert_eq!(replies.len(), 32);
        let state = server.shared.admission.slots();
        assert!(
            state.most_active <= MAX_ACTIVE_HEAVY,
            "{}",
            state.most_active
        );
        assert!(
            state.most_queued <= MAX_QUEUED_HEAVY,
            "{}",
            state.most_queued
        );
        assert_eq!((state.active, state.queue.len()), (0, 0));
        assert!(outcomes.get("200").copied().unwrap_or(0) >= MAX_ACTIVE_HEAVY);
        println!(
            "test 60 burst: 32 requests on a key of {total} members; outcomes {outcomes:?}; \
             most active {}, most queued {}; active and queued afterwards {} and {}; \
             slowest served {slowest_served:?}; all in {elapsed:?}",
            state.most_active,
            state.most_queued,
            state.active,
            state.queue.len(),
        );
    }
}
