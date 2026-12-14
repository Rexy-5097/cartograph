//! Tracing a component through a client wrapper to the request it issues.

use cartograph_core::EdgeKind;
use cartograph_graph::ArchitectureGraph;
use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{ModuleIndex, Resolution, add_client_call_edges};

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
    add_client_call_edges(&mut graph, &parsed, &modules, None).expect("endpoints exist");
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
        edges.contains(&("useAddPool".to_owned(), "postPool".to_owned())),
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
        edges.contains(&("usePoolServicePostPool".to_owned(), "postPool".to_owned())),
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
        edges.contains(&("useAddPool".to_owned(), "postPool".to_owned())),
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
        edges.contains(&("useAddPool".to_owned(), "postPool".to_owned())),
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
    add_client_call_edges(&mut graph, &parsed, &modules, None).expect("endpoints exist");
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
// The graph names a function by (kind, name, file) (ADR-0011), so two
// declarations sharing a name in one file are one node. A call to either is a
// call to that node, and which declaration it meant is unanswered.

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
fn a_call_to_a_name_declared_twice_in_its_file_produces_no_edge() {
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
    assert!(
        edges.is_empty(),
        "which `createUser` was called cannot be told apart in the graph: {edges:?}"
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
/// caller. The call site says which one made the call, so the edge stands. A
/// call *to* `refresh` is still refused, so the shared name cannot carry
/// reachability from one declaration to the other.
#[test]
fn a_caller_sharing_its_name_connects_but_is_never_a_callee() {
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
        vec![("refresh".to_owned(), "loadPools".to_owned())],
        "`refresh` → `loadPools` is cited at its call; `redraw` reaches nothing"
    );
}

#[test]
fn a_name_declared_once_beside_a_duplicate_still_connects() {
    // Refusing `createUser` must not refuse the file's other methods.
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
        vec![("loadItems".to_owned(), "readItems".to_owned())]
    );
}

// ── A function declared inside another ──────────────────────────────
//
// Nothing outside a function can import or reach what is declared inside it,
// so such a declaration does not make its name ambiguous to a call from
// elsewhere. It still counts where it could be meant, and where its own calls
// would be credited to the name it shares.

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
    add_client_call_edges(&mut graph, &parsed, &modules, None).expect("endpoints exist");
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

/// A nested `save` that makes a call of its own would have that call credited
/// to `save`, and so make the top-level `save`, which issues nothing, look as
/// if it reached a request.
#[test]
fn a_nested_namesake_that_makes_calls_still_makes_the_callee_ambiguous() {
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
        vec![("save".to_owned(), "loadPools".to_owned())],
        "the nested `save` calls `loadPools`; `go` reaches no request"
    );
}

/// Inside the function that declares it, `save()` may mean the nested `save`,
/// which the graph cannot tell from the top-level one.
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
        vec![("buy".to_owned(), "checkout".to_owned())],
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
    assert_eq!(edges, vec![("load".to_owned(), "fetchIcons".to_owned())]);
}

#[test]
fn a_property_sharing_a_module_functions_name_lends_it_no_request() {
    // Named, the property would share the module function's node
    // (ADR-0011), and a call to the function would seem to reach the
    // property's request. The property is left unnamed, so its request is
    // the file's and neither call reaches one.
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
