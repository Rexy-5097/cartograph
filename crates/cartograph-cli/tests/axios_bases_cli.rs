//! Axios bases that the call site cannot prove, through the real binary
//! (#175, #218).
//!
//! An instance imported from another module, an instance whose `defaults` are
//! written, an alias of one, and the library's own `axios.defaults` all make
//! the base unknown for the calls they reach, and such a call is refused for
//! its unknown prefix with the path it wrote kept (#218). An instance created
//! once with a literal `baseURL` and never written keeps its composed match.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-axios-bases-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn run(&self, command: &str, json: bool) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cartograph"));
        cmd.arg(command).arg(&self.root);
        if json {
            cmd.arg("--json");
        }
        let output = cmd.output().expect("the binary runs");
        String::from_utf8(output.stdout).expect("utf-8")
    }

    fn matched(&self) -> Value {
        serde_json::from_str(&self.run("match", true)).expect("match emits JSON")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The single match of a file, as `(status, client_route, reason, first
/// candidate's handler)`.
fn only_match(report: &Value, file: &str) -> (String, String, String, String) {
    let matches: Vec<&Value> = report["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .filter(|m| m["client_file"] == file)
        .collect();
    assert_eq!(matches.len(), 1, "{file}: {matches:#?}");
    let m = matches[0];
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    (
        text(&m["status"]),
        text(&m["client_route"]),
        text(&m["unsupported_reason"]),
        text(&m["candidates"][0]["handler"]),
    )
}

const ORDERS_DEFAULT_AND_V2: &str = "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/orders')\ndef list_default(): return []\n@app.get('/v2/orders')\ndef list_v2(): return []\n";

fn refused(status: &(String, String, String, String), route: &str) {
    assert_eq!(
        (status.0.as_str(), status.1.as_str(), status.2.as_str()),
        ("unsupported", route, "ClientPrefixUnresolved"),
        "{status:?}"
    );
}

/// #175, first reproduction: an instance imported from another module.
#[test]
fn a_request_on_an_imported_instance_is_refused_not_joined_without_its_base() {
    let tree = Tree::new("imported");
    tree.write(
        "instance.ts",
        "import axios from 'axios';\nexport const api=axios.create({baseURL:'/v2'});\n",
    );
    tree.write(
        "client.ts",
        "import {api} from './instance';\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    refused(&only_match(&tree.matched(), "client.ts"), "GET /{*}/orders");
}

/// #175, second reproduction: a write to the instance's `defaults`.
#[test]
fn a_request_on_an_instance_whose_defaults_base_is_written_is_refused() {
    let tree = Tree::new("written");
    tree.write(
        "client.ts",
        "import axios from 'axios';\nconst api=axios.create({baseURL:'/v1'});\napi.defaults.baseURL='/v2';\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/v1/orders')\ndef list_v1(): return []\n@app.get('/v2/orders')\ndef list_v2(): return []\n",
    );
    refused(&only_match(&tree.matched(), "client.ts"), "GET /{*}/orders");
}

/// The forms a write takes: conditional, inside a function, `defaults`
/// replaced, handed to `Object.assign`, deleted, through an alias.
#[test]
fn every_form_of_base_write_unsettles_the_base() {
    for write in [
        "if (flag) { api.defaults.baseURL = '/v2'; }",
        "export function rebase(host: string) { api.defaults.baseURL = host; }",
        "api.defaults = { ...api.defaults, baseURL: '/v2' };",
        "Object.assign(api.defaults, { baseURL: '/v2' });",
        "api.defaults['baseURL'] = '/v2';",
        "delete api.defaults.baseURL;",
        "api.defaults.baseURL ??= '/v2';",
        "const alias = api; alias.defaults.baseURL = '/v2';",
    ] {
        let tree = Tree::new("forms");
        tree.write(
            "client.ts",
            &format!(
                "import axios from 'axios';\nconst api = axios.create({{baseURL:'/v1'}});\n{write}\nexport function load(){{return api.get('/orders');}}\n"
            ),
        );
        tree.write(
            "app.py",
            "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/v1/orders')\ndef list_v1(): return []\n",
        );
        let decision = only_match(&tree.matched(), "client.ts");
        assert_eq!(decision.0, "unsupported", "{write}: {decision:?}");
        assert_eq!(
            decision.2, "ClientPrefixUnresolved",
            "{write}: {decision:?}"
        );
    }
}

/// Another default, or reading the base, leaves the base composed: today's
/// behaviour for an instance created once with a literal `baseURL`.
#[test]
fn reading_the_base_or_writing_another_default_keeps_the_composed_match() {
    let tree = Tree::new("other-defaults");
    tree.write(
        "client.ts",
        "import axios from 'axios';\nconst api = axios.create({baseURL:'/v2'});\napi.defaults.headers.common['X-Token'] = 't';\napi.defaults.timeout = 5;\nconsole.log(api.defaults.baseURL);\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    let decision = only_match(&tree.matched(), "client.ts");
    assert_eq!(
        (
            decision.0.as_str(),
            decision.1.as_str(),
            decision.3.as_str()
        ),
        ("exact", "GET /v2/orders", "list_v2"),
        "{decision:?}"
    );
}

/// The same instance used where it is created, but rebased by another module.
#[test]
fn a_write_in_another_module_unsettles_the_creating_modules_own_requests() {
    let tree = Tree::new("written-elsewhere");
    tree.write(
        "instance.ts",
        "import axios from 'axios';\nexport const api = axios.create({baseURL:'/v2'});\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write(
        "main.ts",
        "import {api} from './instance';\nexport function boot(host: string){ api.defaults.baseURL = host; }\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    refused(
        &only_match(&tree.matched(), "instance.ts"),
        "GET /{*}/orders",
    );
}

/// A default export, a renamed export and a barrel re-export are the same
/// instance, and so is a local alias of an import.
#[test]
fn exported_instances_are_followed_through_default_renamed_and_barrel_exports() {
    let layouts: [(&str, &str, &str); 5] = [
        (
            "import axios from 'axios';\nconst instance = axios.create({baseURL:'/v2'});\nexport default instance;\n",
            "",
            "import http from './http';\nexport function load(){return http.get('/orders');}\n",
        ),
        (
            "import axios from 'axios';\nexport default axios.create({baseURL:'/v2'});\n",
            "",
            "import http from './http';\nexport function load(){return http.get('/orders');}\n",
        ),
        (
            "import axios from 'axios';\nconst instance = axios.create({baseURL:'/v2'});\nexport { instance as api };\n",
            "",
            "import {api} from './http';\nexport function load(){return api.get('/orders');}\n",
        ),
        (
            "import axios from 'axios';\nexport const api = axios.create({baseURL:'/v2'});\n",
            "export * from './http';\n",
            "import {api} from './index';\nexport function load(){return api.get('/orders');}\n",
        ),
        (
            "import axios from 'axios';\nexport const api = axios.create({baseURL:'/v2'});\n",
            "",
            "import {api} from './http';\nconst client = api;\nexport function load(){return client.get('/orders');}\n",
        ),
    ];
    for (http, index, client) in layouts {
        let tree = Tree::new("exports");
        tree.write("http.ts", http);
        if !index.is_empty() {
            tree.write("index.ts", index);
        }
        tree.write("client.ts", client);
        tree.write("app.py", ORDERS_DEFAULT_AND_V2);
        let decision = only_match(&tree.matched(), "client.ts");
        assert_eq!(decision.0, "unsupported", "{client}: {decision:?}");
        assert_eq!(
            decision.2, "ClientPrefixUnresolved",
            "{client}: {decision:?}"
        );
    }
}

/// A local alias of a local instance is refused too.
#[test]
fn a_local_alias_of_an_instance_is_refused() {
    let tree = Tree::new("local-alias");
    tree.write(
        "client.ts",
        "import axios from 'axios';\nconst api = axios.create({baseURL:'/v2'});\nconst svc = api;\nexport function load(){return svc.get('/orders');}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    refused(&only_match(&tree.matched(), "client.ts"), "GET /{*}/orders");
}

/// `axios.defaults` is shared by every module: a write to its base in one
/// unsettles the library's requests in another, and those of an instance
/// created without a `baseURL`. An instance with its own literal base is not
/// affected.
#[test]
fn a_write_to_the_librarys_default_base_unsettles_requests_that_take_it() {
    let tree = Tree::new("library");
    tree.write(
        "main.ts",
        "import axios from 'axios';\naxios.defaults.baseURL = '/v2';\naxios.defaults.withCredentials = true;\n",
    );
    tree.write(
        "direct.ts",
        "import axios from 'axios';\nexport function load(){return axios.get('/orders');}\n",
    );
    tree.write(
        "bare.ts",
        "import axios from 'axios';\nconst api = axios.create();\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write(
        "own.ts",
        "import axios from 'axios';\nconst api = axios.create({baseURL:'/v2'});\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    let report = tree.matched();
    for file in ["direct.ts", "bare.ts"] {
        refused(&only_match(&report, file), "GET /{*}/orders");
    }
    let own = only_match(&report, "own.ts");
    assert_eq!((own.0.as_str(), own.3.as_str()), ("exact", "list_v2"));

    // Without that write, the library's own request is read as written.
    let tree = Tree::new("library-unwritten");
    tree.write(
        "main.ts",
        "import axios from 'axios';\naxios.defaults.withCredentials = true;\n",
    );
    tree.write(
        "direct.ts",
        "import axios from 'axios';\nexport function load(){return axios.get('/orders');}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    let direct = only_match(&tree.matched(), "direct.ts");
    assert_eq!(
        (direct.0.as_str(), direct.3.as_str()),
        ("exact", "list_default")
    );
}

/// A `baseURL` in the library call's own config overrides the default base.
#[test]
fn a_library_call_with_its_own_base_config_is_refused() {
    let tree = Tree::new("library-config");
    tree.write(
        "direct.ts",
        "import axios from 'axios';\nexport function load(){return axios.get('/orders', {baseURL: '/v2'});}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    refused(&only_match(&tree.matched(), "direct.ts"), "GET /{*}/orders");
}

/// An imported object that is not an axios instance is read as before.
#[test]
fn an_imported_client_that_is_not_an_axios_instance_is_unchanged() {
    let tree = Tree::new("not-axios");
    tree.write(
        "api.ts",
        "export const api = { get: (url: string) => fetch(url) };\n",
    );
    tree.write(
        "client.ts",
        "import {api} from './api';\nexport function load(){return api.get('/orders');}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    let decision = only_match(&tree.matched(), "client.ts");
    assert_eq!(
        (
            decision.0.as_str(),
            decision.1.as_str(),
            decision.3.as_str()
        ),
        ("exact", "GET /orders", "list_default"),
        "{decision:?}"
    );
}

/// #218: a base read from the environment keeps the written path behind an
/// unknown prefix, and is refused for that prefix, in `match` and `--json`.
#[test]
fn an_unresolved_base_keeps_the_written_path_and_names_the_unknown_prefix() {
    let tree = Tree::new("env");
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/api/orders\")\ndef list_orders(): ...\n",
    );
    tree.write(
        "web/client.ts",
        "import axios from 'axios';\nconst api = axios.create({ baseURL: import.meta.env.VITE_API_URL });\nexport async function a() { return api.get('/api/orders'); }\n",
    );
    refused(
        &only_match(&tree.matched(), "web/client.ts"),
        "GET /{*}/api/orders",
    );
    let text = tree.run("match", false);
    assert!(
        text.contains("web/client.ts:3  GET /{*}/api/orders"),
        "{text}"
    );
    assert!(
        text.contains("UNSUPPORTED — ClientPrefixUnresolved"),
        "{text}"
    );
    assert!(
        text.contains("url `/api/orders` is sent on an axios `baseURL` Cartograph did not resolve"),
        "{text}"
    );
    assert!(!text.contains("GET /\n"), "{text}");
    let normalized = tree.run("normalize", false);
    assert!(
        normalized.contains("canonical GET /{*}/api/orders"),
        "{normalized}"
    );
    assert!(normalized.contains("AxiosBaseUnresolved"), "{normalized}");

    // #218's `literal/` fixture: a literal base composes and matches Exact.
    let tree = Tree::new("literal");
    tree.write(
        "app.py",
        "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/api/orders\")\ndef list_orders(): ...\n",
    );
    tree.write(
        "web/client.ts",
        "import axios from 'axios';\nconst api = axios.create({ baseURL: '/api' });\nexport async function a() { return api.get('/orders'); }\n",
    );
    let decision = only_match(&tree.matched(), "web/client.ts");
    assert_eq!(
        (
            decision.0.as_str(),
            decision.1.as_str(),
            decision.3.as_str()
        ),
        ("exact", "GET /api/orders", "list_orders"),
        "{decision:?}"
    );
}

/// What the written URL itself says still decides first: an expression stays
/// not canonical, and an absolute URL names its own host.
#[test]
fn on_an_unresolved_base_a_non_canonical_or_absolute_url_keeps_its_own_reason() {
    let tree = Tree::new("own-reason");
    tree.write(
        "web/client.ts",
        "import axios from 'axios';\nconst api = axios.create({ baseURL: base });\nexport async function a(u: string) { return api.get(u); }\nexport async function b() { return api.get('https://other.example/orders'); }\nexport async function c(id: string) { return api.get(`/orders/${id}`); }\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    let report = tree.matched();
    let reasons: Vec<(String, String)> = report["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|m| {
            (
                m["client_route"].as_str().unwrap_or_default().to_owned(),
                m["unsupported_reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(
        reasons,
        [
            ("GET /".to_owned(), "ClientPathNotCanonical".to_owned()),
            (
                "GET https://other.example/orders".to_owned(),
                "ClientTargetsAbsoluteHost".to_owned()
            ),
            (
                "GET /{*}/orders/{*}".to_owned(),
                "ClientPrefixUnresolved".to_owned()
            ),
        ]
    );
}

/// A shorthand option names its key: only `{ baseURL }` overrides the base,
/// so `{ params }` leaves the library's request, and an instance's composed
/// base, as they were.
#[test]
fn a_shorthand_option_other_than_base_url_keeps_the_base() {
    let tree = Tree::new("shorthand");
    tree.write(
        "direct.ts",
        "import axios from 'axios';\nexport function load(params: object){return axios.get('/orders', { params });}\n",
    );
    tree.write(
        "own.ts",
        "import axios from 'axios';\nconst api = axios.create({baseURL:'/v2'});\nexport function load(params: object){return api.get('/orders', { params });}\n",
    );
    tree.write(
        "base.ts",
        "import axios from 'axios';\nexport function load(baseURL: string){return axios.get('/orders', { baseURL });}\n",
    );
    tree.write("app.py", ORDERS_DEFAULT_AND_V2);
    let report = tree.matched();
    let direct = only_match(&report, "direct.ts");
    assert_eq!(
        (direct.0.as_str(), direct.3.as_str()),
        ("exact", "list_default")
    );
    let own = only_match(&report, "own.ts");
    assert_eq!((own.0.as_str(), own.3.as_str()), ("exact", "list_v2"));
    refused(&only_match(&report, "base.ts"), "GET /{*}/orders");
}
