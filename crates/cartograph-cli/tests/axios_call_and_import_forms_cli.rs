//! Every way a request reaches an axios instance keeps the instance's base,
//! through the real binary: the instance called as a function (#246), and the
//! instance imported through a `tsconfig.json` path or a workspace package
//! (#249).
//!
//! In every tree the bare path and the path under the base are both routes, so
//! a lost base shows as an edge to the wrong one.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

const ROUTES: &str = "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/orders')\ndef bare(): return []\n@app.get('/v2/orders')\ndef based(): return []\n";
const INSTANCE: &str =
    "import axios from 'axios';\nexport const api = axios.create({ baseURL: '/v2' });\n";
const USE: &str = "export const load = () => api.get('/orders');\n";

impl Tree {
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "cartograph-axios-forms-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self { root };
        tree.write("server/main.py", ROUTES);
        for (path, contents) in files {
            tree.write(path, contents);
        }
        tree
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    /// The decisions about the requests in `file`.
    fn requests(&self, file: &str) -> Vec<Value> {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .arg("match")
            .arg(&self.root)
            .arg("--json")
            .output()
            .expect("the binary runs");
        let report: Value = serde_json::from_slice(&output.stdout).expect("match emits JSON");
        report["matches"]
            .as_array()
            .expect("matches")
            .iter()
            .filter(|m| m["client_file"] == file)
            .cloned()
            .collect()
    }

    /// What `trace <symbol>` prints.
    fn trace(&self, symbol: &str) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(["trace", symbol, "--path"])
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// The decision about the last request in `file`, in short: `bare` or
    /// `based` for an edge to that handler, else the reason it was refused.
    fn decision(&self, file: &str) -> String {
        let requests = self.requests(file);
        let decision = requests.last().expect("a request is observed");
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        match text(&decision["status"]).as_str() {
            "exact" => text(&decision["candidates"][0]["handler"]),
            "unsupported" => text(&decision["unsupported_reason"]),
            other => other.to_owned(),
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const REFUSED: &str = "ClientPrefixUnresolved";

/// Checks the request in `client.ts` for each `(client.ts, expected)`.
fn clients(files: &[(&str, &str)], cases: &[(&str, &str)]) {
    for (client, expected) in cases {
        let tree = Tree::new(files);
        tree.write("client.ts", client);
        assert_eq!(tree.decision("client.ts"), *expected, "{client}");
    }
}

/// A project's files, the specifier its client imports `api` from, and what
/// becomes of the request.
type ImportCase<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str);

/// Checks the request in `web/src/client.ts`, `import { api } from <specifier>`,
/// for each `(files, specifier, expected)`.
fn imports(cases: &[ImportCase<'_>]) {
    for (files, specifier, expected) in cases {
        let tree = Tree::new(files);
        tree.write(
            "web/src/client.ts",
            &format!("import {{ api }} from '{specifier}';\n{USE}"),
        );
        assert_eq!(
            tree.decision("web/src/client.ts"),
            *expected,
            "{specifier}: {files:#?}"
        );
    }
}

// ── #246: the instance called as a function ──────────────────────────────

/// #246 as reported: the default export of `utils/request.ts`, called.
#[test]
fn an_imported_instance_called_as_a_function_is_sent_on_its_base() {
    let request = "import axios from 'axios';\nconst service = axios.create({ baseURL: '/v2' });\nexport default service;\nexport { service as renamed };\nexport const named = axios.create({ baseURL: '/v2' });\n";
    let call = "({ url: '/orders', method: 'get' });\n";
    clients(
        &[
            ("utils/request.ts", request),
            (
                "utils/index.ts",
                "export { default } from './request';\nexport * from './request';\n",
            ),
        ],
        &[
            (
                &format!(
                    "import request from './utils/request';\nexport const f = () => request{call}"
                ),
                "based",
            ),
            (
                &format!(
                    "import {{ named }} from './utils/request';\nexport const f = () => named{call}"
                ),
                "based",
            ),
            (
                &format!(
                    "import {{ named as http }} from './utils/request';\nexport const f = () => http{call}"
                ),
                "based",
            ),
            (
                &format!(
                    "import {{ renamed }} from './utils/request';\nexport const f = () => renamed{call}"
                ),
                "based",
            ),
            (
                &format!("import request from './utils';\nexport const f = () => request{call}"),
                "based",
            ),
            (
                &format!("import {{ named }} from './utils';\nexport const f = () => named{call}"),
                "based",
            ),
            (
                &format!(
                    "import * as http from './utils/request';\nexport const f = () => http.named{call}"
                ),
                "based",
            ),
            (
                &format!(
                    "import request from './utils/request';\nexport const f = () => request<string[]>{call}"
                ),
                "based",
            ),
            (
                "import request from './utils/request';\nexport const f = () => request.request({ url: '/orders', method: 'get' });\n",
                "based",
            ),
            // The call's own config may replace the base.
            (
                "import request from './utils/request';\nexport const f = () => request({ url: '/orders', method: 'get', baseURL: '' });\n",
                REFUSED,
            ),
            (
                "import request from './utils/request';\nexport const f = (o: object) => request({ url: '/orders', method: 'get', ...o });\n",
                REFUSED,
            ),
        ],
    );
}

/// The same instance in the file that makes the request, whatever its base.
#[test]
fn a_local_instance_called_as_a_function_is_sent_on_its_base() {
    let with = |config: &str, call: &str| {
        format!(
            "import axios from 'axios';\nconst service = axios.create({config});\nexport const f = () => {call};\n"
        )
    };
    let config_call = "service({ url: '/orders', method: 'get' })";
    let url_call = "service('/orders', { method: 'get' })";
    clients(
        &[],
        &[
            (&with("{ baseURL: '/v2' }", config_call), "based"),
            (&with("{ baseURL: '/v2' }", url_call), "based"),
            (&with("", config_call), "bare"),
            (&with("{ timeout: 5 }", url_call), "bare"),
            (
                &with("{ baseURL: process.env.API_BASE }", config_call),
                REFUSED,
            ),
            (
                &with("{ baseURL: process.env.API_BASE }", url_call),
                REFUSED,
            ),
            (
                &with("{ baseURL: 'https://api.example.com' }", config_call),
                REFUSED,
            ),
            // Written after creation, copied, and called through a type assertion.
            (
                &with(
                    "{ baseURL: '/v2' });\nservice.defaults.baseURL = '/v3'; void (0",
                    config_call,
                ),
                REFUSED,
            ),
            (
                &with(
                    "{ baseURL: '/v2' });\nconst copy = service; void (0",
                    "copy({ url: '/orders', method: 'get' })",
                ),
                REFUSED,
            ),
            (
                &with(
                    "{ baseURL: '/v2' }",
                    "(service as any)({ url: '/orders', method: 'get' })",
                ),
                REFUSED,
            ),
            (
                &with(
                    "{ baseURL: '/v2' }",
                    "(service)({ url: '/orders', method: 'get' })",
                ),
                REFUSED,
            ),
            // The library itself, called, has no base to lose.
            (
                "import axios from 'axios';\nexport const f = () => axios({ url: '/orders', method: 'get' });\n",
                "bare",
            ),
        ],
    );
}

/// `axios.create(…) as Client` is the instance it creates.
#[test]
fn an_instance_created_under_a_type_assertion_is_an_instance() {
    for call in [
        "api.get('/orders')",
        "api({ url: '/orders', method: 'get' })",
    ] {
        clients(
            &[],
            &[(
                &format!(
                    "import axios from 'axios';\nconst api = axios.create({{ baseURL: '/v2' }}) as any;\nexport const f = () => {call};\n"
                ),
                "based",
            )],
        );
    }
}

/// An instance held below module scope: a local, a class member, or the
/// creation expression itself. It is never composed, and refused unless it was
/// created without a base and nothing visibly changes that.
#[test]
fn an_instance_below_module_scope_is_refused_unless_it_has_no_base() {
    let shapes = [
        "export const f = () => { const api = axios.create(CONFIG); return api.get('/orders'); };\n",
        "export const f = () => { const api = axios.create(CONFIG); return api({ url: '/orders', method: 'get' }); };\n",
        "export class C { http = axios.create(CONFIG); f() { return this.http.get('/orders'); } }\n",
        "export class C { http = axios.create(CONFIG); f() { return this.http({ url: '/orders', method: 'get' }); } }\n",
        "export class C { private http; constructor() { this.http = axios.create(CONFIG); } f() { return this.http.get('/orders'); } }\n",
        "export const f = () => axios.create(CONFIG)({ url: '/orders', method: 'get' });\n",
    ];
    for shape in shapes {
        let client = |config: &str| {
            format!(
                "import axios from 'axios';\n{}",
                shape.replace("CONFIG", config)
            )
        };
        clients(
            &[],
            &[
                (&client("{ baseURL: '/v2' }"), REFUSED),
                (&client("{ baseURL: process.env.API_BASE }"), REFUSED),
                (&client("{ timeout: 5 }"), "bare"),
            ],
        );
        // It takes the library's base, which another module sets.
        clients(
            &[(
                "main.ts",
                "import axios from 'axios';\naxios.defaults.baseURL = '/v2';\n",
            )],
            &[(&client(""), REFUSED)],
        );
    }
    for change in [
        "api.defaults.baseURL = '/v2';",
        "api.interceptors.request.use(rewrite);",
        "setup(api);",
    ] {
        clients(
            &[],
            &[(
                &format!(
                    "import axios from 'axios';\nexport const f = () => {{ const api = axios.create(); {change} return api.get('/orders'); }};\n"
                ),
                REFUSED,
            )],
        );
    }
    clients(
        &[],
        &[(
            "import axios from 'axios';\nexport class C { http = axios.create(); constructor() { setup(this.http); } f() { return this.http.get('/orders'); } }\n",
            REFUSED,
        )],
    );
}

/// A function that calls the instance, or a factory that makes one, sends on
/// a base this reading cannot give the request, so it is refused; one that
/// reaches no base keeps its match.
#[test]
fn a_wrapper_or_factory_that_reaches_a_base_is_refused() {
    let call = "({ url: '/orders', method: 'get' });\n";
    let with = |config: &str| {
        format!(
            "import axios from 'axios';\nconst service = axios.create({config});\nexport function request(config: any) {{ return service(config); }}\nexport const arrow = (config: any) => service(config);\nexport default {{ get: (config: any) => request({{ ...config, method: 'GET' }}) }};\n"
        )
    };
    let elsewhere = "import { request } from './request';\nexport const send = (config: any) => request(config);\n";
    for (config, expected) in [
        ("{ baseURL: '/v2' }", REFUSED),
        ("{ baseURL: process.env.API_BASE }", REFUSED),
        ("{ timeout: 5 }", "bare"),
    ] {
        let request = with(config);
        clients(
            &[("request.ts", &request), ("send.ts", elsewhere)],
            &[
                (
                    &format!(
                        "import {{ request }} from './request';\nexport const f = () => request{call}"
                    ),
                    expected,
                ),
                (
                    &format!(
                        "import {{ arrow }} from './request';\nexport const f = () => arrow{call}"
                    ),
                    expected,
                ),
                (
                    &format!(
                        "import * as http from './request';\nexport const f = () => http.request{call}"
                    ),
                    expected,
                ),
                (
                    &format!("import {{ send }} from './send';\nexport const f = () => send{call}"),
                    expected,
                ),
                (
                    &format!("{request}export const f = () => request{call}"),
                    expected,
                ),
            ],
        );
        // As a method of an object the module exports, it was refused before
        // whatever the base: the object may be an instance.
        clients(
            &[("request.ts", &request)],
            &[(
                "import http from './request';\nexport const f = () => http.get({ url: '/orders' });\n",
                REFUSED,
            )],
        );
    }

    let factory = "import axios from 'axios';\nexport function createApi(baseURL: string) { return axios.create({ baseURL }); }\n";
    let api = "import { createApi } from './factory';\nexport const api = createApi('/v2');\n";
    clients(
        &[("factory.ts", factory), ("api.ts", api)],
        &[
            (&format!("import {{ api }} from './api';\n{USE}"), REFUSED),
            (
                &format!("import {{ api }} from './api';\nexport const f = () => api{call}"),
                REFUSED,
            ),
            (&format!("{api}{USE}"), REFUSED),
            (
                &format!(
                    "import {{ createApi }} from './missing';\nconst api = createApi('/v2');\n{USE}"
                ),
                REFUSED,
            ),
            (
                &format!(
                    "import {{ createApi }} from 'some-sdk';\nconst api = createApi('/v2');\n{USE}"
                ),
                "bare",
            ),
            // The same factory, called where the request is made.
            (
                "import { createApi } from './factory';\nexport const f = () => { const api = createApi('/v2'); return api.get('/orders'); };\n",
                REFUSED,
            ),
            (
                "import { createApi } from './factory';\nexport const f = () => { const api = createApi('/v2'); return api({ url: '/orders', method: 'get' }); };\n",
                REFUSED,
            ),
            (
                &format!("{factory}const api = createApi('/v2');\n{USE}"),
                REFUSED,
            ),
        ],
    );
}

/// A class that holds the instance is one more value whose code reaches it.
#[test]
fn an_object_of_a_class_that_reaches_a_base_is_refused() {
    let http = "import axios from 'axios';\nconst service = axios.create({ baseURL: '/v2' });\nexport class Http { get(url: string) { return service.get(url); } }\n";
    clients(
        &[
            ("http.ts", http),
            (
                "client-instance.ts",
                "import { Http } from './http';\nexport const api = new Http();\n",
            ),
        ],
        &[(
            &format!("import {{ api }} from './client-instance';\n{USE}"),
            REFUSED,
        )],
    );
}

/// What is not a call on an instance is read as before: a generated client's
/// `request(CONFIG, { url })` passes something else first, and a function that
/// has nothing to do with axios is only a function.
#[test]
fn a_call_that_reaches_no_instance_is_unchanged() {
    let core = "import axios from 'axios';\nconst service = axios.create({ baseURL: '/v2' });\nexport const OpenAPI = { BASE: '' };\nexport const request = (config: any, options: any) => service(options);\n";
    clients(
        &[
            ("core.ts", core),
            (
                "plain.ts",
                "export const request = (config: any) => fetch(config.url);\n",
            ),
        ],
        &[
            (
                "import { OpenAPI, request as __request } from './core';\nexport const f = () => __request(OpenAPI, { method: 'GET', url: '/orders' });\n",
                "bare",
            ),
            (
                "import { request } from './plain';\nexport const f = () => request({ url: '/orders', method: 'get' });\n",
                "bare",
            ),
            (
                "import { request } from 'some-sdk';\nexport const f = () => request({ url: '/orders', method: 'get' });\n",
                "bare",
            ),
            (
                "import { request } from './missing';\nexport const f = () => request({ url: '/orders', method: 'get' });\n",
                REFUSED,
            ),
        ],
    );
}

// ── #249: what an import that is not relative names ──────────────────────

/// #249 A as reported: a `paths` alias to an instance on another host.
#[test]
fn an_instance_on_another_host_behind_a_paths_alias_has_no_local_edge() {
    let tree = Tree::new(&[
        (
            "web/tsconfig.json",
            r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@services/*": ["src/services/*"] } } }"#,
        ),
        (
            "web/src/services/github.ts",
            "import axios from 'axios';\nexport const client = axios.create({ baseURL: 'https://api.github.com' });\n",
        ),
        (
            "web/src/components/Profile.tsx",
            "import { client } from '@services/github';\nexport const load = () => client.get('/orders');\n",
        ),
    ]);
    assert_eq!(tree.decision("web/src/components/Profile.tsx"), REFUSED);
}

/// Each way a `tsconfig.json` or `jsconfig.json` can state the alias.
#[test]
fn a_paths_alias_is_followed_to_the_instance() {
    const API: (&str, &str) = ("web/src/services/api.ts", INSTANCE);
    let paths = r#"{ "compilerOptions": { "paths": { "@services/*": ["./src/services/*"] } } }"#;
    imports(&[
        (
            &[API, ("web/tsconfig.json", paths)],
            "@services/api",
            "based",
        ),
        (
            &[API, ("web/jsconfig.json", paths)],
            "@services/api",
            "based",
        ),
        // Relative to `baseUrl`, and `baseUrl` alone.
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "baseUrl": "./src", "paths": { "@services/*": ["services/*"] } } }"#,
                ),
            ],
            "@services/api",
            "based",
        ),
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "baseUrl": "src" } }"#,
                ),
            ],
            "services/api",
            "based",
        ),
        // With comments and trailing commas, as `tsc --init` writes it.
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    "{\n  // aliases\n  \"compilerOptions\": { /* on */ \"paths\": { \"@services/*\": [\"./src/services/*\",], }, },\n}\n",
                ),
            ],
            "@services/api",
            "based",
        ),
        // An exact name, the longest pattern, and a second target.
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "api": ["./src/services/api.ts"] } } }"#,
                ),
            ],
            "api",
            "based",
        ),
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "@s/*": ["./src/*"], "@s/x/*": ["./src/services/*"] } } }"#,
                ),
            ],
            "@s/x/api",
            "based",
        ),
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["./generated/*", "./src/services/*"] } } }"#,
                ),
            ],
            "@services/api",
            "based",
        ),
        // The conventional `@/`, once configured.
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "@/*": ["./src/*"] } } }"#,
                ),
            ],
            "@/services/api",
            "based",
        ),
        // Inherited: relative to the file that declares it, or to the one
        // that inherits it.
        (
            &[
                API,
                (
                    "tsconfig.base.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["./web/src/services/*"] } } }"#,
                ),
                ("web/tsconfig.json", r#"{ "extends": "../tsconfig.base" }"#),
            ],
            "@services/api",
            "based",
        ),
        (
            &[
                API,
                (
                    "tsconfig.base.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["${configDir}/src/services/*"] } } }"#,
                ),
                (
                    "web/tsconfig.json",
                    r#"{ "extends": ["../tsconfig.base.json"] }"#,
                ),
            ],
            "@services/api",
            "based",
        ),
        // Declared by a project the root one references, as Vite's template
        // does.
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "files": [], "references": [{ "path": "./tsconfig.app.json" }] }"#,
                ),
                ("web/tsconfig.app.json", paths),
            ],
            "@services/api",
            "based",
        ),
    ]);
}

/// The rest of what the documentation lists: a Vite alias, tried first, two
/// configurations extended at once, and a dependency linked by path.
#[test]
fn the_other_documented_mappings_are_followed() {
    const API: (&str, &str) = ("web/src/services/api.ts", INSTANCE);
    let package = r#"{ "name": "@acme/api", "main": "src/index.ts" }"#;
    imports(&[
        (
            &[
                API,
                (
                    "web/vite.config.ts",
                    "export default { resolve: { alias: { '@services': '/src/services' } } };\n",
                ),
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["./elsewhere/*"] } } }"#,
                ),
            ],
            "@services/api",
            "based",
        ),
        (
            &[
                API,
                (
                    "web/a/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["../src/services/*"] } } }"#,
                ),
                (
                    "web/b/tsconfig.json",
                    r#"{ "compilerOptions": { "strict": true } }"#,
                ),
                (
                    "web/tsconfig.json",
                    r#"{ "extends": ["./a/tsconfig.json", "./b/tsconfig.json"] }"#,
                ),
            ],
            "@services/api",
            "based",
        ),
        (
            &[
                ("api/src/index.ts", INSTANCE),
                ("api/package.json", package),
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "link:../api" } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        (
            &[
                ("api/src/index.ts", INSTANCE),
                ("api/package.json", package),
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "portal:../api" } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
    ]);
}

/// An alias that leads to no analysed source is not a package.
#[test]
fn a_paths_alias_that_cannot_be_followed_is_refused() {
    const API: (&str, &str) = ("web/src/services/api.ts", INSTANCE);
    let paths = r#"{ "compilerOptions": { "paths": { "@services/*": ["./src/services/*"] } } }"#;
    imports(&[
        (&[("web/tsconfig.json", paths)], "@services/api", REFUSED),
        (
            &[
                ("web/tsconfig.json", paths),
                ("web/src/services/api.js", "export const api = null;\n"),
            ],
            "@services/api",
            REFUSED,
        ),
        (
            &[
                ("web/tsconfig.json", paths),
                (
                    "web/src/services/api.d.ts",
                    "export declare const api: any;\n",
                ),
            ],
            "@services/api",
            REFUSED,
        ),
        // JavaScript is found first, so the later target is not what runs.
        (
            &[
                API,
                ("web/js/api.js", "export const api = null;\n"),
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["./js/*", "./src/services/*"] } } }"#,
                ),
            ],
            "@services/api",
            REFUSED,
        ),
        // Two projects of one directory that disagree.
        (
            &[
                API,
                (
                    "web/mocks/api.ts",
                    "export const api = { get: (url: string) => fetch(url) };\n",
                ),
                (
                    "web/tsconfig.json",
                    r#"{ "references": [{ "path": "./tsconfig.app.json" }, { "path": "./tsconfig.test.json" }] }"#,
                ),
                ("web/tsconfig.app.json", paths),
                (
                    "web/tsconfig.test.json",
                    r#"{ "compilerOptions": { "paths": { "@services/*": ["./mocks/*"] } } }"#,
                ),
            ],
            "@services/api",
            REFUSED,
        ),
        // The configuration, or the file it extends, cannot be read.
        (
            &[API, ("web/tsconfig.json", "{ \"compilerOptions\": ")],
            "@services/api",
            REFUSED,
        ),
        (
            &[
                API,
                (
                    "web/tsconfig.json",
                    r#"{ "extends": "./.nuxt/tsconfig.json" }"#,
                ),
            ],
            "@services/api",
            REFUSED,
        ),
        // No configuration covers it, and no manifest declares it.
        (
            &[
                API,
                (
                    "web/package.json",
                    r#"{ "name": "web", "dependencies": { "axios": "1" } }"#,
                ),
            ],
            "@services/api",
            REFUSED,
        ),
        (&[API], "$lib/services/api", REFUSED),
    ]);
}

/// An alias to something that is not an instance keeps its match.
#[test]
fn an_alias_to_a_value_that_is_not_an_instance_is_unchanged() {
    imports(&[(
        &[
            (
                "web/tsconfig.json",
                r#"{ "compilerOptions": { "paths": { "@services/*": ["./src/services/*"] } } }"#,
            ),
            (
                "web/src/services/api.ts",
                "export const api = { get: (url: string) => fetch(url) };\n",
            ),
        ],
        "@services/api",
        "bare",
    )]);
}

/// A write through an aliased import reaches the instance it names.
#[test]
fn a_write_through_an_aliased_import_unsettles_the_instance() {
    let tree = Tree::new(&[
        (
            "web/tsconfig.json",
            r#"{ "compilerOptions": { "paths": { "@services/*": ["./src/services/*"] } } }"#,
        ),
        ("web/src/services/api.ts", INSTANCE),
        (
            "web/src/boot.ts",
            "import { api } from '@services/api';\napi.defaults.baseURL = '/v3';\n",
        ),
        (
            "web/src/client.ts",
            "import { api } from './services/api';\nexport const load = () => api.get('/orders');\n",
        ),
    ]);
    assert_eq!(tree.decision("web/src/client.ts"), REFUSED);
}

/// #249 B as reported, and the other ways a workspace is declared and a
/// package names its source.
#[test]
fn an_instance_in_a_workspace_package_is_followed() {
    const SRC: (&str, &str) = ("packages/api/src/index.ts", INSTANCE);
    const NPM: (&str, &str) = (
        "package.json",
        r#"{ "private": true, "workspaces": ["packages/*", "web"] }"#,
    );
    const MAIN: (&str, &str) = (
        "packages/api/package.json",
        r#"{ "name": "@acme/api", "version": "1.2.0", "main": "src/index.ts" }"#,
    );
    imports(&[
        (&[SRC, NPM, MAIN], "@acme/api", "based"),
        (
            &[
                SRC,
                MAIN,
                (
                    "package.json",
                    r#"{ "workspaces": { "packages": ["packages/**"] } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        (
            &[
                SRC,
                MAIN,
                ("package.json", "{}"),
                ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "workspace:*" } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        (
            &[
                SRC,
                NPM,
                MAIN,
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "^1.0.0" } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        // Linked by path, without a workspace.
        (
            &[
                SRC,
                MAIN,
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "file:../packages/api" } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        // Entry points: `exports`, by condition and by subpath, `types`, a
        // package name without a scope, and no field at all.
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "exports": "./src/index.ts" }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "exports": { ".": { "types": "./src/index.ts", "import": "./dist/index.mjs" } } }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "exports": { "./http": "./src/index.ts" } }"#,
                ),
            ],
            "@acme/api/http",
            "based",
        ),
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "exports": { "./*": "./src/*.ts" } }"#,
                ),
            ],
            "@acme/api/index",
            "based",
        ),
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "main": "dist/index.js", "types": "src/index.ts" }"#,
                ),
            ],
            "@acme/api",
            "based",
        ),
        (&[SRC, NPM, MAIN], "@acme/api/src/index", "based"),
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "acme-api", "main": "./src/index.ts" }"#,
                ),
            ],
            "acme-api",
            "based",
        ),
        (
            &[
                NPM,
                ("packages/api/index.ts", INSTANCE),
                ("packages/api/package.json", r#"{ "name": "@acme/api" }"#),
            ],
            "@acme/api",
            "based",
        ),
    ]);
}

/// A package of the repository whose source is not what the import certainly
/// runs is refused while it may hold an instance.
#[test]
fn a_repository_package_that_cannot_be_followed_is_refused() {
    const SRC: (&str, &str) = ("packages/api/src/index.ts", INSTANCE);
    const NPM: (&str, &str) = (
        "package.json",
        r#"{ "private": true, "workspaces": ["packages/*", "web"] }"#,
    );
    const MAIN: (&str, &str) = (
        "packages/api/package.json",
        r#"{ "name": "@acme/api", "version": "1.2.0", "main": "src/index.ts" }"#,
    );
    let built = r#"{ "name": "@acme/api", "main": "dist/index.js" }"#;
    imports(&[
        // A subpath it does not export.
        (
            &[
                SRC,
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "exports": { ".": "./src/index.ts" } }"#,
                ),
            ],
            "@acme/api/http",
            REFUSED,
        ),
        // Conditions that name two sources.
        (
            &[
                SRC,
                ("packages/api/src/node.ts", INSTANCE),
                NPM,
                (
                    "packages/api/package.json",
                    r#"{ "name": "@acme/api", "exports": { "node": "./src/node.ts", "default": "./src/index.ts" } }"#,
                ),
            ],
            "@acme/api",
            REFUSED,
        ),
        // A published version.
        (
            &[
                SRC,
                NPM,
                MAIN,
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "^0.9.0" } }"#,
                ),
            ],
            "@acme/api",
            REFUSED,
        ),
        // Two packages of one name, and a workspace dependency on none.
        (
            &[
                SRC,
                NPM,
                MAIN,
                (
                    "packages/copy/package.json",
                    r#"{ "name": "@acme/api", "main": "index.ts" }"#,
                ),
            ],
            "@acme/api",
            REFUSED,
        ),
        (
            &[
                NPM,
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@acme/api": "workspace:*" } }"#,
                ),
            ],
            "@acme/api",
            REFUSED,
        ),
        // Its source is JavaScript, which is not analysed.
        (
            &[
                NPM,
                ("packages/api/index.js", "export const api = null;\n"),
                ("packages/api/package.json", r#"{ "name": "@acme/api" }"#),
            ],
            "@acme/api",
            REFUSED,
        ),
    ]);
    // With only a build to follow, a package none of whose files imports
    // axios holds no instance.
    imports(&[(
        &[
            NPM,
            ("packages/api/package.json", built),
            (
                "packages/api/src/index.ts",
                "export const api = { get: (url: string) => fetch(url) };\n",
            ),
        ],
        "@acme/api",
        "bare",
    )]);
}

/// A package from outside the repository is read as before: declared by a
/// manifest above the file, provided by Node.js, or spelled like one where no
/// manifest says what the project depends on.
#[test]
fn a_third_party_package_is_unchanged() {
    let declares = r#"{ "dependencies": { "some-sdk": "^1.0.0", "@vendor/sdk": "2" } }"#;
    imports(&[
        (&[("web/package.json", declares)], "some-sdk", "bare"),
        (
            &[("web/package.json", declares)],
            "@vendor/sdk/client",
            "bare",
        ),
        (
            &[("package.json", declares), ("web/package.json", "{}")],
            "some-sdk",
            "bare",
        ),
        (
            &[(
                "package.json",
                r#"{ "devDependencies": { "some-sdk": "1" } }"#,
            )],
            "some-sdk",
            "bare",
        ),
        // A catch-all pattern, or types for the package, do not make it the
        // project's own.
        (
            &[
                ("web/package.json", declares),
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "*": ["./types/*"], "some-sdk": ["./types/some-sdk.d.ts"] } } }"#,
                ),
            ],
            "some-sdk",
            "bare",
        ),
        (
            &[
                ("web/package.json", declares),
                (
                    "web/tsconfig.json",
                    r#"{ "extends": "@tsconfig/node20/tsconfig.json" }"#,
                ),
            ],
            "some-sdk",
            "bare",
        ),
        (&[("web/package.json", "{}")], "node:http", "bare"),
        (&[], "some-sdk", "bare"),
    ]);
    // Axios itself is the library whether or not a manifest declares it.
    let tree = Tree::new(&[
        ("web/package.json", "{}"),
        (
            "web/src/client.ts",
            "import axios from 'axios';\nexport const load = () => axios.get('/orders');\n",
        ),
    ]);
    assert_eq!(tree.decision("web/src/client.ts"), "bare");
}

/// A documented limit: whether an imported name is an instance is not known
/// where the call is read, so its call with a URL first is not observed. It
/// claims nothing.
#[test]
fn an_imported_instance_called_with_a_url_first_is_not_observed() {
    let tree = Tree::new(&[
        ("request.ts", INSTANCE),
        (
            "client.ts",
            "import { api } from './request';\nexport const f = () => api('/orders', { method: 'get' });\n",
        ),
    ]);
    assert!(tree.requests("client.ts").is_empty());
}

/// The mechanisms this does not read leave the import unknown, never a
/// package: a `package.json` `imports` entry, and an alias only a build tool's
/// JavaScript configuration knows.
#[test]
fn an_alias_stated_where_it_is_not_read_is_refused() {
    let manifest = r##"{ "imports": { "#services/*": "./src/services/*.ts" }, "dependencies": { "axios": "1" } }"##;
    imports(&[
        (
            &[
                ("web/package.json", manifest),
                ("web/src/services/api.ts", INSTANCE),
            ],
            "#services/api",
            REFUSED,
        ),
        (
            &[
                ("web/package.json", manifest),
                ("web/src/services/api.ts", INSTANCE),
                (
                    "web/webpack.config.js",
                    "module.exports = { resolve: { alias: { services: '/web/src/services' } } };\n",
                ),
            ],
            "services/api",
            REFUSED,
        ),
    ]);
}

// ── What the second review found ─────────────────────────────────────────

/// TypeScript reads the nearest configuration and what it extends, never one
/// further up. A farther mapping is not composed; it is a reason to doubt a
/// name nothing declares.
#[test]
fn only_the_nearest_configuration_maps_an_import() {
    const API: (&str, &str) = ("web/src/services/api.ts", INSTANCE);
    let farther =
        r#"{ "compilerOptions": { "paths": { "some-sdk": ["./web/src/services/api.ts"] } } }"#;
    let nearest = ("web/tsconfig.json", r#"{ "compilerOptions": {} }"#);
    let declared = (
        "web/package.json",
        r#"{ "dependencies": { "some-sdk": "1" } }"#,
    );
    imports(&[
        (
            &[API, ("tsconfig.json", farther), nearest, declared],
            "some-sdk",
            "bare",
        ),
        (
            &[API, ("tsconfig.json", farther), nearest],
            "some-sdk",
            REFUSED,
        ),
        (
            &[
                API,
                ("tsconfig.json", farther),
                ("web/tsconfig.json", r#"{ "extends": "../tsconfig.json" }"#),
                declared,
            ],
            "some-sdk",
            "based",
        ),
        // The nearest one is the governing one wherever it is.
        (
            &[API, ("tsconfig.json", farther), declared],
            "some-sdk",
            "based",
        ),
    ]);
}

/// An undeclared package is still a package. Only evidence that the name may
/// be the project's own refuses it.
#[test]
fn an_undeclared_package_is_refused_only_on_evidence() {
    const UNDECLARED: (&str, &str) = ("web/package.json", r#"{ "name": "web" }"#);
    const DIR: (&str, &str) = ("web/src/services/other.ts", "export const other = 1;\n");
    imports(&[
        (&[UNDECLARED], "some-sdk", "bare"),
        (&[UNDECLARED], "@vendor/sdk", "bare"),
        (&[("web/package.json", "{ broken")], "some-sdk", "bare"),
        (
            &[("package.json", r#"{ "name": "a" }"#)],
            "some-sdk",
            "bare",
        ),
        // A configuration that cannot be read says nothing about the name.
        (
            &[
                UNDECLARED,
                (
                    "web/tsconfig.json",
                    r#"{ "extends": "./.nuxt/tsconfig.json" }"#,
                ),
            ],
            "some-sdk",
            "bare",
        ),
        (
            &[UNDECLARED, ("web/tsconfig.json", "{ broken")],
            "some-sdk",
            "bare",
        ),
        // An alias or a workspace package of that name.
        (
            &[
                UNDECLARED,
                (
                    "web/tsconfig.json",
                    r#"{ "compilerOptions": { "paths": { "some-sdk": ["./gen/sdk"] } } }"#,
                ),
            ],
            "some-sdk",
            REFUSED,
        ),
        (
            &[
                ("package.json", r#"{ "workspaces": ["packages/*", "web"] }"#),
                (
                    "packages/sdk/package.json",
                    r#"{ "name": "some-sdk", "main": "dist/index.js" }"#,
                ),
                ("packages/sdk/src/index.ts", INSTANCE),
            ],
            "some-sdk",
            "based",
        ),
        // A name npm does not accept.
        (&[UNDECLARED], "@/services/api", REFUSED),
        (&[UNDECLARED], "~/services/api", REFUSED),
        (&[], "@/services/api", REFUSED),
        // Its first segment is a directory of the project, or a package.
        (&[UNDECLARED, DIR], "src/lib/api", REFUSED),
        (&[UNDECLARED, DIR], "services/api", REFUSED),
        (&[UNDECLARED, DIR], "@services/api", REFUSED),
        (&[DIR], "@services/api", REFUSED),
        (
            &[
                UNDECLARED,
                ("packages/x/package.json", r#"{ "name": "acme" }"#),
            ],
            "@acme/api",
            REFUSED,
        ),
        // Declared, so it is the package whatever the directories are called.
        (
            &[
                DIR,
                (
                    "web/package.json",
                    r#"{ "dependencies": { "@services/api": "1" } }"#,
                ),
            ],
            "@services/api",
            "bare",
        ),
    ]);
}

/// Entry fields of a workspace package that lead to different files leave
/// open which one runs.
#[test]
fn entry_fields_that_disagree_are_refused() {
    const SRC: (&str, &str) = ("packages/api/src/index.ts", INSTANCE);
    const TYPES: (&str, &str) = (
        "packages/api/src/types.ts",
        "export declare const api: { get(url: string): Promise<unknown> };\n",
    );
    const NPM: (&str, &str) = ("package.json", r#"{ "workspaces": ["packages/*", "web"] }"#);
    for (manifest, expected) in [
        (
            r#"{ "name": "@acme/api", "main": "dist/index.js", "types": "src/types.ts" }"#,
            REFUSED,
        ),
        (
            r#"{ "name": "@acme/api", "types": "src/types.ts" }"#,
            REFUSED,
        ),
        (
            r#"{ "name": "@acme/api", "main": "src/index.ts", "types": "src/types.ts" }"#,
            REFUSED,
        ),
        (
            r#"{ "name": "@acme/api", "exports": { "types": "./src/types.ts", "import": "./dist/index.mjs" } }"#,
            REFUSED,
        ),
        // The build of the file named: they agree.
        (
            r#"{ "name": "@acme/api", "main": "dist/index.js", "types": "src/index.ts" }"#,
            "based",
        ),
        (
            r#"{ "name": "@acme/api", "types": "src/index.ts" }"#,
            "based",
        ),
        (
            r#"{ "name": "@acme/api", "main": "./dist/cjs/index.cjs", "module": "./dist/index.esm.js", "types": "./src/index.ts" }"#,
            "based",
        ),
        // A declaration file says what a value's type is, not what runs.
        (
            r#"{ "name": "@acme/api", "main": "src/index.ts", "types": "dist/types.d.ts" }"#,
            "based",
        ),
    ] {
        imports(&[(
            &[SRC, TYPES, NPM, ("packages/api/package.json", manifest)],
            "@acme/api",
            expected,
        )]);
    }
    // A second file the build may come from.
    imports(&[(
        &[
            SRC,
            NPM,
            ("packages/api/types/index.ts", TYPES.1),
            (
                "packages/api/package.json",
                r#"{ "name": "@acme/api", "main": "dist/index.js", "types": "types/index.ts" }"#,
            ),
        ],
        "@acme/api",
        REFUSED,
    )]);
}

/// The files every wrapper below may import: an instance with a base, code
/// that uses it for something else, and a queue it drains.
const AROUND: [(&str, &str); 4] = [
    (
        "service.ts",
        "import axios from 'axios';\nconst service = axios.create({ baseURL: '/v2' });\nexport default service;\n",
    ),
    (
        "session.ts",
        "import service from './service';\nexport const logout = () => service.post('/logout');\nexport function onExpired(reason?: unknown) { return logout(); }\nexport const send = (url: string, body?: unknown) => service.get(url);\nexport const report = (url: string, body?: unknown) => { fetch(url); service.post('/log', body); };\n",
    ),
    (
        "store.ts",
        "import axios from 'axios';\nexport const sso = axios.create({ baseURL: '/v2' });\nexport function getToken() { return ''; }\n",
    ),
    (
        "queue.ts",
        "import service from './service';\nconst waiting: string[] = [];\nexport const later = (url: string) => { waiting.push(url); };\nexport const flush = () => waiting.forEach(url => service.get(url));\n",
    ),
];

/// Checks `http.get('/orders')` for each `(http.ts, expected)`.
fn wrappers(cases: &[(&str, &str)]) {
    for (http, expected) in cases {
        let tree = Tree::new(&AROUND);
        tree.write("http.ts", http);
        tree.write(
            "client.ts",
            "import { http } from './http';\nexport const f = () => http.get('/orders');\n",
        );
        assert_eq!(tree.decision("client.ts"), *expected, "{http}");
    }
}

/// A wrapper whose own request is a plain `fetch` keeps its match, whatever
/// else it, its object or a module it imports does with an instance.
#[test]
fn a_wrapper_that_does_not_send_the_url_on_an_instance_is_unchanged() {
    wrappers(&[
        // The 401 handler, as reported, and in the shapes it is written in.
        (
            "import { onExpired } from './session';\nexport const http = { async get(u: string) { const r = await fetch(u); if (r.status === 401) onExpired(); return r; } };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nexport const http = { async get(u: string) { const r = await fetch(u); if (r.status === 401) onExpired(r); return r.json(); } };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nexport const http = { get: (u: string) => fetch(u).then(r => { if (r.status === 401) onExpired(r); return r; }) };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nexport const http = { get: (u: string) => fetch(u).then(r => r.json()).catch(onExpired) };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nclass Http { async get(u: string) { const r = await fetch(u); if (!r.ok) onExpired(); return r; } }\nexport const http = new Http();\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nasync function request(u: string, init: RequestInit) { const r = await fetch(u, init); if (!r.ok) onExpired(); return r; }\nexport const http = { get: (u: string) => request(u, { method: 'GET' }) };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nexport const http = { async request(u: string) { const r = await fetch(u); if (!r.ok) onExpired(); return r; }, get(u: string) { return this.request(u); } };\n",
            "bare",
        ),
        // Another member of the module, or of the object.
        (
            "import * as store from './store';\nexport const http = { get: (u: string) => fetch(u, { headers: { t: store.getToken() } }) };\n",
            "bare",
        ),
        (
            "import service from './service';\nexport const http = { get: (u: string) => fetch(u), refresh: () => service.post('/refresh') };\n",
            "bare",
        ),
        (
            "import { send } from './session';\nexport const http = { get: (u: string) => fetch(u), post: (u: string) => send(u) };\n",
            "bare",
        ),
        // A refresh and a second attempt, and what is done with the response.
        (
            "import service from './service';\nexport const http = { async get(u: string) { let r = await fetch(u); if (r.status === 401) { await service.post('/refresh', { at: r.url }); r = await fetch(u); } return r; } };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nexport const http = { async get(u: string): Promise<any> { const r = await fetch(u); if (r.status === 401) { await onExpired(); return this.get(u); } return r; } };\n",
            "bare",
        ),
        (
            "import { onExpired } from './session';\nasync function request(u: string) { const r = await fetch(u); if (!r.ok) onExpired(); return r; }\nexport const http = { async get(u: string) { const r = await request(u); return r.json(); } };\n",
            "bare",
        ),
        // The URL reaches other functions, none of them with an instance.
        (
            "import { onExpired } from './session';\nconst PREFIX = '';\nconst build = (u: string) => new URL(PREFIX + u, location.href);\nconst log = { debug: (...parts: unknown[]) => console.log(...parts) };\nexport const http = { async get(u: string) { log.debug('GET', u); const r = await fetch(build(u)); if (!r.ok) onExpired(); return r; } };\n",
            "bare",
        ),
        (
            "import ky from 'ky';\nimport { onExpired } from './session';\nexport const http = { async get(u: string) { try { return await ky.get(u); } catch (e) { onExpired(e); throw e; } } };\n",
            "bare",
        ),
        // The URL reaches a function that sends something else on the instance.
        (
            "import { report } from './session';\nexport const http = { get: (u: string, body?: unknown) => report(u, body) };\n",
            "bare",
        ),
    ]);
}

/// A wrapper that may send the URL on the instance is refused, however the
/// URL gets there, and so is one whose code does not say.
#[test]
fn a_wrapper_that_may_send_the_url_on_an_instance_is_refused() {
    let service = "import service from './service';\n";
    let bodies = [
        "export const http = { get: (u: string) => service.get(u) };",
        "export const http = { get: (u: string) => service({ url: u, method: 'get' }) };",
        "export const http = { get(u: string) { const config = { url: u }; return service(config); } };",
        "export const http = { get(u: string) { const config: any = {}; config.url = u; return service(config); } };",
        "export const http = { get(u: string) { const config: any = {}; Object.assign(config, { url: u }); return service(config); } };",
        "export const http = { get(u: string) { let url; url = `${u}?t=1`; return service.get(url); } };",
        "export const http = { get(...args: [string]) { return service.get(...args); } };",
        "export const http = { get() { return service.get(arguments[0]); } };",
        "export const http = { get: service.get };",
        "const get = (u: string) => service.get(u);\nexport const http = { get };",
        "export const http = { ...service };",
        "export const http = { get: (u: string) => (navigator.onLine ? service.get(u) : fetch(u)) };",
        "export const http = { get: (u: string) => fetch(u).catch(() => service.get(u)) };",
        "export const http = { async get(u: string) { for (const url of [u]) { return service.get(url); } } };",
        "export const http = { get: (u: string) => new Promise((resolve) => { const go = () => service.get(u).then(resolve); go(); }) };",
        "export class http { static get(u: string) { return service.get(u); } }",
        "const kept: string[] = [];\nconst send = () => service.get(kept.pop());\nexport const http = { get(u: string) { kept.push(u); return send(); } };",
        "const kept: Record<string, number> = {};\nconst send = () => service.get(Object.keys(kept)[0]);\nexport const http = { get(u: string) { kept[u] = 1; return send(); } };",
        "class Req { url = ''; at(u: string) { this.url = u; return this; } send() { return service.get(this.url); } }\nexport const http = { get: (u: string) => new Req().at(u).send() };",
        "const make = (u: string) => ({ send: () => service.get(u) });\nexport const http = { get: (u: string) => make(u).send() };",
        "const clients = { main: service };\nexport const http = { get: (u: string) => clients.main.get(u) };",
        "const methods = { get: service.get };\nexport const http = { get: (u: string) => methods['get'](u) };",
        "export const http = { get: (u: string) => retry(() => service.get(u)) };",
        "export const http = { get: (u: string) => Promise.resolve(u).then(service.get) };",
        "export const http = { get: (u: string) => Promise.resolve(u).then(url => service.get(url)) };",
        "export const http = { get: (u: string) => { const run = (url: string) => service.get(url); return run(u); } };",
        "export const http = { get: (u: string) => { const { get } = service; return get(u); } };",
        "export const http = { get: (u: string) => { const client = service; return client.get(u); } };",
        "export const http = { get: (u: string, client = service) => client.get(u) };",
        "export const http = { get: (u: string) => (globalThis.mock ?? service).get(u) };",
        "const pick = () => service;\nexport const http = { get: (u: string) => pick().get(u) };",
        "const pick = () => service;\nexport const http = { get: (u: string) => { const c = pick(); return c.get(u); } };",
        "const run = (client: any, u: string) => client.get(u);\nexport const http = { get: (u: string) => run(service, u) };",
        "class Http { constructor(private client: any) {} get(u: string) { return this.client.get(u); } }\nexport const http = new Http(service);",
        "class Http { client = service; get(u: string) { return this.client.get(u); } }\nexport const http = new Http();",
        "class Base { get(u: string) { return service.get(u); } }\nclass Http extends Base {}\nexport const http = new Http();",
        "class Http { url = ''; get(u: string) { this.url = u; return this.send(); } send() { return service.get(this.url); } }\nexport const http = new Http();",
        "const wrap = (client: any) => ({ get: (u: string) => client.get(u) });\nexport const http = wrap(service);",
        "let last = '';\nconst sendLast = () => service.get(last);\nexport const http = { get(u: string) { last = u; return sendLast(); } };",
    ];
    for body in bodies {
        wrappers(&[(&format!("{service}{body}\n"), REFUSED)]);
    }
    wrappers(&[
        // From a module that imports axios, any object may be an instance.
        (
            "import axios from 'axios';\nexport const http = { get: (u: string) => fetch(u), isError: axios.isAxiosError };\n",
            REFUSED,
        ),
        (
            "import { send } from './session';\nexport const http = { get: (u: string) => send(u) };\n",
            REFUSED,
        ),
        (
            "import * as store from './store';\nexport const http = { get: (u: string) => store.sso.get(u) };\n",
            REFUSED,
        ),
        (
            "import * as store from './store';\nconst pass = (s: any, u: string) => s.sso.get(u);\nexport const http = { get: (u: string) => pass(store, u) };\n",
            REFUSED,
        ),
        (
            "import { later, flush } from './queue';\nexport const http = { get: (u: string) => { later(u); return flush(); } };\n",
            REFUSED,
        ),
        // The member of the object that sends it, not another.
        (
            "import { send } from './session';\nexport const http = { post: (u: string) => fetch(u), get: (u: string) => send(u) };\n",
            REFUSED,
        ),
    ]);
}

/// An instance called with a config that is not an object literal: the config
/// may hold any base, so the call is refused, never matched at the bare path.
#[test]
fn an_instance_called_with_a_config_that_is_not_a_literal_is_refused() {
    let instance = "import axios from 'axios';\nconst service = axios.create({ baseURL: '/v2' });\nexport default service;\n";
    let bodies = [
        "service(Object.assign({ url: '/orders', method: 'get' }, o))",
        "service.request(Object.assign({ url: '/orders', method: 'get' }, o))",
        "service((Object.assign({ url: '/orders', method: 'get' }, o)) as any)",
        "service({ ...Object.assign({ url: '/orders', method: 'get' }, o) })",
        "service(merge({ url: '/orders', method: 'get' }, o))",
        "service(o ? merge({ url: '/orders', method: 'get' }, o) : o)",
        "{ const c = Object.assign({ url: '/orders', method: 'get' }, o); return service(c); }",
        "{ const c = merge({ url: '/orders', method: 'get' }, o); return service({ ...c, timeout: 1 }); }",
        "{ let c; c = Object.assign({ url: '/orders', method: 'get' }, o); return service(c); }",
        "{ const c = Object.assign({ url: '/orders', method: 'get' }, o); return run(() => service(c)); }",
    ];
    for body in bodies {
        for client in [
            format!("import service from './s';\nexport const f = (o: any) => {body};\n"),
            format!("{instance}export const f = (o: any) => {body};\n"),
        ] {
            let tree = Tree::new(&[("s.ts", instance)]);
            tree.write("client.ts", &client);
            // `service(c)` is a request of its own when the instance is this
            // file's, with a URL that is not known.
            let requests = tree.requests("client.ts");
            assert!(
                requests.iter().all(|r| r["status"] == "unsupported"),
                "{client}"
            );
            assert!(
                requests.iter().any(|r| r["unsupported_reason"] == REFUSED),
                "{client}"
            );
        }
    }
    // Something else first, as a generated client passes its configuration.
    clients(
        &[("s.ts", instance)],
        &[(
            "import service from './s';\nexport const f = (o: any) => service(o, { url: '/orders', method: 'get' });\n",
            REFUSED,
        )],
    );
    // Held below module scope.
    clients(
        &[],
        &[(
            "import axios from 'axios';\nexport class C { http = axios.create({ baseURL: '/v2' }); f(o: any) { return this.http(Object.assign({ url: '/orders', method: 'get' }, o)); } }\n",
            REFUSED,
        )],
    );
    // What is not passed to an instance is read as before.
    clients(
        &[("s.ts", instance)],
        &[
            (
                "import { send } from 'some-sdk';\nexport const f = (o: any) => send(Object.assign({ url: '/orders', method: 'get' }, o));\n",
                "bare",
            ),
            (
                "import service from './s';\nimport { send } from 'some-sdk';\nexport const f = (o: any) => { const c = send({ url: '/orders', method: 'get' }); service.post('/log', o); return c; };\n",
                "bare",
            ),
        ],
    );
}

/// `require` and `import()` name a module as an `import` does. What they give
/// is refused when it may be an instance, never composed.
#[test]
fn an_instance_loaded_by_require_or_a_dynamic_import_is_refused() {
    let instance = "import axios from 'axios';\nconst service = axios.create({ baseURL: '/v2' });\nexport default service;\nexport const api = service;\n";
    let plain = "export default (config: any) => fetch(config.url);\nexport const api = { get: (url: string) => fetch(url) };\n";
    let bodies = [
        "const rq = require('./s').default;\nexport const f = () => rq({ url: '/orders', method: 'get' });\n",
        "const { default: rq } = require('./s');\nexport const f = () => rq({ url: '/orders', method: 'get' });\n",
        "const { api } = require('./s');\nexport const f = () => api.get('/orders');\n",
        "const s = require('./s');\nexport const f = () => s.default({ url: '/orders', method: 'get' });\n",
        "const s = require('./s');\nexport const f = () => s.api.get('/orders');\n",
        "import s = require('./s');\nexport const f = () => s.api.get('/orders');\n",
        "export const f = () => require('./s').default({ url: '/orders', method: 'get' });\n",
        "export const f = () => require('./s').api.get({ url: '/orders' });\n",
        "export const f = () => { const rq = require('./s').default; return rq({ url: '/orders', method: 'get' }); };\n",
        "export const f = () => import('./s').then(({ default: rq }) => rq({ url: '/orders', method: 'get' }));\n",
        "export const f = () => import('./s').then(m => m.default({ url: '/orders', method: 'get' }));\n",
        "export const f = () => import('./s').then(m => m.api.get('/orders'));\n",
        "export const f = () => import('./s').then(({ api }) => api.get('/orders'));\n",
        "export const f = async () => { const { default: rq } = await import('./s'); return rq({ url: '/orders', method: 'get' }); };\n",
        "export const f = async () => { const m = await import('./s'); return m.api.get('/orders'); };\n",
        "export const f = async () => (await import('./s')).default({ url: '/orders', method: 'get' });\n",
    ];
    for body in bodies {
        clients(&[("s.ts", instance)], &[(body, REFUSED)]);
        clients(&[("s.ts", plain)], &[(body, "bare")]);
    }
}

// ── Wrappers beyond an object literal ─────────────────────────────────────

const FETCHES: &str = "export function get(u: string) { return fetch(u); }\n";
const SENDS: &str =
    "import { api } from './http';\nexport function get(u: string) { return api.get(u); }\n";

/// A module used as an object is one: its function decides the request, and an
/// instance it exports is composed as through any import.
#[test]
fn a_request_through_a_module_object_is_decided_by_its_member() {
    const NAMESPACE: &str =
        "import * as m from './wrap';\nexport const f = () => m.get('/orders');\n";
    const REEXPORTED: &str =
        "import { m } from './index';\nexport const f = () => m.get('/orders');\n";
    for (wrap, expected) in [(SENDS, REFUSED), (FETCHES, "bare")] {
        clients(
            &[
                ("http.ts", INSTANCE),
                ("wrap.ts", wrap),
                ("index.ts", "export * as m from './wrap';\n"),
            ],
            &[(NAMESPACE, expected), (REEXPORTED, expected)],
        );
        clients(
            &[
                ("http.ts", INSTANCE),
                ("wrap.ts", wrap),
                ("index.ts", "import * as m from './wrap';\nexport { m };\n"),
            ],
            &[(REEXPORTED, expected)],
        );
    }
    clients(
        &[
            ("http.ts", INSTANCE),
            ("index.ts", "export * as m from './http';\n"),
        ],
        &[(
            "import { m } from './index';\nexport const f = () => m.api.get('/orders');\n",
            "based",
        )],
    );
    // A package's module is no project value.
    clients(
        &[],
        &[(
            "import * as m from 'superagent';\nexport const f = () => m.get('/orders');\n",
            "bare",
        )],
    );
}

/// `clients.v2.get(url)` is decided by what `clients` holds under `v2`.
#[test]
fn a_request_through_an_object_in_an_object_is_decided_by_the_inner_one() {
    let holds = |clients_ts: &str, member: &str, expected: &str| {
        let tree = Tree::new(&[("http.ts", INSTANCE), ("clients.ts", clients_ts)]);
        tree.write(
            "client.ts",
            &format!(
                "import {{ clients }} from './clients';\nexport const f = () => clients.{member}.get('/orders');\n"
            ),
        );
        assert_eq!(
            tree.decision("client.ts"),
            expected,
            "{member}: {clients_ts}"
        );
    };
    let created = "import axios from 'axios';\nexport const clients = { plain: axios.create(), v2: axios.create({ baseURL: '/v2' }) };\n";
    holds(created, "v2", REFUSED);
    holds(created, "plain", "bare");
    let named = "import { api } from './http';\nconst raw = { get: (u: string) => fetch(u) };\nconst sent = { get: (u: string) => api.get(u) };\nexport const clients = { raw, sent, out: () => api.post('/logout') };\n";
    holds(named, "sent", REFUSED);
    holds(named, "raw", "bare");
    holds(
        "import { api } from './http';\nexport const clients = { v2: { get: (u: string) => api.get(u) } };\n",
        "v2",
        REFUSED,
    );
    // One a package exports is not the project's.
    clients(
        &[],
        &[(
            "import sdk from 'some-sdk';\nexport const f = () => sdk.http.get('/orders');\n",
            "bare",
        )],
    );
}

/// What a file assigns to its own wrapper, or to a member of it, counts beside
/// what it was declared as.
#[test]
fn a_wrapper_given_its_code_after_its_declaration_is_read() {
    let http = |code: &str, expected: &str| {
        let tree = Tree::new(&[("instance.ts", INSTANCE)]);
        tree.write(
            "http.ts",
            &format!("import {{ api }} from './instance';\n{code}\n"),
        );
        tree.write(
            "client.ts",
            "import { http } from './http';\nexport const f = () => http.get('/orders');\n",
        );
        assert_eq!(tree.decision("client.ts"), expected, "{code}");
    };
    for code in [
        "export const http: any = {};\nhttp.get = (u: string) => api.get(u);",
        "const send = (u: string) => api.get(u);\nexport const http: any = {};\nhttp.get = send;",
        "export const http: any = { get: (u: string) => fetch(u) };\nhttp.get = (u: string) => api.get(u);",
        "export const http: any = { get: (u: string) => fetch(u) };\nhttp['get'] = (u: string) => api.get(u);",
        "class Http { get(u: string) { return fetch(u); } }\nexport const http: any = new Http();\nhttp.get = (u: string) => api.get(u);",
        "class Http { get(u: string) { return api.get(u); } }\nexport const http: any = new Http();\nhttp.get = (u: string) => fetch(u);",
        "export let http: any = { get: (u: string) => fetch(u) };\nexport function init() { http = api; }",
        "let http: any;\nexport function init() { http = api; }\nexport { http };",
    ] {
        http(code, REFUSED);
    }
    for code in [
        "export const http: any = {};\nhttp.get = (u: string) => fetch(u);\nexport const out = () => api.post('/logout');",
        "export const http: any = { get: (u: string) => fetch(u) };\nhttp.post = (u: string) => api.post(u);",
        "class Http { get(u: string) { return fetch(u); } }\nexport const http: any = new Http();\nhttp.post = (u: string) => api.post(u);",
        "export const http: any = { get: (u: string) => fetch(u) };\nexport function f(http: any) { http.get = (u: string) => api.get(u); }",
    ] {
        http(code, "bare");
    }
    // A known limit: what another file assigns is not read.
    clients(
        &[
            ("instance.ts", INSTANCE),
            (
                "http.ts",
                "export const http: any = { get: (u: string) => fetch(u) };\n",
            ),
        ],
        &[(
            "import { http } from './http';\nimport { api } from './instance';\nhttp.get = (u: string) => api.get(u);\nexport const f = () => http.get('/orders');\n",
            "bare",
        )],
    );
    // Declared and given in the file that calls it.
    clients(
        &[],
        &[(
            "import axios from 'axios';\nlet client: any;\nexport function init() { client = axios.create({ baseURL: '/v2' }); }\nexport const f = () => client.get('/orders');\n",
            REFUSED,
        )],
    );
}

/// A wrapper's member is both what a call reaches (#252) and what decides the
/// request made through it (#246). A function that is only called `get` is
/// neither.
#[test]
fn a_wrapper_keeps_its_call_edges_and_its_base() {
    let tree = Tree::new(&[
        (
            "service.ts",
            "import axios from 'axios';\nexport const service = axios.create({ baseURL: '/v2' });\nexport function get() { return fetch('/orders'); }\n",
        ),
        (
            "http.ts",
            "import { service } from './service';\nexport const http = { get: (u: string) => service.get(u), list: () => service.get('/orders') };\n",
        ),
        (
            "client.ts",
            "import { http } from './http';\nimport { service } from './service';\nexport function direct() { return service.get('/orders'); }\nexport function listed() { return http.list(); }\nexport function wrapped() { return http.get('/orders'); }\n",
        ),
    ]);
    assert_eq!(tree.decision("client.ts"), REFUSED);
    assert_eq!(tree.decision("http.ts"), "based");
    let listed = tree.trace("listed");
    assert!(
        listed.contains("http.ts") && listed.contains("based"),
        "{listed}"
    );
    let direct = tree.trace("direct");
    assert!(direct.contains("based"), "{direct}");
    for trace in [listed, direct, tree.trace("wrapped")] {
        assert!(!trace.contains("bare"), "{trace}");
    }
}

// ── What an instance is created from ──────────────────────────────────────

/// Checks both `api.get('/orders')` and `api({ url: '/orders' })` in another
/// file, for each `(http.ts, expected)`.
fn creations(files: &[(&str, &str)], cases: &[(&str, &str)]) {
    for (http, expected) in cases {
        for call in [
            "api.get('/orders')",
            "api({ url: '/orders', method: 'get' })",
        ] {
            let tree = Tree::new(files);
            tree.write("http.ts", &format!("import axios from 'axios';\n{http}\n"));
            tree.write(
                "client.ts",
                &format!("import {{ api }} from './http';\nexport const f = () => {call};\n"),
            );
            assert_eq!(tree.decision("client.ts"), *expected, "{call}: {http}");
        }
    }
}

/// A config held by a constant of the same file is read as if it were written
/// in place, unless something may write to it.
#[test]
fn a_config_constant_gives_the_base_it_states() {
    creations(
        &[],
        &[
            (
                "const cfg = { timeout: 1 };\nexport const api = axios.create(cfg);",
                "bare",
            ),
            (
                "const cfg = { timeout: 1 } as const;\nexport const api = axios.create({ ...cfg, responseType: 'json' });",
                "bare",
            ),
            (
                "const a = { timeout: 1 };\nconst b = { ...a, withCredentials: true };\nexport const api = axios.create(b);\nexport const limit = b.timeout;",
                "bare",
            ),
            (
                "const cfg = { baseURL: '/v2' };\nexport const api = axios.create(cfg);",
                "based",
            ),
            // A parameter of the same name is not the constant.
            (
                "const cfg = { baseURL: '/v2' };\nexport const api = axios.create(cfg);\nexport const log = (cfg: any) => console.log(cfg);",
                "based",
            ),
            (
                "const cfg = { baseURL: '/v2' };\nexport const api = axios.create({ timeout: 1, ...cfg });",
                "based",
            ),
            (
                "const cfg = { baseURL: '/v1' };\nexport const api = axios.create({ ...cfg, baseURL: '/v2' });",
                "based",
            ),
            (
                "const cfg = { baseURL: '/v2' };\nexport const api = axios.create({ baseURL: '/v1', ...cfg });",
                "based",
            ),
        ],
    );
}

#[test]
fn a_config_constant_must_be_readable_and_unwritten() {
    creations(
        &[],
        &[
            // Not fully readable.
            (
                "const cfg = { timeout: 1, ...rest() };\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg = { baseURL: process.env.API };\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg = { [key]: 1 };\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg = options();\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "let cfg = { timeout: 1 };\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            // Written to, or handed to code that may.
            (
                "const cfg: any = { timeout: 1 };\ncfg.baseURL = '/v2';\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\ncfg['baseURL'] = '/v2';\nexport const api = axios.create({ ...cfg });",
                REFUSED,
            ),
            (
                "const cfg: any = { baseURL: '/v2' };\ndelete cfg.baseURL;\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\nsetup(cfg);\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\nconst same = cfg;\nsame.baseURL = '/v2';\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\ncfg.baseURL = '/v2';\nconst all = { ...cfg };\nexport const api = axios.create(all);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\n(cfg.baseURL as any) = '/v2';\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\nsetup({ cfg });\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\n({ a: cfg.baseURL = '/v2' } = {} as any);\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            (
                "const cfg: any = { timeout: 1 };\n[cfg.baseURL] = ['/v2'];\nexport const api = axios.create(cfg);",
                REFUSED,
            ),
            // Another `cfg`.
            (
                "const cfg = { timeout: 1 };\nconst make = (cfg: any) => axios.create(cfg);\nexport const api = make({ baseURL: '/v2' });",
                REFUSED,
            ),
        ],
    );
}

const EMPTY: (&str, &str) = ("config.ts", "export const common = { timeout: 2 };\n");
const BASED: (&str, &str) = ("config.ts", "export const common = { baseURL: '/v2' };\n");
const WHOLE: &str = "import { common } from './config';\nexport const api = axios.create(common);";
const SPREAD: &str = "import { common } from './config';\nexport const api = axios.create({ timeout: 1, ...common });";

/// The same for a constant another file of the project exports, whichever way
/// it is exported.
#[test]
fn an_imported_config_constant_gives_the_base_it_states() {
    creations(&[EMPTY], &[(WHOLE, "bare"), (SPREAD, "bare")]);
    creations(&[BASED], &[(WHOLE, "based"), (SPREAD, "based")]);
    for config in [
        "const c = { baseURL: '/v2' };\nexport { c as common };\n",
        "import { d } from './deep';\nexport const common = { ...d };\n",
        "export { d as common } from './deep';\n",
        "export * from './deep';\n",
    ] {
        creations(
            &[
                ("config.ts", config),
                (
                    "deep.ts",
                    "export const d = { baseURL: '/v2' };\nexport const common = { ...d };\n",
                ),
            ],
            &[(WHOLE, "based")],
        );
    }
    for config in [
        "export default { baseURL: '/v2' };\n",
        "const c = { baseURL: '/v2' };\nexport default c;\n",
    ] {
        creations(
            &[("config.ts", config)],
            &[(
                "import common from './config';\nexport const api = axios.create(common);",
                "based",
            )],
        );
    }
}

/// Requests in the creating file are decided by the other file too, and no
/// file of the project may write to the constant.
#[test]
fn an_imported_config_constant_must_be_readable_and_unwritten() {
    for (config, expected) in [(EMPTY, "bare"), (BASED, "based")] {
        clients(
            &[config],
            &[
                (
                    "import axios from 'axios';\nimport { common } from './config';\nconst api = axios.create(common);\nexport const f = () => api.get('/orders');\n",
                    expected,
                ),
                (
                    "import axios from 'axios';\nimport { common } from './config';\nconst api = axios.create(common);\nexport const f = () => api({ url: '/orders', method: 'get' });\n",
                    expected,
                ),
                (
                    "import axios from 'axios';\nimport { common } from './config';\nconst api = axios.create(common);\nexport const f = (o: any) => api.get('/orders', o);\n",
                    REFUSED,
                ),
                (
                    "import axios from 'axios';\nimport { common } from './config';\nconst api = axios.create(common);\napi.interceptors.request.use(rewrite);\nexport const f = () => api.get('/orders');\n",
                    REFUSED,
                ),
            ],
        );
    }
    // Not readable, or no file of the project.
    for config in [
        "export const common = { baseURL: process.env.API };\n",
        "export const common = options();\n",
        "export let common = { timeout: 1 };\n",
        "export const common: any = { timeout: 1 };\nexport function init() { common.baseURL = '/v2'; }\n",
    ] {
        creations(
            &[("config.ts", config)],
            &[(WHOLE, REFUSED), (SPREAD, REFUSED)],
        );
    }
    creations(
        &[],
        &[(
            "import { common } from 'some-sdk';\nexport const api = axios.create(common);",
            REFUSED,
        )],
    );
    // A third file may write to it.
    for (other, expected) in [
        (
            "import { common } from './config';\ncommon.baseURL = '/v2';\n",
            REFUSED,
        ),
        (
            "import { common } from './config';\ndelete common.timeout;\n",
            REFUSED,
        ),
        (
            "import { common } from './config';\n(common as any)['baseURL'] = '/v2';\n",
            REFUSED,
        ),
        (
            "import { common } from './config';\nsetup({ common });\n",
            REFUSED,
        ),
        (
            "import { common } from './config';\nObject.assign(common, { baseURL: '/v2' });\n",
            REFUSED,
        ),
        (
            "import * as config from './config';\nObject.assign(config.common, { baseURL: '/v2' });\n",
            REFUSED,
        ),
        (
            "import { common } from './config';\nexport const mine = { ...common, a: common.timeout };\n",
            "bare",
        ),
        (
            "import axios from 'axios';\nimport { common } from './config';\nexport const other = axios.create(common);\n",
            "bare",
        ),
        (
            "import { common } from './config';\nexport const mine = { ...common };\nsetup(common);\n",
            REFUSED,
        ),
    ] {
        creations(&[EMPTY, ("other.ts", other)], &[(WHOLE, expected)]);
    }
}

// ── Packages whose fields do not name their source ────────────────────────

/// A package's build is of its source, so what every file of the source that
/// exports the name agrees on is what the import is.
#[test]
fn a_package_that_names_only_its_build_is_read_by_its_whole_source() {
    const NPM: (&str, &str) = (
        "package.json",
        r#"{ "private": true, "workspaces": ["packages/*", "web"] }"#,
    );
    const UNLINKED: (&str, &str) = ("package.json", "{}");
    const PLAIN: &str =
        "import axios from 'axios';\nexport const api = axios.create({ timeout: 1 });\n";
    let main = r#"{ "name": "@acme/api", "main": "dist/index.js", "types": "dist/index.d.ts" }"#;
    let exports = r#"{ "name": "@acme/api", "exports": { ".": { "types": "./dist/index.d.ts", "import": "./dist/index.mjs", "require": "./dist/index.js" } } }"#;
    let source = r#"{ "name": "@acme/api", "main": "src/index.ts" }"#;
    let check = |root: (&str, &str), manifest: &str, files: &[(&str, &str)], expected: &str| {
        let mut all = vec![root, ("packages/api/package.json", manifest)];
        all.extend_from_slice(files);
        imports(&[(&all, "@acme/api", expected)]);
    };
    for (root, manifest) in [
        (NPM, main),
        (NPM, exports),
        (NPM, r#"{ "name": "@acme/api" }"#),
        (UNLINKED, main),
        (UNLINKED, source),
        (
            (
                "package.json",
                r#"{ "workspaces": ["packages/*", "!packages/api"] }"#,
            ),
            source,
        ),
    ] {
        let src = "packages/api/src/index.ts";
        check(root, manifest, &[(src, PLAIN)], "bare");
        check(root, manifest, &[(src, INSTANCE)], "based");
        // Through the package's own files, beside other instances.
        check(
            root,
            manifest,
            &[
                (
                    src,
                    "export { http as api } from './http';\nexport * from './admin';\n",
                ),
                (
                    "packages/api/src/http.ts",
                    "import axios from 'axios';\nexport const http = axios.create({ baseURL: '/v2' });\n",
                ),
                (
                    "packages/api/src/admin.ts",
                    "import axios from 'axios';\nexport const admin = axios.create({ baseURL: '/admin' });\n",
                ),
                (
                    "packages/api/test/api.test.ts",
                    "import axios from 'axios';\nconst api = axios.create({ baseURL: '/test' });\napi.get('/x');\n",
                ),
                ("packages/api/vite.config.js", "export default {};\n"),
                ("packages/api/dist/index.js", "module.exports = {};\n"),
                ("packages/api/build/index.js", "module.exports = {};\n"),
                ("packages/api/out/index.js", "module.exports = {};\n"),
            ],
            "based",
        );
        // Two of one name that differ, and one that cannot be read.
        for other in [
            "import axios from 'axios';\nexport const api = axios.create({ baseURL: '/v1' });\n",
            "import axios from 'axios';\nexport const api = axios.create();\n",
            "import axios from 'axios';\nexport const api = axios.create({ baseURL: process.env.API });\n",
            "import axios from 'axios';\nexport const api = axios.create({ baseURL: '/v2' });\napi.interceptors.request.use(rewrite);\n",
            "export const api = { get: (url: string) => fetch(url) };\n",
        ] {
            check(
                root,
                manifest,
                &[(src, INSTANCE), ("packages/api/src/node.ts", other)],
                REFUSED,
            );
        }
        for other in [
            "export const { api } = clients();\n",
            "export const api = makeClient();\n",
            "export namespace api {}\n",
        ] {
            check(
                root,
                manifest,
                &[(src, INSTANCE), ("packages/api/src/node.ts", other)],
                REFUSED,
            );
        }
        // Nothing visible under the name, or source that is not analysed.
        check(
            root,
            manifest,
            &[(
                src,
                "import axios from 'axios';\nexport const { api } = { api: axios.create() };\n",
            )],
            REFUSED,
        );
        check(
            root,
            manifest,
            &[
                (src, PLAIN),
                ("packages/api/src/legacy.js", "export const api = null;\n"),
            ],
            REFUSED,
        );
        // Changed by a file that imports it.
        check(
            root,
            manifest,
            &[
                (src, PLAIN),
                (
                    "web/src/setup.ts",
                    "import { api } from '@acme/api';\napi.defaults.baseURL = '/v2';\n",
                ),
            ],
            REFUSED,
        );
    }
}

/// The same for the default export, which any file may have, and for the
/// package imported whole.
#[test]
fn a_package_that_names_only_its_build_agrees_on_its_default_export() {
    const FILES: [(&str, &str); 2] = [
        ("package.json", r#"{ "workspaces": ["packages/*", "web"] }"#),
        (
            "packages/api/package.json",
            r#"{ "name": "@acme/api", "main": "dist/index.js" }"#,
        ),
    ];
    let default = "import axios from 'axios';\nconst http = axios.create({ baseURL: '/v2' });\nexport default http;\n";
    let named =
        "import axios from 'axios';\nexport const api = axios.create({ baseURL: '/v2' });\n";
    let use_default = "import api from '@acme/api';\nexport const f = () => api.get('/orders');\n";
    let use_whole =
        "import * as sdk from '@acme/api';\nexport const f = () => sdk.api.get('/orders');\n";
    for (index, other, client, expected) in [
        (default, "export const x = 1;\n", use_default, "based"),
        (
            default,
            "export default makeClient();\n",
            use_default,
            REFUSED,
        ),
        (
            default,
            "export default function request(c: any) {}\n",
            use_default,
            REFUSED,
        ),
        (
            default,
            "export default { get() {} };\n",
            use_default,
            REFUSED,
        ),
        (named, "export const x = 1;\n", use_whole, "based"),
        (
            named,
            "export const api = makeClient();\n",
            use_whole,
            REFUSED,
        ),
    ] {
        let tree = Tree::new(&FILES);
        tree.write("packages/api/src/index.ts", index);
        tree.write("packages/api/src/other.ts", other);
        tree.write("web/src/client.ts", client);
        assert_eq!(
            tree.decision("web/src/client.ts"),
            expected,
            "{other}{client}"
        );
    }
}

// ── What is recorded ──────────────────────────────────────────────────────

/// A wrapper that hands its own parameter to an instance states no request of
/// its own. One whose URL is written is recorded, and decided.
#[test]
fn an_instance_called_with_no_visible_url_records_no_request() {
    let recorded = |code: &str| {
        let tree = Tree::new(&[(
            "http.ts",
            &format!(
                "import axios from 'axios';\nconst service = axios.create({{ baseURL: '/v2' }});\n{code}\n"
            ),
        )]);
        tree.requests("http.ts").len()
    };
    for code in [
        "export function request(c: any) { return service(c); }",
        "export const request = (c: any) => service(c as any);",
        "export const customInstance = <T>(config: any): Promise<T> => service(config).then(({ data }) => data);",
        "export const customInstance = <T>(config: any, options?: any): Promise<T> => service({ ...config, ...options }).then(r => r.data);",
        "export const retry = (e: any) => service(e.config);",
        "export const retry = (e: any) => { const original = e.config; return service(original); };",
        "export const retry = (e: any) => service(withToken(e.config));",
        "export class Http { config: any; send() { return service(this.config); } }",
    ] {
        assert_eq!(recorded(code), 0, "{code}");
    }
    for code in [
        "export const f = () => service('/orders');",
        "const ORDERS = '/orders';\nexport const f = () => service(ORDERS);",
        "export const f = (id: string) => { const url = `/orders/${id}`; return service(url); };",
        "export const f = (id: string) => service('/orders/' + id);",
        "export const f = (o: any) => service(o.url ?? '/orders');",
        "export const f = (o: any) => { const c = { url: '/orders', ...o }; return service(c); };",
        "export const f = (id: string) => service('/orders/'.concat(id));",
        "export const f = (id: string) => service(withId('/orders', id));",
        "export const f = () => service({ url: '/orders' });",
        "export const f = (o: any) => service(Object.assign({ url: '/orders' }, o));",
    ] {
        assert_eq!(recorded(code), 1, "{code}");
    }
}

// ── Receivers behind an expression, a local or a field ────────────────────

/// Checks each body of `load` in `client.ts` with `sdk.ts` built on an
/// instance with a base, on one without, and on `fetch`.
fn behind(clients: &[&str]) {
    for (http, expected) in [
        (
            "import axios from 'axios';\nconst make = () => axios.create({ baseURL: '/v2' });\nconst http = axios.create({ baseURL: '/v2' });\n",
            REFUSED,
        ),
        (
            "import axios from 'axios';\nconst make = () => axios.create();\nconst http = axios.create();\n",
            "bare",
        ),
        (
            "const make = () => (c: any) => fetch(c.url);\nconst http: any = (c: any) => fetch(c.url ?? c);\n",
            "bare",
        ),
    ] {
        let tree = Tree::new(&[(
            "sdk.ts",
            &format!(
                "{http}export class Api {{\n  static shared: Api;\n  http = make();\n  static getInstance() {{ return Api.shared ??= new Api(); }}\n  static get instance() {{ return new Api(); }}\n  request(c: any) {{ return http(c); }}\n  get(c: any) {{ return http(c); }}\n}}\nexport const api = new Api();\nexport function createApi() {{ return new Api(); }}\nexport const sdk = {{ api }};\n"
            ),
        )]);
        for client in clients {
            tree.write(
                "client.ts",
                &format!("import {{ Api, api, createApi, sdk }} from './sdk';\nimport * as all from './sdk';\n{client}\n"),
            );
            assert_eq!(tree.decision("client.ts"), expected, "{http}{client}");
        }
    }
}

/// A wrapper is decided the same however the request reaches it: through a
/// call, a getter, `new`, or either side of `??`, `||` and a conditional.
#[test]
fn a_request_on_what_an_expression_gives_is_decided_as_one_on_the_wrapper() {
    behind(&[
        "export const f = () => Api.getInstance().request({ url: '/orders', method: 'get' });",
        "export const f = () => Api.getInstance().http({ url: '/orders', method: 'get' });",
        "export const f = () => Api.getInstance().http.request({ url: '/orders', method: 'get' });",
        "export const f = () => Api.instance.request({ url: '/orders', method: 'get' });",
        "export const f = () => createApi().request({ url: '/orders', method: 'get' });",
        "export const f = () => all.createApi().request({ url: '/orders', method: 'get' });",
        "export const f = async () => (await createApi()).request({ url: '/orders', method: 'get' });",
        "export const f = () => new Api().request({ url: '/orders', method: 'get' });",
        "export const f = (o: any) => (o.api ?? api).request({ url: '/orders', method: 'get' });",
        "export const f = (o: any) => (o.api || sdk.api).request({ url: '/orders', method: 'get' });",
        "export const f = (o: any) => (o ? api : null).request({ url: '/orders', method: 'get' });",
        "export const f = () => sdk['api'].request({ url: '/orders', method: 'get' });",
    ]);
}

/// The same through a local, a destructured one, and a field of the class
/// making the request.
#[test]
fn a_request_on_a_local_or_a_field_is_decided_as_one_on_what_it_holds() {
    behind(&[
        "export const f = () => { const a = Api.getInstance(); return a.get('/orders'); };",
        "export const f = () => { const a = new Api(); return a.get('/orders'); };",
        "export const f = () => { const a = all.createApi(); return a.get('/orders'); };",
        "export const f = (o: any) => { const a = o ?? new Api(); return a.get('/orders'); };",
        "export const f = () => { const a = Api.getInstance().http; return a.get('/orders'); };",
        "export const f = () => { const { http } = Api.getInstance(); return http.get('/orders'); };",
        "export const f = () => { const { api: a } = sdk; return a.get('/orders'); };",
        "const { http } = Api.getInstance();\nexport const f = () => http.get('/orders');",
        "export class S { a = new Api(); go() { return this.a.get('/orders'); } }",
        "export class S { a; constructor() { this.a = createApi(); } go() { return this.a.get('/orders'); } }",
        "class S { a; constructor() { this.a = Api.getInstance(); } }\nconst s = new S();\nexport const f = () => s.a.get('/orders');",
    ]);
}

/// What the class or function does besides says nothing of the receiver, and
/// neither does a value given to a call unless it is an instance.
#[test]
fn a_receiver_that_is_no_wrapper_of_an_instance_keeps_its_match() {
    const FILES: [(&str, &str); 2] = [
        (
            "http.ts",
            "import axios from 'axios';\nexport const http = axios.create({ baseURL: '/v2' });\nexport const send = (c: any) => http(c);\nexport const make = () => axios.create({ baseURL: '/v2' });\nexport class Holder { a = make(); }\n",
        ),
        (
            "plain.ts",
            "export class Plain { get(url: string) { return fetch(url); } }\n",
        ),
    ];
    let import = |code: &str| {
        format!(
            "import {{ Holder, http, make, send }} from './http';\nimport {{ Plain }} from './plain';\n{code}\n"
        )
    };
    for (code, expected) in [
        (
            "export class S { a = new Plain(); up = send; go() { return this.a.get('/orders'); } }",
            "bare",
        ),
        (
            "export class S { constructor(private a: any) {} up() { return send({}); } go() { return this.a.get('/orders'); } }",
            "bare",
        ),
        (
            "export const f = () => { send({}); const a = new Plain(); return a.get('/orders'); };",
            "bare",
        ),
        (
            "import request from 'supertest';\nexport const f = () => { const a = request(send); return a.get('/orders'); };",
            "bare",
        ),
        (
            "import wrap from 'some-wrapper';\nexport const f = () => { const a = wrap(http); return a.get('/orders'); };",
            REFUSED,
        ),
        // The same with the instance itself, which is followed.
        (
            "export const f = () => { let a; a = make(); return a.get('/orders'); };",
            REFUSED,
        ),
        (
            "const load = (a: any) => a.get('/orders');\nexport const f = () => load(http);",
            REFUSED,
        ),
        (
            "export class S extends Holder { go() { return this.a.get('/orders'); } }",
            REFUSED,
        ),
        // A wrapper is not followed: see the resolver's documented limits.
        (
            "export const f = () => { let a; a = { get: send }; return a.get('/orders'); };",
            "bare",
        ),
        ("export const f = (a: any) => a.get('/orders');", "bare"),
        (
            "class Base { a = { get: send }; }\nexport class S extends Base { go() { return this.a.get('/orders'); } }",
            "bare",
        ),
    ] {
        clients(&FILES, &[(&import(code), expected)]);
    }
}

/// The client hey-api generates, `(options?.client ?? client).get({ url })`:
/// its axios instance takes a config that is only known at run time, and its
/// fetch client has none.
#[test]
fn a_generated_sdk_is_decided_by_the_client_it_was_generated_with() {
    for (create, expected) in [
        (
            "import axios from 'axios';\nexport const createClient = (config: any = {}) => {\n  const instance = axios.create(config);\n  const request = async (o: any) => instance({ ...o });\n  return { get: (o: any) => request({ ...o, method: 'GET' }), request };\n};\n",
            REFUSED,
        ),
        (
            "export const createClient = (config: any = {}) => {\n  const request = async (o: any) => fetch(`${config.baseUrl ?? ''}${o.url}`);\n  return { get: (o: any) => request({ ...o, method: 'GET' }), request };\n};\n",
            "bare",
        ),
    ] {
        clients(
            &[
                ("gen/create.ts", create),
                (
                    "gen/client.gen.ts",
                    "import { createClient } from './create';\nexport const client = createClient({});\n",
                ),
            ],
            &[(
                "import { client } from './gen/client.gen';\nexport const list = (options?: any) => (options?.client ?? client).get({ url: '/orders', ...options });\n",
                expected,
            )],
        );
    }
}

/// `api.get('orders')` and `api.request({ url: 'orders' })` are sent to the same
/// place, and only the first was listed (#343).
#[test]
fn a_url_in_a_config_is_read_without_a_leading_slash() {
    let local = "import axios from 'axios';\nconst id = make();\nconst PART = '/orders';\nconst api = axios.create({ baseURL: '/v2' });\n";
    let imported = "import { api } from './api';\nimport { svc } from 'elsewhere';\n";
    for (header, call, expected) in [
        (local, "api.get({ url: 'orders' });", "GET /v2/orders exact"),
        (
            local,
            "api.request({ url: 'orders', method: 'get' });",
            "GET /v2/orders exact",
        ),
        (
            local,
            "api({ url: 'orders', method: 'get' });",
            "GET /v2/orders exact",
        ),
        // No method is stated, as with a slash.
        (
            local,
            "api.request({ url: 'orders' });",
            "UNKNOWN /v2/orders strong",
        ),
        (
            local,
            "api.request({ url: '/orders' });",
            "UNKNOWN /v2/orders strong",
        ),
        (
            local,
            "api.get({ url: `orders/${id}` });",
            "GET /v2/orders/{*} no-match",
        ),
        (
            local,
            "api.get({ url: `${PART}` });",
            "GET /v2/orders exact",
        ),
        (
            imported,
            "api.get({ url: 'orders' });",
            "GET /v2/orders exact",
        ),
        // A body, and a method that sends nothing.
        (
            local,
            "api.get('/orders', { url: 'users' });",
            "GET /v2/orders exact",
        ),
        (local, "api.getUri({ url: 'orders' });", ""),
        (local, "api.request({ url: '' });", ""),
        // Not known to be clients: as for `svc.get('orders')`.
        (imported, "svc.request({ url: 'orders' });", ""),
        (imported, "analytics.track({ url: 'orders' });", ""),
    ] {
        let tree = Tree::new(&[("api.ts", INSTANCE)]);
        tree.write("client.ts", &format!("{header}{call}\n"));
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let found: Vec<_> = tree
            .requests("client.ts")
            .iter()
            .map(|m| format!("{} {}", text(&m["client_route"]), text(&m["status"])))
            .collect();
        assert_eq!(found.join("; "), expected, "{call}");
    }
}

/// With no base it is relative to the page, and refused as `axios.get('orders')`
/// is.
#[test]
fn a_relative_url_in_a_config_with_no_base_is_refused() {
    let axios = "import axios from 'axios';\n";
    let refusal = |call: &str| {
        let tree = Tree::new(&[]);
        tree.write("client.ts", &format!("{axios}{call}\n"));
        tree.decision("client.ts")
    };
    let positional = refusal("axios.get('orders');");
    assert_eq!(refusal("axios.request({ url: 'orders' });"), positional);
    assert_ne!(positional, "bare");
}
