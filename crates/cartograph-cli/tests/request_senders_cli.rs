//! Which calls that name an address are requests, through the real binary.
//!
//! An object with a `url` is a request only when the function it is given to
//! sends it (#300): a mock handler, a log line, an analytics event and a menu
//! entry name the same address. And a request keeps being one when it is
//! awaited with type arguments (#307).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

const ROUTES: &str = "from fastapi import FastAPI\napp = FastAPI()\n\
    @app.get('/api/orders')\ndef list_orders(): return []\n";

impl Tree {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "cartograph-senders-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self { root };
        for (path, contents) in [("server/main.py", ROUTES)].iter().chain(files) {
            let path = tree.root.join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
            std::fs::write(path, contents).expect("write");
        }
        tree
    }

    fn run(&self, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(arguments)
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// What becomes of the call on each of `lines` of `file`: `sent` when it is
    /// joined to the route, the reason when it is refused, `none` when it is
    /// not taken for a request.
    fn decisions(&self, file: &str, lines: impl Iterator<Item = usize>) -> Vec<String> {
        let report: Value =
            serde_json::from_str(&self.run(&["match", "--json"])).expect("match emits JSON");
        let matches = report["matches"].as_array().expect("matches");
        let decide = |line: usize| {
            let mut on_line = matches
                .iter()
                .filter(|m| m["client_file"] == file && m["client_line"] == line);
            let Some(decision) = on_line.next() else {
                return "none".to_owned();
            };
            assert!(on_line.next().is_none(), "two requests on line {line}");
            match decision["status"].as_str().unwrap_or_default() {
                "exact" | "strong" => "sent".to_owned(),
                "unsupported" => decision["unsupported_reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                other => other.to_owned(),
            }
        };
        lines.map(decide).collect()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const SENT: &str = "sent";
const NONE: &str = "none";
const UNKNOWN: &str = "SenderUnknown";

/// Checks each call of a file that starts with `header`, one to a line.
fn calls(files: &[(&str, &str)], header: &str, cases: &[(&str, &str)]) {
    let mut source = format!("{header}\n");
    for (call, _) in cases {
        let _ = writeln!(source, "{call}");
    }
    let mut files = files.to_vec();
    files.push(("web/a.ts", &source));
    let first = header.lines().count();
    let lines = first + 1..=first + cases.len();
    let found = Tree::new(&files).decisions("web/a.ts", lines);
    for ((call, expected), found) in cases.iter().zip(&found) {
        assert_eq!(found, expected, "{call}");
    }
}

/// #300 as reported.
#[test]
fn mocks_logs_and_events_are_not_requests() {
    calls(
        &[],
        "import { http, HttpResponse } from 'msw';",
        &[
            (
                "export const h = [http.get('/api/orders', () => HttpResponse.json([]))];",
                NONE,
            ),
            (
                "cy.intercept('GET', '/api/orders', { fixture: 'orders.json' });",
                NONE,
            ),
            (
                "cy.intercept({ method: 'GET', url: '/api/orders' }, []);",
                NONE,
            ),
            (
                "analytics.track({ url: '/api/orders', event: 'open' });",
                UNKNOWN,
            ),
            (
                "logger.info({ url: '/api/orders', method: 'GET', status: 200 });",
                UNKNOWN,
            ),
        ],
    );
}

#[test]
fn what_a_mock_library_makes_answers_requests_too() {
    calls(
        &[],
        "import { createOpenApiHttp } from 'openapi-msw';\nimport nock from 'nock';\n\
         import httpMocks from 'node-mocks-http';\nimport axios from 'axios';\n\
         const http = createOpenApiHttp();\nconst scope = nock('http://localhost');\n\
         const { rest } = require('msw');",
        &[
            ("http.get('/api/orders', () => 1);", NONE),
            ("scope.get('/api/orders').reply(200);", NONE),
            (
                "nock('http://localhost').get('/api/orders').reply(200);",
                NONE,
            ),
            ("rest.get('/api/orders', resolver);", NONE),
            ("fetchMock.get('/api/orders', { body: [] });", NONE),
            (
                "httpMocks.createRequest({ method: 'GET', url: '/api/orders' });",
                NONE,
            ),
            // The library in the same file does not hide what is sent.
            ("axios.get('/api/orders');", SENT),
            ("fetch('/api/orders');", SENT),
            ("cy.request({ method: 'GET', url: '/api/orders' });", SENT),
            // Another binding of the name is not the library's.
            ("function f(scope: any) { scope.get('/api/orders'); }", SENT),
        ],
    );
}

#[test]
fn an_object_only_handled_or_asserted_is_no_request() {
    calls(
        &[],
        "import { h } from './h';",
        &[
            ("console.log({ method: 'GET', url: '/api/orders' });", NONE),
            (
                "JSON.stringify({ method: 'GET', url: '/api/orders' });",
                NONE,
            ),
            (
                "expect(sent).toEqual({ method: 'GET', url: '/api/orders' });",
                NONE,
            ),
            (
                "app.route({ method: 'GET', url: '/api/orders', handler: h });",
                NONE,
            ),
            (
                "app.route({ method: 'GET', url: '/api/orders', handler() {} });",
                NONE,
            ),
        ],
    );
}

/// Whether these send is not written, so each is refused in the open.
#[test]
fn a_function_not_known_to_send_is_refused() {
    calls(
        &[],
        "import { openPage } from 'elsewhere';",
        &[
            (
                "menu.push({ title: 'Orders', url: '/api/orders' });",
                UNKNOWN,
            ),
            ("router.push({ url: '/api/orders' });", UNKNOWN),
            ("openPage(browser, { url: '/api/orders' });", UNKNOWN),
            ("trackApi({ url: '/api/orders' });", UNKNOWN),
            (
                "logRequest({ method: 'GET', url: '/api/orders' });",
                UNKNOWN,
            ),
            (
                "const [s, set] = useState({ url: '/api/orders' });",
                UNKNOWN,
            ),
        ],
    );
}

#[test]
fn a_function_named_or_described_as_sending_is_a_request() {
    calls(
        &[],
        "import { customInstance } from 'elsewhere';",
        &[
            ("SupersetClient.get({ endpoint: '/api/orders' });", SENT),
            ("channel.get({ url: '/api/orders', success() {} });", SENT),
            ("$.ajax({ url: '/api/orders' });", SENT),
            ("useFetch({ url: '/api/orders' });", SENT),
            ("__request(OpenAPI, { url: '/api/orders' });", SENT),
            ("httpClient.run({ url: '/api/orders' });", SENT),
            ("request(Object.assign({ url: '/api/orders' }, o));", SENT),
            // Orval's generated functions: only the object says it.
            (
                "customInstance<Order[]>({ url: '/api/orders', method: 'GET' });",
                SENT,
            ),
        ],
    );
}

/// The project's own function decides what neither its name nor the object
/// does.
#[test]
fn a_project_function_is_read_to_see_whether_it_sends() {
    let library = "import axios from 'axios';\nconst instance = axios.create();\n\
        export default instance;\n\
        export function useTable(o: any) { return () => axios.get(o.url, { params: {} }); }\n\
        export const useList = ({ url }: any) => fetch(`${url}?page=1`);\n\
        export const send = (config: any) => instance(config);\n\
        export const run = (config: any) => axios.request({ ...config, timeout: 1 });\n\
        export function openPage(o: any) { fetch('/other'); window.open(o.url); }\n";
    calls(
        &[("web/lib.ts", library)],
        "import made, { useTable, useList, send, run, openPage } from './lib';",
        &[
            ("useTable({ url: '/api/orders' });", SENT),
            ("useList({ url: '/api/orders' });", SENT),
            ("send({ url: '/api/orders' });", SENT),
            ("run({ url: '/api/orders' });", SENT),
            ("made({ url: '/api/orders' });", SENT),
            ("openPage({ url: '/api/orders' });", UNKNOWN),
        ],
    );
}

/// Nor does its code have to send it itself: it hands it on.
#[test]
fn a_function_that_hands_the_request_on_sends_it() {
    let request = "export const request = async (o: any) => (await fetch(o.url, o)).json();\n";
    let library = "import { request } from './request';\n\
        export function load({ url }: any) { return request({ url }); }\n\
        export const send = (options: any) => request(options);\n\
        export const go = async (o: any) => { const { url, ...rest } = o; await request<any>({ url, ...rest }); };\n\
        export const chain = (o: any) => load({ ...o, retry: 1 });\n\
        export const renamed = ({ url: path }: any) => request('GET', `${BASE}${path}`);\n\
        export function open(o: any) { const r = new XMLHttpRequest(); r.open('GET', o.url); r.send(); }\n\
        export function hook(o: any) { useEffect(() => { ky.get(o.url); }, []); }\n\
        export function count(o: any) { api.post('/events', o); }\n\
        export const audit = ({ url }: any) => fetch(LOG_URL, { method: 'POST', body: url });\n\
        export function visit(o: any, id: number) { fetchUser(id); window.open(o.url); }\n\
        export const cached = (o: any) => cache.get(o.url);\n\
        export const loop = (o: any) => again(o);\nexport const again = (o: any) => loop(o);\n";
    calls(
        &[("web/request.ts", request), ("web/lib.ts", library)],
        "import { load, send, go, chain, renamed, open, hook, count, audit, visit, cached, loop } from './lib';",
        &[
            ("load({ url: '/api/orders' });", SENT),
            ("send({ url: '/api/orders' });", SENT),
            ("go({ url: '/api/orders' });", SENT),
            ("chain({ url: '/api/orders' });", SENT),
            ("renamed({ url: '/api/orders' });", SENT),
            ("open({ url: '/api/orders' });", SENT),
            ("hook({ url: '/api/orders' });", SENT),
            // What these request is something else.
            ("count({ url: '/api/orders' });", UNKNOWN),
            ("audit({ url: '/api/orders' });", UNKNOWN),
            ("visit({ url: '/api/orders' }, 1);", UNKNOWN),
            ("cached({ url: '/api/orders' });", UNKNOWN),
            ("loop({ url: '/api/orders' });", UNKNOWN),
        ],
    );
}

/// A name may say nothing where it is used, and what it holds say it.
#[test]
fn what_a_name_holds_may_say_that_it_sends() {
    calls(
        &[],
        "import load from '@acme/request';\nimport { request as go } from 'elsewhere';\n\
         import { track as note } from 'elsewhere';\n\
         const { run } = useRequest();\nconst things = new ThingsApi();\nconst { show } = useMenu();",
        &[
            ("load({ url: '/api/orders' });", SENT),
            ("go({ url: '/api/orders' });", SENT),
            ("run({ url: '/api/orders' });", SENT),
            ("things.load({ url: '/api/orders' });", SENT),
            ("note({ url: '/api/orders' });", UNKNOWN),
            ("show({ url: '/api/orders' });", UNKNOWN),
            (
                "function f(run: any) { run({ url: '/api/orders' }); }",
                UNKNOWN,
            ),
        ],
    );
}

#[test]
fn a_mock_servers_routes_are_not_requests() {
    calls(
        &[],
        "import { createServer } from 'miragejs';",
        &[
            (
                "createServer({ routes() { this.get('/api/orders'); } });",
                NONE,
            ),
            (
                "class A { load() { return api.get('/api/orders'); } }",
                SENT,
            ),
        ],
    );
    // A project's own Cypress command that sends one is a request.
    calls(
        &[],
        "declare const cy: any;",
        &[
            (
                "cy.apiRequest({ method: 'GET', url: '/api/orders' });",
                SENT,
            ),
            ("cy.visit({ url: '/api/orders' });", NONE),
        ],
    );
}

/// The refusal names the route, and says what is in doubt.
#[test]
fn the_refusal_says_what_is_in_doubt() {
    let tree = Tree::new(&[(
        "web/a.ts",
        "track({ url: '/api/orders' });\ntrack({ url: '/no/such' });\n",
    )]);
    let text = tree.run(&["match"]);
    for expected in [
        "UNSUPPORTED — SenderUnknown",
        "url `/api/orders` is given to a function that is not known to send requests",
        "→ list_orders  (fits, if it is a request)",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    // One that fits no route is not in doubt: nothing depends on it.
    assert_eq!(tree.decisions("web/a.ts", 1..=2), [UNKNOWN, "no-match"]);
}

/// A function whose only "request" may be none is not a wrapper of one, so
/// its callers get no edge to it.
#[test]
fn a_doubtful_request_makes_no_wrapper() {
    let caller = "import { visit } from './a';\nexport function page() { visit(); }\n";
    let wrapper =
        |call: &str| format!("export function visit() {{ {call}({{ url: '/api/orders' }}); }}\n");
    for (call, edges) in [("track", 0), ("request", 1)] {
        let tree = Tree::new(&[("web/a.ts", &wrapper(call)), ("web/b.ts", caller)]);
        let report: Value =
            serde_json::from_str(&tree.run(&["match", "--json"])).expect("match emits JSON");
        assert_eq!(report["totals"]["client_call_edges"], edges, "{call}");
    }
}

/// #307 as reported: with `<T>`, the grammar calls `await axios.get`.
#[test]
fn an_awaited_request_with_type_arguments_is_followed() {
    let tree = Tree::new(&[(
        "web/a.ts",
        "import axios from 'axios';\n\
         export async function a() { const { data } = await axios.get<O[]>('/api/orders'); return data; }\n\
         export async function b() { return (await axios.get<O[]>('/api/orders')).data; }\n\
         export async function c() { void axios.get<O[]>('/api/orders'); }\n\
         export async function page() { return await a<O>(); }\n",
    )]);
    assert_eq!(
        tree.decisions("web/a.ts", 1..=5),
        [NONE, SENT, SENT, SENT, NONE]
    );
    let trace = tree.run(&["trace", "page", "--path"]);
    assert!(trace.contains("list_orders"), "{trace}");
}

/// A case of `request_senders/cases.txt`: its name, what is expected, and its
/// files.
type Case = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static str)>,
);

fn cases() -> Vec<Case> {
    let text = include_str!("request_senders/cases.txt");
    let read = |case: &'static str| {
        let (title, files) = case.split_once('\n').expect("a case has files");
        let (name, expected) = title.rsplit_once(": ").expect("a case is titled");
        let files = files.split("--- ").filter(|file| !file.trim().is_empty());
        let files = files.map(|file| file.split_once('\n').expect("a file has text"));
        (name, expected.trim(), files.collect())
    };
    text.split("### ").skip(1).map(read).collect()
}

/// The shapes in which a project reaches the function that sends its requests,
/// and those that only look like it. Losing one of the first loses a true edge;
/// taking one of the second for a request claims a false one.
#[test]
fn every_way_a_request_is_handed_on_is_decided() {
    let cases = cases();
    assert!(cases.len() > 100, "only {} cases were read", cases.len());
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let run = |cases: &[Case]| {
            let wrong = cases.iter().filter_map(|(name, expected, files)| {
                let (path, line) = files
                    .iter()
                    .find_map(|(path, text)| {
                        let line = text.lines().position(|line| line.contains("//?"))?;
                        Some((*path, line + 1))
                    })
                    .expect("a case marks a call");
                let found = &Tree::new(files).decisions(path, std::iter::once(line))[0];
                (found != expected).then(|| format!("{name}: expected {expected}, found {found}"))
            });
            wrong.collect::<Vec<_>>()
        };
        let parts = cases.chunks(cases.len().div_ceil(threads));
        let running: Vec<_> = parts.map(|part| scope.spawn(move || run(part))).collect();
        let finished = running
            .into_iter()
            .map(|part| part.join().expect("no panic"));
        finished.flatten().collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The names a file calls are looked up, not searched for: each of these calls
/// once read every statement of the file, and 4,000 took half a minute.
#[test]
fn many_calls_of_unknown_functions_are_decided_quickly() {
    let mut source = String::new();
    for at in 0..4000 {
        let _ = writeln!(source, "menu{at}({{ url: '/api/orders' }});");
    }
    let tree = Tree::new(&[("web/a.ts", &source)]);
    let started = std::time::Instant::now();
    assert_eq!(tree.decisions("web/a.ts", 4000..=4000), [UNKNOWN]);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}
