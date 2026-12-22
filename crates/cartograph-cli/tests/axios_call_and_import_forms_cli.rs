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
        "api.interceptors.request.use(c => c);",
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
        // does, and by a configuration above a nested one.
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
        (
            &[
                API,
                ("web/tsconfig.json", paths),
                ("web/src/tsconfig.json", "{}"),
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
        // Only its build is named, or a subpath it does not export.
        (
            &[SRC, NPM, ("packages/api/package.json", built)],
            "@acme/api",
            REFUSED,
        ),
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
        // Not in a workspace, excluded from it, or a published version.
        (&[SRC, MAIN, ("package.json", "{}")], "@acme/api", REFUSED),
        (
            &[
                SRC,
                MAIN,
                (
                    "package.json",
                    r#"{ "workspaces": ["packages/*", "!packages/api"] }"#,
                ),
            ],
            "@acme/api",
            REFUSED,
        ),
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
