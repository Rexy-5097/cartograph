# Client base URLs

`client.get("/user")` says where on the server a request goes, not which
server. A client built as `httpx.Client(base_url="https://api.github.com")`
sends it to GitHub, and one built as `createClient({ baseUrl: "/api/v1" })`
sends `/users` to `/api/v1/users`. Cartograph follows the receiver of each
request to what built it and reads the base there (#247, #248).

Axios instances have rules of their own, which are asked first, in
[Known limitations](README.md#known-limitations): their base can be changed
through `defaults`, so every module that touches the instance is read.

## What is not a request

`cache.get("/api/orders")` on a `Map` reads a value (#324). When everything the
receiver can be is known to send no request, the call is not listed, not counted
and not linked, and the function around it is no client function. Known are:

- what the language and the browser have: `Map`, `ReadonlyMap`, `WeakMap`, `Set`,
  `ReadonlySet`, `WeakSet`, `URL` and its `searchParams`, `URLSearchParams`,
  `Headers`, `FormData` and `caches`, and what Node's `url` module gives;
- packages that store values: `lru-cache`, `quick-lru`, `node-cache`,
  `cache-manager`, `@nestjs/cache-manager`, `keyv`, `ioredis`, `redis` (in Python
  too), `@upstash/redis`, `@vercel/kv`, `js-cookie`, `immutable`, `swr`,
  `next/headers`, `next/navigation` and Django's `django.core.cache`;
- packages that answer requests: `express`, `fastify`, `hono`, `koa-router`,
  `@koa/router`, `restify`, `polka`, `elysia` and `itty-router`. What
  `hono/client` gives is a client.

The receiver is followed as [below](#how-a-client-is-followed). A variable, field
or parameter whose TypeScript type allows only these is one of them, whatever it
is given. One held by React's `useRef` or `useMemo`, or by Vue's `ref`,
`shallowRef`, `reactive`, `shallowReactive` or `computed`, is still one.

Anything else stays a request, because it may be one: a class of a package that
is not in the list, a parameter with neither a type nor a default that is one of
these (also when a call that can be seen passes a `Map`), a `Map` on one way and an
axios instance on another, a field that a class extending this one gives something
else, and what is taken out of a `Map`, which may hold clients. A project's own
class called `Map`, or its own module called `redis`, is what the name means there.

## What a base does to a request

| The client | The request |
|---|---|
| has no base (`httpx.Client()`, `ky.get(…)`, `base_url=None`), or nothing shows that it has one | is read at the path it wrote |
| has one literal local base, `/api/v1` | is composed: `GET /api/v1/users`. The edge's evidence says `client base URL composed with request path` |
| has one literal absolute base | is composed to an absolute URL and refused as `ClientTargetsAbsoluteHost`, even when the host is this service |
| has a base that is not known | keeps its path behind an unknown prefix, `GET /{*}/users`, and is refused as `ClientPrefixUnresolved` |

A base counts as literal when it is a string, a module-level constant that
[constant propagation](dynamic-urls.md) resolves, imported ones included, a
local variable that holds one string, or what a pytest fixture or a function of
the project returns when that is one string and no other. So is the parameter of
a factory (`def make_client(base_url="")`), or of a client subclass's
constructor: each call gives it its argument, or the default. An environment
value, a settings attribute, a class attribute, pytest's `request.param` even
over literal hosts, any other parameter, or a fallback (`process.env.API ??
'/api/v1'`) is not known. Neither is the base of a client that is given another
later (`client.base_url = …`, in any module), or that may have been built in two
ways with different bases.

A URL that names its own host (`client.get("https://…")`) ignores the base.

A base of `/` adds nothing to a path that starts with one, and makes `orders` be
`/orders`. So does the page's own origin with ky and got, which put a `/` after
it. In TypeScript, `orders` on a client with no base is relative to the page and
refused ([canonical routes](canonical-routes.md)).

`window.location.origin`, `location.origin` and `self.origin` are the page's own
origin, with no path: as the base of one of the TypeScript clients below they
are no base, and `` `${location.origin}/api/v1` `` is `/api/v1`. A base that is
the origin on one branch and `""`, `"/"` or `undefined` on another is no base on
either. (An axios instance with such a base stays refused.)

## Which clients are known

| Library | Built by | How it joins |
|---|---|---|
| httpx | `httpx.Client`, `httpx.AsyncClient` | with one `/` between base and path |
| aiohttp, requests-toolbelt | `aiohttp.ClientSession`, `sessions.BaseUrlSession` | as a link: `/users` replaces the base's own path |
| Starlette, FastAPI | `TestClient(app)` | see below |
| openapi-fetch | `createClient({ baseUrl })` | as text |
| ky | `ky.create`, `ky.extend`, with `prefixUrl` or `prefix` | with one `/` |
| got | `got.extend({ prefixUrl })` | with one `/` |
| wretch | `wretch(base)` | as text |

They are known by the import they come from, whatever the local name. A client
of any other library or class that is visibly given a base (`base_url=`,
`baseUrl`, `baseURL` or `prefixUrl`, or a positional argument for a project
class's `base_url` parameter) is refused, because how it joins the two is not
known. So is a client wrapped in a call that is not followed, as in
`closing(httpx.Client(base_url=…))`.

These also make a base unknown:

- a spread or a variable as the options of `createClient`, `ky.create` or
  `got.extend`, and `**options` given to an httpx client with no `base_url`;
- ky's `baseUrl` option, which is resolved against the page;
- `client.use(…)` on an openapi-fetch client that has a base, and `hooks` given
  to a ky or got client that has one: either may rewrite the request;
- a base in the request's own options, `client.GET("/users", { baseUrl })`.

## Clients that call the application itself

`TestClient(app)`, `httpx.AsyncClient(app=app, base_url="http://test")` and
`httpx.AsyncClient(transport=ASGITransport(app=app), base_url="http://test")`
never contact the host in the base. They hand the request to the application
object in the same process, so the request is read at its path, and a path in
the base (`http://test/api/v1`) is composed. A `TestClient` whose base has a
path is refused instead: Starlette has joined the two in different ways in
different versions.

The base may have a path, so it must be known here too. One that is a run-time
value, `AsyncClient(app=app, base_url=settings.SERVER_HOST)`, is refused as
`ClientPrefixUnresolved`, as an axios `baseURL` that is a run-time value is,
although most such settings hold a host alone. A base that a fixture or a
function returns as a string is known, and keeps the match.

## How a client is followed

- a name in the function, the functions around it, or the module; in Python
  code inside `with … as client`, the client that statement opens;
- `self.client` and `this.client`, wherever the class or a project base class
  sets them, properties included, also on an object of the class (`gh.client`);
- a class that extends an httpx client, by its `super().__init__(base_url=…)`;
- what a project function returns or yields;
- a parameter: the pytest fixture it names, in the file, a `conftest.py` above
  it, or a module that these star-import or name in `pytest_plugins`;
  `Depends(factory)`, as its default or in `Annotated[…]`, also under a name
  given to that annotation (`GitHub = Annotated[…]`, `type GitHub = …`), here or
  in another module; otherwise what the calls to the function pass for it. An
  annotation that only names the client's class says nothing of a base, so with
  nothing else to go by the request is read at the path it wrote, as it is
  without the annotation;
- a property of an object literal (`{ users: createClient({ baseUrl }) }`);
- imports, re-exports, and star imports of project modules.

## Known limitations

- **A client that cannot be followed is read as if it had no base.** One kept
  in `app.state` or taken out of a list still matches at the path it wrote.
  Refusing all of them would lose every test client that comes from a plugin.
- **Of a module that names no client, only part is read.** That is one that
  makes no request on an object, imports none of the TypeScript libraries above,
  and has none of `client`, `session`, `base_url`, `baseUrl`, `prefixUrl`,
  `transport`, `pytest`, `Depends(` and `.use(` in it, in any case. A client it
  imports and exports, binds at its top or returns is followed. One that it
  passes to a function, or that a function in it returns by way of a local
  variable, is not.
- **`normalize` does not read these bases.** It prints each path as the call
  wrote it; `match` and the graph use the base. It and `parse` also show the calls
  that [are not requests](#what-is-not-a-request).
- **Some calls that send nothing are still listed, and linked when their key is
  the path of a route.** These are not followed to a `Map` or its like: a class of
  the project that keeps values in one, or extends it, and its interfaces and type
  aliases; the state of `useState`, React Router's `[params] =
  useSearchParams()` and other array destructuring; `useRef<Map<…> | null>(null)`;
  what a function is declared to return, when its code does not show it; a `Map`
  on `globalThis`, or taken from a list; `request.headers`; `new
  Hono().basePath(…)`; the application that a Fastify plugin is given without a
  type; and Python dictionaries and parameters.
- **A `Map` that is replaced from elsewhere is still taken for one.** A field, a
  property or a ref that starts as a `Map` in code without types, and is given a
  client by another object's code or `ref.current = …`, sends requests that are not
  listed. An assignment to the variable, or to `this.name` in the class or in one
  that extends it, is seen.
- **A project class's own request method is not read.** `self.get("/user")` on a
  class that joins a hard-coded base inside `get` is matched at `/user`.
- **A base a constructor is given is not known.** `self.client =
  httpx.Client(base_url=base_url)` in `__init__` is refused, whatever the calls
  that build the object pass.
- **Clients of `@hey-api` packages are read at the path of the specification**
  they are generated from, whatever `baseUrl` their configuration holds. An SDK
  whose axios client hey-api wrote into the project itself is refused.
- **Some requests are not observed.** `client.request("GET", url)` and
  `client.stream("GET", url)` are not, nor is a call made directly on
  a constructor's result, and `billing.get("users")` on a ky client is observed
  only when the client is named `client`, `http`, `api` or `axios`, or the path
  starts with `/`.
- **An axios instance built anywhere but at module scope** (in a function, or as
  a class field), assigned to a local after its declaration, passed to the
  function that uses it, or inherited as a field, is refused when it has a
  `baseURL`, not composed.
