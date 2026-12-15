//! A local binding shadows a module-level URL constant of the same name
//! (issue #172).
//!
//! `const BASE = '/admin'` at module level and `const BASE = '/public'` in a
//! function: the function's request reads `/public`, so resolving its URL
//! with the module's `/admin` links it to the wrong handler with full
//! confidence. A request whose URL names a locally bound name must never be
//! resolved with the module value. These fixtures pair every such binding
//! form with a backend that has *both* routes, so a wrong resolution is an
//! accepted edge rather than a silent miss.

use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_resolver::{
    MatchStatus, RouteIndex, collect_exported_constants, match_client, normalize_client_call,
    normalize_route_declaration, resolve_url, scope_for_file, with_resolved_url,
};

const API: &str = "from fastapi import FastAPI
app = FastAPI()
@app.get('/public/orders')
def list_orders(): return []
@app.get('/admin/orders')
def admin_orders(): return []
";

/// One request's outcome: status, the accepted route's path, the derived URL.
type Outcome = (MatchStatus, Option<String>, String);

fn analyse(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut analyzer = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(path, src)| analyzer.analyze_source(path, src).expect("fixture parses"))
        .collect()
}

/// Every request in `client` (the last of `files`), matched against [`API`].
fn outcomes(files: &[(&str, &str)]) -> Vec<Outcome> {
    let mut all: Vec<(&str, &str)> = files.to_vec();
    all.push(("api/app.py", API));
    let analysed = analyse(&all);
    let exported = collect_exported_constants(&analysed);
    let index = RouteIndex::build(analysed.iter().flat_map(|f| {
        f.routes
            .iter()
            .map(move |r| normalize_route_declaration(r, &f.path, f.language))
    }));
    let client = &analysed[files.len() - 1];
    let scope = scope_for_file(client, &exported);
    client
        .http_calls
        .iter()
        .map(|call| {
            let resolved = resolve_url(call, client, &scope);
            let effective = resolved
                .as_ref()
                .map_or_else(|| call.clone(), |r| with_resolved_url(call, r));
            let derived = resolved
                .as_ref()
                .map_or_else(|| format!("{:?}", call.url), |r| r.value.to_string());
            let canonical = normalize_client_call(&effective, &client.path, client.language);
            let result = match_client(&canonical, &index);
            let accepted = result.accepted().map(|c| c.route.path.to_string());
            (result.status, accepted, derived)
        })
        .collect()
}

/// The request is not resolved with the module value: no edge to the admin
/// route, and `/admin` is nowhere in the derived URL.
fn assert_not_resolved_with_module_value(label: &str, outcome: &Outcome) {
    let (status, accepted, derived) = outcome;
    assert_eq!(
        accepted.as_deref(),
        None,
        "{label}: the shadowed module constant must not decide an edge ({status:?}, {derived})"
    );
    assert!(
        !derived.contains("/admin"),
        "{label}: the module value leaked into the URL: {derived}"
    );
}

#[test]
fn the_issue_172_typescript_fixture_is_not_linked_to_the_admin_handler() {
    let read = outcomes(&[(
        "web/client.ts",
        "const BASE='/admin';
export function load(){const BASE='/public'; return fetch(`${BASE}/orders`);}
",
    )]);
    assert_eq!(read.len(), 1);
    assert_not_resolved_with_module_value("issue fixture", &read[0]);
}

#[test]
fn the_issue_172_python_fixture_is_not_linked_to_the_admin_handler() {
    let read = outcomes(&[(
        "svc/client.py",
        "import requests
BASE='/admin'
def load():
    BASE='/public'
    return requests.get(f'{BASE}/orders')
",
    )]);
    assert_eq!(read.len(), 1);
    assert_not_resolved_with_module_value("issue fixture", &read[0]);
}

#[test]
fn every_typescript_local_binding_form_shadows_the_module_constant() {
    for (label, body) in [
        (
            "parameter",
            "export function load(BASE: string) {
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "arrow parameter",
            "export const load = (BASE) => fetch(`${BASE}/orders`);",
        ),
        (
            "single arrow parameter",
            "export const load = BASE => fetch(`${BASE}/orders`);",
        ),
        (
            "method parameter",
            "export class Api {
  load(BASE: string) {
    return fetch(`${BASE}/orders`);
  }
}",
        ),
        (
            "let in an enclosing block",
            "export function load(x) {
  if (x) {
    let BASE = '/public';
    return fetch(`${BASE}/orders`);
  }
}",
        ),
        (
            "hoisted var",
            "export function load(x) {
  if (x) { var BASE = '/public'; }
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "catch binding",
            "export async function load() {
  try { await go(); } catch (BASE) {
    return fetch(`${BASE}/orders`);
  }
}",
        ),
        (
            "destructuring",
            "export function load(cfg) {
  const { BASE } = cfg;
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "destructured parameter",
            "export function load({ BASE }) {
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "for-of target",
            "export function load(bases) {
  for (const BASE of bases) { fetch(`${BASE}/orders`); }
}",
        ),
        (
            "module-level callback parameter",
            "['/public'].forEach((BASE) => fetch(`${BASE}/orders`));",
        ),
        (
            "closure over the enclosing function's local",
            "export function load() {
  const BASE = '/public';
  function inner() { return fetch(`${BASE}/orders`); }
  return inner();
}",
        ),
        (
            "concatenation",
            "export function load() {
  const BASE = '/public';
  return fetch(BASE + '/orders');
}",
        ),
        (
            "axios call over several lines",
            "export function load() {
  const BASE = '/public';
  return axios.get(
    `${BASE}/orders`,
  );
}",
        ),
    ] {
        let client = format!("const BASE = '/admin';\n{body}\n");
        let read = outcomes(&[("web/client.ts", &client)]);
        assert_eq!(read.len(), 1, "{label}: one request");
        assert_not_resolved_with_module_value(label, &read[0]);
    }
}

#[test]
fn a_local_shadowing_a_bare_url_constant_is_not_resolved() {
    let read = outcomes(&[(
        "web/client.ts",
        "const URL = '/admin/orders';
export function load() {
  const URL = '/public/orders';
  return fetch(URL);
}
",
    )]);
    assert_not_resolved_with_module_value("bare identifier", &read[0]);
}

#[test]
fn a_local_shadowing_an_imported_constant_is_not_resolved() {
    let read = outcomes(&[
        ("web/config.ts", "export const BASE = '/admin';\n"),
        (
            "web/client.ts",
            "import { BASE } from './config';
export function load(BASE) {
  return fetch(`${BASE}/orders`);
}
",
        ),
    ]);
    assert_not_resolved_with_module_value("imported", &read[0]);
}

#[test]
fn typescript_requests_the_local_does_not_reach_still_use_the_module_constant() {
    // The binding hides the name only where it is in scope: a sibling
    // function, a block the request is not in, and an object key are not
    // bindings of the request's `BASE`.
    let read = outcomes(&[(
        "web/client.ts",
        "const BASE = '/admin';
export function pub() {
  const BASE = '/public';
  return fetch(`${BASE}/orders`);
}
export function admin() {
  return fetch(`${BASE}/orders`);
}
export function blocked(x) {
  if (x) { const BASE = '/public'; console.log(BASE); }
  return fetch(`${BASE}/orders`);
}
export function keyed() {
  const o = { BASE: '/public' };
  return fetch(`${BASE}/orders`, o);
}
",
    )]);
    assert_eq!(read.len(), 4);
    assert_not_resolved_with_module_value("pub", &read[0]);
    for (label, outcome) in [
        ("admin", &read[1]),
        ("blocked", &read[2]),
        ("keyed", &read[3]),
    ] {
        assert_eq!(
            outcome.1.as_deref(),
            Some("/admin/orders"),
            "{label}: the module constant still applies: {outcome:?}"
        );
    }
}

/// Each Python binding form, as the body after `BASE = '/admin'`.
const PYTHON_BINDING_FORMS: &[(&str, &str)] = &[
    (
        "parameter",
        "def load(BASE):
    return requests.get(f'{BASE}/orders')",
    ),
    (
        "default parameter",
        "def load(BASE='/public'):
    return requests.get(f'{BASE}/orders')",
    ),
    (
        "method parameter",
        "class Api:
    def load(self, BASE):
        return requests.get(f'{BASE}/orders')",
    ),
    (
        "assignment after the request",
        "def load():
    r = requests.get(f'{BASE}/orders')
    BASE = '/public'
    return r",
    ),
    (
        "for target",
        "def load(bases):
    for BASE in bases:
        requests.get(f'{BASE}/orders')",
    ),
    (
        "with target",
        "def load():
    with opener() as BASE:
        return requests.get(f'{BASE}/orders')",
    ),
    (
        "except target",
        "def load():
    try:
        go()
    except Exception as BASE:
        return requests.get(f'{BASE}/orders')",
    ),
    (
        "tuple destructuring",
        "def load():
    BASE, other = '/public', 1
    return requests.get(f'{BASE}/orders')",
    ),
    (
        "walrus",
        "def load():
    if (BASE := '/public'):
        return requests.get(f'{BASE}/orders')",
    ),
    (
        "closure over the enclosing function's local",
        "def load():
    BASE = '/public'
    def inner():
        return requests.get(f'{BASE}/orders')
    return inner()",
    ),
    (
        "lambda parameter",
        "def load():
    get = lambda BASE: requests.get(f'{BASE}/orders')
    return get('/public')",
    ),
    (
        "module-level lambda parameter",
        "get = lambda BASE: requests.get(f'{BASE}/orders')",
    ),
    (
        "comprehension target",
        "def load(bases):
    return [requests.get(f'{BASE}/orders') for BASE in bases]",
    ),
    (
        "concatenation",
        "def load():
    BASE = '/public'
    return requests.get(BASE + '/orders')",
    ),
    (
        "global rebinding",
        "def load():
    global BASE
    BASE = '/public'
    return requests.get(f'{BASE}/orders')",
    ),
    (
        "class body attribute",
        "class Api:
    BASE = '/public'
    orders = requests.get(f'{BASE}/orders')",
    ),
    (
        "local function",
        "def load():
    def BASE():
        return '/public'
    return requests.get(f'{BASE}/orders')",
    ),
    (
        "module-level for target",
        "for BASE in ['/public']:
    requests.get(f'{BASE}/orders')",
    ),
];

#[test]
fn every_python_local_binding_form_shadows_the_module_constant() {
    for (label, body) in PYTHON_BINDING_FORMS {
        let client = format!("import requests\nBASE = '/admin'\n{body}\n");
        let read = outcomes(&[("svc/client.py", &client)]);
        assert_eq!(read.len(), 1, "{label}: one request");
        assert_not_resolved_with_module_value(label, &read[0]);
    }
}

#[test]
fn a_python_module_level_rebinding_refuses_the_constant_for_every_request() {
    // `BASE` is `/public` by the time `load` runs; the assignment the
    // constant was read from no longer decides it.
    let read = outcomes(&[(
        "svc/client.py",
        "import requests
BASE = '/admin'
BASE, OTHER = '/public', 1
def load():
    return requests.get(f'{BASE}/orders')
",
    )]);
    assert_not_resolved_with_module_value("tuple rebinding", &read[0]);
}

#[test]
fn python_requests_the_local_does_not_reach_still_use_the_module_constant() {
    let read = outcomes(&[(
        "svc/client.py",
        "import requests
BASE = '/admin'
def pub():
    BASE = '/public'
    return requests.get(f'{BASE}/orders')
def admin():
    return requests.get(f'{BASE}/orders')
def other_name():
    base = '/public'
    return requests.get(f'{BASE}/orders')
",
    )]);
    assert_eq!(read.len(), 3);
    assert_not_resolved_with_module_value("pub", &read[0]);
    for (label, outcome) in [("admin", &read[1]), ("other name", &read[2])] {
        assert_eq!(
            outcome.1.as_deref(),
            Some("/admin/orders"),
            "{label}: the module constant still applies: {outcome:?}"
        );
    }
}

#[test]
fn only_names_a_module_constant_or_import_could_supply_are_recorded() {
    // The bindings are recorded so the resolver can hide a module value; a
    // local no module-level name shares (the usual `url` parameter) adds
    // nothing to the parse output.
    let files = analyse(&[
        (
            "web/plain.ts",
            "export function get(url) { return fetch(url); }\n",
        ),
        (
            "svc/plain.py",
            "import requests\ndef get(url):\n    return requests.get(url)\n",
        ),
        (
            "web/client.ts",
            "const BASE='/admin';
export function load(){const BASE='/public'; return fetch(`${BASE}/orders`);}
",
        ),
    ]);
    assert!(
        files[0].name_bindings.is_empty(),
        "{:?}",
        files[0].name_bindings
    );
    assert!(
        files[1].name_bindings.is_empty(),
        "{:?}",
        files[1].name_bindings
    );
    let recorded: Vec<_> = files[2]
        .name_bindings
        .iter()
        .map(|b| (b.name.as_str(), b.function.as_deref(), b.span.start_line))
        .collect();
    assert_eq!(recorded, vec![("BASE", Some("load"), 2)]);
}

#[test]
fn a_class_attribute_hides_the_constant_from_the_class_body_only() {
    // A method does not see its class's attributes as bare names: its `BASE`
    // is the module's.
    let read = outcomes(&[(
        "svc/client.py",
        "import requests
BASE = '/admin'
class Api:
    BASE = '/public'
    listing = requests.get(f'{BASE}/orders')
    def load(self):
        return requests.get(f'{BASE}/orders')
",
    )]);
    assert_eq!(read.len(), 2);
    assert_not_resolved_with_module_value("class body", &read[0]);
    assert_eq!(
        read[1].1.as_deref(),
        Some("/admin/orders"),
        "method: {:?}",
        read[1]
    );
}

#[test]
fn a_local_function_declaration_shadows_the_constant_in_the_enclosing_function() {
    let read = outcomes(&[(
        "web/client.ts",
        "const BASE = '/admin';
export function load() {
  function BASE() { return '/public'; }
  return fetch(`${BASE}/orders`);
}
",
    )]);
    assert_not_resolved_with_module_value("local function", &read[0]);
}

#[test]
fn a_var_in_a_loop_head_binds_for_the_whole_function() {
    // `var` is function-scoped: the request after the loop reads the loop's
    // `BASE`. A `let` or `const` head stays inside the loop.
    for (label, body) in [
        (
            "for-of var",
            "export function load() {
  for (var BASE of ['/public']) {}
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "for-in var",
            "export function load(o) {
  for (var BASE in o) {}
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "labeled loop",
            "export function load() {
  outer: for (var BASE of ['/public']) { break outer; }
  return fetch(`${BASE}/orders`);
}",
        ),
    ] {
        let client = format!("const BASE = '/admin';\n{body}\n");
        let read = outcomes(&[("web/client.ts", &client)]);
        assert_eq!(read.len(), 1, "{label}: one request");
        assert_not_resolved_with_module_value(label, &read[0]);
    }
    let read = outcomes(&[(
        "web/client.ts",
        "const BASE = '/admin';
export function load() {
  for (let BASE of ['/public']) {}
  for (const BASE of ['/public']) {}
  return fetch(`${BASE}/orders`);
}
",
    )]);
    assert_eq!(read[0].1.as_deref(), Some("/admin/orders"), "{read:?}");
}

#[test]
fn a_using_declaration_shadows_the_constant() {
    for (label, body) in [
        (
            "using",
            "export function load() {
  using BASE = open();
  return fetch(`${BASE}/orders`);
}",
        ),
        (
            "await using",
            "export async function load() {
  await using BASE = open();
  return fetch(`${BASE}/orders`);
}",
        ),
    ] {
        let client = format!("const BASE = '/admin';\n{body}\n");
        let read = outcomes(&[("web/client.ts", &client)]);
        assert_eq!(read.len(), 1, "{label}: one request");
        assert_not_resolved_with_module_value(label, &read[0]);
    }
}

#[test]
fn a_match_capture_pattern_shadows_the_constant() {
    for pattern in [
        "BASE",
        "{'b': BASE}",
        "[BASE, *_]",
        "Point(x=BASE)",
        "Point(BASE)",
        "_ as BASE",
        "A.B | BASE",
        "[*BASE]",
        "{**BASE}",
    ] {
        let client = format!(
            "import requests
BASE = '/admin'
def load(x):
    match x:
        case {pattern}:
            return requests.get(f'{{BASE}}/orders')
"
        );
        let read = outcomes(&[("svc/client.py", &client)]);
        assert_eq!(read.len(), 1, "case {pattern}: one request");
        assert_not_resolved_with_module_value(&format!("case {pattern}"), &read[0]);
    }
    // A dotted value pattern is compared against, the class of a class
    // pattern is looked up, and `_` binds nothing.
    for pattern in ["Consts.BASE", "_", "BASE.x", "BASE()"] {
        let client = format!(
            "import requests
BASE = '/admin'
def load(x):
    match x:
        case {pattern}:
            return requests.get(f'{{BASE}}/orders')
"
        );
        let read = outcomes(&[("svc/client.py", &client)]);
        assert_eq!(
            read[0].1.as_deref(),
            Some("/admin/orders"),
            "case {pattern}: {read:?}"
        );
    }
}
