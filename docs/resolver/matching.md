# Cross-language route matching (M04)

Implemented in [`cartograph-resolver`](../../crates/cartograph-resolver/)
(`matching.rs`, `edge.rs`). The first stage permitted to relate **two**
observations, and the first to create a semantic edge.

```
client canonical route ─┐
                        ├─► candidates ─► compatibility ─► classify ─► EDGE
backend route index ────┘
```

## Candidate generation

Comparing every client call against every route is quadratic. Routes are
bucketed by **segment count** — the cheapest property that must agree for any
non-wildcard match — with wildcard routes held separately and consulted for
every query, since their length varies.

Method is deliberately **not** an index key: an undeclared method on either
side is compatible with everything, so indexing on it would silently drop valid
candidates.

Only route *declarations* are indexed, and only ones that canonicalised. A
client call can never enter the index (two client calls must never "match" each
other), and an uninterpreted regex offers no structure to compare.

## Compatibility rules

### Method

| Client | Server | Result |
|---|---|---|
| POST | POST | `Exact` |
| POST | GET | `Incompatible` — not a weak candidate, not a candidate |
| POST | GET, POST | `Exact` (within the declared set) |
| undeclared | POST | `ClientUnknown` — candidate, never exact |
| POST | undeclared | `ServerUnknown` — candidate, never exact |
| undeclared | undeclared | `BothUnknown` — candidate, never exact |

**An undeclared method is never read as GET.** Flask's `@app.route("/x")` does
accept GET at runtime, but that is framework semantics — inference, not
observation. It excludes nothing, so it weakens the claim rather than
constraining it.

A string passed to the global fetch (bare, or as `window.fetch`,
`globalThis.fetch` or `self.fetch`) with no method option rules out
a route declared only for a non-GET method. Its method hint remains unknown.
Dynamic options or a spread cannot prove that a method was omitted. The string
need not be written in the call: a constant, or a chain, whose value starts with
known text is one (#343). An argument of which no text is known may be a
`Request` that states a method, so it rules out nothing.

### Path

Compared **client-to-server**; the direction is not symmetric.

| Client segment | Server segment | Result |
|---|---|---|
| `Static` | `Static` | must be **exactly equal**, else incompatible |
| `Static` | `Parameter` | `ParameterBound` — a concrete value into a declared parameter |
| `Dynamic` | `Parameter` | `VariableAligned` — aligned, value undetermined |
| `Dynamic` | `Static` | `VariableAligned` — possible, **unverified**: kept as a candidate, classified `Ambiguous`, never an edge |
| anything | trailing `Wildcard` | `WildcardSuffix` — consumes ≥1 remaining segment |

An unknown client value is never taken to equal a server literal. Being the
only literal route the index holds is not evidence, because the alternatives are
the routes it cannot see: on the 2026-10-30 corpus, Paperless-ngx's
`f"/api/{endpoint}/"` over `correspondents`, `tags` and `document_types`
matched `/api/token/`, and every other such match rested on a loop variable, a
test parameter or an enum-typed field.

**A call no route's `int` converter could accept is never joined to one.**
Django and Starlette match `int` against `[0-9]+`, and Flask against `\d+`, so
none of them routes `/api/part/sale-price/` to `<int:pk>/`. A route is refused
for a call when an `int` parameter faces a literal segment with **no ASCII
digit in it**. When every candidate is refused, the call is `NoMatch`, with no
candidate. When the best candidate is refused and the call would otherwise be
`Exact` or `Strong`, it is `Ambiguous`, candidates kept. Without this,
composing InvenTree's part API under `api/part/` (issue #122) drew five false
edges from its tests' `sale-price` calls, which its own `moved_path` helper
serves, to `PartDetail`.

- **It never promotes a rival.** A refused route is not removed: the result
  is what it would be without the rule, or no edge at all. Removing
  `<int:pk>/` from a tie with `<str:name>/` would leave `<str:name>/` alone,
  but the framework may serve the path with a route declared earlier that the
  index does not hold, such as a `re_path` or a `<path:>`.
- **Only a literal with no digit is judged.** `5.json` is served by the
  `<int:pk><format>` variant DRF's `format_suffix_patterns` adds, which the
  index does not hold, and `2024-05` may face `<int:year>-<int:month>`, a
  segment of two converters read as one `int` parameter. Both keep the result
  they had.
- **A placeholder is not a literal.** Generated API clients (openapi-fetch,
  openapi-typescript-codegen, hey-api, zodios) send the path template, `{id}`
  or `:id`, and fill it in at run time. A segment holding `{` or `<`, or
  starting with `:`, is never judged.
- **Only a bare `int` is interpreted.** `uuid`, `slug`, `path`, `str`, and an
  `int` with arguments (`<int(signed=True):x>`) are preserved, not
  interpreted. Flask's `\d+` also accepts digits outside ASCII, which a client
  URL in source code does not use.

Segment counts must agree unless the route ends in a wildcard. A wildcard
anywhere but the tail is refused rather than given an invented rule. A client
can never declare a parameter, so that shape is refused too.

### Discriminating evidence

**A candidate must share at least one static segment** (the root path `/`
discriminates by equality).

This rule came from running the matcher over real repositories, not from
reasoning about it:

- A bare catch-all `/{path:path}` in one Flask test module was matching client
  calls from **every other module** — 138 false edges from a single route.
- `GET /user_id` matched `GET /{name}` declared in an unrelated module.

Both share zero static segments. A route made entirely of variable positions
accepts a whole class of paths, so aligning with it says nothing about *this*
call. Such candidates are kept and visible, but classified `Ambiguous` and
never accepted. The cost is a false negative on genuinely-parameterised root
routes (a URL shortener's `GET /{code}`); the project prefers that to a false
join.

## Classification and acceptance

| Status | Meaning | Edge? |
|---|---|---|
| `Exact` | One candidate; exact method; every position determined | **yes** |
| `Strong` | One candidate; compatible, something undetermined | **yes** |
| `Ambiguous` | Several equally-plausible candidates, or no discriminating evidence | **no** |
| `NoMatch` | No compatible route | no |
| `Unsupported` | Client not comparable, or not known to be a request, or the one route it would be joined to is not known to be served where it is placed, or the front end answers the request itself | no |

**Candidates are ranked by path specificity first, then by prior.** A path
equal at every position outranks a parameter bound to a value, which outranks an
alignment with an unknown value, which outranks a wildcard tail. Only among
equally specific candidates does method evidence rank. A router dispatches on
the path: Werkzeug ranks Flask rules this way, and Starlette and Django serve a
static route only when it is declared before the parameter route that would
otherwise capture it. Before 2026-11-01 the prior alone ranked, so a static
route with no declared method (0.98 × 0.8) lost to a parameter route with one
(0.90), and Flask's `GET /orders/latest` was joined to `/orders/<order_id>`.
A tie means equal specificity *and* equal prior.

**A trailing slash separates routes that differ only by it.** When two
candidates are declared in the same file with the same methods and the same
segments, and only one of them ends in `/` as the client's URL does, the other
is set aside: it is ranked after its twin and does not count toward a tie.
FastAPI, Django and Flask all dispatch `/api/items/` to the route declared with
the slash and `/api/items` to the one without it, and stacking
`@router.get("")` on `@router.get("/")` is a common way to serve both; before
2026-12-15 every call to such an endpoint was `Ambiguous` (#200). Routes in
other files may belong to other services, and routes that differ in method or
parameter name are different declarations, so those still tie. The slash only
orders candidates that already exist: it never adds one, and a lone route whose
slash differs from the client's still matches as before.

**Ambiguity produces no edge.** Several plausible routes is an unanswered
question, and an edge is an answer; choosing arbitrarily would make every
downstream confidence number inherit a guess. The candidate set is retained so
a human — or a later milestone with more evidence — can decide.

The text output of `match` states why a result is `Ambiguous` (#220). Only a
tie reads "N equally plausible routes", and N counts the tied routes alone;
when weaker candidates are listed beside them it adds "of M candidates".
Otherwise it says there is no discriminating evidence (an unknown client value
would have to equal a literal route segment, or the best route shares no static
segment with the call), or that the best route's `int` converter does not
accept the literal while a rival route remains. The `--json` output is
unchanged: each candidate's `reasons` already carries this.

Clients are refused outright when:

| Reason | Why |
|---|---|
| `ClientPathNotCanonical` | A dynamic expression or regex; no structure to compare. This includes a URL of which no text is determined: a variable whose value is not read (`axios.get(url)`, `row.url`) or a call Cartograph does not follow (`apiUrl(endpoint)`, where `apiUrl` has more than one `return` and `endpoint` is not a string-enum member; see [dynamic-urls.md](dynamic-urls.md#helpers-that-build-an-address)). `normalize` notes these `dynamic-path-not-interpreted`, and the text output of `match` names the expression. It also includes a URL with no path (`''`, `?page=2`, `#top`), which resolves against the page that issues it rather than `/`; the text output of `match` says the URL has no path. And it includes a URL with a `.` or `..` segment (`./orders`, `/a/../orders`), which the client resolves before sending; the text output of `match` names the segment. So does a URL with no leading `/` (`orders`, `api/orders`), which resolves against the page in the same way (#265); the text output of `match` says so. In Python, where there is no page, `orders` is read as `/orders` |
| `ClientPrefixUnresolved` | `` `${BASE}/orders` ``, or `BASE + "/orders"` where the leading identifier or property is unknown — text after an unknown leading part is known, so the path's own length is unknown and no alignment is safe. A chain led by anything else (`buildBase() + "/orders"`, unless what `buildBase` gives is read) is not read as a chain and is `ClientPathNotCanonical`. **M05's constant propagation unlocks these**. Also a written path sent on an axios `baseURL` that is not known for the call — not a literal, or an instance some module may change (#175) or reached through a wrapper, a factory or an import that cannot be followed (#246, #249): it prints behind an unknown prefix (`GET /{*}/api/orders`), `normalize` notes it `axios-base-unresolved`, and the text output of `match` says the base was not resolved (#218). So is a path sent on any other client whose base is not known, which `normalize` does not note ([client-bases.md](client-bases.md)), or through the project's own client when that puts something before it ([README](README.md#known-limitations), #316) |
| `ClientTargetsAbsoluteHost` | `https://api.stripe.com/...` is not evidence about this repository's service. Nor is `/v1/charges` on a client whose base is that host ([client-bases.md](client-bases.md)). Nor is a network-path URL, `//two.example/orders`, which keeps the page's scheme but names its own host |

A call is also refused **after ranking**, with `RoutePrefixUnknown`, when its
best candidate carries `MountPrefixUnknown` and the result would otherwise be
`Exact` or `Strong`: a Django URL-conf entry not known to be served where it is
placed ([urlconf.md](urlconf.md)). Such a route still counts as a rival. When
it ranks first, the less specific route behind it is not promoted into an edge;
when it ties, the result stays `Ambiguous`; when a known route outranks it, that
route is joined as before. Refusing after classification can only ever remove
an edge. The candidates are kept, as the evidence for the refusal.

The same refusal applies to unresolved [router mounts](routers.md).

A call whose URL is in an object given to a function that nothing shows to send
requests is refused after ranking too, with `SenderUnknown`, whenever a route
fits it, an ambiguous one included (#300): `analytics.track({ url:
'/api/orders' })` may name the address without calling it
([client-tracing.md](client-tracing.md#what-is-recorded)). The candidates are
kept. A URL that fits no route stays `NoMatch`.

### Requests that the front end answers

A page of a Next.js application sends `fetch('/api/orders')` to the application
itself. When the application has a route file for the path, that file answers, and
the Python route with the same path is not reached by the request. Such a request
is refused after ranking with `ServedByFrontEnd` (#325), also only where it would
otherwise be `Exact` or `Strong`. The candidates are kept, and the text of `match`
names the file; its `--json`, whose shape is fixed, gives the reason only. `blast`
lists the request as refused, because the file may pass it on; what the file
requests in turn is not joined to it.

- **The application** is the nearest directory above the file with a
  `package.json` or a `next.config.*`, when that `package.json` depends on `next`
  or a `next.config.*` is there. The file with the request and the route file have
  to be in the same one.
- **A route file** is `app/**/route` or `pages/api/**`, also under `src/`, ending
  in `.ts`, `.tsx`, `.js` or `.jsx`. Only its place is read: `(group)` and `@slot`
  are not in the path, `[id]` takes any value, and a directory `_private` or
  `(.)intercepted` serves nothing. What it exports does not count, because Next.js
  answers another method with 405 and does not pass it on.
- **A catch-all is no evidence.** `app/api/[...path]/route.ts` is how an
  application passes every request on to another server. Neither is a `[resource]`
  where the Python route has a fixed segment, nor a fixed segment where the
  request has an unknown value.
- **Rewrites in `next.config.*` may come first**: those in `beforeFiles` before
  every route file, any other before one with a `[param]`. A request that one may
  take keeps its link. The configuration is searched for each `source` and not
  run, so a `source` of `headers()` or `redirects()` counts as well when the file
  has rewrites, and rewrites with no `source` in the file are taken to cover every
  path.
- **Nothing is refused** with a `basePath` that is a literal and not empty, or with
  a configuration that cannot be read or that takes something from another file of
  the project (`require("./rewrites")`, `export { default } from "../next.shared"`),
  because the rewrites or the `basePath` may be there. A module called `env` and
  `package.json` do not count, nor does an import that binds nothing.
- **A generated client is given its server's address apart from the path.** A
  request described after another argument, `request(OpenAPI, { url })`, is not
  refused, because it may go to Python directly.
- A request in a route file, and one of Python code, is never refused by this rule.

## Confidence

Uncalibrated **priors** from the specification's ladder, not measurements.

| Evidence | Prior |
|---|---|
| Exact method + every segment static and equal | 0.98 |
| Exact method + parameters bound to concrete values | 0.90 |
| Exact method + a position undetermined | 0.80 |
| Exact method + matched only via a trailing wildcard | 0.65 |
| Any of the above with an undeclared method | × 0.8 |

An edge marked 0.98 is **not yet** known to be correct 98% of the time.
Establishing that is M08, which fits these against CrossStack-Bench and
publishes a reliability diagram and expected calibration error. No accuracy
claim rests on them before then. The *ordering* is meaningful and enforced by
test.

## Evidence and provenance

Every accepted edge carries provenance `route-matcher` — deterministic static
matching. Not `lsp-symbol-resolution`: no language server was consulted. Not
`model-inference`: no model was consulted, and none ever will be (RULE 007).

The evidence string names both sides, both canonical forms, the backend file
and line, the handler, and the rules that fired:

```
POST /api/orders matched POST /api/orders at api/orders.py:6 (create_order);
exact HTTP method; every path segment static and equal
```

It never contains source text (RULE 015).

## Edge construction

- **Source**: the `Function` node of the function the call sits inside, as
  the parser names it ([client tracing](client-tracing.md)); a `File` node for
  the client file when no function is named, such as a call at module scope.
  Either way the precise position is the edge's own `location`, which is how
  the specification writes a client endpoint (`CheckoutButton.tsx:34`).
- **Target**: a `Function` node named after the route's handler when M02
  extracted one — the decorated function, read syntactically. Otherwise a
  `Route` node, so the limitation is visible in the graph rather than hidden.

The domain model refuses an edge without confidence, provenance, evidence and
a location, so an unexplainable edge cannot be constructed.

## Known limitations

- **A mount prefix that cannot be read refuses the route.** `APIRouter(prefix=…)`,
  Flask blueprint prefixes and Django `include()` are composed before matching,
  by the rules in [router prefix composition](routers.md) and
  [Django URL confs](urlconf.md). A route whose prefix is not a literal, or
  whose mount cannot be followed, is a candidate only.
- **No same-service scoping.** Two services in one monorepo declaring the same
  route are correctly reported as ambiguous, but Cartograph cannot yet tell
  that a client belongs to one of them.
- **What a front end serves is known for Next.js route files only.** The routes of
  Express, Remix, SvelteKit or Nuxt, a Next.js page at the path of a Python route,
  and what `middleware.ts` does are not looked at, so a request that one of them
  answers is still joined to a Python route with the same path. So is one in a
  package that several applications may use (`packages/client`, `libs/`), one to a
  catch-all file, and one that a `fallback` rewrite would take only after a
  `[param]` file.
- **A request whose base is set out of sight is taken for one to the front end.**
  When a client of a package, of the project or generated code sends to an address
  that is not seen, `this.httpRequest.request({ url })` or a client of a `@hey-api`
  package for example, and a route file has the path, the request is refused,
  although it may go to Python directly. This holds in the browser and on the
  server's side of the application.
- **Not all of a Next.js configuration is seen.** Rewrites or a `basePath` that a
  package adds to it are missed, so a request that they send to Python is refused
  when a route file has its path. `pageExtensions` is not read.
- **Test-client calls are matched like any other**, because syntactically they
  are HTTP requests.
- **A client's absolute URL never matches**, whether the call wrote it or the
  client's base makes it one, even when it addresses this service, because no
  observation establishes the deployment host.
- **No OpenAPI confirmation yet.** The milestone definition names it as
  authoritative evidence; it is deferred with the route-matching core delivered
  first, and is the natural next addition to this stage.
