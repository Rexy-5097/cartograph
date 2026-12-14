//! End-to-end dynamic URL resolution: source → symbolic value → canonical
//! route → match decision or refusal.
//!
//! Slices 3, 7 and 8. The refusal cases are the load-bearing half: M05's
//! obvious failure mode is that resolving more URLs produces more matches,
//! including wrong ones.

use cartograph_core::Provenance;
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::{FileAnalysis, SourceLanguage};
use cartograph_resolver::{
    MatchStatus, NormalizationNote, RouteIndex, UnsupportedReason, add_edge_for_match,
    collect_exported_constants, match_client, normalize_client_call, normalize_route_declaration,
    resolve_url, scope_for_file, with_resolved_url,
};

/// One client call's outcome: status, refusal reason, and the derived URL.
type Decision = (MatchStatus, Option<UnsupportedReason>, String);

/// A whole project: several files, analysed, resolved and matched.
struct Project {
    files: Vec<FileAnalysis>,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let mut analyzer = Analyzer::new().expect("grammars load");
        Self {
            files: files
                .iter()
                .map(|(path, src)| analyzer.analyze_source(path, src).expect("fixture parses"))
                .collect(),
        }
    }

    /// Runs the full M05 → M03 → M04 pipeline, returning decisions and edges.
    fn run(&self) -> (Vec<Decision>, usize, ArchitectureGraph) {
        let exported = collect_exported_constants(&self.files);
        let routes = self.files.iter().flat_map(|f| {
            f.routes
                .iter()
                .map(move |r| normalize_route_declaration(r, &f.path, f.language))
        });
        let index = RouteIndex::build(routes);

        let mut decisions = Vec::new();
        let mut graph = ArchitectureGraph::new();
        let mut edges = 0;

        for file in &self.files {
            let scope = scope_for_file(file, &exported);
            for call in &file.http_calls {
                // M05: resolve the URL if it is not already literal.
                let resolved = resolve_url(call, file, &scope);
                let effective = resolved
                    .as_ref()
                    .map_or_else(|| call.clone(), |r| with_resolved_url(call, r));
                let derived = resolved
                    .as_ref()
                    .map_or_else(|| format!("{:?}", call.url), |r| r.value.to_string());

                // M03/M04 unchanged.
                let canonical = normalize_client_call(&effective, &file.path, file.language);
                let result = match_client(&canonical, &index);
                if add_edge_for_match(&mut graph, &result, None)
                    .expect("graph accepts its own endpoints")
                    .is_some()
                {
                    edges += 1;
                }
                decisions.push((result.status, result.unsupported_reason, derived));
            }
        }
        (decisions, edges, graph)
    }
}

const ORDERS_API: &str = r#"
from fastapi import FastAPI
app = FastAPI()

@app.post("/api/v1/orders")
async def create_order(payload: dict):
    pass

@app.get("/api/v1/orders/{id}")
async def get_order(id: str):
    pass
"#;

// ── Slice 3: cross-file module constants ────────────────────────────

#[test]
fn an_imported_constant_resolves_the_url_and_produces_an_edge() {
    // The milestone's headline case: M04 refused this outright.
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.post(`${API_BASE}/orders`, {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, graph) = project.run();
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        decisions[0].2, "/api/v1/orders",
        "URL fully resolved across files"
    );
    assert_eq!(decisions[0].0, MatchStatus::Exact);
    assert_eq!(edges, 1);

    let edge = graph.edges().next().unwrap();
    assert_eq!(edge.provenance(), Provenance::RouteMatcher);
    assert!(
        graph.node(edge.target()).unwrap().name() == "create_order",
        "the chain reaches the handler"
    );
}

#[test]
fn an_imported_constant_with_an_unknown_suffix_still_matches_a_parameter() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.get(`${API_BASE}/orders/${orderId}`);"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/orders/{unknown}");
    assert_eq!(
        decisions[0].0,
        MatchStatus::Strong,
        "the id position stays undetermined"
    );
    assert_eq!(edges, 1);
}

#[test]
fn an_aliased_import_binds_under_its_local_name() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE as ROOT } from "./config";
await axios.post(`${ROOT}/orders`, {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);
    assert_eq!(project.run().0[0].0, MatchStatus::Exact);
}

// ── NEGATIVE: what must not resolve ─────────────────────────────────

#[test]
fn a_constant_that_is_not_exported_is_not_visible_to_importers() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"const API_BASE = "/api/v1";"#), // no export
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.post(`${API_BASE}/orders`, {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(
        decisions[0].1,
        Some(UnsupportedReason::ClientPrefixUnresolved),
        "an unexported constant is not visible; resolving it would assert what the module cannot see"
    );
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn a_package_import_is_not_followed() {
    let project = Project::new(&[
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "some-package";
await axios.post(`${API_BASE}/orders`, {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(
        decisions[0].1,
        Some(UnsupportedReason::ClientPrefixUnresolved)
    );
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn an_environment_backed_prefix_is_refused_not_matched() {
    let project = Project::new(&[
        (
            "web/src/orders.ts",
            r"await axios.post(`${process.env.API_URL}/orders`, {});",
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(
        decisions[0].2, "{env:API_URL}/orders",
        "the variable is named, never read"
    );
    assert_eq!(
        decisions[0].1,
        Some(UnsupportedReason::ClientPrefixUnresolved),
        "an unknown prefix means an unknown segment count"
    );
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn an_unsupported_expression_is_refused_not_matched() {
    let project = Project::new(&[
        (
            "web/src/orders.ts",
            r"await axios.post(`${buildBase()}/orders`, {});",
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert!(decisions[0].2.contains("{unsupported}"));
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn a_resolved_url_to_a_different_resource_still_does_not_match() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/users.ts",
            r#"import { API_BASE } from "./config";
await axios.post(`${API_BASE}/users`, {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/users", "resolved correctly…");
    assert_eq!(
        decisions[0].0,
        MatchStatus::NoMatch,
        "…and still does not match orders"
    );
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn a_resolved_url_with_the_wrong_method_still_does_not_match() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.delete(`${API_BASE}/orders`);"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(
        decisions[0].0,
        MatchStatus::NoMatch,
        "DELETE reaches no declared route"
    );
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn resolution_does_not_let_a_catch_all_swallow_unrelated_calls() {
    // M04's hardest-won lesson must survive M05: a route with no
    // discriminating static segment accepts a whole class of paths.
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.post(`${API_BASE}/orders`, {});"#,
        ),
        (
            "api/catchall.py",
            r#"
from fastapi import FastAPI
app = FastAPI()

@app.post("/{path:path}")
async def catch_all(path: str):
    pass
"#,
        ),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/orders", "the URL resolved…");
    assert_eq!(
        decisions[0].0,
        MatchStatus::Ambiguous,
        "…but a bare catch-all is still not evidence about this call"
    );
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn a_resolved_url_facing_two_equal_routes_is_ambiguous() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.post(`${API_BASE}/orders/${id}`, {});"#,
        ),
        (
            "api/a.py",
            r#"
from fastapi import FastAPI
app = FastAPI()

@app.post("/api/orders/{id}")
async def by_id(id: str):
    pass

@app.post("/api/orders/{slug}")
async def by_slug(slug: str):
    pass
"#,
        ),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].0, MatchStatus::Ambiguous);
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

#[test]
fn an_empty_url_produces_no_edge() {
    let project = Project::new(&[
        ("web/src/orders.ts", r#"await axios.post("", {});"#),
        ("api/orders.py", ORDERS_API),
    ]);
    let (_, edges, _) = project.run();
    assert_eq!(edges, 0, "NO EDGE IS PRODUCED");
}

// ── Differential: M04 behaviour is preserved ────────────────────────

#[test]
fn literal_urls_behave_exactly_as_they_did_before_m05() {
    // A literal URL needs no evaluation, so resolve_url declines it and the
    // M04 path runs untouched.
    let project = Project::new(&[
        (
            "web/src/orders.ts",
            r#"await axios.post("/api/v1/orders", {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, graph) = project.run();
    assert_eq!(decisions[0].0, MatchStatus::Exact);
    assert_eq!(edges, 1);
    assert_eq!(
        graph.edges().next().unwrap().confidence().to_string(),
        "0.98"
    );
}

// ── Slice 8: evidence ───────────────────────────────────────────────

#[test]
fn the_edge_evidence_explains_how_the_url_was_derived() {
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.get(`${API_BASE}/orders/${orderId}`);"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);
    let (_, _, graph) = project.run();

    let edge = graph.edges().next().expect("one edge");
    let evidence = edge.evidence().as_str();
    assert!(
        evidence.contains("/api/v1/orders"),
        "the derived route must appear: {evidence}"
    );
    assert!(
        !evidence.contains("orderId\": \"") && !evidence.contains("undefined"),
        "an undetermined value must never appear as a value: {evidence}"
    );
}

#[test]
fn python_clients_resolve_too() {
    let project = Project::new(&[
        (
            "worker/tasks.py",
            r#"
import requests

BASE = "/api/v1"

def sync():
    requests.post(f"{BASE}/orders")
"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/orders", "f-string resolved");
    assert_eq!(decisions[0].0, MatchStatus::Exact);
    assert_eq!(edges, 1);
    let _ = SourceLanguage::Python;
}

// ── T-003: a `+` chain written at the request site ──────────────────

#[test]
fn an_inline_concatenation_resolves_like_the_template_it_equals() {
    // `fetch(BASE + "/orders")` was refused while `${BASE}/orders` matched.
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
await axios.post(API_BASE + "/orders", {});
await axios.post(`${API_BASE}/orders`, {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, graph) = project.run();
    assert_eq!(decisions.len(), 2);
    assert_eq!(decisions[0].2, "/api/v1/orders", "concatenation resolved");
    assert_eq!(
        (&decisions[0].0, &decisions[0].2),
        (&decisions[1].0, &decisions[1].2),
        "the concatenation and the template are the same URL and the same decision"
    );
    assert_eq!(decisions[0].0, MatchStatus::Exact);
    assert_eq!(edges, 2);
    assert!(
        graph
            .edges()
            .all(|e| graph.node(e.target()).unwrap().name() == "create_order")
    );
}

#[test]
fn a_concatenation_of_a_local_constant_and_several_parts_resolves() {
    let project = Project::new(&[
        (
            "web/src/orders.ts",
            r#"const ROOT = "/api";
const VERSION = "v1";
export const create = () => axios.post(ROOT + "/" + VERSION + '/orders', {});"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/orders");
    assert_eq!(decisions[0].0, MatchStatus::Exact);
    assert_eq!(edges, 1);
}

#[test]
fn a_concatenation_with_an_unknown_suffix_still_matches_a_parameter() {
    // The same outcome the template form has always had.
    let project = Project::new(&[
        ("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#),
        (
            "web/src/orders.ts",
            r#"import { API_BASE } from "./config";
export function load(orderId) { return axios.get(API_BASE + "/orders/" + orderId); }
export function loadTpl(orderId) { return axios.get(`${API_BASE}/orders/${orderId}`); }"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/orders/{unknown}");
    assert_eq!(
        (&decisions[0].0, &decisions[0].2),
        (&decisions[1].0, &decisions[1].2)
    );
    assert_eq!(edges, 2);
}

#[test]
fn a_concatenation_whose_prefix_is_not_a_known_constant_is_refused() {
    // Object properties, destructured names, function-local values, calls
    // and environment values are not resolved, concatenated or not. Each must
    // produce no edge.
    for (label, client) in [
        (
            "object property",
            r#"import config from "./config";
await axios.post(config.apiBase + "/orders", {});"#,
        ),
        (
            "destructured name",
            r#"import config from "./config";
const { apiBase } = config;
await axios.post(apiBase + "/orders", {});"#,
        ),
        (
            "function-local constant",
            r#"export function create() {
  const base = "/api/v1";
  return axios.post(base + "/orders", {});
}"#,
        ),
        ("call", r#"await axios.post(buildBase() + "/orders", {});"#),
        (
            "environment value",
            r#"await axios.post(process.env.API_URL + "/orders", {});"#,
        ),
        (
            "parenthesised arithmetic",
            r#"await axios.post("/api/v" + (1 + 0) + "/orders", {});"#,
        ),
    ] {
        let project = Project::new(&[
            (
                "web/src/config.ts",
                r#"export default { apiBase: "/api/v1" };"#,
            ),
            ("web/src/orders.ts", client),
            ("api/orders.py", ORDERS_API),
        ]);
        let (decisions, edges, _) = project.run();
        assert_eq!(edges, 0, "{label}: NO EDGE IS PRODUCED, got {decisions:?}");
        assert!(
            !decisions.iter().any(|d| d.2 == "/api/v1/orders"),
            "{label}: the URL must not be invented: {decisions:?}"
        );
    }
}

#[test]
fn python_concatenation_resolves_too() {
    let project = Project::new(&[
        (
            "worker/tasks.py",
            r#"
import requests

BASE = "/api/v1"

def sync():
    requests.post(BASE + "/orders")
"#,
        ),
        ("api/orders.py", ORDERS_API),
    ]);

    let (decisions, edges, _) = project.run();
    assert_eq!(decisions[0].2, "/api/v1/orders");
    assert_eq!(decisions[0].0, MatchStatus::Exact);
    assert_eq!(edges, 1);
}

#[test]
fn a_function_local_import_hides_the_constant_from_requests_in_its_body() {
    // Seventh review, Y-06, through `resolve_url` (eighth review, Z-07).
    let project = Project::new(&[
        (
            "svc/client.py",
            "import requests\n\nBASE = \"/api/orders/\"\n\n\ndef uses_import():\n    from svc.cfg import BASE\n    return requests.get(BASE)\n\n\ndef uses_constant():\n    return requests.get(BASE)\n",
        ),
        (
            "api/views.py",
            "from fastapi import APIRouter\n\nrouter = APIRouter()\n\n\n@router.get(\"/api/orders/\")\ndef orders():\n    return []\n",
        ),
    ]);
    let (decisions, _, _) = project.run();
    let derived: Vec<&str> = decisions.iter().map(|d| d.2.as_str()).collect();
    assert_eq!(decisions.len(), 2, "{decisions:?}");
    assert_ne!(
        derived[0], "/api/orders/",
        "the local import was read as the constant"
    );
    assert_eq!(derived[1], "/api/orders/");
}

#[test]
fn inventree_audit_resolves_only_one_argument_enum_wrappers_with_a_proven_prefix() {
    let mut parser = Analyzer::new().unwrap();
    let mut files = Vec::new();
    for (path, source) in [
        (
            "paths.ts",
            "export enum Paths { List='orders/', Raw='/auth/', Dynamic='items/:id' }",
        ),
        (
            "helper.ts",
            r"
            function prefix(){return '/v1/';}
            export function url(p: string, id?: number) {
                let path=p;
                if (!path.startsWith('/')) { path = prefix() + path; }
                if (path && id) { path += id; }
                return path;
            }
            export function other(p:string) {return '/somewhere/';}
        ",
        ),
        (
            "index.ts",
            "export {Paths} from './paths'; export {url,other} from './helper';",
        ),
        (
            "caller.ts",
            r"
            import {Paths,url,other} from './index';
            api.get(url(Paths.List));
            api.get(url(Paths.Raw));
            api.get(url(Paths.Dynamic));
            api.get(url(Paths.List,1));
            api.get(other(Paths.List));
            function shadow(Paths:any){api.get(url(Paths.List));}
        ",
        ),
    ] {
        files.push(parser.analyze_source(path, source).unwrap());
    }
    let modules = cartograph_resolver::ModuleIndex::build(&files);
    let urls: Vec<_> = files[3]
        .http_calls
        .iter()
        .map(|c| {
            cartograph_resolver::dynamic::resolve_enum_url(c, &files[3], &modules)
                .and_then(|r| r.value.as_literal())
        })
        .collect();
    assert_eq!(
        urls,
        vec![
            Some("/v1/orders/".to_owned()),
            Some("/auth/".to_owned()),
            None,
            None,
            None,
            None
        ]
    );
}

// ── #125: a second argument through the detail branch ─────────────────

/// `InvenTree`'s `apiUrl` (`src/frontend/lib/functions/Api.tsx` at
/// `d96174c`), down to its formatting: the second argument replaces `:id`
/// or is appended as a final segment, and only when it is truthy.
const DETAIL_HELPER: &str = r"
export function apiPrefix(): string {
  return '/api/';
}

export function apiUrl(
  endpoint: ApiEndpoints | string,
  pk?: any,
  pathParams?: PathParams
): string {
  let _url = endpoint;

  // If the URL does not start with a '/', add the API prefix
  if (!_url.startsWith('/')) {
    _url = apiPrefix() + _url;
  }

  if (_url && pk) {
    if (_url.indexOf(':id') >= 0) {
      _url = _url.replace(':id', `${pk}`);
    } else {
      _url += `${pk}/`;
    }
  }

  if (_url && pathParams) {
    for (const key in pathParams) {
      _url = _url.replace(`:${key}`, `${pathParams[key]}`);
    }
  }

  return _url;
}
";

const DETAIL_ENUM: &str = "export enum ApiEndpoints { part_list = 'part/', \
     entry_list = 'selection/:id/entry/', last = 'part/:id', bare = 'part', \
     word = 'part/:identity/', two = 'a/:id/b/:pk/' }";

/// Each call's resolved path, with an unknown position shown as `{name}`,
/// or `None` where the call is refused.
fn helper_paths(helper: &str, calls: &str) -> Vec<Option<String>> {
    let mut parser = Analyzer::new().unwrap();
    let files = vec![
        parser.analyze_source("enums.ts", DETAIL_ENUM).unwrap(),
        parser.analyze_source("api.ts", helper).unwrap(),
        parser.analyze_source("caller.ts", calls).unwrap(),
    ];
    let modules = cartograph_resolver::ModuleIndex::build(&files);
    files[2]
        .http_calls
        .iter()
        .map(|call| {
            cartograph_resolver::dynamic::resolve_enum_url(call, &files[2], &modules).map(|r| {
                r.value
                    .parts()
                    .iter()
                    .map(|part| match part {
                        cartograph_resolver::SymbolicValue::Literal { value } => value.clone(),
                        cartograph_resolver::SymbolicValue::Unknown { name } => {
                            format!("{{{name}}}")
                        }
                        other => panic!("unexpected part {other:?}"),
                    })
                    .collect::<String>()
            })
        })
        .collect()
}

#[test]
fn a_supplied_second_argument_takes_the_detail_branch() {
    let paths = helper_paths(
        DETAIL_HELPER,
        r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.part_list));
        api.patch(apiUrl(ApiEndpoints.part_list, pk), {});
        api.get(apiUrl(ApiEndpoints.part_list, row.pk));
        api.get(apiUrl(ApiEndpoints.entry_list, id));
        api.get(apiUrl(ApiEndpoints.last, id));
        ",
    );
    assert_eq!(
        paths,
        vec![
            Some("/api/part/".to_owned()),
            Some("/api/part/{pk}/".to_owned()),
            Some("/api/part/{row.pk}/".to_owned()),
            Some("/api/selection/{id}/entry/".to_owned()),
            Some("/api/part/{id}".to_owned()),
        ]
    );
}

#[test]
fn a_falsy_literal_second_argument_is_no_argument() {
    let paths = helper_paths(
        DETAIL_HELPER,
        r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.part_list, undefined));
        api.get(apiUrl(ApiEndpoints.part_list, null));
        api.get(apiUrl(ApiEndpoints.part_list, 0));
        api.get(apiUrl(ApiEndpoints.part_list, ''));
        api.get(apiUrl(ApiEndpoints.part_list, false));
        api.get(apiUrl(ApiEndpoints.part_list, void 0));
        api.get(apiUrl(ApiEndpoints.part_list, (undefined)));
        api.get(apiUrl(ApiEndpoints.part_list, -0));
        api.get(apiUrl(ApiEndpoints.part_list, 0n));
        api.get(apiUrl(ApiEndpoints.part_list, 0x0));
        api.get(apiUrl(ApiEndpoints.part_list, NaN));
        api.get(apiUrl(ApiEndpoints.part_list, ``));
        api.get(apiUrl(ApiEndpoints.part_list, 1));
        api.get(apiUrl(ApiEndpoints.part_list, 0x10));
        ",
    );
    let list = Some("/api/part/".to_owned());
    let mut expected = vec![list; 12];
    expected.push(Some("/api/part/{1}/".to_owned()));
    expected.push(Some("/api/part/{0x10}/".to_owned()));
    assert_eq!(paths, expected);
}

#[test]
fn a_falsy_second_argument_resolves_through_a_helper_with_no_detail_branch() {
    // The branch on the second parameter is skipped, so its shape is irrelevant.
    let helper = DETAIL_HELPER.replace("_url += `${pk}/`;", "_url += pk;");
    let paths = helper_paths(
        &helper,
        r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.part_list, undefined));
        ",
    );
    assert_eq!(paths, vec![Some("/api/part/".to_owned())]);
}

#[test]
fn the_detail_branch_may_quote_its_placeholder_either_way() {
    let helper = DETAIL_HELPER
        .replace("indexOf(':id')", "indexOf(\":id\")")
        .replace("replace(':id',", "replace(\":id\",");
    let paths = helper_paths(
        &helper,
        r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.entry_list, id));
        ",
    );
    assert_eq!(paths, vec![Some("/api/selection/{id}/entry/".to_owned())]);
}

#[test]
fn a_detail_branch_on_the_third_parameter_does_not_admit_a_second_argument() {
    // The detail-shaped branch tests `pathParams`, so a supplied `pk` reaches
    // no branch this subset has read.
    let helper = DETAIL_HELPER
        .replace("if (_url && pk) {", "if (_url && pathParams) {")
        .replace("`${pk}`", "`${pathParams}`")
        .replace("`${pk}/`", "`${pathParams}/`")
        .replace(
            "  if (_url && pathParams) {\n    for",
            "  if (_url && pk) {\n    for",
        );
    assert!(
        helper.contains("if (_url && pk) {\n    for"),
        "fixture drifted"
    );
    let paths = helper_paths(
        &helper,
        r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.part_list, pk));
        ",
    );
    assert_eq!(paths, vec![None]);
}

#[test]
fn a_detail_path_that_is_not_one_whole_segment_is_refused() {
    let paths = helper_paths(
        DETAIL_HELPER,
        r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.bare, pk));
        api.get(apiUrl(ApiEndpoints.word, pk));
        api.get(apiUrl(ApiEndpoints.two, pk));
        api.get(apiUrl(ApiEndpoints.part_list, pk, { a: 1 }));
        api.get(apiUrl(ApiEndpoints.part_list, ...rest));
        api.get(apiUrl(ApiEndpoints.entry_list));
        ",
    );
    // No trailing slash, `:id` inside a longer segment, a second placeholder,
    // a third argument, a spread, and a placeholder the call leaves unfilled.
    assert_eq!(paths, vec![None; 6]);
}

#[test]
fn only_the_exact_detail_branch_admits_a_second_argument() {
    let call = r"
        import { ApiEndpoints } from './enums';
        import { apiUrl } from './api';
        api.get(apiUrl(ApiEndpoints.part_list, pk));
        api.get(apiUrl(ApiEndpoints.part_list));
    ";
    for (variant, from, to) in [
        // The argument glued on with no separator.
        ("glued", "_url += `${pk}/`;", "_url += pk;"),
        // A different placeholder.
        ("placeholder", "_url.indexOf(':id')", "_url.indexOf(':pk')"),
        // A conversion the subset does not read.
        ("converted", "`${pk}`);", "String(pk));"),
        // A second branch on the same argument after the detail branch.
        (
            "second branch",
            "  if (_url && pathParams) {",
            "  if (_url && pk) {\n    _url += 'x/';\n  }\n\n  if (_url && pathParams) {",
        ),
    ] {
        assert!(DETAIL_HELPER.contains(from), "{variant}: fixture drifted");
        let helper = DETAIL_HELPER.replace(from, to);
        assert_eq!(
            helper_paths(&helper, call),
            vec![None, Some("/api/part/".to_owned())],
            "{variant}: a supplied argument must be refused; an omitted one still resolves"
        );
    }
}

#[test]
fn the_detail_path_says_the_argument_was_taken_as_supplied() {
    let mut parser = Analyzer::new().unwrap();
    let files = vec![
        parser.analyze_source("enums.ts", DETAIL_ENUM).unwrap(),
        parser.analyze_source("api.ts", DETAIL_HELPER).unwrap(),
        parser
            .analyze_source(
                "caller.ts",
                "import { ApiEndpoints } from './enums';\nimport { apiUrl } from './api';\n\
                 api.patch(apiUrl(ApiEndpoints.part_list, pk), {});\n",
            )
            .unwrap(),
    ];
    let modules = cartograph_resolver::ModuleIndex::build(&files);
    let resolved = cartograph_resolver::dynamic::resolve_enum_url(
        &files[2].http_calls[0],
        &files[2],
        &modules,
    )
    .expect("resolves");
    assert!(
        !resolved.is_fully_known(),
        "the argument is an unknown position"
    );
    assert!(
        resolved
            .derivation
            .iter()
            .any(|d| d.contains("`pk` taken as supplied")),
        "{:?}",
        resolved.derivation
    );
}

// ── #165: a URL nothing determines is a dynamic path, not a prefix ────

/// One client call as `match` and `normalize` each see it: the match
/// decision and reason, the notes on the canonical route `match` compared,
/// and the notes `normalize` gives the call as the parser saw it.
type Reading = (
    MatchStatus,
    Option<UnsupportedReason>,
    Vec<NormalizationNote>,
    Vec<NormalizationNote>,
);

fn readings(client: &str) -> Vec<Reading> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    let files = [
        analyzer
            .analyze_source("web/src/config.ts", r#"export const API_BASE = "/api/v1";"#)
            .expect("fixture parses"),
        analyzer
            .analyze_source("web/src/orders.ts", client)
            .expect("fixture parses"),
        analyzer
            .analyze_source("api/orders.py", ORDERS_API)
            .expect("fixture parses"),
    ];
    let exported = collect_exported_constants(&files);
    let index = RouteIndex::build(files.iter().flat_map(|f| {
        f.routes
            .iter()
            .map(move |r| normalize_route_declaration(r, &f.path, f.language))
    }));
    let file = &files[1];
    let scope = scope_for_file(file, &exported);
    file.http_calls
        .iter()
        .map(|call| {
            let effective = resolve_url(call, file, &scope)
                .map_or_else(|| call.clone(), |r| with_resolved_url(call, &r));
            let compared = normalize_client_call(&effective, &file.path, file.language);
            let result = match_client(&compared, &index);
            let alone = normalize_client_call(call, &file.path, file.language);
            (
                result.status,
                result.unsupported_reason,
                compared.notes,
                alone.notes,
            )
        })
        .collect()
}

#[test]
fn a_url_returned_by_a_helper_call_is_refused_as_not_canonical() {
    // InvenTree `TreeField.tsx:234` and `OrderCalendar.tsx:154` (#165): the
    // whole URL is a call Cartograph does not follow, so nothing about its
    // prefix — or anything else — is known.
    for client in [
        "export const load = (endpoint) => axios.get(apiUrl(endpoint), {});",
        "export const save = (modelInfo, orderId) =>\n  axios.patch(apiUrl(modelInfo.api_endpoint, orderId), {});",
        "await axios.post(buildBase() + \"/orders\", {});",
    ] {
        let read = readings(client);
        assert_eq!(read.len(), 1, "{client}");
        let (status, reason, compared, alone) = &read[0];
        assert_eq!(*status, MatchStatus::Unsupported, "{client}");
        assert_eq!(
            *reason,
            Some(UnsupportedReason::ClientPathNotCanonical),
            "{client}: the whole URL is undetermined, not just its prefix"
        );
        assert_eq!(
            compared, alone,
            "{client}: match must read the call as normalize does"
        );
        assert_eq!(alone, &vec![NormalizationNote::DynamicPathNotInterpreted]);
    }
}

#[test]
fn a_url_variable_nothing_determines_is_refused_as_not_canonical() {
    for client in [
        "export const load = (url) => axios.get(url);",
        "export const load = (row) => axios.get(row.url);",
        "await axios.get(process.env.API_URL);",
        "export const load = (a, b) => axios.get(a + b);",
    ] {
        let read = readings(client);
        let (status, reason, compared, alone) = &read[0];
        assert_eq!(*status, MatchStatus::Unsupported, "{client}");
        assert_eq!(
            *reason,
            Some(UnsupportedReason::ClientPathNotCanonical),
            "{client}"
        );
        assert_eq!(compared, alone, "{client}");
    }
}

#[test]
fn a_url_with_a_known_part_after_an_unknown_one_still_has_an_unresolved_prefix() {
    // The evaluator read these: the text after the gap is known, so the gap
    // really is a prefix of unknown length. They stay `ClientPrefixUnresolved`.
    for client in [
        "await axios.post(config.apiBase + \"/orders\", {});",
        "await axios.post(process.env.API_URL + \"/orders\", {});",
        "export const load = (url) => axios.get(`${url}`);",
        "export const load = (base) => axios.get(`${base}/orders`);",
    ] {
        let read = readings(client);
        let (status, reason, _, _) = &read[0];
        assert_eq!(*status, MatchStatus::Unsupported, "{client}");
        assert_eq!(
            *reason,
            Some(UnsupportedReason::ClientPrefixUnresolved),
            "{client}"
        );
    }
}

#[test]
fn a_url_variable_bound_to_a_constant_still_resolves_and_matches() {
    let read = readings(
        "import { API_BASE } from \"./config\";\nconst ORDERS = API_BASE + \"/orders\";\nawait axios.post(ORDERS, {});",
    );
    assert_eq!(read[0].0, MatchStatus::Exact, "{read:?}");
    assert_eq!(read[0].1, None);
}
