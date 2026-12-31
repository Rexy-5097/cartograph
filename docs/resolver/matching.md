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

**A route only tests declare does not compete for a request of the application.**
`@app.get("/users/me")` in `main.py` and again on the small application of
`tests/test_auth.py` made every call `Ambiguous`, and a test's `/users/me` was
taken before the application's `/users/{user_id}` (#343). Such a route is now
left out when a route of the application fits as well and shares a written
segment with the request. It keeps its calls when no other route fits, and
requests written in a test see every route, as before. A file counts as a
test's by its name (a folder `test`, `tests` or `__tests__`, `test_*.py`,
`*_test.py`, `*_tests.py`, `tests.py`, `conftest.py`) and only when no import or
`include("…")` of the application leads to it: the folder `tests` of a project
about examinations is a part of the application.

**A Flask rule that names no view gives way to the route that has one.**
`app.add_url_rule("/", endpoint="index")` beside the blueprint's
`@bp.route("/")` gives the page a second name for `url_for`. It is left out when
another route that fits the request is declared for the same path, with or
without the slash at the end. Where there is none it is a route like any other,
and the edge ends at the route, since the view is not looked up by its endpoint.
A rule with `build_only=True` takes no requests and is no route.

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
observation. The route still counts as one that states no method, and the claim
is weaker for it.

**What the framework says of such a route only rules requests out (#343):**

- A function under `@app.route("/x")` or `@router.api_route("/x")`, or given to
  `add_url_rule` or `add_api_route`, serves `GET` when it is given no methods.
  This is used for an object of a class imported from Flask, Quart or FastAPI,
  and not for a function whose `methods` are set (`index.methods = […]`). A
  request with another method goes on to the next route that fits, as it does
  there: beside `@app.route("/orders/<id>", methods=["DELETE"])`, a `DELETE` of
  `/orders/latest` is that route's.
- A Django view under `@require_GET`, `@require_POST`, `@require_safe`,
  `@require_http_methods([…])` or Django REST Framework's `@api_view([…])` serves
  the methods these let through. For any other the call is `NoMatch`: Django has
  chosen the view by then and answers with an error.
- A class-based view of Django, Django REST Framework or Flask serves the methods
  that it and its bases define, when all of them are known: see
  [which methods a class serves](urlconf.md#which-methods-a-class-serves). A
  `POST` to a Django `ListView` is `NoMatch`. In Flask it goes on to the next
  route that fits.

`HEAD` goes where `GET` does, and `OPTIONS` is never ruled out. Methods that are
stated and not read (`methods=NAMES`, `**options`) rule nothing out. Nor does
a class under a route decorator, unless it is a [Flask-RESTX](routers.md)
resource. Nor does a route on an object whose class is derived from the
frameworks'.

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

**A call no route's `int` or `uuid` converter could accept is never joined to
one.**
Django and Starlette match `int` against `[0-9]+`, and Flask against `\d+`, so
none of them routes `/api/part/sale-price/` to `<int:pk>/`. A route is refused
for a call when an `int` parameter faces a literal segment with **no ASCII
digit in it**, and when a `uuid` parameter faces such a segment of fewer than
32 characters. When every candidate is refused, the call is `NoMatch`, with no
candidate. Without this,
composing InvenTree's part API under `api/part/` (issue #122) drew five false
edges from its tests' `sale-price` calls, which its own `moved_path` helper
serves, to `PartDetail`.

- **The other route takes the call** (#343). Beside `<int:pk>/`, a request to
  `/users/me/` is one for `<slug:name>/`. A `re_path` that may take it first is
  [asked](#a-route-that-was-not-read). A route that ends in a wildcard is not
  promoted: when nothing else is left the call is `Ambiguous`, candidates kept.
- **Only a literal with no digit is judged.** `5.json` is served by the
  `<int:pk><format>` variant DRF's `format_suffix_patterns` adds, which the
  index does not hold, and `2024-05` may face `<int:year>-<int:month>`, a
  segment of two converters read as one `int` parameter. Both keep the result
  they had.
- **A placeholder is not a literal.** Generated API clients (openapi-fetch,
  openapi-typescript-codegen, hey-api, zodios) send the path template, `{id}`
  or `:id`, and fill it in at run time. A segment holding `{` or `<`, or
  starting with `:`, is never judged.
- **Only a bare `int` or `uuid` is interpreted.** `slug`, `path`, `str`, and an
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
| `Unsupported` | Client not comparable, or not known to be a request, or the one route it would be joined to is not known to be served where it is placed, or a route that was not read may take the request first, or the front end answers the request itself | no |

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

**In Django and FastAPI the route that is declared first takes the request**
(#343), and where that is known it decides instead: with
`@app.get("/users/{user_id}")` above `@app.get("/users/me")`, `/users/me` is
served by the first, and with `<int:pk>/` above `<slug:name>/`, `/users/7/` is.
The candidate then has the reason `DeclaredFirst`, and the others stay listed.
All of this has to hold:

- the order is known, as [below](#a-route-that-was-not-read), against every other
  candidate;
- the request is written in full, and the route is certain to take it: it is not
  in an `if`, its parameters have no converter, or `str`, `int` or `slug` with a
  value that fits, and it ends in a slash when the request does;
- in FastAPI both state the same method, or the route serves `GET` and the
  request is a `fetch` given only an address. Django chooses by the path alone;
- no other candidate is declared for the same paths: that is more likely the
  other branch of an `if`.

Flask goes by the path, whatever the order, so nothing changes there. An
annotation (`user_id: int`) does not change which route is taken.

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
When the best route's prefix is a default and a proved route fits too, it says that.
Otherwise it says there is no discriminating evidence (an unknown client value
would have to equal a literal route segment, or the best route shares no static
segment with the call), or that the best route's converter does not
accept the literal while a route with a wildcard remains. The `--json` output is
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

**A route whose prefix is only a default** (#328,
[ADR-0026](../adr/ADR-0026-a-stated-default-is-linked-at-lower-confidence.md)) is
linked as `Strong`, never as `Exact`, with the reason `PrefixIsADefault` and at half
the confidence. The candidates are ranked by how they fit, without that factor. When
the best one rests on a default and a route whose prefix is fixed fits too, the
result is `Ambiguous`, also when the first is more specific or declared first: were
the setting changed, the other would take the request. A proved route that is itself
the best match is linked as before. A route that shares no static segment, such as
the page of a single-page application, is no rival here.

A call whose URL is in an object given to a function that nothing shows to send
requests is refused after ranking too, with `SenderUnknown`, whenever a route
fits it, an ambiguous one included (#300): `analytics.track({ url:
'/api/orders' })` may name the address without calling it
([client-tracing.md](client-tracing.md#what-is-recorded)). The candidates are
kept. A URL that fits no route stays `NoMatch`.

### A route that was not read

`UnreadRouteMayServe` (#323) refuses a call that would be `Exact` or `Strong`
when a route whose path Cartograph does not read may take the request first:

```python
re_path(r"^api/orders/(?:stats|summary)/$", views.order_stats),
path("api/orders/<str:number>/", views.order_detail),
```

`/api/orders/stats/` fits the second entry, and Django serves it by the first.
Such a route is a `re_path` pattern, or a path with a part whose value is not
known, `f"/api/orders/{settings.STATS}"`. The text output and `unread_route` in
`--json` name it. One unread route must not take the links of a project away, so
all of this has to hold:

- **It is not known to stand behind the route that fits.** Django and FastAPI
  serve a request by the first route that fits, in the order of the list or of
  the decorators, and an `include` stands for all that it brings. The order is
  known within one list, one module and one function. Of several decorators on
  one function the lowest comes first. A list put together by a call, `insert`,
  or a list put in front of another leaves it unknown, and so does putting a list
  into another order in its own module (`urlpatterns.sort(…)`, `reverse()`,
  `sorted(…)`, `reversed(…)`). A slice such as `urlpatterns[::-1]` is not seen.
  Flask does not go by the order at all.
- **It serves the request's method, is not declared for tests only, belongs to
  no other application, and has another handler.**
- **Its path fits.** A pattern is tested on the path, without and with the slash
  that Django adds. An unknown part of the request, `${id}`, is tried as a
  number, a year, a word, a code, a slug and two forms of id. Lookarounds,
  flags, back references and `\b` are not understood, and then it only may fit.
- **When it only may fit, or the order is not known, what is written of it says
  as much as the route that fits.** Its text before the first unknown part has
  to cover as many segments as are written in both the request and that route,
  the request has to be written in full and bind a parameter, and what follows
  must hold no digit. So `^(?!api/).*$`, `settings.HEALTH_URL` and
  `f"/api/{X}"` take no request to `/api/orders/<str:number>/`, and
  `/api/orders/7` is still linked beside `f"/api/orders/{X}"`.

Not seen, so that a link may be drawn past them: the routes of a Django REST
Framework router (`include(router.urls)`, #320), the old `url(r"^…")`, and a
parameter within a segment (`{name}.pdf`), which is read as text.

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
| Any of the above when the route's prefix is [the default of a setting](routers.md#a-prefix-that-is-a-default) | × 0.5 |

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
