# Canonical route normalisation (M03)

Implemented in [`cartograph-resolver`](../../crates/cartograph-resolver/).
Turns one observation into one canonical form:

```
RouteObservation   ─┐
                    ├─► normalize ─► CanonicalRoute
HttpCallObservation ─┘
```

## The boundary

```
M03 (this page):  raw observation ─► canonical representation
M04 (not built):  client call + backend route ─► MATCH ─► evidenced edge
```

Canonicalisation is **per-observation**. A `CanonicalRoute` never references
another observation — it has exactly five fields (`path`, `methods`, `status`,
`notes`, `provenance`), none of which can name a counterpart. Nothing in M03
compares two observations, decides they describe the same endpoint, attaches
confidence, or produces an edge.

Two structural helpers exist because M04 will need them:
`CanonicalRoute::same_shape` and `compatible_method`. They answer *"could these
be comparable?"* — a question about two shapes. They are not matches: two
unrelated services can declare `/orders/{id}` and share a shape. Deciding a
client call reaches a particular route needs mount prefixes, base URLs and
evidence that M03 neither has nor seeks.

## The distinction that governs the model

| Source | Segment | Why |
|---|---|---|
| `/orders/123` | `Static("123")` | A value. Nothing about a numeric segment says it is an identifier. |
| `/orders/{id}` | `Parameter { name: "id" }` | The **syntax** declared a parameter. |
| `` /orders/${orderId} `` | `Dynamic { source: "orderId" }` | A substituted value this analysis does not know. |

`Parameter` and `Dynamic` stay distinct deliberately. "This position accepts
anything" (server) and "I am supplying an unknown value" (client) are different
facts; flattening them would destroy evidence M04 needs.

## Supported dialects

| Dialect | Example | Result |
|---|---|---|
| Colon | `/orders/:id` | `Parameter { name: id }` |
| Curly | `/orders/{id}` | `Parameter { name: id }` |
| Curly + converter | `/orders/{id:int}` | `Parameter { name: id, constraint: int }` |
| Angle | `/orders/<id>` | `Parameter { name: id }` |
| Angle + converter | `/orders/<int:id>`, `<uuid:id>`, `<slug:s>` | `Parameter { name, constraint }` |
| Path converter | `/files/<path:rest>`, `/files/{rest:path}` | `Wildcard { name: rest }` |
| Star | `/files/*`, `/files/**` | `Wildcard` |
| Template | `` `${BASE}/orders/${id}` `` | `Dynamic` segments, status `Partial` |

Converter order differs by framework — Flask and Django write
`<converter:name>`, Starlette writes `{name:converter}` — and both are read
correctly. Converters are preserved. Matching interprets two: a call
is never joined to an `int` or `uuid` parameter that faces a literal with no
digit in it (a placeholder such as `{id}` is not such a literal), because
Django, Starlette and Flask all match `int` against digits only
([matching.md](matching.md)). Every other converter is recorded, not used to
validate anything.

All parameter dialects share the shape `/orders/{*}`, which is the form the
specification writes.

**Client URLs do not recognise parameter syntax.** A client fetching a literal
`/orders/:id` is requesting that text; it is not declaring a parameter.

## Normalisation rules

**Methods.** Case-insensitive (`get`/`GET`/`Get` → GET), deduplicated, ordered
deterministically so declaration order cannot change the canonical form. A
missing method is `Methods::Unknown` — **never defaulted to GET**. Flask's
`@app.route("/x")` does accept GET at runtime, but that is framework semantics,
which is inference and belongs to a later milestone with evidence attached. A
flask-restx `Resource` states its methods by the functions it defines, `def get`
and `def post` ([routers.md](routers.md#flask-restx)), so those are read, not
inferred.

**Trailing slashes** are preserved, not collapsed. `/orders` and `/orders/`
produce different canonical paths, and `shape()` renders the difference.
Frameworks disagree about whether they are one route; M04 decides, and M03 must
not destroy the evidence needed to decide. M04 uses it to choose between two
routes that differ only by the slash ([matching](matching.md)).

**URLs are decomposed.** `https://example.com/api/orders?x=1#f` yields scheme
`https`, authority `example.com`, segments `api`/`orders`, query `x=1`,
fragment `f`. The scheme is lowercased; the authority is not otherwise
rewritten. Query and fragment are metadata and **never become segments** —
query parameter names are not path parameters.

**A client URL that begins with two slashes names a host.** `//two.example/orders`
is a network-path reference: from `https://app.example/` it requests
`https://two.example/orders`. It yields authority `two.example`, no scheme, and
segment `orders`, and renders as `//two.example/orders`. A browser resolving
against an http(s) page reads `\` as `/` and skips any run of them, so
`///host/x`, `/\host/x` and `\\host/x` name a host too. A route declaration is a
path its router serves, so there leading slashes stay repeated slashes.

**A client URL with no path is page-relative.** `''`, `?page=2` and `#top`
resolve against the page that issues them (`?page=2` from `/orders/` requests
`/orders/?page=2`), which the source does not say, so they are `Unsupported`
rather than the root path `/`. A route declaration's empty path (Django's
`path("", …)`) is the router's root and stays `/`.

**A client URL with a dot segment is not resolved.** A client resolves `.` and
`..` before it sends the request: `./orders` and `../orders` against the page
that issues them, `/a/../orders` to `/orders`. Compared as written, the dots
are a segment a parameter route would bind, so a client URL with one
(including `%2e` for a dot and `\` for a slash, as a browser reads them) is `Unsupported`. Names that
merely contain dots, `.well-known` or `v1.2`, are ordinary segments. A URL
naming a host keeps that refusal, and a route declaration is not affected.

**A client URL with no leading `/` is page-relative.** `fetch('orders')` is
`fetch('./orders')`: from `/shop/cart` it requests `/shop/orders`. It is
`Unsupported`, not `/orders` (#265). The question is asked once the client's
base is in front: `api.get('orders')` on an instance whose base is `/api` or
`/` is `/api/orders` or `/orders`. A page's `<base href="/">` makes such a URL
start at the root; it is not read, so there the call is refused although it
would match. Python has no page: Starlette's `TestClient` and Flask's test client
serve `orders` from the root, so there it stays `/orders`. A route declaration is not
affected.

**Percent-encoding is preserved, not decoded.** `%2F` is an encoded slash;
decoding it would invent a segment boundary the source never contained.

**Repeated slashes** produce empty segments, which are dropped with an
`EmptySegmentsDropped` note — collapsed, but recorded rather than hidden.

**Templates** are consumed structurally, never evaluated. A substitution
becomes one `Dynamic` segment; one glued to adjacent text (`` /v${major}/x ``)
makes that whole segment unknown rather than inventing a value. A *leading*
substitution adds `TemplatePrefixUnknown`, because `` `${BASE}/orders` `` is
not `/orders`. Resolving `BASE` is M05's constant propagation, which reads the
[paths of routes](dynamic-urls.md#paths-of-routes) too.

## Unsupported cases

| Case | Status | Behaviour |
|---|---|---|
| Django `re_path` regex | `Unsupported` | Not interpreted; raw pattern retained, no structure asserted. Matching [tests it](matching.md#a-route-that-was-not-read) to refuse a request it may take |
| Dynamic path (`url`, `'/' + param`) | `Unsupported` | Not interpreted; raw source retained |
| Client URL with no path (`''`, `?page=2`, `#top`) | `Unsupported` | Not rooted at `/`; query and fragment retained |
| Client URL with a dot segment (`./orders`, `/a/../orders`) | `Unsupported` | Dots not resolved; segments retained as written |

Building a regex-to-route compiler is out of scope, and a wrong structural
reading is worse than none. The product prefers **"cannot safely normalise"**
over "probably this route". An `Unsupported` route shares a shape with nothing,
including itself — there is no structure to compare.

## Normalisation status and notes

`Exact` (everything determined) · `Partial` (shape known, some positions
unknown) · `Unsupported` (no structure asserted).

Notes describe **the transformation** — `QuerySeparated`,
`TemplatePrefixUnknown`, `RegexNotInterpreted` and so on. They are not
confidence: confidence attaches to edges, and M03 produces none. One note
describes composition rather than transformation: `MountPrefixUnknown` marks a
Django URL-conf entry not known to be served where it is placed, so no request
is joined to it ([urlconf.md](urlconf.md)), and a route on a router whose prefix
is not known ([routers.md](routers.md)).

## Provenance

Every canonical route retains its observation kind (client call vs route
declaration), language, repository-relative file, span, raw path and handler.
M04 needs this to *explain* a match rather than assert one, and the interface
needs it so clicking an eventual edge shows the original source position.

## Known limitations

- Route mount prefixes (`APIRouter(prefix=…)`, Flask blueprint and flask-restx prefixes,
  Django `include()`) are not applied here. They are composed into the declared
  path before it is normalised: see [router prefix composition](routers.md) and
  [Django URL confs](urlconf.md).
- No relative-path resolution against a base URL; that is M05's work.
- Regex patterns that *could* be read structurally (a bare `^orders/$`) are
  still refused, because the detector is deliberately generous.
