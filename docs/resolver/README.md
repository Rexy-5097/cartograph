# The resolver

`cartograph-resolver` turns the parser's per-file observations into evidenced,
cross-language edges: a TypeScript client call to the Python handler that serves
it, that handler to the model it uses, and the model to its table. It is the
subsystem the project exists for. The
[technical writeup](../writeup/technical-writeup.md#1-resolver-design) explains
its design in full, alongside what was measured about it.

<TraceChain />

## Pipeline

```text
TypeScript ─► HTTP call observations ─► symbolic URL values ─┐
                                                             ├─► canonical route ─► match ─► HttpCall
Python ────► route declarations ─► served path ──────────────┘
Python ────► model classes ─► table names ─► model uses ─► OrmAccess, Queries
TypeScript ─► component ─► hook ─► client function ─► Call
Python ────► view ─► helper ─► function using a model ─► Call
```

Every stage is deterministic. No language model participates
([ADR-0007](../adr/ADR-0007-no-llm-graph-construction.md)), and the resolver
never guesses a URL, symbol, route, table or dependency (RULE 010): a value it
cannot determine stays unknown (RULE 009), and evidence that is not enough
produces no edge.

## What is implemented

| Stage | Module | Design |
|---|---|---|
| Canonical routes | `canonical.rs`, `normalize.rs` | [canonical-routes.md](canonical-routes.md) |
| Dynamic URL evaluation | `symbolic.rs`, `evaluator.rs`, `dynamic.rs` | [dynamic-urls.md](dynamic-urls.md) |
| Cross-language matching, and the `HttpCall` edge | `matching.rs`, `edge.rs` | [matching.md](matching.md) |
| Requests that a Next.js application answers itself | `front_end.rs`, `next_config.rs` | [matching.md](matching.md#requests-that-the-front-end-answers) |
| Router prefix composition | `routers.rs` | [routers.md](routers.md) |
| Import resolution | `imports.rs` | [imports.md](imports.md) |
| ORM resolution: `OrmAccess` and `Queries` | `orm.rs` | [orm.md](orm.md) |
| The base URL a request's client adds | `axios.rs`, `clients.rs` | [client-bases.md](client-bases.md) |
| Client wrapper tracing: `Call` edges | `client_trace.rs` | [client-tracing.md](client-tracing.md) |
| Python helper calls and FastAPI dependencies: `Call` edges to an ORM access | `python_calls.rs`, `python_calls/`, `routers/levels.rs` | [python-calls.md](python-calls.md) |
| Per-file cache for ORM access resolution, keyed on what each resolution read | `access_cache.rs`, `dependencies.rs` | [ADR-0014](../adr/ADR-0014-m10-scope-reconciliation.md) |

### What the resolver reads

The parser ([parser architecture](../architecture/parser.md)) supplies the
observations. On the client side, in TypeScript and TSX:

- the global `fetch(...)`, also as `window.fetch`, `globalThis.fetch` or
  `self.fetch`, but not a `fetch` the file declares, receives as a parameter or
  imports under that name, except from a Fetch API library such as
  `node-fetch` or `undici` (observed without the GET default);
- `.get`, `.post` and the other method calls on an object named `axios`,
  `client`, `http` or `api`, or on any name an import binds to axios's default
  or namespace export (`import Axios from 'axios'`);
- those methods on any other object, when the URL they are given starts with `/`,
  `http://` or `https://`. A call on something known to send no request, a `Map`
  or a router, is left out ([client-bases.md](client-bases.md#what-is-not-a-request));
- axios called as a function, `axios(url, config)`, under any import name, and
  an instance the same file creates, `service(url, config)`. An imported
  instance called with a URL first is not observed, because where the call is
  read nothing says the name is an instance; called with a config object,
  `request({ url })`, it is;
- a request configuration object whose `url` or `endpoint` key holds a path —
  the shape a generated OpenAPI client uses. A `path` key is deliberately not
  read, because frontend router tables use it. On an object of one of the names
  above, or an axios instance the file creates, the `url` may be relative,
  `api.request({ url: 'orders' })`, as in `api.get('orders')`; a `url` held in a
  variable is not read. Only a config-first call is
  read: a positional URL, literal or not, is never replaced by an object's
  `url` (`axios.post(url, data, config)`, `fetch(url, init)`, #173), and a
  `method` is the object's last effective value, or none when a later spread
  or a computed key may replace it (#174).

An Express- or Hono-style registration such as `app.get('/x', handler)` is
recognised only so that it is **not** mistaken for a client request; it is not
extracted as a route.

On the server side, in Python:

- FastAPI and Flask decorators with a literal path — `@app.get("/x")`,
  `@router.post(...)`, `@bp.route("/x", methods=[...])`,
  `@router.api_route("/x", methods=[...])`, with the path positional or
  passed as `path=` (Flask's `route`: `rule=`), and written as one literal or as
  adjacent ones (`"/api/a/" "b"`);
- Django URL-conf entries, `path(...)` and `re_path(...)`;
- routes added by a call, FastAPI's `router.add_api_route("/x", f)` and Flask's
  `app.add_url_rule("/x", view_func=f)`;
- any of these with a path written with constants, `@app.get(STATS)` or
  `path(f"{API}orders/", view)`, when the [constant evaluator](dynamic-urls.md)
  that reads client URLs knows all of them;
- `APIRouter(prefix=...)` declarations and `include_router(child, prefix=...)`
  mountings, which compose the path a route is actually served on;
- Flask's `Blueprint(..., url_prefix=...)` and `register_blueprint(child,
  url_prefix=...)`, which do the same by Flask's own rules;
- flask-restx's `Api(app, prefix=...)`, `Namespace(name, path=...)` and
  `add_namespace(child, path=...)`, whose routes are classes that define a
  function for each method they serve;
- Django mounts — `include(...)` of a module path, a list or a dotted name
  bound by an import, and a list spliced into `urlpatterns` (`*spread`, `+`,
  `+=`, `.extend()`) — which compose the path a URL-conf entry is served on
  ([urlconf.md](urlconf.md)). A mount is never a route.

### URLs are constructed, not written

```ts
const BASE = '/api/v1';
const url = `${BASE}/orders/${orderId}`;   // → /api/v1/orders/{unknown}
```

A restricted abstract interpretation evaluates each client URL into a symbolic
value, propagating constants through module scope and across files. A segment it
cannot determine stays `{unknown}`: aligned against a route parameter it can
still match, at a lower prior than a fully static match, and a client whose
leading prefix is unknown is refused rather than aligned by guesswork. An
environment variable is named and never read.

### Canonical routes, and matching

Server parameter dialects — `/orders/:id`, `/orders/{id}`, `/orders/<int:id>` —
share the shape `/orders/{*}`, and a path converter becomes a wildcard. A client
URL never declares a parameter. Matching compares a client's canonical route
against an index of served routes, requires at least one shared static segment,
and **produces no edge when the evidence is ambiguous**.

### Confidence

Each edge carries a confidence that is an **uncalibrated prior selected by
evidence class**, not a probability. The values, what selects them, and what M08
measured about them are set out in the writeup's
[confidence section](../writeup/technical-writeup.md#confidence-a-prior-chosen-by-evidence-class)
and [calibration section](../writeup/technical-writeup.md#3-calibration).

## Example output

One complete chain from the M07 corpus — Apache Airflow at its pinned commit
`9b43d6abc0fc` — from a generated client function to a database table:

```text
enqueueConnectionTest                  client function in the generated client
  │ HttpCall   0.98  route-matcher    at …/openapi-gen/requests/services.gen.ts:834
  ▼
enqueue_connection_test                handler
  │ OrmAccess  0.80  orm-resolution   at …/core_api/routes/public/connections.py:427
  ▼
ConnectionTestRequest                  model
  │ Queries    0.80  orm-resolution   at …/airflow/models/connection_test.py:82
  ▼
connection_test_request                table
```

Every edge, confidence and location above is a record in
[`benchmarks/m08/results/dataset.json`](../../benchmarks/m08/results/dataset.json),
produced by the accepted engine (`cartograph-m07`, `2514f77`) and labelled true by
M08's independent reader. The same chain, with the same confidences, is recorded
in [`benchmarks/acceptance/m07-acceptance-evaluation.json`](../../benchmarks/acceptance/m07-acceptance-evaluation.json).

## Known limitations

- **TypeScript, TSX and Python only.** No other language is parsed.
- **No JavaScript backends.** Express, Hono and similar route registrations are
  not extracted as routes. Of a Next.js route file only the path it serves is
  known, from its place, and a request to it is not linked to a Python route with
  the same path ([matching.md](matching.md#requests-that-the-front-end-answers),
  #325). What the file requests in turn is not joined to that request.
- **No OpenAPI confirmation.** A specification is not read as evidence, though
  the domain model has a provenance and prior reserved for it.
- **ORM: SQLAlchemy and Django only**, and only accesses that name the model
  inside a handler — `Model(...)`, `Model.objects.…`, `session.query(Model)`,
  `select(Model)`, `get_object_or_404(Model)` — or a class-based view's
  `queryset`, its own or inherited. An access made through a service or
  repository layer is not followed; raw SQL is not linked to models; SQLModel
  and other ORMs are not recognised ([orm.md](orm.md)).
- **Django `re_path` patterns** are recorded but not normalised, so they do not
  match. A request that one may take before the route it fits is refused
  ([matching.md](matching.md#a-route-that-was-not-read)). A `re_path` *mount* composes only when its pattern is an anchored
  literal (`^`, `^api/`).
- **Prefix composition follows named routers only.** An `include_router`
  whose parent or child Cartograph cannot follow to a router does not compose,
  and every router it may mount is refused rather than matched at its own
  path ([routers.md](routers.md)). A prefix applied by a project-local helper
  does not compose.
- **A URL-conf handler is followed to its declaration, not further.**
  `path("orders/", views.list_orders)` ends at `list_orders` in `views.py`,
  and `OrderView.as_view()` at the class ([urlconf.md](urlconf.md)). The
  methods a class-based view dispatches to are not joined to the class, and a
  wrapper call such as `login_required(views.orders)` names no handler.
- **DRF routers are not modelled.** `router.register(...)`, view sets,
  `@action` and `include(router.urls)` produce no route, so a request served
  only through a router is reported as having no matching route.
- **Deployment-time URL rewrites are not modelled.** The rewrites of
  `next.config.*` are read only to tell whether a request gets to a route file
  before them; a path is never rewritten. An axios `baseURL` is
  composed only when it is provable for the call: a literal (or no
  `baseURL`) on an instance created once with `axios.create(…)` and bound by
  `const`, which no module unsettles. The instance may be imported, under any
  name, through re-exports, a namespace import, a `tsconfig.json` path or a
  workspace package ([imports.md](imports.md)), and may be called itself,
  `request({ url })`, as well as through its methods (#246). A module unsettles it by
  writing its `defaults` base (`api.defaults.baseURL = …`, anywhere and under
  any condition), replacing, destructuring or passing on `defaults`, giving it
  an interceptor that may change where a request goes, or passing, storing,
  returning or destructuring the instance itself. A response interceptor
  changes nothing about the request. A request interceptor is read when it is
  written in place or declared in the same file, and leaves the base known when
  all it does with the config is read it, change something other than `url`,
  `baseURL`, `method`, `adapter` and the like, and give it back
  (`config.headers.Authorization = …; return config`). One that passes the
  config on, copies it to a name or gives back another object is not (#310).
  What a test file does (`path-test/1`, the rule of `--exclude-tests`) counts
  only for the requests in test files, unless the application imports that file. The config may be a `const` object literal, or spread one,
  of the same file or imported from another: its `baseURL` is used, and it has
  none when every entry can be read and none is a `baseURL`. A constant that
  any file writes to, passes on or copies to another name is not read, nor is
  one of a module that another file imports as a namespace. The base is also
  unknown for a base that is not a literal
  (`import.meta.env.VITE_API_URL`), a `baseURL` or a spread in the call's own
  config, a request through an alias (`const client = api`), a receiver
  imported from a project module that cannot be followed (a specifier that
  resolves to no analysed file, an unconfigured `@/` alias, a package of the
  repository whose source does not agree, an undeclared package name whose first
  segment is a directory of the project; #249), and, once any
  module unsettles the library (`axios.defaults.baseURL = …`,
  `axios.interceptors`, `axios` passed on), every request on the library and
  on instances created without a `baseURL` (#175). Such a request keeps the
  path it wrote behind an unknown prefix (`GET /{*}/api/orders`) and is
  refused as `ClientPrefixUnresolved` (#218). So is a request through a
  function, object or class that may pass the URL it is given to an instance
  with a base (`const request = config => service(config)`): the base may
  apply, and is not composed. A wrapper that sends the URL with `fetch` keeps
  its match, whatever else it does with an instance (signing out on a 401, or
  another method of the same object), unless it is an object from a module that
  imports axios itself: that may be an instance, and is refused. Where the code does not say what gets the
  URL, any instance it uses counts: what a function returns
  (`const api = createApi('/v2')`), or a URL the wrapper stores
  (`this.url = url`). The object may be a module (`import * as http`,
  `export * as http`), hold others (`clients.v2.get(url)`), or be given its
  value or a member later in its own file (`http.get = url =>
  service.get(url)`); a member that another file replaces is not seen. An
  imported or local instance called with something other
  than an object literal, `service(Object.assign({ url }, options))`, is
  refused as well, since the config may set another base. A wrapper is decided
  the same when it is reached through a call (`Api.getInstance().request({ url
  })`), `new`, a getter, either side of `??`, `||` or a conditional, a `const`
  in a function, destructured or not, or a field of the class making the
  request (`this.api.get(url)`). A wrapper held by a
  local assigned after its declaration, by a parameter, or by a field declared
  by a class it extends is not followed, and such a request keeps its match; an
  instance with a `baseURL` that is seen to reach one of these is, and the
  request is refused ([client-bases.md](client-bases.md)). One called with
  nothing that shows a URL, such as a parameter (`service(config)`) or
  `service(error.config)`, is not recorded as a request. An instance held
  below module scope, by a local or a class member (`this.http`), is never
  composed either; it is refused unless it is created without a `baseURL` and the file does not change or pass it on.
- **The project's own client is followed to see whether it changes the path**
  (#316). `api.get('/orders')` on an object or a class of the project is refused
  when its `get`, or a function that one calls, puts anything before the path
  that is not known to be nothing: `fetch(BASE + path)`, `new URL(path, BASE)`,
  `$fetch(path, { baseURL })`. The prefix is not composed, not even a literal
  one. Nothing are `''`, `/` and the page's own origin, also by way of a
  constant, imported or not, a field of the class, or a parameter whose default
  is one of them and that no call gives. What follows the path, its parameters
  and its slashes change nothing (`path.replace(':id', id)`,
  `path.replace(/\/?$/, '/')`).
  A function the path goes through is read, in any file: `fetch(this.buildUrl(path))`
  is sent to the path when `buildUrl` gives it back with nothing before it. One
  that cannot be read, a package's, counts as changing it, but for `String`,
  `encodeURI`, `withQuery`, `generatePath` and `stringifyUrl`. A client whose own
  function cannot be found keeps its match: a parameter, a hook's result, or a
  function that a call makes, `{ get: make('/v2') }`.
- **Other clients' bases are read where the client can be followed.** The base
  of an httpx, aiohttp, openapi-fetch, ky, got or wretch client is composed
  when it is a literal, and the request refused when it is not. A client that
  cannot be followed to what built it is read as if it had no base (#247,
  #248; [client-bases.md](client-bases.md)).
- **Bounded traversal.** Call following stops after four hops (`MAX_CALL_HOPS`),
  and re-export following after four (`MAX_REEXPORT_HOPS`).
- **A client URL with an absolute host never matches**, whether the call or its
  client's base names the host, even when it addresses this service, and two
  services in one repository declaring the same route are reported as ambiguous
  rather than told apart.
- **Resolution is syntactic and import-based.** No language server is
  consulted.

The findings measured on real repositories, including those still unsolved, are
in the [technical writeup](../writeup/technical-writeup.md#failures) and
[m07-remediation.md](../benchmarks/m07-remediation.md).
