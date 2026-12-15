//! What may state a request's URL and method (#173, #174).
//!
//! `axios.post(url, data, config)` sends `data` as the request body: a `url`
//! or `method` key inside it is a body field, not the request's URL or
//! method (#173). Only a configuration object — `axios(config)`, a config-first
//! client call, or the config slot of a positional call — describes the
//! request, and a URL written positionally wins over one in the config, as
//! axios merges it.
//!
//! In an options object the last effective `method` wins, exactly as in
//! JavaScript: `{method: 'POST', ...override}` lets the spread replace `POST`.
//! When a later spread or computed key might replace a stated method, the
//! method cannot be decided statically, and it is refused rather than guessed
//! (#174).

use cartograph_parser::Analyzer;
use cartograph_parser::model::{HttpMethodHint, UrlObservation};

/// `(callee, method hint, url)` per observation.
fn observed(source: &str) -> Vec<(String, Option<HttpMethodHint>, UrlObservation)> {
    let analysis = Analyzer::new()
        .expect("grammars load")
        .analyze_source("web/client.ts", source)
        .expect("analyses");
    analysis
        .http_calls
        .iter()
        .map(|call| (call.callee.clone(), call.method_hint, call.url.clone()))
        .collect()
}

fn literal(value: &str) -> UrlObservation {
    UrlObservation::Literal {
        value: value.to_owned(),
    }
}

fn dynamic(source: &str) -> UrlObservation {
    UrlObservation::Dynamic {
        source: source.to_owned(),
    }
}

// ── #173: request data never states the URL or method ───────────────

/// The issue's reproduction: the body's `url` and `method` are body fields.
#[test]
fn axios_post_data_does_not_supply_the_url_or_method() {
    let calls = observed(
        "import axios from 'axios';\n\
         export function send(){ return axios.post('/orders', {url:'/preview', method:'GET'}); }\n",
    );
    assert_eq!(
        calls,
        [(
            "axios.post".to_owned(),
            Some(HttpMethodHint::Post),
            literal("/orders")
        )]
    );
}

#[test]
fn every_body_verb_ignores_a_url_in_its_data() {
    for verb in ["put", "patch"] {
        let calls = observed(&format!(
            "import axios from 'axios';\n\
             export function send(){{ return axios.{verb}('/orders/1', {{url:'/preview'}}); }}\n"
        ));
        assert_eq!(
            calls,
            [(
                format!("axios.{verb}"),
                HttpMethodHint::from_name(verb),
                literal("/orders/1")
            )],
            "{verb}"
        );
    }
}

/// A positional URL wins over the config's: axios merges `{method, url}`
/// from the call over the config object.
#[test]
fn a_positional_url_wins_over_a_config_url() {
    let calls = observed(
        "import axios from 'axios';\n\
         export const a = () => axios.post('/orders', {}, {url:'/preview', method:'GET'});\n\
         export const b = () => axios.get('/orders', {url:'/preview', method:'POST'});\n\
         export const c = () => axios('/orders', {url:'/preview', method:'POST'});\n",
    );
    assert_eq!(
        calls,
        [
            (
                "axios.post".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
            (
                "axios.get".to_owned(),
                Some(HttpMethodHint::Get),
                literal("/orders")
            ),
            (
                "axios".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
        ]
    );
}

/// A fetch init object is not a request configuration either.
#[test]
fn a_fetch_init_does_not_supply_the_url() {
    let calls = observed("export const f = () => fetch('/orders', {url:'/preview'});\n");
    assert_eq!(calls, [("fetch".to_owned(), None, literal("/orders"))]);
}

/// A positional URL is the request's URL whatever it is: no object, data
/// or config, supplies one, and the method rules are unchanged (#173 review).
#[test]
fn with_a_dynamic_url_no_object_supplies_the_url() {
    let calls = observed(
        "import axios from 'axios';\n\
         export const a = (u) => axios.post(u, {url:'/preview', method:'GET'});\n\
         export const b = (u) => axios.post(u, {x:1}, {url:'/preview', method:'GET'});\n\
         export const c = (u) => axios.delete(u, {url:'/preview', method:'GET'});\n\
         export const d = (u) => fetch(u, {url:'/preview', method:'POST'});\n\
         export const e = (u) => axios(u, {url:'/preview'});\n",
    );
    assert_eq!(
        calls,
        [
            (
                "axios.post".to_owned(),
                Some(HttpMethodHint::Post),
                dynamic("u")
            ),
            (
                "axios.post".to_owned(),
                Some(HttpMethodHint::Post),
                dynamic("u")
            ),
            (
                "axios.delete".to_owned(),
                Some(HttpMethodHint::Delete),
                dynamic("u")
            ),
            ("fetch".to_owned(), Some(HttpMethodHint::Post), dynamic("u")),
            ("axios".to_owned(), None, dynamic("u")),
        ]
    );
}

/// An unnamed callee is held to the same signature.
#[test]
fn an_unnamed_callee_does_not_read_its_post_data_either() {
    let calls = observed(
        "export const a = (o) => (o.client ?? client).post('/orders', {url:'/preview'});\n",
    );
    assert!(calls.is_empty(), "{calls:?}");
}

/// The config-first shapes generated clients write are unchanged.
#[test]
fn config_first_calls_still_state_the_url_and_method() {
    let calls = observed(
        "import axios from 'axios';\n\
         export const a = () => axios({url:'/orders', method:'POST'});\n\
         export const b = () => axios.request({url:'/orders', method:'DELETE'});\n\
         export const c = () => __request(OpenAPI, {method:'PUT', url:'/orders'});\n\
         export const d = (o) => (o.client ?? client).post({url:'/orders'});\n\
         export const e = () => client.get({url:'/orders', method:'PATCH'});\n",
    );
    assert_eq!(
        calls,
        [
            (
                "axios".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
            (
                "axios.request".to_owned(),
                Some(HttpMethodHint::Delete),
                literal("/orders")
            ),
            (
                "__request".to_owned(),
                Some(HttpMethodHint::Put),
                literal("/orders")
            ),
            (
                "post".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
            (
                "client.get".to_owned(),
                Some(HttpMethodHint::Patch),
                literal("/orders")
            ),
        ]
    );
}

// ── #174: the last effective `method` wins, or none is claimed ──────

/// The issue's reproduction: the spread replaces `POST`, so the method is
/// not `POST`, and what the spread holds is not decided here.
#[test]
fn a_spread_after_the_method_makes_it_undecidable() {
    let calls = observed(
        "const override={method:'GET'};\n\
         export function load(){ return fetch('/orders', {method:'POST', ...override}); }\n",
    );
    assert_eq!(calls, [("fetch".to_owned(), None, literal("/orders"))]);
}

/// A literal after the spread is the effective method again (the issue's
/// control), and of two literals the later one wins.
#[test]
fn the_last_literal_method_wins() {
    let calls = observed(
        "const override={method:'GET'};\n\
         export const a = () => fetch('/orders', {...override, method:'POST'});\n\
         export const b = () => fetch('/orders', {method:'POST', method:'PUT'});\n\
         export const c = () => fetch('/orders', {method:'POST', ...override, method:'DELETE'});\n",
    );
    assert_eq!(
        calls,
        [
            (
                "fetch".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
            (
                "fetch".to_owned(),
                Some(HttpMethodHint::Put),
                literal("/orders")
            ),
            (
                "fetch".to_owned(),
                Some(HttpMethodHint::Delete),
                literal("/orders")
            ),
        ]
    );
}

/// Anything later that may set `method` without a literal is refused too.
#[test]
fn a_later_non_literal_method_is_refused() {
    let calls = observed(
        "export const a = (m) => fetch('/orders', {method:'POST', method: m});\n\
         export const b = (method) => fetch('/orders', {method:'POST', method});\n\
         export const c = (k) => fetch('/orders', {method:'POST', [k]: 'GET'});\n\
         export const d = () => fetch('/orders', {method:'POST', ['method']: 'GET'});\n",
    );
    assert_eq!(
        calls,
        [
            ("fetch".to_owned(), None, literal("/orders")),
            ("fetch".to_owned(), None, literal("/orders")),
            ("fetch".to_owned(), None, literal("/orders")),
            // A computed key that is a string literal is decided: `GET`.
            (
                "fetch".to_owned(),
                Some(HttpMethodHint::Get),
                literal("/orders")
            ),
        ]
    );
}

/// Unrelated keys and spreads before the method leave it decided.
#[test]
fn keys_that_cannot_set_the_method_leave_it_alone() {
    let calls = observed(
        "export const a = (h) => fetch('/orders', {...h, method:'POST', headers: h, body: '{}'});\n\
         export const b = () => fetch('/orders', {method:'POST', 'Content-Type': 'x'});\n",
    );
    assert_eq!(
        calls,
        [
            (
                "fetch".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
            (
                "fetch".to_owned(),
                Some(HttpMethodHint::Post),
                literal("/orders")
            ),
        ]
    );
}

/// `axios(url, config)` and configuration objects follow the same rule.
#[test]
fn configuration_objects_use_the_last_effective_method() {
    let calls = observed(
        "import axios from 'axios';\n\
         export const a = (o) => axios('/orders', {method:'POST', ...o});\n\
         export const b = (o) => __request(OpenAPI, {method:'POST', url:'/orders', ...o});\n\
         export const c = () => __request(OpenAPI, {method:'POST', url:'/orders', method:'PUT'});\n\
         export const d = (o) => client.post({method:'GET', url:'/orders', ...o});\n",
    );
    assert_eq!(
        calls,
        [
            ("axios".to_owned(), None, literal("/orders")),
            ("__request".to_owned(), None, literal("/orders")),
            (
                "__request".to_owned(),
                Some(HttpMethodHint::Put),
                literal("/orders")
            ),
            // Undecided is refused, not replaced by the callee's verb.
            ("client.post".to_owned(), None, literal("/orders")),
        ]
    );
}

/// A computed key may itself be `method`, wherever it appears; a later
/// literal still decides it.
#[test]
fn a_computed_key_leaves_the_method_undecided() {
    let calls = observed(
        "export const a = (m) => client.post({[m]:'GET', url:'/orders'});\n\
         export const b = (m) => client.post({url:'/orders', method:'PUT', [m]:'GET'});\n\
         export const c = (m) => client.post({[m]:'GET', method:'PUT', url:'/orders'});\n\
         export const d = (m) => fetch('/orders', {[m]:'GET'});\n",
    );
    assert_eq!(
        calls,
        [
            ("client.post".to_owned(), None, literal("/orders")),
            ("client.post".to_owned(), None, literal("/orders")),
            (
                "client.post".to_owned(),
                Some(HttpMethodHint::Put),
                literal("/orders")
            ),
            ("fetch".to_owned(), None, literal("/orders")),
        ]
    );
}
