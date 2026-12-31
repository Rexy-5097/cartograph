//! Tracing a component through a client wrapper to the request it issues.

use std::fmt::Write as _;

use cartograph_core::EdgeKind;
use cartograph_graph::ArchitectureGraph;
use cartograph_graph::names::own_name;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{ModuleIndex, Resolution, Senders, add_client_call_edges};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

/// Call edges as `(caller, callee)` pairs.
fn call_edges(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let mut graph = ArchitectureGraph::new();
    add_client_call_edges(&mut graph, &parsed, &modules, &Senders::default(), None)
        .expect("endpoints exist");
    let mut out: Vec<(String, String)> = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::Call)
        .map(|e| {
            (
                graph.node(e.source()).unwrap().name().to_owned(),
                graph.node(e.target()).unwrap().name().to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

const SERVICES: &str = r"
export class PoolService {
    public static postPool(data) {
        return __request(OpenAPI, { method: 'POST', url: '/api/v2/pools' });
    }
}
";

// ── Positive ────────────────────────────────────────────────────────

#[test]
fn a_caller_reaches_the_function_that_issues_the_request() {
    let edges = call_edges(&[
        ("ui/gen/services.gen.ts", SERVICES),
        (
            "ui/src/useAddPool.ts",
            r#"
import { PoolService } from "../gen/services.gen";

export const useAddPool = () => PoolService.postPool({});
"#,
        ),
    ]);
    assert!(
        edges.contains(&("useAddPool".to_owned(), "PoolService.postPool".to_owned())),
        "{edges:?}"
    );
}

/// Airflow: component → hook → generated hook → generated client.
#[test]
fn a_call_chain_is_followed_through_intermediate_layers() {
    let edges = call_edges(&[
        ("ui/gen/services.gen.ts", SERVICES),
        (
            "ui/gen/queries.ts",
            r#"
import { PoolService } from "./services.gen";

export const usePoolServicePostPool = (options) =>
  useMutation({ mutationFn: ({ body }) => PoolService.postPool({ body }) });
"#,
        ),
        (
            "ui/src/queries/useAddPool.ts",
            r#"
import { usePoolServicePostPool } from "../../gen/queries";

export const useAddPool = () => usePoolServicePostPool({});
"#,
        ),
        (
            "ui/src/pages/AddPoolButton.tsx",
            r#"
import { useAddPool } from "src/queries/useAddPool";

export const AddPoolButton = () => {
  const add = useAddPool();
  return add;
};
"#,
        ),
    ]);
    // Every hop of the chain, and nothing invented between them.
    assert!(
        edges.contains(&("useAddPool".to_owned(), "usePoolServicePostPool".to_owned())),
        "{edges:?}"
    );
    assert!(
        edges.contains(&(
            "usePoolServicePostPool".to_owned(),
            "PoolService.postPool".to_owned()
        )),
        "{edges:?}"
    );
}

/// Airflow's `openapi-gen/queries/index.ts` is two wildcard re-exports.
#[test]
fn a_barrel_file_is_followed_to_the_declaration() {
    let edges = call_edges(&[
        ("ui/gen/services.gen.ts", SERVICES),
        ("ui/gen/index.ts", "export * from \"./services.gen\";\n"),
        (
            "ui/src/useAddPool.ts",
            r#"
import { PoolService } from "../gen";

export const useAddPool = () => PoolService.postPool({});
"#,
        ),
    ]);
    assert!(
        edges.contains(&("useAddPool".to_owned(), "PoolService.postPool".to_owned())),
        "a barrel re-export must not end the trail: {edges:?}"
    );
}

/// Airflow's `vite.config.ts`: `resolve: { alias: { openapi: "/openapi-gen" } }`.
#[test]
fn a_build_configuration_alias_is_followed() {
    let edges = call_edges(&[
        (
            "ui/vite.config.ts",
            "export default defineConfig({ resolve: { alias: { openapi: \"/gen\" } } });\n",
        ),
        ("ui/gen/services.gen.ts", SERVICES),
        (
            "ui/src/useAddPool.ts",
            r#"
import { PoolService } from "openapi/services.gen";

export const useAddPool = () => PoolService.postPool({});
"#,
        ),
    ]);
    assert!(
        edges.contains(&("useAddPool".to_owned(), "PoolService.postPool".to_owned())),
        "a declared alias must be followed: {edges:?}"
    );
}

// ── Negative ────────────────────────────────────────────────────────

#[test]
fn a_call_that_reaches_no_request_produces_no_edge() {
    // This is not a general call graph. A call is only interesting if what it
    // calls eventually issues a request.
    let edges = call_edges(&[
        (
            "ui/src/format.ts",
            "export const format = (s) => s.trim();\n",
        ),
        (
            "ui/src/page.tsx",
            r#"
import { format } from "./format";

export const Page = () => format("x");
"#,
        ),
    ]);
    assert!(
        edges.is_empty(),
        "an unrelated call became an edge: {edges:?}"
    );
}

#[test]
fn an_unaliased_package_import_is_not_followed() {
    let edges = call_edges(&[
        ("ui/gen/services.gen.ts", SERVICES),
        (
            "ui/src/useAddPool.ts",
            r#"
import { PoolService } from "@some/package";

export const useAddPool = () => PoolService.postPool({});
"#,
        ),
    ]);
    assert!(
        edges.is_empty(),
        "a package specifier must not resolve to a project file: {edges:?}"
    );
}

#[test]
fn a_same_named_function_in_another_module_is_not_the_target() {
    // Two modules declaring `postPool`; only the imported one is called.
    let edges = call_edges(&[
        ("ui/gen/services.gen.ts", SERVICES),
        (
            "ui/other/services.gen.ts",
            r"
export class PoolService {
    public static postPool(data) {
        return __request(OpenAPI, { method: 'POST', url: '/other/pools' });
    }
}
",
        ),
        (
            "ui/src/useAddPool.ts",
            r#"
import { PoolService } from "../gen/services.gen";

export const useAddPool = () => PoolService.postPool({});
"#,
        ),
    ]);
    assert_eq!(edges.len(), 1, "{edges:?}");
}

// ── Ambiguity ───────────────────────────────────────────────────────

#[test]
fn two_barrels_exporting_one_name_are_ambiguous() {
    let parsed = analyze(&[
        ("ui/a.ts", "export const thing = 1;\n"),
        ("ui/b.ts", "export const thing = 2;\n"),
        (
            "ui/index.ts",
            "export * from \"./a\";\nexport * from \"./b\";\n",
        ),
        ("ui/use.ts", "import { thing } from \"./index\";\n"),
    ]);
    let modules = ModuleIndex::build(&parsed);
    let from = modules.file("ui/use.ts").expect("analysed");
    let resolution = modules.resolve_typescript(from, "thing");
    assert!(
        matches!(resolution, Resolution::Ambiguous { .. }),
        "two barrels exporting one name cannot resolve to one: {resolution:?}"
    );
    assert!(!resolution.is_definite());
}

#[test]
fn an_alias_only_governs_files_beneath_its_configuration() {
    // Airflow declares five Vite configurations. An alias named `openapi` in
    // one frontend must not resolve an import in another.
    let parsed = analyze(&[
        (
            "apps/a/vite.config.ts",
            "export default defineConfig({ resolve: { alias: { openapi: \"/gen\" } } });\n",
        ),
        (
            "apps/a/gen/client.ts",
            "export const call = () => fetch(\"/a\");\n",
        ),
        (
            "apps/b/src/use.ts",
            "import { call } from \"openapi/client\";\n",
        ),
    ]);
    let modules = ModuleIndex::build(&parsed);
    let from = modules.file("apps/b/src/use.ts").expect("analysed");
    let resolution = modules.resolve_typescript(from, "call");
    assert!(
        !resolution.is_definite(),
        "an alias from another project must not resolve here: {resolution:?}"
    );
}

// ── Evidence ────────────────────────────────────────────────────────

#[test]
fn every_call_edge_says_why_it_exists() {
    let parsed = analyze(&[
        ("ui/gen/services.gen.ts", SERVICES),
        (
            "ui/src/useAddPool.ts",
            "import { PoolService } from \"../gen/services.gen\";\nexport const useAddPool = () => PoolService.postPool({});\n",
        ),
    ]);
    let modules = ModuleIndex::build(&parsed);
    let mut graph = ArchitectureGraph::new();
    add_client_call_edges(&mut graph, &parsed, &modules, &Senders::default(), None)
        .expect("endpoints exist");
    for edge in graph.edges().filter(|e| e.kind() == EdgeKind::Call) {
        let evidence = edge.evidence().as_str();
        assert!(evidence.contains("issues an HTTP request"), "{evidence}");
        assert!(edge.confidence().get() > 0.0);
        assert!(!edge.location().file().is_empty());
    }
}

// ── T-004 ───────────────────────────────────────────────────────────

#[test]
fn an_arrow_function_that_issues_a_request_is_a_client_function() {
    // Before T-004 the request in `loadOrders` had no enclosing function, so
    // nothing could call into it.
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export const loadOrders = () => fetch('/api/orders');\n",
        ),
        (
            "web/page.ts",
            "import { loadOrders } from './api';\n\nexport const OrdersPage = () => {\n  return loadOrders();\n};\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![("OrdersPage".to_owned(), "loadOrders".to_owned())]
    );
}

#[test]
fn a_call_to_a_function_nested_in_the_caller_is_not_followed() {
    // A rule that followed it was written and withdrawn after review (R-06):
    // parameters are not recorded, so `load()` may be a prop of the same
    // name, and the edge would be a guess.
    let edges = call_edges(&[(
        "web/page.tsx",
        "export function Page({ load }) {\n  const unused = () => {\n    function load() { return fetch('/api/secret'); }\n  };\n  load();\n}\n",
    )]);
    assert!(edges.is_empty(), "no edge may be drawn: {edges:?}");
}

// ── One name declared twice in one file ─────────────────────────────
//
// A declaration is named by what contains it (#301, ADR-0025), so methods of
// one name in two classes are two nodes, and a call reaches the one its
// receiver has.

/// Reproduced from fastapi/full-stack-fastapi-template `162344d`, whose
/// generated client declares `createUser` in two service classes. The call
/// went to `PrivateService.createUser` (POST /api/v1/private/users/), and the
/// edge named `UsersService.createUser` (POST /api/v1/users/), the first
/// `createUser` in the file.
const TWO_SERVICES: &str = r"
export class UsersService {
    public static createUser(options) {
        return client.post({ url: '/api/v1/users/', ...options });
    }
}
export class PrivateService {
    public static createUser(options) {
        return client.post({ url: '/api/v1/private/users/', ...options });
    }
}
";

#[test]
fn a_call_reaches_the_method_of_the_class_it_names() {
    let edges = call_edges(&[
        ("frontend/src/client/sdk.gen.ts", TWO_SERVICES),
        (
            "frontend/tests/utils/privateApi.ts",
            r#"
import { PrivateService } from "../../src/client/sdk.gen";

export const makeUser = async () => {
  const response = await PrivateService.createUser({ body: {} });
  return response.data;
};
"#,
        ),
    ]);
    assert_eq!(
        edges,
        [(
            "makeUser".to_owned(),
            "PrivateService.createUser".to_owned()
        )]
    );
}

#[test]
fn a_caller_does_not_reach_a_request_through_a_name_declared_twice() {
    // `B.save` issues nothing, `A.save` does. Counting `save` as one function
    // made `persist` look like it reached a request, and drew an edge to it
    // from `onSubmit`: the known limitation recorded in CHANGELOG 0.x.
    let edges = call_edges(&[
        (
            "web/store.ts",
            r"
export class A {
    static save() { return fetch('/api/a'); }
}
export class B {
    static save() { return 1; }
}
",
        ),
        (
            "web/persist.ts",
            "import { B } from './store';\n\nexport const persist = () => B.save();\n",
        ),
        (
            "web/form.ts",
            "import { persist } from './persist';\n\nexport const onSubmit = () => persist();\n",
        ),
    ]);
    assert!(edges.is_empty(), "no edge may be drawn: {edges:?}");
}

/// Zulip `0ce8f62` declares many `success` callbacks in one file, each a real
/// caller. What one of them reaches, another of the name does not.
#[test]
fn what_one_method_reaches_its_namesake_does_not() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export const loadPools = () => fetch('/api/pools');\n",
        ),
        (
            "web/views.ts",
            r"
import { loadPools } from './api';

export class Grid {
    static refresh() { return loadPools(); }
}
export class Chart {
    static refresh() { return 0; }
}
",
        ),
        (
            "web/page.ts",
            "import { Chart } from './views';\n\nexport const redraw = () => Chart.refresh();\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![("Grid.refresh".to_owned(), "loadPools".to_owned())],
        "`redraw` calls the `refresh` that reaches nothing"
    );
}

#[test]
fn a_name_declared_once_beside_a_duplicate_connects() {
    let services = format!(
        "{TWO_SERVICES}\nexport class ItemsService {{\n    public static readItems(options) {{\n        return client.get({{ url: '/api/v1/items/', ...options }});\n    }}\n}}\n"
    );
    let edges = call_edges(&[
        ("frontend/src/client/sdk.gen.ts", &services),
        (
            "frontend/src/items.ts",
            "import { ItemsService } from './client/sdk.gen';\n\nexport const loadItems = () => ItemsService.readItems({});\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![("loadItems".to_owned(), "ItemsService.readItems".to_owned())]
    );
}

// ── A function declared inside another ──────────────────────────────
//
// Nothing outside a function can import or reach what is declared inside it,
// and it is a node of its own.

/// Found in review of this rule (Basant-creator, PR #130): a nested `save`
/// cost the top-level `save` its edge, which `main` drew correctly.
#[test]
fn a_function_declared_inside_another_leaves_a_same_named_callee_alone() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export function save(){return fetch('/api/x');}  export function other(){ function save(){return 1;} return save(); }\n",
        ),
        (
            "web/use.ts",
            "import {save} from './api'; export const go = () => save();\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![("go".to_owned(), "save".to_owned())],
        "`other` calls its own `save`, which returns 1, so it gets no edge"
    );
}

/// The edge cites the declaration the call reaches, not the first one in the
/// file.
#[test]
fn a_call_past_a_nested_namesake_cites_the_declaration_it_reaches() {
    let parsed = analyze(&[
        (
            "web/api.ts",
            "export function other() {\n  function save() { return 1; }\n  return save();\n}\nexport function save() {\n  return fetch('/api/x');\n}\n",
        ),
        (
            "web/use.ts",
            "import { save } from './api';\nexport const go = () => save();\n",
        ),
    ]);
    let modules = ModuleIndex::build(&parsed);
    let mut graph = ArchitectureGraph::new();
    add_client_call_edges(&mut graph, &parsed, &modules, &Senders::default(), None)
        .expect("endpoints exist");
    let evidence: Vec<&str> = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::Call)
        .map(|e| e.evidence().as_str())
        .collect();
    assert_eq!(
        evidence,
        vec!["go calls save declared at web/api.ts:5, which issues an HTTP request"]
    );
}

/// What a nested `save` calls says nothing of the top-level `save`, which
/// issues no request.
#[test]
fn what_a_nested_namesake_reaches_is_not_the_callees() {
    let edges = call_edges(&[
        (
            "web/pools.ts",
            "export const loadPools = () => fetch('/api/pools');\n",
        ),
        (
            "web/api.ts",
            "import { loadPools } from './pools';\nexport function save() { return 1; }\nexport function other() {\n  function save() { return loadPools(); }\n  return save();\n}\n",
        ),
        (
            "web/use.ts",
            "import { save } from './api';\nexport const go = () => save();\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![("other.save".to_owned(), "loadPools".to_owned())],
        "the nested `save` calls `loadPools`; `go` reaches no request"
    );
}

/// Inside the function that declares it, `save()` means the nested `save`,
/// and not the top-level one.
#[test]
fn a_call_inside_the_function_holding_a_namesake_gets_no_edge() {
    let edges = call_edges(&[(
        "web/api.ts",
        "export function save() {\n  return fetch('/api/x');\n}\nexport function other() {\n  function save() { return 1; }\n  return save();\n}\n",
    )]);
    assert!(edges.is_empty(), "`other` calls its own `save`: {edges:?}");
}

// ── The caller is the function a call sits in, as the parser scopes it ──
//
// Requests take their enclosing function from the parser's scope rule; calls
// took it from whichever recorded symbol spanned the line. A variable holding
// a call's *result* spans the call, so it was taken for the function making
// it.

/// Reproduced from fastapi/full-stack-fastapi-template `162344d`,
/// `frontend/tests/user-settings.spec.ts:95`. The call sits in an anonymous
/// test callback; `user` is what it returns.
#[test]
fn a_variable_holding_a_calls_result_is_not_its_caller() {
    let edges = call_edges(&[
        (
            "frontend/tests/utils/privateApi.ts",
            "export const createUser = async (body) => fetch('/api/v1/private/users/', { method: 'POST' });\n",
        ),
        (
            "frontend/tests/user-settings.spec.ts",
            r#"
import { test } from "@playwright/test";
import { createUser } from "./utils/privateApi.ts";

test.describe("Cancel edit actions", () => {
  test("Cancel edit action restores original name", async ({ page }) => {
    const user = await createUser({ email: "a", password: "b" });
    await page.goto("/settings");
  });
});
"#,
        ),
    ]);
    assert!(
        edges.is_empty(),
        "the caller is an anonymous callback, which no node can name: {edges:?}"
    );
}

#[test]
fn a_module_constant_holding_a_calls_result_is_not_its_caller() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export const loadConfig = () => fetch('/api/config');\n",
        ),
        (
            "web/boot.ts",
            "import { loadConfig } from './api';\n\nexport const config = loadConfig();\n",
        ),
    ]);
    assert!(
        edges.is_empty(),
        "`config` is the result of the call, not a function that makes it: {edges:?}"
    );
}

#[test]
fn a_function_bound_inside_a_callback_is_not_a_file_level_caller() {
    // Review R-07 refused to scope this `submit` as a module function. The
    // call trace named it anyway, because the symbol spanned the line.
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export const loadOrders = () => fetch('/api/orders');\n",
        ),
        (
            "web/page.tsx",
            "import { loadOrders } from './api';\n\nexport const Page = memo(() => {\n  const submit = () => loadOrders();\n  return submit;\n});\n",
        ),
    ]);
    assert!(edges.is_empty(), "no edge may be drawn: {edges:?}");
}

#[test]
fn an_object_literal_method_is_still_a_caller() {
    // Zulip writes request callbacks as `success(data) { … }` inside a
    // configuration object. The parser scopes each as a method, so the
    // caller is known and the edge stands.
    let edges = call_edges(&[
        (
            "web/src/api.ts",
            "export const loadMessages = () => fetch('/json/messages');\n",
        ),
        (
            "web/src/fetch.ts",
            "import { loadMessages } from './api';\n\nchannel.get({\n  url: '/json/state',\n  success(data) {\n    loadMessages();\n  },\n});\n",
        ),
    ]);
    assert_eq!(
        edges,
        vec![("success".to_owned(), "loadMessages".to_owned())]
    );
}

/// A call in a class body, such as a field initialiser, is made by no
/// function. The parser names the class as its scope, and a callable that
/// shares the class's name elsewhere in the file did not make it. Found in
/// review of the parser-scope change: the old line lookup never named a class.
#[test]
fn a_call_in_a_class_body_is_not_made_by_a_callable_sharing_the_class_name() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export function checkout() { return fetch('/api/checkout'); }\n",
        ),
        (
            "web/cart.ts",
            r#"
import { checkout } from "./api";
export class Cart {
  pending = checkout();
  handler = () => checkout();
}
export class Shop {
  Cart() { return 1; }
  buy() { return checkout(); }
}
"#,
        ),
    ]);
    assert_eq!(
        edges,
        vec![("Shop.buy".to_owned(), "checkout".to_owned())],
        "only `buy` calls `checkout`; the method `Cart` calls nothing"
    );
}

/// The same, written on one line: a method sharing the class's name holds the
/// line of the call but not the call.
#[test]
fn a_call_in_a_class_body_on_one_line_with_a_same_named_method_is_not_its() {
    let edges = call_edges(&[
        (
            "web/api.ts",
            "export function checkout() { return fetch('/api/checkout'); }\n",
        ),
        (
            "web/cart.ts",
            "import { checkout } from './api'; export class Cart { pending = checkout(); } export class Shop { Cart() { return 1; } }\n",
        ),
    ]);
    assert!(edges.is_empty(), "no function makes the call: {edges:?}");
}

// ── #166: object-literal methods ────────────────────────────────────

#[test]
fn a_call_to_an_object_literal_method_reaches_its_request() {
    // The property is named by its key, so a member call reaches it the way
    // `PoolService.postPool` reaches a static method.
    let edges = call_edges(&[
        (
            "web/store.ts",
            "export const store = {\n  fetchIcons: async () => {\n    return fetch('/icons/');\n  },\n};\n",
        ),
        (
            "web/page.ts",
            "import { store } from './store';\n\nexport function load() {\n  return store.fetchIcons();\n}\n",
        ),
    ]);
    assert_eq!(edges, [("load".to_owned(), "store.fetchIcons".to_owned())]);
}

#[test]
fn a_property_sharing_a_module_functions_name_lends_it_no_request() {
    // The parser leaves such a property unnamed, so its request is the
    // file's and neither call reaches one.
    let edges = call_edges(&[
        (
            "web/store.ts",
            "export function fetchIcons() { return 1; }\nexport const store = { fetchIcons: () => fetch('/icons/') };\n",
        ),
        (
            "web/page.ts",
            "import { fetchIcons, store } from './store';\n\nexport function a() { return fetchIcons(); }\nexport function b() { return store.fetchIcons(); }\n",
        ),
    ]);
    assert!(
        edges.is_empty(),
        "which `fetchIcons` is unanswered: {edges:?}"
    );
}

// ── #252: a member call reaches a member of its receiver ────────────

/// The callees of the `Call` edges from `go` in `web/use.ts`, each by its own
/// name: which class or object holds it is what the tests of the pairs say.
fn reached_from_go(files: &[(&str, &str)], usage: &str) -> Vec<String> {
    let mut all = files.to_vec();
    all.push(("web/use.ts", usage));
    call_edges(&all)
        .into_iter()
        .filter(|(from, _)| from == "go")
        .map(|(_, to)| own_name(&to).to_owned())
        .collect()
}

/// A module function `get` that issues a request, beside `declaration`.
fn beside_get(declaration: &str) -> String {
    format!(
        "import axios from 'axios';\n{declaration}\nexport function get(url) {{ return fetch('/api/status'); }}\n"
    )
}

const SERVICE: &str = r"
export class Orders {
  list() { return fetch('/api/orders'); }
  static open() { return fetch('/api/orders/open'); }
}
";

#[test]
fn a_method_of_an_axios_instance_is_not_a_module_function_of_that_name() {
    // The issue's file, and the same call written with `?.`.
    for call in ["client.get(`/users/${id}`)", "client?.get(`/users/${id}`)"] {
        let source = format!(
            "import axios from 'axios';\n\nexport const client = axios.create({{ baseURL: '/api' }});\n\nexport async function get(url: string) {{\n  return fetch(`https://status.example.com${{url}}`);\n}}\n\nexport function getUser(id: number) {{\n  return {call};\n}}\n"
        );
        let edges = call_edges(&[("web/src/api.ts", source.as_str())]);
        assert!(edges.is_empty(), "{call}: {edges:?}");
    }
}

#[test]
fn a_receiver_whose_members_are_not_known_reaches_no_namesake() {
    for declaration in [
        "export const client = axios.create();",
        "export const client = makeClient();",
        "export const client = wrap({ get() { return 1; } });",
        "export const client = require('./client');",
        "export let client = { ping() { return 1; } };",
        "export function client() { return 1; }",
        "export class client { static ping() { return 1; } }",
        // `get` is an instance method, and the call is on the class.
        "export class client { get = () => 1; }",
        "export enum client { A }",
        "export const client = { ping() { return 1; } };",
        "export const client = { get: 1 };",
        "export const client = { get: axios.get };",
        "export const client = { http: axios.create() };",
        // The parser names no node for this `get`, and lends it none.
        "export const client = { get: () => fetch('/api/x') };",
    ] {
        let source = beside_get(declaration);
        for usage in [
            "import { client } from './api';\nexport function go() { return client.get('/x'); }\n",
            "import { client } from './api';\nexport function go() { return client.http.get('/x'); }\n",
        ] {
            let reached = reached_from_go(&[("web/api.ts", source.as_str())], usage);
            assert!(reached.is_empty(), "{declaration} {usage}: {reached:?}");
        }
        // The same receiver used in the file that declares it.
        let same = format!("{source}export function go() {{ return client.get('/x'); }}\n");
        let edges = call_edges(&[("web/api.ts", same.as_str())]);
        assert!(edges.is_empty(), "{declaration}: {edges:?}");
    }
    // An anonymous default export: `client` is that function.
    let reached = reached_from_go(
        &[(
            "web/api.ts",
            beside_get("export default function () { return 1; }").as_str(),
        )],
        "import client from './api';\nexport function go() { return client.get('/x'); }\n",
    );
    assert!(reached.is_empty(), "{reached:?}");
}

#[test]
fn a_parameter_or_local_hides_the_modules_name() {
    let api = format!(
        "{SERVICE}export function get(url) {{ return fetch('/api/x'); }}\nexport const orders = new Orders();\n"
    );
    for body in [
        "export function go(Orders) { return Orders.open(); }",
        "export function go({ orders }) { return orders.list(); }",
        "export function go() { const orders = make(); return orders.list(); }",
        "export function go() { class Orders { static open() { return 1; } } return Orders.open(); }",
        "export const go = (get) => get('/x');",
        "export function go() { function get() { return 1; } return get('/x'); }",
        "export function go() { try { return 1; } catch (get) { return get('/x'); } }",
    ] {
        let usage = format!("import {{ Orders, orders, get }} from './api';\n{body}\n");
        let reached = reached_from_go(&[("web/api.ts", api.as_str())], &usage);
        assert!(reached.is_empty(), "{body}: {reached:?}");
    }
    // Nothing hides them here: a binding in another function is beside the
    // point.
    let mut reached = reached_from_go(
        &[("web/api.ts", api.as_str())],
        "import { Orders, orders, get } from './api';\nexport function other(Orders, orders, get) { return 1; }\nexport function go() { Orders.open(); orders.list(); return get('/x'); }\n",
    );
    reached.sort();
    assert_eq!(reached, ["get", "list", "open"]);
}

/// The edges of one file `web/page.ts`, as `caller -> callee`.
fn pairs(source: &str) -> Vec<String> {
    let edges = call_edges(&[("web/page.ts", source)]);
    let pairs = edges.iter().map(|(from, to)| format!("{from} -> {to}"));
    pairs.collect()
}

/// Issue #301: which of several functions of one name a call reaches.
#[test]
fn a_plain_call_reaches_the_function_that_is_visible_there() {
    let request = "return fetch('/api/x');";
    let cases: [(&str, String, &[&str]); 11] = [
        (
            "a method calls the function of the module that has its name",
            format!(
                "export function load() {{ {request} }}\nclass Page {{ load() {{ return load(); }} }}"
            ),
            &["Page.load -> load"],
        ),
        (
            "a member of an object is not what a plain call reaches",
            format!(
                "export const api = {{ load() {{ {request} }} }};\nexport function go() {{ return load(); }}"
            ),
            &[],
        ),
        (
            "in a callback, the function declared there",
            format!(
                "export function load() {{ return 1; }}\nexport const Panel = memo(() => {{\n  function load() {{ {request} }}\n  function go() {{ return load(); }}\n}});\nexport function out() {{ return load(); }}"
            ),
            &["Panel.go -> Panel.load"],
        ),
        (
            "outside the callback, the function of the module",
            format!(
                "export function load() {{ {request} }}\nexport const Panel = memo(() => {{\n  function load() {{ return 1; }}\n  function go() {{ return load(); }}\n}});\nexport function out() {{ return load(); }}"
            ),
            &["out -> load"],
        ),
        (
            "two declared in one place",
            format!(
                "function load() {{ {request} }}\nfunction load() {{ {request} }}\nexport function go() {{ return load(); }}"
            ),
            &[],
        ),
        (
            "each of two methods of one name makes its own call",
            format!(
                "function load() {{ {request} }}\nclass A {{ go() {{ return load(); }} }}\nclass B {{ go() {{ return load(); }} }}"
            ),
            &["A.go -> load", "B.go -> load"],
        ),
        (
            "a method reached through its class, and its namesake that is not",
            format!(
                "class A {{ static get() {{ {request} }} }}\nclass B {{ static get() {{ {request} }} }}\nexport function go() {{ return B.get(); }}"
            ),
            &["go -> B.get"],
        ),
        (
            "overloads are one function",
            format!(
                "export function load(a: string): void;\nexport function load(a: number): void;\nexport function load(a: any) {{ {request} }}\nexport function go() {{ return load(1); }}"
            ),
            &["go -> load"],
        ),
        (
            "one nested in the caller is not that of a callback elsewhere",
            format!(
                "function a() {{ function load() {{ return 1; }} load(); }}\n$(() => {{\n  function load() {{ {request} }}\n  function run() {{ load(); }}\n}});"
            ),
            &["run -> load"],
        ),
        (
            "nor is one nested in a method that of the module",
            format!(
                "export function load() {{ {request} }}\nclass A {{ go() {{ function load() {{ return 1; }} return load(); }} }}\nclass B {{ go() {{ return load(); }} }}"
            ),
            &["B.go -> load"],
        ),
        (
            "a variable is no function",
            "let load = make();\nexport function go() { return load(); }".to_owned(),
            &[],
        ),
    ];
    for (name, source, expected) in cases {
        assert_eq!(pairs(&source), expected, "{name}");
    }
}

/// Nor does a function in a callback that nothing names hide the module's.
#[test]
fn a_function_in_an_unnamed_callback_is_reached_from_that_callback_only() {
    let request = "return fetch('/api/x');";
    let cases: [(&str, String, &[&str]); 3] = [
        (
            "one in a callback that nothing names is not what the module calls",
            format!(
                "export function load() {{ {request} }}\n$(() => {{ function load() {{ return 1; }} load(); }});\nexport function go() {{ return load(); }}"
            ),
            &["go -> load"],
        ),
        (
            "nor is it where the module has none",
            format!(
                "$(() => {{ function load() {{ {request} }} }});\nexport function go() {{ return load(); }}"
            ),
            &[],
        ),
        (
            "of two such callbacks, one inside the other, the nearer",
            format!(
                "$(() => {{ function load() {{ return 1; }}\n  $(() => {{ function load() {{ {request} }}\n    function go() {{ return load(); }} }});\n  function out() {{ return load(); }} }});"
            ),
            &["go -> load#2"],
        ),
    ];
    for (name, source, expected) in cases {
        assert_eq!(pairs(&source), expected, "{name}");
    }
}

#[test]
fn a_function_declared_in_a_module_level_callback_is_still_reached() {
    let edges = call_edges(&[(
        "web/store.ts",
        "import { load } from './other';\ndefine(() => {\n  function load() { return fetch('/api/x'); }\n  function go() { return load(); }\n});\n",
    )]);
    assert_eq!(edges, [("go".to_owned(), "load".to_owned())]);
}

#[test]
fn a_method_is_reached_through_its_class_or_an_instance() {
    let usage = "import { orders } from './api';\nexport function go() { return orders.list(); }\n";
    for (declaration, expected) in [
        ("export const orders = new Orders();", true),
        ("export const orders = new Orders() as Orders;", true),
        (
            "const inner = new Orders();\nexport const orders = inner;",
            true,
        ),
        (
            "class Late extends Orders {}\nexport const orders = new Late();",
            true,
        ),
        // A base this analysis cannot see, or a member that replaces it.
        (
            "class Late extends mixin(Orders) {}\nexport const orders = new Late();",
            false,
        ),
        (
            "class Late extends Orders { list = () => 1; }\nexport const orders = new Late();",
            false,
        ),
        (
            "class Late extends Orders { constructor() { super(); this.list = other; } }\nexport const orders = new Late();",
            false,
        ),
        (
            "class Late extends Orders { [name]() { return 1; } }\nexport const orders = new Late();",
            false,
        ),
        // Bound to the instance, it is still the same method.
        (
            "class Late extends Orders { constructor() { super(); this.list = this.list.bind(this); } }\nexport const orders = new Late();",
            true,
        ),
        // `list` belongs to instances, not to the class.
        ("export const orders = Orders;", false),
        ("export const orders = make(new Orders());", false),
        (
            "export const orders = new Orders();\norders.list = other;",
            false,
        ),
        (
            "export const orders = new Orders();\nOrders.prototype.list = other;",
            false,
        ),
    ] {
        let source = format!("{SERVICE}{declaration}\n");
        let reached = reached_from_go(&[("web/api.ts", source.as_str())], usage);
        let expected: &[&str] = if expected { &["list"] } else { &[] };
        assert_eq!(reached, expected, "{declaration}");
    }
    // The class, its base and the instance in three files.
    let reached = reached_from_go(
        &[
            ("web/base.ts", SERVICE),
            (
                "web/late.ts",
                "import { Orders } from './base';\nexport class Late extends Orders {}\n",
            ),
            (
                "web/api.ts",
                "import { Late } from './late';\nexport const orders = new Late();\n",
            ),
        ],
        usage,
    );
    assert_eq!(reached, ["list"]);
    // An anonymous default export has the one name importers give it.
    let reached = reached_from_go(
        &[(
            "web/api.ts",
            "export default class { static open() { return fetch('/api/x'); } }\n",
        )],
        "import Orders from './api';\nexport function go() { return Orders.open(); }\n",
    );
    assert_eq!(reached, ["open"]);
    // A static method, inherited.
    let reached = reached_from_go(
        &[(
            "web/api.ts",
            format!("{SERVICE}export class Late extends Orders {{}}\n").as_str(),
        )],
        "import { Late } from './api';\nexport function go() { return Late.open(); }\n",
    );
    assert_eq!(reached, ["open"]);
}

#[test]
#[allow(clippy::too_many_lines)] // one table
fn an_object_literals_own_members_are_reached() {
    // `fetchOrders` issues the request, whatever name the object gives it.
    let module = "function fetchOrders() { return fetch('/api/orders'); }\nconst orders = { list: fetchOrders };\n";
    for (declaration, call, expected) in [
        ("const api = { fetchOrders };", "api.fetchOrders()", true),
        ("const api = { list: fetchOrders };", "api.list()", true),
        (
            "const api = { 'list': fetchOrders } as const;",
            "api.list()",
            true,
        ),
        (
            "const api = Object.freeze({ list: fetchOrders });",
            "api.list()",
            true,
        ),
        ("const api = { orders };", "api.orders.list()", true),
        (
            "const api = { orders: { list: fetchOrders } };",
            "api.orders.list()",
            true,
        ),
        ("const api = { list: orders.list };", "api.list()", true),
        ("const api = { ...orders };", "api.list()", true),
        ("const api = { ...rest, ...orders };", "api.list()", true),
        // A spread that may add members, but not this one.
        (
            "const api = { ...orders, ...(x ? { other } : {}) };",
            "api.list()",
            true,
        ),
        (
            "const api = { ...orders, ...(x && { other }) };",
            "api.list()",
            true,
        ),
        (
            "const api = { ...orders, ...(x ? { list: other } : {}) };",
            "api.list()",
            false,
        ),
        (
            "const api = { ...orders, ...(x ? rest : {}) };",
            "api.list()",
            false,
        ),
        // What it adds may be this one, or nothing.
        (
            "const none = { list: other };\nconst api = { ...none, ...(x && orders) };",
            "api.list()",
            false,
        ),
        (
            "const none = { list: other };\nconst some = x ? orders : null;\nconst api = { ...none, ...some };",
            "api.list()",
            false,
        ),
        (
            "const none = { list: other };\nlet some;\nif (x) { some = orders; }\nconst api = { ...none, ...some };",
            "api.list()",
            false,
        ),
        (
            "const none = { list: other };\nfunction some() { if (x) { return orders; } }\nconst api = { ...none, ...some() };",
            "api.list()",
            false,
        ),
        (
            "const none = {};\nconst some = x ? orders : null;\nconst api = { ...none, ...some };",
            "api.list()",
            false,
        ),
        // Not a member of the object the call names.
        ("const api = { orders };", "api.list()", false),
        ("const api = { orders };", "api.fetchOrders()", false),
        (
            "const api = { fetchOrders: other };",
            "api.fetchOrders()",
            false,
        ),
        // Something later may replace it.
        ("const api = { ...orders, ...rest };", "api.list()", false),
        (
            "const api = { list: fetchOrders, [key]: other };",
            "api.list()",
            false,
        ),
        (
            "const api = { list: fetchOrders };\napi.list = other;",
            "api.list()",
            false,
        ),
        (
            "const api = { list: fetchOrders };\napi[key] = other;",
            "api.list()",
            false,
        ),
        // A cycle of names ends nowhere.
        ("const api = { ...api };", "api.list()", false),
    ] {
        let source = format!("{module}{declaration}\nexport {{ api }};\n");
        let usage =
            format!("import {{ api }} from './api';\nexport function go() {{ return {call}; }}\n");
        let reached = reached_from_go(&[("web/api.ts", source.as_str())], &usage);
        let expected: &[&str] = if expected { &["fetchOrders"] } else { &[] };
        assert_eq!(reached, expected, "{declaration} {call}");
    }
    // The calling file replaces the member of what it imports.
    let source = format!("{module}export const api = {{ list: fetchOrders }};\n");
    let reached = reached_from_go(
        &[("web/api.ts", source.as_str())],
        "import { api } from './api';\napi.list = other;\nexport function go() { return api.list(); }\n",
    );
    assert!(reached.is_empty(), "{reached:?}");
}

#[test]
fn a_namespaces_member_is_what_its_module_exports() {
    // `api` is also a name `web/api.ts` declares; the namespace is not it.
    let api = format!(
        "{SERVICE}export const api = {{ get: other }};\nexport function get(url) {{ return fetch('/api/x'); }}\nfunction hidden() {{ return fetch('/api/y'); }}\n"
    );
    let files = [
        ("web/api.ts", api.as_str()),
        ("web/index.ts", "export * as api from './api';\n"),
        ("web/all.ts", "export * from './index';\n"),
        (
            "web/again.ts",
            "import * as api from './api';\nexport { api };\n",
        ),
    ];
    for import in [
        "import * as api from './api';",
        "import { api } from './index';",
        "import { api } from './all';",
        "import { api } from './again';",
    ] {
        for (call, expected) in [
            ("api.get('/x')", &["get"][..]),
            ("api.Orders.open()", &["open"]),
            ("api.hidden()", &[]),
            ("api.api.get('/x')", &[]),
            ("api.Orders.get('/x')", &[]),
        ] {
            let usage = format!("{import}\nexport function go() {{ return {call}; }}\n");
            assert_eq!(reached_from_go(&files, &usage), expected, "{import} {call}");
        }
    }
    // `export * as api` exports `api`, and none of the module's own names.
    let reached = reached_from_go(
        &files,
        "import { get } from './index';\nexport function go() { return get('/x'); }\n",
    );
    assert!(reached.is_empty(), "{reached:?}");
}

/// Receivers a reader can follow and this analysis does not: the documented
/// limits.
#[test]
fn receivers_that_are_not_followed_get_no_edge() {
    for (declaration, usage) in [
        (
            "export let orders = new Orders();\nexport function swap() { orders = other; }",
            "return orders.list();",
        ),
        ("", "const orders = new Orders(); return orders.list();"),
        (
            "export const orders = new Orders();",
            "return orders['list']();",
        ),
        // What another call does with an object, or hands out, is not read.
        (
            "function withAuth(api) { return api; }\nexport const orders = withAuth(new Orders());",
            "return orders.list();",
        ),
        (
            "export const orders = { list: Orders.open, ...createCrud() };",
            "return orders.list();",
        ),
        (
            "export class Late extends Orders { constructor() { super(); this.list = debounce(this.list.bind(this)); } }\nexport const orders = new Late();",
            "return orders.list();",
        ),
        // A call on a call has no name to follow.
        (
            "export class Api { static get() { return new Orders(); } }\nexport const api = Api;",
            "return api.get().list();",
        ),
        (
            "export const orders = withAuth(new Orders());",
            "return orders.list();",
        ),
        (
            "export const orders = reactive(new Orders());",
            "return orders.list();",
        ),
        (
            "export const orders = Object.assign({}, new Orders());",
            "return orders.list();",
        ),
        (
            "export const orders = container.resolve(Orders);",
            "return orders.list();",
        ),
    ] {
        let source = format!("{SERVICE}{declaration}\n");
        let usage = format!(
            "import {{ Orders, orders, api }} from './api';\nexport function go() {{ {usage} }}\n"
        );
        let reached = reached_from_go(&[("web/api.ts", source.as_str())], &usage);
        assert!(reached.is_empty(), "{declaration} {usage}: {reached:?}");
    }
    // `this` is not followed, even to a method of the same class.
    let edges = call_edges(&[(
        "web/api.ts",
        "export class Api { load() { return fetch('/api/x'); } go() { return this.load(); } }\n",
    )]);
    assert!(edges.is_empty(), "{edges:?}");
    for import in [
        "const api = require('./api');",
        "import api = require('./api');",
    ] {
        let usage = format!("{import}\nexport function go() {{ return api.Orders.open(); }}\n");
        let reached = reached_from_go(&[("web/api.ts", SERVICE)], &usage);
        assert!(reached.is_empty(), "{import}: {reached:?}");
    }
}

/// Each declaration is followed by `export { api }`, and `call` is made from
/// another file.
fn assert_reaches_list(cases: &[(&str, &str, bool)]) {
    for &(declaration, call, expected) in cases {
        let source = format!("{RIVAL}{SERVICE}{declaration}\nexport {{ api }};\n");
        let usage =
            format!("import {{ api }} from './api';\nexport function go() {{ return {call}; }}\n");
        let files = [
            ("web/rival.ts", RIVAL_FILE),
            ("web/api.ts", source.as_str()),
        ];
        let reached = reached_from_go(&files, &usage);
        let expected: &[&str] = if expected { &["list"] } else { &[] };
        assert_eq!(reached, expected, "{declaration} {call}");
    }
}

/// A class whose `list` is another function. Declared beside `Orders`, it
/// would refuse the edge for the name's sake alone (ADR-0011).
const RIVAL_FILE: &str = "export class Rival { list() { return fetch('/api/rival'); } }\n";
const RIVAL: &str = "import { Rival } from './rival';\n";

#[test]
#[allow(clippy::too_many_lines)] // one table
fn what_a_visible_function_always_returns_is_followed() {
    assert_reaches_list(&[
        // A singleton, in the forms it is written in.
        (
            "class S extends Orders { static i; static get() { return this.i || (this.i = new S()); } }\nconst api = S.get();",
            "api.list()",
            true,
        ),
        (
            "class S extends Orders { static i: S; static get(): S { if (!S.i) { S.i = new S(); } return S.i; } }\nconst api = S.get();",
            "api.list()",
            true,
        ),
        (
            "class S extends Orders { static i; static get() { return S.i ??= new S(); } }\nconst api = S.get();",
            "api.list()",
            true,
        ),
        (
            "class S extends Orders { static i = null; static get() { if (!this.i) this.i = new this(); return this.i; } }\nconst api = S.get();",
            "api.list()",
            true,
        ),
        (
            "class S extends Orders { static #i; static get() { return S.#i ??= new S(); } }\nconst api = S.get();",
            "api.list()",
            true,
        ),
        (
            "class S extends Orders { static i = new S(); static get api() { return S.i; } }\nconst api = S.api;",
            "api.list()",
            true,
        ),
        (
            "class S extends Orders { static i = new S(); static get api() { return S.i; } }\nconst api = S;",
            "api.api.list()",
            true,
        ),
        (
            "let i;\nfunction get() { if (!i) { i = new Orders(); } return i; }\nconst api = get();",
            "api.list()",
            true,
        ),
        (
            "const get = () => new Orders();\nconst api = get();",
            "api.list()",
            true,
        ),
        (
            "function get() { try { return new Orders(); } catch (e) { return null; } }\nconst api = get();",
            "api.list()",
            true,
        ),
        (
            "function get() { switch (x) { case 1: return new Orders(); default: return new Orders(); } }\nconst api = get();",
            "api.list()",
            true,
        ),
        (
            "function inner() { return new Orders(); }\nfunction get() { return inner(); }\nconst api = get();",
            "api.list()",
            true,
        ),
        // Not every value is known, or not one class.
        (
            "function get() { if (x) { return other; } return new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get() { if (x) { return new Rival(); } return new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "async function get() { return new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function* get() { return new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get(Orders) { return new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get(orders) { return orders; }\nconst orders = new Orders();\nconst api = get(1);",
            "api.list()",
            false,
        ),
        (
            "let get = () => new Orders();\nget = other;\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get() { return new Orders(); }\nconst api = get;",
            "api.list()",
            false,
        ),
        (
            "function get() { return get(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        // The value is a nested function's, not this one's.
        (
            "function get() { function inner() { return new Orders(); } }\nconst api = get();",
            "api.list()",
            false,
        ),
        // The field is also given something else, or `this` is a subclass.
        (
            "class S extends Orders { static i; static get() { return S.i ??= new S(); } }\nS.i = other;\nconst api = S.get();",
            "api.list()",
            false,
        ),
        (
            "class S extends Orders { static i; static get() { return S.i ??= new S(); } static set(v) { this.i = v; } }\nconst api = S.get();",
            "api.list()",
            false,
        ),
        (
            "class S extends Orders { static i; static get() { return this.i ??= new S(); } }\nclass T extends S { static i = other; }\nconst api = T.get();",
            "api.list()",
            false,
        ),
        (
            "class S extends Orders { static get() { return new this(); } }\nclass T extends S { list = other; }\nconst api = T.get();",
            "api.list()",
            false,
        ),
        // The class's name, or the maker's, is given something else.
        (
            "Orders = other;\nconst api = new Orders();",
            "api.list()",
            false,
        ),
        (
            "function get() { return new Orders(); }\nget = other;\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get() { return new Orders(); }\nfunction set() { [get] = other; }\nconst api = get();",
            "api.list()",
            false,
        ),
        // What was made is then written to.
        (
            "function get() { return new Orders(); }\nconst api = get();\napi.list = other;",
            "api.list()",
            false,
        ),
    ]);
}

#[test]
fn a_declared_return_type_settles_what_the_body_leaves_open() {
    assert_reaches_list(&[
        (
            "function get(): Orders { return cached() ?? new Orders(); }\nconst api = get();",
            "api.list()",
            true,
        ),
        (
            "function get(): Orders | null { if (x) { return cached['a']; } return new Orders(); }\nconst api = get();",
            "api.list()",
            true,
        ),
        // No return type, one that is no class of the project, or a body that
        // shows no instance of the class or shows another.
        (
            "function get() { return cached() ?? new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get(): Service { return cached() ?? new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get(): Orders { return container.resolve(Orders); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "class Late extends Orders {}\nfunction get(): Orders { return cached() ?? new Late(); }\nconst api = get();",
            "api.list()",
            false,
        ),
        (
            "function get<Orders>(): Orders { return cached() ?? new Orders(); }\nconst api = get();",
            "api.list()",
            false,
        ),
    ]);
}

/// The evidence of the edge from `go` to `list`, called as `api.list()`.
fn evidence_of(declaration: &str, usage: &str) -> String {
    let source = format!("{SERVICE}{declaration}\n");
    let files = analyze(&[("web/api.ts", source.as_str()), ("web/use.ts", usage)]);
    let mut graph = ArchitectureGraph::new();
    add_client_call_edges(
        &mut graph,
        &files,
        &ModuleIndex::build(&files),
        &Senders::default(),
        None,
    )
    .expect("endpoints exist");
    let edges: Vec<String> = graph
        .edges()
        .filter(|e| e.kind() == EdgeKind::Call)
        .map(|e| e.evidence().as_str().to_owned())
        .collect();
    assert_eq!(edges.len(), 1, "{declaration}: {edges:?}");
    edges[0].clone()
}

/// The declared type stands in for a value nothing here reads, so the edge
/// names both.
#[test]
fn an_edge_resting_on_a_declared_return_type_says_so() {
    let usage = "import { api } from './api';\nexport function go() { return api.list(); }\n";
    let get = "\nexport const api = get();";
    for (declaration, assumes) in [
        (
            "function get(): Orders { return cached() ?? new Orders(); }",
            Some(
                "the unread value `cached()` that `get` in web/api.ts returns is the declared `Orders`",
            ),
        ),
        (
            "function get(): Orders { if (x) { return cache['a']; } return find('secret') || (kept as any) || new Orders(); }",
            Some(
                "the unread values `find(…)`, `kept` and `cache['a']` that `get` in web/api.ts returns are the declared `Orders`",
            ),
        ),
        (
            "function get(): Orders { const made = cached() ?? new Orders(); return made; }",
            Some(
                "the unread value `made` that `get` in web/api.ts returns is the declared `Orders`",
            ),
        ),
        (
            "class S { static get(): Orders { return cached() ?? new Orders(); } }\nconst get = S.get;",
            Some(
                "the unread value `cached()` that `get` in web/api.ts returns is the declared `Orders`",
            ),
        ),
        // What stands left of `&&`, or is added up, is no alternative.
        (
            "function get(): Orders { return (x && new Orders()) || a + b; }",
            Some(
                "the unread value `a + b` that `get` in web/api.ts returns is the declared `Orders`",
            ),
        ),
        // Every value is read, whatever is declared.
        ("function get(): Orders { return new Orders(); }", None),
    ] {
        let found = evidence_of(&format!("{declaration}{get}"), usage);
        assert_eq!(
            found.split_once("; assumes ").map(|(_, assumes)| assumes),
            assumes,
            "{declaration}: {found}"
        );
    }
    // A call that needs no assumption is the better evidence for the edge.
    let found = evidence_of(
        "function get(): Orders { return cached() ?? new Orders(); }\nexport const api = get();\nexport const own = new Orders();",
        "import { api, own } from './api';\nexport function go() { api.list(); own.list(); }\n",
    );
    assert!(!found.contains("assumes"), "{found}");
}

#[test]
#[allow(clippy::too_many_lines)] // two tables
fn an_object_a_visible_factory_returns_is_followed() {
    for (declaration, expected) in [
        (
            "function make() { return { load }; }\nconst api = make();",
            true,
        ),
        ("const make = () => ({ load });\nconst api = make();", true),
        (
            "function make() { const made = { load }; return made; }\nconst api = make();",
            true,
        ),
        (
            "function make() { const made = { load }; made.load = other; return made; }\nconst api = make();",
            false,
        ),
        (
            "function make(load) { return { load }; }\nconst api = make(other);",
            false,
        ),
        (
            "function make() { function load() { return 1; } var load = other; return { load }; }\nconst api = make();",
            false,
        ),
        (
            "function make() { return { load }; }\nif (x) { var make = other; }\nconst api = make();",
            false,
        ),
        (
            "const make = async () => ({ load });\nconst api = make();",
            false,
        ),
        (
            "export default function () { return { load }; }\nconst api = {};",
            false,
        ),
        (
            "function make() { const load = other; return { load }; }\nconst api = make();",
            false,
        ),
        (
            "function make() { if (x) { const load = other; return { load }; } return { load }; }\nconst api = make();",
            false,
        ),
        (
            "function make() { return { load, ...other }; }\nconst api = make();",
            false,
        ),
        (
            "const make = load => ({ load });\nconst api = make(other);",
            false,
        ),
        (
            "const make = ({ load }) => ({ load });\nconst api = make(other);",
            false,
        ),
        (
            "function make(deps) { const { load } = deps; return { load }; }\nconst api = make(other);",
            false,
        ),
        (
            "function make(...load) { return { load }; }\nconst api = make(other);",
            false,
        ),
        (
            "function make() { for (const load of other) { return { load }; } }\nconst api = make();",
            false,
        ),
        (
            "function make() { try { other(); } catch (load) { return { load }; } }\nconst api = make();",
            false,
        ),
        (
            "function make() { class load {} return { load }; }\nconst api = make();",
            false,
        ),
        (
            "function make() { let load = other; return { load }; }\nconst api = make();",
            false,
        ),
        (
            "function make() { return { load, load: other }; }\nconst api = make();",
            false,
        ),
        (
            "const make = () => { return { get load() { return load; } }; };\nconst api = make();",
            false,
        ),
        (
            "const made = { get: () => ({ load }) };\nconst api = made.get();",
            false,
        ),
        (
            "function make() { if (x) { return {}; } return { load }; }\nconst api = make();",
            false,
        ),
        ("const api = withAuth({ load });", false),
        ("const api = Object.assign({}, { load });", false),
    ] {
        let source = format!(
            "function load() {{ return fetch('/api/orders'); }}\n{declaration}\nexport {{ api }};\n"
        );
        let usage = "import { api } from './api';\nexport function go() { return api.load(); }\n";
        let expected: &[&str] = if expected { &["load"] } else { &[] };
        let reached = reached_from_go(&[("web/api.ts", source.as_str())], usage);
        assert_eq!(reached, expected, "{declaration}");
    }
    // The function is the factory's own.
    for (body, expected) in [
        (
            "function load() { return fetch('/api/x'); } return { load };",
            true,
        ),
        ("return { load() { return fetch('/api/x'); } };", true),
        (
            "function load() { return fetch('/api/x'); } if (x) { load = other; } return { load };",
            false,
        ),
        // Written as a value, it has no node: its request is the factory's.
        (
            "const load = () => fetch('/api/x'); return { load };",
            false,
        ),
    ] {
        let source = format!("function make() {{ {body} }}\nexport const api = make();\n");
        let usage = "import { api } from './api';\nexport function go() { return api.load(); }\n";
        let expected: &[&str] = if expected { &["load"] } else { &[] };
        let reached = reached_from_go(&[("web/api.ts", source.as_str())], usage);
        assert_eq!(reached, expected, "{body}");
    }
    // The factory in one file, its call in another.
    let reached = reached_from_go(
        &[
            (
                "web/make.ts",
                format!("{SERVICE}export function make() {{ return new Orders(); }}\n").as_str(),
            ),
            (
                "web/api.ts",
                "import { make } from './make';\nexport const api = make();\n",
            ),
        ],
        "import { api } from './api';\nexport function go() { return api.list(); }\n",
    );
    assert_eq!(reached, ["list"]);
}

#[test]
fn a_field_only_ever_given_one_class_is_followed() {
    let api = "\nconst api = new Api();";
    let cases: Vec<(String, bool)> = [
        ("class Api { orders; constructor() { this.orders = new Orders(); } }", true),
        ("class Api { constructor() { this.orders = new Orders(); } }", true),
        ("class Api { orders: Orders | null = null; init() { this.orders = new Orders(); } }", true),
        ("class Api { orders; init = () => { this.orders = new Orders(); }; }", true),
        ("class Api { orders; init() { xs.map(() => { this.orders = new Orders(); }); } }", true),
        ("class Api { orders; get() { return (this.orders ??= new Orders()); } }", true),
        ("class Api { get orders() { return new Orders(); } }", true),
        ("class Base { x = 1; }\nclass Api extends Base { constructor() { super(); this.orders = new Orders(); } }", true),
        ("class Base { constructor() { this.orders = new Orders(); } }\nclass Api extends Base {}", true),
        // Another object's field, with the same name.
        ("class Rival { constructor() { this.orders = other; } }\nclass Api { constructor() { this.orders = new Orders(); } }", true),
        ("class Api { static orders = other; constructor() { this.orders = new Orders(); } }", true),
        // Given something else as well.
        ("class Api { constructor(orders) { this.orders = orders; } }", false),
        ("class Api { constructor(orders) { this.orders = orders ?? new Orders(); } }", false),
        ("class Api { orders = other; constructor() { this.orders = new Orders(); } }", false),
        ("class Api { constructor() { this.orders = new Orders(); } swap(o) { this.orders = o; } }", false),
        ("class Api { constructor(private orders: Orders) { this.orders = new Orders(); } }", false),
        ("class Api { constructor(Orders) { this.orders = new Orders(); } }", false),
        ("class Api { constructor() { this.orders = new Orders(); this.orders.list = other; } }", false),
        ("class Api { constructor() { this.orders = new Orders(); this[key] = other; } }", false),
        ("class Api { constructor() { this.orders = new Orders(); } orders() { return 1; } }", false),
        ("class Api { constructor() { const f = function () { this.orders = new Orders(); }; } }", false),
        ("class Api { static init() { this.orders = new Orders(); } }", false),
        ("class Base { orders = other; }\nclass Api extends Base { constructor() { super(); this.orders = new Orders(); } }", false),
        ("class Base { swap(o) { this.orders = o; } }\nclass Api extends Base { constructor() { super(); this.orders = new Orders(); } }", false),
        ("class Base { constructor() { this.orders = new Orders(); } }\nclass Api extends Base { swap(o) { this.orders = o; } }", false),
        ("class Api { get orders() { return other; } }", false),
        ("class Api { get orders() { return new Orders(); } set orders(v) {} }", false),
    ]
    .into_iter()
    .map(|(class, expected)| (format!("{class}{api}"), expected))
    .collect();
    let cases: Vec<(&str, &str, bool)> = cases
        .iter()
        .map(|(declaration, expected)| (declaration.as_str(), "api.orders.list()", *expected))
        .collect();
    assert_reaches_list(&cases);
    // Written to through the instance, there or where it is called.
    let class =
        "class Api { constructor() { this.orders = new Orders(); } }\nconst api = new Api();\n";
    for write in ["api.orders = other;", "api.orders.list = other;"] {
        let written = format!("{class}{write}");
        assert_reaches_list(&[(written.as_str(), "api.orders.list()", false)]);
    }
}

#[test]
fn alternatives_that_agree_are_followed() {
    assert_reaches_list(&[
        ("const api = x ? new Orders() : null;", "api.list()", true),
        (
            "const api = x ? undefined : new Orders();",
            "api?.list()",
            true,
        ),
        (
            "const api = x ? new Orders() : new Orders();",
            "api.list()",
            true,
        ),
        ("const api = x && new Orders();", "api.list()", true),
        (
            "const kept = new Orders();\nconst api = kept ?? new Orders();",
            "api.list()",
            true,
        ),
        (
            "let kept;\nconst api = kept || (kept = new Orders());",
            "api.list()",
            true,
        ),
        (
            "const api = { orders: x ? new Orders() : null };",
            "api.orders.list()",
            true,
        ),
        // The same function, whichever class it is reached through.
        (
            "class Late extends Orders {}\nconst api = x ? new Orders() : new Late();",
            "api.list()",
            true,
        ),
        (
            "const api = x ? new Orders() : new Rival();",
            "api.list()",
            false,
        ),
        ("const api = x ? new Orders() : other;", "api.list()", false),
        (
            "const api = globalThis.api ?? new Orders();",
            "api.list()",
            false,
        ),
        ("const api = make() || new Orders();", "api.list()", false),
        (
            "const kept = new Orders();\nkept.list = other;\nconst api = kept ?? new Orders();",
            "api.list()",
            false,
        ),
        (
            "const api = x ? new Orders() : null;\napi.list = other;",
            "api.list()",
            false,
        ),
        ("const api = x ? null : undefined;", "api.list()", false),
        ("const api = new Orders() + 1;", "api.list()", false),
    ]);
}

/// Following stops at a fixed number of names whatever branches or repeats.
#[test]
fn alternatives_and_calls_are_followed_a_bounded_number_of_times() {
    let mut source = String::from(SERVICE);
    source.push_str("const a0 = new Orders();\nconst b0 = new Orders();\n");
    for i in 1..40 {
        let from = i - 1;
        for name in ["a", "b"] {
            writeln!(source, "const {name}{i} = x ? a{from} : b{from};").expect("a string");
        }
    }
    source.push_str("function f() { return x ? g() : g(); }\nfunction g() { return x ? f() : f(); }\nexport const api = a39;\nexport const loop = f();\n");
    let usage =
        "import { api, loop } from './api';\nexport function go() { api.list(); loop.list(); }\n";
    let reached = reached_from_go(&[("web/api.ts", source.as_str())], usage);
    assert!(reached.is_empty(), "{reached:?}");
}

/// The other documented limit: a replacement this analysis does not look for
/// leaves the edge naming the member as it is declared.
#[test]
fn a_member_replaced_out_of_sight_is_still_the_declared_one() {
    let usage = "import { orders } from './api';\nexport function go() { return orders.list(); }\n";
    let declared = format!("{SERVICE}export const orders = new Orders();\n");
    let assigned = format!("{declared}Object.assign(orders, {{ list: other }});\n");
    for files in [
        vec![
            ("web/api.ts", declared.as_str()),
            (
                "web/third.ts",
                "import { orders } from './api';\norders.list = other;\n",
            ),
        ],
        vec![("web/api.ts", assigned.as_str())],
    ] {
        assert_eq!(reached_from_go(&files, usage), ["list"]);
    }
    for replaced in [
        "delete orders.list;",
        "Object.defineProperty(orders, 'list', { value: other });",
        "const alias = orders;\nalias.list = other;",
        "[orders.list] = [other];",
        "({ list: orders.list } = other);",
        "function get() { return orders; }\nget().list = other;",
    ] {
        let source = format!("{declared}{replaced}\n");
        assert_eq!(
            reached_from_go(&[("web/api.ts", source.as_str())], usage),
            ["list"],
            "{replaced}"
        );
    }
    let constructed = "export class Orders { constructor(o) { Object.assign(this, o); } list() { return fetch('/api/x'); } }\nexport const orders = new Orders({ list: other });\n";
    assert_eq!(
        reached_from_go(&[("web/api.ts", constructed)], usage),
        ["list"]
    );
    let literal = "export const orders = { list() { return fetch('/api/x'); }, swap() { this.list = other; } };\n";
    assert_eq!(reached_from_go(&[("web/api.ts", literal)], usage), ["list"]);
}

#[test]
#[allow(clippy::too_many_lines)] // one table
fn a_let_never_reassigned_holds_what_a_const_would() {
    let usage = "import { orders } from './api';\nexport function go() { return orders.list(); }\n";
    for (declaration, expected) in [
        ("export let orders = new Orders();", true),
        ("export var orders = new Orders();", true),
        (
            "export let orders = { list() { return fetch('/api/x'); } };",
            true,
        ),
        // Another function's own `orders`.
        (
            "export let orders = new Orders();\nfunction other(orders) { orders = 1; }",
            true,
        ),
        (
            "export let orders = new Orders();\nfunction other() { let orders = 1; orders = 2; }",
            true,
        ),
        ("export let orders = new Orders();\norders = other;", false),
        (
            "export let orders = new Orders();\nfunction swap() { orders ??= other; }",
            false,
        ),
        (
            "export let orders = new Orders();\nfunction swap() { [orders] = other; }",
            false,
        ),
        (
            "export let orders = new Orders();\nfunction swap() { ({ orders } = other); }",
            false,
        ),
        (
            "export let orders = new Orders();\nfunction swap() { ({ a: orders } = other); }",
            false,
        ),
        (
            "export let orders = new Orders();\nfunction swap() { for (orders of other) {} }",
            false,
        ),
        (
            "export let orders = new Orders();\n(orders as any) = other;",
            false,
        ),
        (
            "export var orders = new Orders();\nif (x) { var orders = other; }",
            false,
        ),
        (
            "export var orders = new Orders();\nfor (var orders of other) {}",
            false,
        ),
        (
            "export var orders = new Orders();\nfor (var orders = other; ; ) {}",
            false,
        ),
        (
            "export var orders = new Orders();\nif (x) { var { orders } = other; }",
            false,
        ),
        (
            "export var orders = new Orders();\nvar orders = other;",
            false,
        ),
        // A function's `var` is its own, and one without a value assigns none.
        (
            "export var orders = new Orders();\nfunction other() { if (x) { var orders = 1; } }",
            true,
        ),
        ("export var orders = new Orders();\nvar orders;", true),
        // Every value it is given is an instance of the one class.
        ("export let orders;\norders = new Orders();", true),
        (
            "export let orders: Orders | null = null;\nexport function init() { orders = new Orders(); }",
            true,
        ),
        (
            "export let orders;\nexport function init() { orders ??= new Orders(); }",
            true,
        ),
        (
            "export let orders;\nexport function init() { orders ||= new Orders(); }",
            true,
        ),
        (
            "export let orders;\nexport function init() { orders = orders ?? new Orders(); }",
            true,
        ),
        (
            "export let orders = new Orders();\nexport function reset() { orders = new Orders(); }",
            true,
        ),
        (
            "export let orders = new Orders();\nexport function reset() { orders = undefined; }",
            true,
        ),
        (
            "export let orders;\norders = new Orders();\norders.list = other;",
            false,
        ),
        (
            "export let orders;\norders = new Orders();\norders = other;",
            false,
        ),
        ("export let orders;\norders = make();", false),
        (
            "export let orders;\nfunction init(Orders) { orders = new Orders(); }",
            false,
        ),
        (
            "export let orders;\nfunction init() { orders += new Orders(); }",
            false,
        ),
        (
            "export let orders = new Orders();\nexport function reset() { orders = new Rival(); }",
            false,
        ),
        ("export let orders;", false),
        ("export let orders = null;", false),
    ] {
        // One `list` in the file, or the graph could not tell them apart.
        let service = if declaration.contains("list()") {
            ""
        } else {
            SERVICE
        };
        let source = format!("{RIVAL}{service}{declaration}\n");
        let files = [
            ("web/rival.ts", RIVAL_FILE),
            ("web/api.ts", source.as_str()),
        ];
        let reached = reached_from_go(&files, usage);
        let expected: &[&str] = if expected { &["list"] } else { &[] };
        assert_eq!(reached, expected, "{declaration}");
    }
}

#[test]
fn a_member_an_object_is_given_once_is_that_member() {
    let module = "export function list() { return fetch('/api/orders'); }\n";
    for (declaration, expected) in [
        ("export const api = {};\napi.list = list;", true),
        (
            "export const api: any = { get: 1 };\napi.list = list;",
            true,
        ),
        ("export const api = {};\n(api as any).list = list;", true),
        ("export function api() {}\napi.list = list;", true),
        (
            "const inner = {};\ninner.list = list;\nexport const api = inner;",
            true,
        ),
        (
            "const inner = {};\ninner.list = list;\nexport const api = inner;\napi.list = other;",
            false,
        ),
        // Given twice, conditionally, later, or not known to be missing.
        (
            "export const api = {};\napi.list = list;\napi.list = other;",
            false,
        ),
        (
            "export const api = {};\napi.list = list;\napi[key] = other;",
            false,
        ),
        ("export const api = {};\nif (x) { api.list = list; }", false),
        (
            "export const api = {};\nfunction init() { api.list = list; }",
            false,
        ),
        ("export const api = {};\napi.list ||= list;", false),
        ("export const api = { ...rest };\napi.list = list;", false),
        (
            "export const api = { list: other };\napi.list = list;",
            false,
        ),
        ("export const api = make();\napi.list = list;", false),
        ("export const api = {};\napi.list = other;", false),
    ] {
        let source = format!("{module}{declaration}\n");
        let usage = "import { api } from './api';\nexport function go() { return api.list(); }\n";
        let expected: &[&str] = if expected { &["list"] } else { &[] };
        let reached = reached_from_go(&[("web/api.ts", source.as_str())], usage);
        assert_eq!(reached, expected, "{declaration}");
        // Called in the file that declares it.
        let same = format!("{source}export function go() {{ return api.list(); }}\n");
        assert_eq!(
            call_edges(&[("web/api.ts", same.as_str())]).len(),
            expected.len(),
            "{declaration}"
        );
    }
}

#[test]
fn a_write_counts_for_the_object_it_writes_to() {
    let module = "function fetchOrders() { return fetch('/api/orders'); }\nexport const api = { list: fetchOrders };\n";
    let service = "class Orders { constructor() { BODY } list() { return fetch('/api/orders'); } }\nexport const api = new Orders();\n";
    for (source, expected) in [
        // A parameter or a local called `api` is another object.
        (
            format!("{module}function patch(api) {{ api.list = other; }}\n"),
            Some("fetchOrders"),
        ),
        (
            format!("{module}function patch() {{ const api = make(); api.list = other; }}\n"),
            Some("fetchOrders"),
        ),
        (
            format!("{module}function patch() {{ api.list = other; }}\n"),
            None,
        ),
        // Assertions and `!` change nothing about what is written.
        (format!("{module}(api as any).list = other;\n"), None),
        (format!("{module}(<any>api).list = other;\n"), None),
        (format!("{module}api!.list = other;\n"), None),
        (format!("{module}(api.list as any) = other;\n"), None),
        (format!("{module}(api as any)['list'] = other;\n"), None),
        (
            service.replace("BODY", "this.list = this.list.bind(this) as any;"),
            Some("list"),
        ),
        (
            service.replace("BODY", "(this as any).list = this.list.bind(this);"),
            Some("list"),
        ),
        (service.replace("BODY", "(this as any).list = other;"), None),
    ] {
        let reached = reached_from_go(
            &[("web/api.ts", source.as_str())],
            "import { api } from './api';\nexport function go() { return api.list(); }\n",
        );
        assert_eq!(reached, Vec::from_iter(expected), "{source}");
    }
}

/// A receiver is followed through 100 names at most; past that it is refused.
#[test]
fn a_receiver_spread_over_too_many_names_is_refused() {
    let source = |spreads: usize| {
        let parts: String = (0..spreads).fold(String::new(), |mut all, i| {
            use std::fmt::Write as _;
            let _ = writeln!(all, "const m{i} = {{ f{i}: 1 }};");
            all
        });
        let names: Vec<String> = (0..spreads).map(|i| format!("...m{i}")).collect();
        format!(
            "function list() {{ return fetch('/api/x'); }}\nconst first = {{ list }};\n{parts}export const api = {{ ...first, {} }};\n",
            names.join(", ")
        )
    };
    let usage = "import { api } from './api';\nexport function go() { return api.list(); }\n";
    let (near, far) = (source(90), source(110));
    assert_eq!(
        reached_from_go(&[("web/api.ts", near.as_str())], usage),
        ["list"]
    );
    assert!(reached_from_go(&[("web/api.ts", far.as_str())], usage).is_empty());
}
