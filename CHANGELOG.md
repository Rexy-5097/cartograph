# Changelog

All notable changes to Cartograph are recorded here.

Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed — routes behind a setting with a default are linked, and marked

In `app.include_router(api, prefix=settings.API_V1_STR)` the settings class states
`"/api/v1"`, and the environment may change it. A request to such a route was shown
with the route it may reach and no link (#328). It is now linked as long as the default
holds, and says so: the evidence names the setting, its default and the line that
states it. Such a link is never `exact`, has half the confidence it would have
otherwise, and is below every link whose prefix is proved. When a proved route fits the
request too, and not less well, the result is ambiguous and nothing is linked.

- Read are fields of settings classes, dataclasses and plain classes, also through
  `get_settings()` and in nested settings, and `os.getenv("API", "/api")`.
- When the code may change the setting, by an assignment, a validator, a constructor,
  a type that converts it or by setting its environment variable, the route is only
  shown, as before, and `match` says why. A setting without a default links nothing.
  Updating a row in a loop, `setattr(row, key, value)`, does not count as a change.
- `match`, `trace`, `blast`, `diff` and the summary all mark such a link, and `--json`
  has the setting, its default and the line in `prefix_defaults`. Documents that carry
  it declare schema `1.8`; all others are unchanged. The MCP answers and the desktop
  panels mark it too.
- When a request has no match, `match` names the routes it may be one to that are
  behind a prefix it could not read, with the reason. The request must end with the
  part of the path that is known, router prefixes included.
- Neither the environment nor an env file is read. The decision is
  [ADR-0026](docs/adr/ADR-0026-a-stated-default-is-linked-at-lower-confidence.md).

### Fixed — a router prefix that is a constant is read

`app.include_router(orders, prefix=PREFIX)` was refused, although `PREFIX = "/api"`
stands in the code (#328). A constant now counts as the text it holds, wherever a
prefix is given: FastAPI, Flask blueprints, flask-restx and django-ninja. It may be
imported, named through its module (`config.PREFIX`), be the value of an
enumeration's member, or be put together with an f-string or `+`. A name that
anything may give another value, such as a second assignment, an `if`, a star import
or an assignment from another module, is refused as before, and the reason names it.

### Fixed — a FastAPI endpoint is linked to its dependencies

- FastAPI calls the functions in `Depends(…)` before the endpoint. The chain
  stopped at the handler, and `cartograph blast get_current_user` said that nothing
  uses it (#318). An endpoint is now linked to each dependency that reaches a
  model, and a dependency to its own, so `trace` goes on to the table and `blast` on
  a login function lists the endpoints behind it.
- A dependency is found as a default, in `Annotated[…]`, behind a name such as
  `CurrentUser`, and in the `dependencies=` of a route, a router, an inclusion or
  the application. It may be a function, a class, an instance, a method, or what
  `require_role("admin")` returns. The evidence names the parameter or the list.
- No link is drawn where the code does not say which function runs: a decorated
  dependency, a name bound twice, a router whose mounts do not all have the list, or
  a dependency that the application replaces with `dependency_overrides`. Where a
  loop or a helper includes routers that are not identified, a link that rests on the
  list of one inclusion says that it assumes this router is not among them.
  [Python helper calls](docs/resolver/python-calls.md#fastapi-dependencies) lists
  what is not followed.
- Which requests match which routes does not change. A `diff` against a tree
  analysed before this version shows the new links as added, and a file with
  `type X = …` has one symbol more for each.

### Added — SQLModel models and their tables are read

- A FastAPI and SQLModel project reached no table, and the output did not say why
  (#321). A class under `SQLModel` with `table=True` in its statement is now a
  model. Its table is its `__tablename__`, or that of its nearest base, or the
  class name in lower case: `heroteam` for `HeroTeam`. The base may be written in
  any way that leads to `sqlmodel`, also through classes and modules of the project.
- The schemas beside a model (`UserBase`, `UserCreate`, `UserPublic`), a class with
  `table=False` and a class that inherits from a table model are no models, and do
  not make the model's name ambiguous.
- `session.exec(select(Order))`, `session.get(Order, id)`, `delete(Order)` and the
  other SQLAlchemy queries reach such a model. So do `User.model_validate(...)`,
  which makes a row as `User(...)` does, and `select(col(Order.id))`.
- A table is refused, with the reason, when the class or a base names it in a way
  that is not a string literal, or when the class is under another table model. Where
  `table` itself is not a literal, the class is listed as a possible model.
- The summary has a line `possible models` when there are any, and the text of `match`
  lists each with its place and its reason. It gave only their number, and said of all
  that their base is outside the project. The JSON lists them as before.
- The schema of a table, `Relationship(...)`, and what a `__tablename__` method
  returns are not read.
- Two SQLModels of one name are both refused, as two models of one name are. But
  where one model of SQLAlchemy or Django shares its name with SQLModels, that one
  keeps its table and its links, and each SQLModel is listed as a possible model with
  the reason.

### Fixed — a star import that brings another class of a model's name

After `from app.schemas import *`, where `app/schemas.py` has a `User` of its own,
`User(id=1)` was linked to the model `User` in another module. It is not linked now.
A name that no star import is known to bind to another class is read as before (#321).

### Fixed — a session under the project's own name for it is known

`DatabaseDep = Annotated[Session, Depends(get_db)]` is how a FastAPI project names its
session. `tx.get(Order, 1)` with `tx: DatabaseDep` was not read, because neither name
says `session` (#321). The type in the `Annotated`, here or in the module it is
imported from, now decides. So `db: RepoDep` is no session when that type is a class of
the project with a `get` of its own; it was taken for one because of the name `db`.

### Fixed — two methods with one name in one file are two functions

- `AuditRepo.create` and a route handler `create` in the same file were one
  function, so a request to the handler was traced to the table that only the
  method writes (#301). A function, method or class is now named by what contains
  it: `AuditRepo.create`, `create_app.index`, `CheckoutButton.onSubmit`. The second
  of two with the same full name is `handler#2`. **These names change once** in
  text, JSON and MCP answers; a function of the module keeps its name, and the
  shape of the JSON is the same. The desktop map may place some nodes differently
  once.
- `trace`, `blast`, the MCP tools and the desktop search still find a method by its
  own name. When several match, the first three list them and ask, and
  `AuditRepo.create` or `main.py:create` selects one. The example in the message is
  a query that selects one of those listed.
- A call to `PrivateService.createUser()` is linked when another class of the file
  has a `createUser` too, and so are a helper and a Django view that share their
  name with a method. They were refused before.
- `add_url_rule` and `add_api_route` lead to the function when two classes each
  register a `self.orders`, and when the function that registers a view defines it.
  A function of the module that is registered is found when another function
  registers one of its own with that name.
- In TypeScript, `load()` and an import of `load` reach the function of the module
  when a callback in the file, `run(() => { function load() {} })`, declares another.
- Adding a class to a file no longer removes relationships of other functions in it
  that have the name of one of its methods.
- A handler `create` that calls `repo.create()` in its own file no longer reaches
  that method's table. The two were one function by accident; calls of Python
  methods are not followed.

### Fixed — a method that a class-based view does not serve is not linked to it

A `POST` to a Django `ListView`, or a `DELETE` to a `View` with only `get` and
`post`, was linked to the class, which answers it with an error (#343). The methods
of Django's, Django REST Framework's and Flask's class-based views are now read from
the class and its bases, with `http_method_names` and Flask's `methods`, and such a
request has no match. In Flask it goes on to the next route that fits. When a base
is not read, or when anything may give the class another method (a `dispatch` of its
own, a decorator, `setattr`), its links stay as they were. View sets and views under
a wrapper are unchanged.

### Fixed — a function is shown at the line that declares it

A function was shown at the place where it was first seen: at a decorator, or at a
request or query inside it (#343). It is now shown at its `def`, or at its
declaration in TypeScript. In the JSON documents, the `line` of function nodes
changes for this reason, and the desktop map may place some nodes differently once.
The `line` of an edge and the text of its evidence are the same as before.

### Fixed — `SECURITY.md` describes the present code

It still said that there is no network code, no AI integration and no released
version (#343). It now says which parts use the network, what an AI explanation
sends and where, and what the MCP server answers about. A test reads `Cargo.lock` and
fails if the command line or the MCP server gets an HTTP client. The invariants, how
to report a vulnerability, which versions get support and the scope are unchanged.

### Changed — the MCP server's `diff` names what changed, and unknown arguments are refused

- `diff` answered only with counts, so an assistant could say that a relationship
  was removed but not which. It now lists up to 25 of the removed, added and changed
  ones, each with both ends, the evidence and where it was seen (#343). It lists
  fewer when the entries are long, and a note says how many there are. The counts
  are of everything.
- An argument a tool does not have was passed over in silence: `blast` with
  `exclude_tests` answered with the tests in it. It is now refused, with the
  arguments the tool takes, and every tool's schema says so.

### Changed — skipped directories named `migrations` are named

A directory called `migrations` is never read, and nothing said so, although a
request or a model in it is then missing (#343). The summary, `match` text and the
hint for a name that was not found or a path with nothing to analyse now list those
that hold source. What is read, and every JSON result, is unchanged; the `hint` of
a JSON error document has the line too.

### Fixed — `diff` no longer reports the removal of a request that is still there

A function with two equal requests that became one was shown as
"1 removed", although the function still calls the same handler (#343). The same
claim written more or fewer times is no difference now. The last of the equal ones
is still a removal, and a request whose method, path or confidence became that of
the one beside it is still "changed".

### Fixed — a comprehension or lambda variable named like a model is not the model

`[Order(1) for Order in kinds]`, `lambda Order: Order.objects.count()` and the
like were drawn as accesses to the model `Order`; they reach the variable (#343).
What Python evaluates outside the comprehension still reaches the model, so
`[Order.id for Order in Order.objects.all()]` keeps its access, and
`[Order.id for Order in s.query(Order).all()]`, which was missed, has one.

### Fixed — a request goes to the route that serves its path

- A route that **only a test declares** no longer makes the application's own
  route ambiguous, nor takes its request (part of #343).
- A path written with **constants** is read: `@app.get(STATS)`,
  `path(f"{API}orders/", view)`, `PREFIX + "/orders"`. So are routes added by a
  call, FastAPI's `add_api_route` and Flask's `add_url_rule`; one that only names
  an endpoint gives way to the view beside it. Before, a request to one was
  refused, or linked to a route such as `/orders/{id}` beside it (part of #323).
- An application mounted in another, `app.mount("/api/v1", v1)`, is served
  **under that path**, and no longer at its own. Before, a request to
  `/api/v1/orders` found nothing and one to `/orders` was linked (part of #343).
- A request is refused when a route **that could not be read** may take it
  first: `re_path(r"^api/orders/(?:stats|summary)/$", …)` in front of
  `path("api/orders/<str:number>/", …)`. `match` names that route. The reason
  is `UnreadRouteMayServe`, and `match --json` has the new `unread_route` with
  it. The order of the routes counts for Django and FastAPI, so a route that
  stands behind takes nothing (#323).
- `/users/me/` is no `<int:pk>/` and no `<uuid:pk>/`, so it goes to the
  `<slug:name>/` **beside it** instead of being ambiguous, and to nothing when
  there is no other (part of #343).
- A request with **a method that the route does not serve** is not linked to it:
  a `POST` to a bare `@app.route("/x")` of Flask or `api_route` of FastAPI, which
  serve `GET`, or to a Django view under `@require_GET` or `@api_view(["GET"])`
  (part of #343).
- In Django and FastAPI **the route declared first** gets the request, where the
  order is known: `/users/me` goes to `/users/{user_id}` when that stands above
  it, and `/users/7/` to the first of `<int:pk>/` and `<slug:name>/` instead of
  being ambiguous. In FastAPI the method of the request has to be known too, or
  the request a `fetch` given only an address (part of #343).

See [route matching](docs/resolver/matching.md).

### Fixed — a request whose URL a helper builds is read

`` const itemsUrl = (id) => `/api/orders/${id}/items` `` and
`fetch(itemsUrl(id))` was refused (#343). In TypeScript, a call of a project
function with one `return` at its end is now what that function returns, with
the arguments in place of its parameters, or a parameter's default when the call
leaves the argument out. The function may be an arrow, a
declaration or a member of an object, `urls.orders.items(id)`, and may be
imported.

A function that may give two addresses, is `async`, is replaced somewhere, or is
a parameter, a `let` or a method of a class is refused as before.

### Fixed — a request whose URL is a member of an object is read

`fetch(URLS.orders)` was refused (#343). In TypeScript, a member of a
module-level `const` object of addresses is now the text its literal gives it,
also nested, spread from another object, `as const` or frozen, and also when the
object is imported by an alias, through a barrel, `import * as urls` or a Vite
alias. A member of a string enum is read the same way in every URL.

A member that a TypeScript file may change is refused: one that is written to, or
whose object is handed to other code or given another name. So are a computed key, a getter, a spread of
something unknown after it, and a choice between two values.

**A constant of another file is no longer read with this file's names.** With
`` export const ORDERS = `${BASE}/orders` `` in `urls.ts`, a request that
imports `ORDERS` used the `BASE` of its own file when it had one, and could be
linked to the wrong route. A constant is now also found through a barrel or a
Vite alias.

### Fixed — a request whose URL is in a local constant is read

`const url = "/api/orders"; fetch(url)` was refused, and so was every chain with
a call in it (#343). Read now, in TypeScript:

- a **local `const`** in scope at the request, also inside a longer URL and
  through several constants;
- a **`+` chain** that starts with text, `"/api/orders?" + query.toString()`:
  what is not read in it is unknown, as in a template;
- a **query that may be empty** at the end, `` `/api/orders${q ? `?q=${q}` : ""}` ``.

A `let`, a parameter, a choice between two paths and an unknown prefix are
refused as before.

**`fetch(ORDERS)` without a method is a GET** when the constant is known text, as
`fetch("/api/orders")` already was. It is no longer linked to a route that only
takes POST, and no longer ambiguous between the GET and the POST of one path.

### Fixed — a request that a Next.js route file answers is not linked to Python

With an `app/api/orders/route.ts`, `fetch("/api/orders")` in a page is answered by
the Next.js application, and was linked to a Python route with the same path (#325).
It is now refused with the new reason `ServedByFrontEnd`. The text of `match` names
the file; `match --json` gives the reason only.
A catch-all file such as `app/api/[...path]/route.ts`, rewrites in `next.config.*`
that may come before the file, a generated client's `request(OpenAPI, { url })`, and
a request of another application in the repository keep their link
([what counts](docs/resolver/matching.md#requests-that-the-front-end-answers)).

When a route file passes the request on to Python at the same path, the page loses
its direct link to the handler. `blast` on the handler lists the page's request among
the refused ones.

### Fixed — a row read from a database session is not listed as a request

SQLAlchemy's `session.get(Order, 1)` was also listed as an HTTP request whose URL
could not be read (#343). `get` on an object called `session` is no request when a
class name and an identity are what it is given. The model it reads is found as
before.

### Fixed — a relative URL in a request's config is read

With `const api = axios.create({ baseURL: "/api" })`, `api.get("orders")` was
linked and `api.request({ url: "orders" })` was not listed at all (#343). The `url`
of a config now needs no leading slash on a client whose name or binding says that
it is one. It is joined to the client's base, or refused where there is none, as
the URL of `api.get("orders")` is.

### Fixed — a value read from a Map is not a request

`cache.get("/api/orders")` on a `Map` was linked to the route with confidence
0.98, and so were the functions that call it (#324). A call of `get`, `post`,
`delete` and the like is now left out when its receiver is known to send no
request: a `Map`, `Set`, `URLSearchParams`, `Headers` or `FormData`, by its value
or its TypeScript type, a cache or store of a known package such as `lru-cache`,
`redis` or `django.core.cache`, or a router of Express, Fastify, Hono and others.
A class of a package that is not known may be the client of a service, and stays a
request. So does a class of the project that keeps values in a `Map`
([the rule and the list](docs/resolver/client-bases.md#what-is-not-a-request)).

### Fixed — models and the tables they share

- SQLAlchemy's **`class Base(DeclarativeBase)`** is no longer counted as a model
  (#343). Two services with a `Base` each no longer report the name as claimed by
  two classes, and a real model called `Base` keeps its table and its links beside
  one.
- A SQLAlchemy model that names no table and **inherits from another model** has
  that one's table, so a query on `Manager` reaches `employees` (#343). Under
  Flask-SQLAlchemy it has it unless a primary key of its own gives it a table of
  its own. Where that cannot be read, `trace` says what is in the way.
- A Flask-SQLAlchemy model is recognised whatever its database object is called:
  `class Order(database.Model)` and `class Order(extensions.db.Model)`, when the
  object is traced to `SQLAlchemy(...)` (#343). A project written that way had no
  model at all. As with `db.Model`, such a model and any other model of the same
  class name, SQLAlchemy's or Django's, are now both refused as ambiguous, so a
  link to the other one that was found before is no longer drawn.
- `blast` of a table that **more than one model names** says so and lists them,
  in text, in JSON (`named_by`, schema 1.7), in the MCP tool and in the desktop
  application: two services with a `users` table each have one `users` in the
  graph, and what depends on either was listed with no word about it (#327). When
  all the models that name a table were refused for sharing a class name, `blast`
  and `trace` say that instead of only that nothing has the name, and `blast` says
  it above the list when a subclass keeps the table in the graph.

### Fixed — a flask-restx route is matched at the path the application serves

The prefix of an `Api` and the path of a `Namespace` were not read. With
`api = Api(app, prefix="/api")` and `api.add_namespace(users, path="/users")`, a
request to `/me` was linked to `@users.route("/me")` with confidence, and one to
`/api/users/me` matched nothing (#326). For flask-restx and flask-restplus:

- The blueprint's prefix, the `Api`'s, the namespace's path and the route's are
  now put together, also across modules, factories, `init_app` and classes
  derived from `Api`.
- Where one of them is not known, the route is refused as one whose mount is
  unknown. That is so for a namespace that is added in a loop, or nowhere that
  can be seen.
- `@ns.route("/me", "/self")` declares both paths, and `@ns.route("")` the
  namespace's own.
- A resource serves the methods it defines functions for: a `POST` is no longer
  linked to a class that only has `def get`. Where the class may have other
  methods, from a base of the project say, any method still is.

`add_resource` is still not read, and neither is flask-restful. See
[the rules](docs/resolver/routers.md#flask-restx).

### Fixed — a deeply indented Python file no longer ends the process

With a string inside 511 nested blocks the Python grammar's scanner overflowed
its state and the process ended with no output (#258). Such a file is now a
failed file with a diagnostic, `IndentedTooDeeply`, and the rest is analysed.

### Fixed — the architecture gate finds a dependency however it is declared

QG-006 read manifests line by line and knew only `name = ...`. A prohibited crate
passed when it was declared as `[dependencies.sqlx]`, `db = { package = "diesel" }`
or `redis.workspace = true`, and so did `petgraph` in a table outside
`cartograph-graph` (#275). The manifests are now parsed, with names given in the
workspace's manifest followed. The gate needs Python 3.11 or newer. Nothing in the
repository was in breach.

### Fixed — deeply nested Python calls no longer take memory with the square of their depth

In a file that uses routers, every call kept its own copy of each name in its
arguments, so `q(q(q(...)))` 3,000 deep took hundreds of megabytes, and nested
`include_router` calls more than one gigabyte. The names are now held once. What
is read from a file is unchanged.

### Added — more of an ordinary Django or Flask project reaches its tables

- A **Flask-SQLAlchemy** model without `__tablename__` has the table the library
  gives it, `blog_post` for `BlogPost`, when `db` is traced to `SQLAlchemy(...)`
  and nothing in the class's bases can have named it (#329). Where the name is
  not known, `trace` says so and why, instead of only ending at the model.
- A Django **generic view** is linked to the model it names with `model = Order`:
  `ListView`, `DetailView`, `CreateView` and the others, also through a mixin or
  a base view of the project (#333). `LoginRequiredMixin` and Django's other
  mixins no longer hide a `queryset` that the class inherits.
- A **manager method** of the project's own, `Order.objects.published()`, is an
  access to the model, and Django's `create_user`, `create_superuser` and
  `get_by_natural_key` are read as what they do (#334).
- Names that a package passes on with **`from .orders import *`** are followed for
  `views.list_orders`, `models.Order` and `services.load_orders()`, as they were
  after `from shop.models import Order` (#335).

See [the resolver's ORM page](docs/resolver/orm.md).

### Fixed — very deep folders no longer end the process

Finding the source files used stack for every folder level, so on Windows
`cartograph` stopped with a stack overflow at about 350 levels, and analysis on a
2 MiB thread at about 700. The folders still to visit are now kept in a list.
What is found, skipped and reported is unchanged.

### Fixed — a request through the project's own client is not linked to the path it states

`api.get('/orders')` was read as a request to `/orders` even when the project's
own `get` sends it to `BASE + path`, and could be linked to another route with
confidence 0.98 (#316). The function is now followed: when anything that is not
known to be empty is put before the path, the request is refused as
`ClientPrefixUnresolved`. One that hands the path on as it is stays linked, also
through helpers of its own such as `this.buildUrl(path)`, in any file.

A request on such a client whose prefix is only a host was right before and is
refused now, as it already was on an axios instance: which host it is, Cartograph
cannot tell.

### Changed — routers handed through deeply nested calls are found faster

In `VersionedRouter(VersionedRouter(items.router))` each call is handed the names
in every call inside it, and each was worked out again at every mention. It is
now worked out once for each function or class it is used in. On a generated file
of 3,000 nested calls with different names, that step was most of the time taken.
Results are unchanged.

### Added — answers say what was seen and held back

- `blast` lists the refused requests that may reach the target or one of its
  dependents, and no longer says "no dependent was found" when there are any
  (#317). So does the MCP server, whose `trace` also lists those in the files
  where the walk ended.
- The summary, `match`, `trace`, `blast` and the MCP server say when view sets are
  registered on a Django REST Framework router, whose routes are not read, also
  when the project has other routes (the first step of #320).
- `diff` sets apart, as **no longer proved**, a relationship the later tree may
  still have: its request is there and was refused, its model's name is now two
  classes', or its file has a new syntax error (#322). A refused request, or a query, has to be in the
  later code for that.

The JSON documents that carry one of these declare schema
[`1.7`](docs/architecture/json-schema.md#versioning).

### Fixed — the Windows release binary runs without the Visual C++ runtime

`cartograph.exe` imported `VCRUNTIME140.dll`, which a Windows without the Visual
C++ Redistributable does not have, so it would not start there. The release
workflow now builds the C runtime in, and fails if the binary imports a file of
the redistributable. No Windows binary had been released before this. A build
from source with plain `cargo build` still needs that file.

### Added — everyday Django and SQLAlchemy queries reach their table

Only 12 Django manager methods, and for SQLAlchemy only `Order(...)`, gave an
access, so most views and every handler that only reads had no edge to a table
(#308, #309). Now read: every manager and queryset method Django documents, with
the asynchronous forms; `get_object_or_404` and `get_list_or_404`;
`select(Order)`, `insert`, `update`, `delete` and `func.count(Order.id)` from
SQLAlchemy; `session.query(Order)`, `session.get(Order, pk)` and the joins on
them; Flask-SQLAlchemy's `Order.query` and `db.select`. The model may be written
`models.Order` or imported under another name. The function has to come from the
ORM and the object has to be a session, so `cache.get(Order, key)` stays no
access. On InvenTree this finds 3,875 accesses instead of 3,180, and loses none.
See [the resolver's ORM page](docs/resolver/orm.md#handler--model-access).

### Changed — a harmless interceptor, or a mock in a test, keeps an axios base

`api.interceptors.request.use(…)` made the base of an instance unknown, and every
request on it was refused, although most interceptors only add a header. So did
a test that wraps the instance in a mock adapter (parts of #310). An interceptor
whose code can be read, and which leaves the address of the request alone, now
leaves the base known, and a response interceptor always does. What a test file
does to an instance counts only for the requests in test files.

### Fixed — a request awaited with type arguments is no longer dropped

`await axios.get<Order[]>('/api/orders')`, the usual form in a typed front end,
was not seen as a request, nor as a call: no edge, no refusal, no count (#307).
With type arguments the grammar gives the operator to what is called, and a call
of `await axios.get` had no name. The same held for `void`, `!`, `typeof` and
the arithmetic operators. Every call now states the same facts with type
arguments as without them. An axios instance called this way also keeps its
base: one `await api<T>({ url })` had left all its requests refused.

### Fixed — a mock, a log line or a menu entry is no longer shown as a request

Any call given an object with a `url` was read as a request, and so was any
`.get('/path', …)`: MSW and nock handlers, `cy.intercept`, `analytics.track({ url
})` and `logger.info({ url })` were joined to real routes, some at 0.98 (#300).
What is described to a mock library, compared by `expect`, or only handled by
`JSON` or `console` is no longer observed. Otherwise the function has to be one
that sends requests, by what it is bound to, by its name, by a `method` stated in
the object, or by its own code when the project declares it, however it is
reached: a method, a hook, a factory, an injected service. If none of these
says so, the call is refused in the open with the new reason `SenderUnknown`,
which keeps the route it fits as evidence. See
[client tracing](docs/resolver/client-tracing.md#what-is-recorded).

### Fixed — an MCP client is told which tree to ask about

Every tool required `tree`, only the path exactly as granted was accepted, and
nothing said what it was: an assistant's first calls were refused with no way to
find the value (#306). With one granted tree, `tree` is now optional. With
several, the server's instructions, the tool schemas and a refusal give a name
for each: its folder name, or `tree-1` and `tree-2` when two share one. The path
and the identity are never shown. An error about a missing or empty tree no
longer repeats a path that was granted as a relative one. The same path written
another way, `.` or absolute, is accepted, compared without reading the disk;
any other is refused before it is touched. `diff` still needs both trees named.

### Added — `cartograph symbols` lists the names `trace` and `blast` accept

Both need the exact name of a symbol in the graph, and no command printed them:
the summary gave counts and the not-found hint sent the reader back to the
summary (#305). `cartograph symbols [PATH] [--kind table]` lists them by kind,
with their location, each written as the query that selects it. The summary's
NEXT section now names real symbols, with `--path` when it is needed. The
not-found hint points to the list, and says when the source declares the name
but no relationship touches it. A file's complete path now selects that file:
with `models.py` and `shop/models.py`, `models.py:Order` was ambiguous and
nothing selected the first. A folder named `symbols` is analysed as
`cartograph ./symbols`. See
[the CLI reference](docs/development/cli.md#cartograph-symbols-path).

### Fixed — an empty `blast` or `trace` is no longer given as a finding

When a handler reads a model in a form Cartograph does not read, there is no
edge and no refusal. `blast` still said "nothing depends on it, that is an
answer, not a failure", and `trace` "a missing hop was refused, not hidden"
(#299). Both now say what was found, and that a use in an unread form is not
shown. A trace that starts at a table says that `blast` answers the question.
The desktop says "No other code is proven to depend on this." See
[what an empty result means](docs/development/cli.md#what-an-empty-result-means).

### Fixed — the summary counts model names that two classes share

Such a name is refused, and both classes leave the graph. Only `match` said so;
the summary printed `ambiguous 0` (#302). Its REFUSED section now has an
`ambiguous models` line, `match` names the classes' files, and the not-found
hint for such a name says that it was refused, why and where the classes are.

### Fixed — source files in an unread language are counted

A front end in JavaScript, Vue or Svelte, or a back end in Go or Java, was
passed over without a word, and the result looked empty (#303). The summary,
`match`, `symbols`, `trace`, `blast` and the not-found hint now say, for
example, `not read: 3 .js, 1 .vue (language not supported)`. Configuration,
minified, vendored and compiled files are not counted, and `--strict` still
passes. The same counts are in `summary.unsupported_files`, with the model names
above in `summary.orm_ambiguous`. A document that has either declares schema
`1.6`; the payload of `match --json` is unchanged.

### Fixed — a tree with no backend routes says so

With an Express or Go back end, or run on the front-end folder alone, every
client call was reported as having no matching route, as if the routes were
missing (#304). The output now says once that no backend routes were found,
what is read and what is not, and to run it on the folder that holds both. The MCP
`map`, `trace` and `blast` answers carry this, the unread languages and the
caveat on an empty list of dependents in `notes`.

### Changed — the README shows the product

The README opens with the logo, for light and dark themes, and with pictures
from the website: the home page, the walkthrough and the map of Flagsmith.
Installing comes before the worked example. It also names more of what is not
read: plain JavaScript, Vue and Svelte files, SQLModel, and SQLAlchemy reads
written with `select(Model)`. The images are in `.github/assets/`.

### Fixed — a django-ninja API's routes are matched where the URL conf mounts them

`path("api/v1/", api.urls)` was recorded as a route of its own, and the routes
declared with `@api.get("/users")` were matched with no prefix: `/users`, which
Django answers with 404, got a strong edge, and `/api/v1/users` had no match
(#262). The entry is now a mount. Its prefix, and that of each
`api.add_router("/events", router)`, is composed into the routes, across modules
and `include(...)`. An API no URL conf is seen to mount, or a prefix that is not
a literal, makes the route a refused candidate marked
`mount_prefix_unresolved`. See
[django-ninja](docs/resolver/routers.md#django-ninja).

### Fixed — an MCP answer says when part of the tree could not be read

`cartograph-mcp` answered from what was parsed and said nothing about the rest.
With one file that is not UTF-8 in the after tree, `diff` reported its
relationships as removed, `trace` said its functions are "not in the graph", and
`blast` gave an empty `dependents` (#257). `map`, `trace`, `blast` and `diff`
now carry `parsing`, the counts of files that failed and directories that could
not be listed with a list of at most ten paths and reasons, and a `warning` when
something was not read at all. `diff` has one block for each tree. A
symbol-not-found message names the files. An answer over a tree with no parse
problem is unchanged. See
[what an MCP answer says about unread files](docs/architecture/json-schema.md#what-an-mcp-answer-says-about-unread-files).

### Fixed — the MCP `trace` tool refuses a `max_depth` that is not an integer

A string, a float, a negative number or `null` was read as if no `max_depth` had
been given, so `"1"` walked ten hops and `"501"` passed the limit (#268). Each is
now refused with the range, 0 to 500, as `501` was; only an absent `max_depth`
takes the default.

### Fixed — a router is taken from what the package's `__init__.py` binds

`include_router(users.router)` after `from app.routers import users` mounted the
submodule `users.py` even when `app/routers/__init__.py` says `from . import admin
as users` (#286). The route the application does not serve got a strong edge, and
the one it serves had no match. The package's own binding now comes first. When
it cannot be followed, the mount is reported as unresolved.

### Fixed — QG-009 checks a milestone in progress

QG-009 took a milestone with no registered tests for one that had not started,
so it reported M17 as "not yet started" and passed without checking it, with
merged work in the tree (#259). Now only `status: NOT_STARTED` in
`project-state.yaml` ends the gate there. A milestone in progress must have
registered tests, and they are held to the refusal ratio and the standing
invariants. What is read from its `CHECKPOINTS.md` entry is printed as due at
acceptance. The tests of M08 to M17 are registered, and the gate fails when the
table no longer matches the tree or the accepted milestones. See
[QG-009](agentos/gates/QG-009-continuous-verification.md).

### Fixed — QG-005 sees capitalised homes, mounted volumes and every drive

A path under `/Users/<name>/` with a capital in the name, under
`/Volumes/<name>/`, or on a Windows drive other than `C:` or written with
forward slashes passed the machine-path check (#260). Each is now reported,
also as a JSON string escapes it. Placeholders, web addresses, relative paths
and escapes in strings and patterns still pass. Six documents in `experiment/`
and one source comment named such a path; it is now a placeholder.

### Fixed — QG-007 looks for the active milestone, and QG-008 says what it is

QG-007 looked for the literal `M04` in the changelog, the checkpoints and the
state file, so an entry missing for the active milestone was not noticed
(#273). It now looks for `current_milestone`, and a range such as "M00 – M17"
is not an entry. QG-008 was called "Milestone acceptance (M07)", and is now
"Frozen M04-M07 deliverables": it never read the active milestone. What it
checks is unchanged.

### Fixed — the benchmark runner reads the analyser's output as UTF-8

`benchmarks/run_benchmark.py` decoded it with the locale's code page. On
Windows `/api/café` was recorded as `/api/cafÃ©`, and `/api/Łódź` ended the run
with a traceback and no result (#274). Output that is not UTF-8 is now recorded
as that repository's status, `BAD_OUTPUT`. The gates and `evaluate.py` read
their commands' output the same way. A `--raw` folder on another Windows drive
than the checkout no longer ends the run either.

### Fixed — a Flask blueprint's routes are matched at the path the application serves

`url_prefix` was read neither on `Blueprint(...)` nor on `register_blueprint`.
With `app.register_blueprint(bp, url_prefix="/auth")`, a request to
`/auth/login` had no match, and one to `/login`, which Flask answers with 404,
got a strong edge (#285).

Blueprints are now composed as FastAPI's routers are, across modules, factory
functions and nesting, by Flask's rules: the registration's prefix replaces the
blueprint's own, and nested ones are joined with a single slash. This covers
Quart, flask-smorest and a project's own `*Blueprint` classes. A prefix that is
not a literal, or a registration that may be of any blueprint and adds one,
makes the route a refused candidate marked `mount_prefix_unresolved`. Sanic's
blueprints, a `bp.url_prefix` assigned later and a registration made through
`functools.partial` are read as before. See
[router prefix composition](docs/resolver/routers.md#flask-blueprints).

A router or blueprint named through a submodule, `auth.views.bp` after `from app
import auth`, is followed when the package's `__init__.py` says `from . import
views`; before, it refused every router not seen mounted. InvenTree's results
are unchanged.

### Fixed — `trace` and `blast` say when part of the tree was not read

Over a tree with a file that could not be parsed, `trace` ended with "does not
reach a database table ... a missing hop was refused, not hidden", and `blast`
with "nothing depends on it", although the hop could be in that file (#256).
Both now end with an `Incomplete:` line that names what was not read, and
neither states a missing relationship as a finding. The not-found hint names it
too. In `--json`, the result has `"incomplete": true` and the document declares
schema 1.5; over a tree read in full, both are unchanged.

### Fixed — an empty `diff` over an unlistable directory is called incomplete

`diff` said "the two trees assert the same relationships" when a directory
could not be listed, although a relationship below it had changed (#270). The
text and Markdown verdicts now say the comparison is incomplete, as they do for
an unparsed file, and `--json` has `"incomplete": true` in the result for both.

### Fixed — source under a name that is not valid UTF-8 is reported

A source file or directory with such a name, for example a latin-1 one, was
skipped without a word: the summary said every file parsed cleanly, `--strict`
passed, and `diff` said the trees agreed (#271). It still cannot be analysed. It
is now a warning on stderr and a `NonUtf8Name` diagnostic, `trace`, `blast` and
`diff` call the result incomplete, and `--strict` exits 7. Such a name on
something Cartograph never reads, an image or a skipped directory, reports
nothing. The text of `parse` and `normalize` has a `Not read` line for these
names and for unlistable directories. See
[what is analysed](docs/development/cli.md#what-is-analysed).

### Fixed — a subcommand name after an option is a usage error

`cartograph --json version` read `version` as a repository path: it exited 3
with a JSON document on stdout, or analysed a directory of that name (#269).
Every subcommand name after an option, `help` included, now exits 2 with a
message on stderr and nothing on stdout, as the CLI reference said. A directory
of that name is `./version`.

### Fixed — a URL with no leading `/` is not read as one from the root

`fetch('orders')` got a strong edge to `/orders`, and `axios.get('orders')` an
exact one, although the browser resolves it against the page: from `/shop/cart`
it requests `/shop/orders` (#265). It is now refused as `ClientPathNotCanonical`,
as `./orders` already was, and `match` says why. A client whose base is `/` or
`/api` keeps its matches, and so do Python's clients, which have no page. A page's
`<base href>` is not read. See
[canonical routes](docs/resolver/canonical-routes.md).

### Fixed — a table name is not taken from a class body that may bind it again

`db_table += "_x"` after `db_table = "orders"` was read as `orders`, and
`db_table` under an `if`, in a tuple target or bound with `:=` as not there, so
the model got Django's default table (#261). `app_label`, `__tablename__` and
the `label` and `name` of an `apps.py` were read the same way, and so was a
`class Meta` under an `if`. The table is now unresolved, with the reason, unless
one plain assignment gives the name; `del` and an import count as binding it.
What is under `if TYPE_CHECKING:` does not: a `__tablename__: str` there keeps
the table. See
[table names](docs/resolver/orm.md#table-name-resolution).

### Fixed — a column counts characters, and a byte order mark takes none

`start_column` and `end_column` in `parse --json` counted UTF-8 bytes, so what
follows `é` or `日本` on its line was reported too far right, and a file that
starts with a byte order mark had its whole first line three columns off (#263).
They now count characters. Column 1 is also what tells a Python import that
always runs from a conditional one, so an import on the marked line was read as
conditional, and a request whose URL uses a constant it brings in had no match.

### Fixed — a lower-case `patch` given to `fetch` is not `PATCH`

The Fetch API upper-cases six method names, and `patch` is not one of them.
`fetch(url, { method: 'patch' })` got an exact edge to a `PATCH` route that
answers it with an error (#264). Its method is now unknown. Axios upper-cases
every name and is unchanged.

### Fixed — a builtin's name is not a model of the same name

`raise Warning("…")` in a file that imports no such name was recorded as an
access to a Django model called `Warning`, and led to its table (#266). A call to
a builtin's name that the file binds nowhere is now the builtin, unless a star
import brings the model in.

### Fixed — a client's base URL is read for httpx, aiohttp, openapi-fetch, ky and their like

`httpx.Client(base_url="https://api.github.com")`, `aiohttp.ClientSession(…)`,
openapi-fetch's `createClient({ baseUrl })` and ky's `ky.create({ prefixUrl })`
put their base in front of every request, and Cartograph read none of them:
`client.get("/user")` on a client for another host got an exact edge at 0.98 to
a local `/user` (#247, #248). The receiver is now followed to what built it,
through `with`, `self` and `this`, factories, pytest fixtures, `Depends(…)`
(also in an `Annotated[…]` that has a name), arguments and imports. A factory
takes its base from each call. A literal local base is composed with the path, so
such a call also reaches the route it really addresses; an absolute one makes
the call refused as `ClientTargetsAbsoluteHost`; one that is not a literal, is
set later, or belongs to a client whose joining rule is not known makes it
refused as `ClientPrefixUnresolved`. A client that calls an application object
in its own process (`TestClient(app)`, an `ASGITransport`) keeps its matches,
since the host in its base is never contacted, unless that base is a run-time
value, whose path is not known. A client that cannot be followed is read as
before. On InvenTree `d96174c` the 42 HTTP edges are unchanged, and
18 calls on a Playwright client with a `baseURL` set at run time are now
refused rather than reported as having no matching route.

### Fixed — a request keeps its axios instance's base however the instance is called or imported

An axios instance called as a function, `request({ url: '/user/info' })`, was
matched at the bare path, as an `exact` edge to a route it never reaches,
while `request.get('/user/info')` had its base composed or refused (#246). And
an instance imported through a `tsconfig.json` path (`@services/github`) or
from a workspace package (`@acme/api-client`) was taken for a third-party
package, which lost its base for both forms (#249).

The call form now follows the same rules as the methods, for an instance of the
same file or an imported one. The other ways a request reached an instance
unseen are refused as `ClientPrefixUnresolved` when the instance has a base or
it is not known: a wrapper that passes the URL to the instance, what a factory
returns, an instance held by a local or a class member, one loaded with
`require` or `import()`, and one called through a type assertion or with a
config that is not an object literal (`service(Object.assign({ url }, o))`). A
wrapper may be an object, a class, a module (`import * as http`,
`export * as http`), an object inside another (`clients.v2.get(url)`) or one
given its value or a member later (`http.get = url => service.get(url)`). A
wrapper that sends the URL with `fetch`, in a module that does not import axios,
keeps its match, whatever else it does with an instance. An instance created under one (`axios.create(…) as Client`)
is now an instance.

**Requests that lose an edge.** A call-form request on an instance that has an
interceptor (`service.interceptors.request.use(…)`), or whose base is set at run
time (`import.meta.env.VITE_API_URL`, `process.env.API`), had an edge at the
bare path and no longer has one: it is refused as `ClientPrefixUnresolved`, as
`service.get(…)` on the same instance already was. An interceptor may change the
URL, and the base is not in the source. Many Vue and React applications set up
their client in exactly this way, so all their call-form requests are refused.

A wrapper reached through an expression is decided as the wrapper is:
`Api.getInstance().request({ url })`, `new Api()`, `(options.client ??
client).get({ url })`, a local, a destructured one, or a class's field
(`this.api.get(url)`). These were matched at the bare path even when the
instance behind them has a base. An SDK generated by hey-api with its axios
client, whose instance takes its config at run time, is refused this way; one
with its fetch client is not affected.

An instance created from a constant config, `axios.create(config)` or
`axios.create({ ...common })`, now has the base the constant states, or none if
it states none, in this file or imported from another. It is refused, as before,
when an entry cannot be read or any file may write to the constant. An instance
called with a config that shows no URL, `const request = config =>
service(config)`, is not recorded as a request.

For an axios receiver, `tsconfig.json` and `jsconfig.json` (`paths`, `baseUrl`,
`extends`, `references`), `package.json` and `pnpm-workspace.yaml` are now
read. An import they lead to one source file is followed, and the base composed
or refused as for a relative import. One that may be the project's own but
leads to no one file is refused rather than read as having no base: it matches
an alias or a workspace package, is no name npm accepts (`@/api`), or starts
with the name of a directory or package of the project (`src/api`). Any other is
a third-party package, declared or not, as before.
A workspace package whose fields name only its build, or that no workspace links,
has the base that every file of its source exporting the name agrees on.
[Import resolution](docs/resolver/imports.md) lists what is followed and what
is not. No match on the InvenTree evaluation checkout changes.

### Fixed — a member call is followed through its receiver, not by the member's name

`client.get(url)` on an axios instance got a 0.90 `Call` edge to an unrelated
function called `get` in the file that declares `client` (#252): the trace
resolved the receiver's name to a file and then looked the member up there by
name. It now follows what the receiver holds. A namespace import's member is
what the module exports, a class's is its static method, and an instance's or
an object literal's, held by a top-level variable nothing reassigns, is the one
the class or the literal states, through inheritance, nesting, spreads and other
names, or the one a single top-level `api.list = list` gives it. A receiver
with several possible values (`a ?? new Api()`, `on ? new Api() : null`, a
`let` or a class field assigned later, what the `return`s of a factory or of
`Api.getInstance()` give) is followed when all of them lead to one function.
Where a function's declared return type stands in for a value that cannot be
read, the edge's evidence states that assumption.
Any other receiver, and a member the file reassigns, gets no edge. A plain or a
member call whose name a parameter or a local hides no longer reaches the
module's binding of that name either.

Calls through `import * as api`, through `export * as api from`, which was
read as `export *`, to an instance whose class is in another file, and to a
function an object holds under another key (`{ list: fetchOrders }`) are now
followed. Edges that rested on the name alone are gone even where they
happened to be right: an object that `Object.assign`, `reactive`, a wrapper or
a container returns, one kept on a global (`globalThis.api ?? new Api()`), and
one with an unread spread after the member.

### Fixed — a name a Python package binds is not read as its submodule

`from app import client` was read as the module `app/client.py` even where
`app/__init__.py` binds `client` itself (`client = Client()`,
`client, other = make()`, a star import that exports it), so
`client.load()` got a `Call` edge to a function `load` of that module: the
Python form of #252. The attribute is what the import takes, so the reference
is now refused, for the Python call trace, for URL conf handlers
(`views.list_orders`) and for ORM models named through a module. A package
that imports the submodule itself, `from . import client`, is unaffected, as is
one that names it only for a type checker. Where two services each have a
package `app`, the one the importing file reaches decides, and a submodule only
the other has is no longer taken. Where only a star import from
outside the project could bind the name (`from decimal import *` in
`app/__init__.py`), the submodule is still taken and the edge's evidence
states what that assumes.

### Fixed — a base named `Model` is read by what it is bound to

Any class with a bare `Model` base was taken for an ORM model, so a Keras
network (`from tensorflow.keras import Model`) got an `ORM-ACCESS` edge from
each function constructing it, and one sharing a Django model's name removed
that model as ambiguous, with its table and edges (#255). `Model` now counts
only when every module-level binding of it that runs is an ORM's base: an
import from Django, GeoDjango, Flask-AppBuilder or Flask-SQLAlchemy, the
`Model` of a `SQLAlchemy()` object under any name, a declarative base, or a
class with one of these as its base, in the same file or traced through
project modules, assignments and star imports. `models.Model` and `db.Model`
are traced too: Keras' `models.Model` is no model, and one whose binding
cannot be followed is read as before. The binding also names the ORM, so a
Django model inheriting an imported `Model` gets its default table, and its
subclasses are found; it was reported before with the ORM and table unknown.
`Model` renamed on import is followed too. Classes under another library's
`Model`, Peewee's included, are no longer models. A class whose base is
neither shown to be an ORM's nor shown to be something else is a model when it
names its own table (`__tablename__`, `__table__` or `Meta.db_table`), and is
otherwise reported as an unresolved candidate, not left out silently. So is a
class that assigns `__tablename__` under a base of another name from outside
the analysed tree. An ORM's `Model` in one branch of a `try`/`except
ImportError` is enough when the other branch is not read.

### Fixed — a class whose base import matches several project files is reported

`class Order(Stamped)`, with `Stamped` imported from a module that two
directories hold, was left out of `match --json` without a word. It is now an
unresolved candidate when it declares what only a model declares, or when
`Stamped` is a model in one of those files, and so is what inherits from it.
The reason names the module that is ambiguous, and no longer calls one bound by
`import core.base as b` or `from core import base` absent from the analysed
tree. No table is claimed.

### Fixed — a star import binds the imported names a literal `__all__` lists

`from .orders import *` was refused for a name that `orders.py` lists in
`__all__` but imports from elsewhere: only names the module declares itself
were followed, so a model, handler or router re-exported that way was lost. An
`__all__` in a class body is no longer read as the module's.

### Fixed — a Python import is no longer bound to a same-named file in another directory

A relative import was looked up by path ending, so with a second copy of a
package under `examples/`, `from . import views` in `shop/urls.py` could bind
to `examples/shop/views.py`, and `from ..models import Invoice` was refused as
ambiguous: a trace reached the wrong table and lost the right one (#253). It
now names the one path counted from the importing file's own directory, or
nothing. Separately, an absolute import that matched a module in one service
and a package in another, `svc_a/app/services.py` and
`svc_b/app/services/__init__.py`, was bound to the module, drawing a `CALL`
edge at 0.90 between services that share no code (#254). Where several files
match, the importing file's own place now decides: the directory its own
topmost package is in, then the one directory further up that holds the module.
For a file in no package, its own directory counts as one of those. Each
service reaches its own `app.services`, and a copy under `tests/`, `docs/` or
`vendor/` unsettles nothing. When the package `app` beside the importing file's
own, or that package itself, lacks `app.helpers`, the one of a service the file
is not in is not taken, even when it is the only one, and a router or URL conf
there is refused, not matched at its own path. One further up still is:
`tests/app/test_h.py` reaches the application's `app/helpers.py`. When every
match is in a tree that does not hold the importing file, or two
directories that do hold one, the import is refused. A module inside the
package that matches is not a rival: `from plugin import registry` reaches
`plugin/__init__.py`, where it used to take `plugin/plugin.py`. An import
refused as ambiguous is no longer read as one from outside the project: a
router or URL conf that an ambiguous `include_router` or `include` may mount is
refused, where it used to be matched at its own path as though nothing mounted
it, and a model whose base is ambiguous gets no default table. `from . models
import X`, with a space after the dot, is read as `.models`. No node or edge of
InvenTree `d96174c`'s graph changes.

### Fixed — re-exported routers and routers built in functions keep their mounts

`include_router(items.router, prefix="/api")` lost its prefix when `items` is a
package whose `__init__.py` re-exports the router (#250), and a router built
inside `create_app()` lost both its own prefix and its mount (#251). Each route
got a strong edge at a path the application does not serve, and the served path
got none, with no diagnostic. A re-export is now followed to the declaration:
named, renamed, star, assigned, or through several packages. A router built in
a function, on `self`, or by a helper that returns it composes, and a name is
read in the function that uses it, so two factories may each have a router `r`.
A route on a parameter, `def register(router)`, is served where the router each
call passes is, on one path for each distinct prefix. A function-local router
with no visible mount, and a route on a router parameter whose calls are not
all read, are counted in `unresolved_mounts` and get no edge. An
`include_router` whose child is an expression or `router=` was dropped, and is
now recorded: a router named in the arguments of an included call, or of
another router's constructor, is refused, though one that reaches the call
through a list filled later is still not seen. A prefix that `**options` may
carry was read as none, and is refused. A router built twice under one name
with different prefixes is refused too, where the last one won. InvenTree
`d96174c`, a Django project, is unchanged: 42 HTTP edges and 0 unresolved
mounts.

### Fixed — the documented `--exclude-tests` figures for InvenTree are the ones the binary gives

The CLI reference and the `--exclude-tests` entry below gave InvenTree
`d96174c` figures no current build produces: `blast` of `part/models.py:Part`
falling from 333 dependents to 93, 61 of them in `tests.py`, and `match` from
2,129 to 894 ORM edges (#209). They now give what this build reports from the
checkout's root: 323 dependents to 93, 62 of them in `tests.py`, and 2,078 to
895 ORM edges. The flag's HTTP figures were 75 to 62 edges before this round;
they are now 42 to 29, because axios bases set at run time are refused (#175).
The `trace` of `StockDetail` in `pages/stock/StockDetail.tsx`, the symbol with
the most paths, now has 17 paths, not 18, and a walk over the whole `match`
graph found no symbol with more. The CLI reference names the commands that
re-derive every one of these figures. Figures in entries below that
compare a run before a change with one after it were measured when that change
was made, and later changes can move them.

### Fixed — the JSON contract names `version --json` as its one exception

The JSON contract said every document carries `schema_version`, but
`cartograph version --json` has neither `schema_version` nor `command`, so a
consumer that validates or dispatches on every `--json` document failed on it
(#208). The output is unchanged: it describes the binary, not an analysis.
The contract and the CLI reference now name it as the one exception and list
its five keys, and a test pins the documented example to the binary.

### Fixed — the secret scan reads every tracked name, and release checksums verify downloads

QG-005 listed tracked files with plain `git ls-files`, which C-quotes names
holding non-ASCII bytes, quotes, backslashes or tabs, so such a file was never
opened and a token in it passed the gate and CI (#210). The gates now list files
with `git ls-files -z`, and a tracked file QG-005 cannot read fails the gate
instead of reading as empty; symlinks are scanned as their link text, and
submodules and files deleted but not yet staged are skipped. Separately, the release's `SHA256SUMS` named each
archive under the artifact directory it was downloaded into, so
`sha256sum -c SHA256SUMS` beside an archive downloaded from the release page
verified nothing (#213). Each line now names the archive bare, as the release
page serves it; the publish job refuses a list it cannot verify that way, and CI
checks the script over a simulated release layout.

### Fixed — aliased TypeScript exports and `.js` import specifiers are followed

`export { BASE as API_BASE }` marked the local `BASE` as exported and recorded
`API_BASE` nowhere, so a URL built from the imported `API_BASE` was refused as
`ClientPrefixUnresolved` and a call to an aliased client wrapper got no `Call`
edge (#193). The exported name is now a symbol of its own, bound to the local
declaration, which is no longer exported under its own name;
`export { a as default }` is `default-exported`, as `export default a` is; and
a call through an import or export alias reaches the declaration under its own
name. Separately, a relative import written with the emitted JavaScript's
extension, `./config.js` under `node16`/`nodenext` resolution, resolved to
nothing (#221). It now reaches `config.ts` (`.jsx` → `.tsx`, `.mjs` → `.mts`,
`.cjs` → `.cts`) when exactly one such source exists and the JavaScript file
does not; discovery records which JavaScript files exist for this, and both
other cases are refused. The same issue's Python client, `from .config import
API` with `API = "/api"` in `config.py`, now resolves too: a module-level
constant is read across files when the import is unconditional, resolves to
exactly one project module, and that module binds the name exactly once to a
known value; a rebound, ambiguous or shadowed name is refused.

### Fixed — deeply nested calls no longer make parsing hang

Parsing a Python file took time that grew with the cube of how deeply calls
nest in one expression, and so did a TypeScript expression of many `fetch`
calls joined by `+`: 500 nested Python calls took 31 seconds, 400 `fetch`
terms 4 seconds (#214). Each call's scope questions (a `lambda` or
comprehension that binds its name, whether it runs later, a local that
shadows `fetch`) climbed every ancestor with a lookup that itself searches down
from the root. The Python walker now keeps the enclosing definitions, lambdas
and comprehensions as it descends, with what each binds, and the TypeScript
extractor reads each node's parent once and remembers what every ancestor
binds. The issue's files (up to 500 nested calls, 400 `+` terms) now parse in
about a quarter of a second, and nested calls or comprehensions thousands deep
in well under a second. A `+` chain thousands of terms long is still slow,
for a separate reason. Output is unchanged. Parent lookups now go through one
counted helper, and clippy rejects a direct `Node::parent` in the parser.

### Fixed — an axios base that cannot be proven for the call is refused, with the path it wrote

A request on an axios instance imported from another module was matched as if
the instance had no base, and one on an instance whose `defaults.baseURL` was
written after creation was matched on the stale base it was created with, both
as `exact` edges to the wrong route (#175). A base is now used only when it is
provable: a literal `baseURL`, or none, on an instance created once and bound
by `const`, which no module unsettles — writes its `defaults` base, replaces,
destructures or passes on `defaults`, uses its `interceptors`, or passes,
stores, returns or destructures the instance. Such an instance is now also
composed where it is imported, through re-exports and namespace imports. Any
unsettling use, in any module and under any condition, makes the base unknown
for every request on that instance; so do a request through an alias, a
receiver imported from a project module that cannot be followed, a `baseURL`
in the call's own config, and, for requests on the library and on instances
created without a `baseURL`, unsettling the library itself
(`axios.defaults.baseURL = …`). A shorthand option such as `{ params }` names
its key and no longer counts as a base override. A request whose base is
unknown was shown as `GET /` and refused as `ClientPathNotCanonical` (#218);
it now keeps its written path behind an unknown prefix
(`GET /{*}/api/orders`), is refused as `ClientPrefixUnresolved`, and the text
output of `match` says the axios base was not resolved. On the InvenTree
evaluation checkout, whose shared `api` instance has its base set at runtime,
33 `strong` edges, 6 `ambiguous` and 33 `no-match` results become
`unsupported`.

### Fixed — a base named `Base` is read by what it is, and stubs declare no models

Any base spelled `Base` was taken for SQLAlchemy's declarative base, so Django
models inheriting an abstract model called `Base` lost their tables and
`queries` edges, and a plain class inheriting a plugin `Base` became a phantom
model whose name removed a real namesake as ambiguous (#202). `Base` now makes
a SQLAlchemy model only when every binding of it that runs is a declarative
base: an import from `sqlalchemy`, a `declarative_base()`/`automap_base()`
result, `registry(...).generate_base()`, or an `@as_declarative()` class, in
the same file or traced through the project modules it is imported from.
Bindings under `if TYPE_CHECKING:` are not counted.
Separately, a `.pyi` stub beside `models.py` was counted as a second
declaration of every model it restates, which removed each as ambiguous with
its table and edges (#199); stubs no longer declare models.

### Fixed — benchmark scripts fail unreadable checkouts, run off macOS and refuse bad input

The M08 integrity check "every repository is at its pinned commit" skipped any
checkout git could not read, so a run against a missing or wrong `--mirror`
passed it and exited 0 (#192); an unreadable checkout now fails the check and is
listed under `unreadable`, and so does a dataset that pins no repository.
`run_benchmark.py` launched `/usr/bin/time -l` everywhere, which does not exist
on Windows and is not GNU `time`'s flag on Linux (#211); it now uses `-l` on
macOS and `-v` on Linux, and elsewhere, or when that `time` cannot run, runs
the analyser directly and records peak memory as `null`. A bare `--out`
filename no longer crashes it, `evaluate.py`, `build_dataset.py`,
`calibrate.py` or `recall.py` after the work is done. `compare_edges.py` exits
2 with a one-line error naming the file, as documented, on a missing file, one
that is not JSON, or one without the fields it compares, instead of exiting 1
("the runs differ") with a traceback (#212). No committed result changes.

### Fixed — a local binding no longer lets a module URL constant decide a request

A request whose URL read a name that a parameter or local of the enclosing
function also binds was resolved with the module-level constant of that name:
`const BASE = '/public'` inside a function, beside a module-level
`BASE = '/admin'`, linked the function's `` fetch(`${BASE}/orders`) `` to the
`/admin/orders` handler, in TypeScript and Python alike (#172). The parsers now
record a binding that shadows a module constant or an imported name a request's
URL reads (a parameter, a local in an enclosing function or block, a `catch`,
loop, `with` or comprehension target, a `match` capture, a `using` declaration,
a destructured name, a `lambda` parameter, `global`), and the resolver leaves the name unresolved in that
binding's scope, so the request is refused rather than resolved with either
value. Requests the binding does not reach still use the constant.

### Fixed — a helper imported in several functions keeps its Python call edges

A Python call was refused whenever any other function in the same file
imported the same name locally, even when the calling function, or module
scope, bound it to the very same helper, so views that each imported a helper
locally, or one view's redundant local import beside a module-level one, lost
every `Call` edge and vanished from `blast` (#204). An import in another
function now refuses the call only when the call sees no import of its own, or
the imports bind the name to different targets. Resolving those calls also no
longer scans the whole file for each call: each file's symbols, bindings and
imports are indexed once, so a module with tens of thousands of functions
costs time in proportion to its size, not its square (#222). Edges are
otherwise unchanged.

### Fixed — `trace` and `blast` select a table named like its class, and accept a `.\` file qualifier

A table with exactly its model class's name (`db_table = "Customer"` on `class
Customer`) could not be selected: the bare name is ambiguous, and a
`file:name` qualifier only reaches nodes that have a file, which such a table
does not (#205). A qualifier may now also be a node kind's token —
`table:Customer`, `class:Customer`, `env-var:NAME` — in `trace`, `blast` and
the MCP tools; the bare name still exits `6`. The ambiguity hint names the
command that was run and, when a candidate has no file, gives a kind-qualified
example that is checked to select it; the MCP tools give the same advice. A
kind qualifier ends at the first colon, so a route whose name contains one is
`route:GET /users/:id`, and a kind written in the wrong case (`Table:`) is
explained in the not-found hint. A file qualifier written with a leading
`.\`, as PowerShell and `cmd` complete paths, now matches the same file as
`./` and `/` on every platform; the leading `./` was stripped before
backslashes were normalised (#207).

### Fixed — a trailing slash chooses between routes that differ only by it

A backend that declared a route in both slash forms — `@router.get("")`
stacked on `@router.get("/")`, a common way to avoid FastAPI's redirect — made
every call to it `Ambiguous`, because the matcher ranked `/api/items` and
`/api/items/` equally whichever form the client sent (#200). As FastAPI, Django
and Flask do, the route whose trailing slash agrees with the client's is now
chosen, when the two are declared in the same file with the same methods and
the same segments; routes that differ in anything else still tie, and the
slash never adds a candidate. The text output of `match` also states why a
result is ambiguous: it said "N equally plausible routes" for every one,
counting every candidate, so a single candidate reached through an unknown
value read "1 equally plausible routes" (#220). It now counts only the tied
routes, and names missing evidence when that is the reason. The `--json`
output is unchanged.

### Fixed — Python route paths and request URLs are read as Python writes them

A route path or request URL split over adjacent literals (`"/api/a/" "b"`) was
recorded as an expression Cartograph does not interpret, so the route matched
nothing and the request was refused (#195); it is now the one string Python
joins them into, in route decorators, Django `path()`/`re_path()`, router and
mount prefixes and requests, and an f-string piece makes it a template. A
FastAPI route given as `path="/x"`, or declared with
`@router.api_route("/x", methods=[...])`, was never recorded (#196); both are
now routes, and a `methods=` list that is not all literal HTTP method names
leaves the methods unknown rather than reading only some of them. In an f-string, `{{` and `}}`
stayed doubled and `{x:>{10}}` lost its last brace (#216); the text is now the
text Python builds, and a substitution keeps its own nested braces. Related:
a router or mount `prefix=` written as an f-string with a substitution
(`prefix=f"/api/{V}"`) was read as its text without the substitution, so a
route served at `/api/v1/items` was matched as `/api/items`, a false edge; such
a prefix is now unresolved.

### Fixed — request bodies and later overrides no longer decide a request's URL or method

`axios.post('/orders', {url: '/preview', method: 'GET'})` was linked to
`GET /preview` as an exact match, because any object argument with a `url` key
was read as the request's configuration, including the POST body (#173). Only
a config-first call such as `axios(config)` or `client.get({url})` now has its
URL read from an object; a URL passed positionally, literal or not, is the
request's URL in `axios.post(url, data, config)`, `axios(url, config)` and
`fetch(url, init)`, as axios merges it and as a fetch init has no URL.
An options object's `method` was also the first literal one, so
`fetch('/orders', {method: 'POST', ...override})` was an exact `POST` edge
although the spread replaces it (#174). The last effective `method` now wins,
and when a later spread or non-literal value, or a computed key anywhere, may
replace it, none is recorded rather than guessed. This refusal also applies to
verb-named calls: `client.post({url, method: 'POST', ...opts})` now records no
method instead of `POST`.

### Fixed — the architecture review compares a pull request with its merge base

The review workflow diffed a pull request's head against the tip of the base
branch, so on any pull request behind `main` everything `main` gained since
the branch point was reported as removed by the pull request, and anything
`main` removed as added (#191). The "before" tree is now the merge base of the
base commit and the head, from GitHub's compare API, as in GitHub's own "Files
changed" view. A new script, `.github/scripts/merge-base.js`, asks for it,
retries once on a server error or rate limit, and fails the run if the answer
does not fit the comparison's status; it runs from the trusted base checkout,
and the binary is still built from the base commit. Because the script is read
from the base commit, a pull request whose base commit predates this change has
no script to run, and its review fails at "Find the merge base" until `main` is
merged or rebased into it.

### Fixed — `diff` reports parse failures in the before tree

A file the before tree could not parse was reported nowhere: the JSON
document's `summary.files_failed` and `diagnostics` are the after tree's, so
`diff` printed an empty comparison and `files_failed: 0`, and `--strict`
exited 7 with an error whose document named no file (#179). The `diff` result
now carries `parsing`, each tree's failed-file count and diagnostics labelled
`before` and `after`, whenever either tree has a parse problem; such a
document declares schema 1.5, and one over two clean trees is unchanged. The
text and Markdown forms name each tree's files that could not be parsed at
all, and an empty diff over such a tree is called incomplete rather than a
match; the `--strict` error counts each tree apart.

### Fixed — one unlistable directory no longer fails the whole run

A directory inside the repository that could not be listed, such as a
database volume a container created as another user, failed every command with
`invalid-path` and exit 3, and nothing was analysed (#198). Such a directory is
now skipped and named in a warning on stderr, the rest of the tree is
analysed, and the run exits as it otherwise would. The warning carries no
operating-system error text; that shows only with `-vv`. So that a call whose
route is in such a directory does not read as a finding, the directory is
also a `warning` diagnostic of kind `UnlistableDirectory` in the summary,
`match`, `trace` and `blast` documents, `diff` names it, and `--strict`
exits 7 on it. Only the path given still fails when it cannot be listed. Log
lines are no longer coloured when stderr is not a terminal.

### Fixed — redaction removes private keys and paths with spaces

`redact()`, which the tracing layer runs over every logged value, left two
kinds of value that `found_in()` reports as sensitive (#217). A private key
block went through unchanged, because the key test needs two markers that no
single word holds; it is now replaced from its `-----BEGIN ` line through its
`-----END ` line, or to the end of the text when it has none. A machine path
with a space in a directory name, such as the home directory of an account
named with a space, was cut at the space and kept the rest; it is now replaced
in full, and a Unix or macOS home path whose account name holds a space is
detected. Both functions now read the same spans, so whatever `found_in()`
reports, `redact()` removes. No current log call passed such a value.

### Fixed — `trace` is bounded, and says where it stopped looking

`trace` reported every path from the symbol, so a densely connected call
graph — 60 functions that each call 8 others — produced no answer within a
minute, and a long chain with a large `--max-depth` overflowed the stack and
crashed (#197). The walk now keeps its own stack and stops after
`--max-paths` paths (default 1000), in the order a full walk would report
them; when that cuts it, the text says so and `--json` adds
`"truncated": true` and `max_paths`. `--max-depth` accepts at most 500, and a
larger value exits `2`. The MCP `trace` tool and the desktop use the same
walk and default limit, and the MCP tool refuses a `max_depth` past 500. When
`--exclude-tests` left something out, a step whose node is in a test path now
has `"stop": "excluded-tests"` in `trace --json` instead of `chain-end`, which
claimed the chain ends in the code; the text already said so (#206). A trace
document carrying any of these declares schema 1.5; every other document is
unchanged. On InvenTree no trace is cut: no symbol has more than 17 paths
within the default depth.

### Fixed — names re-exported by a star import are followed

A package `__init__.py` that re-exports its modules with `from .order import *`
was read as not exporting anything, so a model imported through it had no ORM
access edges, a class whose base came through it was not a model, and a helper
imported through it had no `Call` edge, all without a diagnostic (#190). A
model whose base came from a star import in its own file was not a model
either, and was reported as a candidate claiming Django's own `models.Model`
was outside the analysed tree (#203). Both star imports are now followed when
the star module is in the project and what it exports is known: the names its
literal `__all__` lists, or, without one, every name not starting with `_`.
Two star modules binding the name, a star import leaving the project, an
`__all__` that is not read in full and a name bound more than once are
refused. `__all__` is read only for names the module declares, so a name a
star module re-exports and lists in `__all__` is now refused where the ORM's
old star walk, which ignored `__all__`, followed it. Model discovery and the
candidate check now resolve a base the same way, so a subclass of a project
model is never reported as a candidate. A star import in the file that uses
the name is unchanged. InvenTree's output is unchanged.

### Fixed — a `//host/path`, query-only or dot-segment client URL is no longer joined to a local route

A client URL that begins with two slashes, `fetch('//two.example/orders')`,
names another host, but it was read as the path `/two.example/orders`, and a
route such as `/{tenant}/orders` took the host as its parameter, so the graph
had a strong edge to a handler the request never reaches (#176). It is now
read as a host and refused as `ClientTargetsAbsoluteHost`, like
`https://two.example/orders`; `///host`, `/\host` and `\\host`, which a browser
reads the same way, are refused too. A client URL with no path, `''`,
`'?page=2'` or `'#top'`, resolves against the page that issues it, but it was
rooted at `/` and joined to the root route (#219). It is now refused as
`ClientPathNotCanonical`, and the text output of `match` says the URL has no
path. So is a client URL with a `.` or `..` segment, `'./orders'`,
`'../orders'` or `'/a/../orders'`, which the client resolves before sending:
`./orders` was compared as `/./orders`, and `/{tenant}/orders` took `.` as
its parameter. The `match --json` shape is unchanged: all of these use
existing refusal reasons.

### Fixed — FastAPI routes are no longer matched at a path their mount does not serve

An `include_router` whose parent or child the resolver could not identify was
dropped, so the child looked like a router mounted nowhere and its routes were
matched, with a strong edge, at their unprefixed path (#189). The application
is now recognised when built in a `create_app()` factory or as
`fastapi.FastAPI()`, and a child named through `import package.module as
alias` or a full dotted path composes. An `include_router` that still cannot
be identified marks the routers it may mount `mount_prefix_unresolved`, and
they produce no edge. A sub-application mounted with `app.mount()` is still not
followed. A route decorated on a router imported from another module now gets
that router's prefix and mounts instead of its bare path (#201).

### Fixed — only the global `fetch` is read as a request

A local function named `fetch` was observed as an HTTP request, so a string
helper produced a strong edge to a route it never calls (#177). A bare
`fetch(…)` is now observed only when no binding named `fetch` is in scope at
the call: not a module-level declaration, a parameter, a local, or an import
whose local name is `fetch`. Imports are read by the names they bind rather
than by their text, so `import { fetcher } from './lib/fetch'`,
`import 'isomorphic-fetch'` and `import createClient from 'openapi-fetch'` no
longer cost every `fetch` in the file its GET default, which turned a GET
match into an ambiguity whenever the path also had a POST route (#194).
`window.fetch(…)`, `globalThis.fetch(…)` and `self.fetch(…)` are observed as
the same global `fetch`, unless the file binds that receiver itself (#215).
A `fetch` imported from a Fetch API library (`node-fetch`, `cross-fetch`,
`undici` and others) is still observed, without the GET default, as before; a
`fetch` parameter, such as SvelteKit's `load({ fetch })`, is no longer
observed. InvenTree's `match` result is unchanged.

### Fixed — the architecture review runs again

The move to `workflow_run` (#160) left `persist-credentials` set twice in one
checkout step of `architecture-review.yml`. GitHub rejects a workflow file with
a repeated key, so the review has not run on any pull request since; each push
to `main` recorded a failed run with no jobs. The repeated line is removed; every
workflow file was checked with a YAML parser that refuses repeated keys.

### Added — Python calls to a helper that uses a model are `Call` edges

The graph had no call edge between Python functions, so a view that queried a
model through a helper stopped at the view: `blast` on the table missed it and
`trace` from it found no node (#163). A call made in a Python function or
method to a module-level `def` now becomes a `Call` edge when the helper
reaches an ORM access within four calls, resolved as the `TypeScript` client
calls are: through the file's own bindings — a `def` in the same file,
`from app.helpers import f`, `from .helpers import f`, a re-export, or a module
bound by `import app.helpers as h` or `from app import helpers` — never by
name. A call is refused when the name may not mean the helper: shadowed where
the call is made (the function-local bindings of #167, plus `lambda`
parameters and comprehension targets, which `parse --json` now marks on the
call as `bound_in_expression`), declared twice or shared with any other symbol
in its file (ADR-0011), both declared and imported, decorated, or in a file
with a star import. A call in a `lambda` body or a generator expression, which
runs only if the function's caller invokes or iterates it, is marked
`deferred` and refused. Methods (`self.x()`, `obj.x()`), classes, builtins and
third-party modules are not followed. This replaces the narrower rule of
#144, which followed only `return helper()` to a synchronous helper in the
same module; an async helper is now followed too. On InvenTree it adds
38 Python `Call` edges and 25 nodes; `blast` reaches 324 dependents of `Part`
instead of 323, and 27 of `CustomUnit` instead of 12. The edges count toward
the graph's `edge_count` but not `client_call_edges`, and a `diff` between
analyses from before and after this change reports them as added.

### Fixed — a model whose base is a third-party abstract model is reported, not dropped

A class whose base comes from a library outside the analysed tree, such as
`class AuditLogEntry(AbstractLogEntry)` with the base from django-auditlog,
was in neither `orm` nor `orm_ambiguous`: nothing said it had been seen
(#162). Whether it is a model cannot be proven from source the analysis does
not read, so no table is claimed. It is now reported as an unresolved
candidate, listed in `match --json`'s `orm` in the shape every unresolved
model has: no `table`, and a `table_evidence` naming each base outside the
tree and the module it is imported from. A class qualifies only when it also
says something only a Django model says (a field from `django.db.models`
assigned in its body, or a model-only `Meta` option such as `db_table`,
`proxy` or `indexes`), or inherits from such a class in the project; forms,
serializers, filter sets, factories, enums, exceptions and test cases do not.
A field counts however its module is bound (`models.CharField`,
`pg.ArrayField` after `from django.contrib.postgres import fields as pg`,
`django.db.models.CharField`); mptt's `TreeForeignKey` does not. A class whose
own `Meta` sets `abstract = True` is not reported, since it never has a table;
its subclasses are judged on their own evidence. A base reached through
project classes names the nearest of them.
A candidate is not counted in `totals.orm_models`, draws no node or edge,
makes no name ambiguous, and no access resolves to it. On InvenTree `d96174c`
the complete list of added classes is one, `AuditLogEntry`
(`src/backend/InvenTree/audit/models.py:322`); totals, graph and matches are
unchanged.

Public interface: `OrmAnalysis` gains `unresolved_candidates`. The `match`
JSON gains no field; `SCHEMA_VERSION` is unchanged.

### Fixed — a chained request is reported at the line of the call

A request written as a formatted chain, `api` on one line and
`.post(url, …)` on the next, was reported at the line where the expression
starts rather than the line of the call (#168). A member call's location now
starts at the method name it invokes, whether the receiver is behind `await`,
several properties deep (`client.api.v2`), written with type arguments or with
`?.`; a call to a plain name (`fetch(…)`, `axios({…})`) stays at that name.
Python follows the same rule. This moves `client_line` in `match --json` and
the HTTP edge's `line` everywhere it is shown; which calls are observed and how
they match is unchanged, and `diff` does not count a line move as a change. On
InvenTree (`d96174c`) 133 of 331 request observations, and 46 of its 75 HTTP
edges, moved down one line to their call; every match status, edge and
endpoint is otherwise identical. Comparing a new run with the M08 dataset
(`benchmarks/compare_edges.py --m08`) therefore lists a chained request's edge
as moved; the dataset and its calibrated numbers are unchanged, and CI only
checks the committed files against each other.

### Added — `--exclude-tests` leaves test code out of `match`, `blast`, `trace` and `diff`

Test code could not be left out of any answer, so on InvenTree most ORM edges
and most of `blast Part`'s dependents came from tests (#164). The four
commands now take `--exclude-tests`, which drops every relationship whose
source is in a test path under the existing rule `path-test/1`, and every
artefact left with no relationship by that; `match` also drops the decisions
for client calls observed in a test path. Only the source decides, so a route
declared in a test path keeps its production callers. `diff` filters both
trees alike. Each form says how much was left out: one `Tests excluded` line
in text and Markdown, `totals.excluded_tests` in `match --json`, and
`summary.excluded_tests` (and, for `diff`, both trees' counts in the result)
elsewhere. Only a document produced with the flag carries those fields, and
only it declares schema 1.4; without the flag every output is unchanged. The
rule is a naming convention, so a test named otherwise is still counted:
Django's `tests.py` is one. On InvenTree `d96174c` the flag takes `match` from
42 to 29 HTTP edges and from 2,078 to 895 ORM edges, and `blast` of
`part/models.py:Part` from 323 dependents to 93, 62 of them in `tests.py`
files the rule does not name.

### Fixed — a URL nothing determines is refused for what it is

A request whose whole URL is a variable or a call Cartograph does not follow,
such as `api.get(apiUrl(endpoint))` with `endpoint` a parameter, was refused by
`match` as `ClientPrefixUnresolved` with route `GET /{*}`, as if only its prefix
were unknown, while `normalize` called the same call a dynamic path (#165). Such
a URL is now kept as the expression it is, so `match` refuses it as
`ClientPathNotCanonical`, the reason `normalize`'s `dynamic-path-not-interpreted`
maps to, and its text output names the expression. A template, or a `+` chain
whose leading identifier or property is unknown, followed by known text
(`` `${BASE}/orders` ``, `BASE + "/orders"`), is still `ClientPrefixUnresolved`.
The difference between a bare `url` and a template written as `` `${url}` `` is
deliberate: the bare variable is `ClientPathNotCanonical`, while the template
is still `ClientPrefixUnresolved`, which `normalize` notes as
`template-prefix-unknown`, so the two commands agree on both. No decision
changes: on InvenTree all 331 decisions keep their status, and the 161 calls
affected (18 helper calls and 39 URL variables in the frontend) change only
their reason and their route's path, now `/` (was `/{*}`) like every other path
that is not canonical. Comparing a `match --json` from before this change with
one from after it using `benchmarks/compare_edges.py` therefore lists these
calls as changed, because their `client_route` reads `/` instead of `/{*}`. No
JSON field or enum value is added.

### Fixed — a model name rebound in a function no longer means the imported model

In a Django migration test, `Part = self.old_state.apps.get_model("part",
"part")` rebinds `Part` to the historical model, yet the `Part.objects.create()`
after it was credited to the current `Part` class (#167). The parser now records
the other ways Python binds a name — assignment (tuple, starred, annotated and
augmented too), `for` targets, `with … as x`, `except … as x` and `case … as x`
targets, `:=`, parameters and `global` — for names a call in the file goes
through, and the ORM resolver treats them as it treats a `class` declared in a
function (#155): a binding in a function shadows the model in all of that
function and the functions nested in it, a tuple or loop target in a class body
only in that body's own statements, and a module-scope or `global` binding
disqualifies the file. A parameter named like a model is now a local too, so
`def render(Order): return Order()` no longer draws an access to the
`SQLAlchemy` `Order` model (#178). Shadowed accesses are dropped, not refused.
On InvenTree this removes 117 of the 119 accesses from `test_migrations.py`
files and nothing else; the two kept construct a model the test imports inside
the function. `parse --json` lists the bindings as a new `name_bindings` array
on a file, omitted when empty.

### Fixed — a Django model whose Meta says `abstract = False` gets its table

A model whose own `Meta` said `abstract = False` was refused as abstract, so it
got no table (#161): the check read that `abstract` was assigned, not its
value. `abstract` and `proxy` are now read by value. Only a literal `True`
makes a model abstract or a proxy; a literal `False` is the same as not
assigning it; anything else (a name, a call, `not x`, `1`), the option
assigned twice, or bound other than by a plain assignment (under `if` or
`try`, in a tuple target, by `:=` or `|=`) refuses the table as unknown rather
than reading it as either. As in Django, only the model's own `Meta` decides
`abstract`: a subclass of an abstract model, with no `Meta` or with
`class Meta(Base.Meta)`, is concrete unless it says `abstract = True` itself.
`proxy` is not reset that way, so a base whose `Meta` sets it to anything but
a literal `False` refuses the subclass's table, as an inherited `app_label` or
`db_table` already did; that refusal now reads "Meta options that name or
decide the table are inherited from a base class". The refusal for an abstract model now names the
value (``Meta declares `abstract = True` ``). On InvenTree `d96174c`, `ApiToken`
(`users/models.py:92`) now gets `users_apitoken` and its model-to-table edge;
its 15 access edges were already drawn, and nothing else changes.

Public interface: the parse output gains an optional `value_bool` on Python
variable symbols whose value is a literal `True` or `False`, and records a
class-body `abstract` or `proxy` bound in those other forms as a variable with
no value. Both are additive, and `SCHEMA_VERSION` is unchanged, because the
`match`, `blast`, `diff` and `normalize` documents are unaffected.

### Fixed — a request in an object-literal method started at the file node

A request made in a function kept in an object literal, such as a Zustand
store's `fetchIcons: async () => { await api.get(...) }`, was attributed to the
file, so its HTTP edge read as "the module makes this request" (#166). Such a
property is now named by its key and recorded as a method, as the shorthand
`fetchIcons() { … }` already was. The key names the function itself, never a
qualified `store.fetchIcons`, as a class method is `create`, not
`OrderApi.create`. Only where no named function encloses the object: inside
one, the request keeps that function as its caller, as a local
`const f = () => …` does. These name nothing and keep the file: a computed
key, a numeric key, a string key that is not an identifier, a function passed
through a wrapper call (`load: debounce(() => …)`), and a key that any other
declaration in the file also bears (a function, class, method, class field,
variable, import binding, or another object's property function). A function
node is identified by kind, name and file (ADR-0011), so naming such a key
would credit the request to a function that does not make it, which review
found for `{ save: () => … }` beside a module `save`, or merge two objects'
methods into one node. On InvenTree (`d96174c`) the HTTP edges starting at a
file node fell from 6 of 75 to 2, every edge kept its target, and four true
`Call` edges appeared (`setLanguage`, `setTheme`, `setWidgets` and
`setLayouts` in `LocalState.tsx`'s store call `patchUser`); nothing else
changed. The two left are `SettingsStates.tsx`'s two stores, which both
declare `fetchSettings`.

### Added — the website can be found by search engines

cartograph.co.in now serves a `sitemap.xml` and a `robots.txt` that points to
it; both returned 404 before. Every page except the 404 page names its
canonical URL on the published domain, with matching Open Graph tags, and the
home page carries `WebSite` structured data and a title and description that
say what Cartograph is: architecture maps of TypeScript and Python codebases.

### Fixed — a long pull request keeps one architecture review comment

The review script read only the first 100 comments of a pull request, so on a
longer one it never found its own comment and posted a new review on every
push (#169). It now reads the comments a page at a time, oldest first, until it
finds its own or they run out, up to 3,000; past that it posts a new comment
and the run says why. A comment written by anyone else is still never adopted.

### Fixed — the architecture review runs on pull requests again

Every run of the review workflow had failed at startup since 2026-12-03, so no
pull request got a review comment: GitHub now blocks `pull_request_target` on
public repositories unless the owner adds an Actions policy (#160). The review
now runs on `workflow_run`, after a new `architecture review request` workflow
(`pull_request`, no permissions) completes. That keeps the trust the review had:
the workflow comes from the default branch, the engine is built from the pull
request's base commit, and the head is fetched as an archive and only read. The
pull request is looked up by its head and accepted only when exactly one open
pull request has exactly the requested commit, so a request cannot aim the
review at another pull request. The change takes effect once it is on `main`.

### Fixed — a URL helper given a primary key now reaches the detail route

A request built as `apiUrl(ApiEndpoints.part_list, pk)` was refused, because
the enum-helper support only read a helper given one argument (#125). A helper
whose branch on its second parameter is exactly the detail branch (replace an
`:id` segment, or append `{pk}/`) now resolves such a call to the detail path,
`/api/part/{pk}/`, with the key as an unknown position, so the match is strong
at most. The key is taken as present, since JavaScript takes the branch only
when it is truthy; the derivation says so, and a second argument written as
a false value (`undefined`, `null`, `false`, `NaN`, any zero, an empty string,
`void` of anything) resolves the list path instead. A
path with no trailing slash, any other placeholder, a third argument or a
spread is still refused. On InvenTree `d96174c`, 21 of the frontend's refused
calls now resolve: 6 become strong edges, all to the right detail or action
views and in agreement with the evaluation's ground truth where it covers them,
9 are ambiguous between a detail and a static route and get no edge, and 6
find no route. No existing match changed.

### Fixed — the architecture review no longer adopts a comment someone else planted

The review workflow found its own pull-request comment by a hidden marker
alone. The marker renders as nothing, so anyone who could comment could plant
it before the bot ran, and every later run then edited their comment: the
review appeared under their name, or the edit failed and the pull request
never got an accurate review (#120). A comment is now adopted only when it
carries the marker and was written by the account the workflow posts as,
which the workflow states in `REVIEW_AUTHOR` (`github-actions[bot]`, a login
no person can register). A planted comment is left alone and the review is
posted as a comment of its own. Four tests pin it, including a lower-id
planted comment beside the bot's own.

### Fixed — an ignored real-repository test no longer passes without running

The 28 tests that analyse a real checkout are ignored, because their corpora
are not vendored, and each reads its corpus path from an environment
variable. When the variable was unset they returned early, so
`cargo test -- --ignored` reported all 28 `ok` in 0.00 s having checked
nothing, which a reader could not tell from a real pass. They now fail, naming
the variable to set, through one shared `cartograph_testkit::required_env`.
Four of them also passed when the variable named a wrong or an empty
directory, because they measure rather than assert and their walkers skip what
they cannot read; each now checks its corpus as a precondition. The documented
command for the warm-cache baseline named the CLI binary, which has not held
that test since it moved to `cartograph-pipeline`, so it ran no test at all; it
now names the crate that does. Default runs are unchanged: these tests stay
ignored, and CI runs none of them.
### Fixed — the hint for an abandoned incremental update reads as one sentence

When an incremental Stage C update failed, the error's hint read "the previous
analysis was left", then 26 spaces, then "untouched": the literal had lost its
line continuation. It now reads as one sentence. A new test checks the message
and the hint, including that neither holds a run of spaces. No production path
raises this error today, only an injected failure does, so no user has seen
it; the test keeps the wording right for when one does. A sweep of every
string literal in the workspace found one more of the kind, in a lint `reason`
that appears only in the source. It is fixed too.
### Fixed — doc comments that described behaviour the code does not have

Three doc comments disagreed with the code below them. `ModelInference` and
`Confidence::MODEL_INFERENCE` described "the calibrated statistical edge
classifier fitted at M08", but M08 shipped no product change, no classifier
exists, and no analysis produces that provenance; both now say it is reserved,
and the rule that no language model may build graph structure is kept. The
`Confidence` type said no claim could be made "until M08 lands"; it now records
what M08 found. `add_edge_for_match` said a call's source is always its file,
because enclosing functions were not resolved; they have been since M07, and
the doc now describes both cases, as the existing tests pin them. Comments
only: no code changed.
### Changed — looking up an edge by its id no longer scans every edge

`ArchitectureGraph::edge` scanned all edges, which made its loop callers
quadratic: `blast`'s text table looks up one edge per reached artefact, and an
evidence bundle one per edge. Edges are now indexed by id as they are added,
the way nodes already were. The new `edge_lookup` benchmark measured 1,000
lookups at 311 µs on a 1,000-edge graph and 26.9 ms on a 50,000-edge graph;
they now take about 10 µs at every size. The end-to-end gain is smaller,
because analysis dominates. On a synthetic repository whose table reaches
20,001 artefacts, `blast` took 5.24 s and now takes 5.04 s, of which analysis
alone is 4.79 s. Output is byte-identical.
### Fixed — a call edge drawn to the wrong one of two same-named methods

The client-call trace looked a callee up by name in its file and took the
first declaration. fastapi/full-stack-fastapi-template (`162344d`) declares
`createUser` in both `UsersService` and `PrivateService` of its generated
client. So a call to `PrivateService.createUser` (POST
`/api/v1/private/users/`) was drawn, as deterministic, to
`UsersService.createUser` (POST `/api/v1/users/`). Airflow (`9b43d6a`) does
the same with `waitDagRunUntilFinished` and `getExtraLinks`.

The graph names a function by `(kind, name, file)` (ADR-0011), so two such
declarations are one node, and no edge can say which was meant. A call to a
name declared more than once in its file now produces no edge, the same way
the ORM resolver refuses a model name declared twice. The call is also dropped
before reachability is worked out, so it no longer makes its caller look as if
it reaches a request. That was the known limitation "a call to the function
can appear to reach the method's requests", listed below.

A caller may still share its name. The call site, which the edge cites, says
which declaration made the call, and such a name is never a callee, so it
cannot pass reachability on.

A function declared inside another does not make its name ambiguous to a call
from elsewhere: nothing outside that function can import or reach it. It still
counts for a call made inside the function that holds it, which may mean it,
and for every call if it makes calls of its own, since those are credited to
the name it shares. Review found the first version refusing
`import { save } from './api'; save()` because `api.ts` also had a `save`
nested in another function, an edge `main` drew correctly. The edge now cites
the declaration the call reaches, not the first in the file. No edge on the
pinned corpus changed with this refinement: every one compared identical.
### Fixed — a variable holding a call's result was taken for its caller

The client-call trace named the caller of a call by whichever recorded symbol
spanned its line. In fastapi/full-stack-fastapi-template (`162344d`),
`const user = await createUser(...)` sits in an anonymous Playwright test
callback, and the trace drew "`user` calls `createUser`". `user` is what the
call returns. Airflow's `export const test = base.extend({...})` was named the
same way.

Requests already take their enclosing function from the parser's scope rule:
a function, a method, or a top-level `const` bound to a function (T-004), not
a binding inside a callback (R-07) and not a `let` (S-11). Every call site now
records that scope too (`CallSite::enclosing`), and the trace uses it. A
request and the call that makes it can no longer disagree about which
function they are in.

Measured on the pinned corpus, old binary against new, `Call` edges only (no
other kind changes):

| Repository | Before | After | Removed |
|---|---:|---:|---|
| full-stack-fastapi `162344d` | 2 | 0 | 2, both false |
| Airflow `9b43d6a` | 945 | 928 | 17: 8 cited the other class's declaration; 8 cited the right one in a merged node; 1 true call whose only path to a request ran through one of those |
| Zulip `0ce8f62` | 120 | 120 | none; the whole output is byte-identical |

The template's other edge, `user calls createUser`, existed only because of
the first. It also has a defect of its own, which is not fixed here: `user` is
a variable holding the call's result, and it was taken for the function making
the call.
| full-stack-fastapi `162344d` | 2 | 1 | `user calls createUser`, false |
| Airflow `9b43d6a` | 945 | 943 | `test calls setAllTaskInstanceStates`, false; `DagRunSelect calls useGridRuns`, whose binding holds `forwardRef(...)`'s result |
| Zulip `0ce8f62` | 120 | 115 | two callers bound with `export let`, which S-11 does not let name a function, and the three calls that reached a request only through them |

The six true calls lost are callers the parser has never named for a request
either.

The scope of a call in a class body, a field initialiser say, is the class,
and a class makes no call. The trace now takes a scope as the caller only
where a callable of that name holds the call; otherwise a method elsewhere in
the file sharing the class's name was drawn as the caller (found in review).
The corpus has no such call: the counts above are unchanged by it.
### Fixed — three gates passed outside a git checkout having checked nothing

QG-001, QG-005 and QG-006 take their file list from `git ls-files` and
ignored its exit status. Outside a checkout git exits 128 with nothing on
stdout, so the list was empty and all three passed. Reproduced on a
`git archive` export of this repository with a Groq-shaped key and a
prohibited `redis` dependency planted in it: three passes. Made into a
checkout, the same tree fails QG-005 and QG-006.

A failed listing now fails the gate that asked for it, with git's own
message and "run the gates from a git checkout". A checkout with nothing
tracked still passes. Four tests in `test_run_gates.py` cover it.

### Fixed — the secrets gate skipped every TypeScript file and had no Groq pattern

QG-005's definition says it scans every tracked file. It read only files
whose extension was on a list written before the desktop, the docs site and
the npm wrapper existed: 128 of 858 tracked files went unread, including all
77 TypeScript and 27 JavaScript files. It also had no pattern for a Groq key,
the one credential Cartograph handles (`cartograph-ask`, M16), although the
Groq tests assemble their fake key at runtime precisely because "QG-005 scans
tracked files for exactly this shape".

The gate now reads every tracked file and recognises Groq `gsk_` keys and
GitHub fine-grained `github_pat_` tokens. On this tree it still passes: the
newly read files hold nothing it looks for. Eleven tests, run by `make gates`
and CI, prove it finds what it looks for in each file type, including binary
ones, and stays quiet on a clean tree, a bare prefix and the fixtures' runtime
form.
### Fixed — CI never ran the confidence-calibration tests

`ci.yml` says it runs exactly what `make check` and `make gates` run. Since
M08 (`37288f8`), `make gates` has also run `benchmarks/m08/test_calibration.py`
and CI has not: the last green run on `main` (`cf354d5`) never mentions it. A
calibration that swaps the Wilson interval for the normal approximation (the
mistake `wilson`'s docstring warns against) passed every check CI ran; only
this suite fails it. It now runs in CI on Linux and Windows, beside the other
benchmark tests.
### Fixed — a class declared inside a function was taken for the model of that name

M08's one false positive (FW-12, left unfixed then on purpose): a PostHog
test declares `class Element: pass` inside a function and constructs it, and
the ORM resolver drew the access to PostHog's `Element` model. Name resolution
only sees module-scope declarations, so the nested class left the name looking
unbound, and an unbound name is allowed through.

Python makes a name bound anywhere in a function local to all of it and to
the functions nested in it. A `class` or `def` of the model's name declared
directly in a function containing the access now shadows the model there,
including over an import. Elsewhere in the file the model still resolves, and
a class nested in a class body does not count.

Measured on the pinned corpus, old binary against new (`orm-access` edges
only; nothing else changes):

| Repository | Before | After | Removed |
|---|---:|---:|---|
| PostHog `2dd790a` (Python files) | 21,363 | 21,361 | `Element` (FW-12), and `setUp` → `Node`, where `setUp` declares `class Node(AssistantNode)`; both false |
| Zulip `0ce8f62` | 3,044 | 3,044 | none; output byte-identical |
| full-stack-fastapi `162344d` | 0 | 0 | none; output byte-identical |

Still not seen: an assignment or a parameter of the model's name inside a
function, which the parser does not record (`docs/resolver/orm.md`).
### Fixed — a class-based view's `queryset` links the view to its model (#126)

A Django REST Framework view names its model on the class, often through a
mixin: `queryset = Company.objects.all()`. Cartograph recorded only calls made
inside a function, so none of these produced an edge, and a request reaching a
class-based view stopped at the view instead of continuing to its table.
InvenTree's API has 149 of these assignments. Corrected, each with a
regression test:

- **A class whose body assigns `queryset = Model.objects.<method>(…)` accesses
  that model.** The edge starts at the class, the node a URL conf's
  `View.as_view()` already resolves to, so the trace runs request → view →
  model → table. The value must start with the manager call: a chain such as
  `.select_related(…).all()` counts, and a wrapper such as
  `only_active(Model.objects.all())` does not. `models.Company.objects` and
  `common.models.Company.objects` are followed through the module's import.
- **A class that inherits its `queryset` accesses that model too.** The
  attribute is found the way Python finds it, in C3 method resolution order.
  Mixins and bases are followed across files, including dotted bases such as
  `mixins.CompanyMixin`. The search stops, and nothing is claimed, when a base
  the analysis cannot read comes first: DRF's `GenericAPIView` assigns
  `queryset = None`, so `class V(ListAPIView, CompanyMixin)` does not inherit
  the mixin's queryset. The evidence names the class the queryset is read from.
- **What cannot be read is refused rather than guessed.** A `queryset`
  override under an `if` or `try`, or as a method or property, stops the
  search: the base's queryset is not claimed for it. A value naming two models
  names neither; one that is an argument of another call, such as a `Prefetch`, does not count. Only module-level classes declared once in their file are
  read, and the order of each class is computed once.
- **Python module lookup no longer scans every path in the repository.**
  Resolving every class base made that scan dominate: Sentry first ran 1.8
  times slower (436 s against 243 s). Paths are now indexed by their
  `/`-anchored suffixes once, with the same answers. Sentry runs in 26–44 s
  against `main`'s 222 s, and Plane in 2.7 s against 8.8 s, warm.

Measured against `main` at `8d0e126`. On InvenTree there are 232 new class
edges, and 31 of 69 HTTP edges now end at a view that reaches a model (none
did). On the evaluation's ground-truth sample of 30 views, 25 of 38
view-to-model links are found (none were) with no wrong link. The 13 not found are
11 accesses inside methods and 2 querysets of third-party models. Label Studio
gains 64 edges and Paperless-ngx 18; Plane, Redash and Sentry are unchanged. No
existing edge changed in any of the six repositories. `serializer_class` and
`get_queryset()` are not read (see [the ORM notes](docs/resolver/orm.md)).

### Fixed — M17 analysis and reporting audit

- Track branch commits in CLI builds, report match diagnostics and honour strict
  parsing across analysis commands, including both trees in a diff.
- Distinguish HTTP calls made from test paths. Mark unconfirmed router mounts
  and uncalibrated match scores in JSON.
- Refuse incompatible bare fetch requests, compose literal Axios client bases
  and compare canonical HTTP contracts even when both functions keep their names.
- Trace direct same-file Python returns to ORM helpers. Resolve a guarded
  TypeScript URL helper with a single string enum argument.
- Compose literal FastAPI application prefixes. A settings default yields
  review candidates only. See the [verification record](docs/development/m17-audit.md).

### Fixed — directories named `build`, `dist`, `coverage` or `target` are analysed when they hold the project's own source directly (#123)

Discovery skipped every directory with one of those names, at any depth, as
build output. On InvenTree that dropped the manufacturing app, a Django package
called `build` holding the `Build`, `BuildLine` and `BuildItem` models, and nine
frontend files under `pages/build/` and `tables/build/`. Nothing said so: the
summary still read `every file parsed cleanly`. Corrected, each with a
regression test (the terminal interface's are scripts run by hand):

- **A directory with one of those names is read only when `__init__.py`, or a
  TypeScript file that is not a declaration and has no compiled JavaScript of
  the same name beside it, sits directly inside it, and no pip `*.dist-info`
  directory does.** `__init__.py` makes it a regular Python package. A loose
  `.py` file is not enough, since mypyc and protoc write loose files into
  `build/`. `tsc` writes JavaScript and declarations into `dist/`, and
  setuptools copies a package a level down, into `build/lib/`. A `*.dist-info`
  directory is the record `pip install -t` leaves beside each package it
  installs. A function staged for deployment holds its package's
  `__init__.py` as well as its vendored dependencies, and reading it would
  duplicate every module and model and erase the edges into the real ones. An
  `.egg-info` does not count: setuptools writes one beside a project's own
  `setup.py`. Hidden directories, `node_modules`, `__pycache__`,
  `site-packages`, `venv`, `.venv`, `migrations` and `cdk.out` are skipped
  whatever they hold.
- **Every directory skipped by that rule is reported**, with the rule rather
  than a conclusion about its contents. It appears on a `skipped` line in the
  summary and at the end of `trace` and `blast` text, and in those two
  commands' hint when a symbol is not found. It is in a new
  `repository.skipped_directories` list in every `--json` document that
  describes a repository, and in the error when nothing was left to analyse.
  The summary's diagnostics line now reads `every analysed file parsed
  cleanly`.
- **Every build-named directory the rule read is named too**, on a `read as
  source` line in the summary and in a new
  `repository.read_build_named_directories` list. The rule reads what a
  directory holds, not how it was made, so a stale copy of the project's
  source in `build/` is read; this line is where it shows.
- **`diff` reports both trees' skipped lists**, in a new `result.skipped`,
  since its envelope describes only the after tree. Its text and Markdown
  forms name them, and warn about a directory one tree skipped and the other
  read: everything below it appears as added or removed although no code
  changed. "Read" is checked against the other tree's files, so a directory
  present in one tree only, such as an untracked `dist/` beside a fresh
  worktree, gets no warning. The warning names five directories and counts
  the rest. Markdown puts each path, and the rule's `__init__.py` and
  `*.dist-info`, in a code span, whose fence is longer than any run of
  backticks in the path; a control character in a path (a line break) is
  shown as its Unicode control picture, so it cannot end the note.
- **`cdk.out` is skipped whatever it holds.** `cdk synth` copies each Lambda
  function's code into `cdk.out/asset.<hash>/`, and reading the copy made
  every route and model it duplicates ambiguous. This predates the rule above.
- The JSON contract moves to 1.3. It adds fields and changes no 1.2 field.
  Every 1.3 document that describes a repository carries both lists, and
  every `diff` result carries `skipped`. An error document carries neither.
- **The pipeline and its incremental tests share the rule.** The incremental
  engine's test walker calls discovery's `skip` instead of keeping its own
  list, and copies files by the same case-insensitive extension test. The
  terminal interface's folder scan mirrors the rule, ASCII case folding
  included, its check compares its name lists with discovery's both ways, and
  its summary screen names the skipped folders, paths first.

Measured with the summary and `match --json` before and after: InvenTree reads
25 more files (the 16 of the `build` app that are not migrations, and the 9
frontend ones) and gains 304 graph edges, every one to or from those files. It
loses none, and its HTTP edges are unchanged. Sentry reads the 7 files of its
`sentry.build` package, which change no edge. Plane, Label Studio,
Paperless-ngx and Redash are unchanged edge for edge and in every total. The
read list names InvenTree's three build-named source directories and Sentry's
`src/sentry/build`, and is empty for the other four
([BUG-0011](agentos/artifacts/bugs/ART-BUG-0011-build-named-source-skipped.md)).

Known limits. The rule reads what a directory holds, not how it was made, so
it can be wrong both ways:

- **Read although it is output.** A plain copy of a package into `build/`
  (`cp -r`, no `pip install -t`) is read. Its duplicates can erase correct
  edges, and a stale copy's routes and models give confident edges into the
  copy: a call to a route deleted from the source matches the copy's route
  instead of being reported as having no match. The `read as source` line
  names every build-named directory read, so such a copy can be seen there.
  Output that holds `__init__.py`, or TypeScript with no JavaScript beside
  it, is read. One `.ts` file that is not TypeScript, such as an MPEG
  transport stream or a Qt translation, makes the whole build-named directory
  read. Ignore rules are not consulted.
- **Skipped although it is source, and reported.** TypeScript compiled in place
  (`tsc` with no `outDir`, the layout `cdk init` creates) puts `index.js`
  beside `index.ts`, so a build-named source directory compiled that way is
  skipped. Only the directory itself is examined, so one whose source sits
  only in subdirectories is skipped too: a namespace package, a Next.js
  `app/build/[id]/` or SvelteKit `routes/build/[id]/` segment, a monorepo's
  `packages/build/src/`. A build-named directory that cannot be listed is
  skipped and reported with the rule, although nothing in it was checked.
- **Not shown everywhere.** A JSON error document carries no `repository`
  object. The symbol-not-found and no-sources errors name the skipped
  directories in their hint; other errors do not. The text forms of `parse`,
  `normalize` and `match` do not name the skipped directories; their `--json`
  documents do. `normalize` with nothing left to read reports 0 files rather
  than an error. The directories read because they hold source are named only
  on the summary's line and in `--json`: not in the text of `trace`, `blast`,
  `parse`, `normalize` or `match`, not in any form of `diff`, and not for
  `diff`'s before tree. The MCP server's `map`, `trace`, `blast` and `diff`
  answers and its symbol-not-found errors, the terminal interface's trace,
  blast, gaps and map screens, the desktop window and the browser explorer
  show neither list.

### Fixed — Django URL lists mounted through a dotted name are composed, and an entry not known to be served where it is placed is never joined (#122)

Evaluating InvenTree found three false HTTP edges: `GET /part/` joined to
`SupplierPartList`, which is served at `/api/company/part/`, and two calls to
`/user/` joined to `UserSettingsList`. InvenTree mounts its API lists with
`include(part.api.part_api_urls)` after `import part.api`, a form the URL-conf
composition did not resolve, so each list looked mounted by nothing and was
served at the root. Corrected, each with a regression test:

- **A name in `include(...)` is read through the bindings in force at the
  mount.** The module-level imports before it bind a dotted name's first
  part: `import a.b`, `import a.b as c`, `from p import c` and relative imports
  bind a module, so `include(part.api.part_api_urls)` mounts that list, and
  `include(shop.urls.urlpatterns)` the whole module. A bare name is also the
  list the file assigns to it before the mount (every one, as alternatives),
  so
  `urlpatterns = [path("api/", include(urlpatterns))]` mounts the earlier
  binding, never itself. A name with several bindings — an import and an
  assignment, or two imports in `try`/`except ImportError` or `if`/`else` —
  mounts every one, since this analysis does not tell branches apart. An
  import inside a function binds nothing; a mount inside a function reads
  every module-level binding. A name that is an object — declared
  in the file, imported as one, or an attribute a package declares or rebinds
  by import — still mounts nothing.
- **A list spliced into `urlpatterns` is a mount.** `urlpatterns = [...] +
  api_urls`, `urlpatterns += api_urls`, `urlpatterns.extend(api_urls)` and
  `urlpatterns = api_urls` mount the list with no prefix, as a `*spread` does,
  and a lone `[*a.b]` is read as a spread.
- **Mounts that agree compose, and test modules never move production code.**
  A module or list every mount places under the same prefix is placed there,
  where before it was placed as written. A mount written in a test module
  (`tests/`, `test*.py`, `*_test.py`, …) never places a production module or
  list production also mounts: InvenTree's `test_serializers.py` has
  `urlpatterns += backendpatterns`. Production code only test modules mount
  under a prefix (a root conf wrapped at `testing/`, a reusable app its test
  conf mounts) is marked, never joined at the test prefix or the root.
- **An entry not known to be served where it is placed is never joined to a
  request.** Each entry's placement is checked against every path it can be
  served on. A module nothing visibly mounts is served from the root only if it
  binds `urlpatterns` at module level (assigned, imported, or star-imported
  from a module that binds it) and so could be `ROOT_URLCONF`. An entry placed
  elsewhere than those paths — under a module mounted by something unresolved,
  a regex or variable mount, a cycle, or mounted twice under other prefixes —
  carries `MountPrefixUnknown`. It still rivals where it is placed. When the
  call would be `Exact` or `Strong` with it ranked first, the call is refused
  with the new `RoutePrefixUnknown` reason instead of being handed to the route
  behind it, and the text `match` output names that route. The summary now
  describes `unsupported` as "could not be linked safely".
- **A call is never joined to an `int` parameter that faces a literal with no
  digit.** Django, Starlette and Flask match `int` against digits only.
  Composing InvenTree's part API correctly would otherwise have joined its
  tests' calls to `/api/part/sale-price/` (served by InvenTree's own
  `moved_path` helper) to `<int:pk>/`. When every candidate is refused the call
  is no match; when the best is, it is ambiguous. No rival is promoted. A
  literal with a digit (`5.json`, `2024-05`) and a placeholder (`{id}`, `:id`)
  keep the result they had.

Measured with `match --json` before and after, on six repositories: InvenTree
goes from 14 HTTP edges to 20. It loses the three false edges and two
(`/barcode/`, `/plugins/{}/activate/`) that reached the right view only because
client and route both lacked the same `/api/`. It gains eleven, all correct:
its own API tests' calls to `/api/part/{pk}/`, `/api/bom/{pk}/`, `/api/action/`
and `/api/webhook/{endpoint}/`, which now meet the routes at the paths Django
serves. Routes composed rise from 208 to 249. Plane, Label Studio,
Paperless-ngx, Sentry and Redash are unchanged edge for edge and in every
total. The new refusal fired on none of them; it guards the case where an
entry not known to be served where it is placed outranks a known route
([BUG-0010](agentos/artifacts/bugs/ART-BUG-0010-unmounted-urlconf-served-at-root.md)).

Known limits: a module that binds `urlpatterns` and is mounted only by
something this analysis cannot follow (the legacy `url()`, an `include(...)` of
a call, a dotted path that matches several files) is still a possible root;
a dead binding of a mounted name is mounted too; test modules are recognised
by name; entries appended to a mounted list with `+=` or `.append()` are
placed with the module; `i18n_patterns` entries are placed without the
language prefix ([urlconf.md](docs/resolver/urlconf.md)).

### Fixed — a name in the architecture-review comment can no longer inject Markdown

`cartograph diff --markdown` wrote artefact names into its tables as plain
text, escaping only `\` and `|`. Names come from the analysed code, which in
the architecture-review Action means from the pull request's author. A Django
table named `[docs](https://…)`, `![x](https://…)` or `<img src=…>`, or named
after a GitHub user, rendered as a link, an image or a live @-mention in the
comment the bot posts, and GitHub's own renderer confirmed each one. A
backtick in a file name also closed the code span around the "Observed at"
path. Every name and path is now one inert code span. Its fence is longer
than any run of backticks inside it, `|` is escaped the way GFM tables
require, and a control character, which could end a table row, is shown as
its Unicode control picture. The comment shows exactly what the code says.

### Fixed — the evidence-bundle tests pass on a fresh checkout, whatever runs first

`cartograph-pipeline`'s `evidence_bundle_real.rs` analyses the cross-language
fixture in `crates/cartograph-cli/tests/fixtures/blast`, which its header calls
vendored. It was not: `blast_cli.rs` wrote it at run time, and `.gitignore`
kept it out of the repository. `cargo test --workspace` passed only because
cartograph-cli's test binaries run before cartograph-pipeline's; on a fresh
checkout, `cargo test -p cartograph-pipeline` failed all five of those tests
with "`blast` does not exist". The three files are now committed, byte for
byte as the test wrote them, and `blast_cli.rs` reads them rather than writing
them, so no test writes into the source tree. A regression test reads them
with `include_str!`: a missing fixture is a compile error, which no test order
can avoid.

### Fixed — a false edge and refusals found by a tenth independent review

A tenth review found one false edge introduced by the ninth round's
corrections and three needless refusals. Corrected, each with a regression
test:

- **A self-documenting substitution (`f"{x=}"`) is not the bare name.** It
  renders `x=` followed by the value's representation. Any interpolation
  with more than its braces and its expression keeps its whole text, which
  no evaluator form accepts.
- **A class body is found by position, not by name.** A method named like a
  class, or a class written inside a function, is not a module-level class
  body, and its request is not a load-time read. A class inside a
  module-level class still is. (A function called while the module loads runs
  its class bodies then; that is the documented module-level call limit.)
- **A read after the assignment on its own line sees the new value**, so it
  no longer refuses the constant.

Known limits, each reproduced by the review:

- After a star import, an assignment in a `try` or `with` body is refused,
  as one under `if` is, although it always runs.
- A lambda or generator expression in a class body, or at module level,
  counts as running while the module loads.
- After a star import, a constant assigned after `;` on a line is refused, as
  any assignment not in column 1 is.
- An implicitly concatenated string (`"/api/a/" "sub/"`, with or without an
  f-string) is never bound as a constant.
- An f-string operand of a `+` chain is read as a direct f-string is, so a
  runtime prefix (`f"{HOST}/api/" + "x/"`) now refuses the value instead of
  being dropped.

### Fixed — false edges found by a ninth independent review

A ninth review found no false edge introduced by the eighth round's
corrections outside the documented `global` limit. It found an older parser
defect and three small gaps. Corrected, each with a regression test:

- **An f-string operand of a Python `+` chain keeps its substitutions.**
  `f"/api/{VERSION}/" + "orders/"` was read as `/api/orders/`, dropping
  `{VERSION}`, and matched a shorter route with confidence. Its substitutions
  are now operands of the chain. A substitution with a format spec or a
  conversion (`{n:03d}`, `{x!r}`) is not read as the bare name, in any
  f-string.
- **A request in a class body runs while the module loads**, so it is a read
  between an import and the assignment, as a module-level request is.
- **A conditional assignment after a Python star import is not a constant**,
  as one after a named import already was.
- **A read on the assignment's own line, after `;`, sees the earlier
  import.** *(This holds through the column rule: such an assignment is not
  in column 1. The tenth review's corrections, above, withdraw the separate
  line rule, which also refused reads after the assignment.)*

Known limits, each reproduced by the review:

- An import under `global` or `nonlocal` in a nested function or another
  method rebinds the name beyond the body that imports it, and is not seen
  (the documented `global` limit).
- A read that names the constant between its import and its assignment
  refuses it for every use, including requests made after the module loads.

### Fixed — lost edges found by an eighth independent review

An eighth review found no false edge introduced by the seventh round's
corrections, and correct constants they refused. Corrected, each with a
regression test:

- **Only a read that names the constant sees the import.** Any module-level
  assignment between an import (or star import) and the constant's own
  assignment used to refuse it, such as `logger = logging.getLogger(…)`. Now
  only a string constant or a module-level request whose expression names the
  constant does. A read on the import's own line, after `;`, counts.
- **A function-local import hides the constant only in its innermost body**,
  not in the whole module-level class or function around it: a sibling
  method, or the outer function of a nested one, still reads the constant.
- **A function-local import is applied when the request's URL is resolved**,
  now tested end to end.

Known limits, each reproduced by the review:

- An import in a class body hides the constant from that class's methods,
  which in Python cannot see class-body names.
- A constant derived at module level from another constant (`URL = P +
  "/x"`) is read with the request's own view of `P`: a function that imports
  `P` locally does not get the module-level `URL`.
- A request run while the module loads, by a module-level call between an
  import and the assignment, is resolved only with the final value.
- In a URL conf, a view name used inside the function that builds the routes
  is resolved at module level: a parameter or a nested `def` of that name is
  not seen.

### Fixed — false edges found by a seventh independent review

A seventh review found that the sixth round's two rules guessed in uncommon
cases. Corrected, each with a regression test (the one-line `def` route's
test was added with the eighth review's corrections):

- **A route inside a function may run at any time after its `def`.** Its use
  now spans from its own line to the end of the module. A star import before
  a local view that the function may see refuses the view, whether the
  function is called before or after the view's `def`, by a later statement or
  by a decorator. A one-line `def` counts as a body.
- **A class body runs where it is written**, so a route in it sees the
  binding at that line.
- **A module-level read between an import and the assignment sees the
  import.** `from cfg import P`, then `URL = P + "sub/"`, then `P = "/api"`:
  `P` is no longer read as `/api`. The same holds for a star import.
  *(Narrowed by the eighth review's corrections, above: only a read that
  names the constant counts.)*
- **A function-local import hides the module constant only inside its
  body.** A request in that body no longer reads the module constant; a
  request elsewhere still does. *(Narrowed by the eighth review's
  corrections, above: the innermost body.)*

Known limits, each reproduced by the review:

- A route built in a `lambda` is taken at its line.
- An import under `global` in a function rebinds the module constant, and is
  not seen.
- A statement written after a backslash continuation of a compound statement
  header (`if x: \` then a line in column 1) is read as unconditional.
- `try: from cfg import P` / `except ImportError: pass` before an
  unconditional `P = "/api"` refuses `P`, although the assignment always wins.
- `from cfg import P; P = "/api"` on one line refuses `P`.

### Fixed — false edges and lost edges found by a sixth independent review

A sixth review found two uncommon false edges introduced by the fifth round's
URL-conf rule, correct constants that round refused, and one older false edge
in the constant rules (a tuple rebinding, listed below as a limit). Corrected, each with a regression test:

- **A URL conf's star import counts until the last use of the name.** One
  answer serves every route that names a view, so a second route after the
  star import (`urlpatterns += [...]` under `if settings.DEBUG:`) refuses the
  local view; an earlier route that did see it is refused with it.
- **A route written inside a function runs when the function is called**,
  which is treated as the end of the module: a star import after the `def` of
  that function may rebind the view, and a view defined after the function
  but before the call is its binding. *(Corrected by the seventh review's
  corrections, above: the call's position is not read, so such a use may run
  at any time after the function's `def`; and a class body runs where it is
  written.)*
- **A TypeScript `export * from` binds nothing locally**, so a barrel
  `index.ts` that declares a base URL and then re-exports modules keeps the
  constant, for itself and for its importers.
- **A Python import inside a function or class body binds that body's name**,
  not the module's, and an unconditional import written before the
  assignment is overridden by it. Either kept a module constant from being
  read. *(Narrowed by the seventh review's corrections, above: reads inside
  that body, and module-level reads between the import and the assignment,
  see the import.)*
- **An object-literal method is not a binding** of its name at module level.

Known limits, each reproduced by the review:

- A Python constant rebound by a tuple assignment (`P, Q = "/x", 1`) keeps its
  first value, as do the forms listed above (`for`, `global`, `+=`, `with`,
  `:=`).
- An import under `if TYPE_CHECKING:` refuses a module constant of the same
  name, although it never runs.
- A Python star import after a module constant refuses it, even when the star
  module binds no such name.
- A function or class declared inside a top-level callback counts as a
  module binding of its name, as a `const` there does.

### Fixed — false edges found by a fifth independent review

A fifth review found two false edges introduced by the fourth round's URL-conf
rule, one correct edge it had lost, and older false edges in constant
binding. Corrected, each with a regression test:

- **A URL conf's use sees the last binding before it.** A view defined
  *after* `urlpatterns`, behind a star import, was drawn to the local `def`;
  Python built the list with the star import's function. A `def` under a
  module-level `if`, `try` or `with` after a star import is refused, because
  the star import's binding is used when the branch does not run. A star
  import written after the use does not affect it. *(Narrowed by the sixth
  review's corrections, above: after the last use, and a use inside a
  function counts as running at the end of the module.)*
- **A star chain that cannot bind the view keeps the local view**: a nested
  star module that binds no such name, or a chain that leads back to the URL
  conf itself.
- **A constant rebound by a `def`, a `class` or an import is not a
  constant**, including the common `try: from cfg import P` /
  `except ImportError: P = "/api"` fallback, and a star import written after
  the assignment.
- **A name the file declares is never supplied by an import of the same
  name**, so a `const` inside a block or callback no longer replaces an
  imported constant, and the import no longer replaces it either.
- **A bare annotation (`P: str`) binds no value**, so `P: str` followed by
  `P = "/api"` is bound again. A TypeScript `interface` or `type` of the same
  name as a `const` does not rebind it.
- **Constant collection is linear again.** The fourth round's duplicate check
  was quadratic in a file's constants (30,000 constants: about 6 s).

Known limits, each reproduced by the review on constructed code:

- A URL-conf star module that binds the view by a tuple assignment, a `for`
  target or `global` is not seen.
- A Python constant rebound by `with … as P` or `:=` keeps its value.
- A `const` inside a block or callback is not a constant, so a request inside
  that callback using it is not resolved (a recall cost).
- A function-local or parameter with the same name as a module constant is
  still read as the constant (the scope-insensitive lookup, documented
  above).

### Fixed — false edges found by a fourth independent review

A fourth review found no false edge introduced by the third round's
corrections, one correct edge they had lost, and older false edges in the same
functions. Corrected, each with a regression test:

- **A `let` or `var` is not a constant.** `let API = '/api'` followed by a
  module-level `API = …` was read as `/api`. Only a TypeScript `const` binds.
- **A name declared twice at module level is not a constant.**
  `BASE = BASE.replace(…)`, a reassignment under `if`, and a `const` of the
  same name declared again inside a block made the first, or the last, value
  win. *(Extended to `def`, `class` and import rebindings by the fifth
  review's corrections, above.)*
- **A star import written before a local view does not rebind it**, nor does
  a star module that has the name only as a method. Both were refused by the
  third round's rule; they are drawn to the local view again. *(Narrowed by
  the fifth review's corrections, above: it holds when the view is defined
  unconditionally before its use.)*
- **A star module that binds the view by import, or through a star import of
  its own, may rebind it**, and the view is refused. *(A star chain that
  cannot bind it, or that leads back to the URL conf, no longer refuses;
  see above.)*
- **A comment inside parentheses, or a non-null `!`, does not hide the
  string.** `( # legacy\n "t")` and `'/api'!` are read again.

Known limits, each reproduced by the review on constructed code:

- A Python constant changed by `+=`, a `for` target, `global`, or an
  `import … as` of the same name keeps its string value. *(`import … as` is
  refused since the fifth review's corrections; the rest remain.)*
- A `Meta` option set inside an `if`, by a tuple assignment, by `+=` or as a
  `for` target is not seen, and neither is a `Meta` rebound after its class,
  nor a model's whole `class Meta` declared under `if`/`else`.
- A model base bound in a star module by a tuple assignment is not seen.
- A model base rebound after its class declaration (`Mix = Labelled`, a later
  import of the same name, or a later project star import) is read as the
  class. A star module that declares the base and then star-imports another
  module is read as declaring it.
- `__all__` is not read: a star module that declares a view but excludes it
  from `__all__` still refuses the local view.
- Further rare TypeScript rebindings of an imported axios are not seen: a
  `for (var …)` used after the loop, a declaration in a different `switch`
  case, a generator function's own name, `using`, and declarations inside a
  `namespace`.
- An f-string's doubled braces are not collapsed: `f"ord{{ers}}"` is read as
  written.
- `export let API = '/api'` is no longer bound even when it is never
  reassigned: a recall cost of the `const`-only rule.

### Fixed — false edges found by a third independent review

A third review of the corrections above reproduced false edges in the same
classes they claimed to close, and correct edges they had lost. Each is
corrected, with a regression test:

- **A constant is bound only when its value *is* a string** (T-010). The
  parser now records where each variable's value is, with parentheses,
  `as` and `satisfies` looked through, and a string is the value exactly when
  its span is that span. Positions alone had mistaken `isProd ? PROD :
  '/internal'`, `cfg.base ?? '/internal'`, `x || '/internal'`, a value split
  over lines and `db_table = N*"t"` for the literal, and refused
  `'/api' as const`, `('/api')`, `const A = '/api', B = '/x'` and an aligned
  `db_table     = "t"`. A chained `db_table = x = "t"` and an annotated
  `db_table: str = "t"` are read.
- **A default value or a type does not shadow axios.** `function f(c = Ax)`,
  `{ k = Ax }` and `k: typeof Ax` *use* the imported name; they were counted
  as rebinding it and the request was dropped.
- **More rebinding forms shadow axios:** a `for … of`/`in` target, a `for`
  initialiser, a declaration in a `switch` case, a `var` anywhere in the
  function, a named function expression, and a renamed destructuring
  (`{ client: Ax }`).
- **A star module that binds a base by assignment, or by an import from
  outside the project, is not skipped.** Another star module's class of the
  same name used to win; the table is now refused. A tuple assignment
  (`Mix, Other = Labelled, None`) is not seen (a limit, listed in the fourth
  review's entry).
- **A base declared twice in its module (`if`/`else`) is not read**, and the
  table is refused.
- **`class Meta(object):`** in a base is a plain `Meta` again; it had refused
  the child's table.
- **A view defined in the URL conf and star-imported over is refused**: a
  star import written after the `def` whose module is outside the project, or
  binds the name at module level by declaration, by import, or through a star
  import of its own. A star import written before the `def` does not rebind
  it.
- **`import shop.legacy as Order` conflicts with `from shop.models import
  Order`**, so neither is drawn.
- **A library base named `Model` is named as an assumption** in the derived
  table's rule unless it is imported from Django.

Public interface: the parse JSON gains an optional `value_span` on variable
symbols. It is additive; existing fields are unchanged.

Known limits that remain:

- For a method call, any receiver with a verb method and a path literal is a
  request (`f(Ax) { return Ax.get('/api/x/') }`), shadowed or not.
- A top-level `var` or `let` arrow function is not named, even if it is never
  reassigned; its request starts at the file.
- A name imported twice in one file is refused even when the later import
  is the one Python uses.
- `blast` on a handler whose route was refused says nothing depends on it.

### Fixed — false edges and statements found by a second independent review

A second adversarial review of the fixes above reproduced further false edges
and false statements. Each is corrected, with a regression test:

- **A URL-conf reference that does not resolve ends at its route.** Its edge
  used to end at a node named by the reference text, which is the identity of
  any real function of that name in the URL conf, so a refused
  `list_orders` could inherit a helper method's model accesses. The node is
  now the route itself (kind `route`, named by its path).
- **A view imported after a local `def` of the same name is refused.** The
  import rebinds the name; the local `def` was preferred whatever the order.
- **Each `Meta` in a model's inheritance is read, or the table is refused**,
  for `Meta` options assigned directly in the class body (see the limits in
  the fourth review's entry). A `Meta` that extends a class outside the model's bases
  (`class Meta(CommonMeta)`), `Meta` bound by assignment, and a base inside
  the project that cannot be resolved (a `try`/`except` import, a base loaded
  from settings at runtime, a star import that two modules satisfy) now refuse
  the default table instead of deriving a wrong one. A base bound by a star
  import is followed to the one project module that declares it. A base from
  outside the project cannot be read and is *assumed* to set no table option;
  the derived table's rule names each such base.
- **An option assigned twice refuses.** Two assignments to `db_table`,
  `app_label`, or an `apps.py` `label` or `name`: the last wins at runtime, and
  the first was read.
- **An `apps.py` label must be a whole literal**, as `Meta` options already
  must. `LABELS["store"]` is not `store`. A literal holding an escape is not
  read either, because escapes are not interpreted.
- **An alias is not read as the model whose name it reuses.** After
  `from shop.models import Ledger as Order`, `Order.objects...` was drawn to
  the model `Order`. It is now not drawn; following the alias to `Ledger` is
  not supported.
- **A module constant is bound only to a whole-string initialiser.**
  `isProd ? '/api' : '/internal'` and `'/api'.replace(…)` were read as `/api`.
- **A `let` or `var` arrow function is not named**, because it may be
  reassigned; only `const` is.
- **A parameter or local called `axios` is not the imported library.** The
  import binding is now checked against the enclosing functions' parameters
  and blocks at the call.
- **`trace` under `--max-depth` no longer says a path does not cross the HTTP
  boundary** when a crossing branch was cut by the limit.

Known limits that remain, each reproduced by the review:

- `db_table = N*"t"` and `app_label = Q%"y"`, written without spaces around a
  one-character left operand, are read as the literal. *(Fixed by the third
  review's corrections, above.)*
- A constant whose initialiser is `x || '/api'` or `x && '/api'` is read as
  `/api`. *(Fixed by the third review's corrections, above.)*
- A method and a module function of the same name in one file share a node
  (ADR-0011), so a call to the function can appear to reach the method's
  requests. *(The second half is fixed above: no call edge is drawn to such a
  name. The two still share a node.)*
- Rebinding a name through a `for` target or `global` is not seen. *(For a
  TypeScript `for` target in scope at the call, fixed above. Still a limit for
  a Python URL conf or module constant, and for a TypeScript `for (var …)`
  used after its loop.)*
- `const axios = require('axios')` is not recognised as axios. A receiver
  *named* `axios`, `client`, `http` or `api` with a verb method is a request by
  name, shadowed or not, as before.

### Fixed — one name imported as two different things is ambiguous, not the first import

Python allows an import inside a function, so one file can bind a name twice,
to different things. Imports are recorded per file, so which binding a given
use sees is not known, and the resolver took the first. On Label Studio a test
function's `Filter(...)`, a plain class imported inside that function, was
drawn as an access to the Django model `Filter` imported inside another
(T-009). Two imports that bind one name to different targets are now
ambiguous, and no edge is drawn from either. The same import repeated in
several functions is still one binding.

### Fixed — the MCP server no longer re-parses an unchanged repository on every call

Every `map`, `trace`, `blast` and `diff` call analysed its repository from
nothing: the incremental engine was handed a new, empty cache each time
(T-008). A session now keeps one cache per granted tree for as long as it
lives, so a repeated question re-parses only the files whose content changed.
On CVAT (1,295 files) a repeated `map` call went from 5.2 s to 0.85 s, for
about 18 MB more memory.

It cannot answer from a stale tree. Every call still lists the tree and reads
every file. A file's parsed facts are reused only when its bytes hash to what
they hashed to before, and its model accesses only when that file, the files
its resolution read and the project's sets of models, paths and import aliases
are all unchanged. A deleted file is dropped, and routes, matches, models,
tables and edges are rebuilt on every call. The answer is the one a cold
analysis gives.
The cache holds only trees the session authorized, lives in memory only, and
is discarded for a tree whose analysis fails. Two requests for the same tree
run one after the other.

`Session::new` is no longer a `const fn`.

### Fixed — a model's own `Meta.app_label` names its table, and a field is not a `Meta` option

Two errors in the default-table rule (T-007):

- **`Meta.app_label` was not read.** A model that states its own label is in
  that app, whatever package its module is in. Deriving the table from the
  package's `apps.py` instead named a table that does not exist. The model's
  own label is now used first, and it is enough on its own when the package has
  no `apps.py`. A label that is not a string literal refuses the default table,
  and the value must *be* a literal, not contain one: `LABELS["billing"]` and
  `"a" if x else "b"` refuse. The same rule now applies to `db_table`.
- **An inherited `Meta` was ignored.** `Meta` options are inherited from an
  abstract base, so a base whose `Meta` sets `app_label` or `db_table` decides
  its children's tables. Such a model, and one whose own `Meta` extends another
  class, now gets no derived table rather than a wrong one.
- **A field was mistaken for a `Meta` option.** `abstract = models.TextField()`
  on a model refused its table, because any assignment to `abstract`, `proxy`
  or `db_table` anywhere in the class counted. Only an assignment inside the
  model's `Meta` counts now.

### Fixed — `axios(url, config)` is observed as a request

axios may be called as a function, `axios('/api/orders')` or
`axios(url, { method: 'post' })`. Only its verb methods and its
configuration-object form were observed; this form was silently dropped
(T-006). It is now observed like `fetch(url, init)`, under whatever name axios
was imported, with the method read from a literal `method` in the second
argument. It is recognised by its import alone: a local function or parameter
that happens to be called `axios` is not a request.

### Fixed — a model whose base class lives in another file is a model

`class Order(TimeStamped)` with `from core.models import TimeStamped` is the
ordinary Django layout: one abstract base shared by every app. Only a base in
the *same file* was followed, so such a model was not recognised at all: no
table, and no edge from the views that query it (T-007). A class is now a model
when one of its bases resolves, through the file's own imports, to a class
already known to be a model, across any number of files; it takes that model's
ORM. Every import form is followed, including a `models/` package that
re-exports its base, and SQLAlchemy models gain the same rule.

Nothing is decided by name: a base that merely shares a model's name, an
ambiguous import and an import that leaves the project make nothing a model.
Table rules are unchanged, so an abstract or proxy model still gets no table,
and a SQLAlchemy model still needs its own `__tablename__`.

Graphs gain models, tables and ORM edges on projects laid out this way.

### Fixed — a Django view in `views.py` is the node its URL conf points at

`path("orders/", views.list_orders)` in `urls.py` names a function declared in
`views.py`. The request edge ended at a node named after the reference
(`views.list_orders`, in `urls.py`), while the view's model accesses started at
the function in `views.py`, so a trace from the frontend stopped one hop short
of the table in the standard Django layout (T-002). The reference is now
resolved through the URL conf's own imports to the declaration, and the edge
ends there. Supported: a bare imported name, with or without an alias;
`module.name` through `from . import views`, `from pkg import views as v`,
`import pkg.views` and `import pkg.views as v`; a `views/` package that
re-exports the view; and `X.as_view()`, which resolves to the class. The
edge's evidence names where the handler is declared and which import led there.

Refused, leaving the node as it was: an import that is ambiguous or leaves the
project; a name imported twice from different modules; a name that is not a
function or class; a name that means more than one thing in the file that
declares it (a function and a method of the same name share one node, and a
later `name = wrap(...)` rebinds it); a module alias reassigned in the URL
conf; `function.as_view`; and a bare class.

Two deliberate limits:

- **A wrapper call names no handler.** `login_required(views.orders)` used to
  be recorded with the handler `login_required`. What a wrapper returns is not
  known, so such an entry now names no handler and its edge ends at a route
  node, as documented for a route without one.
- **A class-based view is reached, not entered.** The request ends at the
  class. No edge is drawn from the class to `get` or `post`: those are separate
  nodes, shared by every class in the file that defines one
  ([ADR-0011](docs/adr/ADR-0011-node-identity-within-a-graph.md)), so the edge
  would also claim the other classes' model accesses.

### Fixed — `fetch(BASE + '/orders')` resolves like the template it equals

A `+` chain written directly as a request's URL was refused as unsupported,
while the template `` `${BASE}/orders` `` built from the same constant matched
(T-003). The parser hands a template over in parts but a concatenation used as
an argument arrives as source text, and the evaluator's grammar rejected any
text with an operator. It now accepts one more form: a top-level `+` chain
whose operands are quoted literals, constants, member accesses or environment
reads, each evaluated by the existing rules. The same holds for Python.

Nothing is executed and nothing is invented. A call, an index, parentheses, a
template operand, an escape inside a literal or any other operator still makes
the whole value unsupported. An object property and an environment value stay
unresolved, so a URL whose prefix depends on one is still refused.

Known limit, shared with the template form: an identifier is looked up among
the module's constants without regard to scope. A parameter, a function-local
value or a destructured name that has the **same name as a module constant** is
read as that constant, and a `let` reassigned later is read at its first value.
Where no module constant shares the name, such an identifier stays unknown.

### Fixed — a request inside `const f = () => …` belongs to `f`

A request made inside an arrow function or function expression bound to a
module-scope name had no enclosing function, so it was attributed to the whole
file and `cartograph trace f` answered `symbol-not-found` (T-004). The parser
now treats such a binding as the function it is, as the resolver already did
when following calls. The same holds for an anonymous `export default`
function, named `default`. Parentheses and type assertions around the function
are looked through.

Only a declaration written at the top level of the module qualifies. Unchanged
on purpose: a function nested inside a named function still belongs to its
host; a function declared inside a callback (`memo(() => { const submit = … })`)
is not named, because it is local to that callback; a class field holding a
function stays attributed to its class; and a function passed to a wrapper call
(`debounce(() => …)`) or kept in an object literal is not given the binding's
name, because what the wrapper returns is not known.

Graphs change where requests sit in top-level arrow functions: the request's
source is the named function instead of the file, and a caller that imports it
by name gains a `call` edge to it. A call to a function nested in its caller is
not followed, and neither is a call through a default import of an anonymous
default export.

Known limit, shared with `function` declarations: parameters are not recorded,
so a call to a parameter that has the same name as a module function is read as
a call to that function.

### Fixed — `trace` no longer claims an HTTP boundary the path does not cross

`cartograph trace` closed every trace that reached a table with "This path
crosses the HTTP boundary and reaches a database table", even when no HTTP-call
edge was on the path: tracing a model to its own table printed it (T-001). The
sentence is now printed only when one path both contains an HTTP-call edge and
reaches a table. A path that reaches a table with no HTTP-call edge says so:
"This path reaches a database table without crossing the HTTP boundary". An
HTTP call on one branch no longer vouches for a table on another. A walk cut
short by `--max-depth` no longer says "a missing hop was refused, not hidden":
it says no table was reached within the limit. The JSON field `reaches_table`
is unchanged; it has always meant only that a table was reached.

### Changed — Cartograph is licensed under the Functional Source License

Cartograph moves from Apache-2.0 to the Functional Source License, Version 1.1,
ALv2 Future License (FSL-1.1-ALv2)
([ADR-0023](docs/adr/ADR-0023-functional-source-license.md)). You can still use
it for free, including on your employer's code, and read, change and share it.
You can no longer sell it, or offer it as a product or service that competes
with Cartograph. Each version becomes Apache-2.0 two years after it is made
available, and every version published before this change stays Apache-2.0.
The vendored `agentos/` framework keeps its MIT licence.

### Changed — the README is written for people using Cartograph

The README now leads with the problem Cartograph solves and a three-file example
whose `trace` and `blast` output anyone can reproduce. A quick start, a plain
explanation of how it works, a glossary, what is supported today, the measured
accuracy with its caveats, and an FAQ follow. Milestone history, the crate
table and the governance index moved out of the way: they live in
[ROADMAP.md](ROADMAP.md), [ARCHITECTURE.md](ARCHITECTURE.md) and a single
maintainers' line at the end. No claim about behaviour or accuracy changed.

### Fixed — a Django model without `db_table` gets its default table when its app states its label

A Django model with no `Meta.db_table` was always left without a table,
because the default, `<app_label>_<modelname>`, needs the app label and that
lives in the app's configuration, not the model file. Models were also missed
when their base was another model class rather than `models.Model` itself.
On CVAT none of the 44 concrete tables resolved, and `Task`, `Job` and
`Project` were not models at all
([BUG-0009](agentos/artifacts/bugs/ART-BUG-0009-django-default-tables.md)).

- The label is now read from the app package's own `apps.py`: the `label` its
  `AppConfig` subclass states, else the last component of its `name`, which
  must be the package's own directory. A missing `apps.py`, conflicting
  configurations, a non-literal value or a `name` for another package refuse,
  as before.
- A model whose `Meta` declares `abstract` or `proxy` gets no table of its own.
- A class inheriting a Django model class from the same file is a model, and so
  is one inheriting `AbstractUser` or `AbstractBaseUser` imported from
  `django.contrib.auth.models`. A same-named base from anywhere else is not.

On CVAT `b976874` 44 of 44 tables now resolve, all correct, with no table given
to an abstract model, 51 models are recognised instead of 33, and ORM edges
rise from 37 to 188. Graph consumers see new edges on other Django repositories
too, none lost:

| Repository | ORM-access edges | `queries` edges | Tables |
|---|---|---|---|
| Plane | +129 | +1 | 0 → 1 |
| Label Studio | +131 | +22 | 5 → 27 |
| Paperless-ngx | +1,082 | +18 | 0 → 18 |

All 41 new table edges on the last three were verified against the source, as
were 24 of 24 sampled access edges and 25 of 25 sampled on CVAT. HTTP-call
edges are unchanged. Committed M08 results are frozen and do not change, but a
re-run on a Django repository would now report these edges.

### Fixed — a request through `axios` is observed whatever the import is called

`<obj>.<verb>(url)` was observed as a request only when `<obj>` was literally
named `axios`, `client`, `http` or `api`, or when the URL began with a literal
path. CVAT's API layer imports axios as `Axios` and builds every URL as
`` `${backendAPI}/…` ``, so none of the 121 requests in
`cvat-core/src/server-proxy.ts` was observed and the frontend looked silent
([BUG-0008](agentos/artifacts/bugs/ART-BUG-0008-axios-import-binding.md)).
A receiver bound by an import to axios's default or namespace export is now a
known client, by binding rather than by name. A lookalike name with no axios
import, a type-only import and an `Axios` from another module are not.

On CVAT `b976874` the 122 requests an independent scan of `cvat-core` and
`cvat-ui` finds are all observed now, against none before, and no observation
appears outside them. Each is refused as `ClientPrefixUnresolved`, because
`backendAPI` is not yet resolved, so no edge is formed and none is guessed. On
Plane, Label Studio and Paperless-ngx no edge is gained or lost.

### Fixed — the macOS CI jobs run again, and the release workflow can build for macOS

GitHub retired the `macos-14` and `macos-13` hosted runner images. Since about
30 October, `release binary · macos-14` and `desktop shell · macos-14` were
cancelled on every pull request before a single step ran: GitHub reported
"the configuration 'macos-14-arm64-us-default' is not supported". The cause was
the runner label, not any pull request's content. CI now pins `macos-15`. The
release workflow builds `aarch64-apple-darwin` on `macos-15` and
`x86_64-apple-darwin` on `macos-15-intel`, so each binary is still built and
smoke-tested on the platform it targets.

### Fixed — a router imported under an alias keeps its inclusion and its prefix

With `from polar.customer.endpoints import router as customer_router`, the
resolver looked for `customer_router` in the module that declares `router`,
found nothing, and silently dropped the inclusion and every prefix composed
through it ([BUG-0001](agentos/artifacts/bugs/ART-BUG-0001-router-alias-resolution.md)).
Import resolution now reports the name a declaration has in its own file,
through aliasing re-exports too, and routers are looked up by that name.

Found on polarsource/polar `773cfcf`, which the authors never tested. Release
builds before and after, on that commit:

| | Before | After |
|---|---|---|
| `http-call` edges | 79 | 1,736 |
| Cross-language edges | 4 | 322 |
| Calls with no matching route | 2,143 | 253 |
| Back-office tests joined to public handlers (wrong) | 20 | 0 |

Ambiguous calls rose from 60 to 293. The resolver draws no edge for these, and
most are Polar's date-versioned API, where two handlers serve one path. A
20-edge random sample of the new edges, read by hand by the fixer, was 20
correct; that is a spot-check, not a measured precision. One test object with
a `url:` key is still read as a call; that is a separate defect.

On the benchmark corpus's FastAPI repositories, Airflow (the committed M08
dataset still reproduces exactly), Onyx and the FastAPI full-stack template
are unchanged, and AutoGPT gains 7 correct test edges and loses none.

A prefix passed to the application itself, `app.include_router(…, prefix=…)`,
is still not composed. Counting `FastAPI()` as a router was tried and
withdrawn: test files mount production routers on applications of their own,
which made those routers look mounted twice. On AutoGPT that cost 15 correct
edges (8 became ambiguous, 7 matched nothing) for 14 gained.

### Changed — the landing page moves the same, for a fraction of the work

The landing page's motion kept the main thread busy even with nothing
happening: 345 to 445 ms of every second, at rest. On a slower machine that
became dropped frames everywhere. The same motion now costs about a third as
much at rest:

- **Scrolling.** The scroll handler read each element's position and wrote
  its progress in turn, forcing a layout per element per frame. It now reads
  every position first, then writes, and only what changed.
- **Panels.** The two rising panels' progress was an inherited CSS variable,
  so every change restyled everything inside them, most of the page. It is
  now `--rise`, registered as not inherited, and restyles only the panel.
- **Wheel steps.** Scroll-linked values now ease toward their target over
  about 90 ms, so a mouse wheel's 100 px steps glide instead of jumping.
- **Canvases.** The globe and the dot fields draw at most 60 times a second
  on any display; on 120 Hz they drew 120. Each times its own drawing: where
  a frame costs more than 4 ms, it settles at a steady 30 instead of
  dropping frames at random.
- **The globe.** Its glyphs are stamped from a sheet drawn once, not set as
  text, about 560 times a frame. The taglines its edges run to are measured
  on resize, not every frame.
- **The dot fields.** What is fixed about each dot (its distance and angle
  from the centre, the clearing's fade) is worked out once, on resize, not
  every frame. Dots that can never be drawn are left out.
- **Looping animations.** The step icons', the orbit's, the marquee's and the
  badge's loops pause while off screen. These parts of inline SVGs animate
  on the main thread, every frame, seen or not. The mark's idle packet is
  now a short animation a timer starts every 8 seconds, so between crossings
  nothing runs at all.
- **The loading screen.** The mark waits to build until the page's script
  is running, so starting up can no longer stall it halfway. The globe
  under the screen holds still until it clears.

Measured in headless Chrome 1440 × 900 at 120 Hz, the production build
before and after, the same probe for both. "Busy" is main-thread task time
per second; "late" is frames over 1.5 times the display's interval:

| Scenario | Busy, normal CPU | Late, normal CPU | Late, CPU slowed 4× |
|---|---|---|---|
| Load and intro | 443 → 232 ms/s | 0.4% → 0.3% | 100% → 11% |
| At rest, hero | 419 → 144 ms/s | 0% → 0% | 94% → 0.3% |
| Wheel through the page | 456 → 200 ms/s | 5.6% → 3.1% | 95% → 41% |
| At rest, field | 345 → 99 ms/s | 0% → 0% | 66% → 0% |
| At rest, dome | 372 → 104 ms/s | 0% → 0% | 78% → 0% |
| Wheel, hero to statement | 299 → 177 ms/s | 2.7% → 0.6% | 77% → 36% |

The longest frame while wheeling through the page went from 58.6 ms to
33.4 ms at normal speed. The probe is a Node script driving Chrome over the
DevTools protocol, with no new dependency; it is not part of the repository.

### Added — a loading screen that hands the mark to the header

A full load of the home page now opens on a loading screen:

1. **Loading.** The mark builds itself in the middle of a dark screen and
   sends packet after packet along its edge while the fonts arrive. It does
   this for at least 1.3 s from navigation start, and never waits past 3 s.
2. **The name.** "Cartograph" writes out beside the mark, and the pair
   re-centres.
3. **Back to the mark.** The name retracts, and the mark alone re-centres.
4. **Into the header.** The mark shrinks and glides into its place in the
   header logo as the screen clears. It lands exactly on the mark it stands
   in for: measured in the preview, 0 px out in position and size.
5. **The page arrives.** The header's name writes out beside the mark.
   Then the headline rises, the globe grows in, and the header's controls
   and the hero's captions fade in.

The retraction and the glide ease in and out, so the mark sets off gently
and settles gently.

It takes about 4 seconds, and any click, key, scroll or touch skips to the
end. It plays only on a full load of the home page. It is skipped on
in-site navigation, documentation pages, links to a section of the page,
reduced motion and "Pause motion".

A small script in the page's head decides before the first paint whether it
plays, so the screen is there from the first frame. Without JavaScript it
never shows. If the script that runs it fails, a timer clears the screen
after 8 seconds, so the page is never left covered. The screen itself is
done within 6 seconds, even when it waits the full 3 seconds for fonts.

While verifying, the hand-off first landed half a pixel off: `offsetLeft`
rounds, and the centre of the screen fell on 711.5 px. The lockup's place
is now read unrounded.

### Changed — a mark of Cartograph's own, and it moves

The site's mark was a generic "share" icon: three circles and two lines. It
is now Cartograph's own (`CartographMark.vue`). A square node and a round
node, two languages, are joined by an edge that bends into a check, inside a
surveyor's brackets: an edge across languages, with the proof behind it. The
brackets are the same ones the dot fields' surveyor and the "Prove" step use.

- **Where it appears.** In the landing page's header and its badge, and,
  newly, before the title in the documentation pages' navigation bar. The
  favicon is the same mark on a dark tile, and still reads at 16 px.
- **How it moves.** When it first appears, it builds itself: the brackets
  close in, the nodes appear, and the edge is drawn. Hovering over or
  keyboard-focusing its link closes the brackets tighter, redraws the edge and
  sends a packet along it, and the round node answers when the packet lands.
- **Idle only where it can be paused.** In the landing page's header a packet
  also crosses the edge every 8 seconds. The documentation pages have no pause
  control, so their mark does not idle (WCAG 2.2.2).

It is pure CSS and SVG, coloured by the surrounding text, so it is pink on
dark and deep pink on the light documentation theme. "Pause motion" and
reduced motion leave the finished mark, with nothing moving.

### Fixed — the globe's glyphs no longer run across the orbit's labels

The labels on the orbit's far side were drawn before the globe, at a third of
their strength, so its flickering glyphs and falling bands were drawn across
their text. On the near side the pills were 92% opaque, so the glyphs, edges
and packets behind them showed through faintly. Either way the words seemed to
shake, even after #89 held each label's text still within its pill (the entry
"the orbit's labels hold still inside their pills", below).

Every label is now drawn last, over the globe, as an opaque pill. A label on
the far side has its own dimmed version, with its outline and text at 40%,
instead of being drawn translucent, so it still reads as further away.

Measured in the preview as the share of a pill's pixels that changed visibly
from one frame to the next. On the far side: 9.6% before, at most 0.02% after.
On the near side: 0.28% before, at most 0.06% after.

### Changed — the dot fields keep moving at rest

The two halftone fields, behind the governing principle and in the footer
dome, had only a faint ripple at rest, and their resting crosshair sat inside
the content's clearing, where it is never drawn. They now have idle motion of
their own (`HalftoneField.vue`):

- **The field is swept like a radar screen.** A beam turns about the disc's
  centre every 7 seconds. The dots it passes swell and light up in the accent
  colour, then fade back over a quarter turn.
- **The dome sends out a sonar pulse.** Every 3.6 seconds, a ring of light
  spreads from the dome's centre and fades once it is past the dense ring.
- **The crosshair surveys the dots while the pointer is away.** It glides to
  a point in the dense ring, its brackets close in with a ping, and it moves
  on. When the way is blocked by content, it fades out and reappears at the
  next point. Dots part around it as they do around the pointer, and when the
  pointer leaves, the survey carries on from there.

Lighting only scales dots that are already drawn, so wherever the dots part
around content, nothing lights. The surveyor keeps 52 px from content, and its
brackets and ping reach at most 40 px, so they never touch it either. All of it
stops under "Pause motion" and reduced motion, which leave the same still frame
as before.

Checked in the preview at 1280 × 800 and on a 375 px screen. Over 24 samples
per field, no pixel was drawn inside the principle's box or the "Try it" panel.
The sweep lit up to 18% of the field's dots at once, and a pulse lit up to 78%
of the dome's as it crossed the dense ring, before its glow was narrowed. Each
animation frame's callbacks took 0.8 ms (median; 1.1 ms at the 95th
percentile). With "Pause motion" pressed, both canvases stayed identical over
1.2 s.

### Fixed — the orbit's labels hold still inside their pills

The figures on the globe's orbit shook up and down inside their pills. Each
frame drew a pill and its text separately, at the label's exact position.
Canvas text snaps to whole device pixels vertically and the pill's outline does
not, so the words jumped half a pixel at a time against a smoothly moving
outline. Measured in the preview, at a pixel ratio of 2: moving a label down in
eighths of a pixel moved its outline's centre smoothly, 29.75 to 30.75 px, while
its text's centre held and then jumped: 29.54, 29.54, 29.54, 30.04 and so on.

Each label is now drawn once, pill and text together, into a small canvas of
its own. Every frame places that image whole, on a whole device pixel, so it is
copied rather than resampled and the text cannot move within its pill.

### Fixed — the docs no longer tell readers to run `npx cartograph-cli`

The v0.1.0 release notes and `npm/README.md` told readers to run
`npx cartograph-cli .`. This project has never published its npm launcher, and
the `cartograph-cli` name on the npm registry belongs to an unrelated package
(as does `cartograph`), so that command ran someone else's code. Both pages now
say the launcher is not published and give the build-from-source command,
`cargo install --git https://github.com/Rexy-5097/cartograph cartograph-cli`.
What the launcher does is still described. The roadmap's npm row no longer
names `npx cartograph`: the package name is undecided.

### Changed — the hero is a globe of code, its orbit carrying the benchmarks

The drifting constellation behind the headline read as noise. It is replaced
by a globe made of code glyphs at the centre of the hero (`GlobeField.vue`):

- **The globe.** It sits in a faint wireframe (rim, equator, two latitudes) so
  it reads as a sphere. Its characters flicker, and bright bands rain down its
  face. It spins faster while the page scrolls, then eases back.
- **Edges to the taglines.** Edges run from its rim to each tagline (the two
  headline halves, now in opposite corners, and the three lines at the foot).
  A packet travels each edge, so the globe is the hub of a small graph.
- **The orbit.** A tilted orbit carries the benchmark figures with their scope
  ("0.907 HttpCall recall · Airflow"). These are decorative copies; the
  Measured section states them with their caveats. Labels pass behind the
  globe, dimmed, and come round the front. A phone shows four of them, kept
  inside the screen.

Glyphs dim behind the headline, so its contrast holds. The canvas draws only
while the hero is on screen. Glyphs are grouped by font and colour, so a frame
takes about 2 ms. Under paused or reduced motion it is one still frame.
`GraphField.vue` is removed.

### Changed — the governing principle, large, in the middle of the field; "Try it" fills the footer dome

**The field.** The line under the halftone field was small and sat at the
bottom. It is now set large in the middle of the field, one clause to a
numbered line, with "the model last, and never in the graph" in the accent
colour. Its box opens outward from the centre, its edges draw, and then the
words rise. The field blooms outward from its centre the first time it is
seen.

**The dome.** The footer's dot dome was decoration with nothing in it. It now
holds "Try it": the install command with its Copy button, and links to the
installation page and the command reference. That makes it the one place the
command appears; it moved there from the principles section.

The dots in both part around the content. `HalftoneField` now leaves a clearing
around any element in its section marked `data-clear`, and the resting
crosshair never lands on that content.

### Added — the site can be built for the root of a domain

GitHub Pages serves the site under `/cartograph/`, and that path was written
into both the build and the link check. Both now read it from
`CARTOGRAPH_SITE_BASE`, which defaults to `/cartograph/`. A host that serves
the site at the root of a domain builds it with `CARTOGRAPH_SITE_BASE=/`. A
value that does not start and end with `/` fails the build.

Built and link-checked at both bases: 53 pages, 3,198 internal links, 623
anchors and 514 repository links, none broken. A root build checked against
`/cartograph/` reports all 3,198 internal links broken, as it should.

### Changed — the home page's step icons build themselves; the field caption is boxed

The three "How it works" icons used to draw all at once. Now each builds in
order once its card is in, then keeps a small motion that says what its step
does:

- **Parse.** The root, the trunk and the branches draw, the nodes pop in, and
  then tokens flow down the tree to its leaves.
- **Resolve.** The language boundary rises, the call's arc crosses it to the
  handler, and then a match travels the arc and lands.
- **Prove.** The frame's corners close in, the square and the check are drawn,
  and then a scan line sweeps the evidence.

The line under the halftone field now sits in a box, as the reference site
boxes its text. The box's edges draw clockwise, the box fills, and the line
types in. The solid fill also stops the dots running through the words. Screen
readers get the line whole, from a hidden copy.

All of it stops with the rest of the page's motion: the idle shapes are hidden
and the icons and caption are simply in place. While building this, a
`steps(1, end)` typing animation left two thirds of the caption invisible. The
delays accumulate floating-point error, so later characters ended at a progress
just under 1, and `jump-start` fixes it.

### Changed — motion on the documentation site's home page

The home page moves now:

- **Hero.** A slow graph of nodes and edges, with packets of evidence crossing
  it, sits behind the headline. The headline's two halves part and fade as the
  statement slides up over the pinned hero, and the statement brightens word by
  word as it is read.
- **Sections.** Panels rise into place and headings rise in word by word. The
  step icons draw themselves, and the terminal types the Airflow trace line by
  line. The published figures count up to their exact values.
- **Interaction.** The marquee speeds up while the page scrolls. A cursor ring
  follows a fine pointer, and buttons lean toward it.

It is written against the platform, with no animation library: one scroll loop,
IntersectionObserver, and CSS. Only transform and opacity move, so nothing
shifts the layout. The landing page's JavaScript grows from 69.0 to 72.7 KB
gzipped.

Everything that moves stops under `prefers-reduced-motion`, and with the
"Pause motion" control now in the header, which the browser remembers. Before
JavaScript runs, everything is already in place. The terminal caret blinks four
times and stops.

Links now read as names rather than addresses. The menu's
`github.com/Rexy-5097/cartograph` becomes "Cartograph on GitHub". The install
command appears once, in "Try it", with a Copy button; the menu and footer link
to the installation page instead of repeating it.

### Fixed — the documentation site's accessibility

An AgentOS review of the redesigned site (`ui-reviewer`, `docs-reviewer`)
found it short of WCAG 2.1 AA:

- **Focus rings.** They were a fixed pink that measured 1.0–2.6:1 against the
  light blocks, and now take each block's text colour.
- **Invisible tab stops.** Five controls could be tabbed to while invisible:
  the open accordion strip and the links of collapsed principles. They are now
  hidden or inert, and the open menu keeps focus to itself.
- **Text contrast.** Text below 4.5:1 now measures 4.7–7.5:1: a footnote, the
  accordion tags, the theme's faintest text and the code-language labels.
- **Motion.** The corpus marquee scrolled with no way to stop it (WCAG 2.2.2).
  A "Pause motion" control now stops it and the page's other looping
  animations.
- **Clipped layout.** Between 761px and 960px the open surfaces panel was
  clipped by up to 85px. The surfaces now stack below 960px.

The two Geist faces the first screen uses are preloaded again, as Inter was
before the theme replaced it.

### Changed — the documentation site's design (M17)

The site has a home page of its own, `docs/.vitepress/theme/Landing.vue`, in
place of VitePress's default hero. It says what the README says: the five
surfaces, how parse, resolve and prove fit together, a real `trace` from
Airflow, and the M08 figures with the same scope and caveats. It publishes no
new number. The documentation pages keep their content and get the same
palette and type. Geist and Geist Mono are bundled from npm
(`@fontsource-variable/geist`, `@fontsource-variable/geist-mono`, both
OFL-1.1), so the site makes no request to a font CDN.

### Fixed — a frontmatter `title` broke the site build

The site's link-rewriting plugin resolved every link against a source file.
VitePress also renders a page's frontmatter `title` through markdown-it, with no
file to resolve against, so any page that set a `title` failed the build with
`The "path" argument must be of type string`. The plugin now skips text that
has no source file.

### Fixed — a stack overflow on deep syntax trees

`cartograph` aborted with a stack overflow on Windows while analysing PostHog
at the benchmark corpus commit. Two of its files declare TypeScript unions of
about 1,300 members, which tree-sitter nests 1,300 levels deep, and both
extractors walked the tree recursively — more than 1.5 MiB of stack, where
Windows gives the main thread 1 MiB. The TypeScript and Python walks, and the
flattening of `+` chains in both, now keep their pending work on the heap, so
depth no longer costs stack on any platform. Extraction is unchanged: `parse`
output is byte-identical before and after across all seven corpus
repositories, and `match` output identical apart from its timing field.

### Added — M11 Slice 2, the desktop shell and repository lifecycle

Tauri v2 + React 19 + Vite. **No Sigma.js**: the graph view is the next slice,
and the window says so rather than showing a placeholder that pretends.

- **`cartograph-pipeline`** — the analysis sequence, extracted verbatim from
  the `cartograph-cli` **binary** so a second client can call it. ADR-0001 has
  always said the CLI, desktop and MCP server are peer clients holding no
  analysis logic; a binary crate cannot be depended on, so that was not quite
  true until now. Behaviour is unchanged and every M09/M10 suite passes at its
  recorded count.
- **`discovery::is_rooted` is now public.** It is the predicate M09's Windows
  privacy fix introduced, and every client that shows a path back to a user
  owes the same redaction. A second client answering that question its own way
  is how the defect would return.
- **`cartograph-desktop`** — repository validation, session orchestration and
  the error contract, with **no Tauri dependency**, so the existing workspace
  gates cover it. `session::analyze` accepts only a `ValidatedRepository`, and
  the only way to build one is `repository::validate`: an unchecked path cannot
  reach the analyser.
- **Structured errors.** `DesktopErrorKind` is a `camelCase` union the frontend
  branches on; it never parses `message`. Rust tests pin the wire names so a
  rename fails the build rather than silently un-matching a branch.
- **`desktop/`** — the Tauri shell and React window: choose a repository, wait,
  then see counts and clusters or an explained failure. Deliberately **outside
  the cargo workspace**, because `tauri` links a system webview and no M00–M10
  gate has ever needed GUI libraries. See
  [ADR-0016](docs/adr/ADR-0016-desktop-boundary.md).
- **A `desktop shell` CI job** on Linux and macOS: `npm ci`, type-check, build
  the frontend, then clippy and check the Tauri crate with warnings denied.

### Known limitations — M11 Slice 2

- **No cancellation.** `pipeline::run` has no interruption point, so "cancel"
  means the window stops waiting; the analysis runs to completion. A test
  asserts that abandoning a result leaves the next analysis identical.
- **Zustand and shadcn/ui are not added.** The state is one discriminated union
  and `useReducer` holds it; shadcn would bring Tailwind and Radix to render one
  button. Deferred, not rejected.
- **The shell is not covered by `cargo test --workspace`** — that is the price
  of keeping the gates buildable without a webview, and the reason the shell is
  two commands long.
- **Windows is not covered by the desktop CI job.** It is the development
  platform and was validated locally; no cross-platform claim is made beyond
  what actually ran.
- `CliError` keeps its name in a crate that is no longer only the CLI's.
- The application icon is a generated placeholder.

### Added — M11, deterministic layout in the Rust core

First M11 slice. No UI: Tauri, React, Sigma.js and Zustand are **not** added
here. The slice establishes the boundary those will later consume, because
[ADR-0001](docs/adr/ADR-0001-rust-core-is-the-product.md) and
[ADR-0006](docs/adr/ADR-0006-sigma-before-custom-renderer.md) both place layout
in the core and give the frontend `{id, x, y, cluster}` to draw and nothing
else. Building the renderer first would have formed that boundary in the wrong
place.

- **`cartograph_graph::layout`** — positions every node of an architecture
  graph. `layout(&graph, &params) -> Layout`, where a `LayoutNode` is exactly
  `{id, x, y, cluster}` and a `Cluster` is `{id, label}`. No name, kind,
  confidence, provenance, evidence or location appears in the payload, and a
  test asserts the serialised key set so that adding one fails the build.
- **Clustering by directory.** A located node joins the cluster named by its
  repository-relative parent directory; a node without a location — a table, an
  external service, an environment variable — joins a cluster named for its
  kind. Cluster ids are assigned by sorting labels, so they follow content
  rather than traversal order.
- **Per-cluster Fruchterman–Reingold relaxation** inside a frame whose area
  equals the cluster's population, with cluster centres on a phyllotaxis spiral
  spaced relative to the largest cluster. Cross-cluster edges deliberately
  exert no force; see [ADR-0015](docs/adr/ADR-0015-layout-contract.md).
- **Determinism, earned rather than hoped for.** Ordering is by semantic
  identity and never by `NodeId`; every map is a `BTreeMap`; edge pairs are
  de-duplicated into a sorted set; the iteration count is fixed; initial
  positions come from an FNV-1a hash written out in the module rather than from
  a random number generator or `DefaultHasher`. Two independent analyses of one
  tree therefore lay out identically — which is **not** stable cross-run node
  identity, and does not disturb ADR-0014.
- **19 contract tests and a real-repository test.** Totality (one record per
  node, no duplicates, no strangers), well-formedness (finite, inside the
  requested extent, every cluster resolvable), the empty / one-node / coincident
  / disconnected / zero-iteration cases, insertion-order and edge-order
  independence, a duplicated edge not pulling harder, a golden layout, and the
  serialised payload's key set.

### Measured — M11 layout baseline

Layout time only. **This says nothing about M11's "10k nodes at 60 FPS"
criterion**, which concerns a rendering application that does not exist yet.

| Graph | Time |
|---|---|
| 100 nodes, 1 directory per 100 | 1.57 ms |
| 1,000 nodes | 15.8 ms |
| 10,000 nodes | **1.06 s** |
| 2,000 nodes over 200 directories | 10.6 ms |
| 2,000 nodes over 1 directory | **758 ms** |

Distribution matters more than size: relaxation is quadratic within a cluster
and does no work between clusters.

### Known limitations — M11 layout

- Cross-cluster edges do not attract, so a frontend calling a backend is not
  drawn nearer to it.
- A repository that keeps everything in one directory is the pathological case.
- Real-repository evidence is thin: the analyser handles TypeScript, TSX and
  Python, and this repository is mostly Rust, so its own graph is 10 nodes. The
  pinned corpora are not vendored and were unavailable; the test accepts
  `CARTOGRAPH_LAYOUT_REPO`.
- `serde_json` writes an f64 exactly but its parser is not always correctly
  rounded — one fixture coordinate returns 1 ULP high. Recorded in the
  round-trip test rather than fought.

Milestone **M10 — incremental analysis engine**. First slice: the parse cache.
No product behaviour changes; the analyser is byte-identical to
`cartograph-m09`.

### Added

- **Content-addressed parse cache.** Per-file facts are keyed by
  repository-relative path and a hash of the file's bytes, and reused when the
  bytes have not changed. `Analyzer::dispatch` is a pure function of
  `(path, language, source)`, so a cache hit cannot produce a different answer
  than a fresh parse.
- **Canonical graph equality** (`cartograph-testkit::canonical`) — the relation
  `incremental == clean` is stated in. Compares node and edge *semantic*
  identity, including confidence, provenance, evidence and locations, as sorted
  multisets. Excludes `NodeId`/`EdgeId` (graph-local, ADR-0011), insertion
  order and `created_at`.
- **Deterministic repository-mutation harness** and a differential suite: edit,
  create, delete, rename, backend route change, dynamic-URL base change, ORM
  table rename, a file becoming malformed and then repaired, invalid UTF-8,
  revert/recreate cycles, and two independent mutations in one update. Each
  asserts the incremental graph equals a clean rebuild of the mutated tree.
- **Cache instrumentation** behind `tracing` — files seen, reused, parsed and
  evicted. Counts only, never file contents. Not a CLI contract.

### Measured

Warm re-run of an unchanged tree, in process, graphs verified equal:
full-stack-fastapi 159 ms → 35 ms (4.5×); zulip 16,980 ms → 5,625 ms (3.0×);
zero files reparsed in both. A warm run now spends nearly all its time above
the parse layer.

### Known limitations

- **Resolution is not incremental.** `ModuleIndex`, `RouteIndex`,
  `ExportedConstants` and `OrmAnalysis` each read every file and are rebuilt on
  every run. This is what makes the equality invariant hold by construction
  here, and it is the remaining bottleneck.
- **No persistence.** The cache lives in one process, so the CLI — which exits
  after each run — cannot yet benefit. No on-disk format, no file watching.
- Stable node identity across runs is still deferred (ADR-0011).
- No latency target is claimed.

## [0.1.0] — 2026-08-22

The first public release. Milestone M09.

The engine was validated at M07 and measured at M08; M09 turns it into a CLI an
external developer can install and use. **No resolver logic changed** — the
analyser is byte-identical to the accepted M08 state, and all seven benchmark
repositories reproduce that state's graph edge for edge.

### Added

- **`cartograph .`** — the default command. Analyses a repository and reports
  what it found under three headings, in vocabulary chosen not to overclaim:
  **observed** (the source says this), **resolved** (the resolver determined
  this), **refused** (the resolver declined to claim this). Refusals are printed
  at the same weight as results, because a tool that shows its successes
  prominently and its refusals in small type is misrepresenting its own
  reliability. The summary never says *verified*.
- **`cartograph trace <symbol>`** — follows one symbol's relationships across
  the stack, walking the graph outward and reporting each hop's confidence,
  provenance, evidence and locations. The path comes out of the graph; nothing
  is re-derived in the CLI.
  - An ambiguous symbol lists its candidates and exits `6`. Nothing is chosen —
    picking one would make the answer depend on iteration order.
  - A fork prints `branch 1 of 2`, because two successors printed in sequence
    read as `A → B → C` when the graph says `A → B` and `A → C`.
  - A break is marked with why: chain end, depth limit, or cycle. Where the
    chain stops in a file that also holds refused observations, those are shown
    and labelled as being in the same file rather than attributed to the symbol.
- **A versioned JSON contract** — `schema_version` `1.0`, published as
  [a schema file](docs/architecture/cartograph-output-1.0.schema.json) that the
  test suite executes against real output rather than merely describing. Every
  serialised edge carries source, target, kind, confidence, provenance, evidence
  and location.
- **Documented exit codes** — `0` success, `2` usage, `3` input, `4` analysis,
  `5` symbol not found, `6` ambiguous symbol, `7` partial analysis with
  `--strict`. `1` is deliberately unused, so an unexpected `1` is always a
  defect. Every code is tested through the real binary.
- **Release distribution** — a workflow that builds a native binary per platform
  *on that platform*, smoke-tests it there, and attaches it to the release; plus
  an npm launcher that forwards argv, stdio and the exit code and performs no
  analysis in JavaScript.
- **Golden output fixtures** — the summary, trace, error and JSON documents are
  pinned byte-for-byte with machine-specific values normalised, so a change to
  what a user sees appears in review as a diff of the output itself.

### Fixed

- **`cartograph version` reported milestone `M01`** — it had, from M01 through
  M08. The milestone is now checked against `agentos/artifacts/project-state.yaml`
  by a unit test, so it cannot go stale quietly again; the version, commit and
  target triple are derived rather than written down.
- **Absolute filesystem paths leaked into `--json` output** via the `root`
  field. Serialised output now names the repository and never the machine.
- **A closed pipe crashed the process.** `cartograph . | head -5` panicked;
  output is now written once and a broken pipe exits `0`.
- **Diagnostics were miscounted.** A file that both failed and explained why was
  excluded from the diagnostic-file count, so four diagnostics across four files
  were reported as being across two.
- **`repository` was a string in three commands and an object in two.** Caught
  by the schema conformance test, unified on the object.
- **Symbolic links are no longer followed** during discovery, so analysis cannot
  pull source from outside the path the user named.

### Known limitations

Memory scales with repository size — 920 MB on a 32,000-file repository — and
there is no incremental mode, file watching or caching between runs. That is
M10's goal; v0.1.0 records the baseline rather than solving it. `trace` walks
outward only. Only TypeScript, TSX and Python are read.
[The full list](docs/releases/v0.1.0.md#known-limitations).

## [Unreleased]

### Added — M08, confidence calibration and measurement

**Confidence is not a probability.** It is an uncalibrated prior selected by
evidence class: seven distinct values across 14,932 edges, 79% of them at
exactly 0.80. Grouping by confidence and grouping by evidence are the same
partition, so a ten-bin reliability diagram leaves six bins empty. Report:
[docs/benchmarks/m08-report.md](docs/benchmarks/m08-report.md).

- **An independent per-edge labeller** — `benchmarks/m08/label_edges.py`
  re-derives every relationship from source, including a second implementation
  of router prefix composition written from FastAPI's semantics rather than
  from the resolver's code. 11,221 of 14,932 edges verified; **1 false
  positive**.
- **Calibration measured** — ECE 0.1819 development, 0.1825 holdout, MCE 0.35,
  all in the direction of **under**-confidence. The split is computed from edge
  identity and never from the label.
- **The recall M07 left open** — `HttpCall` 117/129 (0.907), `OrmAccess`
  1401/1883 (0.744), end-to-end chain **3 of 5**, each complete inside a scope
  the result names.
- **Results bound to their inputs** — corpus, subset, measurement, labeller and
  the labelled records themselves. QG-009 refuses a result whose integrity
  checks do not pass, and `make gates` now runs the calibration tests.

### Known limitations recorded, not resolved

**24.9% of edges cannot be verified from source**, concentrated where the
evidence is weakest, so every accuracy figure is an upper bound. The three
low-confidence bands have **zero** verified observations, so overconfidence is
not measurable. One false positive is left unfixed deliberately: a function-local
`class Element` in a PostHog test shadows a real ORM model, and the measurement
is more honest counting it than patching it.

### Added — M07 remediation, accuracy-first cross-stack resolution

**Three complete chains now run from a React component to a database table**,
on Airflow, each verified line by line against source. `ParseDagButton.tsx:30`
reaches `dag_priority_parsing_request`; `AddConnectionButton.tsx:29` reaches
`connection`; `AddPoolButton.tsx:28` reaches `slot_pool`. Every edge carries
confidence, provenance, evidence and a location, and the path traverses through
shared node ids rather than matching names. Report:
[docs/benchmarks/m07-remediation.md](docs/benchmarks/m07-remediation.md).

- **Import resolution** — a name is walked through its file's own imports to a
  declaration, for Python and TypeScript. Unresolvable modules, monorepo path
  collisions, re-export cycles and two barrels exporting one name all refuse
  with a reason. [docs/resolver/imports.md](docs/resolver/imports.md).
- **Configuration-object requests** — `__request(OpenAPI, {method, url})` and
  `client.get({url})` are read. `url` and `endpoint` only, never `path`, which
  is how every router in the corpus describes a screen.
- **Router prefix composition** — `@pools_router.post("")` under `/pools` under
  `/api/v2` serves `/api/v2/pools`. Any constructor whose name ends in `Router`
  counts. Composition can only make a path more complete: an unknown prefix
  never becomes an empty one. [docs/resolver/routers.md](docs/resolver/routers.md).
- **The client wrapper is a node** — an `HttpCall` edge is sourced at the
  function issuing the request, and calls reaching it become `Call` edges
  resolved through imports, never matched by name
  ([ADR-0012](docs/adr/ADR-0012-the-client-wrapper-is-a-node.md)).

### Fixed — 379 false ORM accesses, including five of M07's six chains

Resolving model names without consulting imports attributed any symbol sharing
a model's name to that model. Onyx's Airtable connector imports `Document` from
`connectors/models.py`, a Pydantic `BaseModel`, while the SQLAlchemy `Document`
lives in `db/models.py`. **Five of the six chains M07 reported were false**,
all running through an Airflow response datamodel named `Job` rather than
`airflow.jobs.job.Job`. The honest M07 baseline is one chain, not six — a
correction that makes its negative finding stronger.

Route and `Queries` metrics are unchanged at 1.000 precision and recall, all
290 `Queries` edges remain source-confirmed, and no `must_not_produce`
assertion is violated.

### Added — M07, full-stack verification on real repositories

**A negative result, and it is the point.** Across seven pinned real
repositories and 58,225 files, Cartograph produced six fully verified
frontend-to-table chains and **none of them begins at a frontend file**. Of
1,458 `HttpCall` edges, 12 have a TypeScript client. The rest are Python test
suites calling their own API. Real frontends reach their backend through
generated client wrappers, so no URL appears at the call site — the single
largest obstacle to the product's central claim, now measured rather than
suspected. Full report: [docs/benchmarks/m07-report.md](docs/benchmarks/m07-report.md).

- **A pinned corpus** — `benchmarks/corpus.json`: Superset, full-stack-fastapi,
  Onyx, PostHog, Zulip, Airflow, AutoGPT, at exact commits, analysed at their
  repository root so scope cannot be tuned against results. No corpus source
  enters this repository.
- **Scope declared before measuring** — `benchmarks/supported-subset.json`,
  committed before the analyser had run against anything. It predicts seven
  specific implementation gaps in advance so a miss found later cannot be
  reclassified as out of scope.
- **Ground truth independent of output** — drafted from source by an instrument
  that is handed a filesystem path, cannot import the analyser, and never reads
  its output. Its patterns describe what the frameworks serve, not what
  Cartograph recognises.
- **Graph export** — `cartograph match --json` now emits the graph it built, so
  a chain is verified by traversing shared nodes rather than inferred from
  matching names.
- **A benchmark that resists its author** — `benchmarks/evaluate.py` runs ten
  checks against the ways these numbers could be flattered, and QG-009 now
  enforces the artefacts: pinned commits, declared scope, refusal records,
  denominators equal to the in-scope record count, and results bound to the
  digest of the ground truth they were scored against. Eleven attacks were
  written against that gate; all eleven are detected.

### Fixed — five defects the corpus exposed

- **`Model` read as Django.** Django, Flask-SQLAlchemy and Flask-AppBuilder all
  use a base named `Model`. Testing Django first meant every Superset and
  Airflow model was searched for a `Meta.db_table` it does not have while its
  `__tablename__` sat a line below; Superset resolved 3 tables out of 33.
  Flavour is now read from what the class declares. `Queries` recall 0.729 → 1.000.
- **ORM discovery ran over TypeScript.** `new Theme({config})` in a `.tsx` file
  produced an `OrmAccess` edge to a Python model of the same name — 33 across
  the corpus, now zero.
- **Model names resolved without imports.** Airflow's architecture diagrams call
  `User("DAG Author")` having imported `User` from the `diagrams` package; 218
  were attributed to the Flask-AppBuilder model.
- **Route decorators required a listed receiver.** Superset's four
  `@health_blueprint.route(...)` declarations were invisible. A blueprint may be
  bound to any name; the evidence is a literal URL path in the first argument.
- **TypeScript route declarations read as client calls.** `app.get('/_health',
  (c) => …)` is Express and Hono declaring a route; three in PostHog's Node
  services were matched to a Python endpoint in a different service.

### Added — M06, ORM and database resolution

**The chain is complete.** `CheckoutButton.tsx → POST /api/orders →
create_order() → Order → orders` now resolves end to end, every hop carrying
confidence, provenance and evidence.

- **Model discovery** — SQLAlchemy (`Base`, `DeclarativeBase`, `db.Model`) and
  Django (`models.Model`), module scope only. A class is a model only when it
  inherits a recognised base; `OrderBase` is not `Base`.
- **Table resolution** — `__tablename__` and `Meta.db_table` read exactly. **No
  table name is ever derived from a class name**: Django's default needs an app
  label that is not in the model file, so those refuse. Ownership is decided by
  span containment, because every Django model nests a class called `Meta`.
- **Handler → model access** — a deliberate subset of Django manager methods
  and model construction. Unrecognised methods, non-models, module-scope
  accesses and shadowed names all produce nothing.
- **Edges** — `OrmAccess` (handler→model) and `Queries` (model→table) kept
  distinct, provenance `orm-resolution`, deduplicated so one fact stated three
  times is one edge.
- **Raw SQL is not linked to models.** A table name in SQL text is not evidence.
- **Tests** — 58 new (28 ORM, 5 full-stack chain, 5 graph identity); 335
  workspace tests. **Benchmarks** — `orm` criterion group.

**Two parser facts added** because M06 needed them and guessing would have been
worse: class-body attribute assignments (so `__tablename__` is read rather than
inferred from whichever string appears in the class), and class base names.

**Graph identity fixed ([ADR-0011](docs/adr/ADR-0011-node-identity-within-a-graph.md)).**
M04 and M06 each created a `Function` node for the same handler, so every edge
was correct and the chain was still unwalkable. `ArchitectureGraph::node_for`
now returns one node per (kind, name, file).

**Real repositories:** SQLAlchemy 37 models/35 tables/228 edges · Django 869
models/34 tables/1957 edges · zero regressions in M04/M05 decisions.

### Added — M05, dynamic URL and endpoint resolution

**Resolving constructed URLs without guessing.** M04 refused any client URL it
could not read literally; M05 resolves as much of one as the source determines.

- **Symbolic value model** — `Literal`, `Unknown`, `EnvVar`, `Unsupported`,
  `Concat`, with no way to flatten an unresolved value into text. Unresolved
  values render as `{unknown}`, `{env:NAME}`, `{unsupported}`, and a test
  proves none can render as `undefined`, `null` or an empty string.
- **Expression evaluation** — template literals and f-strings, `+` chains,
  module constants resolved transitively with a depth limit so cycles
  terminate, and environment reads across `process.env`, `import.meta.env` and
  `os.environ`. Calls, indexing and operators are `Unsupported`, never
  approximated.
- **Cross-file constants** — only *exported* constants are visible to
  importers, resolved through a restricted relative-path join.
- **Environment variables are never read.** Only the name is recorded; a test
  uses `PATH` to prove no value leaks into the graph.
- **Integration** — a resolved URL becomes an ordinary `UrlObservation` and
  flows through M03 and the M04 matcher unchanged, so every M04 rule applies
  automatically. A test pins that a resolved URL still cannot be swallowed by
  a bare catch-all.
- **CLI** — `cartograph match` resolves dynamic URLs and reports how many were
  fully or partially determined.
- **Tests** — 54 new (18 symbolic, 21 evaluator, 15 end-to-end); 297 workspace
  tests total. **Benchmarks** — `evaluation` criterion group.

**Real-repository result, stated plainly:** M05 resolved **zero additional
matches** across the four corpora tested, and changed **no decision**. The
evaluator runs (63/12/15/6 URLs partially resolved) but those projects build
URLs from runtime-configured SDK clients rather than module constants, so the
prefix is genuinely unknown and refusing is correct. The capability is proven
by fixtures; its real-world reach is limited by a pattern M05 cannot resolve.

### Added — M04, cross-language route resolution

**The first semantic join, and the first `HttpCall` edges.** A TypeScript or
Python client call is now matched against Python route declarations and, when
the evidence supports it, becomes a graph edge carrying confidence, provenance
and the case for itself.

- **Candidate generation** — routes indexed by segment count, wildcards held
  separately. Method is deliberately not an index key, since an undeclared
  method is compatible with everything. Client calls can never be indexed as
  routes; uncanonicalisable routes are never indexed at all.
- **Method rules** — exact within a declared set; disjoint methods are not
  candidates at all; an undeclared method on either side is a candidate but
  never exact, and is **never read as GET**.
- **Path rules** — static segments compare exactly; a server parameter accepts
  a concrete client value; a client's unknown value is aligned but undetermined,
  and against a server literal is possible-but-unverified. A trailing wildcard
  consumes one or more segments; a wildcard elsewhere is refused.
- **Discriminating evidence** — an accepted match must share at least one
  static segment. Found by running the matcher over real repositories: a bare
  catch-all route was producing 138 false edges in Flask's own repository, and
  a `/{name}` route was capturing every one-segment call.
- **Ambiguity produces no edge.** Several plausible routes is an unanswered
  question; choosing arbitrarily would make every downstream confidence number
  inherit a guess. Candidates are retained for inspection.
- **Explicit refusals** — an unresolved template prefix (M05 unlocks these), an
  uncanonicalisable path, and a client call to an absolute host.
- **Edges** — `HttpCall` from the client file to the route's handler function,
  with provenance `route-matcher`, the specification's uncalibrated priors
  (0.98 exact, down to 0.65 wildcard, × 0.8 for an undeclared method), and
  evidence naming both sides and the rules that fired.
- **CLI** — `cartograph match <path> [--json]` reports every decision including
  the refusals, because a resolver is only as trustworthy as what it declines
  to claim.
- **Tests** — 38 matching, 12 end-to-end cross-stack fixtures (the
  specification's CheckoutButton → create_order chain among them); 236
  workspace tests total.
- **Benchmarks** — deterministic `matching` group covering each outcome,
  index construction and scaling.

**Deliberately not added.** No LSP: route matching joins observations, not
symbols, and M02 already extracts the handler syntactically. No OpenAPI
confirmation yet — named in the milestone definition, deferred so the
route-matching core landed first. No ORM, no constant propagation, no new
dependency of any kind.

### Added — M03, canonical route normalisation

**Both sides of the eventual join now speak one language.** `cartograph-resolver`
canonicalises a route declaration or a client call URL into a `CanonicalRoute`.

- **Canonical model** — `Segment` (`Static` / `Parameter` / `Dynamic` /
  `Wildcard`), `Methods` (`Unknown` or `Declared`), `CanonicalPath` with
  scheme, authority, query, fragment and trailing-slash preserved,
  `NormalizationStatus`, `NormalizationNote` and `RouteProvenance`.
- **Dialects** — colon (`:id`), curly (`{id}`, `{id:int}`), angle (`<id>`,
  `<int:id>`, `<uuid:id>`, `<slug:s>`), path converters and `*`/`**` catch-alls,
  and templates. Converter order differs between Flask/Django and Starlette;
  both are read correctly. All parameter dialects share the shape `/orders/{*}`.
- **Methods** — case-insensitive, deduplicated, deterministically ordered. A
  missing method is `Unknown`, **never defaulted to GET**.
- **URL decomposition** — scheme, authority, query and fragment separated from
  the path. Query parameter names never become path parameters.
- **Templates** consumed structurally, never evaluated; a leading substitution
  flags the prefix unknown rather than pretending `` `${BASE}/orders` `` is
  `/orders`.
- **Refusals over guesses** — Django `re_path` regexes and dynamic paths
  (`'/' + param`) are `Unsupported` with the raw form retained. "Cannot safely
  normalise" is a usable fact; "probably this route" is not.
- **CLI** — `cartograph normalize <path> [--json]` shows each observation's raw
  form beside its canonical form, and states in its own output that client
  calls are not matched against routes.
- **Tests** — 59 canonicalisation tests asserting exact canonical output, a
  large share of them negative; 191 workspace tests total.
- **Benchmarks** — deterministic `canonicalization` criterion group.

**The M04 boundary is the point of this milestone.** Canonicalisation is
per-observation: a `CanonicalRoute` has five fields and none can reference
another observation, so no match can be expressed. `same_shape` and
`compatible_method` are structural predicates — two unrelated services can
share a shape — and answering "could these be comparable?" is not answering
"do these connect?". No edge, no confidence, no cross-language claim exists.

`HttpMethodHint::from_name` became public so the resolver and parser share one
method-name table rather than maintaining two that could disagree.

No new external dependency: the resolver uses only `cartograph-parser` and
`serde`, with URL decomposition hand-written against the standard library.

### Added — M02, Python extraction

**A second language into the same fact model.** `cartograph-parser` now
extracts Python with tree-sitter, as a peer of the TypeScript extractor behind
one `Analyzer::dispatch`; both share `src/syntax.rs` so a span means the same
thing in both languages.

- **Imports** — `import x`, `import x as y`, `from m import a`, aliases,
  relative (`.`, `..`) and wildcard forms. Specifiers stay unresolved strings.
- **Symbols** — functions, `async def`, classes, methods, nested functions,
  module-scope variables, with enclosing-symbol tracking. **No invented export
  semantics**: Python symbols are `NotApplicable` rather than `NotExported`,
  except where a module declares `__all__`, which is a real export list.
- **Decorators** — recorded as observations on the symbol they decorate.
- **Calls** — `foo()`, `obj.foo()`, `pkg.mod.fn()`, `ClassName()` (recorded
  with `is_new = false`; Python has no `new`). Subscript and call-of-call
  callees are skipped rather than guessed.
- **Strings** — literals including triple-quoted, f-strings with substitution
  structure preserved verbatim, `+` concatenation chains. `f"/orders/{id}"`
  stays symbolic; evaluating it is M05's work.
- **Route observations** — a new shared `RouteObservation` carrying declaration
  style, declared methods, the path *verbatim* and the handler. Verb decorators
  (`@app.get`), method-list decorators (`@app.route(..., methods=[…])`) and
  URL-conf entries (`path()`, `re_path()`) are all recognised. Declared methods
  are a list because Flask genuinely declares sets; an empty list means the
  source did not say and is never defaulted to GET.
- **HTTP observations** — `requests`/`httpx`/`session`/`client`/`http`/
  `aiohttp` verbs, plus any receiver with a path-like first argument. Dict and
  environment lookups (`config.get`, `os.environ.get`) are excluded.
- **CLI** — `cartograph parse` detects Python automatically and walks mixed
  `.ts`/`.tsx`/`.py` trees in one pass, reporting route counts explicitly as
  observations rather than endpoints.
- **Tests** — 47 Python integration tests over a 32-category fixture corpus;
  132 workspace tests total, with every M00/M01 test still green.
- **Benchmarks** — deterministic `py_extraction` criterion group.

**Correction driven by evidence.** The route fact originally carried a
`RouteFramework` (`FastApi`/`Flask`/`Django`). Running the extractor over
Flask's own repository produced twenty routes labelled FastAPI, because Flask
2.x supports `@app.get(...)` with identical syntax — one of them
`@app.get("/result/<id>")`, carrying Flask's `<id>` dialect under a FastAPI
label. The field is now `RouteDeclarationStyle`, naming the syntax actually
matched, and M03 is directed to canonicalise from the path syntax itself.

Dependency added: `tree-sitter-python` 0.25 — the Python grammar, required by
this milestone's parsing work. No LSP, no Pyright, no other new dependency.

### Added — M01, TypeScript extraction

**The first real analyzer.** `cartograph-parser` now extracts syntactic facts
from TypeScript and TSX using tree-sitter (the runtime is contained in one
private module; the public API is Cartograph's own language-neutral fact
model):

- **Imports** — default, namespace, named (+aliases), type-only, side-effect.
- **Symbols** — functions (+async), classes, methods, module-scope variables,
  interfaces, type aliases, enums; enclosing-symbol tracking; export status
  including `export {…}` clauses and anonymous `export default` expressions.
- **Call sites** — `foo()`, `a.b.c()`, `new Foo()`, argument counts.
  Computed/unreliable callees are skipped, not guessed.
- **Strings** — literals (escapes as written), template literals with full
  substitution structure preserved for M05's evaluator (never pre-resolved),
  flattened `+` concatenation chains.
- **HTTP observations** — `fetch`/`axios.*`/known-client verb calls recorded
  as *syntactic observations* with method hints (never defaulted) and
  literal/template/dynamic URL shapes. Observations are explicitly not
  `HttpCall` edges; the resolver creates edges at M04.
- **Diagnostics** — error-tolerant extraction: broken regions become
  structured, source-text-free diagnostics; the rest of the file (and the
  repository walk) continues. Non-UTF-8 and unreadable files fail softly.
- **CLI** — `cartograph parse <path> [--json]` walks a file or tree and
  reports facts and diagnostics. `analyze` remains absent until M09.
- **Tests** — 28 parser integration tests over a fixture corpus (all 22
  mandated syntax categories), 4 new CLI tests; 82 workspace tests total.
- **Benchmarks** — Criterion `ts_extraction` group (single small file,
  synthetic 50/500-function modules, 100-file synthetic project), fully
  deterministic in-memory inputs.

**Checkpoint policy repair (ADR-0010).** Provisional checkpoints
(`cartograph-mNN-rcK`, exact PR head) are now distinct from accepted
checkpoints (`cartograph-mNN`, exact merge commit, created only at human
acceptance). The premature `cartograph-m00` tag was retired after a safety
determination and replaced by `cartograph-m00-rc1`.

Dependencies added: `tree-sitter` 0.26, `tree-sitter-typescript` 0.23 —
required by this milestone's actual parsing work. No LSP, no Python grammar,
no future-milestone dependency.

### Added — M00, engineering foundation

**Rust workspace** with six crates:

- `cartograph-core` — the domain model. Node and edge kinds from the frozen
  specification, `Confidence`, `Provenance`, `Evidence`, `SourceLocation`,
  `CommitId`. Edges cannot be constructed without provenance, confidence and
  evidence; the invariant is enforced by the type system rather than by review.
- `cartograph-graph` — the architecture graph over `petgraph::StableDiGraph`,
  with traversal in both directions. No petgraph type appears in the public API.
- `cartograph-cli` — the `cartograph` binary. `cartograph version`, with
  `--json`.
- `cartograph-testkit` — fixtures and builders, including the specification's
  cross-stack chain as fixed test data.
- `cartograph-parser`, `cartograph-resolver` — reserved and deliberately empty.
  They arrive at M01–M02 and M03–M06 respectively.

**Validation**

- 50 tests across unit and integration levels.
- Criterion benchmark harness with graph-construction and traversal benchmarks.
  No result is published; the harness exists so M10 has a baseline to compare
  against.
- Workspace lints: `unsafe_code` forbidden, `missing_docs` warned, clippy
  `all` + `pedantic`.

**Governance**

- AgentOS v1.0.0 vendored under `agentos/` and adapted for Cartograph.
- Quality gates QG-001 – QG-008 with an executable runner.
- Milestone definitions M00 – M17, machine-readable project state, checkpoint
  system.
- Nine architecture decision records.
- GitHub Actions CI, pull request template, issue templates, CODEOWNERS.

### Deliberately not included

No parsing, no resolution, no LSP, no storage, no desktop application, no MCP,
no AI, no incremental analysis. Those belong to later milestones and adding them
early would break the gate model that makes rollback possible.

### Known limitations

- Node identity is graph-local and not content-addressed. Handles are not
  portable between graphs. Content-addressed identity arrives at M10.
- Confidence values are the specification's uncalibrated starting priors. No
  accuracy claim rests on them until M08 fits them against a labelled benchmark.
- `Evidence` is a validated string. Structured evidence arrives at M04, when
  there is a real resolver to describe.
- The repository's default location is an exFAT volume, which has no hard links;
  Cargo falls back to copying its incremental cache. See
  `docs/development/external-storage.md`.
