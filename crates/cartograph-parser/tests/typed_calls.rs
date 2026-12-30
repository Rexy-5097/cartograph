//! A call with type arguments states the same facts as one without (#307).
//!
//! The grammar reads `await f<T>(x)` as a call of `await f`, and does the same
//! with `void`, `!`, `typeof` and the arithmetic operators. Each source is
//! compared with itself without the type arguments, blanked out so that every
//! position stays where it was: nothing the file records may differ.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{FileAnalysis, HttpMethodHint, RequestContext};

const TYPE_ARGUMENTS: &str = "<Row[]>";

fn analysis(source: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_source("web/client.ts", source)
        .expect("a supported language")
}

/// The analysis of `source`, checked against the one without type arguments.
fn same_as_untyped(source: &str) -> FileAnalysis {
    assert!(source.contains(TYPE_ARGUMENTS), "{source}");
    let typed = analysis(source);
    let untyped = analysis(&source.replace(TYPE_ARGUMENTS, "       "));
    assert_eq!(typed.calls, untyped.calls, "{source}");
    assert_eq!(typed.http_calls, untyped.http_calls, "{source}");
    assert_eq!(typed.axios, untyped.axios, "{source}");
    assert_eq!(typed.clients, untyped.clients, "{source}");
    assert_eq!(typed.symbols, untyped.symbols, "{source}");
    typed
}

const OPERATORS: [&str; 7] = [
    "await ",
    "void ",
    "!",
    "typeof ",
    "-",
    "1 + ",
    "await /* c */ ",
];

#[test]
fn an_operator_before_a_typed_call_is_not_part_of_what_is_called() {
    for call in [
        "axios.get<Row[]>('/orders')",
        "api.post<Row[]>('/orders', body)",
        "api<Row[]>({ url: '/orders', method: 'POST' })",
        "api.request<Row[]>({ url: '/orders' })",
        "this.http.get<Row[]>('/orders')",
        "axios?.get<Row[]>('/orders')",
        "(o.client ?? api).get<Row[]>({ url: '/orders' })",
        "axios.create({ baseURL: '/v2' })<Row[]>({ url: '/orders' })",
        "fetch<Row[]>('/orders', { method: 'PUT' })",
        "request<Row[]>({ url: '/orders' })",
        "axios.get<Row[]>('/orders').then((r) => r.data)",
    ] {
        for operator in OPERATORS {
            let source = format!(
                "import axios from 'axios';\nconst api = axios.create({{ baseURL: '/v1' }});\n\
                 export async function load(o, body) {{\n  {operator}{call};\n}}\n"
            );
            let found = same_as_untyped(&source);
            assert_eq!(found.http_calls.len(), 1, "{source}");
            let callee = &found.http_calls[0].callee;
            assert!(!callee.contains("await"), "{callee}: {source}");
        }
    }
}

#[test]
fn a_typed_await_reads_what_the_report_wrote() {
    let found = same_as_untyped(
        "import axios from 'axios';\nexport async function list() {\n  \
         const { data } = await axios.get<Row[]>('/api/orders');\n  return data;\n}\n",
    );
    let call = &found.http_calls[0];
    assert_eq!(call.callee, "axios.get");
    assert_eq!(call.method_hint, Some(HttpMethodHint::Get));
    assert_eq!(call.enclosing.as_deref(), Some("list"));
    assert!(
        found
            .calls
            .iter()
            .any(|c| c.callee.to_string() == "axios.get")
    );
}

/// An instance only called is not handed to code that could change its base.
#[test]
fn a_typed_await_does_not_unsettle_the_instance_it_calls() {
    for call in [
        "await api<Row[]>({ url: '/orders' })",
        "await api.get<Row[]>('/orders')",
        "void api.get<Row[]>('/orders')",
    ] {
        let found = same_as_untyped(&format!(
            "import axios from 'axios';\nexport const api = axios.create({{ baseURL: '/v2' }});\n\
             export async function load() {{ return {call}; }}\n"
        ));
        assert_eq!(
            found.http_calls[0].request_context,
            Some(RequestContext::AxiosBase("/v2".to_owned())),
            "{call}"
        );
    }
}

/// Only an operator that the grammar misplaces is passed over: a call of what
/// an awaited value is stays one of an expression Cartograph does not name.
#[test]
fn a_parenthesised_await_is_still_what_is_called() {
    let found = same_as_untyped("async function f() { (await load())<Row[]>('/orders'); }\n");
    assert!(found.http_calls.is_empty());
}
